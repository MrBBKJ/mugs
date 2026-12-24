<script lang="ts">
  import Icon from './Icon.svelte';
  import { isDesktop, PROTOCOLS, type TreeNode } from './api';
  import { TAB_COLORS } from './vt';
  import { when, type Recent } from './recent';
  import type { Workspace } from './workspaces';
  import { shortcuts, type ActionId } from './shortcuts.svelte';
  import { t, type Key } from './i18n';

  /** What the start screen shows of a host. */
  export type HostBrief = { name: string; address: string | null; protocol: TreeNode['protocol']; tabColor: TreeNode['tabColor'] };

  /** The session area with no tab open: hosts used last, tabs to open again, saved layouts, shortcuts. */
  let { recent, reopen, host, sidebarOpen, onsidebar, empty, onnew, onimport, onconnect, onrestore, ondismiss, workspaces, onworkspace }: {
    recent: Recent[];
    /** Hosts of the tabs open last time (offered once after unlocking). */
    reopen: string[];
    host: (id: string) => HostBrief;
    sidebarOpen: boolean;
    onsidebar: () => void;
    /** No host at all: offer a new one or an import. */
    empty: boolean;
    onnew: () => void;
    onimport: () => void;
    onconnect: (id: string) => void;
    onrestore: () => void;
    ondismiss: () => void;
    /** Saved working layouts that have something to open. */
    workspaces: Workspace[];
    onworkspace: (w: Workspace) => void;
  } = $props();

  /** Up and down move between the rows of the recent hosts (Tab enters the list, Enter connects). */
  function arrows(e: KeyboardEvent) {
    const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (!step) return;
    const rows = [...(e.currentTarget as HTMLElement).querySelectorAll<HTMLButtonElement>('button')];
    const next = rows[rows.indexOf(document.activeElement as HTMLButtonElement) + step];
    if (next) { e.preventDefault(); next.focus(); }
  }

  const START_KEYS: [Key, ActionId][] = [['main.start.search', 'search'], ['main.start.newHost', 'newHost'], ['main.start.settings', 'settings']];
</script>

<section class="start" aria-labelledby="start-title">
  <div class="start-in">
    {#if empty}
      <h1 id="start-title">{t('main.noHosts')}</h1>
      <div class="actions">
        <button type="button" class="primary" onclick={onnew}><Icon name="plus" size={15} /> {t('main.newHost')}</button>
        <button type="button" onclick={onimport}><Icon name="download" size={15} /> {t('main.importHosts')}</button>
      </div>
    {:else}
      <h1 id="start-title">{t(recent.length ? 'main.start.recent' : 'main.start.noRecent')}</h1>
      {#if !sidebarOpen}<p><button type="button" onclick={onsidebar}>{t('main.showTree')}</button></p>{/if}
      {#if reopen.length}
        <div class="reopen">
          <span><Icon name="history" size={16} /> {t('main.start.lastOpen', { names: reopen.map((h) => host(h).name).join(', ') })}</span>
          <button type="button" class="primary" onclick={onrestore}>{t('main.start.reopen', { n: reopen.length })}</button>
          <button type="button" onclick={ondismiss}>{t('main.start.notNow')}</button>
        </div>
      {/if}
      {#if recent.length}
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <ul class="recent" aria-label={t('main.start.recentList')} onkeydown={arrows}>
          {#each recent as r (r.id)}
            {const n = $derived(host(r.id))}
            {const color = $derived(n.tabColor ? TAB_COLORS[n.tabColor] : null)}
            <li>
              <button type="button" class={['recent-host', { colored: !!color?.css }]} onclick={() => onconnect(r.id)} style:--host-color={color?.css ?? null}
                aria-label={t('main.start.connect', { name: n.name, protocol: PROTOCOLS[n.protocol ?? 'ssh'].label, address: n.address ?? '', color: color?.css ? `, ${t('main.colorOf', { color: color.label.toLowerCase() })}` : '', when: when(r.at) })}>
                <span class="recent-icon" aria-hidden="true"><Icon name={isDesktop(n.protocol) ? 'monitor' : 'terminal'} size={16} /></span>
                <span class="recent-name"><span class="ellipsis">{n.name}</span></span>
                <span class="recent-addr ellipsis">{n.address}</span>
                <span class="recent-proto">{PROTOCOLS[n.protocol ?? 'ssh'].label}</span>
                <span class="recent-when ellipsis">{when(r.at)}</span>
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
    {#if workspaces.length}
      <h2 id="start-workspaces">{t('main.workspace.title')}</h2>
      <ul class="workspaces" aria-labelledby="start-workspaces">
        {#each workspaces as w (w.name)}
          <li><button type="button" title={w.name} onclick={() => onworkspace(w)}><Icon name="columns" size={15} /><span class="ellipsis">{w.name}</span></button></li>
        {/each}
      </ul>
    {/if}
    <ul class="chips" aria-label={t('main.start.shortcuts')}>
      {#each START_KEYS as [what, id] (id)}
        {#if shortcuts.label(id)}<li><kbd>{shortcuts.label(id)}</kbd> {t(what)}</li>{/if}
      {/each}
    </ul>
  </div>
</section>

<style>
  .start > :global(*) { animation: rise-in var(--dur-enter) var(--ease-move); }
  .start { height: 100%; overflow: auto; display: flex; justify-content: center; padding: 96px 32px 32px; }
  .start-in { width: 100%; max-width: 640px; display: flex; flex-direction: column; gap: 8px; }
  .start h1 { margin: 0 0 16px 16px; font-size: var(--text-xl); font-weight: 600; letter-spacing: 0; }
  .actions { display: flex; gap: 8px; margin-left: 16px; }
  .actions button { display: flex; align-items: center; gap: 8px; }
  .start p { margin: 0 0 0 16px; }
  .reopen {
    display: flex; align-items: center; flex-wrap: wrap; gap: 12px; padding: 12px 16px;
    border: 1px solid var(--line); border-radius: var(--radius); background: var(--surface);
  }
  .reopen span { flex: 1; min-width: 200px; display: flex; align-items: center; gap: 8px; color: var(--fg-muted); }
  /* The last hosts as a list: one 44 px row each, columns line up from row to row. */
  .recent { list-style: none; margin: 0; padding: 0; display: grid; gap: 2px; }
  .recent-host {
    width: 100%; height: 44px; display: grid; grid-template-columns: 20px minmax(72px, 1.2fr) minmax(0, 1fr) 52px 104px; align-items: center;
    gap: 12px; padding: 0 16px; text-align: left; border: 1px solid transparent; border-radius: var(--radius); background: none; font-weight: 400;
  }
  .recent-host:hover:not(:disabled) { background: var(--muted); }
  /* The host's colour, as in the tree (red ones also get the warning icon). */
  .recent-host.colored { box-shadow: inset 3px 0 0 var(--host-color); }
  .recent-name { display: flex; align-items: center; gap: 4px; min-width: 0; font-weight: 500; }
  .ellipsis { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .recent-icon { display: grid; place-items: center; color: var(--fg-muted); }
  .recent-addr, .recent-proto, .recent-when { color: var(--fg-muted); font-size: var(--text-sm); }
  .recent-when { text-align: right; font-variant-numeric: tabular-nums; }
  .start h2 { margin: 16px 0 0 16px; font-size: var(--text-md); font-weight: 600; }
  .workspaces { list-style: none; display: flex; flex-wrap: wrap; gap: 8px; margin: 0 0 0 16px; padding: 0; }
  .workspaces li { max-width: 100%; }
  .workspaces button { display: flex; align-items: center; gap: 8px; max-width: 100%; }
  .chips { list-style: none; display: flex; flex-wrap: wrap; gap: 8px 24px; margin: 24px 0 0 16px; padding: 0; color: var(--fg-muted); font-size: var(--text-sm); }
  .chips li { display: inline-flex; align-items: center; gap: 8px; }
  kbd {
    font: 500 12px var(--font-ui); color: var(--fg-muted); border: 1px solid var(--border); border-radius: var(--radius-sm);
    padding: 1px 6px; white-space: nowrap;
  }
</style>
