<script lang="ts">
  import { onMount } from 'svelte';
  import { api, isOldPassword } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';
  import Mug from './Mug.svelte';
  import NewPassword from './NewPassword.svelte';
  import type { IconName } from './icons';
  import { t } from './i18n';

  /** "Nie pamiętasz hasła?": three ways on. The YubiKey one unlocks the file, then sets a new
   *  master password without the old one (the same key is touched again), then offers to add
   *  the key again (changing the password clears the key list). */
  let { path, place, yubikey, onback, onother, onfresh, ondone }: {
    path: string;
    /** Where the file is, as the unlock screen names it. */
    place: string;
    /** There is a current YubiKey entry for this file. */
    yubikey: boolean;
    onback: () => void;
    onother: () => void;
    onfresh: () => void;
    /** The file is unlocked: the lock screen can go. */
    ondone: () => void;
  } = $props();

  let step = $state<'choose' | 'newpw' | 'readd'>('choose');
  let dialog: HTMLDialogElement;
  let busy = $state(false);
  let touching = $state(false);
  let error = $state('');
  let password = $state('');
  let confirm = $state('');
  let ok = $state(false);
  /** Warning from the backend after the password change (e.g. the key list was cleared). */
  let warning = $state('');
  let first = $state<HTMLInputElement>();
  /** Copies the change could not re-encrypt: asked whether to delete them. */
  let stale = $state<string[]>([]);
  onMount(() => {
    dialog.showModal();
    dialog.querySelector<HTMLElement>('.opt')?.focus();
  });
  $effect(() => { if (step === 'newpw') first?.focus(); });

  /** The key opens a file sealed with a replaced password: the user must confirm. */
  let oldCopy = $state(false);
  async function unlock(acceptOld = false) {
    error = '';
    oldCopy = false;
    busy = touching = true;
    try {
      await api.unlockYubikey(acceptOld);
      step = 'newpw';
    } catch (err) {
      error = String(err);
      oldCopy = isOldPassword(error);
    } finally {
      busy = touching = false;
    }
  }

  async function setPassword(e: SubmitEvent) {
    e.preventDefault();
    if (!ok) return;
    error = '';
    busy = touching = true;
    try {
      const changed = await api.changePasswordYubikey(password);
      warning = changed.warning ?? '';
      stale = changed.stale;
      confirm = '';
      step = 'readd';
    } catch (err) {
      error = String(err);
    } finally {
      busy = touching = false;
    }
  }

  // `busy`: Skip must not close the window while this runs, its error would be lost.
  async function deleteStale() {
    error = '';
    busy = true;
    try {
      await api.deleteStaleBackups();
    } catch (err) {
      error = String(err);
    } finally {
      busy = false;
    }
  }

  async function addAgain() {
    error = '';
    busy = touching = true;
    try {
      await api.yubikeyAdd(password);
      finish();
    } catch (err) {
      error = String(err);
    } finally {
      busy = touching = false;
    }
  }

  function finish() {
    password = confirm = '';
    ondone();
  }

  const options = $derived<{ icon: IconName; label: string; sub: string; run: () => void; show: boolean }[]>([
    { icon: 'key', label: t('vault.unlockYubikey'), sub: t('vault.forgot.yubikey.sub'), run: unlock, show: yubikey },
    { icon: 'folder', label: t('vault.forgot.other'), sub: t('vault.forgot.other.sub'), run: onother, show: true },
    { icon: 'plus', label: t('vault.forgot.fresh'), sub: t('vault.forgot.fresh.sub'), run: onfresh, show: true },
  ]);
</script>

<dialog bind:this={dialog} aria-labelledby="fg-title"
  oncancel={(e) => { e.preventDefault(); if (step === 'choose' && !busy) onback(); }}
  onclose={() => { if (dialog?.isConnected) dialog.showModal(); }}>
  <div class="side">
    <Mug level={0} />
    <span class="brand">Mugs</span>
    <div class="where" title={path}><b>{path.split(/[\\/]/).at(-1)}</b><small>{place}</small></div>
  </div>
  <div class="main">
    {#if step === 'choose'}
      <h2 id="fg-title">{t('vault.forgot.title')}</h2>
      <p class="warn">{t('vault.noRecovery')}</p>
      <div class="options">
        {#each options.filter((o) => o.show) as o (o.label)}
          <button type="button" class="opt" disabled={busy} onclick={() => o.run()}>
            <Icon name={o.icon} />
            <span>{touching && o.run === unlock ? t('vault.touchKey') : o.label}<small>{o.sub}</small></span>
          </button>
        {/each}
      </div>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      {#if oldCopy}<button type="button" disabled={busy} onclick={() => unlock(true)}>{t('vault.openAnyway')}</button>{/if}
      <button type="button" class="back" disabled={busy} onclick={onback}>← {t('vault.back')}</button>
    {:else if step === 'newpw'}
      <h2 id="fg-title">{t('vault.newPassword')}</h2>
      <form onsubmit={setPassword}>
        <NewPassword idPrefix="fg" bind:password bind:confirm bind:ok bind:first />
        {#if error}<p class="error" role="alert">{error}</p>{/if}
        <div class="row">
          <button type="button" disabled={busy} onclick={finish}>{t('vault.cancel')}</button>
          <button type="submit" class="primary" disabled={busy || !ok}>{t(touching ? 'vault.touchKey' : 'vault.setPassword')}</button>
        </div>
      </form>
    {:else}
      <h2 id="fg-title">{t('vault.readd.title')}</h2>
      {#if warning}<p class="warn" role="alert">{warning}</p>{/if}
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="row">
        <button type="button" disabled={busy} onclick={finish}>{t('vault.skip')}</button>
        <button type="button" class="primary" disabled={busy} onclick={addAgain}>{t(touching ? 'vault.touchKey' : 'vault.addYubikey')}</button>
      </div>
    {/if}
  </div>
</dialog>

{#if stale.length}
  <ConfirmDialog title={t('vault.stale.title')} text={t('vault.stale.text')} code={stale.join('\n')}
    cancel={t('vault.stale.keep')} ok={t('vault.stale.delete')}
    onanswer={(yes) => { stale = []; if (yes) deleteStale(); }} />
{/if}

<style>
  dialog {
    width: min(720px, calc(100vw - 32px)); max-height: calc(100vh - 32px); padding: 0; color: var(--fg); box-sizing: border-box; overflow: auto;
    background: var(--bg); border: 1px solid var(--line); border-radius: var(--radius-xl);
  }
  /* The unlock screen's place: nothing of it shows around. */
  dialog::backdrop { background: var(--bg); }
  dialog[open] { display: grid; grid-template-columns: 5fr 7fr; min-height: 380px; }
  .side, .main { min-width: 0; display: flex; flex-direction: column; padding: var(--space-6); gap: var(--space-3); }
  .side { align-items: center; background: var(--surface); }
  .main { justify-content: center; }
  .brand { font-size: var(--text-xl); font-weight: 600; }
  .where { align-self: stretch; margin-top: auto; display: grid; padding: var(--space-2) var(--space-3); border: 1px solid var(--line); border-radius: var(--radius); }
  .where > * { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--text-help); }
  .where small { color: var(--fg-muted); }
  h2 { margin: 0; font-size: var(--text-lg); font-weight: 600; }
  p { margin: 0; overflow-wrap: anywhere; }
  form { display: flex; flex-direction: column; gap: var(--space-3); }
  .options { display: flex; flex-direction: column; gap: var(--space-2); }
  .opt { display: flex; align-items: center; gap: var(--space-3); width: 100%; height: auto; min-height: 56px; padding: var(--space-2) var(--space-4); text-align: left; background: transparent; }
  .opt small { display: block; margin-top: 2px; font-weight: 400; font-size: var(--text-help); color: var(--fg-muted); }
  .error { color: var(--danger); }
  .warn { padding: var(--space-2) var(--space-3); border: 1px solid var(--warn); border-radius: var(--radius); background: var(--warn-bg); color: var(--warn-fg); }
  .back { align-self: flex-start; border: 0; background: none; color: var(--fg-muted); padding: 0 var(--space-2); }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
  @media (max-width: 620px) {
    dialog[open] { grid-template-columns: minmax(0, 1fr); width: min(420px, calc(100vw - 32px)); min-height: 0; }
    .side, .main { padding: var(--space-4); }
  }
</style>
