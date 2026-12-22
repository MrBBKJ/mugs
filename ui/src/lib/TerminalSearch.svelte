<script lang="ts">
  import { onMount } from 'svelte';
  import type { SearchAddon } from '@xterm/addon-search';
  import Icon from './Icon.svelte';
  import { comboOf, shortcuts } from './shortcuts.svelte';
  import { t } from './i18n';

  let { search, onclose }: { search: SearchAddon; onclose: () => void } = $props();

  let input: HTMLInputElement;
  let query = $state('');
  let caseSensitive = $state(false);
  let regex = $state(false);
  let result = $state({ index: -1, count: 0 });

  // Fixed colours: the terminal's own palette is set per host and the decorations need hex.
  const decorations = {
    matchBackground: '#6b5a1e', matchOverviewRuler: '#b8962e',
    activeMatchBackground: '#e49c19', activeMatchColorOverviewRuler: '#e49c19',
  };

  /** `back`: previous. `incremental`: stay on the current match while typing. */
  function find(back = false, incremental = false) {
    // An invalid regex would throw in the addon: it finds nothing, the counter says so.
    if (!query || invalid) {
      search.clearDecorations();
      result = { index: -1, count: 0 };
      return;
    }
    (back ? search.findPrevious : search.findNext).call(search, query, { caseSensitive, regex, incremental, decorations });
  }

  const invalid = $derived(regex && !!query && (() => { try { new RegExp(query); return false; } catch { return true; } })());
  const counter = $derived(
    !query ? '' : result.count === 0 || invalid ? t('session.find.none')
      : result.index < 0 ? String(result.count) : `${result.index + 1} / ${result.count}`,
  );

  onMount(() => {
    const sub = search.onDidChangeResults((r) => (result = { index: r.resultIndex, count: r.resultCount }));
    input.focus();
    input.select();
    return () => { sub.dispose(); search.clearDecorations(); };
  });

  function key(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      onclose();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      find(e.shiftKey);
    } else if (shortcuts.keys.find.includes(comboOf(e) ?? '')) {
      // Find again: back to the field, not the host search (the same keys on a Mac).
      e.preventDefault();
      e.stopPropagation();
      input.select();
    }
  }
</script>

<div class="find" role="search" aria-label={t('session.find.label')}>
  <input bind:this={input} type="text" bind:value={query} oninput={() => find(false, true)} onkeydown={key}
    placeholder={t('session.find.placeholder')} aria-label={t('session.find.label')} aria-invalid={invalid}
    autocomplete="off" autocapitalize="off" spellcheck="false" maxlength="200" />
  <span class={['count', { none: !!query && (result.count === 0 || invalid) }]} role="status" aria-live="polite">{counter}</span>
  <button type="button" class="icon prev" title={t('session.find.prev')} aria-label={t('session.find.prev')} disabled={!query} onclick={() => { find(true); input.focus(); }}>
    <Icon name="chevronDown" size={14} />
  </button>
  <button type="button" class="icon" title={t('session.find.next')} aria-label={t('session.find.next')} disabled={!query} onclick={() => { find(); input.focus(); }}>
    <Icon name="chevronDown" size={14} />
  </button>
  <button type="button" class="icon opt" aria-pressed={caseSensitive} title={t('session.find.case')} aria-label={t('session.find.case')}
    onclick={() => { caseSensitive = !caseSensitive; find(); input.focus(); }}>Aa</button>
  <button type="button" class="icon opt" aria-pressed={regex} title={t('session.find.regex')} aria-label={t('session.find.regex')}
    onclick={() => { regex = !regex; find(); input.focus(); }}>.*</button>
  <button type="button" class="icon" title={t('session.find.close')} aria-label={t('session.find.close')} onclick={onclose}>
    <Icon name="x" size={14} />
  </button>
</div>

<style>
  .find {
    position: absolute; top: var(--space-2); right: 22px; z-index: 5; display: flex; align-items: center; gap: var(--space-1);
    padding: var(--space-1) var(--space-2); background: var(--surface); border: 1px solid var(--border);
    border-radius: var(--radius); box-shadow: var(--shadow-pop); font-size: var(--text-sm); color: var(--fg);
    animation: fade-in var(--dur-pop) var(--ease);
  }
  input { width: 200px; height: 26px; }
  input[aria-invalid='true'] { border-color: var(--danger); }
  .count { min-width: 64px; text-align: center; color: var(--fg-muted); white-space: nowrap; font-variant-numeric: tabular-nums; }
  .count.none { color: var(--danger); }
  button.icon { width: 26px; height: 26px; }
  .prev :global(svg) { transform: rotate(180deg); }
  .opt { font-family: var(--font-mono); font-size: var(--text-sm); }
  .opt[aria-pressed='true'] { color: var(--fg); background: var(--muted); border-color: var(--accent); }
</style>
