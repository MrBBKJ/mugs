<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { slideIn } from './motion';
  import { api, type SftpListing, type SftpPick, type SftpProgress } from './api';
  import Icon from './Icon.svelte';
  import { bytes, jobLabel } from './fmt';
  import { locale, t } from './i18n';
  import { transfers } from './transfers.svelte';

  /** The server's files beside an SSH terminal (SFTP over the same connection). */
  let { id, onclose }: { id: number; onclose: () => void } = $props();

  let listing = $state<SftpListing | null>(null);
  let error = $state('');
  /** Reading a folder (transfers run beside it). */
  let busy = $state(false);
  /** Files picked for download (by their raw names). */
  let picked = $state<Set<string>>(new Set());
  /** Lives beside the panel: closing it does not drop what waits. */
  const queue = untrack(() => transfers(id));
  const progress = $derived(queue.progress);

  async function load(path: string | null, child: string | null = null) {
    error = '';
    busy = true;
    try {
      listing = await api.sftpList(id, path, child);
      picked = new Set();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }
  onMount(() => load(null));

  // An upload into the folder on screen ended: show what is there now.
  let seen = untrack(() => queue.uploaded.n);
  $effect(() => {
    const { n, dir } = queue.uploaded;
    if (n === seen) return;
    seen = n;
    // Not behind the lock screen: the server's folder is not read then.
    untrack(() => { if (listing?.path === dir && !panel.closest('[inert]')) load(dir); });
  });

  const date = (t: number | null) =>
    t === null ? '' : new Date(t * 1000).toLocaleString(locale(), { day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit' });

  function toggle(raw: string) {
    const next = new Set(picked);
    if (next.has(raw)) next.delete(raw);
    else next.add(raw);
    picked = next;
  }

  async function download() {
    if (!listing || !picked.size) return;
    error = '';
    const dir = listing.path;
    const names = [...picked];
    const first = listing.entries.find((e) => e.raw === names[0])?.name ?? '';
    try {
      const batch = await api.sftpPickDownload(id);
      if (batch === null) return;
      queue.add({ kind: 'download', dir, batch, names, label: jobLabel(first, names.length) });
      picked = new Set();
    } catch (e) {
      error = String(e);
    }
  }

  const percent = (p: SftpProgress) => (p.total ? Math.min(100, Math.round((p.done / p.total) * 100)) : null);

  /** Queues what `pick` gives, into the folder on screen now. */
  async function upload(pick: () => Promise<SftpPick>) {
    if (!listing) return;
    error = '';
    const dir = listing.path;
    try {
      const { batch, name, count } = await pick();
      if (count) queue.add({ kind: 'upload', dir, batch, replace: false, label: jobLabel(name, count) });
    } catch (e) {
      error = String(e);
    }
  }

  let panel: HTMLElement;
  // Sent by App to the panel under files dropped from the file manager.
  onMount(() => {
    const drop = (e: Event) => upload(() => api.sftpTakeDrop(id, (e as CustomEvent<number>).detail));
    panel.addEventListener('filedrop', drop);
    return () => panel.removeEventListener('filedrop', drop);
  });
</script>

<aside class="files" data-filedrop bind:this={panel} aria-label={t('session.sftp')} transition:slideIn>
  <div class="bar">
    <button type="button" class="icon" title={t('session.sftp.up')} aria-label={t('session.sftp.up')} disabled={busy || !listing?.parent}
      onclick={() => load(listing!.parent)}><Icon name="arrowUp" size={16} /></button>
    <code class="path" title={listing?.shown ?? ''}>{listing?.shown ?? ''}</code>
    <button type="button" class="icon" title={t('session.sftp.refresh')} aria-label={t('session.sftp.refresh')} disabled={busy || !listing}
      onclick={() => load(listing!.path)}><Icon name="refresh" size={16} /></button>
    <button type="button" class="icon" title={t('session.sftp.upload')} aria-label={t('session.sftp.upload')} disabled={!listing}
      onclick={() => upload(() => api.sftpPickUpload(id))}><Icon name="upload" size={16} /></button>
    <button type="button" class="icon" title={t('session.sftp.close')} aria-label={t('session.sftp.close')} onclick={onclose}>
      <Icon name="x" size={16} /></button>
  </div>

  <div class="list" role="list">
    {#each listing?.entries ?? [] as e, i (i)}
      <div role="listitem">
        {#if e.dir}
          <button type="button" class="f" disabled={busy} onclick={() => load(listing!.path, e.raw)}
            title={t('session.sftp.open', { name: e.name })}><span class="ic dir"><Icon name="folder" size={16} /></span><span class="n">{e.name}</span></button>
        {:else}
          <button type="button" class={['f', { on: picked.has(e.raw) }]} aria-pressed={picked.has(e.raw)} onclick={() => toggle(e.raw)}
            title={date(e.modified)}><span class="ic"><Icon name={picked.has(e.raw) ? 'check' : 'file'} size={16} /></span><span class="n">{e.name}</span><span class="m">{e.size === null ? '' : bytes(e.size)}</span></button>
        {/if}
      </div>
    {:else}
      {#if listing && !busy}<p class="hint">{t('session.sftp.empty')}</p>{/if}
    {/each}
    {#if listing?.more}<p class="hint">{t('session.sftp.more')}</p>{/if}
  </div>

  {#if error || queue.error}<p class="error msg" role="alert">{error || queue.error}</p>{/if}
  {#if queue.done}<p class="done msg" role="status">{queue.done}</p>{/if}

  {#if progress}
    {const pct = $derived(percent(progress))}
    <div class="progress" role="status">
      <div class="line">
        <span class="n">{progress.count > 1 ? `${progress.index + 1}/${progress.count}: ` : ''}{progress.file}</span>
        {#if pct !== null}<span class="m">{pct}%</span>{/if}
        <button type="button" class="icon" aria-label={t('session.stop')} title={t('session.stop')} onclick={() => api.sftpCancel(id)}><Icon name="x" size={16} /></button>
      </div>
      <progress max={progress.total ?? undefined} value={progress.total ? progress.done : undefined} aria-label={t('session.sftp.progress')}></progress>
    </div>
  {/if}

  {#if queue.waiting.length}
    <ul class="queue" aria-label={t('session.sftp.queue')}>
      {#each queue.waiting as job (job.n)}
        <li><Icon name={job.kind === 'upload' ? 'upload' : 'download'} size={14} /><span class="n">{job.label}</span>
          <button type="button" class="icon" aria-label={t('session.sftp.unqueue', { name: job.label })} title={t('session.sftp.unqueue', { name: job.label })}
            onclick={() => queue.remove(job.n)}><Icon name="x" size={14} /></button></li>
      {/each}
    </ul>
  {/if}

  {#if picked.size}
    <div class="pick">
      <button type="button" class="primary" onclick={download}><Icon name="download" size={16} />{t('session.sftp.download', { n: picked.size })}</button>
    </div>
  {/if}
</aside>

<style>
  .files {
    flex: none; width: 340px; display: flex; flex-direction: column; min-height: 0;
    background: var(--surface); color: var(--fg); border-left: 1px solid var(--line); font-size: var(--text-help);
  }
  .bar { display: flex; align-items: center; gap: 2px; padding: var(--space-2); border-bottom: 1px solid var(--line); }
  .bar .icon, .progress .icon { width: var(--control-h); height: var(--control-h); flex: none; }
  .path { flex: 1; min-width: 0; font-family: var(--font-mono); font-size: var(--text-help); color: var(--fg);
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .list { flex: 1; min-height: 0; overflow: auto; padding: 6px; }
  .f {
    width: 100%; height: var(--control-h); display: flex; align-items: center; gap: var(--space-2); padding: 0 var(--space-2);
    border: 0; border-radius: var(--radius-sm); background: none; color: var(--fg); font-weight: 400; text-align: left;
  }
  .f:hover:not(:disabled), .f.on { background: var(--muted); }
  .ic { display: grid; flex: none; color: var(--fg-muted); }
  .ic.dir, .f.on .ic { color: var(--accent); }
  .n { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .m { flex: none; color: var(--fg-muted); font-size: var(--text-sm); font-variant-numeric: tabular-nums; }
  .hint { margin: var(--space-2); }
  .msg { margin: 0; padding: var(--space-2) var(--space-3); white-space: pre-line; }
  .done { color: var(--accent); }
  .progress { display: grid; gap: 6px; padding: var(--space-2) var(--space-3); border-top: 1px solid var(--line); }
  .queue { list-style: none; margin: 0; padding: var(--space-1) var(--space-3); border-top: 1px solid var(--line); max-height: 30%; overflow: auto; }
  .queue li { display: flex; align-items: center; gap: var(--space-2); color: var(--fg-muted); }
  .queue .icon { width: var(--control-h); height: var(--control-h); flex: none; margin-right: -8px; }
  .progress .line { display: flex; align-items: center; gap: var(--space-2); }
  .progress .icon { margin: -4px -8px -4px 0; }
  .progress progress { width: 100%; height: 4px; accent-color: var(--accent); }
  .pick { padding: var(--space-2) var(--space-3); border-top: 1px solid var(--line); }
  .pick button { width: 100%; height: var(--control-h); display: flex; align-items: center; justify-content: center; gap: var(--space-2); }
</style>
