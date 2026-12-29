<script lang="ts">
  import { fromAction } from 'svelte/attachments';
  import { onDestroy, onMount, tick } from 'svelte';
  import { isDesktop, api, PROTOCOLS, type ImportPreview, type ImportSource, type RdpImported } from './api';
  import Icon from './Icon.svelte';
  import { dash, selectAll, state as pickState, toggleRow } from './importSelect';
  import { t } from './i18n';
  import { applyPrefs, changedPrefs } from './prefs';
  import { fileLine, prefLine, type Line } from './importChanges';
  import { WINDOWS } from './combo';

  /** Hosts from OpenSSH, mRemoteNG, PuTTY or RDCMan, into a new top-level folder or an existing one.
   *  `mugs`: an export file of Mugs (also the top level, and what it holds beside hosts). */
  let { folders, onclose, mugs = false }: {
    /** Straight to an export file of Mugs (from Settings): no other sources, cancelling the file closes. */
    mugs?: boolean;
    folders: { id: string; label: string }[];
    onclose: (folder: string | null, message?: string) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  /** 1: the source, 2: what to take, 3: done. From Settings there is no step 1. */
  // svelte-ignore state_referenced_locally
  let step = $state<1 | 2 | 3>(mugs ? 2 : 1);
  const STEPS = $derived([...(mugs ? [] : [[1, 'host.import.source'] as const]), [2, 'host.import.step.pick'], [3, 'host.import.step.done']] as const);
  /** What step 3 says and hands to `onclose`. */
  let applied = $state<{ folder: string | null; message: string } | null>(null);
  /** Closed while an import was still running: its result must still reach the tree. */
  let gone = false;
  onDestroy(() => (gone = true));
  onMount(() => {
    dialog.showModal();
    if (mugs) pick('mugs');
  });

  let source = $state<ImportSource | null>(null);
  const bundle = $derived(source === 'mugs' || mugs);
  /** `null`: OpenSSH's own ~/.ssh/config or PuTTY's ~/.putty/sessions. */
  let path = $state<string | null>(null);
  let preview = $state<ImportPreview | null>(null);
  /** mRemoteNG's file password (when the user set one there). Sent only to the backend. */
  let password = $state('');
  let withPasswords = $state(true);
  let folder = $state('');
  /** `''`: a new top-level folder named `folder`; `TOP`: no folder (an export file); else an existing folder's id. */
  let parent = $state('');
  const TOP = 'top';
  /** What of an export file replaces what is here: nothing unless ticked. */
  let takeDefaults = $state(false);
  let takeProgram = $state(false);
  let takeUi = $state(false);
  let takeSnippets = $state(false);
  let error = $state('');
  let busy = $state(false);
  let passwordInput = $state<HTMLInputElement>();
  /** Rows picked for import (indices into `preview.rows`). */
  let picked = $state<Set<number>>(new Set());

  const hostsN = (n: number) => t('host.import.hosts', { n });
  /** What stands at the right of a host's row. */
  const meta = (r: ImportPreview['rows'][number]) => [
    r.protocol && PROTOCOLS[r.protocol].label,
    r.address && `${r.address}${r.port ? `:${r.port}` : ''}`,
    r.user,
    r.hasPassword && t('host.password').toLocaleLowerCase(),
    r.via && `${t('host.import.jump')}: ${r.via}`,
  ].filter(Boolean).join(' · ');

  /** `.rdp` files: no preview, the chosen ones become new hosts at once. */
  let rdp = $state(false);
  /** The folder they go into (`''`: the top level). */
  let rdpInto = $state('');
  let imported = $state<RdpImported | null>(null);
  const importedNote = (r: RdpImported) => t('host.import.done', { hosts: hostsN(r.added.length), folder: folders.find((f) => f.id === rdpInto)?.label ?? t('host.import.top') });
  const result = $derived(applied ?? (imported?.added.length ? { folder: rdpInto || imported.added[0], message: importedNote(imported) } : null));
  /** ×, Esc and the buttons; also after an import that left some files out. */
  function close() {
    onclose(result?.folder ?? null, result?.message);
  }
  function rdpSource() {
    rdp = true;
    step = 2;
    source = path = preview = null;
    error = '';
  }
  async function importRdp() {
    error = '';
    busy = true;
    try {
      const r = await api.rdpImport(rdpInto || null);
      if (!r) return;
      // Kept over another try: what was added before is still reported.
      imported = { added: [...(imported?.added ?? []), ...r.added], failed: r.failed };
      if (gone) return close();
      if (imported.added.length) step = 3;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  /** A newly chosen source or file: nothing chosen for the last one carries over. */
  function start(s: ImportSource, p: string | null) {
    rdp = false;
    preview = null;
    picked = new Set();
    parent = folder = password = '';
    withPasswords = true;
    takeDefaults = takeProgram = takeUi = takeSnippets = false;
    load(s, p);
  }

  async function load(s: ImportSource, p: string | null) {
    source = s;
    path = p;
    error = '';
    busy = true;
    try {
      preview = await api.importPreview(s, p !== null, password || null);
      step = 2;
      picked = selectAll(preview.rows);
      takeDefaults = takeProgram = takeUi = takeSnippets = false;
      folder ||= t('host.import.from', { source: { mremoteng: 'mRemoteNG', 'ssh-config': '~/.ssh/config', mugs: 'Mugs', putty: 'PuTTY', rdcman: 'RDCMan' }[s] });
      if (preview.passwords === 'needPassword' || preview.passwords === 'wrongPassword') {
        await tick();
        passwordInput?.focus();
      }
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function pick(s: ImportSource) {
    error = '';
    try {
      const p = await api.importPick(s);
      if (p) {
        start(s, p);
      } else if (mugs && !preview) {
        onclose(null);
      }
    } catch (e) {
      error = String(e);
    }
  }

  async function apply() {
    if (!source || !preview) return;
    error = '';
    busy = true;
    try {
      const ui = preview.mugs?.ui;
      const id = await api.importApply({
        source, picked: path !== null, password: password || null, hash: preview.hash,
        // An export file always brings its passwords.
        withPasswords: bundle || (withPasswords && preview.passwords === 'read'),
        folder: parent || noHosts ? null : folder.trim(), parent: !noHosts && parent && parent !== TOP ? parent : null,
        selected: preview.hosts ? selected : null,
        take: bundle ? { defaults: takeDefaults, program: takeProgram, snippets: takeSnippets } : undefined,
      });
      if (ui && takeUi) applyPrefs(ui);
      const into = parent === TOP ? t('host.import.top') : parent ? folders.find((f) => f.id === parent)?.label ?? '' : folder.trim();
      applied = { folder: id, message: noHosts ? t('host.import.imported') : t('host.import.done', { hosts: hostsN(count), folder: into }) };
      if (gone) return close();
      step = 3;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  const all = $derived(preview ? pickState(preview.rows, picked) : false);
  // Past the preview's rows the file is imported whole: single rows cannot be picked then, the count is the file's.
  const more = $derived(!!preview?.more);
  const count = $derived(more ? (preview?.hosts ?? 0) : picked.size);
  const selected = $derived(more || all === true ? null : [...picked].sort((a, b) => a - b));
  /** An export file with no hosts to take: only its maps, commands and settings. */
  const noHosts = $derived(bundle && !count);
  const withPassword = $derived(preview?.rows.filter((r) => r.hasPassword).length ?? 0);
  const changes = $derived(preview?.mugs?.changes ?? []);
  const defaultLines = $derived(changes.filter((c) => c.section !== 'program').map(fileLine));
  const programLines = $derived(changes.filter((c) => c.section === 'program').map(fileLine));
  const uiLines = $derived(preview?.mugs ? changedPrefs(preview.mugs.ui).map(prefLine) : []);
</script>

{#snippet diff(lines: Line[], open: boolean)}
  <details class="diff" {open}>
    <summary>{t('host.import.changes', { n: lines.length })}</summary>
    <ul class="skipped">
      {#each lines as l, n (n)}
        <li>{#if l.section === 'rdp'}<span class="group">RDP</span>{/if}<strong>{l.name}</strong>:
          {#if l.from === l.to}{t('host.import.changed')}{:else}<bdi>{l.from}</bdi> → <bdi>{l.to}</bdi>{/if}</li>
      {/each}
    </ul>
  </details>
{/snippet}

<dialog bind:this={dialog} class={{ loaded: !!preview }} aria-label={t(bundle ? 'host.import.fileTitle' : 'host.import.title')} oncancel={(e) => { e.preventDefault(); close(); }} onclose={close}>
  <ol class="steps">
    {#each STEPS as [n, key] (n)}
      <li class={{ done: n < step, now: n === step }} aria-current={n === step ? 'step' : undefined}>{t(key)}</li>
    {/each}
  </ol>
  <div class="body">
    {#if step === 1}
    <div class="sources" role="group" aria-label={t('host.import.source')}>
      <button type="button" aria-pressed={source === 'ssh-config' && !path} class="src" disabled={busy} onclick={() => start('ssh-config', null)}>
        ~/.ssh/config<small>{source === 'ssh-config' && !path && preview?.hosts ? hostsN(preview.hosts) : t('host.import.defaultFile')}</small></button>
      <button type="button" aria-pressed={source === 'ssh-config' && !!path} class="src" disabled={busy} onclick={() => pick('ssh-config')}>
        {t('host.import.otherFile')}<small>{source === 'ssh-config' && path && preview?.hosts ? hostsN(preview.hosts) : t('host.import.pickFile')}</small></button>
      <button type="button" aria-pressed={source === 'mremoteng'} class="src" disabled={busy} onclick={() => pick('mremoteng')}>
        mRemoteNG…<small>{source === 'mremoteng' && preview?.hosts ? hostsN(preview.hosts) : 'confCons.xml'}</small></button>
      <button type="button" aria-pressed={source === 'putty' && !!path} class="src" disabled={busy} onclick={() => pick('putty')}>
        PuTTY…<small>{source === 'putty' && path && preview?.hosts ? hostsN(preview.hosts) : t('host.import.puttyReg')}</small></button>
      {#if !WINDOWS}
        <button type="button" aria-pressed={source === 'putty' && !path} class="src" disabled={busy} onclick={() => start('putty', null)}>
          ~/.putty/sessions<small>{source === 'putty' && !path && preview?.hosts ? hostsN(preview.hosts) : t('host.import.puttySessions')}</small></button>
      {/if}
      <button type="button" aria-pressed={source === 'rdcman'} class="src" disabled={busy} onclick={() => pick('rdcman')}>
        RDCMan…<small>{source === 'rdcman' && preview?.hosts ? hostsN(preview.hosts) : '.rdg'}</small></button>
      <button type="button" aria-pressed={source === 'mugs'} class="src" disabled={busy} onclick={() => pick('mugs')}>
        Mugs…<small>{source === 'mugs' && preview?.hosts ? hostsN(preview.hosts) : t('host.import.exportFile')}</small></button>
      <button type="button" aria-pressed={rdp} class="src" disabled={busy} onclick={rdpSource}>
        .rdp<small>{t('host.import.rdpFiles')}</small></button>
    </div>
    {/if}

    {#if busy}<p class="hint" role="status">{t('host.import.loading')}</p>{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    {#if step === 3 && result}
      <p class="result" id="import-result"><span class="mark" aria-hidden="true"><Icon name="check" size={16} /></span>{result.message}</p>
    {:else if step === 2 && preview && source}
      {#if preview.passwords === 'needPassword' || preview.passwords === 'wrongPassword'}
        <form class="ask" onsubmit={(e) => { e.preventDefault(); load(source!, path); }}>
          <input type="password" aria-label={t(bundle ? 'host.import.filePassword' : 'host.import.password')} placeholder={t(bundle ? 'host.import.filePassword' : 'host.import.password')} bind:this={passwordInput} bind:value={password} autocomplete="off" />
          <button type="submit" disabled={!password}>{t('host.import.read')}</button>
          {#if preview.passwords === 'wrongPassword'}<span class="error" role="alert">{t('host.import.wrongPassword')}</span>{/if}
        </form>
      {:else if preview.passwords === 'unsupported'}
        <p class="warn" role="note">{t('host.import.unsupported')}</p>
      {:else if preview.passwords === 'read' && withPassword && !bundle}
        <label class="chk"><input type="checkbox" bind:checked={withPasswords} />{t('host.import.withPasswords', { hosts: hostsN(withPassword) })}</label>
      {/if}

      {#if preview.rows.length}
        <div class="table">
          <label class="pick all">
            <input type="checkbox" {@attach fromAction(dash, () => all)} checked={all === true} disabled={more}
              onchange={(e) => (picked = e.currentTarget.checked ? selectAll(preview!.rows) : new Set())} />
            {t('host.import.all')}
          </label>
          {#each preview.rows as r, i (i)}
            {const st = $derived(pickState(preview.rows, picked, i))}
            <label class="pick" style:padding-left="{r.depth * 20}px">
              <input type="checkbox" {@attach fromAction(dash, () => st)} checked={st === true} disabled={more} onchange={() => (picked = toggleRow(preview!.rows, picked, i))} />
              {#if r.folder}<Icon name="folder" size={14} />{/if}
              <b>{r.name}</b>
              {#if r.exists}<span class="dup">{t('host.import.exists')}</span>{/if}
              {#if r.hasNotes}<span class="muted" role="img" title={t('host.import.hasNote')} aria-label={t('host.import.hasNote')}><Icon name="notes" size={12} /></span>{/if}
              <small>{meta(r)}</small>
            </label>
          {/each}
          {#if preview.more}<p class="hint pad">{t('host.import.firstRows', { n: preview.rows.length })}</p>{/if}
        </div>
      {/if}

      {#if preview.mugs}
        {const x = $derived(preview.mugs)}
        {const addons = $derived(x.addons)}
        {#if x.keymaps.length}
          <details>
            <summary>{t('host.import.keymaps', { n: x.keymaps.length })}{#if x.keymaps.some((i) => i.exists)} <span class="dup">{t('host.import.exists')}</span>{/if}</summary>
            <ul class="skipped">{#each x.keymaps as i, n (n)}<li>{i.name}{#if i.exists} <span class="dup">{t('host.import.exists')}</span>{/if}</li>{/each}</ul>
          </details>
        {/if}
        {#if x.snippets.length}
          <details>
            <summary>{t('host.import.snippets', { n: x.snippets.length })}{#if x.snippets.some((i) => i.exists)} <span class="dup">{t('host.import.exists')}</span>{/if}</summary>
            <ul class="skipped">
              {#each x.snippets as i, n (n)}
                <li><bdi>{i.name}</bdi>{#if i.enter} <kbd>Enter</kbd>{/if}{#if i.exists} <span class="dup">{t('host.import.exists')}</span>{/if}<pre dir="ltr">{i.text}</pre></li>
              {/each}
            </ul>
          </details>
          <label class="chk"><input type="checkbox" bind:checked={takeSnippets} />{t('host.import.takeSnippets')}</label>
        {/if}
        {#if defaultLines.length}
          <label class="chk"><input type="checkbox" bind:checked={takeDefaults} />{t('host.import.takeDefaults')}</label>
          {@render diff(defaultLines, takeDefaults)}
        {/if}
        {#if programLines.length || addons.some((i) => !i.exists)}
          <label class="chk"><input type="checkbox" bind:checked={takeProgram} />{t('host.import.takeProgram')}</label>
          {#if programLines.length}{@render diff(programLines, takeProgram)}{/if}
        {/if}
        {#if addons.length}
          <details>
            <summary>{t('addons.import', { n: addons.length })}{#if addons.some((i) => i.exists)} <span class="dup">{t('host.import.exists')}</span>{/if}</summary>
            <ul class="skipped">{#each addons as i, n (n)}<li><bdi>{i.name}</bdi>{#if i.exists} <span class="dup">{t('host.import.exists')}</span>{/if}</li>{/each}</ul>
          </details>
        {/if}
        {#if uiLines.length}
          <label class="chk"><input type="checkbox" bind:checked={takeUi} />{t('host.import.takeUi')}</label>
          {@render diff(uiLines, takeUi)}
        {/if}
      {/if}

      {#if preview.skipped.length}
        <details>
          <summary>{t('host.import.skipped', { n: preview.skipped.length })}</summary>
          <ul class="skipped">{#each preview.skipped as s, i (i)}<li><strong>{s.name}</strong>: {s.why}</li>{/each}</ul>
        </details>
      {/if}
    {/if}
    {#if rdp && imported?.failed.length}
      <div role="alert">
        <strong>{t('host.import.failed', { n: imported.failed.length })}</strong>
        <ul class="skipped">{#each imported.failed as f, i (i)}<li><bdi>{f.file}</bdi>: {f.reason}</li>{/each}</ul>
      </div>
    {/if}
    {#if step === 2 && rdp}
      <div class="dest">
        <label for="imp-rdp">{t('host.import.into')}</label>
        <select id="imp-rdp" bind:value={rdpInto} disabled={busy}>
          <option value="">{t('host.import.top')}</option>
          {#each folders as f (f.id)}<option value={f.id}>{f.label}</option>{/each}
        </select>
      </div>
    {:else if step === 2 && (preview?.hosts || preview?.mugs) && !noHosts}
      <div class="dest">
        <label for="imp-parent">{t('host.import.into')}</label>
        <select id="imp-parent" bind:value={parent}>
          <option value="">{t('host.newFolder')}</option>
          {#if bundle}<option value={TOP}>{t('host.import.top')}</option>{/if}
          {#each folders as f (f.id)}<option value={f.id}>{f.label}</option>{/each}
        </select>
        {#if !parent}<input id="imp-folder" aria-label={t('host.import.folderName')} placeholder={t('host.newFolder')} bind:value={folder} required maxlength="200" />{/if}
      </div>
    {/if}
  </div>
  {#if step === 1}
    <footer><span class="actions"><button type="button" onclick={close}>{t('host.cancel')}</button></span></footer>
  {:else if step === 3}
    <footer>
      <span class="actions">
        {#if rdp && imported?.failed.length}<button type="button" disabled={busy} onclick={importRdp}>{t('host.import.pickFiles')}</button>{/if}
        <button type="button" class="primary" aria-describedby="import-result" {@attach (el: HTMLButtonElement) => el.focus()} onclick={close}>{t('host.import.close')}</button>
      </span>
    </footer>
  {:else if step === 2}
    <footer>
      <button type="button" onclick={close}>{t(imported ? 'host.import.close' : 'host.cancel')}</button>
      <span class="actions">
        {#if !mugs}<button type="button" disabled={busy} onclick={() => { step = 1; error = ''; imported = null; }}>{t('host.import.back')}</button>{/if}
        {#if rdp}
          <button type="button" class="primary" disabled={busy} onclick={importRdp}>{t('host.import.pickFiles')}</button>
        {:else if preview?.hosts || preview?.mugs}
          <button type="button" class="primary" disabled={busy || (!noHosts && !parent && !folder.trim()) || (!count && !bundle)} onclick={apply}>{noHosts ? t('host.import.plain') : t('host.import.apply', { hosts: hostsN(count) })}</button>
        {/if}
      </span>
    </footer>
  {/if}
</dialog>

<style>
  dialog {
    width: min(560px, calc(100vw - 32px)); max-height: calc(100vh - 32px); padding: 0; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  dialog[open] { display: flex; flex-direction: column; }
  /* flex-basis auto: with basis 0 WebKit (the macOS app) squeezes the body to nothing in an auto-height dialog. */
  .body { flex: 1 1 auto; padding: 14px var(--space-5) 4px; display: flex; flex-direction: column; gap: var(--space-4); overflow: auto; min-height: 0; }
  .hint { margin: 0; }
  .steps { display: flex; gap: var(--space-2); list-style: none; margin: 0; padding: var(--space-5) var(--space-5) 0; }
  .steps li { flex: 1; padding-top: var(--space-1); border-top: 3px solid var(--line); font-size: var(--text-help); color: var(--fg-muted); }
  .steps li.done { border-color: var(--logo-mug, var(--ok)); }
  .steps li.now { border-color: var(--fg); color: var(--fg); font-weight: 600; }
  .result { display: flex; align-items: center; gap: var(--space-3); margin: 0; overflow-wrap: anywhere; }
  .mark { display: inline-grid; color: var(--ok); }
  .pad { padding: var(--space-2) var(--space-3); }
  .sources { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--space-3); }
  .src {
    height: auto; min-height: 56px; padding: var(--space-3) var(--space-4); display: grid; align-content: center; gap: 2px; text-align: left; border-radius: var(--radius); overflow: hidden;
  }
  .src small { font-size: var(--text-sm); font-weight: 400; color: var(--fg-muted); }
  .src[aria-pressed='true'] { border-color: var(--accent); background: var(--selection); }
  .ask { display: flex; align-items: center; gap: var(--space-3); flex-wrap: wrap; }
  .ask input { width: 280px; max-width: 100%; height: var(--control-h); }
  .ask button, footer button { height: var(--control-h); }
  .warn { margin: 0; padding: var(--space-2) var(--space-3); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); font-size: var(--text-help); }
  .chk { display: flex; align-items: center; gap: 10px; font-weight: 400; }
  .chk input, .pick input { height: 16px; width: 16px; margin: 0; accent-color: var(--accent); }
  .table { flex: none; max-height: 40vh; overflow: auto; margin: 0 -4px; padding: 0 4px; }
  .pick { display: flex; flex-wrap: wrap; align-items: center; gap: 2px 10px; min-height: var(--control-h); padding: 2px 0; font-weight: 400; cursor: pointer; }
  .pick input { flex: none; }
  .pick b { font-weight: 600; min-width: 0; overflow-wrap: anywhere; }
  .pick small { margin-left: auto; min-width: 0; font-size: var(--text-sm); color: var(--fg-muted); overflow-wrap: anywhere; }
  summary { cursor: pointer; list-style: none; display: flex; align-items: center; gap: var(--space-2); }
  summary::-webkit-details-marker { display: none; }
  summary::before { content: '›'; color: var(--fg-muted); transition: transform var(--dur-fast) var(--ease); }
  details[open] > summary::before { transform: rotate(90deg); }
  .dest { display: grid; gap: var(--space-1); }
  .dest label { font-weight: 400; color: var(--fg-muted); }
  .dest :is(input, select) { width: 100%; height: var(--control-h); }
  summary .dup { margin-left: var(--space-2); }
  .skipped kbd { margin-left: var(--space-2); }
  pre { margin: 2px 0 var(--space-2); white-space: pre-wrap; word-break: break-all; font-family: var(--font-mono); color: var(--fg); }
  .dup { font-size: var(--text-sm); font-weight: 400; padding: 0 6px; border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); }
  .muted { color: var(--fg-muted); display: inline-grid; }
  footer { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); padding: 10px var(--space-5) var(--space-5); }
  footer button { white-space: nowrap; }
  .actions { display: flex; gap: var(--space-2); margin-left: auto; }
  /* Under its box, lined up with the box's text. */
  .diff { margin: calc(-1 * var(--space-2)) 0 0 26px; font-size: var(--text-sm); }
  .diff li { overflow-wrap: anywhere; }
  .group { margin-right: var(--space-2); font-weight: 600; }
  .skipped { margin: var(--space-2) 0 0; padding-left: 18px; font-size: var(--text-sm); color: var(--fg-muted); }
</style>
