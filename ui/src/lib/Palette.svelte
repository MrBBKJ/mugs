<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import type { Snippet, TreeNode } from './api';
  import { paletteRows, type PaletteRow } from './palette';
  import { shortcuts } from './shortcuts.svelte';
  import { t } from './i18n';

  /** Ctrl K: one field over open tabs, hosts and saved commands. Arrows move, Enter picks. */
  let { tabs, nodes, snippets, to, start = '', onpick, onclose }: {
    /** What the field holds when opened (`mugs name`). */
    start?: string;
    tabs: { key: number; title: string; address: string }[];
    nodes: TreeNode[];
    /** Those that can be sent now, and where they would go. */
    snippets: Snippet[];
    to: string;
    onpick: (row: PaletteRow) => void;
    onclose: () => void;
  } = $props();

  let query = $state(untrack(() => start));
  let dialog: HTMLDialogElement;
  let list = $state<HTMLDivElement>();

  const found = $derived(paletteRows(query, tabs, nodes, snippets));
  const groups = $derived([
    { id: 'pal-tabs', label: t('main.palette.tabs'), rows: found.tabs },
    { id: 'pal-hosts', label: t('main.palette.hosts'), rows: found.hosts },
    { id: 'pal-snippets', label: `${t('main.snippets')} · ${to}`, rows: found.snippets },
  ].filter((g) => g.rows.length));
  const rows = $derived(groups.flatMap((g) => g.rows));
  let index = $state(0);
  const active = $derived(rows[Math.min(index, rows.length - 1)]);

  onMount(() => dialog.showModal());

  // Closed by hand before it goes: the focus then returns where it was.
  function close() {
    dialog.close();
    onclose();
  }
  function pick(row: PaletteRow) {
    close();
    onpick(row);
  }
  async function move(by: number) {
    if (!rows.length) return;
    index = (rows.indexOf(active) + by + rows.length) % rows.length;
    await tick();
    list?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }
  function onkeydown(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      move(e.key === 'ArrowDown' ? 1 : -1);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (active) pick(active);
    } else if (shortcuts.match(e) === 'search') {
      e.preventDefault();
      close();
    }
  }
  const kind = (row: PaletteRow) => (row.kind === 'tab' ? t('main.palette.tab') : row.kind === 'host' ? row.protocol.toUpperCase() : '$');
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions (Esc closes too) -->
<dialog bind:this={dialog} aria-label={t('main.palette.label')} oncancel={(e) => { e.preventDefault(); close(); }}
  onclick={(e) => { if (e.target === dialog) close(); }}>
  <div class="box">
    <div class="field">
      <input type="text" role="combobox" aria-label={t('main.palette.label')} aria-expanded={!!rows.length} aria-controls="pal-list"
        aria-autocomplete="list" aria-activedescendant={active?.id} placeholder={t('main.palette.placeholder')} maxlength="200"
        autocomplete="off" autocapitalize="off" spellcheck="false" bind:value={query} oninput={() => { index = 0; list?.scrollTo(0, 0); }} {onkeydown} />
    </div>
    <div class="list" id="pal-list" role="listbox" tabindex="-1" aria-label={t('main.palette.label')} bind:this={list}>
      {#each groups as g (g.id)}
        <div role="group" aria-labelledby={g.id}>
          <div class="group" id={g.id}>{g.label}</div>
          {#each g.rows as row (row.id)}
            <!-- svelte-ignore a11y_click_events_have_key_events (the field has the keys) -->
            <div class="hit" id={row.id} role="option" tabindex="-1" aria-selected={row === active}
              onmousedown={(e) => e.preventDefault()} onmousemove={() => (index = rows.indexOf(row))} onclick={() => pick(row)}>
              <span class="kind">{kind(row)}</span>
              <bdi class="name" title={row.name}>{row.name}</bdi>
              <bdi class="detail" title={row.detail}>{row.detail}</bdi>
            </div>
          {/each}
        </div>
      {/each}
    </div>
    {#if !rows.length}<p class="none" role="status">{t('main.palette.none')}</p>{/if}
  </div>
</dialog>

<style>
  dialog {
    width: min(560px, calc(100vw - 32px)); --max-h: 480px; max-height: min(var(--max-h), calc(100vh - 64px)); margin-top: min(12vh, 96px); padding: 0; overflow: hidden;
    color: var(--fg); background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  dialog[open] { display: flex; }
  .box { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; gap: 6px; padding: 10px; }
  .field { display: flex; padding: 0 var(--space-3); border: 1px solid var(--border); border-radius: var(--radius); }
  .field:has(input:focus-visible) { outline: 2px solid var(--ring); outline-offset: 1px; }
  .field input { flex: 1; min-width: 0; height: 38px; padding: 0; border: 0; outline: 0; background: none; color: var(--fg); font-size: var(--text-lg); }
  .list { min-height: 0; overflow: auto; }
  .group { padding: var(--space-2) var(--space-2) 2px; font-size: var(--text-sm); color: var(--fg-muted); overflow-wrap: anywhere; }
  .hit { display: flex; align-items: center; gap: 10px; min-height: 34px; padding: 0 var(--space-2); border-radius: var(--radius); cursor: pointer; }
  .hit[aria-selected='true'] { background: var(--muted); }
  .kind { flex: none; width: 42px; font-size: var(--text-sm); color: var(--logo-mug, var(--accent)); }
  .name, .detail { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name { flex: 0 1 auto; max-width: 60%; font-weight: 600; }
  .detail { flex: 1; text-align: right; font-size: var(--text-sm); color: var(--fg-muted); }
  .none { margin: 0; padding: var(--space-2); color: var(--fg-muted); }
</style>
