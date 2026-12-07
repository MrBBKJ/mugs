<script lang="ts">
  import { api, OLD_PASSWORD_ERROR, when, type CopyView, type Status } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';
  import PasswordField from './PasswordField.svelte';
  import NewPassword from './NewPassword.svelte';
  import ForgotDialog from './ForgotDialog.svelte';

  let { status, reason = '', onunlocked, onswitched }: {
    status: Status;
    /** Why the file was locked without the user asking. */
    reason?: string;
    onunlocked: () => void;
    /** Another vault file was chosen (the status changed); `note` is shown on the next screen. */
    onswitched: (note?: string) => void;
  } = $props();
  const creating = $derived(!status.exists);
  let password = $state('');
  let confirm = $state('');
  /** The new password is strong enough and repeated (`NewPassword`). */
  let strong = $state(false);
  let busy = $state(false);
  let error = $state('');
  /** The password opened a copy sealed with a replaced password: the user must confirm. */
  let oldCopy = $state(false);
  /** The main file did not open, but these copies on this computer do (with this password). */
  let copies = $state<CopyView[]>([]);
  let restoring = $state<CopyView | null>(null);

  async function restore(yes: boolean) {
    const c = restoring;
    restoring = null;
    if (!yes || !c) return;
    busy = true;
    error = '';
    try {
      await api.restoreCopy(password, c.which);
      password = '';
      copies = [];
      onunlocked();
    } catch (err) {
      error = String(err);
    } finally {
      busy = false;
    }
  }
  let first = $state<HTMLInputElement>();
  $effect(() => first?.focus());
  /** A YubiKey added for this file (made for its current password). */
  let yubikey = $state(false);
  let touching = $state(false);
  $effect(() => {
    if (creating) return;
    api.yubikeyList().then((keys) => (yubikey = keys.some((k) => k.current)), () => (yubikey = false));
  });

  async function withYubikey() {
    error = '';
    busy = touching = true;
    try {
      await api.unlockYubikey();
      onunlocked();
    } catch (err) {
      error = String(err);
    } finally {
      busy = touching = false;
    }
  }

  /** Forgotten password: a new, empty file; the old one stays where it is. */
  let startingOver = $state(false);
  let forgot = $state(false);
  async function startOver(yes: boolean) {
    startingOver = false;
    if (!yes) return;
    error = '';
    try {
      const old = await api.startOver();
      password = confirm = '';
      onswitched(`Nowy plik z hostami. Poprzedni został bez zmian: ${old}. Gdy przypomnisz sobie jego hasło, otworzysz go przez „Zmień” przy ścieżce pliku.`);
    } catch (err) {
      error = String(err);
    }
  }

  /** Where the new file goes: the app's folder or one picked (e.g. a sync folder). */
  async function newLocation(local: boolean) {
    error = '';
    try {
      if (await api.newLocation(local)) onswitched();
    } catch (err) {
      error = String(err);
    }
  }

  /** E.g. on a second computer: the file already sits in a sync folder. */
  async function openOther() {
    error = '';
    try {
      if (await api.openOtherVault()) { forgot = false; onswitched(); }
    } catch (err) {
      error = String(err);
    }
  }

  async function openAnyway() {
    busy = true;
    try {
      await api.unlock(password, true);
      password = '';
      oldCopy = false;
      onunlocked();
    } catch (err) {
      error = String(err);
    } finally {
      busy = false;
    }
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    error = '';
    oldCopy = false;
    if (creating && !strong) return;
    busy = true;
    try {
      await (creating ? api.create(password) : api.unlock(password));
      password = confirm = '';
      onunlocked();
    } catch (err) {
      error = String(err);
      oldCopy = error.startsWith(OLD_PASSWORD_ERROR);
      copies = creating || oldCopy ? [] : await api.vaultCopies(password).catch(() => []);
      if (!oldCopy && !copies.length) first?.select();
    } finally {
      busy = false;
    }
  }
</script>

<main class="unlock">
  <div class="box">
    <span class="logo" aria-hidden="true"><Icon name="logo" size={30} stroke={1.75} /></span>
    <h1>{creating ? 'Nowy plik z hostami' : 'Mugs'}</h1>
    {#if reason}<p class="notice" role="status">{reason}</p>{/if}
    {#if status.migrationError}<p class="error" role="alert">{status.migrationError}</p>{/if}

    <form onsubmit={submit}>
      {#if creating}
        <NewPassword idPrefix="new" bind:password bind:confirm bind:ok={strong} bind:first />
        <p class="plain">Hasła nie da się odzyskać.</p>
        <div class="seg" role="radiogroup" aria-label="Gdzie zapisać plik">
          <button type="button" role="radio" aria-checked={status.inAppFolder} class:on={status.inAppFolder} disabled={busy}
            onclick={() => { if (!status.inAppFolder) newLocation(true); }}><Icon name="monitor" />Ten komputer</button>
          <button type="button" role="radio" aria-checked={!status.inAppFolder} class:on={!status.inAppFolder} disabled={busy}
            onclick={() => newLocation(false)}><Icon name="folder" />Folder synchronizacji…</button>
        </div>
        <p class="path" title={status.path}>{status.path}</p>
        {#if status.backups}
          <p class="error" role="alert">
            Brak pliku głównego, ale są jego kopie zapasowe (.bak1–.bak3) w tym samym katalogu.
            Przywróć jedną z nich jako plik główny albo przenieś je, zanim utworzysz nowy plik.
          </p>
        {/if}
      {:else}
        <PasswordField id="pw" label="Hasło główne" autocomplete="current-password" invalid={!!error} bind:value={password} bind:input={first} />
      {/if}

      {#if error}<p class="error" role="alert">{error}</p>{/if}
      {#if copies.length}
        <div class="copies" role="status">
          <p>Plik z hostami nie otwiera się (może być uszkodzony), ale ten komputer ma jego kopie, które otwierają się tym hasłem:</p>
          {#each copies as c (c.which)}
            <button type="button" disabled={busy} onclick={() => (restoring = c)}>
              Przywróć kopię z {when(c.savedAt)} ({c.savedBy}, hostów: {c.hosts})
            </button>
          {/each}
        </div>
      {/if}
      {#if oldCopy}
        <button type="button" class="big" disabled={busy} onclick={openAnyway}>Otwórz mimo to (przywrócono ją celowo)</button>
      {/if}

      <button class="primary big" type="submit" disabled={busy || (creating && !strong)}>
        {busy ? 'Chwileczkę…' : creating ? 'Utwórz plik' : 'Odblokuj'}
      </button>
      {#if yubikey && !creating}
        <button type="button" class="big" disabled={busy} onclick={withYubikey}>
          <Icon name="key" />{touching ? 'Dotknij klucza YubiKey…' : 'Odblokuj YubiKeyem'}
        </button>
      {/if}
    </form>

    {#if !creating}
      <div class="file">
        <Icon name="folder" />
        <span class="path" title={status.path}>{status.path}</span>
        <button type="button" class="link" onclick={openOther}>Zmień</button>
      </div>
      <button type="button" class="link" onclick={() => (forgot = true)}>Nie pamiętam hasła</button>
    {:else}
      <button type="button" class="link" onclick={openOther}>Mam już plik z hostami</button>
      {#if status.backups}
        <button type="button" class="link" onclick={() => (startingOver = true)}>Utwórz nowy plik pod inną nazwą…</button>
      {/if}
    {/if}
  </div>
</main>

{#if forgot}
  <ForgotDialog path={status.path} {yubikey} onback={() => (forgot = false)} onother={openOther} onfresh={() => (startingOver = true)}
    ondone={() => { forgot = false; onunlocked(); }} />
{/if}

{#if startingOver}
  <ConfirmDialog title={creating ? 'Utworzyć nowy plik?' : 'Zacząć od nowa?'} ok="Utwórz nowy plik" onanswer={startOver}
    text={`Pusty plik w folderze programu. Plik ${status.path} i jego kopie zostają bez zmian.\nOtwarte sesje, jeśli są, zostaną zamknięte.`} />
{/if}

{#if restoring}
  <ConfirmDialog title="Przywrócić kopię?" ok="Przywróć kopię" onanswer={restore}
    text={`Kopia z ${when(restoring.savedAt)} (zapisał: ${restoring.savedBy}) stanie się znowu plikiem z hostami. Zmiany zapisane po tej chwili przepadną.\nObecny, nieotwierający się plik zostanie odłożony do folderu „conflicts” w danych programu, nie usunięty.`} />
{/if}

<style>
  .unlock { height: 100%; display: grid; place-items: center; padding: var(--space-4); overflow: auto; }
  .box { width: min(400px, 100%); display: flex; flex-direction: column; align-items: center; gap: var(--space-6); }
  .logo { width: 56px; height: 56px; display: grid; place-items: center; border-radius: var(--radius-xl); background: var(--accent); color: var(--on-accent); }
  h1 { margin: -8px 0 0; font-size: var(--text-xl); font-weight: 600; letter-spacing: 0; text-align: center; }
  form { width: 100%; display: flex; flex-direction: column; gap: var(--space-3); }
  .big { height: 40px; display: inline-flex; align-items: center; justify-content: center; gap: var(--space-2); font-size: var(--text-md); }
  .plain { margin: 0; padding: 0 var(--space-1); font-size: var(--text-help); color: var(--fg-muted); }
  .seg { display: flex; gap: 2px; padding: 2px; border: 1px solid var(--line); border-radius: var(--radius); }
  .seg button { flex: 1; white-space: nowrap; height: 36px; display: inline-flex; align-items: center; justify-content: center; gap: var(--space-2); border: 0; border-radius: var(--radius-sm); background: transparent; color: var(--fg-muted); }
  .seg button.on { background: var(--muted); color: var(--fg); }
  .seg button:hover:not(:disabled) { color: var(--fg); }
  .notice { margin: 0; width: 100%; box-sizing: border-box; padding: var(--space-2) var(--space-3); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); }
  .error { margin: 0; color: var(--danger); }
  .link { min-height: 32px; padding: 0 var(--space-2); height: auto; border: 0; background: none; color: var(--fg-muted); font-weight: 400; font-size: var(--text-help); }
  .link:hover:not(:disabled) { background: none; color: var(--fg); text-decoration: underline; }
  .file { width: 100%; box-sizing: border-box; display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2) var(--space-3); border: 1px solid var(--line); border-radius: var(--radius); font-size: var(--text-help); color: var(--fg-muted); }
  .file .path { flex: 1; }
  .file .link { height: 32px; padding: 0 var(--space-2); color: var(--accent); font-weight: 500; }
  .copies { display: grid; gap: var(--space-2); padding: var(--space-3); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); }
  .copies p { margin: 0; font-size: var(--text-sm); }
  .copies button { text-align: left; height: auto; min-height: 28px; padding: var(--space-1) var(--space-3); }
  .path { margin: 0; min-width: 0; font-size: var(--text-help); color: var(--fg-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
