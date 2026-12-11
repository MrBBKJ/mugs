<script lang="ts">
  import Icon from './Icon.svelte';
  import SessionState from './SessionState.svelte';
  import { TAB_COLORS } from './vt';
  import { t } from './i18n';
  import type { Tab } from './tabsState.svelte';

  /** A pane's header in a split: the host, how it is reached, the terminal, typing to several
   *  panes, closing. It can be dragged like the tab. Its contents follow the pane's width (the
   *  pane is the size container). */
  let { tab, focused, sharing, onclose, ondragstart, ondragend, oncontextmenu }: {
    tab: Tab;
    /** The pane with the keyboard. */
    focused: boolean;
    /** Typing to several panes is on: the "Pisz razem" choice shows. */
    sharing: boolean;
    onclose: () => void;
    ondragstart: (e: DragEvent) => void;
    ondragend: () => void;
    oncontextmenu: (e: MouseEvent) => void;
  } = $props();
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="pane-head" class:on={focused} style:--tab-color={tab.color}
  draggable="true" {ondragstart} {ondragend} {oncontextmenu}
  onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
  onauxclick={(e) => { if (e.button === 1) { e.preventDefault(); onclose(); } }}
  title={t('main.pane.dragTip')}>
  {#if tab.color === TAB_COLORS.red.css}<span class="danger-mark" title={t('main.pane.red')}><Icon name="alert" size={13} /></span>{/if}
  <SessionState status={tab.status} rdp={tab.rdp} />
  <strong title="{tab.title}, {tab.address}">{tab.title}</strong>
  <span class="where">{tab.address}{tab.via.length ? t('main.pane.via', { hosts: tab.via.join(t('main.pane.and')) }) : ''}</span>
  <span class="proto">{tab.protocol}</span>
  <span class="spacer"></span>
  {#if tab.size}<span class="term-info">{tab.termType}, {tab.size}</span>{/if}
  {#if sharing && !tab.rdp}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
    <label class="join" class:on={tab.listen === true} title={t('main.pane.joinTip')}
      onclick={(e) => e.stopPropagation()} onpointerdown={(e) => e.stopPropagation()}>
      <input type="checkbox" aria-label={t('main.pane.joinOf', { name: tab.title })} checked={tab.listen === true} onchange={(e) => (tab.listen = e.currentTarget.checked)} />
      <span class="join-text">{t('main.pane.join')}</span>
    </label>
  {/if}
  <button type="button" class="pane-close" aria-label={t('main.closeOf', { name: tab.title })} title={t('main.pane.close')}
    onclick={(e) => { e.stopPropagation(); onclose(); }}>×</button>
</div>

<style>
  .pane-head {
    flex: none; display: flex; align-items: center; gap: 12px; height: 38px; padding: 0 12px 0 16px;
    font-size: var(--text-help); color: var(--fg-muted); background: var(--surface); border-bottom: 1px solid var(--line);
    box-shadow: inset 3px 0 0 var(--tab-color, transparent); cursor: grab; user-select: none; white-space: nowrap; overflow: hidden;
  }
  .pane-head > * { flex: none; }
  /* The host's name stays; the address and the terminal size give way first. */
  strong { flex: 0 1 auto; min-width: 4ch; color: var(--fg); font-weight: 500; overflow: hidden; text-overflow: ellipsis; }
  .where, .term-info { flex: 0 100 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .proto { font-size: 12px; border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 1px 8px; }
  .pane-head.on { color: var(--fg-muted); }
  .spacer { flex: 1 1 0; min-width: 0; }
  .term-info { font-size: 12px; }
  .danger-mark { color: var(--danger); display: grid; }
  .join { display: inline-flex; align-items: center; gap: 4px; font-size: 12px; padding: 2px 8px; border: 1px solid var(--border); border-radius: var(--radius-sm); cursor: pointer; }
  .join.on { color: var(--warn-fg); background: var(--warn-bg); border-color: var(--warn); }
  .join input { margin: 0; }
  @container (max-width: 600px) { .term-info { display: none; } }
  @container (max-width: 360px) {
    .join-text { display: none; }
    .join { padding: 2px 8px; }
  }
  @container (max-width: 300px) { .where, .proto { display: none; } }
  .pane-close { width: 26px; height: 26px; padding: 0; border: 0; border-radius: var(--radius-sm); background: none; color: var(--fg-muted); }
  .pane-close:hover:not(:disabled) { color: var(--fg); background: var(--muted); }
</style>
