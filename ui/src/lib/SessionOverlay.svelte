<script lang="ts">
  import { tick } from 'svelte';
  import type { Connection } from './connection.svelte';
  import Icon from './Icon.svelte';
  import PasswordField from './PasswordField.svelte';
  import { api } from './api';
  import { t } from './i18n';

  let { conn, cert = false, ongiveup }: {
    conn: Connection;
    /** RDP: the server's certificate (not a host key) changed. */
    cert?: boolean;
    /** Cancel in a question (password, key, user): the tab closes. */
    ongiveup?: () => void;
  } = $props();
  let user = $state('');
  let password = $state('');
  let save = $state(false);
  let copied = $state(false);
  let overlayEl: HTMLDivElement | undefined = $state();
  let userEl: HTMLInputElement | undefined = $state();
  let pwEl: HTMLInputElement | undefined = $state();
  /** `user@address` of the host a login window asks about (like the address under the key window's title). */
  let who = $state('');
  $effect(() => {
    const p = conn.problem;
    if (p?.kind !== 'needUser' && p?.kind !== 'authFailed' && p?.kind !== 'keyPassphrase') { who = ''; return; }
    let current = true;
    api.details(p.hostId).then((d) => { if (current) who = `${d.own.username ? `${d.own.username}@` : ''}${d.address ?? ''}`; }).catch(() => (who = ''));
    return () => (current = false);
  });
  let trustEl: HTMLDivElement | undefined = $state();

  // Each question starts clean; "Zapisz w hoście" starts unticked (kept only when the same host was ticked before).
  $effect(() => {
    // Nothing is preselected on the key question: the card takes the focus (Esc works, Enter trusts nothing).
    if (conn.stage === 'trust') tick().then(() => trustEl?.focus());
    if (conn.stage === 'password' || conn.stage === 'passphrase' || conn.stage === 'user') {
      user = '';
      password = '';
      save = conn.saving;
      tick().then(() => (userEl ?? pwEl)?.focus());
    }
  });

  /** Not now: the tab closes (or, without `ongiveup`, ends with "Połącz ponownie"); nothing
   *  typed is kept. */
  function giveUp() {
    user = password = '';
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

  const asking = $derived(['trust', 'user', 'password', 'passphrase'].includes(conn.stage));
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

<svelte:window onkeydown={esc} />

{#if conn.stage !== 'open'}
  {@const problem = conn.problem}
  <div class="overlay" role="status" bind:this={overlayEl}>
    {#if conn.stage === 'connecting'}
      <div class="connecting">
        <p>{t('session.connecting')}</p>
        <button type="button" onclick={() => conn.cancel()}>{t('session.stop')}</button>
      </div>
    {:else if conn.stage === 'trust' && problem?.kind === 'unknownHostKey'}
      <div class="card" role="dialog" tabindex="-1" aria-labelledby="ov-t" bind:this={trustEl}>
        <div class="head">
          <span class="badge"><Icon name="key" size={16} /></span>
          <div><h3 id="ov-t">{t('session.trust.title')}</h3><p class="sub">{problem.host} · {problem.address}</p></div>
        </div>
        <div class="fp">
          <span class="chip">{problem.keyType}</span>
          <code>{problem.fingerprint}</code>
          <button type="button" class="icon" aria-label={t('session.trust.copy')} title={t(copied ? 'session.trust.copied' : 'session.trust.copy')}
            onclick={() => copy(problem.fingerprint)}><Icon name={copied ? 'check' : 'copy'} size={16} /></button>
        </div>
        <div class="row"><button type="button" onclick={giveUp}>{t('session.cancel')}</button><button class="primary" onclick={() => conn.trustAndRetry()}>{t('session.trust.ok')}</button></div>
      </div>
    {:else if conn.stage === 'changed' && problem?.kind === 'hostKeyChanged'}
      <div class="card danger-card" role="alert">
        <div class="head">
          <span class="badge danger"><Icon name="alert" size={16} /></span>
          <h3>{t(cert ? 'session.changed.cert' : 'session.changed.key', { host: problem.host })}</h3>
        </div>
        <p>{t('session.changed.text')}</p>
        <code>{problem.fingerprint}</code>
        <p class="hint">{problem.userFile ? t('session.changed.hintFile', { line: problem.line }) : t('session.changed.hintSettings')}</p>
      </div>
    {:else if (conn.stage === 'user' && problem?.kind === 'needUser') || (conn.stage === 'password' && problem?.kind === 'authFailed')}
      {@const both = problem.kind === 'needUser'}
      <form class="card login" aria-labelledby="ov-t" onsubmit={submit}>
        <div><h3 id="ov-t">{t('session.login.title', { host: problem.host })}</h3>{#if who}<p class="sub">{who}</p>{/if}</div>
        {#if problem.kind === 'authFailed' && problem.triedPassword}<p class="error" role="alert">{t('session.login.failed')}</p>{/if}
        {#if both}
          <input class="field" aria-label={t('session.login.user')} placeholder={t('session.login.user')} autocomplete="off" spellcheck="false" maxlength="256" required bind:this={userEl} bind:value={user} />
        {/if}
        <PasswordField id="ov-pw" label={t('session.login.password')} autocomplete="current-password" maxlength={1024} required={!both} bind:value={password} bind:input={pwEl} />
        <label class="chk"><input type="checkbox" bind:checked={save} />{t('session.login.save')}</label>
        {@render actions(t('session.connect'))}
      </form>
    {:else if conn.stage === 'passphrase' && problem?.kind === 'keyPassphrase'}
      <form class="card login" aria-labelledby="ov-t" onsubmit={submit}>
        <div><h3 id="ov-t">{t('session.passphrase.title', { host: problem.host })}</h3>{#if who}<p class="sub">{who}</p>{/if}</div>
        {#if problem.wrong}<p class="error" role="alert">{t('session.passphrase.wrong')}</p>{/if}
        <PasswordField id="ov-pk" label={t('session.passphrase')} autocomplete="current-password" maxlength={1024} bind:value={password} bind:input={pwEl} />
        {@render actions(t('session.connect'))}
      </form>
    {:else if conn.stage === 'retry'}
      <div class="card" role="status">
        <p>{t('session.retry.text', { message: conn.message, s: conn.countdown, try: conn.retries })}</p>
        <div class="row"><button type="button" onclick={() => conn.stopRetrying()}>{t('session.retry.stop')}</button>
          <button class="primary" type="button" onclick={() => conn.retryNow()}>{t('session.retry.now')}</button></div>
      </div>
    {:else}
      <div class="card">
        <p class:error={conn.stage === 'error'}>{conn.message}</p>
        <div class="row"><button onclick={() => conn.connect()}>{t('session.reconnect')}</button></div>
      </div>
    {/if}
  </div>
{/if}

{#if conn.stage === 'open' && conn.saveError}
  <div class="save-error" role="alert">
    <span>{conn.saveError}</span>
    <button type="button" class="icon" aria-label={t('session.close')} title={t('session.close')} onclick={() => (conn.saveError = '')}><Icon name="x" size={16} /></button>
  </div>
{/if}

<style>
  .save-error {
    position: absolute; left: var(--space-3); right: var(--space-3); bottom: var(--space-3); display: flex; align-items: center; gap: var(--space-2);
    padding: var(--space-1) var(--space-1) var(--space-1) var(--space-3); background: var(--surface); color: var(--danger);
    border: 1px solid var(--danger); border-radius: var(--radius); font-size: var(--text-help); overflow-wrap: anywhere;
  }
  .save-error span { flex: 1; min-width: 0; }
  .save-error .icon { width: var(--control-h); height: var(--control-h); flex: none; }
  .overlay {
    position: absolute; inset: 0; display: grid; place-items: center; padding: var(--space-3);
    background: var(--scrim-strong);
    /* Small panes (a 4 × 4 grid): the card scrolls instead of hiding its buttons. */
    overflow: auto;
  }
  .card {
    width: min(420px, 100%); display: grid; gap: var(--space-4); padding: var(--space-6); margin: auto;
    background: var(--surface); color: var(--fg); border: 1px solid var(--line); border-radius: var(--radius-xl);
    box-shadow: var(--shadow-modal);
  }
  .card:focus { outline: none; }
  .login { width: min(380px, 100%); gap: var(--space-3); }
  .danger-card { border-color: var(--danger); }
  .danger-card h3 { color: var(--danger); }
  .head { display: flex; align-items: center; gap: var(--space-3); }
  .badge { width: 36px; height: 36px; flex: none; display: grid; place-items: center; border-radius: var(--radius); background: var(--muted); color: var(--accent); }
  .badge.danger { color: var(--danger); }
  h3 { margin: 0; font-size: var(--text-lg); font-weight: 600; overflow-wrap: anywhere; }
  p { margin: 0; }
  .sub { margin-top: 2px; font-size: var(--text-help); color: var(--fg-muted); overflow-wrap: anywhere; }
  .connecting { display: flex; flex-direction: column; align-items: center; gap: var(--space-2); }
  /* The whole fingerprint, wrapped (never cut): it is what the user compares with the administrator's. */
  .fp { display: flex; align-items: flex-start; gap: var(--space-2); padding: var(--space-3) var(--space-4); background: var(--bg); border: 1px solid var(--line); border-radius: var(--radius); }
  .fp code { flex: 1; min-width: 0; padding: 0; border: 0; background: none; font-size: var(--text-help); line-height: 1.5; }
  .fp .icon { width: var(--control-h); height: var(--control-h); margin: -6px -10px -6px 0; flex: none; }
  .chip { flex: none; padding: 1px 6px; border: 1px solid var(--line); border-radius: var(--radius-sm); font-size: var(--text-sm); color: var(--fg-muted); }
  code { font-family: var(--font-mono); font-size: var(--text-sm); overflow-wrap: anywhere; padding: 12px; background: var(--bg); border: 1px solid var(--line); border-radius: var(--radius); }
  .field { height: 40px; width: 100%; padding: 0 var(--space-3); }
  .chk { display: flex; align-items: center; gap: 10px; font-weight: 400; min-height: var(--control-h); }
  .chk input { height: 16px; width: 16px; margin: 0; accent-color: var(--accent); }
  .row { display: flex; flex-wrap: wrap; gap: var(--space-2); justify-content: flex-end; }
  .row button, .overlay .connecting button { height: var(--control-h); padding: 0 14px; }
</style>
