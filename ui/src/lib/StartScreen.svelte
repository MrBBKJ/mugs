<script lang="ts">
  import Icon from './Icon.svelte';
  import Mug from './Mug.svelte';
  import { api, PROTOCOLS, type TreeNode } from './api';
  import { TAB_COLORS } from './vt';
  import { ago, when, type Recent } from './recent';
  import type { Workspace } from './workspaces';
  import { shortcuts, type ActionId } from './shortcuts.svelte';
  import { t, type Key } from './i18n';

  /** What the start screen shows of a host. */
  export type HostBrief = { name: string; address: string | null; protocol: TreeNode['protocol']; tabColor: TreeNode['tabColor'] };

  /** The session area with no tab open: quick connect, hosts used last, tabs to open again, saved layouts, shortcuts. */
  let { recent, first, reopen, host, sidebarOpen, onsidebar, empty, onnew, onimport, onconnect, onquick, onrestore, ondismiss, workspaces, onworkspace }: {
    recent: Recent[];
    /** The first hosts of the tree, shown while none was used yet. */
    first: string[];
    /** Hosts of the tabs open last time (offered once after unlocking). */
    reopen: string[];
    host: (id: string) => HostBrief;
    sidebarOpen: boolean;
    onsidebar: () => void;
    /** No host at all: offer quick connect, a new one or an import. */
    empty: boolean;
    onnew: () => void;
    onimport: () => void;
    onconnect: (id: string) => void;
    onquick: (text: string) => Promise<'done' | 'bad' | 'failed'>;
    onrestore: () => void;
    ondismiss: () => void;
    /** Saved working layouts that have something to open. */
    workspaces: Workspace[];
    onworkspace: (w: Workspace) => void;
  } = $props();

  const rows: { id: string; at?: number }[] = $derived(recent.length ? recent : first.map((id) => ({ id })));
  // The tree has no user names: each shown row asks for its own.
  let users = $state<Record<string, string>>({});
  $effect(() => {
    for (const { id } of rows) api.details(id).then((d) => (users[id] = d.own.username ?? ''), () => {});
  });

  let text = $state('');
  let bad = $state(false);
  let field: HTMLInputElement | undefined = $state();
  async function quick(e: SubmitEvent) {
    e.preventDefault();
    if (!text.trim()) return field?.focus();
    if ((await onquick(text)) === 'bad') bad = !!text.trim();
  }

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
      <Mug level={1} steam />
      <h1 id="start-title" class="sr-only">{t('main.noHosts')}</h1>
    {:else}
      <h1 id="start-title" class="sr-only">{t(recent.length ? 'main.start.recent' : 'main.start.hosts')}</h1>
      {#if !sidebarOpen}<button type="button" onclick={onsidebar}>{t('main.showTree')}</button>{/if}
    {/if}
    <form class={['quick', { bad }]} onsubmit={quick}>
      <input bind:this={field} bind:value={text} placeholder="user@host" aria-label={t('main.quick')} aria-invalid={bad} title={t('main.quick')}
        maxlength="400" autocomplete="off" autocapitalize="off" spellcheck="false" oninput={() => (bad = false)} />
      <button type="submit" class="primary">{t('main.connect')}</button>
    </form>
    {#if !empty && reopen.length}
      <div class="reopen">
        <span><Icon name="history" size={16} /> {t('main.start.lastOpen', { names: reopen.map((h) => host(h).name).join(', ') })}</span>
        <button type="button" class="primary" onclick={onrestore}>{t('main.start.reopen', { n: reopen.length })}</button>
        <button type="button" onclick={ondismiss}>{t('main.start.notNow')}</button>
      </div>
    {/if}
    {#if !empty && rows.length}
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <ul class="recent" aria-label={t(recent.length ? 'main.start.recentList' : 'main.start.hosts')} onkeydown={arrows}>
        {#each rows as r (r.id)}
          {const n = $derived(host(r.id))}
          {const color = $derived(n.tabColor ? TAB_COLORS[n.tabColor] : null)}
          {const address = $derived(users[r.id] ? `${users[r.id]}@${n.address}` : (n.address ?? ''))}
          {const about = $derived({ name: n.name, protocol: PROTOCOLS[n.protocol ?? 'ssh'].label, address, color: color?.css ? `, ${t('main.colorOf', { color: color.label.toLowerCase() })}` : '' })}
          <li>
            <button type="button" class={['recent-host', { colored: !!color?.css }]} onclick={() => onconnect(r.id)} style:--host-color={color?.css ?? null}
              aria-label={r.at === undefined ? t('main.start.connectHost', about) : t('main.start.connect', { ...about, when: when(r.at) })}>
              <span class="tile" aria-hidden="true">{about.protocol}</span>
              <span class="recent-text"><span class="recent-name ellipsis">{n.name}</span><span class="recent-addr ellipsis">{address}</span></span>
              {#if r.at !== undefined}<span class="recent-when" title={when(r.at)}>{ago(r.at)}</span>{/if}
            </button>
          </li>
        {/each}
      </ul>
    {/if}
    <div class="actions">
      <button type="button" onclick={onnew}>{t('main.newHost')}</button>
      <button type="button" onclick={onimport}>{t('main.start.import')}</button>
    </div>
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
  .start { height: 100%; overflow: auto; display: flex; justify-content: center; padding: 32px; }
  /* One centred column (`margin: auto`, so a small window still scrolls to its top). */
  .start-in { --control-h: 36px; width: 100%; max-width: 420px; margin: auto; display: flex; flex-direction: column; align-items: center; gap: 18px; }
  .start-in > :global(.mug) { width: 72px; height: 72px; flex: none; }
  .start-in > :global(.mug .fill) { opacity: 0.4; }
  .actions { display: flex; flex-wrap: wrap; justify-content: center; gap: 8px; }
  .actions button { height: var(--control-h); padding: 0 14px; }
  .actions button:not(:hover) { background: none; }
  .reopen {
    width: 100%; display: flex; align-items: center; flex-wrap: wrap; gap: 12px; padding: 12px 16px;
    border: 1px solid var(--line); border-radius: var(--radius); background: var(--surface);
  }
  .reopen span { flex: 1 0 100%; min-width: 0; display: flex; align-items: center; gap: 8px; color: var(--fg-muted); }
  .recent { width: 100%; list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: minmax(0, 1fr); gap: 2px; }
  /* A low window keeps the shortcuts in view: a shorter list, tighter gaps. */
  @media (max-height: 560px) {
    .start { padding: 16px; }
    .start-in { gap: 12px; }
    .recent li:nth-child(n + 4) { display: none; }
  }
  .recent-host {
    width: 100%; height: auto; display: flex; align-items: center; gap: 12px; padding: 8px 10px; text-align: left;
    border: 1px solid transparent; border-radius: 10px; background: none; font-weight: 400;
  }
  .recent li:first-child .recent-host, .recent-host:hover:not(:disabled) { background: var(--muted); }
  /* The host's colour, as in the tree. */
  .recent-host.colored { box-shadow: inset 3px 0 0 var(--host-color); }
  .tile {
    flex: none; width: 36px; height: 36px; display: grid; place-items: center; border-radius: 10px;
    background: var(--plate); color: var(--plate-ink); font-size: 11px; font-weight: 600;
  }
  /* The first row is on --muted, close to --plate: its tile keeps an edge. */
  .recent li:first-child .tile { box-shadow: 0 0 0 1px var(--border); }
  .recent-text { flex: 1; min-width: 0; display: grid; }
  .recent-name { font-weight: 500; }
  .ellipsis { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .recent-addr, .recent-when { color: var(--fg-muted); }
  .recent-when { flex: none; font-size: var(--text-sm); }
  .start h2 { margin: 0 0 -10px; font-size: var(--text-md); font-weight: 600; }
  .workspaces { list-style: none; display: flex; flex-wrap: wrap; justify-content: center; gap: 8px; margin: 0; padding: 0; }
  .workspaces li { max-width: 100%; }
  .workspaces button { display: flex; align-items: center; gap: 8px; max-width: 100%; }
  .chips { list-style: none; display: flex; flex-wrap: wrap; justify-content: center; gap: 8px 18px; margin: 0; padding: 0; color: var(--fg-muted); font-size: var(--text-help); }
  .chips li { display: inline-flex; align-items: center; gap: 4px; }
  .sr-only { position: absolute; width: 1px; height: 1px; margin: 0; overflow: hidden; clip: rect(0 0 0 0); }
  .quick { width: 100%; display: flex; gap: 8px; padding: 6px 6px 6px 14px; border: 1px solid var(--border); border-radius: 10px; }
  .quick:focus-within { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .quick.bad { border-color: var(--danger); }
  .quick input { flex: 1; min-width: 0; height: var(--control-h); padding: 0; border: 0; background: none; }
  .quick button { height: var(--control-h); padding: 0 14px; }
  kbd {
    font: 500 12px var(--font-ui); color: var(--fg-muted); border: 1px solid var(--border); border-radius: var(--radius-sm);
    padding: 1px 6px; white-space: nowrap;
  }
</style>
