<script lang="ts">
  import { fromAction } from 'svelte/attachments';
  import { tick, untrack, type Snippet } from 'svelte';
  import { fade } from './motion';
  import type { Connection } from './connection.svelte';
  import { answersRevision } from './revision.svelte';
  import Icon from './Icon.svelte';
  import Message from './Message.svelte';
  import PasswordField from './PasswordField.svelte';
  import { api, PROTOCOLS, type Protocol, type RdpFolder, type RdpResource } from './api';
  import { commandRows } from './commandRows';
  import { written } from './paste';
  import { inOwnNotes, typingElsewhere } from './focus';
  import { exposed, parseForwards } from './forwards';
  import { t, type Key } from './i18n';
  import { quickHosts } from './quick';

  let { conn, cert = false, ongiveup, keyboard = true, onreview, once = false }: {
    conn: Connection;
    /** RDP: the server's certificate (not a host key) changed. */
    cert?: boolean;
    /** Cancel in a question (password, key, user), or "Zamknij kartę" after an error: the tab closes. */
    ongiveup?: () => void;
    /** This pane has the keyboard: only then may a question take the focus. */
    keyboard?: boolean;
    /** "Przejrzyj" after an ended session (terminals). */
    onreview?: () => void;
    /** What ran here cannot be started again: no "Połącz ponownie". */
    once?: boolean;
  } = $props();
  /** Several panes ask at once: a label must reach its own field. */
  const uid = $props.id();
  let user = $state('');
  let password = $state('');
  let save = $state(false);
  let copied = $state(false);
  let overlayEl: HTMLDivElement | undefined = $state();
  let userEl: HTMLInputElement | undefined = $state();
  let pwEl: HTMLInputElement | undefined = $state();
  /** `user@address` under the name in a login window. */
  let who = $state('');
  /** The protocol of the host asked about (a bastion's own); `null` when not known. */
  let proto = $state<Protocol | null>(null);
  /** The login asked for is a VNC server's: unencrypted, and the server was not checked. */
  let vnc = $state(false);
  $effect(() => {
    const p = conn.problem;
    who = '';
    proto = null;
    vnc = false;
    if (p?.kind !== 'needUser' && p?.kind !== 'authFailed' && p?.kind !== 'keyPassphrase' && p?.kind !== 'unknownHostKey') return;
    const quick = quickHosts.get(p.hostId);
    if (quick) { who = quick.name; proto = quick.protocol; return; }
    let current = true;
    api.details(p.hostId).then((d) => {
      if (!current) return;
      proto = d.own.protocol ?? 'ssh';
      // A bastion on the way is SSH: only the VNC server itself has this protocol.
      vnc = proto === 'vnc';
      const h = d.address ?? '';
      // The host's own port, else the defaults' of its group, else the protocol's (as HostCard).
      const under = proto === 'rdp' ? d.inheritedRdp : d.inheritedTerminal;
      const port = d.own.port ?? (under.portBuiltin ? PROTOCOLS[proto].port : under.port.value);
      const server = h && `${h.includes(':') ? `[${h}]` : h}:${port}`;
      who = (p.kind === 'needUser' && p.address) || `${d.own.username ? `${d.own.username}@` : ''}${server}`;
    }).catch(() => {});
    return () => (current = false);
  });
  let trustEl: HTMLDivElement | undefined = $state();
  /** The default key question: `null` nothing picked yet, `''` none. */
  let key = $state<string | null>(null);
  let keysEl: HTMLDivElement | undefined = $state();
  let saving = $state(false);
  let keyError = $state('');
  /** What is typed into the server's login questions. */
  let answers = $state<string[]>([]);
  $effect(() => {
    const q = conn.question;
    untrack(() => { answers = q?.prompts.map(() => '') ?? []; });
    if (q) tick().then(takeFocus);
  });
  function answer(e: SubmitEvent) {
    e.preventDefault();
    const typed = [...answers];
    answers = [];
    conn.answer(typed);
  }
  async function chooseKey(e: SubmitEvent) {
    e.preventDefault();
    if (key === null) return;
    saving = true;
    keyError = '';
    try {
      await conn.chooseKeyAndRetry(key);
    } catch (err) {
      keyError = String(err);
    } finally {
      saving = false;
    }
  }
  let picking = $state(false);
  let pickError = $state('');
  /** A folder picked in the question: it asks again, about the new list (never approved from here). */
  async function pickFolder(host: string, shown: RdpFolder[]) {
    picking = true;
    pickError = '';
    try {
      const now = await api.rdpFolderAdd(host, false);
      if (JSON.stringify(now) !== JSON.stringify(shown) && conn.stage === 'confirm') conn.reconnect();
    } catch (e) {
      pickError = String(e);
    } finally {
      picking = false;
    }
  }
  /** What of this computer an RDP server gets, by the host form's own names for it. */
  const SHARED = { 'rdp-client': 'session.confirm.client', 'smart-cards': 'host.smartCards', drives: 'host.drives', printers: 'host.printers', 'vnc-account': 'session.confirm.vncAccount', 'vnc-clipboard': 'session.confirm.vncClipboard', 'rdp-without-nla': 'session.confirm.withoutNla' } as const satisfies Record<RdpResource, string>;
  /** The parts of what a host runs by itself that have been on screen to their end: only then can it be allowed. */
  type Part = 'commands' | 'ports' | 'keys';
  const read: Record<Part, boolean> = $state({ commands: false, ports: false, keys: false });
  function readToEnd(el: HTMLElement, part: Part) {
    read[part] = false;
    // Height 0: the tab is in the background, nothing was shown.
    const look = () => { if (el.clientHeight && el.scrollHeight - el.scrollTop - el.clientHeight < 4) read[part] = true; };
    el.addEventListener('scroll', look, { passive: true });
    // Also when the pane or the fonts change its size.
    const size = new ResizeObserver(look);
    size.observe(el);
    return { destroy: () => { el.removeEventListener('scroll', look); size.disconnect(); } };
  }

  // Locked or a host changed: what is typed but not sent goes too.
  $effect(() => {
    void answersRevision.n;
    user = password = '';
    untrack(() => (answers = answers.map(() => '')));
  });

  function takeFocus() {
    if (!keyboard || !overlayEl || overlayEl.contains(document.activeElement)) return;
    if (inOwnNotes(overlayEl)) return;
    // Asked after an automatic try: not out of a field typed in elsewhere.
    if ((conn.retries || conn.question?.auto) && typingElsewhere(document.activeElement, overlayEl)) return;
    if (conn.question) overlayEl.querySelector('input')?.focus();
    else if (conn.stage === 'trust' || conn.stage === 'confirm') trustEl?.focus();
    else if (conn.stage === 'password' || conn.stage === 'passphrase' || conn.stage === 'user') (userEl ?? pwEl)?.focus();
    else if (conn.stage === 'key') keysEl?.querySelector('input')?.focus();
  }
  // The pane gets the keyboard while it asks. Apart from the effect below: that one clears what is typed.
  $effect(() => { if (keyboard) untrack(() => tick().then(takeFocus)); });

  // Each question starts clean; "Zapisz w hoście" starts unticked (kept only when the same host was ticked before).
  $effect(() => {
    // Nothing is preselected on the key question: the card takes the focus (Esc works, Enter trusts nothing).
    if (conn.stage === 'trust' || conn.stage === 'confirm') tick().then(takeFocus);
    if (conn.stage === 'confirm') pickError = '';
    if (conn.stage === 'key') {
      key = null;
      keyError = '';
      tick().then(takeFocus);
    }
    if (conn.stage === 'password' || conn.stage === 'passphrase' || conn.stage === 'user') {
      user = '';
      password = '';
      save = conn.saving;
      tick().then(takeFocus);
    }
  });

  /** Not now: the tab closes (or, without `ongiveup`, ends with "Połącz ponownie"); nothing
   *  typed is kept. */
  function giveUp() {
    user = password = '';
    answers = [];
    if (conn.question) conn.cancel();
    if (ongiveup) ongiveup();
    else conn.closed(t('session.givenUp'));
  }

  function submit(e: SubmitEvent) {
    e.preventDefault();
    const [u, p, keep] = [user, password, save];
    user = password = '';
    if (conn.stage === 'passphrase') conn.passwordAndRetry(p);
    else conn.loginAndRetry(u, p, keep);
  }

  const asking = $derived(!!conn.question || ['trust', 'confirm', 'user', 'password', 'passphrase', 'key'].includes(conn.stage));
  // Only the window that holds the focus gives up (several panes can ask at once).
  const esc = (e: KeyboardEvent) => { if (asking && e.key === 'Escape' && overlayEl?.contains(document.activeElement)) { e.stopPropagation(); giveUp(); } };

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch { /* no clipboard permission: the fingerprint stays selectable */ }
  }

</script>

{#snippet actions(label: string)}
  <div class="row"><button type="button" onclick={giveUp}>{t('session.cancel')}</button><button class="primary" type="submit">{label}</button></div>
{/snippet}

<!-- The header of a login and of a new host key: protocol, name, address. -->
{#snippet server(protocol: Protocol | null, host: string, address: string)}
  <div class="server-head">
    <span class="tile">{#if protocol}{PROTOCOLS[protocol].label}{:else}<Icon name="terminal" size={18} />{/if}</span>
    <div><bdi class="name" id="{uid}-n" title={host}>{host}</bdi>{#if address}<bdi class="addr">{address}</bdi>{/if}</div>
  </div>
{/snippet}

<!-- A title with the host's name set apart: its text direction must not reorder the sentence. -->
{#snippet named(key: Key, host: string)}{t(key).split('{host}')[0]}<bdi>{host}</bdi>{t(key).split('{host}')[1]}{/snippet}

{#snippet section(part: Part, title: string, list: Snippet)}
  <section>
    <h4 id="{uid}-{part}">{title}</h4>
    <div class="box">
      <!-- svelte-ignore a11y_no_noninteractive_tabindex (scrolled with the keyboard) -->
      <div class={['what', part, { more: !read[part] }]} role="region" tabindex="0" aria-labelledby="{uid}-{part}" {@attach fromAction(readToEnd, () => part)}>
        {@render list()}
      </div>
      {#if !read[part]}<p class="hint scroll" id="{uid}-h-{part}">{t('session.confirm.scroll')}</p>{/if}
    </div>
  </section>
{/snippet}

<svelte:window onkeydown={esc} />

{#if conn.stage !== 'open'}
  {const problem = $derived(conn.problem)}
  <div class="overlay" role="status" bind:this={overlayEl} transition:fade>
    {#if conn.stage === 'connecting' && conn.question}
      {const q = $derived(conn.question)}
      <form class="card login" aria-label={t('session.login.title', { host: q.host })} onsubmit={answer}>
        {@render server('ssh', q.host, q.address)}
        <!-- The server's own words: plain text, set apart, scrolling. -->
        {#if q.name || q.instructions}
          <div class="server message">{#if q.name}<p><bdi>{q.name}</bdi></p>{/if}{#if q.instructions}<p dir="auto">{q.instructions}</p>{/if}</div>
        {/if}
        {#each q.prompts as p, i (i)}
          {const label = $derived(p.text || t('session.ask.answer'))}
          <div class="ask">
            <label for="{uid}-q{i}" dir="auto">{label}</label>
            {#if p.echo}
              <input id="{uid}-q{i}" class="field" autocomplete="off" spellcheck="false" autocapitalize="off" maxlength="1024" bind:value={answers[i]} />
            {:else}
              <input id="{uid}-q{i}" class="field" type="password" autocomplete="off" spellcheck="false" autocapitalize="off" maxlength="1024" bind:value={answers[i]} />
            {/if}
          </div>
        {/each}
        {@render actions(t('session.ask.send'))}
      </form>
    {:else if conn.stage === 'connecting'}
      <div class="connecting">
        <span class="spin" aria-hidden="true"><Icon name="loader" size={20} /></span>
        <p>{t('session.connecting')}</p>
        <button type="button" onclick={() => conn.cancel()}>{t('session.stop')}</button>
      </div>
    {:else if conn.stage === 'trust' && problem?.kind === 'unknownHostKey'}
      <!-- An RDP certificate keeps its own look; a bastion on the way to it is SSH. -->
      {const rdp = $derived(proto === 'rdp' || (!proto && cert))}
      <div class="card trust" role="dialog" tabindex="-1" aria-labelledby={rdp ? `${uid}-t` : `${uid}-t ${uid}-n`} bind:this={trustEl}>
        {#if rdp}
          <div class="head">
            <span class="badge"><Icon name="key" size={16} /></span>
            <div><h3 id="{uid}-t">{t('session.trust.title')}</h3><p class="sub"><bdi title={problem.host}>{problem.host}</bdi> · <bdi>{problem.address}</bdi></p></div>
          </div>
        {:else}
          {@render server(proto, problem.host, problem.address)}
          <h3 id="{uid}-t">{t('session.trust.newKey')}</h3>
        {/if}
        <div class="fp">
          <!-- "SHA256:" is said in the caption; any other form is shown whole (the copy button takes all). -->
          {const sha = $derived(problem.fingerprint.startsWith('SHA256:'))}
          <div class="key">
            <small>{problem.keyType}{sha ? ', SHA256' : ''}</small>
            <code>{sha ? problem.fingerprint.slice(7) : problem.fingerprint}</code>
          </div>
          <button type="button" class="icon" aria-label={t('session.trust.copy')} title={t(copied ? 'session.trust.copied' : 'session.trust.copy')}
            onclick={() => copy(problem.fingerprint)}><Icon name={copied ? 'check' : 'copy'} size={16} /></button>
        </div>
        {#if problem.otherKey}<p class="plain" role="alert"><Icon name="alert" size={16} />{t('session.trust.otherKey')}</p>{/if}
        <div class="row"><button type="button" onclick={giveUp}>{t('session.cancel')}</button><button class="primary" onclick={() => conn.trustAndRetry()}>{t('session.trust.ok')}</button></div>
      </div>
    {:else if conn.stage === 'confirm' && problem?.kind === 'confirmRun'}
      {const rules = $derived(parseForwards(problem.rules.join('\n')))}
      {const commands = $derived(problem.commands ? commandRows(problem.commands) : [])}
      {const keys = $derived(problem.keys ?? [])}
      {const allRead = $derived((!commands.length || read.commands) && (!rules.length || read.ports) && (!keys.length || read.keys))}
      {const resources = $derived(problem.resources ?? [])}
      {const shared = $derived(resources.filter((r) => r !== 'rdp-client'))}
      {const legacy = $derived(problem.legacy ?? [])}
      {const keyFiles = $derived(problem.keyFiles ?? [])}
      {const certFiles = $derived(problem.certFiles ?? [])}
      {const kerberos = $derived(problem.kerberos ?? [])}
      {const login = $derived(keyFiles.length + certFiles.length + kerberos.length)}
      {const folders = $derived(problem.folders ?? [])}
      {const onlyFolders = $derived(folders.length > 0 && !commands.length && !rules.length && !keys.length && !legacy.length && !login && !resources.length)}
      {const title = $derived(!commands.length && !rules.length && !keys.length && !legacy.length && !login && (shared.length || folders.length) ? 'session.confirm.shareTitle'
        : (commands.length || rules.length) && !keys.length && !legacy.length && !login && !resources.length && !folders.length ? 'session.confirm.title' : 'session.confirm.allowTitle')}
      <div class="card wide" role="dialog" tabindex="-1" aria-labelledby="{uid}-t" aria-describedby={onlyFolders ? `${uid}-folders` : `${uid}-d`} bind:this={trustEl}>
        <div class="head">
          <span class="badge"><Icon name="alert" size={16} /></span>
          <div><h3 id="{uid}-t">{t(title)}</h3><p class="sub"><bdi title={problem.host}>{problem.host}</bdi>{#if problem.address}{' · '}<bdi>{problem.user ? `${problem.user}@` : ''}{problem.address}</bdi>{/if}{#each problem.via ?? [] as v, i (i)}{i ? ' → ' : ' · '}<bdi>{v}</bdi>{/each}</p></div>
        </div>
        <!-- Folders alone are this computer's settings, not the hosts file's. -->
        {#if !onlyFolders}<p id="{uid}-d">{t('session.confirm.text')}</p>{/if}
        {#if shared.length || folders.length}
          <section>
            <h4>{t('session.confirm.shared')}</h4>
            {#if shared.length}
              <ul class="shared">
                {#each shared as r (r)}
                  <li><Icon name="alert" size={14} />{t(SHARED[r])}</li>
                {/each}
              </ul>
            {/if}
            {#if folders.length}
              <ul class="shared folders" id="{uid}-folders">
                {#each folders as f (f.path)}
                  <li><Icon name="folder" size={14} /><code><bdi>{f.path}</bdi></code><span class={['chip', { write: f.write }]}>{t(f.write ? 'host.share.write' : 'host.share.read')}</span></li>
                {/each}
              </ul>
              <button type="button" class="pick" disabled={picking} onclick={() => pickFolder(problem.hostId, folders)}><Icon name="plus" size={16} />{t('host.share.add')}</button>
              {#if pickError}<p class="error" role="alert">{pickError}</p>{/if}
            {/if}
          </section>
        {/if}
        {#if resources.includes('rdp-client')}
          <ul class="shared"><li><Icon name="alert" size={14} />{t(SHARED['rdp-client'])}</li></ul>
        {/if}
        {#if legacy.length}
          <section>
            <h4>{t('session.confirm.legacy')}</h4>
            <ul class="shared">
              {#each legacy as s, i (i)}<li><Icon name="alert" size={14} /><bdi>{s}</bdi></li>{/each}
            </ul>
          </section>
        {/if}
        {#if keyFiles.length}
          <section>
            <h4>{t('session.confirm.keyFiles')}</h4>
            <ul class="shared">
              {#each keyFiles as k, i (i)}<li><Icon name="alert" size={14} /><span><bdi>{k.server}</bdi> · <code><bdi>{k.path}</bdi></code></span></li>{/each}
            </ul>
          </section>
        {/if}
        {#if certFiles.length}
          <section>
            <h4>{t('session.confirm.certFiles')}</h4>
            <ul class="shared">
              {#each certFiles as k, i (i)}<li><Icon name="alert" size={14} /><span><bdi>{k.server}</bdi> · <code><bdi>{k.path}</bdi></code></span></li>{/each}
            </ul>
          </section>
        {/if}
        {#if kerberos.length}
          <section>
            <h4>Kerberos</h4>
            <ul class="shared">
              {#each kerberos as k, i (i)}
                <li class="krb">
                  <span><Icon name="alert" size={14} /><bdi>{k.server}</bdi></span>
                  <dl>
                    <dt>{t('host.krbRealm')}</dt><dd><bdi>{k.realm ?? t('host.krb.system')}</bdi></dd>
                    <dt>{t('host.krbKdc')}</dt><dd><bdi>{k.kdc ?? t('host.krb.system')}</bdi></dd>
                    <dt>{t('host.krbName')}</dt><dd><bdi>{k.name ?? t('host.krb.address')}</bdi></dd>
                    <dt>{t('host.krbDelegate')}</dt><dd class={{ on: k.delegate }}>{t(k.delegate ? 'host.yes' : 'host.no')}</dd>
                    <dt>{t('host.krbFallback')}</dt><dd>{t(k.fallback ? 'host.yes' : 'host.no')}</dd>
                  </dl>
                </li>
              {/each}
            </ul>
          </section>
        {/if}
        {#if keys.length}
          {#snippet list()}
            <ul>
              {#each keys as k, i (i)}
                <li><span class="chip"><bdi>{k.on}</bdi></span><code><bdi>{written(k.text)}</bdi></code></li>
              {/each}
            </ul>
          {/snippet}
          {@render section('keys', t('session.confirm.keys'), list)}
        {/if}
        {#if commands.length}
          {#snippet list()}
            <ol>
              {#each commands as c (c.from)}
                <li class="line">
                  <span class="n">{c.from}</span>
                  {#if c.parts.length}<code>{#each c.parts as p, k (k)}<span class={p.kind}>{p.text}</span>{/each}</code>
                  {:else}<span class="blank">{t('session.confirm.blank', { n: c.to - c.from + 1 })}</span>{/if}
                </li>
              {/each}
            </ol>
          {/snippet}
          {@render section('commands', t('host.loginCommands'), list)}
        {/if}
        {#if rules.length}
          {#snippet list()}
            <ul>
              {#each rules as r, i (i)}
                <li>
                  {#if r.raw}<code>{r.raw}</code>
                  {:else if !r.dest}
                    <span class="chip">{t('host.forwards.socks')}</span>
                    <code>{r.src}</code>
                  {:else}
                    <span class="chip">{t(r.remote ? 'host.forwards.remote' : 'host.forwards.local')}</span>
                    <code>{r.src}</code><Icon name="arrowRight" size={14} /><code>{r.dest}</code>
                    {#if exposed(r.src)}<span class="mark"><Icon name="alert" size={14} />{t('session.confirm.open')}</span>{/if}
                  {/if}
                </li>
              {/each}
            </ul>
          {/snippet}
          {@render section('ports', t('host.forwards'), list)}
        {/if}
        <div class="row">
          <button type="button" onclick={giveUp}>{t('session.cancel')}</button>
          <button type="button" onclick={() => conn.approveAndRetry(false)}>{t('session.confirm.skip')}</button>
          <button class="primary" type="button" disabled={!allRead} aria-describedby="{uid}-h-keys {uid}-h-commands {uid}-h-ports" onclick={() => conn.approveAndRetry(true)}>{t('session.confirm.ok')}</button>
        </div>
      </div>
    {:else if conn.stage === 'changed' && problem?.kind === 'hostKeyChanged'}
      <div class="card danger-card" role="alert">
        <div class="head">
          <span class="badge danger"><Icon name="alert" size={16} /></span>
          <h3>{@render named(cert ? 'session.changed.cert' : 'session.changed.key', problem.host)}</h3>
        </div>
        <p>{t('session.changed.text')}</p>
        <code>{problem.fingerprint}</code>
        <p class="hint">{problem.userFile ? t('session.changed.hintFile', { line: problem.line }) : t('session.changed.hintSettings')}</p>
        {#if ongiveup}<div class="row"><button type="button" onclick={ongiveup}>{t('session.closeTab')}</button></div>{/if}
      </div>
    {:else if (conn.stage === 'user' && problem?.kind === 'needUser') || (conn.stage === 'password' && problem?.kind === 'authFailed')}
      {const both = $derived(problem.kind === 'needUser')}
      <form class="card login" aria-label={t('session.login.title', { host: problem.host })} onsubmit={submit}>
        {@render server(proto, problem.host, who)}
        {#if vnc || (problem.kind === 'needUser' && problem.address)}<p class="plain" role="note"><Icon name="lockOpen" size={13} />{t('session.vnc.plain')}</p>{/if}
        {#if problem.kind === 'authFailed' && problem.triedPassword}<p class="error" role="alert">{t('session.login.failed')}</p>{/if}
        {#if problem.kind === 'authFailed' && problem.note}<p class="error" role="alert">{problem.note}</p>{/if}
        {#if both}
          <label class="lbl" for="{uid}-user">{t('session.login.user')}</label>
          <input id="{uid}-user" class="field" placeholder={t('session.login.user')} autocomplete="off" spellcheck="false" maxlength="256" required bind:this={userEl} bind:value={user} />
        {/if}
        <label class="lbl" for="{uid}-pw">{t('session.login.password')}</label>
        <PasswordField id="{uid}-pw" label={t('session.login.password')} autocomplete="current-password" maxlength={1024} required={!both || !!(problem.kind === 'needUser' && problem.address)} bind:value={password} bind:input={pwEl} />
        {#if !quickHosts.has(problem.hostId)}<label class="chk"><input type="checkbox" bind:checked={save} />{t('session.login.save')}</label>{/if}
        {@render actions(t('session.connect'))}
      </form>
    {:else if conn.stage === 'passphrase' && problem?.kind === 'keyPassphrase'}
      <form class="card login" aria-label={t('session.passphrase.title', { host: problem.host })} onsubmit={submit}>
        {@render server(proto, problem.host, who)}
        {#if problem.wrong}<p class="error" role="alert">{t('session.passphrase.wrong')}</p>{/if}
        <label class="lbl" for="{uid}-pk">{t('session.passphrase')}</label>
        <PasswordField id="{uid}-pk" label={t('session.passphrase')} autocomplete="current-password" maxlength={1024} bind:value={password} bind:input={pwEl} />
        {@render actions(t('session.connect'))}
      </form>
    {:else if conn.stage === 'key' && problem?.kind === 'chooseKey'}
      <form class="card login" aria-labelledby="{uid}-t" onsubmit={chooseKey}>
        <div><h3 id="{uid}-t">{t('session.key.title')}</h3><p class="sub"><bdi title={problem.host}>{problem.host}</bdi></p></div>
        <div class="keys" role="radiogroup" aria-labelledby="{uid}-t" bind:this={keysEl}>
          {#each problem.keys as k (k)}
            <label class="chk"><input type="radio" value={k} bind:group={key} /><code><bdi>{k}</bdi></code></label>
          {/each}
          <label class="chk"><input type="radio" value="" bind:group={key} />{t('session.key.none')}</label>
        </div>
        {#if keyError}<p class="error" role="alert">{keyError}</p>{/if}
        <div class="row"><button type="button" onclick={giveUp}>{t('session.cancel')}</button><button class="primary" type="submit" disabled={key === null || saving}>{t('session.connect')}</button></div>
      </form>
    {:else if conn.stage === 'retry'}
      <div class="card" role="status">
        <p class="message">{t('session.retry.text', { message: conn.message, s: conn.countdown, try: conn.retries })}</p>
        <div class="row"><button type="button" onclick={() => conn.stopRetrying()}>{t('session.retry.stop')}</button>
          {#if onreview}<button type="button" onclick={onreview}>{t('session.review')}</button>{/if}
          <button class="primary" type="button" onclick={() => conn.retryNow()}>{t('session.retry.now')}</button></div>
      </div>
    {:else}
      <div class="card">
        <p class={['message', { error: conn.stage === 'error' }]}>{conn.message}</p>
        <div class="row">
          {#if ongiveup}<button type="button" onclick={ongiveup}>{t('session.closeTab')}</button>{/if}
          {#if onreview}<button type="button" onclick={onreview}>{t('session.review')}</button>{/if}
          {#if !once}<button type="button" class={{ primary: conn.stage === 'error' }} onclick={() => conn.reconnect()}>{t('session.reconnect')}</button>{/if}
        </div>
      </div>
    {/if}
  </div>
{/if}

{#if conn.stage === 'open' && conn.saveError}
  <div class="save-error">
    <Message kind="err" role="alert" text={conn.saveError} closeLabel={t('session.close')} onclose={() => (conn.saveError = '')} />
  </div>
{/if}

<style>
  .save-error { position: absolute; left: var(--space-3); right: var(--space-3); bottom: var(--space-3); }
  .save-error :global(.text) { max-height: 72px; overflow: auto; }
  .overlay {
    position: absolute; inset: 0; display: grid; place-items: center; padding: var(--space-3);
    background: var(--scrim-strong);
    /* Small panes (a 4 × 4 grid): the card scrolls instead of hiding its buttons. */
    overflow: auto;
  }
  /* A question rises into place; "connecting" waits a moment, so a quick connection shows no flash. */
  .card { animation: rise-in var(--dur-enter) var(--ease-move); }
  .connecting { animation: fade-in var(--dur-pop) var(--ease) 250ms both; }
  .card {
    width: min(420px, 100%); display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--space-4); padding: var(--space-5); margin: auto;
    background: var(--surface); color: var(--fg); border: 1px solid var(--line); border-radius: var(--radius-xl);
    /* Inside a pane, over the dark terminal: a small shadow, the hairline gives the edge. */
    box-shadow: var(--shadow-pop);
  }
  .card:focus { outline: none; }
  .login, .trust { width: min(380px, 100%); }
  .login { gap: var(--space-3); }
  .login .server-head { margin-bottom: var(--space-1); }
  .login :global(label:not(.chk)) { color: var(--fg-muted); font-weight: 400; font-size: var(--text-help); }
  .lbl { margin-bottom: calc(-1 * var(--space-2)); }
  .login :global(.pw) { height: 36px; padding-left: var(--space-1); }
  .login :global(.pw .lock) { display: none; }
  .card .row { --control-h: 36px; }
  .wide { width: min(480px, 100%); }
  .danger-card { border-color: var(--danger); }
  .danger-card h3 { color: var(--danger); }
  .head { display: flex; align-items: center; gap: var(--space-3); }
  .head > div { min-width: 0; }
  .server-head { display: flex; align-items: center; gap: var(--space-3); }
  .server-head > div { display: grid; min-width: 0; }
  .server-head .name { overflow-wrap: anywhere; font-size: var(--text-lg); font-weight: 600; }
  .server-head .addr { font-size: var(--text-help); color: var(--fg-muted); overflow-wrap: anywhere; }
  .tile { flex: none; min-width: 42px; height: 42px; padding: 0 var(--space-1); display: grid; place-items: center; border-radius: 10px; background: var(--plate); color: var(--plate-ink); font-size: var(--text-sm); font-weight: 600; }
  .badge { width: 36px; height: 36px; flex: none; display: grid; place-items: center; border-radius: var(--radius); background: var(--muted); color: var(--accent); }
  .badge.danger { color: var(--danger); }
  h3 { margin: 0; font-size: var(--text-lg); font-weight: 600; overflow-wrap: anywhere; }
  p { margin: 0; }
  .plain { display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2) var(--space-3); font-size: var(--text-sm); color: var(--warn-fg); background: var(--warn-bg); border: 1px solid var(--warn); border-radius: var(--radius); }
  /* A server or a file can send a long text: it scrolls, the buttons stay. */
  .message { max-height: min(200px, 40vh); overflow: auto; overflow-wrap: anywhere; }
  /* A long name gives way, the address beside it never does. */
  .sub bdi:first-child { display: inline-block; max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; vertical-align: bottom; }
  .sub { margin-top: 2px; font-size: var(--text-help); color: var(--fg-muted); overflow-wrap: anywhere; }
  .connecting { display: flex; flex-direction: column; align-items: center; gap: var(--space-2); }
  /* The whole fingerprint, wrapped (never cut): it is what the user compares with the administrator's. */
  .fp { display: flex; align-items: flex-start; gap: var(--space-2); padding: 10px var(--space-3); background: var(--bg); border-radius: var(--radius); }
  .key { flex: 1; min-width: 0; display: grid; gap: 2px; }
  .key small { font-size: var(--text-sm); color: var(--fg-muted); }
  .fp code { min-width: 0; padding: 0; border: 0; background: none; font-size: var(--text-sm); line-height: 1.5; }
  .fp .icon { width: var(--control-h); height: var(--control-h); margin: -6px -10px -6px 0; flex: none; }
  /* What the host runs by itself, in a box that scrolls; its bar always shows (macOS hides it otherwise). */
  .what { max-height: min(184px, 30vh); overflow: auto; overscroll-behavior: contain; padding: var(--space-2) var(--space-3); background: var(--bg); border: 1px solid var(--line); border-radius: var(--radius); }
  .what.ports { max-height: min(120px, 20vh); }
  /* More below: the last lines fade. */
  .what.more { mask-image: linear-gradient(#000 calc(100% - 56px), transparent calc(100% - 20px)); }
  .what::-webkit-scrollbar { width: 10px; }
  .what::-webkit-scrollbar-thumb { background: var(--fg-muted); background-clip: padding-box; border: 3px solid transparent; border-radius: 5px; }
  .shared { list-style: none; margin: 0; padding: 0; display: grid; gap: var(--space-1); }
  .shared li { display: flex; align-items: center; gap: var(--space-2); }
  .shared.folders li { flex-wrap: wrap; }
  .shared code { padding: 0; border: 0; background: none; }
  .folders code { flex: 1 1 16ch; min-width: 0; padding: 0; border: 0; background: none; }
  .shared li.krb { display: grid; gap: var(--space-1); }
  .krb span { display: flex; align-items: center; gap: var(--space-2); }
  .krb dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 0 var(--space-3); margin: 0 0 0 calc(14px + var(--space-2)); font-size: var(--text-sm); }
  .krb dt { color: var(--fg-muted); }
  .krb dd { margin: 0; overflow-wrap: anywhere; }
  .krb dd.on { color: var(--warn); font-weight: 500; }
  .chip.write { color: var(--warn-fg); background: var(--warn-bg); border-color: var(--warn); }
  .pick { display: inline-flex; align-items: center; gap: var(--space-2); height: var(--control-h); padding: 0 14px; margin-top: var(--space-2); }
  .what ol, .what ul { list-style: none; margin: 0; padding: 0; display: grid; gap: var(--space-1); }
  .what li { display: flex; align-items: center; gap: var(--space-2); min-width: 0; color: var(--fg-muted); }
  .what li.line { align-items: baseline; }
  .what code { min-width: 0; padding: 0; border: 0; background: none; color: var(--fg); font-variant-ligatures: none; }
  .what .line code, .what ul code { white-space: pre-wrap; overflow-wrap: anywhere; }
  .what .n { flex: none; min-width: 2ch; text-align: right; font-size: var(--text-sm); font-variant-numeric: tabular-nums; }
  .what .blank { font-size: var(--text-sm); }
  /* Not plain ASCII (a look-alike letter, an odd space) and folded gaps are seen. */
  .what .odd { color: var(--warn); background: var(--muted); border-radius: 2px; }
  .what .gap { color: var(--fg-muted); background: var(--muted); border-radius: 2px; }
  .what ul li { flex-wrap: wrap; }
  /* A long destination wraps beside its arrow, not under the rule. */
  .what ul code:last-of-type { flex: 1 1 0; min-width: 16ch; }
  .what .mark { margin-left: auto; display: flex; align-items: center; gap: var(--space-1); font-size: var(--text-sm); color: var(--warn); }
  h4 { margin: 0 0 var(--space-2); font-size: var(--text-help); font-weight: 500; color: var(--fg-muted); }
  .box { position: relative; }
  .scroll { position: absolute; inset: auto 0 0; text-align: center; pointer-events: none; }
  .chip { flex: none; padding: 1px 6px; border: 1px solid var(--line); border-radius: var(--radius-sm); font-size: var(--text-sm); color: var(--fg-muted); }
  code { font-family: var(--font-mono); font-size: var(--text-sm); overflow-wrap: anywhere; padding: 12px; background: var(--bg); border: 1px solid var(--line); border-radius: var(--radius); }
  .server { display: grid; gap: var(--space-1); white-space: pre-wrap; }
  .ask { display: grid; gap: var(--space-1); }
  .ask label { max-height: 72px; overflow: auto; overflow-wrap: anywhere; }
  .field { height: 36px; width: 100%; padding: 0 var(--space-3); background: var(--surface); }
  .chk { display: flex; align-items: center; gap: 10px; font-weight: 400; min-height: var(--control-h); }
  .chk input { height: 16px; width: 16px; margin: 0; accent-color: var(--accent); }
  .keys { max-height: min(220px, 40vh); overflow: auto; }
  .keys code { min-width: 0; padding: 0; border: 0; background: none; }
  .keys input { flex: none; }
  .row { display: flex; flex-wrap: wrap; gap: var(--space-2); justify-content: flex-end; }
  .row button, .overlay .connecting button { height: var(--control-h); padding: 0 14px; }
  /* A narrow pane (a grid): the text keeps the width; narrower than a word, the pane scrolls sideways. */
  @container (max-width: 260px) {
    .overlay { padding: var(--space-1); scrollbar-width: thin; }
    .card { min-width: 96px; padding: var(--space-2) var(--space-1); gap: var(--space-2); }
    .tile, .badge { display: none; }
    h3, .server-head .name { font-size: var(--text-md); }
    .server-head .name, .sub bdi:first-child { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .fp { flex-wrap: wrap; padding: var(--space-2); }
    .key { flex-basis: 100%; }
    .fp .icon { margin: 0 0 0 auto; }
    .row button, .overlay .connecting button { flex: 1 1 100%; height: auto; min-height: var(--control-h); padding: var(--space-1); }
    .chk { gap: var(--space-1); }
    /* The address on a line of its own, small enough not to break mid-number. */
    .sub, .server-head .addr { font-size: var(--text-sm); }
    .sub bdi { display: inline-block; max-width: 100%; }
    .what { padding: var(--space-1); }
    .what ul code:last-of-type { flex-basis: 100%; min-width: 0; }
  }
</style>
