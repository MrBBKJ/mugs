<script lang="ts">
  import { fromAction } from 'svelte/attachments';
  import { onMount, tick } from 'svelte';
  import { api, PROTOCOLS, type ImportPreview, type ImportSource } from './api';
  import Icon from './Icon.svelte';
  import { selectAll, state as pickState, toggleRow } from './importSelect';
  import { t } from './i18n';

  /** Hosts from OpenSSH's ~/.ssh/config or an mRemoteNG file, into a new top-level folder or an existing one. */
  let { folders, onclose }: {
    folders: { id: string; label: string }[];
    onclose: (folder: string | null, message?: string) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  onMount(() => dialog.showModal());

  let source = $state<ImportSource | null>(null);
  /** `null`: OpenSSH's own ~/.ssh/config. */
  let path = $state<string | null>(null);
  let preview = $state<ImportPreview | null>(null);
  /** mRemoteNG's file password (when the user set one there). Sent only to the backend. */
  let password = $state('');
  let withPasswords = $state(true);
  let folder = $state('');
  /** `''`: a new top-level folder named `folder`; else the id of an existing folder. */
  let parent = $state('');
  let error = $state('');
  let busy = $state(false);
  let passwordInput = $state<HTMLInputElement>();
  /** Rows picked for import (indices into `preview.rows`). */
  let picked = $state<Set<number>>(new Set());

  const hostsN = (n: number) => t('host.import.hosts', { n });

  async function load(s: ImportSource, p: string | null) {
    source = s;
    path = p;
    error = '';
    busy = true;
    try {
      preview = await api.importPreview(s, p !== null, password || null);
      picked = selectAll(preview.rows);
      folder ||= t('host.import.from', { source: s === 'mremoteng' ? 'mRemoteNG' : '~/.ssh/config' });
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
    const p = await api.importPick(s);
    if (p) {
      password = '';
      await load(s, p);
    }
  }

  async function apply() {
    if (!source || !preview) return;
    error = '';
    busy = true;
    try {
      const id = await api.importApply({
        source, picked: path !== null, password: password || null, hash: preview.hash,
        withPasswords: withPasswords && preview.passwords === 'read',
        folder: parent ? null : folder.trim(), parent: parent || null, selected,
      });
      const into = parent ? folders.find((f) => f.id === parent)?.label ?? '' : folder.trim();
      onclose(id, t('host.import.done', { hosts: hostsN(count), folder: into }));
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
  /** Half-picked folder: the box shows a dash. */
  function dash(node: HTMLInputElement, v: boolean | null) {
    node.indeterminate = v === null;
    return { update: (n: boolean | null) => { node.indeterminate = n === null; } };
  }
  const withPassword = $derived(preview?.rows.filter((r) => r.hasPassword).length ?? 0);
</script>

<dialog bind:this={dialog} class={{ loaded: !!preview }} aria-labelledby="import-title" oncancel={(e) => { e.preventDefault(); onclose(null); }}>
  <header>
    <h2 id="import-title">{t('host.import.title')}</h2>
    <button type="button" class="icon x" aria-label={t('host.import.close')} title={t('host.import.closeEsc')} onclick={() => onclose(null)}><Icon name="x" size={16} /></button>
  </header>
  <div class="body">
    <div class="sources" role="radiogroup" aria-label={t('host.import.source')}>
      <button type="button" role="radio" aria-checked={source === 'ssh-config' && !path} class="src" onclick={() => { password = ''; load('ssh-config', null); }}>
        ~/.ssh/config<small>{source === 'ssh-config' && !path && preview?.hosts ? hostsN(preview.hosts) : t('host.import.defaultFile')}</small></button>
      <button type="button" role="radio" aria-checked={source === 'ssh-config' && !!path} class="src" onclick={() => pick('ssh-config')}>
        {t('host.import.otherFile')}<small>{source === 'ssh-config' && path && preview?.hosts ? hostsN(preview.hosts) : t('host.import.pickFile')}</small></button>
      <button type="button" role="radio" aria-checked={source === 'mremoteng'} class="src" onclick={() => pick('mremoteng')}>
        mRemoteNG…<small>{source === 'mremoteng' && preview?.hosts ? hostsN(preview.hosts) : 'confCons.xml'}</small></button>
    </div>

    {#if busy}<p class="hint" role="status">{t('host.import.loading')}</p>{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}

    {#if preview && source}
      {#if preview.passwords === 'needPassword' || preview.passwords === 'wrongPassword'}
        <form class="ask" onsubmit={(e) => { e.preventDefault(); load(source!, path); }}>
          <input type="password" aria-label={t('host.import.password')} placeholder={t('host.import.password')} bind:this={passwordInput} bind:value={password} autocomplete="off" />
          <button type="submit" disabled={!password}>{t('host.import.read')}</button>
          {#if preview.passwords === 'wrongPassword'}<span class="error" role="alert">{t('host.import.wrongPassword')}</span>{/if}
        </form>
      {:else if preview.passwords === 'unsupported'}
        <p class="warn" role="note">{t('host.import.unsupported')}</p>
      {:else if preview.passwords === 'read' && withPassword}
        <label class="chk"><input type="checkbox" bind:checked={withPasswords} />{t('host.import.withPasswords', { hosts: hostsN(withPassword) })}</label>
      {/if}

      {#if preview.rows.length}
        <div class="table">
          <table>
            <thead><tr>
              <th class="cb"><input type="checkbox" {@attach fromAction(dash, () => all)} checked={all === true} aria-label={t('host.import.all')} disabled={more}
                onchange={(e) => (picked = e.currentTarget.checked ? selectAll(preview!.rows) : new Set())} /></th>
              <th>{t('host.name')}</th><th>{t('host.address')}</th><th>{t('host.protocol')}</th><th>{t('host.user')}</th>{#if withPassword}<th>{t('host.password')}</th>{/if}<th>{t('host.import.jump')}</th>
            </tr></thead>
            <tbody>
              {#each preview.rows as r, i (i)}
                {const st = $derived(pickState(preview.rows, picked, i))}
                <tr class={{ folder: r.folder, off: st === false }}>
                  <td class="cb"><input type="checkbox" {@attach fromAction(dash, () => st)} checked={st === true} aria-label={r.name} disabled={more} onchange={() => (picked = toggleRow(preview!.rows, picked, i))} /></td>
                  <td style:padding-left="{8 + r.depth * 16}px">
                    <span class="nm"><Icon name={r.folder ? 'folder' : r.protocol === 'rdp' ? 'monitor' : 'terminal'} size={14} />{r.name}
                      {#if r.hasNotes}<span class="muted" title={t('host.import.hasNote')}><Icon name="notes" size={12} /></span>{/if}</span>
                  </td>
                  <td class="mono">{r.address ?? ''}{r.port ? `:${r.port}` : ''}</td>
                  <td class="mono">{r.protocol ? PROTOCOLS[r.protocol].label : ''}</td>
                  <td class="mono">{r.user ?? ''}</td>
                  {#if withPassword}<td class="mono">{r.hasPassword ? t('host.yes') : ''}</td>{/if}
                  <td class="mono">{r.via ?? ''}</td>
                </tr>
              {/each}
            </tbody>
          </table>
          {#if preview.more}<p class="hint pad">{t('host.import.firstRows', { n: preview.rows.length })}</p>{/if}
        </div>
      {/if}

      {#if preview.skipped.length}
        <details>
          <summary>{t('host.import.skipped', { n: preview.skipped.length })}</summary>
          <ul class="skipped">{#each preview.skipped as s, i (i)}<li><strong>{s.name}</strong>: {s.why}</li>{/each}</ul>
        </details>
      {/if}
    {/if}
  </div>
  {#if preview?.hosts}
    <footer>
      <label for="imp-parent">{t('host.import.into')}</label>
      <select id="imp-parent" bind:value={parent}>
        <option value="">{t('host.newFolder')}</option>
        {#each folders as f (f.id)}<option value={f.id}>{f.label}</option>{/each}
      </select>
      {#if !parent}<input id="imp-folder" aria-label={t('host.import.folderName')} placeholder={t('host.newFolder')} bind:value={folder} required maxlength="200" />{/if}
      <span class="spacer"></span>
      <button type="button" onclick={() => onclose(null)}>{t('host.cancel')}</button>
      <button type="button" class="primary" disabled={busy || (!parent && !folder.trim()) || !count} onclick={apply}>{t('host.import.apply', { hosts: hostsN(count) })}</button>
    </footer>
  {/if}
</dialog>

<style>
  dialog {
    width: min(820px, calc(100vw - 32px)); max-height: calc(100vh - 32px); padding: 0; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  dialog[open] { display: flex; flex-direction: column; }
  /* Fits its content; the table scrolls inside once it is taller than the window. */
  header { display: flex; align-items: center; padding: var(--space-3) var(--space-4) var(--space-3) var(--space-6); border-bottom: 1px solid var(--line); }
  header h2 { margin: 0; flex: 1; font-size: var(--text-lg); font-weight: 600; }
  .x { width: var(--control-h); height: var(--control-h); }
  /* flex-basis auto: with basis 0 WebKit (the macOS app) squeezes the body to nothing in an auto-height dialog. */
  .body { flex: 1 1 auto; padding: var(--space-6); display: flex; flex-direction: column; gap: var(--space-4); overflow: auto; min-height: 0; }
  .hint { margin: 0; }
  .pad { padding: var(--space-2) var(--space-3); }
  .sources { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--space-3); }
  .src {
    height: auto; min-height: 56px; padding: var(--space-3) var(--space-4); display: grid; align-content: center; gap: 2px; text-align: left; border-radius: var(--radius); overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .src small { font-size: var(--text-sm); font-weight: 400; color: var(--fg-muted); }
  .src[aria-checked='true'] { border-color: var(--accent); background: var(--selection); }
  .ask { display: flex; align-items: center; gap: var(--space-3); flex-wrap: wrap; }
  .ask input { width: 280px; max-width: 100%; height: var(--control-h); }
  .ask button, footer button, footer input { height: var(--control-h); }
  .warn { margin: 0; padding: var(--space-2) var(--space-3); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); font-size: var(--text-help); }
  .chk { display: flex; align-items: center; gap: 10px; font-weight: 400; }
  .chk input, td input[type='checkbox'], th input[type='checkbox'] { height: 16px; width: 16px; margin: 0; accent-color: var(--accent); }
  .table { flex: 0 1 auto; min-height: 96px; overflow: auto; border: 1px solid var(--line); border-radius: var(--radius-lg); }
  table { border-collapse: collapse; width: 100%; font-size: var(--text-help); }
  th, td { text-align: left; padding: 0 var(--space-2); height: var(--control-h); border-bottom: 1px solid var(--line); white-space: nowrap; }
  th { position: sticky; top: 0; z-index: 1; background: var(--surface); color: var(--fg-muted); font-weight: 500; }
  .cb { width: 36px; padding-left: var(--space-3); }
  tr:last-child td { border-bottom: 0; }
  tr.folder td { font-weight: 500; }
  tr.off td:not(.cb) { color: var(--fg-muted); }
  .mono { font-family: var(--font-mono); font-size: var(--text-sm); color: var(--fg-muted); }
  .nm { display: inline-flex; align-items: center; gap: var(--space-2); }
  .muted { color: var(--fg-muted); display: inline-grid; }
  footer { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); padding: var(--space-4) var(--space-6); border-top: 1px solid var(--line); }
  footer input, footer select { width: 200px; max-width: 100%; font-size: var(--text-md); }
  footer label { margin-right: var(--space-1); }
  footer select { height: var(--control-h); }
  footer label { font-weight: 400; white-space: nowrap; }
  footer button { white-space: nowrap; }
  .skipped { margin: var(--space-2) 0 0; padding-left: 18px; font-size: var(--text-sm); color: var(--fg-muted); }
</style>
