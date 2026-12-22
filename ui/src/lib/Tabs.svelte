<script lang="ts">
  import { fromAction } from 'svelte/attachments';
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import type { IconName } from './icons';
  import { t } from './i18n';
  import { slideMark } from './motion';
  /**
   * A row of tabs (WAI-ARIA tabs pattern). The panels belong to the parent: give each
   * `id="{prefix}-panel-{tab}" role="tabpanel" aria-labelledby="{prefix}-tab-{tab}"` and
   * `hidden={active !== tab}`. Arrow keys, Home and End move between tabs.
   */
  let { tabs, active = $bindable(), prefix, label, vertical = false, below = 0, stacked = $bindable(false), compact = false }: {
    /** `note`: a short muted remark after the label (e.g. how many values are set). */
    tabs: { id: string; label: string; mark?: boolean; icon?: IconName; note?: string }[];
    active: string;
    /** Unique per page: the ids of tabs and panels start with it. */
    prefix: string;
    label: string;
    /** A list down the side (arrow up/down) instead of a row. */
    vertical?: boolean;
    /**
     * With `vertical`: when the nearest `[data-tabs-host]` is narrower than this many px, the list turns into a
     * scrolling row (`stacked`, for the parent to lay out above its panel). 0: never.
     */
    below?: number;
    stacked?: boolean;
    /** With `vertical`: icons only (labels stay for screen readers and as a tooltip). */
    compact?: boolean;
  } = $props();

  let list: HTMLDivElement;
  const column = $derived(vertical && !stacked);

  onMount(() => {
    const host = list.closest<HTMLElement>('[data-tabs-host]');
    if (!host || !below) return;
    const ro = new ResizeObserver(() => (stacked = host.clientWidth < below));
    ro.observe(host);
    return () => ro.disconnect();
  });

  // In a row that scrolls, the picked tab stays in view (e.g. a section opened in a wider window).
  $effect(() => {
    if (column) return;
    const tab = list.querySelector<HTMLElement>(`#${prefix}-tab-${active}`);
    if (tab) requestAnimationFrame(() => tab.scrollIntoView({ inline: 'nearest', block: 'nearest' }));
  });

  function key(e: KeyboardEvent) {
    const i = tabs.findIndex((t) => t.id === active);
    const moves: Record<string, number> = column
      ? { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: tabs.length - 1 }
      : { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 };
    const next = moves[e.key];
    if (next === undefined) return;
    e.preventDefault();
    active = tabs[(next + tabs.length) % tabs.length].id;
    queueMicrotask(() => list.querySelector<HTMLButtonElement>(`#${prefix}-tab-${active}`)?.focus());
  }
</script>

<div class={['tabs', { vertical: column, compact: column && compact }]} role="tablist" aria-label={label} aria-orientation={column ? 'vertical' : 'horizontal'}
  bind:this={list} tabindex="-1" onkeydown={key} {@attach fromAction(slideMark, () => ({ pick: `#${prefix}-tab-${active}`, deps: [JSON.stringify(tabs), column] }))}>
  <span class="ind" aria-hidden="true"></span>
  {#each tabs as tab (tab.id)}
    <button type="button" role="tab" id="{prefix}-tab-{tab.id}" aria-controls="{prefix}-panel-{tab.id}"
      title={column && compact ? tab.label : undefined} aria-selected={active === tab.id} tabindex={active === tab.id ? 0 : -1} onclick={() => (active = tab.id)}>
      {#if tab.icon && column}<Icon name={tab.icon} size={16} />{/if}<span class="lbl">{tab.label}</span>{#if tab.note}<span class="note">{tab.note}</span>{/if}{#if tab.mark}<span class="mark" aria-label={t('main.tabs.mark')} title={t('main.tabs.markTip')}>•</span>{/if}
    </button>
  {/each}
</div>

<style>
  .tabs { display: flex; gap: 2px; border-bottom: 1px solid var(--line); overflow-x: auto; flex: none; scrollbar-width: thin; position: relative; }
  /* The sliding highlight (`slideMark`): an underline in a row, a surface step in a list. */
  .ind { display: none; position: absolute; left: 0; top: 0; pointer-events: none; }
  .tabs:global([data-mark]) .ind {
    display: block; width: var(--mw); height: 2px; background: var(--accent);
    transform: translate(var(--mx), calc(var(--my) + var(--mh) - 2px));
  }
  .tabs.vertical:global([data-mark]) .ind { height: var(--mh); background: var(--muted); border-radius: var(--radius); transform: translate(var(--mx), var(--my)); }
  .tabs:global([data-mark='glide']) .ind {
    transition: transform var(--dur-pop) var(--ease-move), width var(--dur-pop) var(--ease-move), height var(--dur-pop) var(--ease-move);
  }
  button { position: relative; }
  .tabs:focus { outline: none; }
  button {
    display: inline-flex; align-items: center; gap: 8px;
    height: 34px; padding: 0 var(--space-3); border: 0; border-radius: 6px 6px 0 0; background: none;
    color: var(--fg-muted); white-space: nowrap; box-shadow: inset 0 -2px 0 transparent;
  }
  button:focus-visible { outline-offset: -2px; }
  button:hover { color: var(--fg); background: var(--muted); }
  button[aria-selected='true'] { color: var(--fg); font-weight: 500; }
  /* Until the highlight is placed, the picked tab marks itself. */
  .tabs:not([data-mark]) button[aria-selected='true'] { box-shadow: inset 0 -2px 0 var(--accent); }
  .mark { margin-left: 4px; color: var(--danger); font-weight: 600; }
  .note { margin-left: auto; padding-left: 8px; color: var(--accent); font-size: var(--text-sm); font-weight: 400; white-space: nowrap; }
  .vertical { flex-direction: column; border-bottom: 0; gap: 2px; overflow: visible; }
  .vertical button { display: flex; align-items: center; gap: 12px; height: auto; min-height: 36px; padding-block: 8px; border-radius: var(--radius); text-align: left; box-shadow: none; white-space: normal; }
  /* The count sits under the label, so long labels keep their line. */
  .vertical button { flex-wrap: wrap; row-gap: 0; }
  .vertical .lbl { flex: 1; min-width: 0; }
  .vertical .note { order: 2; flex-basis: 100%; margin: 0; padding: 0 0 0 26px; }
  .vertical .mark { order: 1; }
  .compact .lbl, .compact .note { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  .compact button { position: relative; justify-content: center; }
  .compact .mark { position: absolute; top: 2px; right: 4px; margin: 0; }
  .vertical button[aria-selected='true'] { font-weight: 500; }
  .tabs.vertical:not([data-mark]) button[aria-selected='true'] { background: var(--muted); }
  .tabs:global([data-mark]) button[aria-selected='true']:hover { background: none; }
  .vertical button[aria-selected='true'] :global(svg) { color: var(--accent); }
</style>
