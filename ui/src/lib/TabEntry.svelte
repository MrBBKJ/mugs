<script lang="ts">
  import Icon from './Icon.svelte';
  import SessionState from './SessionState.svelte';
  import { geometry } from './layout';
  import { TAB_COLORS } from './vt';
  import { t } from './i18n';
  import type { BarItem, Tab, TabsState } from './tabsState.svelte';

  /** One entry of the tab bar: a session, or a split (its sessions as one entry). Dragging and
   *  menus belong to the bar (`Main`), which passes them in. */
  let { item, tabs, focusedTab, about, dragged, dropBefore, ondragstart, ondragend, oncontextmenu, onover, ondrop }: {
    item: BarItem;
    tabs: TabsState;
    /** The tab whose session has the keyboard. */
    focusedTab: number | null;
    /** What a screen reader says of a session's tab. */
    about: (t: Tab) => string;
    dragged: boolean;
    /** What is dragged would go before this entry. */
    dropBefore: boolean;
    ondragstart: (e: DragEvent) => void;
    ondragend: () => void;
    oncontextmenu: (e: MouseEvent) => void;
    onover: (e: DragEvent) => void;
    ondrop: (e: DragEvent) => void;
  } = $props();

  const red = TAB_COLORS.red.css;
</script>

{#if 'tab' in item}
  {@const tab = item.tab}
  {@const on = tabs.view === null && tab.key === tabs.active}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="tab" class:active={on} class:session-focus={tab.key === focusedTab} style:--tab-color={tab.color} class:colored={!!tab.color}
    class:drop-before={dropBefore} class:dragged
    draggable="true" title={t('main.tab.dragTip')}
    {ondragstart} {ondragend} {oncontextmenu} ondragover={onover} {ondrop}
    onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
    onauxclick={(e) => { if (e.button === 1) { e.preventDefault(); tabs.close(tab.key); } }}>
    <button role="tab" aria-selected={on} class="tab-title" title={about(tab)} aria-label={about(tab)}
      onclick={() => tabs.select(tab.key)}>
      <SessionState status={tab.status} rdp={tab.rdp} />
      {#if tab.color === red}<span class="danger-mark" aria-hidden="true"><Icon name="alert" size={13} /></span>{/if}
      <span class="name">{tab.title}</span>
      <!-- Watching for quiet outranks "new data": that data is what is being waited out. -->
      {#if tab.activity === 'bell'}<span class="act" aria-hidden="true"><Icon name="bell" size={13} /></span>
      {:else if tab.activity === 'quiet'}<span class="act" aria-hidden="true"><Icon name="check" size={13} /></span>
      {:else if tab.watchQuiet}<span class="act watching" aria-hidden="true" title={t('main.watchQuiet')}><Icon name="coffee" size={13} /></span>
      {:else if tab.activity === 'output'}<span class="act-dot" aria-hidden="true"></span>{/if}
      {#if tab.warning}<span class="tab-warn" title={tab.warning} aria-label={tab.warning}><Icon name="alert" size={14} /></span>{/if}
    </button>
    <button class="tab-close" aria-label={t('main.closeOf', { name: tab.title })} title={t('main.close')} onclick={() => tabs.close(tab.key)}><Icon name="x" size={13} /></button>
  </div>
{:else}
  {@const on = tabs.view === item.group}
  {@const names = item.tabs.map((x) => x.title).join(', ')}
  {@const waitingIn = item.tabs.filter((x) => x.status === 'waiting').length}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="tab group" class:active={on} class:session-focus={item.tabs.some((t) => t.key === focusedTab)} class:dragged class:drop-before={dropBefore}
    draggable="true" title={t('main.group.dragTip')}
    {ondragstart} {ondragend} {oncontextmenu} ondragover={onover} {ondrop}>
    <button role="tab" aria-selected={on} class="tab-title"
      aria-label={t('main.group.about', { n: item.tabs.length, names }) + (waitingIn ? t('main.waitingSuffix', { n: waitingIn }) : '')}
      title={t('main.group.title', { names })} onclick={() => tabs.selectGroup(item.group)}>
      <span class="mini" aria-hidden="true">
        {#each geometry(item.layout).panes as p (p.key)}
          {@const [l, top, r, b] = p.rect}
          <span style:left="{l * 100}%" style:top="{top * 100}%" style:width="{(r - l) * 100}%" style:height="{(b - top) * 100}%"></span>
        {/each}
      </span>
      {#if item.tabs.some((t) => t.color === red)}<span class="danger-mark" aria-hidden="true"><Icon name="alert" size={13} /></span>{/if}
      <span class="group-names">{names}</span>
      {#if waitingIn}<SessionState status="waiting" />
      {:else if item.tabs.some((t) => t.activity)}<span class="act-dot" aria-hidden="true"></span>{/if}
    </button>
    <button class="tab-close" aria-label={t('main.group.ungroup')} title={t('main.ungroup')}
      onclick={() => tabs.ungroup(item.group)}><Icon name="ungroup" size={14} /></button>
  </div>
{/if}

<style>
  .tab {
    position: relative; flex: 0 0 auto; display: flex; align-items: center; height: 36px; min-width: 120px; margin-bottom: 4px;
    border-radius: var(--radius); color: var(--fg-muted);
    transition: background-color var(--dur-fast) var(--ease), color var(--dur-fast) var(--ease);
  }
  .tab:hover { background: var(--muted); color: var(--fg); }
  .tab.active {
    height: 39px; margin-bottom: -1px; color: var(--fg); background: var(--bg);
    border: 1px solid var(--line); border-bottom-color: var(--bg); border-radius: var(--radius) var(--radius) 0 0;
  }
  /* The host's colour along the top of its tab. */
  .tab.colored::before {
    content: ''; position: absolute; left: 10px; right: 10px; top: -1px; height: 2px; border-radius: 2px; background: var(--tab-color);
  }
  /* The keyboard is inside this session (or one of the split's). */
  .tab.session-focus::after {
    content: ''; position: absolute; left: 10px; right: 10px; bottom: 0; height: 2px; border-radius: 2px; background: var(--tab-color, var(--accent));
  }
  .tab[draggable='true'] { cursor: grab; }
  .tab.dragged { opacity: 0.5; }
  .tab.drop-before { box-shadow: inset 2px 0 0 var(--accent); }
  .tab-title {
    display: flex; align-items: center; gap: var(--space-2); max-width: 220px; height: 100%; padding: 0 4px 0 12px;
    border: 0; border-radius: 0; background: none; color: inherit; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }
  .tab-title:hover:not(:disabled) { background: none; }
  /* A long host name gives way (the full one is in the title); the icons stay. */
  .tab-title > * { flex: none; }
  .tab-title > .name, .tab-title > .group-names { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  /* A split's entry: a small picture of its panes and the sessions' names. */
  .tab.group .tab-title { max-width: 320px; }
  .mini { position: relative; flex: none; width: 20px; height: 14px; }
  .mini span { position: absolute; box-sizing: border-box; border: 1.5px solid currentColor; border-radius: 2px; margin: -0.75px; }
  .tab.group.active .mini { color: var(--accent); }
  .group-names { overflow: hidden; text-overflow: ellipsis; }
  .tab-close {
    width: 24px; height: 24px; padding: 0; margin-right: 8px; display: grid; place-items: center;
    border: 0; border-radius: var(--radius-sm); background: none; color: var(--fg-muted);
  }
  .tab-close:hover:not(:disabled) { color: var(--fg); background: var(--muted); }
  .danger-mark { color: var(--danger); display: grid; }
  .tab-warn { display: grid; color: var(--warn); }
  .act { display: grid; color: var(--accent); }
  .act.watching { color: var(--fg-muted); }
  .act-dot { flex: none; width: 7px; height: 7px; border-radius: 50%; background: var(--accent); }
</style>
