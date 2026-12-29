<script module lang="ts">
  import type { IconName } from './icons';
  /** A button of the session, on its host bar (or in its menu when the pane is narrow). */
  export interface PaneAction {
    label: string; tip: string; icon: IconName; run: (button: HTMLElement) => void;
    pressed?: boolean;
    /** It opens a menu, and whether that menu is open. */
    expanded?: boolean;
  }
</script>

<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import SessionState from './SessionState.svelte';
  import SoundButton from './SoundButton.svelte';
  import { onColor } from './theme.svelte';
  import { t } from './i18n';
  import type { Tab } from './tabsState.svelte';

  /** The host bar over a session, in the folder's colour: how the host is reached, what of this
   *  computer it sees, its meters and buttons. In a split also its name, typing to several panes
   *  and closing, and it can be dragged like the tab. Its contents follow the pane's width (the
   *  pane is the size container). */
  let { tab, split, focused, sharing, actions, meters, onmore, onclose, ondragstart, ondragend, oncontextmenu }: {
    tab: Tab;
    split: boolean;
    /** The pane with the keyboard: the only one with buttons. */
    focused: boolean;
    /** Typing to several panes is on: the "Pisz razem" choice shows. */
    sharing: boolean;
    actions: PaneAction[];
    /** `wide`: there is room for them (they are not read otherwise). */
    meters: Snippet<[boolean]>;
    onmore: (button: HTMLElement) => void;
    onclose: () => void;
    ondragstart: (e: DragEvent) => void;
    ondragend: () => void;
    oncontextmenu: (e: MouseEvent) => void;
  } = $props();

  let width = $state(0);
  const colour = $derived(tab.color ?? 'var(--plate)');
  const joins = $derived(split && sharing && !tab.rdp);
  const shares = $derived(tab.status === 'open' ? tab.shares : undefined);
  // A press on these must not move the keyboard first: the buttons appearing would push them away.
  const stay = { onpointerdown: (e: Event) => e.stopPropagation(), onmousedown: (e: Event) => e.preventDefault() };
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class={['pane-head', { split, on: focused, joins, sharing: !!shares }]} style:--c={colour} style:--ink={tab.color ? onColor(tab.color) : 'var(--plate-ink)'} bind:clientWidth={width}
  draggable={split} ondragstart={split ? ondragstart : undefined} ondragend={split ? ondragend : undefined}
  {oncontextmenu}
  onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
  onauxclick={(e) => { if (split && e.button === 1) { e.preventDefault(); onclose(); } }}
  title={split ? t('main.pane.dragTip') : undefined}>
  {#if split}
    <div class="id">
      <SessionState status={tab.status} rdp={tab.rdp} />
      <strong title="{tab.title}, {tab.address}">{tab.title}</strong>
    </div>
  {/if}
  <span class="where">{tab.address}{tab.via.length ? t('main.pane.via', { hosts: tab.via.join(t('main.pane.and')) }) : ''}</span>
  <span class="proto">{tab.protocol}</span>
  {#if tab.warning}<span class="plain" role="img" aria-label={tab.warning} title={tab.warning}><Icon name={tab.protocol === 'Telnet' || tab.protocol === 'VNC' ? 'lockOpen' : 'alert'} size={14} /></span>{/if}
  <span class="spacer"></span>
  {#if split && tab.size}<span class="term-info">{tab.termType}, {tab.size}</span>{/if}
  {#if shares}
    {const full = $derived(t(shares === 'drives' ? 'session.rdp.drives' : 'session.rdp.folders'))}
    <span class="shares" role="status" title={full}>
      <Icon name="alert" size={14} /><span class="short" aria-hidden="true">{t(shares === 'drives' ? 'session.rdp.drivesShort' : 'session.rdp.foldersShort')}</span>
      <span class="unseen">{full}</span>
    </span>
  {/if}
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <div class="meters" {...stay}>{@render meters(width >= (joins ? 760 : 460))}</div>
  {#if joins}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
    <label class={['join', { on: tab.listen === true }]} title={t('main.pane.joinTip')}
      onclick={(e) => e.stopPropagation()} {...stay}>
      <input type="checkbox" aria-label={t('main.pane.joinOf', { name: tab.title })} checked={tab.listen === true} onchange={(e) => (tab.listen = e.currentTarget.checked)} />
      <span class="join-text">{t('main.pane.join')}</span>
    </label>
  {/if}
  {#if focused && actions.length}
    <div class="actions">
      {#if width < 360}
        <button type="button" class="act" aria-haspopup="menu" aria-label={t('main.pane.more')} title={t('main.pane.more')}
          onclick={(e) => onmore(e.currentTarget)}><Icon name="more" size={16} /></button>
      {:else}
        {#each actions as a (a.icon)}
          <button type="button" class="act" aria-pressed={a.pressed} aria-haspopup={a.expanded === undefined ? undefined : 'menu'} aria-expanded={a.expanded}
            aria-label={a.tip} title={a.tip} onclick={(e) => a.run(e.currentTarget)}>
            <Icon name={a.icon} size={16} /><span class="label">{a.label}</span>{#if a.expanded !== undefined}<Icon name="chevronDown" size={14} />{/if}
          </button>
        {/each}
      {/if}
    </div>
  {/if}
  {#if split}
    <SoundButton tabs={[tab]} name={tab.title} />
    <button type="button" class="act pane-close" aria-label={t('main.closeOf', { name: tab.title })} title={t('main.pane.close')}
      onclick={(e) => { e.stopPropagation(); onclose(); }}><Icon name="x" size={16} /></button>
  {/if}
</div>

<style>
  .pane-head {
    flex: none; display: flex; align-items: center; gap: var(--space-2); height: 36px; padding-right: var(--space-1);
    font-size: var(--text-help); color: var(--fg); user-select: none; white-space: nowrap; overflow: hidden;
    background: light-dark(color-mix(in srgb, var(--c) 14%, var(--surface)), color-mix(in srgb, var(--c) 24%, var(--surface)));
    border-top: 2px solid var(--c);
    font-variant-numeric: tabular-nums;
  }
  .split { height: 38px; border-top: 0; border-bottom: 2px solid var(--c); cursor: grab; }
  .pane-head > * { flex: none; }
  .id { align-self: stretch; display: flex; align-items: center; gap: var(--space-2); flex: 0 1 auto; min-width: 0; padding: 0 var(--space-3); font-size: var(--text-lg); }
  .on .id { background: var(--c); color: var(--ink); }
  /* The state's own colours would be lost on a solid folder colour. */
  .id :global(.state) { flex: none; }
  .on .id :global(.state) { color: inherit; }
  strong { min-width: 4ch; font-weight: 600; overflow: hidden; text-overflow: ellipsis; }
  /* The host's name stays; the address and the terminal size give way first. */
  .where, .term-info { flex: 0 100 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .pane-head:not(.split) .where { padding-left: var(--space-3); }
  .plain { display: grid; }
  .spacer { flex: 1 1 0; min-width: 0; }
  .term-info { font-size: var(--text-sm); }
  .shares {
    display: flex; align-items: center; gap: 6px; padding: 1px var(--space-2); border-radius: var(--radius-sm);
    color: var(--warn-fg); background: var(--warn-bg); border: 1px solid var(--warn); font-size: var(--text-sm);
  }
  /* Read aloud, not shown. */
  .unseen { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .meters { display: flex; align-items: center; gap: var(--space-3); }
  .meters:empty { display: none; }
  .join { display: inline-flex; align-items: center; gap: 4px; font-size: var(--text-sm); padding: 2px 8px; border: 1px solid color-mix(in srgb, var(--fg) 45%, transparent); border-radius: var(--radius-sm); cursor: pointer; }
  .join.on { color: var(--warn-fg); background: var(--warn-bg); border-color: var(--warn); }
  .join input { height: auto; margin: 0; }
  .actions { display: flex; gap: 2px; }
  .act { display: flex; align-items: center; gap: 6px; height: 30px; min-width: 28px; padding: 0 var(--space-2); justify-content: center; border-color: transparent; background: none; color: var(--fg); }
  .act:hover:not(:disabled) { background: color-mix(in srgb, var(--fg) 12%, transparent); }
  .act[aria-pressed='true'] { background: var(--accent); color: var(--on-accent); }
  .pane-head > :global(button:not(.act)) { color: var(--fg); }

  /* The name comes before the terminal size and the buttons' words. */
  @container (max-width: 1400px) { .term-info { display: none; } }
  @container (max-width: 1280px) {
    .joins .label { display: none; }
    .joins .act { padding: 0 6px; }
  }
  @container (max-width: 1100px) {
    .split .label { display: none; }
    .split .act { padding: 0 6px; }
  }
  @container (max-width: 960px) {
    .label { display: none; }
    .act { padding: 0 6px; }
  }
  @container (max-width: 640px) {
    .sharing .where { display: none; }
    .shares .short { display: none; }
    .id { padding: 0 var(--space-2); font-size: var(--text-md); }
  }
  @container (max-width: 520px) { .joins .proto { display: none; } }
  @container (max-width: 460px) {
    .where, .join-text { display: none; }
    .pane-head { gap: var(--space-1); }
  }
  @container (max-width: 300px) { .proto, .plain { display: none; } }
  @container (max-width: 160px) {
    .id :global(.state) { display: none; }
    .id { padding: 0 6px; }
    /* No room for the name beside a warning or a choice, the menu and closing: the middle button
       and the pane's menu still close it. */
    .on.joins .pane-close, .on.sharing .pane-close { display: none; }
  }
</style>
