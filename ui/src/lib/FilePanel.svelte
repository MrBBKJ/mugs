<script lang="ts">
  import { onMount } from 'svelte';
  import { api, AUTO_LOCK_CHOICES, type FileSettings, type YubiKeyView } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import PasswordWindow from './PasswordWindow.svelte';

  let { onswitched }: {
    /** Another vault file was opened: the app is locked now. */
    onswitched: () => void;
  } = $props();

  let settings = $state<FileSettings | null>(null);
  let busy = $state(false);
  let error = $state('');
  let done = $state('');
  let keys = $state<YubiKeyView[]>([]);
  /** Asking before the previous version's folder is removed. */
  let removingOld = $state(false);
  /** Which password window is open. */
  let asking = $state<'change' | 'yubikey' | null>(null);

  async function load() {
    settings = await api.fileSettings();
    keys = await api.yubikeyList().catch(() => []);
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
    const warning = await api.changePassword(current, next);
    done = 'Hasło główne zmienione.';
    if (warning) error = warning;
    await load();
  }

  // The main password proves the owner is at the keyboard; the key itself is touched afterwards.
  async function addYubikey([password]: string[]) {
    await api.yubikeyAdd(password);
    done = 'YubiKey dodany. Od teraz możesz nim odblokować plik na tym komputerze.';
    await load();
  }
</script>

<div class="cards">
  <section class="set">
    <h3>Plik z hostami</h3>
    <div class="set-row">
      <span class="name"><span class="value" title={settings?.vaultPath}>{settings?.vaultPath ?? '…'}</span></span>
    </div>
    <div class="set-row buttons">
      <button type="button" disabled={busy} onclick={() => act(() => api.moveVault(false), 'Plik przeniesiony.')}>Przenieś…</button>
      {#if settings && !settings.local}
        <button type="button" disabled={busy} onclick={() => act(() => api.moveVault(true), 'Plik przeniesiony do folderu aplikacji.')}>Do folderu aplikacji</button>
      {/if}
      <button type="button" disabled={busy} onclick={openOther}>Otwórz inny…</button>
    </div>
  </section>

  <section class="set">
    <h3>Zabezpieczenia</h3>
    <div class="set-row">
      <label class="name" for="fs-autolock">Automatyczna blokada</label>
      <select id="fs-autolock" disabled={busy || !settings} value={settings?.autoLockMinutes}
        onchange={(e) => act(() => api.setAutoLock(Number(e.currentTarget.value)), 'Zapisano.')}>
        {#each AUTO_LOCK_CHOICES as [minutes, label] (minutes)}<option value={minutes}>{label}</option>{/each}
      </select>
    </div>
    <div class="set-row">
      <span class="name">Hasło główne</span>
      <button type="button" disabled={busy} onclick={() => (asking = 'change')}>Zmień hasło…</button>
    </div>
  </section>

  {#if settings?.oldFolder}
    <section class="set">
      <h3>Dane poprzedniej wersji</h3>
      <div class="set-row">
        <span class="name"><span class="value">{settings.oldFolder}</span></span>
        <button type="button" class="danger" disabled={busy} onclick={() => (removingOld = true)}>Usuń…</button>
      </div>
    </section>
  {/if}

  <section class="set">
    <h3>YubiKey</h3>
    {#each keys as k (k.serial)}
      <div class="set-row">
        <span class="name">YubiKey {k.serial}{#if !k.current}<span class="sub">Nieaktualny, dodaj ponownie</span>{/if}</span>
        <button type="button" class="danger" disabled={busy} onclick={() => act(() => api.yubikeyRemove(k.serial), `Usunięto YubiKey ${k.serial}.`)}>Usuń</button>
      </div>
    {/each}
    <div class="set-row">
      <span class="name">{keys.length ? 'Kolejny klucz' : 'Brak dodanych kluczy'}</span>
      <button type="button" disabled={busy || keys.length >= 4} onclick={() => (asking = 'yubikey')}>Dodaj…</button>
    </div>
  </section>

  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if done}<p class="done" role="status">{done}</p>{/if}
</div>

{#if asking === 'change'}
  <PasswordWindow title="Zmiana hasła głównego" ok="Zmień hasło" run={changePassword} newPassword onclose={() => (asking = null)}
    fields={[
      { label: 'Obecne hasło', autocomplete: 'current-password' },
    ]} />
{:else if asking === 'yubikey'}
  <PasswordWindow title="Dodaj YubiKey" ok="Dalej" waiting="Dotknij klucza YubiKey…" run={addYubikey} onclose={() => (asking = null)}
    fields={[{ label: 'Hasło główne', autocomplete: 'current-password' }]} />
{/if}

{#if removingOld}
  <ConfirmDialog title="Usunąć folder poprzedniej wersji?" ok="Usuń folder"
    text={`Folder ${settings?.oldFolder} zostanie usunięty na stałe, razem z plikiem z hostami, kopiami i kluczami, które poprzednia wersja tam trzymała. Mugs ma już ich kopię. Poprzednia wersja programu, jeśli jest jeszcze zainstalowana, zacznie od pustego pliku.`}
    onanswer={(yes) => { removingOld = false; if (yes) act(() => api.removeOldFolder(), 'Folder poprzedniej wersji usunięty.'); }} />
{/if}

<style>
  .buttons { justify-content: flex-start; flex-wrap: wrap; }
  .done { margin: 0; color: var(--accent); }
</style>
