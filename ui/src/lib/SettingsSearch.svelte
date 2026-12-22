<script lang="ts">
  // Finds a setting by its name in the panels as they are drawn, so no list of options to keep.
  import { tick } from 'svelte';
  import { t } from './i18n';
  import { DEFAULT_TABS } from './hostSections';

  interface Hit { text: string; tab: string; where: string; el: HTMLElement }

  let { root, tabs, query = $bindable(''), ongo }: {
    root: HTMLElement | undefined;
    tabs: readonly { id: string; label: string }[];
    query?: string;
    ongo: (tab: string, el: HTMLElement) => void;
  } = $props();

  let hits = $state<Hit[]>([]);
  /** The query `hits` answer: "nothing found" is said only once that search is done. */
  let searched = $state('');

  const plain = (el: HTMLElement) => {
    const copy = el.cloneNode(true) as HTMLElement;
    copy.querySelectorAll('.sub, .also, .hint, input, select, button').forEach((n) => n.remove());
    return (copy.textContent ?? '').trim();
  };

  async function find() {
    searched = '';
    const wanted = query.trim().toLocaleLowerCase();
    if (wanted.length < 2) {
      hits = [];
      return;
    }
    await tick(); // the panels that mount only while looked at
    const found: Hit[] = [];
    const seen = new Set<string>();
    // The tabs by their own names, the ones inside "Hosty: domyślnie" too.
    for (const tab of tabs) {
      const own = root?.querySelector<HTMLElement>(`#settings-tab-${tab.id}`);
      if (own && tab.label.toLocaleLowerCase().includes(wanted)) found.push({ text: tab.label, tab: tab.id, where: '', el: own });
    }
    const hosts = tabs.find((x) => x.id === 'hosty')!;
    for (const v of DEFAULT_TABS) {
      const own = root?.querySelector<HTMLElement>(`#defaults-tab-${v.id}`);
      if (own && v.label.toLocaleLowerCase().includes(wanted)) found.push({ text: v.label, tab: hosts.id, where: hosts.label, el: own });
    }
    for (const h of found) seen.add(`${h.where}\n${h.text}`);
    for (const tab of tabs) {
      const panel = root?.querySelector(`#settings-panel-${tab.id}`);
      for (const el of panel?.querySelectorAll<HTMLElement>('h3, label, .grid > .label, .set-row > .name, th[scope="row"]') ?? []) {
        const text = plain(el);
        const view = el.closest<HTMLElement>('[data-view]')?.dataset.view;
        const where = view ? `${tab.label} · ${DEFAULT_TABS.find((x) => x.id === view)?.label}` : tab.label;
        const key = `${where}\n${text}`;
        if (!text.toLocaleLowerCase().includes(wanted) || seen.has(key)) continue;
        seen.add(key);
        found.push({ text, tab: tab.id, where, el });
      }
    }
    hits = found.slice(0, 20);
    searched = query;
  }

  function go(hit: Hit) {
    query = '';
    hits = [];
    ongo(hit.tab, hit.el);
  }
</script>

<div class="find">
  <input type="search" bind:value={query} placeholder={t('settings.search')} aria-label={t('settings.search')}
    maxlength="100" autocomplete="off" spellcheck="false" oninput={find}
    onkeydown={(e) => {
      if (e.key === 'Enter' && hits[0]) {
        e.preventDefault(); // or the focused select would take it too
        go(hits[0]);
      }
      if (e.key === 'Escape' && query) {
        e.preventDefault();
        e.stopPropagation();
        query = '';
        hits = [];
      }
    }} />
  {#if query.trim().length >= 2 && searched === query && !hits.length}
    <ul><li class="nothing" role="status">{t('settings.keys.noMatch')}</li></ul>
  {:else if hits.length}
    <ul>
      {#each hits as h (h.where + h.text)}
        <li><button type="button" onclick={() => go(h)}><span>{h.text}</span><span class="where">{h.where}</span></button></li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .find { position: relative; margin-left: auto; width: min(260px, 50%); }
  input { width: 100%; box-sizing: border-box; height: 32px; }
  ul {
    position: absolute; z-index: 5; top: calc(100% + 4px); right: 0; width: min(380px, 80vw); max-height: 360px; overflow: auto;
    margin: 0; padding: 4px; list-style: none; background: var(--surface); border: 1px solid var(--border);
    border-radius: var(--radius); box-shadow: var(--shadow-modal);
  }
  li button { display: flex; justify-content: space-between; gap: 12px; width: 100%; height: auto; min-height: 32px; text-align: left; border: 0; background: none; }
  li button:is(:hover, :focus-visible) { background: var(--muted); }
  .nothing { padding: var(--space-2) var(--space-3); color: var(--fg-muted); }
  .where { color: var(--fg-muted); font-size: var(--text-sm); white-space: nowrap; }
</style>
