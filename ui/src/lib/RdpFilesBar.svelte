<script lang="ts">
  import Icon from './Icon.svelte';
  import { MAX_FILES, barSummary, clipItems, sizeText, type ClipFile, type Limits } from './fmt';
  import { t } from './i18n';

  /** Files and folders the server copied to its clipboard: names and sizes first, nothing is saved until asked. */
  let { files, note, saving, limits, auto, onsave, onhide }: {
    files: ClipFile[] | null; note: string; saving: boolean; limits: Limits; /** Copied to the clipboard by itself: no save button (until that fails). */ auto: boolean; onsave: () => void; onhide: () => void;
  } = $props();

  const sum = $derived(files ? barSummary(files, limits) : null);
  const items = $derived(files ? clipItems(files) : []);
  // Several files: the list starts hidden (it takes a lot of room); "Pokaż pliki" opens it.
  let shown = $state(false);
</script>

<div class="bar" role="status">
  <span class="ic"><Icon name={items[0]?.isDir ? 'folder' : 'file'} size={16} /></span>
  {#if sum && files}
    <span class={['what', { wrap: items.length === 1 }]}><span class="first" title={items.map((x) => x.name).join('\n')}>{sum.first}</span><span class="muted">{sum.rest}{sum.rest ? ' · ' : ''}{sum.total}</span></span>
    {#if sum.tooMany}
      <span class="muted big">{t('session.rdp.tooMany', { n: MAX_FILES })}</span>
    {:else if sum.tooBig}
      <span class="muted big">{t('session.rdp.tooBig', { file: limits.fileGb, total: limits.totalGb })}</span>
    {:else if !auto}
      <button type="button" class="primary save" disabled={saving} onclick={onsave}>{t('session.rdp.save')}</button>
    {/if}
    {#if items.length > 1}
      <button type="button" class="quiet toggle" aria-expanded={shown} aria-controls="clip-files" onclick={() => (shown = !shown)}>
        <Icon name={shown ? 'chevronDown' : 'chevron'} size={14} />{t(shown ? 'session.rdp.hideFiles' : 'session.rdp.showFiles')}</button>
    {/if}
  {/if}
  {#if note}<span class="muted">{note}</span>{/if}
  <button type="button" class="icon x" aria-label={t('session.rdp.hide')} title={t('session.rdp.hide')} onclick={onhide}><Icon name="x" size={16} /></button>
</div>
{#if items.length > 1 && shown}
  <ul id="clip-files" aria-label={t('session.rdp.list')}>
    {#each items as f, i (i)}<li><Icon name={f.isDir ? 'folder' : 'file'} size={16} /><span class="nm">{f.name}</span><span class="muted">{f.isDir ? `${t('session.rdp.inFolder', { n: f.files })} · ` : ''}{sizeText(f.size, limits)}</span></li>{/each}
  </ul>
{/if}

<style>
  .bar { animation: fade-in var(--dur-pop) var(--ease); }
  .bar {
    display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2) var(--space-3); min-height: 44px; padding: 4px var(--space-3) 4px var(--space-4);
    background: var(--surface); color: var(--fg); border-top: 1px solid var(--line); font-size: var(--text-md);
  }
  .ic { display: grid; color: var(--fg-muted); flex: none; }
  .what { flex: 1 1 12rem; min-width: 0; display: flex; gap: 6px; white-space: nowrap; }
  .first { min-width: 4ch; overflow: hidden; text-overflow: ellipsis; }
  /* One file: the whole name from the server, wrapped (it is what gets saved). */
  .what.wrap { white-space: normal; }
  .wrap .first { overflow: visible; overflow-wrap: anywhere; }
  .what .muted { flex: none; }
  .muted { color: var(--fg-muted); }
  .big { font-size: var(--text-sm); }
  .save { height: var(--control-h); padding: 0 14px; }
  .toggle { height: var(--control-h); display: flex; align-items: center; gap: 6px; padding: 0 var(--space-2); }
  .x { width: var(--control-h); height: var(--control-h); flex: none; }
  ul { list-style: none; margin: 0; padding: 4px var(--space-4); max-height: 9.5em; overflow: auto; background: var(--surface); border-top: 1px solid var(--line); font-size: var(--text-md); }
  li { display: flex; align-items: center; min-height: var(--control-h); gap: var(--space-4); }
  .nm { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  li .muted { font-size: var(--text-help); font-variant-numeric: tabular-nums; }
</style>
