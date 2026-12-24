<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { api, when, type ConflictView, type HostConflict, type ImportChange, type Side, type VersionView } from './api';
  import Icon from './Icon.svelte';
  import { allPicked, hiddenValue, oneSide } from './conflictPicks';
  import { t } from './i18n';
  import { fileLine } from './importChanges';

  let { onclose }: {
    /** `resolved`: a version was picked (the tree must be reloaded). */
    onclose: (resolved: boolean) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let view = $state<ConflictView | null>(null);
  let busy = $state(false);
  let error = $state('');
  /** Nothing is picked until the user does: no host or password is taken unseen. */
  let picks = $state<Record<string, Side>>({});
  let rest = $state<Side | null>(null);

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

  async function keep(which: Parameters<typeof api.resolve>[0]) {
    if (!view) return;
    busy = true;
    error = '';
    try {
      await api.resolve(which, view.seen);
      onclose(true);
    } catch (e) {
      error = String(e);
      // Another version may have arrived: show it, with nothing picked.
      const now = await api.conflict().catch(() => view);
      if (!now) onclose(true); // settled meanwhile
      else if (now.seen !== view.seen) { view = now; picks = {}; rest = null; }
    } finally {
      busy = false;
    }
  }

  const here = $derived(t('vault.thisComputer'));
  const there = $derived(t(view?.copy ? 'vault.conflict.copy' : 'vault.conflict.sync'));
  const side = (label: string, path: string | null) => (path === null ? `${label} (${t('vault.conflict.absent')})` : label);
  /** Renamed or moved: both paths. */
  const hostName = ({ ours, theirs }: HostConflict) =>
    ours === null || theirs === null || ours === theirs ? (ours ?? theirs ?? '') : `${ours} \u2192 ${theirs}`;

  function line(c: ImportChange, only: 'from' | 'to' | null = null) {
    const l = fileLine(c);
    const name = c.section === 'rdp' ? `RDP · ${l.name}` : l.name;
    const hidden = hiddenValue(c);
    if (only) {
      if (!hidden) return `${name}: ${l[only]}`;
      return `${name}: ${t('vault.conflict.set')}`;
    }
    if (!hidden) return `${name}: ${l.from} \u2192 ${l.to}`;
    if (hidden === 'differs') return `${name}: ${t('vault.conflict.differs')}`;
    const word = (v: unknown) => t(v ? 'vault.conflict.set' : 'vault.conflict.absent');
    return `${name}: ${word(c.from)} \u2192 ${word(c.to)}`;
  }
</script>

{#snippet version(title: string, icon: 'monitor' | 'folder', v: VersionView, which: Side, older: boolean)}
  <section class="ver" aria-label={title}>
    <h2><Icon name={icon} size={16} />{title}{#if older}<span class="old" role="note"><Icon name="alert" size={12} />{t('vault.conflict.older')}</span>{/if}</h2>
    <p class="m"><bdi>{v.savedBy || t('vault.conflict.unknownPc')}</bdi> · {when(v.savedAt)} · {t('vault.conflict.hosts', { n: v.hosts })}</p>
    <button type="button" disabled={busy} onclick={() => keep(which)}
      aria-label={t('vault.conflict.keepOf', { title })} title={t('vault.conflict.keepHint')}>{t('vault.conflict.keep')}</button>
  </section>
{/snippet}

{#snippet choice(id: string, name: string, lines: string[], here: string, there: string, picked: Side | null, pick: (s: Side) => void)}
  <fieldset disabled={busy}>
    <legend><bdi>{name}</bdi></legend>
    {#each lines as l, i (i)}<p class="m"><bdi>{l}</bdi></p>{/each}
    <div class="sides">
      <label><input type="radio" name={id} checked={picked === 'ours'} onchange={() => pick('ours')} />{here}</label>
      <label><input type="radio" name={id} checked={picked === 'theirs'} onchange={() => pick('theirs')} />{there}</label>
    </div>
  </fieldset>
{/snippet}

<dialog bind:this={dialog} aria-labelledby="conflict-title"
  oncancel={(e) => { e.preventDefault(); if (!busy) onclose(false); }}>
  <div class="body">
    <h1 id="conflict-title">{t(view?.older ? 'vault.conflict.olderTitle' : 'vault.conflict.title')}</h1>
    {#if view}
      <div class="versions">
        {@render version(here, 'monitor', view.ours, 'ours', false)}
        {@render version(there, 'folder', view.theirs, 'theirs', view.older || view.olderDate)}
      </div>
      {#each view.hosts as h (h.id)}
        {@render choice(h.id, hostName(h), h.changes.map((c) => line(c, oneSide(h))), side(here, h.ours), side(there, h.theirs), picks[h.id] ?? null, (s) => (picks[h.id] = s))}
      {/each}
      {#if view.rest.length}
        {@render choice('rest', `${t('vault.conflict.rest')}: ${view.rest.join(', ')}`, [...view.restChanges.map((c) => line(c)), ...view.folders.flatMap((f) => f.changes.map((c) => `${hostName(f)} · ${line(c, oneSide(f))}`))], here, there, rest, (s) => (rest = s))}
        {#if view.more}<p class="m">{t('vault.conflict.more')}</p>{/if}
      {/if}
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  <div class="actions">
    <button type="button" class="quiet later" onclick={() => onclose(false)} disabled={busy}>{t('vault.conflict.later')}</button>
    {#if view && (view.hosts.length || view.rest.length)}
      <button type="button" class="primary" disabled={busy || !allPicked(view, picks, rest)}
        onclick={() => keep({ each: { hosts: picks, rest } })}>{t('vault.conflict.apply')}</button>
    {/if}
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
  fieldset { margin: 0; min-width: 0; display: grid; gap: var(--space-1); padding: var(--space-2) var(--space-4) var(--space-3); border: 1px solid var(--line); border-radius: var(--radius-lg); }
  legend { padding: 0 var(--space-1); font-size: var(--text-md); overflow-wrap: anywhere; }
  fieldset p { overflow-wrap: anywhere; }
  .sides { display: flex; flex-wrap: wrap; gap: var(--space-4); font-size: var(--text-md); }
  .sides label { display: inline-flex; align-items: center; gap: var(--space-2); }
  .ver > button { margin-top: auto; height: var(--control-h); }
  .actions { display: flex; justify-content: flex-end; gap: var(--space-2); padding: 0 var(--space-6) var(--space-4); }
  .actions button { height: var(--control-h); }
</style>
