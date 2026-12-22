<script lang="ts">
  import { onMount } from 'svelte';
  import { api, type Addon, type AddonFrom, type AddonPreview, type Addons } from './api';
  import AddonConsent from './AddonConsent.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import { feed } from './addonFeed.svelte';
  import { language } from './language.svelte';
  import { t } from './i18n';

  let list = $state<Addons | null>(null);
  let repo = $state('');
  let error = $state('');
  let done = $state('');
  let busy = $state(false);
  let consent = $state<{ preview: AddonPreview; control: boolean; ok: string } | null>(null);
  let removing = $state<Addon | null>(null);

  const nameOf = (a: Addon) => a.name?.[language.lang] ?? a.source;

  async function load() {
    try {
      list = await api.addons();
    } catch (e) {
      error = String(e);
    }
  }
  onMount(load);

  /** Fetches the addon and asks; `installed`: the one it would replace or approve. */
  async function ask(from: AddonFrom, ok: string, installed?: Addon) {
    error = done = '';
    busy = true;
    try {
      const preview = await api.addonPreview(from);
      if (preview.unchanged && from.kind === 'github' && installed?.state === 'ready') done = t('addons.current', { name: nameOf(installed) });
      else consent = { preview, control: installed?.control ?? false, ok };
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function answer(control: boolean | null) {
    const c = consent;
    consent = null;
    if (!c || control === null) return;
    busy = true;
    try {
      const a = await api.addonInstall(c.preview.digest, control);
      // An approval or a new level installs nothing: the row shows the change.
      if (c.ok !== t('addons.approve')) done = t('addons.added', { name: nameOf(a) });
      repo = '';
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
    await load();
  }

  async function remove(yes: boolean) {
    const a = removing;
    removing = null;
    if (!a || !yes) return;
    error = done = '';
    try {
      await api.addonRemove(a.id);
    } catch (e) {
      error = String(e);
    }
    await load();
  }
</script>

<div class="cards">
  <section class="set" aria-labelledby="addons-installed">
    <h3 id="addons-installed">{t('addons.installed')}</h3>
    {#each list?.installed ?? [] as a (a.id)}
      {const name = $derived(nameOf(a))}
      <div class="set-row">
        <span class="name"><bdi>{name}</bdi>
          {#if a.verified}<span class="badge ok">{t('addons.verified')}</span>{/if}
          {#if a.state === 'needsApproval'}<span class="badge warn">{t('addons.needsApproval')}</span>{/if}
          <span class="sub"><bdi>{a.verified ? 'Mugs' : a.source}</bdi>{a.version ? ` · ${a.version}` : ''}{a.commit ? ` · ${a.commit.slice(0, 7)}` : ''}{a.state === 'ready' && a.actions.length ? ` · ${t(a.control ? 'addons.control' : 'addons.view')}` : ''}</span></span>
        {#if a.state === 'ready' && a.meters.length}
          <label><input type="checkbox" checked={feed.onBar.includes(a.id)} aria-label={t('addons.named', { action: t('addons.onBar'), name })}
            onchange={(e) => feed.setBar(a.id, e.currentTarget.checked)} />{t('addons.onBar')}</label>
        {/if}
        {#if a.state === 'needsApproval'}
          <button type="button" class="primary" disabled={busy} aria-label={t('addons.named', { action: t('addons.approve'), name })}
            onclick={() => ask({ kind: 'installed', id: a.id }, t('addons.approve'), a)}>{t('addons.approve')}</button>
        {:else if !a.verified}
          <button type="button" disabled={busy} aria-label={t('addons.named', { action: t('addons.update'), name })}
            onclick={() => ask({ kind: 'github', repo: a.source }, t('addons.update'), a)}>{t('addons.update')}</button>
        {/if}
        <!-- Built-in ones only: the backend answers an approved GitHub one with its newest commit. -->
        {#if a.state === 'ready' && a.verified && a.actions.length}
          <button type="button" disabled={busy} aria-label={t('addons.named', { action: t('addons.access'), name })}
            onclick={() => ask({ kind: 'installed', id: a.id }, t('addons.approve'), a)}>{t('addons.access')}</button>
        {/if}
        <button type="button" class="danger" disabled={busy} aria-label={t('addons.named', { action: t('addons.remove'), name })}
          onclick={() => (removing = a)}>{t('addons.remove')}</button>
      </div>
    {:else}
      {#if list}<div class="set-row"><span class="hint">{t('addons.none')}</span></div>{/if}
    {/each}
  </section>

  {#if list?.builtin.length}
    <section class="set" aria-labelledby="addons-builtin">
      <h3 id="addons-builtin">{t('addons.builtin')}</h3>
      {#each list.builtin as b (b.name)}
        <div class="set-row">
          <span class="name">{b.label[language.lang]} <span class="badge ok">{t('addons.verified')}</span></span>
          <button type="button" disabled={busy} aria-label={t('addons.named', { action: t('addons.install'), name: b.label[language.lang] })}
            onclick={() => ask({ kind: 'builtin', name: b.name }, t('addons.install'))}>{t('addons.install')}</button>
        </div>
      {/each}
    </section>
  {/if}

  <section class="set" aria-labelledby="addons-github">
    <h3 id="addons-github">{t('addons.github')}</h3>
    <form class="set-row" onsubmit={(e) => { e.preventDefault(); if (repo.trim()) ask({ kind: 'github', repo: repo.trim() }, t('addons.install')); }}>
      <input bind:value={repo} aria-label={t('addons.repo')} placeholder={t('addons.repo')} maxlength="200" autocomplete="off" autocapitalize="off" spellcheck="false" />
      <button type="submit" disabled={busy || !repo.trim()} aria-label={t('addons.named', { action: t('addons.install'), name: t('addons.github') })}>{t('addons.install')}</button>
    </form>
  </section>

  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if done}<p class="done" role="status">{done}</p>{/if}
</div>

{#if consent}
  <AddonConsent preview={consent.preview} control={consent.control} ok={consent.ok} onanswer={answer} />
{/if}
{#if removing}
  <ConfirmDialog title={t('addons.removeTitle')} text={nameOf(removing)} ok={t('addons.remove')} onanswer={remove} />
{/if}

<style>
  .name { overflow-wrap: anywhere; }
  label { display: flex; align-items: center; gap: var(--space-2); min-height: var(--control-h); font-weight: 400; white-space: nowrap; }
  label input { width: 16px; height: 16px; margin: 0; accent-color: var(--accent); }
  .badge { margin-left: var(--space-1); font-size: var(--text-sm); font-weight: 400; padding: 0 6px; border-radius: var(--radius-sm); white-space: nowrap; }
  .badge.ok { border: 1px solid var(--accent); color: var(--accent); }
  .badge.warn { background: var(--warn-bg); color: var(--warn-fg); }
  form input { flex: 1; }
  .done { margin: 0; color: var(--accent); }
</style>
