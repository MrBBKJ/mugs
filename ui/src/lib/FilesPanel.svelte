<script lang="ts" module>
  import type { MenuItem } from './ContextMenu.svelte';

  /** The right-click menu, shown by `Main` (one menu in the window). */
  export type PanelMenu = { x: number; y: number; items: MenuItem[]; label: string; back: HTMLElement | null };
</script>

<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte';
  import { slideIn } from './motion';
  import { api, nativeDrop, type SftpListing, type SftpPick, type SftpProgress } from './api';
  import Icon from './Icon.svelte';
  import Message from './Message.svelte';
  import { droppedRoots, offerList } from './drop';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import NameDialog from './NameDialog.svelte';
  import { MAC, TREE_KEYS } from './shortcuts.svelte';
  import { follower } from './follow';
  import { shownRows } from './rows';
  import { bytes, jobLabel } from './fmt';
  import { locale, t } from './i18n';
  import { transfers } from './transfers.svelte';

  /** The server's files beside an SSH terminal (SFTP over the same connection). */
  let { id, cwd, onclose, onmenu, locked = false }: {
    id: number;
    /** The shell's folder as it reports it (OSC 7, base64); a new object for each report. */
    cwd: { path: string } | null; onclose: () => void;
    onmenu: (menu: PanelMenu) => void;
    locked?: boolean;
  } = $props();

  let listing = $state.raw<SftpListing | null>(null);
  let error = $state('');
  /** Reading a folder (transfers run beside it). */
  let busy = $state(false);
  /** Files and folders picked for download (by their raw names). */
  let picked = $state<Set<string>>(new Set());
  /** Lives beside the panel: closing it does not drop what waits. */
  const queue = untrack(() => transfers(id));
  const progress = $derived(queue.progress);

  /** Counts folder reads: only the latest one is shown. */
  let reads = 0;

  const following = follower<SftpListing>({
    read: (path) => api.sftpList(id, path),
    // Behind the lock screen nothing is read; a folder being opened here goes first.
    blocked: () => busy || !panel.isConnected || !!panel.closest('[inert]'),
    show: (got) => {
      listing = got;
      picked = new Set();
      error = '';
    },
  });

  async function load(path: string | null, child: string | null = null) {
    const n = ++reads;
    const same = child === null && path === listing?.path;
    following.byHand();
    error = '';
    busy = true;
    try {
      const got = await api.sftpList(id, path, child);
      if (n !== reads) return;
      listing = got;
      following.shownByHand(same);
      picked = new Set();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
      following.drain();
    }
  }

  // Following the terminal.
  function saved() {
    try {
      return localStorage.getItem('sftpFollow') !== 'off';
    } catch {
      return true; // no storage: the choice lasts while the panel is open
    }
  }
  let follow = $state(saved());
  let asking = false;
  /** A line was entered while asking: ask once more. */
  let askAgain = false;
  /** Lines entered in this session's terminal. */
  let entered = $state(0);
  onMount(() => {
    const line = (e: Event) => { if ((e as CustomEvent<number>).detail === id) entered++; };
    window.addEventListener('mugs-entered', line);
    return () => window.removeEventListener('mugs-entered', line);
  });
  function toggleFollow() {
    follow = !follow;
    following.reset();
    try {
      localStorage.setItem('sftpFollow', follow ? 'on' : 'off');
    } catch {
      // See `saved`.
    }
  }

  async function ask() {
    if (panel.closest('[inert]')) return;
    askAgain = asking;
    if (asking) return;
    asking = true;
    const before = cwd;
    try {
      const path = await api.sftpCwd(id);
      // A report that came meanwhile is newer.
      if (path !== null && follow && cwd === before) await following.asked(path);
    } catch {
      // Not following is all that happens.
    } finally {
      asking = false;
      if (askAgain) ask();
    }
  }

  // Only once a listing worked: a server without SFTP gets no extra channel.
  const ready = $derived(listing !== null);
  $effect(() => {
    const report = cwd;
    if (follow && ready && report) untrack(() => following.reported(report.path));
  });
  // A line with no report after it (once it has settled): asked by `exec`.
  $effect(() => {
    if (!follow || !ready) return;
    const before = untrack(() => cwd);
    if (!entered && before) return;
    const timer = setTimeout(() => { if (cwd === before) ask(); }, entered ? 500 : 0);
    return () => clearTimeout(timer);
  });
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

  /** The picked ones, or `names`, of the folder `dir`. */
  async function download(dir = listing?.path, names = [...picked], first = listing?.entries.find((e) => e.raw === names[0])?.name ?? '') {
    if (dir === undefined || !names.length) return;
    error = '';
    // A single row outside the selection leaves the selection alone.
    const ofPicked = names.every((n) => picked.has(n));
    try {
      const batch = await api.sftpPickDownload(id);
      if (batch === null) return;
      queue.add({ kind: 'download', dir, batch, names, label: jobLabel(first, names.length) });
      if (ofPicked && listing?.path === dir) picked = new Set();
    } catch (e) {
      error = String(e);
    }
  }

  const percent = (p: SftpProgress) => (p.total ? Math.min(100, Math.round((p.done / p.total) * 100)) : null);

  type Files = (File | undefined)[];
  /** An upload waiting for a yes: its folder is only the terminal output's word. */
  let toConfirm = $state<{ dir: string; shown: string; batch: number; label: string; files?: Files } | null>(null);
  const forget = (batch: number) => api.sftpForget(id, batch).catch(() => {});
  onDestroy(() => { if (toConfirm) forget(toConfirm.batch); });

  const send = (dir: string, batch: number, label: string, files?: Files) => queue.add({ kind: 'upload', dir, batch, replace: false, label, files });

  function confirmed(yes: boolean) {
    if (!toConfirm) return;
    const { dir, batch, label, files } = toConfirm;
    toConfirm = null;
    if (!yes) return forget(batch);
    following.trust(dir);
    send(dir, batch, label, files);
  }

  /** The folder on screen now, as an upload into it needs it. */
  const here = () => listing && { dir: listing.path, shown: listing.shown, mustAsk: following.mustAsk(listing.path) };

  /** Queues what `pick` gives, into `to`. */
  async function upload(pick: () => Promise<SftpPick & { files?: Files }>, to = here()) {
    if (!to) return;
    error = '';
    const { dir, shown, mustAsk } = to;
    try {
      const { batch, name, count, files } = await pick();
      if (!count) return;
      const label = jobLabel(name, count);
      if (!mustAsk) send(dir, batch, label, files);
      // One question at a time; a closed panel cannot ask.
      else if (toConfirm || !panel.isConnected) forget(batch);
      else toConfirm = { dir, shown, batch, label, files };
    } catch (e) {
      error = String(e);
    }
  }

  // The menu and what it opens. The folder and the entry are taken when the menu opens:
  // following the terminal may change the folder on screen meanwhile.
  type Folder = NonNullable<ReturnType<typeof here>>;
  type Entry = SftpListing['entries'][number];
  let naming = $state<{ folder: Folder; entry: Entry | null } | null>(null);
  let removing = $state<{ folder: Folder; entry: Entry } | null>(null);
  /** The row whose menu is open: lit until the focus comes back. */
  let menuFor = $state<string | null>(null);
  // A modal dialog would stay over the lock screen.
  $effect(() => { if (locked) untrack(() => { naming = null; removing = null; if (toConfirm) { forget(toConfirm.batch); toConfirm = null; } }); });
  /** The shown text has a `?` where the server's bytes do not: a hidden character was replaced. */
  const altered = (raw: string, shown: string) => shown.split('?').length > atob(raw).split('?').length;

  const join = (dir: string, name: string) => `${dir.replace(/\/$/, '')}/${name}`;

  /** A change in `folder`: it is read again if it is still on screen. */
  async function change(folder: Folder, act: () => Promise<unknown>) {
    error = '';
    try {
      await act();
      if (listing?.path === folder.dir && !busy && panel.isConnected && !panel.closest('[inert]')) await load(folder.dir);
    } catch (e) {
      error = String(e);
    }
  }

  function named(name: string) {
    const ask = naming;
    naming = null;
    if (!ask || name === ask.entry?.name) return;
    const { folder, entry } = ask;
    change(folder, () => entry ? api.sftpRename(id, folder.dir, entry.raw, name) : api.sftpMkdir(id, folder.dir, name));
  }

  function remove(yes: boolean) {
    const ask = removing;
    removing = null;
    if (ask && yes) change(ask.folder, () => api.sftpRemove(id, ask.folder.dir, ask.entry.raw));
  }

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      error = t('main.copyFailed');
    }
  }

  let list: HTMLElement;
  // Only the rows in sight are in the page: a folder may have 10 000.
  let top = $state.raw(0);
  let view = $state.raw(0);
  let rowH = $state.raw(0);
  let focused = $state.raw<number | null>(null);
  const shown = $derived(shownRows(listing?.entries.length ?? 0, top, view, rowH, focused));
  function measure() {
    top = list.scrollTop;
    view = list.clientHeight;
    // A hidden tab measures 0.
    rowH = list.querySelector('.item')?.getBoundingClientRect().height || rowH;
  }
  onMount(() => {
    const sizes = new ResizeObserver(measure);
    sizes.observe(list);
    return () => sizes.disconnect();
  });
  $effect(() => { if (listing) untrack(measure); });
  const entryOf = (row: HTMLElement | null) => (row ? listing?.entries[Number(row.dataset.i)] : undefined);
  const rowOf = (e: Event) => (e.target as Element).closest<HTMLElement>('[data-i]');
  /** One at a time: not when the row is one of several picked. */
  const alone = (entry: Entry) => !(picked.size > 1 && picked.has(entry.raw));

  function openMenu(e: MouseEvent | KeyboardEvent) {
    e.preventDefault();
    const folder = here();
    if (!folder) return;
    const target = e.target as HTMLElement;
    const row = rowOf(e);
    const entry = entryOf(row);
    const back = target.closest('button') ?? row?.querySelector<HTMLElement>('.f') ?? list;
    // WebKit does not focus a clicked button.
    back.focus();
    menuFor = entry?.raw ?? null;
    const r = back.getBoundingClientRect();
    const at = e instanceof MouseEvent && e.clientX ? { x: e.clientX, y: e.clientY } : { x: r.left + 16, y: back === list ? r.top + 8 : r.bottom };

    const uploadHere: MenuItem = { label: t('session.sftp.menu.upload'), action: () => upload(() => api.sftpPickUpload(id), folder) };
    const copyPath = (path: string, exact: boolean): MenuItem => ({ label: t('session.sftp.menu.copy'), disabled: !exact, action: () => copy(path) });
    const newFolder: MenuItem = { label: t('session.sftp.menu.mkdir'), action: () => (naming = { folder, entry: null }) };
    let items: MenuItem[] = [uploadHere, copyPath(folder.shown, !altered(folder.dir, folder.shown)), 'separator', newFolder];
    if (entry) {
      const names = picked.has(entry.raw) ? [...picked] : [entry.raw];
      const first = listing!.entries.find((x) => x.raw === names[0])?.name ?? '';
      const keyed = (label: string, keys: string) => ({ label, keys, name: `${label} (${keys})` });
      items = [
        { label: names.length > 1 ? t('session.sftp.download', { n: names.length }) : t('session.sftp.menu.download'), action: () => download(folder.dir, names, first) },
        uploadHere,
        copyPath(join(folder.shown, entry.name), !altered(folder.dir, folder.shown) && !altered(entry.raw, entry.name)),
        'separator',
        newFolder,
        { ...keyed(t('session.sftp.menu.rename'), TREE_KEYS.edit), disabled: !alone(entry), action: () => (naming = { folder, entry }) },
        { ...keyed(t('session.sftp.menu.remove'), TREE_KEYS.remove), danger: true, disabled: !alone(entry), action: () => (removing = { folder, entry }) },
      ];
    }
    onmenu({ ...at, items, label: entry ? t('main.menu.of', { name: entry.name }) : t('session.sftp.menu.folder'), back });
  }

  /** The keys of the host tree. */
  function listKey(e: KeyboardEvent) {
    if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) return openMenu(e);
    const entry = entryOf(rowOf(e));
    const folder = here();
    if (!entry || !folder || !alone(entry)) return;
    if (e.key === 'F2') {
      e.preventDefault();
      naming = { folder, entry };
    } else if (e.key === 'Delete' || (MAC && e.metaKey && e.key === 'Backspace')) {
      e.preventDefault();
      removing = { folder, entry };
    }
  }

  // The bar of transfers at the bottom.
  let unfolded = $state(false);
  const inflight = $derived(queue.jobs.length);
  const pct = $derived(progress ? percent(progress) : null);
  const current = $derived(progress ? `${progress.count > 1 ? `${progress.index + 1}/${progress.count}: ` : ''}${progress.file}` : (queue.jobs[0]?.label ?? ''));
  const arrow = (kind: string) => (kind === 'upload' ? '↑' : '↓');
  const dismiss = (n: number) => (queue.finished = queue.finished.filter((f) => f.n !== n));

  let panel: HTMLElement;
  // Files from the file manager: on Linux sent by App to the panel under them, elsewhere the
  // page's own drop (tabs and the tree carry no `Files`).
  onMount(() => {
    const drop = (e: Event) => upload(() => api.sftpTakeDrop(id, (e as CustomEvent<number>).detail));
    const own = (e: DragEvent) => {
      if (nativeDrop || !e.dataTransfer?.types.includes('Files')) return;
      e.preventDefault();
      const roots = droppedRoots(e.dataTransfer);
      if (!roots.length) return;
      upload(async () => {
        const { entries, files } = await offerList(roots).catch((name) => { throw t('session.sftp.unreadable', { name }); });
        return { ...(await api.sftpOffer(id, entries)), files };
      });
    };
    panel.addEventListener('filedrop', drop);
    panel.addEventListener('drop', own);
    return () => {
      panel.removeEventListener('filedrop', drop);
      panel.removeEventListener('drop', own);
    };
  });
</script>

<aside class="files" data-filedrop bind:this={panel} aria-label={t('session.sftp')} transition:slideIn>
  <div class="bar">
    <button type="button" class="icon" title={t('session.sftp.up')} aria-label={t('session.sftp.up')} disabled={busy || !listing?.parent}
      onclick={() => load(listing!.parent)}><Icon name="arrowUp" size={16} /></button>
    <code class="path" title={listing?.shown ?? ''}>{listing?.shown ?? ''}</code>
    <button type="button" class="icon" title={t('session.sftp.refresh')} aria-label={t('session.sftp.refresh')} disabled={busy || !listing}
      onclick={() => load(listing!.path)}><Icon name="refresh" size={16} /></button>
    <button type="button" class="icon" title={t('session.sftp.follow')} aria-label={t('session.sftp.follow')} aria-pressed={follow}
      onclick={toggleFollow}><Icon name="terminal" size={16} /></button>
    <button type="button" class="icon" title={t('session.sftp.upload')} aria-label={t('session.sftp.upload')} disabled={!listing}
      onclick={() => upload(() => api.sftpPickUpload(id))}><Icon name="upload" size={16} /></button>
    <button type="button" class="icon" title={t('session.sftp.close')} aria-label={t('session.sftp.close')} onclick={onclose}>
      <Icon name="x" size={16} /></button>
  </div>

  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions, a11y_click_events_have_key_events (menu and keys of the rows; an empty folder has a menu too; a click only focuses, as WebKit does not) -->
  <div class="list" role="list" bind:this={list} tabindex={listing?.entries.length ? -1 : 0} aria-label={t('session.sftp')}
    onscroll={measure}
    onfocusin={(e) => { menuFor = null; const row = rowOf(e); focused = row && Number(row.dataset.i); }} onclick={(e) => (e.target as Element).closest('button')?.focus()} oncontextmenu={openMenu} onkeydown={listKey}>
    {#each shown as i, k (i)}
      {const e = $derived(listing!.entries[i])}
      <!-- The margin stands for the rows left out above. -->
      <div role="listitem" class={['item', { row: e.dir, lit: menuFor === e.raw }]} data-i={i} style:margin-top="{(i - (shown[k - 1] ?? -1) - 1) * rowH}px"
        aria-setsize={listing!.entries.length} aria-posinset={i + 1}>
        {#if e.dir}
          <button type="button" class={['f', { on: picked.has(e.raw) }]} disabled={busy} onclick={() => load(listing!.path, e.raw)}
            title={t('session.sftp.open', { name: e.name })}><span class="n">{e.name}</span></button>
          <button type="button" class={['pickdir', { on: picked.has(e.raw) }]} aria-pressed={picked.has(e.raw)} onclick={() => toggle(e.raw)}
            title={t('session.sftp.pick', { name: e.name })} aria-label={t('session.sftp.pick', { name: e.name })}><Icon name={picked.has(e.raw) ? 'check' : 'folder'} size={16} /></button>
        {:else}
          <button type="button" class={['f', { on: picked.has(e.raw) }]} aria-pressed={picked.has(e.raw)} onclick={() => toggle(e.raw)}
            title={date(e.modified)}><span class="n">{e.name}</span>{#if picked.has(e.raw)}<span class="ic"><Icon name="check" size={16} /></span>{/if}<span class="m">{e.size === null ? '' : bytes(e.size)}</span></button>
        {/if}
      </div>
    {:else}
      {#if listing && !busy}<p class="hint">{t('session.sftp.empty')}</p>{/if}
    {/each}
    {#if listing?.more}<p class="hint">{t('session.sftp.more')}</p>{/if}
  </div>

  <div class="msgs">
    {#if error || queue.error}<Message kind="err" role="alert" text={error || queue.error} onclose={() => (error = queue.error = '')} />{/if}
    {#if queue.done}<Message kind="ok" role="status" text={queue.done} onclose={() => (queue.done = '')} />{/if}
  </div>

  {#if toConfirm && !locked}
    <ConfirmDialog title={t('session.sftp.there.title')} code={toConfirm.shown} ok={t('session.sftp.there.ok')} onanswer={confirmed} />
  {/if}

  {#if picked.size}
    <div class="pick">
      <button type="button" class="primary" onclick={() => download()}><Icon name="download" size={16} />{t('session.sftp.download', { n: picked.size })}</button>
    </div>
  {/if}

  {#if inflight || queue.finished.length}
    <div class="transfers">
      {#if unfolded}
        <ul class="jobs" aria-label={t('session.sftp.queue')}>
          {#each queue.jobs as job, i (job.n)}
            <li>
              <div class="line">
                <b class="n">{i ? job.label : current}</b>
                <span class="m"><span aria-hidden="true">{arrow(job.kind)}</span> {i ? t('session.sftp.waiting').toLocaleLowerCase() : progress?.total ? t('session.sftp.bytesOf', { done: bytes(progress.done), total: bytes(progress.total) }) : ''}</span>
                <button type="button" class="icon" aria-label={i ? t('session.sftp.unqueue', { name: job.label }) : t('session.stop')}
                  title={i ? t('session.sftp.unqueue', { name: job.label }) : t('session.stop')}
                  onclick={() => (i ? queue.remove(job.n) : queue.stop())}><Icon name="x" size={14} /></button>
              </div>
              {#if !i && progress}<progress max={progress.total ?? undefined} value={progress.total ? progress.done : undefined} aria-label={t('session.sftp.progress')}></progress>
              {:else}<progress value={0} aria-hidden="true"></progress>{/if}
            </li>
          {/each}
          {#each [...queue.finished].reverse() as f (f.n)}
            <li>
              <div class="line">
                <b class="n">{f.label}</b>
                <span class={['m', { bad: !f.ok }]}><span aria-hidden="true">{arrow(f.kind)}</span> {t(f.ok ? 'session.sftp.finished' : 'session.sftp.failed').toLocaleLowerCase()}</span>
                <button type="button" class="icon" aria-label={t('session.sftp.dismiss', { name: f.label })} title={t('session.sftp.dismiss', { name: f.label })}
                  onclick={() => dismiss(f.n)}><Icon name="x" size={14} /></button>
              </div>
              <progress value={f.ok ? 1 : 0} aria-hidden="true"></progress>
            </li>
          {/each}
        </ul>
      {/if}
      <div class="line head">
        <button type="button" class="toggle" aria-expanded={unfolded} title={t('session.sftp.transfers')} onclick={() => (unfolded = !unfolded)}>
          <span class={['chev', { open: unfolded }]}><Icon name="chevron" size={14} /></span>
          <span class="n" role="status">{unfolded || !inflight ? (inflight ? t('session.sftp.inflight', { n: inflight }) : t('session.sftp.ended', { n: queue.finished.length })) : current}</span>
          {#if !unfolded && pct !== null}<span class="m">{pct}%</span>{/if}
          {#if !unfolded && inflight > 1}<span class="m">+{inflight - 1}</span>{/if}
        </button>
        {#if unfolded}
          <button type="button" class="all" onclick={() => (inflight ? queue.cancelAll() : (queue.finished = []))}>{t(inflight ? 'session.sftp.cancelAll' : 'session.sftp.clear')}</button>
        {:else if inflight}
          <button type="button" class="icon" aria-label={t('session.stop')} title={t('session.stop')} onclick={() => queue.stop()}><Icon name="x" size={16} /></button>
        {/if}
      </div>
      {#if !unfolded && progress}<progress max={progress.total ?? undefined} value={progress.total ? progress.done : undefined} aria-label={t('session.sftp.progress')}></progress>{/if}
    </div>
  {/if}

  {#if naming}
    <NameDialog title={t(naming.entry ? 'session.sftp.rename.title' : 'session.sftp.mkdir.title')}
      path={naming.entry ? join(naming.folder.shown, naming.entry.name) : naming.folder.shown}
      value={naming.entry && !altered(naming.entry.raw, naming.entry.name) ? naming.entry.name : ''} ok={t(naming.entry ? 'session.sftp.rename.ok' : 'session.sftp.mkdir.ok')}
      onsave={named} onclose={() => (naming = null)} />
  {/if}
  {#if removing}
    <ConfirmDialog title={t('session.sftp.remove.title')} code={join(removing.folder.shown, removing.entry.name)} ok={t('session.sftp.remove.ok')} onanswer={remove} />
  {/if}
</aside>

<style>
  .files {
    flex: none; width: 340px; display: flex; flex-direction: column; min-height: 0;
    background: var(--surface); color: var(--fg); border-left: 1px solid var(--line); font-size: var(--text-help);
  }
  /* A narrow pane: over the terminal, which keeps its width (as the add-on panel). */
  @container (max-width: 700px) {
    .files { position: absolute; inset: 0 0 0 auto; width: min(340px, 85%); border-left-color: var(--border); box-shadow: var(--shadow-pop); }
    :global(.find) ~ .files { top: 52px; border-top: 1px solid var(--line); }
  }
  .bar { display: flex; align-items: center; gap: 2px; padding: var(--space-2); border-bottom: 1px solid var(--line); }
  .bar .icon { width: var(--control-h); height: var(--control-h); flex: none; }
  .bar .icon[aria-pressed='true'] { color: var(--accent); background: var(--muted); }
  .path { flex: 1; min-width: 0; font-family: var(--font-mono); font-size: var(--text-help); color: var(--fg-muted);
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .list { flex: 1; min-height: 0; overflow: auto; padding: 6px; }
  .f {
    width: 100%; height: var(--control-h); display: flex; align-items: center; gap: var(--space-2); padding: 0 var(--space-2);
    border: 0; border-radius: var(--radius-sm); background: none; color: var(--fg); font-weight: 400; text-align: left;
  }
  .f:hover:not(:disabled), .f.on, .lit .f { background: var(--muted); }
  .ic { display: grid; flex: none; color: var(--accent); }
  .row { display: flex; }
  .row .f { flex: 1; min-width: 0; }
  .row .n { flex: 0 1 auto; }
  .row .f::after { content: '/'; content: '/' / ''; margin-left: calc(-1 * var(--space-2)); }
  .pickdir {
    flex: none; width: var(--control-h); height: var(--control-h); display: grid; place-items: center; padding: 0;
    border: 0; border-radius: var(--radius-sm); background: none; color: var(--accent); opacity: 0;
  }
  /* Shown when it is of use: the pointer or the keyboard on the row, or the folder picked. */
  .row:hover .pickdir, .row:focus-within .pickdir, .pickdir.on { opacity: 1; }
  .pickdir:hover, .pickdir.on { background: var(--muted); }
  @media (hover: none) { .pickdir { opacity: 1; } }
  .n { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .m { flex: none; color: var(--fg-muted); font-size: var(--text-sm); font-variant-numeric: tabular-nums; }
  .hint { margin: var(--space-2); }
  .msgs:has(:global(.msg)) { display: grid; gap: var(--space-2); padding: var(--space-2); }
  .msgs :global(.text) { white-space: pre-line; max-height: 96px; overflow: auto; }
  .transfers { display: flex; flex-direction: column; min-height: 0; max-height: 50%; border-top: 1px solid var(--line); padding: var(--space-1) var(--space-2) var(--space-1) var(--space-3); }
  .jobs { list-style: none; margin: 0; padding: 0; min-height: 0; overflow: auto; border-bottom: 1px solid var(--line); }
  .jobs li { padding: var(--space-1) 0 var(--space-2); min-width: 0; }
  .line { flex: none; display: flex; align-items: center; gap: var(--space-2); }
  .line .icon { width: var(--control-h); height: var(--control-h); flex: none; }
  .m.bad { color: var(--danger); }
  .toggle {
    flex: 1; min-width: 0; height: var(--control-h); display: flex; align-items: center; gap: var(--space-2); padding: 0;
    border: 0; border-radius: var(--radius-sm); background: none; color: var(--fg); font-weight: 400; text-align: left;
  }
  .toggle:hover { background: var(--muted); }
  .chev { display: grid; flex: none; color: var(--fg-muted); transform: rotate(-90deg); transition: transform var(--dur-fast) var(--ease); }
  .chev.open { transform: rotate(90deg); }
  .all { flex: none; height: var(--control-h); padding: 0 var(--space-3); }
  progress { flex: none; display: block; width: 100%; height: 5px; border: 0; border-radius: 3px; overflow: hidden; appearance: none; background: var(--muted); }
  progress::-webkit-progress-bar { background: var(--muted); }
  progress::-webkit-progress-value { background: var(--logo-mug, var(--accent)); border-radius: 3px; }
  progress::-moz-progress-bar { background: var(--logo-mug, var(--accent)); }
  /* Of unknown size: a light running along the track. */
  progress:indeterminate::-webkit-progress-bar {
    background: linear-gradient(90deg, var(--muted) 30%, var(--logo-mug, var(--accent)) 50%, var(--muted) 70%) 0 0 / 200% 100%;
    animation: run 1.2s linear infinite;
  }
  @keyframes run { from { background-position: 100% 0; } to { background-position: -100% 0; } }
  .head { padding-top: var(--space-1); }
  .pick { padding: var(--space-2) var(--space-3); border-top: 1px solid var(--line); }
  .pick button { width: 100%; height: var(--control-h); display: flex; align-items: center; justify-content: center; gap: var(--space-2); }
</style>
