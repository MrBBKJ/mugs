<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { api, when, type ConflictView, type VersionView } from './api';
  import Icon from './Icon.svelte';
  import { conflictRows } from './conflictRows';
  import { labels, t } from './i18n';

  let { onclose }: {
    /** `resolved`: a version was picked (the tree must be reloaded). */
    onclose: (resolved: boolean) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let view = $state<ConflictView | null>(null);
  let busy = $state(false);
  let error = $state('');

  onMount(async () => {
    try {
      view = await api.conflict();
      if (!view) return onclose(true); // settled meanwhile
      dialog.showModal();
    } catch (e) {
      error = String(e);
      dialog.showModal();
    }
    // It opens by itself, maybe while the user types: Enter must not keep a version.
    await tick();
    dialog.querySelector<HTMLButtonElement>('.later')?.focus();
  });

  async function keep(which: 'ours' | 'theirs') {
    busy = true;
    error = '';
    try {
      await api.resolve(which);
      onclose(true);
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  const MARKS = labels({ nowy: 'vault.mark.new', zmieniony: 'vault.mark.changed', 'usunięty': 'vault.mark.gone' });
</script>

{#snippet version(title: string, icon: 'monitor' | 'folder', v: VersionView, rows: ReturnType<typeof conflictRows>, which: 'ours' | 'theirs', older: boolean)}
  <section class="ver" aria-label={title}>
    <h2><Icon name={icon} size={16} />{title}{#if older}<span class="old" role="note"><Icon name="alert" size={12} />{t('vault.conflict.older')}</span>{/if}</h2>
    <p class="m"><bdi>{v.savedBy || t('vault.conflict.unknownPc')}</bdi> · {when(v.savedAt)} · {t('vault.conflict.hosts', { n: v.hosts })}</p>
    <ul>
      {#each rows as r, i (i)}<li><span class="tag {r.mark === 'nowy' ? 'new' : r.mark === 'usunięty' ? 'gone' : ''}">{MARKS[r.mark]}</span><bdi class="nm">{r.name}</bdi></li>{/each}
    </ul>
    <button type="button" class={{ primary: which === 'ours' }} disabled={busy} onclick={() => keep(which)}
      aria-label={t('vault.conflict.keepOf', { title })} title={t('vault.conflict.keepHint')}>{t('vault.conflict.keep')}</button>
  </section>
{/snippet}

<dialog bind:this={dialog} aria-labelledby="conflict-title"
  oncancel={(e) => { e.preventDefault(); if (!busy) onclose(false); }}>
  <div class="body">
    <h1 id="conflict-title">{t(view?.older ? 'vault.conflict.olderTitle' : 'vault.conflict.title')}</h1>
    {#if view}
      <div class="versions">
        {@render version(t('vault.thisComputer'), 'monitor', view.ours, conflictRows(view.onlyOurs, view.onlyTheirs, view.changed), 'ours', false)}
        {@render version(t(view.copy ? 'vault.conflict.copy' : 'vault.conflict.sync'), 'folder', view.theirs, conflictRows(view.onlyTheirs, view.onlyOurs, view.changed), 'theirs', view.older || view.olderDate)}
      </div>
      {#if view.more}<p class="m">{t('vault.conflict.more')}</p>{/if}
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  <div class="actions">
    <button type="button" class="quiet later" onclick={() => onclose(false)} disabled={busy}>{t('vault.conflict.later')}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(680px, calc(100vw - 32px)); padding: 0; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  .body { padding: var(--space-6) var(--space-6) var(--space-4); display: grid; gap: var(--space-4); max-height: 80vh; overflow: auto; }
  h1 { margin: 0; font-size: var(--text-lg); font-weight: 600; }
  .versions { display: flex; gap: var(--space-3); }
  @media (max-width: 560px) { .versions { flex-direction: column; } }
  .ver { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: var(--space-2); padding: var(--space-4); border: 1px solid var(--line); border-radius: var(--radius-lg); background: var(--bg); }
  h2 { margin: 0; display: flex; align-items: center; flex-wrap: wrap; gap: var(--space-2); font-size: var(--text-md); font-weight: 600; }
  /* The older version is flagged on its own card: a restored backup must not win by accident. */
  .old { display: inline-flex; align-items: center; gap: 4px; padding: 1px 6px; border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); border: 1px solid var(--warn); font-size: var(--text-sm); font-weight: 500; }
  .m { margin: 0; font-size: var(--text-help); color: var(--fg-muted); }
  ul { list-style: none; margin: var(--space-1) 0; padding: 0; display: grid; gap: 6px; max-height: 240px; overflow: auto; font-size: var(--text-md); }
  li { display: flex; align-items: baseline; gap: var(--space-2); }
  .nm { min-width: 0; overflow-wrap: anywhere; }
  .tag { flex: none; padding: 0 6px; border: 1px solid var(--line); border-radius: var(--radius-sm); font-size: var(--text-sm); color: var(--fg-muted); }
  .tag.new { color: var(--accent); }
  .tag.gone { color: var(--danger); }
  .ver > button { margin-top: auto; height: var(--control-h); }
  .actions { display: flex; justify-content: flex-end; padding: 0 var(--space-6) var(--space-4); }
  .later { height: var(--control-h); }
</style>
