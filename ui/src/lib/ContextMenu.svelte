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
    | 'separator'
    /** A caption over the items that follow (not focusable). */
    | { heading: string };
</script>

<script lang="ts">
  import { onMount, tick } from 'svelte';
  import Icon from './Icon.svelte';

  /** A right-click menu at (x, y). Arrow keys move, Enter picks, Esc or a click outside closes. */
  let { x, y, items, label, onclose }: {
    x: number;
    y: number;
    items: MenuItem[];
    label: string;
    onclose: () => void;
  } = $props();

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
    const r = menu.getBoundingClientRect();
    left = Math.max(4, Math.min(x, window.innerWidth - r.width - 4));
    top = Math.max(4, Math.min(y, window.innerHeight - r.height - 4));
    origin = `${Math.min(Math.max(x - left, 0), r.width)}px ${Math.min(Math.max(y - top, 0), r.height)}px`;
    placed = true;
    await tick();
    buttons()[0]?.focus();
  });

  /** Some entry has an icon: the others keep its column, so the labels line up. */
  const withIcons = $derived(items.some((i) => typeof i === 'object' && 'icon' in i && i.icon));
  const buttons = () => [...menu.querySelectorAll<HTMLButtonElement>('button:not(:disabled)')];

  function key(e: KeyboardEvent) {
    const list = buttons();
    const i = list.indexOf(document.activeElement as HTMLButtonElement);
    const next = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: list.length - 1 }[e.key];
    if (e.key === 'Escape' || e.key === 'Tab') {
      e.preventDefault();
      onclose();
    } else if (next !== undefined) {
      e.preventDefault();
      list[(next + list.length) % list.length]?.focus();
    }
  }

  function pick(item: { action: () => void }) {
    onclose();
    item.action();
  }
</script>

<svelte:window onpointerdowncapture={(e) => { if (!menu.contains(e.target as Node)) onclose(); }} onblur={onclose} />

<div class="menu" role="menu" aria-label={label} tabindex="-1" bind:this={menu} class:placed style:left="{left}px" style:top="{top}px" style:transform-origin={origin} onkeydown={key}>
  {#each items as item, i (i)}
    {#if item === 'separator'}
      <div class="sep" role="separator"></div>
    {:else if 'heading' in item}
      <div class="heading" role="presentation">{item.heading}</div>
    {:else if item.help || item.panes}
      <button type="button" role={item.checked === undefined ? 'menuitem' : 'menuitemradio'} aria-checked={item.checked}
        class="rich" class:checked={item.checked} disabled={item.disabled} aria-label={item.name} onclick={() => pick(item)}>
        {#if item.panes}
          <span class="panes" aria-hidden="true" style:grid-template-columns="repeat({item.panes[0]}, 1fr)" style:grid-template-rows="repeat({item.panes[1]}, 1fr)">
            {#each { length: item.panes[0] * item.panes[1] } as _, c (c)}<span></span>{/each}
          </span>
        {/if}
        <span class="text"><span class="label">{item.label}</span>{#if item.help}<span class="help">{item.help}</span>{/if}</span>
        {#if item.keys}<kbd aria-hidden="true">{item.keys}</kbd>{/if}
      </button>
    {:else}
      <button type="button" role="menuitem" class="plain" class:indent={item.indent} class:danger={item.danger} disabled={item.disabled} aria-label={item.name} onclick={() => pick(item)}>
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
    visibility: hidden;
  }
  /* Grows out of the point it was opened at (the click, or its button). */
  .menu.placed { visibility: visible; animation: grow var(--dur-pop) var(--ease); }
  @keyframes grow { from { opacity: 0; transform: scale(0.94); } }
  .menu:focus { outline: none; }
  button {
    height: 32px; padding: 0 var(--space-3); border: 0; border-radius: var(--radius); background: none;
    color: var(--fg); text-align: left; white-space: nowrap; font: inherit;
  }
  button { transition: background-color var(--dur-fast) var(--ease); }
  button:hover:not(:disabled), button:focus-visible { background: var(--selection); outline: none; }
  button:disabled { color: var(--fg-muted); }
  .sep { height: 1px; margin: 4px 2px; background: var(--line); }
  .heading { padding: var(--space-2) var(--space-3) var(--space-1); color: var(--fg-muted); font-size: var(--text-sm); }
  .indent { padding-left: calc(var(--space-3) + 12px); }
  .rich { height: 48px; display: flex; align-items: center; gap: 12px; padding: 0 12px; white-space: normal; }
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
