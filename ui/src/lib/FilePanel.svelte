<script lang="ts">
  import { onMount } from 'svelte';
  import { api, AUTO_LOCK_CHOICES, type BackupView, type FileSettings, type YubiKeyView } from './api';
  import BackupsPanel from './BackupsPanel.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import ExportDialog from './ExportDialog.svelte';
  import ImportDialog from './ImportDialog.svelte';
  import PasswordWindow from './PasswordWindow.svelte';
  import { t } from './i18n';

  let { onswitched, folders, dirty, onimported, onstale }: {
    /** Folders an import can go into. */
    folders: { id: string; label: string }[];
    /** The dialog holds unsaved changes. */
    dirty: boolean;
    /** An export file was imported or a copy restored: everything shown here is out of date. */
    onimported: () => void;
    /** The file was found changed under the dialog: the tree is read again, settings stay. */
    onstale: () => void;
    /** Another vault file was opened: the app is locked now. */
    onswitched: () => void;
  } = $props();

  let settings = $state<FileSettings | null>(null);
  let busy = $state(false);
  let error = $state('');
  let done = $state('');
  let keys = $state<YubiKeyView[]>([]);
  let backups = $state<BackupView[] | null>(null);
  /** Asking before the previous version's folder is removed. */
  let removingOld = $state(false);
  /** Copies a password change could not re-encrypt: asked whether to delete them. */
  let stale = $state<string[]>([]);
  /** Which password window is open. */
  let asking = $state<'change' | 'yubikey' | 'export' | null>(null);
  /** `'ask'`: about unsaved changes first. */
  let importing = $state<'ask' | 'open' | null>(null);
  /** Asking about unsaved changes before another file is opened. */
  let askOther = $state(false);

  async function load() {
    settings = await api.fileSettings();
    keys = await api.yubikeyList().catch(() => []);
    // Its own catch: a change already made (a new password) must not be reported as failed.
    await loadBackups();
  }

  async function loadBackups() {
    try {
      return (backups = await api.vaultBackups());
    } catch (e) {
      error = String(e);
      return (backups = null);
    }
  }

  onMount(async () => {
    try {
      await load();
    } catch (e) {
      error = String(e);
    }
  });

  async function act(f: () => Promise<unknown>, message: string) {
    busy = true;
    error = done = '';
    try {
      const result = await f();
      if (typeof result === 'string') error = result; // a warning after a done change
      if (result !== false) done = message;
      await load();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function openOther() {
    error = '';
    try {
      if (await api.openOtherVault()) onswitched();
    } catch (e) {
      error = String(e);
    }
  }

  async function changePassword([current, next]: string[]) {
    const changed = await api.changePassword(current, next);
    done = t('settings.file.passwordChanged');
    error = changed.warning ?? '';
    stale = changed.stale;
    await load();
  }

  // Not through `act`: the warning of the password change stays on the screen.
  async function deleteStale() {
    busy = true;
    try {
      await api.deleteStaleBackups();
    } catch (e) {
      error = [error, String(e)].filter(Boolean).join('\n');
    }
    await loadBackups();
    busy = false;
  }

  // The main password proves the owner is at the keyboard; the key itself is touched afterwards.
  async function addYubikey([password]: string[]) {
    await api.yubikeyAdd(password);
    error = '';
    done = t('settings.file.yubikeyAdded');
    await load();
  }
</script>

<div class="cards">
  <section class="set">
    <h3>{t('settings.file.hosts')}</h3>
    <div class="set-row">
      <span class="name"><span class="value" title={settings?.vaultPath}>{settings?.vaultPath ?? '…'}</span></span>
    </div>
    <div class="set-row buttons">
      <button type="button" disabled={busy} onclick={() => act(() => api.moveVault(false), t('settings.file.moved'))}>{t('settings.file.move')}</button>
      {#if settings && !settings.local}
        <button type="button" disabled={busy} onclick={() => act(() => api.moveVault(true), t('settings.file.movedLocal'))}>{t('settings.file.moveLocal')}</button>
      {/if}
      <button type="button" disabled={busy} onclick={() => (dirty ? (askOther = true) : openOther())}>{t('settings.file.openOther')}</button>
    </div>
  </section>

  <BackupsPanel {backups} disabled={dirty || busy} reload={loadBackups} onrestored={onimported} onmoved={onstale} />

  <section class="set">
    <h3>{t('settings.file.transfer')}</h3>
    <div class="set-row buttons">
      <button type="button" disabled={busy} onclick={() => { error = done = ''; asking = 'export'; }}>{t('settings.file.export')}</button>
      <button type="button" disabled={busy} onclick={() => (importing = dirty ? 'ask' : 'open')}>{t('settings.file.import')}</button>
    </div>
  </section>

  <section class="set">
    <h3>{t('settings.file.security')}</h3>
    <div class="set-row">
      <label class="name" for="fs-autolock">{t('settings.file.autoLock')}</label>
      <select id="fs-autolock" disabled={busy || !settings} value={settings?.autoLockMinutes}
        onchange={(e) => act(() => api.setAutoLock(Number(e.currentTarget.value)), t('settings.file.saved'))}>
        {#each AUTO_LOCK_CHOICES as [minutes, label] (minutes)}<option value={minutes}>{label}</option>{/each}
      </select>
    </div>
    <div class="set-row">
      <span class="name">{t('settings.file.password')}</span>
      <button type="button" disabled={busy} onclick={() => (asking = 'change')}>{t('settings.file.changePasswordAsk')}</button>
    </div>
  </section>

  {#if settings?.oldFolder}
    <section class="set">
      <h3>{t('settings.file.old')}</h3>
      <div class="set-row">
        <span class="name"><span class="value">{settings.oldFolder}</span></span>
        <button type="button" class="danger" disabled={busy} onclick={() => (removingOld = true)}>{t('settings.deleteAsk')}</button>
      </div>
    </section>
  {/if}

  <section class="set">
    <h3>YubiKey</h3>
    {#each keys as k (k.serial)}
      <div class="set-row">
        <span class="name">YubiKey {k.serial}{#if !k.current}<span class="sub">{t('settings.file.yubikeyStale')}</span>{/if}</span>
        <button type="button" class="danger" disabled={busy} onclick={() => act(() => api.yubikeyRemove(k.serial), t('settings.file.yubikeyRemoved', { serial: k.serial }))}>{t('settings.delete')}</button>
      </div>
    {/each}
    <div class="set-row">
      <span class="name">{t(keys.length ? 'settings.file.nextKey' : 'settings.file.noKeys')}</span>
      <button type="button" disabled={busy || keys.length >= 4} onclick={() => (asking = 'yubikey')}>{t('settings.file.add')}</button>
    </div>
  </section>

  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if done}<p class="done" role="status">{done}</p>{/if}
</div>

{#if asking === 'change'}
  <PasswordWindow title={t('settings.file.changeTitle')} ok={t('settings.file.changePassword')} run={changePassword} newPassword onclose={() => (asking = null)}
    fields={[
      { label: t('settings.file.current'), autocomplete: 'current-password' },
    ]} />
{:else if asking === 'export'}
  <ExportDialog onclose={() => (asking = null)} ondone={() => { error = ''; done = t('settings.file.exported'); }} />
{:else if asking === 'yubikey'}
  <PasswordWindow title={t('settings.file.addYubikey')} ok={t('settings.file.next')} waiting={t('settings.file.touch')} run={addYubikey} onclose={() => (asking = null)}
    fields={[{ label: t('settings.file.password'), autocomplete: 'current-password' }]} />
{/if}

<!-- After the password window is gone: closing it must not move the focus off "Zostaw". -->
{#if stale.length && !asking}
  <ConfirmDialog title={t('vault.stale.title')} text={t('vault.stale.text')} code={stale.join('\n')}
    cancel={t('vault.stale.keep')} ok={t('vault.stale.delete')}
    onanswer={(yes) => { stale = []; if (yes) deleteStale(); }} />
{/if}

{#if importing === 'ask'}
  <ConfirmDialog title={t('settings.file.unsavedAsk')} ok={t('settings.file.unsavedOk')} text={t('settings.file.unsavedText')}
    onanswer={(yes) => (importing = yes ? 'open' : null)} />
{:else if importing === 'open'}
  <ImportDialog mugs {folders} onclose={(_, message) => { importing = null; if (message) onimported(); }} />
{/if}

{#if askOther}
  <ConfirmDialog title={t('settings.file.unsavedAsk')} ok={t('settings.file.openUnsavedOk')} text={t('settings.file.openUnsavedText')}
    onanswer={(yes) => { askOther = false; if (yes) openOther(); }} />
{/if}

{#if removingOld}
  <ConfirmDialog title={t('settings.file.oldAsk')} ok={t('settings.file.oldOk')}
    text={t('settings.file.oldText', { folder: settings?.oldFolder ?? '' })}
    onanswer={(yes) => { removingOld = false; if (yes) act(() => api.removeOldFolder(), t('settings.file.oldRemoved')); }} />
{/if}

<style>
  .buttons { justify-content: flex-start; flex-wrap: wrap; }
  .error { white-space: pre-line; }
  .done { margin: 0; color: var(--accent); }
</style>
