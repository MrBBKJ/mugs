<script lang="ts">
  import { onDestroy } from 'svelte';
  import Icon from './Icon.svelte';
  import SessionState from './SessionState.svelte';
  import SoundButton from './SoundButton.svelte';
  import { geometry } from './layout';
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

  /** The preview of an RDP session that is not on screen: where it opens, after a moment's rest. */
  let preview = $state<{ x: number; y: number } | null>(null);
  let wait: ReturnType<typeof setTimeout> | undefined;
  function show(e: Event) {
    const el = (e.currentTarget as HTMLElement).closest('.tab')!;
    clearTimeout(wait);
    wait = setTimeout(() => {
      const r = el.getBoundingClientRect();
      preview = { x: Math.max(4, Math.min(r.left, window.innerWidth - 340)), y: r.bottom };
    }, 500);
  }
  function hide() {
    clearTimeout(wait);
    preview = null;
  }
  onDestroy(() => clearTimeout(wait));
  const peek = $derived('tab' in item && !tabs.shown.includes(item.tab.key) ? item.tab.peek : undefined);
</script>

{#if 'tab' in item}
  {const tab = $derived(item.tab)}
  {const on = $derived(tabs.view === null && tab.key === tabs.active)}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class={['tab', { active: on, 'session-focus': tab.key === focusedTab, colored: !!tab.color, 'drop-before': dropBefore, dragged }]} style:--tab-color={tab.color}
    draggable="true" title={preview && peek ? '' : t('main.tab.dragTip')}
    ondragstart={(e) => { hide(); ondragstart(e); }} {ondragend} oncontextmenu={(e) => { hide(); oncontextmenu(e); }} ondragover={onover} {ondrop}
    onmouseenter={show} onmouseleave={hide} onkeydown={(e) => { if (e.key === 'Escape') hide(); }}
    onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
    onauxclick={(e) => { if (e.button === 1) { e.preventDefault(); tabs.close(tab.key); } }}>
    <button role="tab" aria-selected={on} class="tab-title" title={preview && peek ? '' : about(tab)} aria-label={about(tab)}
      onfocus={(e) => { if (e.currentTarget.matches(':focus-visible')) show(e); }} onblur={hide}
      onclick={() => { hide(); tabs.select(tab.key); }}>
      <SessionState status={tab.status} rdp={tab.rdp} />
      <span class="name">{tab.title}</span>
      <!-- Watching for quiet outranks "new data": that data is what is being waited out. -->
      {#if tab.activity === 'bell'}<span class="act" aria-hidden="true"><Icon name="bell" size={13} /></span>
      {:else if tab.activity === 'quiet'}<span class="act" aria-hidden="true"><Icon name="check" size={13} /></span>
      {:else if tab.watchQuiet}<span class="act watching" aria-hidden="true" title={t('main.watchQuiet')}><Icon name="coffee" size={13} /></span>
      {:else if tab.activity === 'output'}<span class="act-dot" aria-hidden="true"></span>{/if}
      {#if tab.warning}<span class="tab-warn" title={tab.warning} aria-label={tab.warning}><Icon name="alert" size={14} /></span>{/if}
    </button>
    <SoundButton tabs={[tab]} name={tab.title} />
    <button class="tab-close" aria-label={t('main.closeOf', { name: tab.title })} title={t('main.close')} onclick={() => tabs.close(tab.key)}><Icon name="x" size={13} /></button>
    {#if preview && peek}
      <!-- For the pointer only: the keyboard switches with the tab itself. `data-cover`: Windows'
           own client in the tab below draws over the page, so it hides meanwhile. -->
      <button type="button" class="preview" data-cover tabindex="-1" aria-label={t('session.rdp.preview', { name: tab.title })}
        style:left="{preview.x}px" style:top="{preview.y}px" draggable="false"
        onmousedown={(e) => { e.preventDefault(); e.stopPropagation(); }}
        onauxclick={(e) => e.stopPropagation()} oncontextmenu={(e) => { e.preventDefault(); e.stopPropagation(); }}
        onclick={(e) => { e.stopPropagation(); hide(); tabs.select(tab.key); }}>
        <canvas {@attach (c: HTMLCanvasElement) => peek(c)}></canvas>
      </button>
    {/if}
  </div>
{:else}
  {const on = $derived(tabs.view === item.group)}
  {const names = $derived(item.tabs.map((x) => x.title).join(', '))}
  {const waitingIn = $derived(item.tabs.filter((x) => x.status === 'waiting').length)}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class={['tab group', { active: on, 'session-focus': item.tabs.some((t) => t.key === focusedTab), dragged, 'drop-before': dropBefore }]}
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
      <span class="group-names">{names}</span>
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
    position: relative; flex: 0 0 auto; display: flex; align-items: center; height: 36px; margin-bottom: 4px;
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
  .tab-warn { display: grid; color: var(--warn); }
  .act { display: grid; color: var(--accent); }
  .act.watching { color: var(--fg-muted); }
  .preview {
    position: fixed; z-index: 30; height: auto; padding: var(--space-2); cursor: pointer;
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-lg); box-shadow: var(--shadow-pop);
  }
  .preview:hover:not(:disabled) { background: var(--surface); border-color: var(--accent); }
  .preview:active:not(:disabled) { transform: none; }
  .preview canvas { display: block; width: 320px; max-width: 70vw; background: var(--term-bg); border-radius: var(--radius-sm); }
  .act-dot { flex: none; width: 7px; height: 7px; border-radius: 50%; background: var(--accent); }
</style>
