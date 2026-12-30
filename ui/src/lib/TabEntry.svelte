<script lang="ts">
  import { certWarning } from './cert';
  import { nowSec } from './clock';
  import Icon from './Icon.svelte';
  import SessionState from './SessionState.svelte';
  import SoundButton from './SoundButton.svelte';
  import { geometry } from './layout';
  import { t } from './i18n';
  import { onColor } from './theme.svelte';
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
</script>

{#if 'tab' in item}
  {const tab = $derived(item.tab)}
  {const on = $derived(tabs.view === null && tab.key === tabs.active)}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class={['tab', { active: on, 'session-focus': tab.key === focusedTab, colored: !!tab.color, 'drop-before': dropBefore, dragged }]} style:--tab-color={tab.color}
    style:--c={tab.color ?? 'var(--plate)'} style:--ink={tab.color ? onColor(tab.color) : 'var(--plate-ink)'}
    draggable="true" title={t('main.tab.dragTip')}
    {ondragstart} {ondragend} {oncontextmenu} ondragover={onover} {ondrop}
    onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
    onauxclick={(e) => { if (e.button === 1) { e.preventDefault(); tabs.close(tab.key); } }}>
    <button role="tab" aria-selected={on} class="tab-title" title={about(tab)} aria-label={about(tab)}
      onclick={() => tabs.select(tab.key)}>
      <SessionState status={tab.status} rdp={tab.rdp} />
      <span class="name">{tab.title}</span>
      <!-- Watching for quiet outranks "new data": that data is what is being waited out. -->
      {#if tab.activity === 'bell'}<span class="act" aria-hidden="true"><Icon name="bell" size={13} /></span>
      {:else if tab.activity === 'quiet'}<span class="act" aria-hidden="true"><Icon name="check" size={13} /></span>
      {:else if tab.watchQuiet}<span class="act watching" aria-hidden="true" title={t('main.watchQuiet')}><Icon name="coffee" size={13} /></span>
      {:else if tab.activity === 'output'}<span class="act-dot" aria-hidden="true"></span>{/if}
      {const warning = $derived([tab.warning, certWarning(tab.certUntil, nowSec())].filter(Boolean).join('. '))}
      {#if warning}<span class="tab-warn" title={warning} aria-label={warning}><Icon name="alert" size={14} /></span>{/if}
    </button>
    <SoundButton tabs={[tab]} name={tab.title} />
    <button class="tab-close" aria-label={t('main.closeOf', { name: tab.title })} title={t('main.close')} onclick={() => tabs.close(tab.key)}><Icon name="x" size={13} /></button>
  </div>
{:else}
  {const on = $derived(tabs.view === item.group)}
  {const names = $derived(item.tabs.map((x) => x.title).join(', '))}
  {const waitingIn = $derived(item.tabs.filter((x) => x.status === 'waiting').length)}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class={['tab group', { active: on, 'session-focus': item.tabs.some((t) => t.key === focusedTab), dragged, 'drop-before': dropBefore }]}
    style:--c="var(--plate)" style:--ink="var(--plate-ink)"
    draggable="true" title={t('main.group.dragTip')}
    {ondragstart} {ondragend} {oncontextmenu} ondragover={onover} {ondrop}>
    <button role="tab" aria-selected={on} class="tab-title"
      aria-label={t('main.group.about', { n: item.tabs.length, names }) + (waitingIn ? t('main.waitingSuffix', { n: waitingIn }) : '')}
      title={t('main.group.title', { names })} onclick={() => tabs.selectGroup(item.group)}>
      <span class="mini" aria-hidden="true">
        {#each geometry(item.layout).panes as p (p.key)}
          {const [l, top, r, b] = $derived(p.rect)}
          <span style:left="{l * 100}%" style:top="{top * 100}%" style:width="{(r - l) * 100}%" style:height="{(b - top) * 100}%"></span>
        {/each}
      </span>
      <span class="group-names">
        {#each item.tabs.length > 4 ? item.tabs.slice(0, 3) : item.tabs as x (x.key)}<span class="member" style:--tab-color={x.color}>{x.title}</span>{/each}
        {#if item.tabs.length > 4}<span>+{item.tabs.length - 3}</span>{/if}
      </span>
      {#if waitingIn}<SessionState status="waiting" />
      {:else if item.tabs.some((t) => t.activity)}<span class="act-dot" aria-hidden="true"></span>{/if}
    </button>
    <SoundButton tabs={item.tabs} name={names} />
    <button class="tab-close" aria-label={t('main.group.ungroup')} title={t('main.ungroup')}
      onclick={() => tabs.ungroup(item.group)}><Icon name="ungroup" size={14} /></button>
  </div>
{/if}

<style>
  /* A new tab grows into the bar (app.css: motion). */
  .tab { animation: tab-in var(--dur-pop) var(--ease-move); }
  @keyframes tab-in { from { opacity: 0; transform: scale(0.92); } }
  .tab {
    position: relative; flex: 0 0 auto; max-width: 100%; display: flex; align-items: center; height: 36px; margin-bottom: 4px;
    border-radius: var(--radius); color: var(--fg-muted);
    transition: background-color var(--dur-fast) var(--ease), color var(--dur-fast) var(--ease);
  }
  .tab:hover { background: var(--muted); color: var(--fg); }
  /* The host's colour along the top of its tab. */
  .tab.colored::before {
    content: ''; position: absolute; left: 0; right: 0; top: 0; height: 4px; border-radius: var(--radius) var(--radius) 0 0; background: var(--tab-color);
  }
  /* The active tab is filled with that colour and runs into the host bar below. */
  .tab.active::before { display: none; }
  .tab.active { height: 40px; margin-bottom: 0; border-radius: var(--radius) var(--radius) 0 0; background: var(--c); color: var(--ink); }
  /* The keyboard is inside this session (or one of the split's). */
  .tab.active.session-focus::after {
    content: ''; position: absolute; left: 10px; right: 10px; bottom: 3px; height: 2px; border-radius: 2px; background: var(--ink);
  }
  /* State, marks and buttons in their own colours would be lost on a solid fill. */
  .tab.active :global(:is(.state, .tab-warn, .act, .mini, .tab-close, button:not(:disabled))) { color: var(--ink); }
  .tab.active .act-dot { background: var(--ink); }
  .tab.active :global(button:hover:not(:disabled)) { background: color-mix(in srgb, var(--ink) 16%, transparent); }
  .tab.active .tab-title:hover:not(:disabled) { background: none; }
  .tab.active :global(button:focus-visible) { outline-color: var(--ink); outline-offset: -2px; }
  .tab[draggable='true'] { cursor: grab; }
  .tab.dragged { opacity: 0.5; }
  .tab.drop-before { box-shadow: inset 2px 0 0 var(--accent); }
  .tab-title {
    display: flex; align-items: center; gap: var(--space-2); min-width: 0; max-width: 220px; height: 100%; padding: 0 4px 0 12px;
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
  /* Each name is cut on its own, so they never run into one another. */
  .group-names { display: flex; gap: var(--space-2); }
  .member { flex: 0 1 auto; min-width: calc(5ch + 10px); overflow: hidden; text-overflow: ellipsis; padding-left: 6px; border-left: 4px solid var(--tab-color, currentColor); }
  .tab-close {
    width: 24px; height: 24px; padding: 0; margin-right: 8px; display: grid; place-items: center;
    border: 0; border-radius: var(--radius-sm); background: none; color: var(--fg-muted);
  }
  .tab-close:hover:not(:disabled) { color: var(--fg); background: var(--muted); }
  .tab-warn { display: grid; color: var(--warn); }
  .act { display: grid; color: var(--accent); }
  .act.watching { color: var(--fg-muted); }
  .act-dot { flex: none; width: 7px; height: 7px; border-radius: 50%; background: var(--accent); }
</style>
