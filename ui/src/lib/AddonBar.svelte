<script lang="ts">
  import { untrack } from 'svelte';
  import type { Addon, AddonData } from './api';
  import { reading } from './addons';
  import { feed, readMeters } from './addonFeed.svelte';
  import { language } from './language.svelte';

  /** An addon's meters on a session's host bar. */
  let { session, addon, seen, locked, onopen }: {
    session: number;
    addon: Addon;
    /** Their pane is on the screen and has room for them. */
    seen: boolean;
    locked: boolean;
    onopen: () => void;
  } = $props();

  let own = $state<AddonData | null>(null);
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
    if (!view || covered) return;
    return readMeters(seen, locked, session, id, view, every, (got) => untrack(() => (own = got)));
  });
  const meters = $derived((seen ? (covered ? feed.panel[session]?.got : own)?.meters ?? [] : []).map((m) => ({
    id: m.id,
    label: shown?.meters.find((x) => x.id === m.id)?.label[language.lang] ?? m.id,
    ...reading(m.value, m.max, m.unit),
  })));
</script>

{#if meters.length}
  <button type="button" title={[addon.name?.[language.lang] ?? addon.source, ...meters.map((m) => `${m.label}: ${m.text}`)].join('\n')}
    aria-label={[addon.name?.[language.lang] ?? addon.source, ...meters.map((m) => `${m.label}: ${m.percent}%`)].join(', ')} onclick={onopen}>
    {#each meters as m (m.id)}
      <span class={['meter', { high: m.percent >= 90 }]}>
        <span class="name">{m.label}</span><span class="track"><span style:width="{m.percent}%"></span></span><span class="value">{m.percent}%</span>
      </span>
    {/each}
  </button>
{/if}

<style>
  button {
    display: flex; align-items: center; gap: var(--space-3); height: 28px; padding: 0 var(--space-1); border: 0;
    background: none; color: var(--fg); font-size: var(--text-sm); font-weight: 400; white-space: nowrap;
  }
  button:hover:not(:disabled) { background: color-mix(in srgb, var(--fg) 12%, transparent); }
  .meter { display: flex; align-items: center; gap: 6px; }
  .track { width: 34px; height: 5px; overflow: hidden; border-radius: 3px; background: color-mix(in srgb, var(--fg) 20%, transparent); }
  .track span { display: block; height: 100%; background: var(--fg); }
  /* A fixed width: nothing moves when a reading changes. */
  .value { min-width: 4ch; text-align: right; font-weight: 600; font-variant-numeric: tabular-nums; }
  .high .value { padding: 0 3px; border-radius: 3px; color: var(--warn-fg); background: var(--warn-bg); }
  .high .track span { background: var(--warn); }
  @container (max-width: 840px) { .track { display: none; } button { gap: var(--space-2); } }
  /* Bars alone; the numbers stay in the tooltip. */
  @container (max-width: 640px) {
    .name, .value { display: none; }
    .track { display: block; width: 22px; }
    button { gap: 5px; }
  }
</style>
