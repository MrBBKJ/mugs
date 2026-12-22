<script lang="ts">
  import Icon from './Icon.svelte';
  import { t } from './i18n';
  import type { Tab } from './tabsState.svelte';

  /** Shows that a session (or one of a split's) plays the server's sound; a click mutes it. Stays while muted, so it
   *  can be turned back on in silence too. */
  let { tabs, name }: { tabs: Tab[]; name: string } = $props();
  const heard = $derived(tabs.filter((x) => x.playing || x.muted));
  const muted = $derived(heard.every((x) => x.muted));
  const label = $derived(t(muted ? 'main.sound.unmute' : 'main.sound.mute'));
</script>

{#if heard.length}
  <!-- `mousedown` is stopped so that the session keeps the keyboard. -->
  <button type="button" class={{ muted }} aria-label="{label}: {name}" title={label}
    onmousedown={(e) => { if (e.button === 0) e.preventDefault(); }}
    onclick={(e) => { e.stopPropagation(); const on = !muted; for (const x of heard) x.muted = on; }}><Icon name={muted ? 'volumeOff' : 'volume'} size={14} /></button>
{/if}

<style>
  button {
    flex: none; width: 24px; height: 24px; padding: 0; display: grid; place-items: center;
    border: 0; border-radius: var(--radius-sm); background: none; color: var(--accent);
  }
  .muted { color: var(--fg-muted); }
  button:hover:not(:disabled) { color: var(--fg); background: var(--muted); }
</style>
