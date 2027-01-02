<script lang="ts">
  import { chrome } from './chrome.svelte';
  import WindowButtons from './WindowButtons.svelte';

  /** Moves and closes the window where the bar of the main window cannot: the lock and first run
   *  screens (`bare`) and over modal windows, which make everything else inert. A popover inside
   *  the newest modal stays usable, on top and placed by the window. */
  let { bare }: { bare: boolean } = $props();
  let home = $state<HTMLElement>();
  let strip = $state<HTMLElement>();

  $effect(() => {
    if (!strip || !home) return;
    const el = strip, back = home, alone = bare;
    let modals: Element[] = [];
    const place = () => {
      modals = modals.filter((d) => d.isConnected && d.matches(':modal'));
      for (const d of document.querySelectorAll('dialog:modal')) if (!modals.includes(d)) modals.push(d);
      const top = modals.at(-1);
      const parent = top ?? back;
      if (el.parentElement !== parent) parent.append(el);
      const open = el.matches(':popover-open');
      if (top || alone) { if (!open) el.showPopover(); }
      else if (open) el.hidePopover();
    };
    const watch = new MutationObserver(place);
    watch.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ['open'] });
    place();
    return () => watch.disconnect();
  });
</script>

{#if chrome.custom}
  <div bind:this={home}>
    <window-strip popover="manual" bind:this={strip} data-tauri-drag-region><WindowButtons /></window-strip>
  </div>
{/if}

<style>
  window-strip {
    position: fixed; inset: 0 0 auto 0; width: 100%; height: var(--bar-h); margin: 0; padding: 0; border: 0;
    justify-content: flex-end; background: transparent; color: var(--fg); overflow: hidden;
  }
  window-strip:popover-open { display: flex; }
  /* Over a dimmed window the buttons keep the frame's colour behind them. */
  window-strip > :global(.window-buttons) { background: var(--frame); border-bottom-left-radius: var(--radius); }
</style>
