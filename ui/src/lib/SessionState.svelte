<script lang="ts">
  import Icon from './Icon.svelte';
  import type { TabStatus } from './connection.svelte';
  import { labels } from './i18n';

  /** The one picture of a session's state: tab bar, pane header and tree show it the same way (the same icons and
   *  colours). The word is in `title` (the surrounding tab or row carries the full `aria-label`), so never a colour
   *  alone. An open session shows the protocol's own icon. */
  let { status, rdp = false }: { status: TabStatus; rdp?: boolean } = $props();

  const WORDS = labels<TabStatus>({
    connecting: 'main.state.connecting', waiting: 'main.state.waiting', open: 'main.state.open', closed: 'main.state.closed', error: 'main.state.error',
  });
  const text = $derived(WORDS[status]);
</script>

<span class={['state', status]} title={text.charAt(0).toUpperCase() + text.slice(1)} aria-hidden="true">
  {#if status === 'connecting'}<span class="spin"><Icon name="loader" size={14} /></span>
  {:else if status === 'waiting'}<Icon name="clock" size={14} />
  {:else if status === 'error'}<Icon name="alert" size={14} />
  {:else}<Icon name={rdp ? 'monitor' : 'terminal'} size={14} />{/if}
</span>

<style>
  .state { display: grid; color: var(--fg-muted); }
  .closed { opacity: 0.5; }
  .waiting { color: var(--warn); }
  .error { color: var(--danger); }
  .spin { display: grid; }
</style>
