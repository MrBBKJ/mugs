<script lang="ts">
  import { untrack } from 'svelte';
  import type { Addon, AddonData } from './api';
  import { reading } from './addons';
  import { feed, poll } from './addonFeed.svelte';
  import { language } from './language.svelte';

  /** An addon's meters on the status bar, of the session in the chosen tab. */
  let { session, addon, locked, onopen }: {
    session: number;
    addon: Addon;
    locked: boolean;
    onopen: () => void;
  } = $props();

  let own = $state<AddonData | null>(null);
  let visible = $state(document.visibilityState === 'visible');
  /** The first view with meters is the bar's. */
  const shown = $derived(addon.views.find((v) => v.meters.length));
  const view = $derived(shown?.id ?? '');
  // The panel showing this view reads it already.
  const covered = $derived(feed.panel[session]?.id === addon.id && feed.panel[session]?.view === view);
  const id = $derived(addon.id);
  const every = $derived(addon.interval);
  $effect(() => {
    void [session, id, view, every];
    // Never old numbers: they go whenever reading starts or stops.
    own = null;
    if (!view || covered || locked || !visible) return;
    return untrack(() => poll(session, id, view, every, (got) => (own = got)));
  });
  const meters = $derived(((covered ? feed.panel[session]?.got : own)?.meters ?? []).map((m) => ({
    id: m.id,
    label: shown?.meters.find((x) => x.id === m.id)?.label[language.lang] ?? m.id,
    ...reading(m.value, m.max, m.unit),
  })));
</script>

<svelte:document onvisibilitychange={() => (visible = document.visibilityState === 'visible')} />

{#if meters.length}
  <button type="button" title={[addon.name?.[language.lang] ?? addon.source, ...meters.map((m) => `${m.label}: ${m.text}`)].join('\n')} onclick={onopen}>
    {#each meters as m, i (m.id)}<span class="meter">{i ? '· ' : ''}{m.label} <span class={['value', { high: m.percent >= 90 }]}>{m.percent}%</span></span>{/each}
  </button>
{/if}

<style>
  /* One line high and wrapping: a meter that does not fit leaves whole, the last first. The empty
     first item lets even the first one go. */
  button {
    display: flex; flex-wrap: wrap; column-gap: var(--space-1); align-content: flex-start;
    height: 22px; min-width: 0; padding: 0 var(--space-1); border: 0; border-radius: var(--radius-sm); background: none;
    color: inherit; font: inherit; font-weight: 400; overflow: hidden; white-space: nowrap; line-height: 22px;
  }
  button::before { content: ''; width: 0; height: 22px; margin-right: calc(-1 * var(--space-1)); }
  .meter { height: 22px; }
  /* A fixed width: nothing moves when a reading changes. */
  .value { display: inline-block; min-width: 4ch; text-align: right; font-variant-numeric: tabular-nums; }
  .high { color: var(--warn); }
</style>
