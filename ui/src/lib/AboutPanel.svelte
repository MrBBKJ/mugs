<script lang="ts">
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import { api } from './api';
  import { t } from './i18n';
  import { update } from './update.svelte';

  const version = api.version().catch(() => '?');

  /** Whether new versions are looked for; `null` until the check is over. */
  let checked = $state<boolean | null>(null);
  /** The setting itself: known before the check is over, so it can be switched off offline. */
  let wanted = $state<boolean | null>(null);
  let error = $state('');

  onMount(async () => {
    try {
      const on = (await api.fileSettings()).updateCheck;
      wanted = on;
      await update.check();
      if (wanted === on) checked = on;
    } catch (e) {
      error = String(e);
    }
  });

  /** config.json, like the rest of this computer's settings. */
  async function updateCheck(el: HTMLInputElement) {
    const on = el.checked;
    error = '';
    try {
      await api.setUpdateCheck(on);
      wanted = on;
      checked = null;
      if (!on) update.version = null;
      await update.check();
      if (wanted === on) checked = on;
    } catch (e) {
      // The saved choice, not the refused one (the look for a new version can fail after saving).
      el.checked = !!wanted;
      error = String(e);
    }
  }

  let copied = $state(false);
  async function copyDiagnostics() {
    error = '';
    try {
      await api.clipboardSet(await api.diagnostics());
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch (e) {
      error = String(e);
    }
  }

  const news = $derived(
    error ? error
    : checked === null ? t('settings.about.checking')
    : !checked ? t('settings.about.unchecked')
    : update.version ? t('settings.about.newer', { version: update.version })
    : update.error || t('settings.about.newest'),
  );
</script>

<div class="cards">
  <div class="head">
    <span class="logo" aria-hidden="true"><Icon name="logo" size={28} stroke={1.75} /></span>
    <div>
      <h3>Mugs</h3>
      <p>{t('settings.about.tagline')}</p>
    </div>
  </div>

  <section class="set" aria-label={t('settings.about.info')}>
    <div class="set-row">
      <span class="name">{t('settings.about.version')}</span>
      <span class="sub news" role="status">{news}</span>
      <span class="value">{#await version}…{:then v}{v}{/await}</span>
      {#if checked && update.version}
        <button type="button" title={t('main.update.title')} onclick={() => api.updateOpen().catch((e) => (error = String(e)))}>{t('settings.about.open')}</button>
      {/if}
    </div>
    <div class="set-row">
      <label class="name" for="about-update">{t('settings.update')}</label>
      <input id="about-update" type="checkbox" role="switch" disabled={wanted === null} checked={!!wanted}
        onchange={(e) => updateCheck(e.currentTarget)} />
    </div>
    <div class="set-row">
      <span class="name">{t('settings.about.diagnostics')}</span>
      <button type="button" aria-live="polite" onclick={copyDiagnostics}>{t(copied ? 'settings.about.diagnostics.copied' : 'settings.about.diagnostics.copy')}</button>
    </div>
    <div class="set-row"><span class="name">{t('settings.about.author')}</span><span class="value">Bartosz Kosmowski</span></div>
    <div class="set-row"><span class="name">{t('settings.about.license')}</span><span class="value">{t('settings.about.licenses')}</span></div>
  </section>
</div>

<style>
  .head { display: flex; align-items: center; gap: var(--space-4); padding: var(--space-2) 0; }
  /* The sidebar's logo tile, larger. */
  .logo {
    flex: none; width: 48px; height: 48px; display: grid; place-items: center; border-radius: var(--radius-lg);
    background: var(--logo-bg, var(--accent)); color: var(--logo-ink, var(--on-accent));
  }
  h3 { margin: 0; font-size: var(--text-lg); font-weight: 600; }
  p { margin: 0; color: var(--fg-muted); }
  .set-row > .name { flex: 1 0 auto; }
  .news { min-width: 0; overflow-wrap: anywhere; }
  .value { flex: none; font-family: var(--font-ui); font-size: inherit; }
</style>
