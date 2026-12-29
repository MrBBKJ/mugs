<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { api, PROTOCOLS, type Protocol } from './api';
  import { t } from './i18n';

  /** What a host of the tree says about itself, beside the tree (no user name). */
  let { id, row, name, address, protocol, reach, live, onclose }: {
    id: string;
    row: HTMLElement;
    name: string;
    address: string;
    protocol: Protocol;
    /** `null`: the checks are off. */
    reach: 'up' | 'down' | 'unknown' | null;
    live?: 'open' | 'connecting' | 'waiting';
    onclose: () => void;
  } = $props();

  let card: HTMLDivElement;
  let left = $state(0);
  let top = $state(0);
  let placed = $state(false);
  let port = $state<number | null>(null);

  const words = $derived([
    reach && t(`main.tree.reach.${reach}`),
    live && t(live === 'open' ? 'main.tree.open' : live === 'connecting' ? 'main.about.connecting' : 'main.state.waiting'),
  ].filter(Boolean).join(', '));

  onMount(async () => {
    try {
      // The host's own port, else the defaults' of its group, else the protocol's.
      const d = await api.details(id);
      const under = protocol === 'rdp' ? d.inheritedRdp : d.inheritedTerminal;
      port = d.own.port ?? (under.portBuiltin ? PROTOCOLS[protocol].port : under.port.value);
    } catch {
      // Locked or removed meanwhile: the protocol alone.
    }
    await tick();
    if (!card) return;
    // Layout size, as for the menus: kept inside the window.
    const x = (row.closest('.sidebar') ?? row).getBoundingClientRect().right + 8;
    left = Math.max(4, Math.min(x, window.innerWidth - card.offsetWidth - 4));
    top = Math.max(4, Math.min(row.getBoundingClientRect().top, window.innerHeight - card.offsetHeight - 4));
    placed = true;
  });
</script>

<svelte:window onkeydown={(e) => { if (e.key === 'Escape') onclose(); }} onblur={onclose} onresize={onclose} />

<div class={['card', { placed }]} id="host-card" role="tooltip" bind:this={card} style:left="{left}px" style:top="{top}px">
  <strong>{name}</strong>
  {#if words}<div class="state"><span class={['dot', reach ?? (live === 'open' ? 'up' : 'unknown')]} aria-hidden="true"></span>{words}</div>{/if}
  <dl>
    <dt>{t('host.address')}</dt><dd>{address}</dd>
    <dt>{t('host.protocol')}</dt><dd>{PROTOCOLS[protocol].label}{port === null ? '' : `, port ${port}`}</dd>
  </dl>
</div>

<style>
  .card {
    position: fixed; z-index: 40; width: max-content; max-width: min(320px, calc(100vw - 8px)); padding: var(--space-3);
    display: grid; gap: var(--space-2); font-size: var(--text-help); pointer-events: none; overflow-wrap: anywhere;
    background: var(--surface); color: var(--fg); border: 1px solid var(--line); border-radius: var(--radius-lg);
    box-shadow: var(--shadow-pop); visibility: hidden; opacity: 0;
  }
  .card.placed { visibility: visible; opacity: 1; transition: opacity var(--dur-fast) var(--ease); }
  strong { font-size: var(--text-md); font-weight: 600; }
  .state { display: flex; align-items: center; gap: var(--space-2); }
  .dot { flex: none; width: 8px; height: 8px; border-radius: 50%; background: var(--border); }
  .dot.up { background: var(--ok); }
  .dot.down { background: var(--danger); }
  dl { margin: 0; display: grid; grid-template-columns: auto minmax(0, 1fr); gap: var(--space-1) var(--space-3); }
  dt { color: var(--fg-muted); }
  dd { margin: 0; font-variant-numeric: tabular-nums; }
</style>
