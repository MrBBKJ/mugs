<script lang="ts">
  import Icon from './Icon.svelte';
  import type { TabStatus } from './connection.svelte';
  import { labels } from './i18n';

  /** The one picture of a session's state: tab bar, pane header and tree show it the same way (the same icons,
   *  colours and words), never as a colour alone. `word` adds the word (tree); without it only the icon is shown and
   *  the name is in `title` (the surrounding tab or row carries the full `aria-label`). An open session shows the
   *  protocol's own icon when there is no word, and a dot with the word otherwise (the tree row has its icon already). */
  let { status, rdp = false, word = false }: { status: TabStatus; rdp?: boolean; word?: boolean } = $props();

  const WORDS = labels<TabStatus>({
    connecting: 'main.state.connecting', waiting: 'main.state.waiting', open: 'main.state.open', closed: 'main.state.closed', error: 'main.state.error',
  });
  const text = $derived(WORDS[status]);
</script>

<span class={['state', status, { word }]} title={text.charAt(0).toUpperCase() + text.slice(1)} aria-hidden="true">
  {#if status === 'connecting'}<span class="spin"><Icon name="loader" size={word ? 13 : 14} /></span>
  {:else if status === 'waiting'}<Icon name="clock" size={word ? 12 : 14} />
  {:else if status === 'error'}<Icon name="alert" size={word ? 13 : 14} />
  {:else if word}<span class="dot"></span>
  {:else}<Icon name={rdp ? 'monitor' : 'terminal'} size={14} />{/if}
  {#if word}<span class="text">{text}</span>{/if}
</span>

<style>
  .state { display: inline-grid; grid-auto-flow: column; align-items: center; gap: 4px; color: var(--fg-muted); font-size: var(--text-sm); white-space: nowrap; }
  .state:not(.word) { display: grid; }
  .closed { opacity: 0.5; }
  .waiting { color: var(--warn); }
  .error { color: var(--danger); }
  .word.connecting, .word.open { color: var(--accent); }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: currentColor; }
  /* Waiting is the state that needs the user: in words it is a framed chip, like the warning bar's label. */
  .word.waiting {
    padding: 2px 8px; border: 1px solid var(--warn); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); font-weight: 600;
  }
  .spin { display: grid; }
  /* A narrow row: the name keeps the room, the state is its icon alone (the words stay in `title`). */
  @container (max-width: 240px) {
    .word .text { display: none; }
    .word.waiting { padding: 0; border: 0; background: none; color: var(--warn); }
  }
</style>
