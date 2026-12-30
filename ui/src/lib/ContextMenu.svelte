<script lang="ts" module>
  import type { IconName } from './icons';
  /** `name`: the full accessible name when the label leans on a heading above it. */
  export type MenuItem =
    | {
        label: string; action: () => void; disabled?: boolean; name?: string; /** under a heading */ indent?: boolean;
        /** A line under the label. */ help?: string;
        /** One of a set of choices: shown as picked or not (`menuitemradio`). */ checked?: boolean;
        /** A small picture of panes: columns × rows. */ panes?: [number, number];
        /** Its keyboard shortcut, shown at the end. */ keys?: string;
        /** A line icon before the label (items without one keep the column when others have it). */ icon?: IconName;
        /** Destructive: shown in the danger colour. */ danger?: boolean;
      }
    /** Opens more items beside it (hover, click, Enter or →; ← or Esc goes back). */
    | { label: string; submenu: MenuItem[]; icon?: IconName; disabled?: boolean }
    | 'separator'
    /** A caption over the items that follow (not focusable). */
    | { heading: string };
</script>

<script lang="ts">
  import { onMount, tick } from 'svelte';
  import Icon from './Icon.svelte';
  import Self from './ContextMenu.svelte';

  /** A right-click menu at (x, y). Arrow keys move, Enter picks, Esc or a click outside closes. */
  let { x, y, items, label, onclose, sub = null }: {
    x: number;
    y: number;
    items: MenuItem[];
    label: string;
    /** Closes the whole menu (a submenu: its parent too). */
    onclose: () => void;
    /** Only for a submenu: `back` closes just it (← or Esc); `flip` is where it goes when there
     *  is no room on the right (the parent's left edge); `focus` moves focus into it at once. */
    sub?: { back: () => void; flip: number; focus: boolean } | null;
  } = $props();

  /** The open submenu: which item, and where. */
  let open = $state<{ i: number; x: number; y: number; flip: number; focus: boolean } | null>(null);

  let menu: HTMLDivElement;
  let left = $state(0);
  let top = $state(0);
  /** Measured and placed: only then is it shown (and does it grow). */
  let placed = $state(false);
  /** Where it grows from: the point it was opened at, inside the menu (a menu moved up or left
   *  to stay on screen grows from its lower or right side). */
  let origin = $state('0 0');

  onMount(async () => {
    left = x;
    top = y;
    await tick();
    // Keep the whole menu on screen.
    // Layout size: a bounding box would be of the menu still scaled down, so too small.
    const r = { width: menu.offsetWidth, height: menu.offsetHeight };
    const fits = x + r.width + 4 <= window.innerWidth;
    left = Math.max(4, sub && !fits ? sub.flip - r.width : Math.min(x, window.innerWidth - r.width - 4));
    top = Math.max(4, Math.min(y, window.innerHeight - r.height - 4));
    origin = `${Math.min(Math.max(x - left, 0), r.width)}px ${Math.min(Math.max(y - top, 0), r.height)}px`;
    placed = true;
    await tick();
    if (!sub || sub.focus) buttons()[0]?.focus();
  });

  /** Some entry has an icon: the others keep its column, so the labels line up. */
  const withIcons = $derived(items.some((i) => typeof i === 'object' && 'icon' in i && i.icon));
  // Only this menu's own entries, not those of an open submenu inside it.
  const buttons = () => [...menu.querySelectorAll<HTMLButtonElement>(':scope > button:not(:disabled)')];

  function key(e: KeyboardEvent) {
    // A submenu sits inside its parent: its keys must not move the parent too.
    e.stopPropagation();
    const list = buttons();
    const i = list.indexOf(document.activeElement as HTMLButtonElement);
    const next = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: list.length - 1 }[e.key];
    if (sub && (e.key === 'Escape' || e.key === 'ArrowLeft')) {
      e.preventDefault();
      sub.back();
    } else if (e.key === 'Escape' || e.key === 'Tab') {
      e.preventDefault();
      onclose();
    } else if (e.key === 'ArrowRight' && document.activeElement?.getAttribute('aria-haspopup')) {
      e.preventDefault();
      (document.activeElement as HTMLButtonElement).click();
    } else if (next !== undefined) {
      e.preventDefault();
      open = null;
      list[(next + list.length) % list.length]?.focus();
    }
  }

  /** Opens item `i`'s submenu next to its button; `focus`: from the keyboard or a click. */
  function show(i: number, button: HTMLElement, focus: boolean) {
    if (open?.i === i && !focus) return;
    // Layout numbers, as above: this menu may still be growing when the submenu opens.
    const y = top + menu.clientTop + button.offsetTop - menu.scrollTop - 5;
    open = { i, x: left + menu.offsetWidth - 2, y, flip: left + 2, focus };
  }

  /** Back from a submenu: focus returns to the item that opened it. */
  function back() {
    const i = open?.i;
    open = null;
    tick().then(() => menu.querySelector<HTMLButtonElement>(`[data-sub="${i}"]`)?.focus());
  }

  function pick(item: { action: () => void }) {
    onclose();
    item.action();
  }
</script>

<!-- A submenu sits inside its parent's box: the parent alone watches for clicks outside. -->
<svelte:window onpointerdowncapture={(e) => { if (!sub && !menu.contains(e.target as Node)) onclose(); }} onblur={() => { if (!sub) onclose(); }} />

<div class={['menu', { placed }]} role="menu" aria-label={label} tabindex="-1" bind:this={menu} style:left="{left}px" style:top="{top}px" style:transform-origin={origin} onkeydown={key}>
  {#each items as item, i (i)}
    {#if item === 'separator'}
      <div class="sep" role="separator"></div>
    {:else if 'heading' in item}
      <div class="heading" role="presentation">{item.heading}</div>
    {:else if 'submenu' in item}
      <button type="button" role="menuitem" class={['plain', { on: open?.i === i }]} aria-haspopup="menu" aria-expanded={open?.i === i}
        data-sub={i} disabled={item.disabled}
        onpointerenter={(e) => show(i, e.currentTarget, false)} onclick={(e) => show(i, e.currentTarget, true)}>
        {#if item.icon}<Icon name={item.icon} />{:else if withIcons}<span class="icon-gap"></span>{/if}
        <span class="grow">{item.label}</span><Icon name="chevron" size={14} />
      </button>
      {#if open?.i === i}
        <Self x={open.x} y={open.y} items={item.submenu} label={item.label} {onclose}
          sub={{ back, flip: open.flip, focus: open.focus }} />
      {/if}
    {:else if item.help || item.panes}
      <button type="button" role={item.checked === undefined ? 'menuitem' : 'menuitemradio'} aria-checked={item.checked}
        class={['rich', { checked: item.checked }]} disabled={item.disabled} aria-label={item.name}
        onpointerenter={() => (open = null)} onclick={() => pick(item)}>
        {#if item.panes}
          <span class="panes" aria-hidden="true" style:grid-template-columns="repeat({item.panes[0]}, 1fr)" style:grid-template-rows="repeat({item.panes[1]}, 1fr)">
            {#each { length: item.panes[0] * item.panes[1] } as _, c (c)}<span></span>{/each}
          </span>
        {/if}
        <span class="text"><span class="label">{item.label}</span>{#if item.help}<span class="help">{item.help}</span>{/if}</span>
        {#if item.keys}<kbd aria-hidden="true">{item.keys}</kbd>{/if}
      </button>
    {:else}
      <button type="button" role="menuitem" class={['plain', { indent: item.indent && !withIcons, danger: item.danger }]} disabled={item.disabled} aria-label={item.name}
        onpointerenter={() => (open = null)} onclick={() => pick(item)}>
        {#if item.icon}<Icon name={item.icon} />{:else if withIcons}<span class="icon-gap"></span>{/if}
        <span class="grow">{item.label}</span>{#if item.keys}<kbd aria-hidden="true">{item.keys}</kbd>{/if}</button>
    {/if}
  {/each}
</div>

<style>
  .menu {
    position: fixed; z-index: 50; min-width: 220px; padding: 4px; display: grid;
    /* Taller than the window: it scrolls, no entry is cut off. */
    max-height: calc(100vh - 8px); overflow-y: auto; overscroll-behavior: contain;
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-lg);
    box-shadow: var(--shadow-pop);
    visibility: hidden; opacity: 0; transform: scale(0.88);
  }
  /* Grows out of the point it was opened at (the click, or its button); a transition, so a menu
     dismissed half-way goes at once (app.css). */
  .menu.placed {
    visibility: visible; opacity: 1; transform: none;
    transition: opacity var(--dur-pop) var(--ease), transform var(--dur-pop) var(--ease-move);
  }
  /* Wrapping entries: a width of their own, or the menu is measured squeezed where it was opened. */
  .menu:has(> .rich) { width: min(336px, calc(100vw - 8px)); }
  .menu:focus { outline: none; }
  button {
    height: 32px; padding: 0 var(--space-3); border: 0; border-radius: var(--radius); background: none;
    color: var(--fg); text-align: left; white-space: nowrap; font: inherit;
  }
  button { transition: background-color var(--dur-fast) var(--ease); }
  button:hover:not(:disabled), button:focus-visible, button.on { background: var(--selection); outline: none; }
  button:disabled { color: var(--fg-muted); }
  .sep { height: 1px; margin: 4px 2px; background: var(--line); }
  .heading { padding: var(--space-2) var(--space-3) var(--space-1); color: var(--fg-muted); font-size: var(--text-sm); }
  /* Under a heading in a menu without icons; with icons the empty icon column already sets them in line. */
  .indent { padding-left: calc(var(--space-3) + 12px); }
  /* Grows with a help text that wraps. */
  .rich { height: auto; min-height: 48px; display: flex; align-items: center; gap: 12px; padding: 6px 12px; white-space: normal; }
  .rich.checked { background: var(--selection); }
  .rich .text { flex: 1; display: flex; flex-direction: column; gap: 2px; }
  .rich .label { font-weight: 500; }
  .rich .help { color: var(--fg-muted); font-size: 12px; }
  .panes {
    width: 32px; height: 24px; flex: none; box-sizing: border-box; display: grid; gap: 2px; padding: 2px;
    border: 1.5px solid var(--fg-muted); border-radius: var(--radius-sm); --ink: var(--fg-muted);
  }
  .checked .panes { border-color: var(--accent); --ink: var(--accent); }
  .panes span { background: var(--ink); border-radius: 1.5px; opacity: 0.55; }
  .rich:disabled .panes { opacity: 0.5; }
  .plain { display: flex; align-items: center; gap: var(--space-2); }
  .plain .grow { flex: 1; }
  .plain kbd { margin-left: var(--space-4); }
  .plain :global(svg) { flex: none; color: var(--fg-muted); }
  .icon-gap { flex: none; width: 16px; }
  .plain.danger, .plain.danger :global(svg) { color: var(--danger); }
  .plain.danger:disabled, .plain.danger:disabled :global(svg) { color: var(--fg-muted); }
  button kbd { flex: none; font: 500 12px var(--font-ui); color: var(--fg-muted); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 1px 6px; white-space: nowrap; }
</style>
