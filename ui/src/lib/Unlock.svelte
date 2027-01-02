<script lang="ts">
  import { api, isOldPassword, when, type CopyView, type Status } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';
  import Mug from './Mug.svelte';
  import PasswordField from './PasswordField.svelte';
  import NewPassword from './NewPassword.svelte';
  import ForgotDialog from './ForgotDialog.svelte';
  import { t } from './i18n';
  import { passwordChecks } from './validate';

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
  /** The mug fills with every requirement met; full when unlocking. */
  const level = $derived(creating ? Object.values(passwordChecks(password)).filter(Boolean).length / 3 : 1);
  /** Folder and file name; the full path is in `title`. */
  const parts = $derived(status.path.split(/[\\/]/));
  const shortPath = $derived(parts.length > 3 ? '…' + status.path.match(/[\\/][^\\/]*[\\/][^\\/]*$/)?.[0] : status.path);
  const place = $derived(status.inAppFolder ? t('vault.thisComputer') : parts.at(-2) || status.path);
  let error = $state('');
  /** The password opened a copy sealed with a replaced password: the user must confirm. */
  let oldCopy = $state(false);
  /** It was the YubiKey that hit the replaced password: "open anyway" asks for it again. */
  let oldKey = false;
  /** The main file did not open, but these copies on this computer do (with this password). */
  let copies = $state<CopyView[]>([]);
  let restoring = $state<CopyView | null>(null);
  /** A copy refused for a replaced password: "open anyway" then restores that copy. */
  let oldRestore: CopyView | null = null;

  async function restore(yes: boolean) {
    const c = restoring;
    restoring = null;
    if (!yes || !c) return;
    busy = true;
    error = '';
    oldKey = false;
    try {
      await api.restoreCopy(password, c.which);
      password = '';
      copies = [];
      onunlocked();
    } catch (err) {
      error = String(err);
      oldCopy = isOldPassword(error);
      oldRestore = oldCopy ? c : null;
    } finally {
      busy = false;
    }
  }
  let first = $state<HTMLInputElement>();
  $effect(() => {
    if (!first) return;
    // The lock screen's dialog opens after this runs: `autofocus` is what showModal() then picks.
    first.autofocus = true;
    first.focus();
  });
  /** A YubiKey added for this file (made for its current password). */
  let yubikey = $state(false);
  let touching = $state(false);
  $effect(() => {
    if (creating) return;
    api.yubikeyList().then((keys) => (yubikey = keys.some((k) => k.current)), () => (yubikey = false));
  });

  async function withYubikey(acceptOld = false) {
    error = '';
    oldCopy = oldKey = false;
    oldRestore = null;
    busy = touching = true;
    try {
      await api.unlockYubikey(acceptOld);
      onunlocked();
    } catch (err) {
      error = String(err);
      oldCopy = oldKey = isOldPassword(error);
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
      onswitched(t('vault.startOver.done', { path: old }));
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
    if (oldKey) return withYubikey(true);
    busy = true;
    try {
      await (oldRestore ? api.restoreCopy(password, oldRestore.which, true) : api.unlock(password, true));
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
    oldCopy = oldKey = false;
    oldRestore = null;
    if (creating && !strong) return;
    busy = true;
    try {
      const created = creating;
      await (created ? api.create(password) : api.unlock(password));
      password = confirm = '';
      // A new file: nothing of the one that was locked (its tabs) may come back under it.
      if (created) onswitched();
      else onunlocked();
    } catch (err) {
      error = String(err);
      oldCopy = isOldPassword(error);
      copies = creating || oldCopy ? [] : await api.vaultCopies(password).catch(() => []);
      if (!oldCopy && !copies.length) first?.select();
    } finally {
      busy = false;
    }
  }
</script>

<main class="unlock">
  <div class="box">
    <div class="side">
      <Mug {level} steam={creating ? strong : !error} />
      <h1>Mugs</h1>
      {#if creating}
        <div class="choices">
          <span class="current" aria-current="page">{t('vault.newFile')}</span>
          <button type="button" class="link" onclick={openOther}>{t('vault.haveFile')}</button>
          {#if status.backups}
            <button type="button" class="link" onclick={() => (startingOver = true)}>{t('vault.newUnderOtherName')}</button>
          {/if}
        </div>
      {:else}
        <div class="file bottom">
          <div class="where" title={status.path}><b>{parts.at(-1)}</b><small>{place}</small></div>
          <button type="button" class="link change" onclick={openOther}>{t('vault.change')}</button>
        </div>
      {/if}
    </div>

    <div class="body">
      {#if reason}<p class="notice" role="status">{reason}</p>{/if}
      {#if status.migrationError}<p class="error" role="alert">{status.migrationError}</p>{/if}

      <form onsubmit={submit}>
        {#if creating}
          <NewPassword idPrefix="new" label={t('vault.masterPassword')} bind:password bind:confirm bind:ok={strong} bind:first titled />
          <p class="notice amber">{t('vault.noRecovery')}</p>
          <div class="file">
            <div class="where" title={status.path}><b>{place}</b><small>{shortPath}</small></div>
            {#if !status.inAppFolder}
              <button type="button" class="link change" disabled={busy} onclick={() => newLocation(true)}><Icon name="monitor" />{t('vault.thisComputer')}</button>
            {/if}
            <button type="button" class="link change" disabled={busy} onclick={() => newLocation(false)}>{t('vault.change')}</button>
          </div>
          {#if status.backups}
            <p class="error" role="alert">{t('vault.backups')}</p>
          {/if}
        {:else}
          <PasswordField id="pw" label={t('vault.masterPassword')} autocomplete="current-password" invalid={!!error} bind:value={password} bind:input={first} titled />
        {/if}

        <!-- Unlocking keeps the line free, so a wrong password moves nothing. -->
        {#if error || !creating}<p class="error line" role="alert">{error}</p>{/if}
        {#if copies.length}
          <div class="copies" role="status">
            <p>{t('vault.copies')}</p>
            {#each copies as c (c.which)}
              <button type="button" disabled={busy} onclick={() => (restoring = c)}>
                {t('vault.restoreCopy', { date: when(c.savedAt), by: c.savedBy, hosts: c.hosts })}
              </button>
            {/each}
          </div>
        {/if}
        {#if oldCopy}
          <button type="button" class="big" disabled={busy} onclick={openAnyway}>{t('vault.openAnyway')}</button>
        {/if}

        <button class="primary big" type="submit" disabled={busy || (creating && !strong)}>
          {t(busy ? 'vault.wait' : creating ? 'vault.create' : 'vault.unlock')}
        </button>
        {#if yubikey && !creating}
          <button type="button" class="big" disabled={busy} onclick={() => withYubikey()}>
            <Icon name="key" />{t(touching ? 'vault.touchKey' : 'vault.unlockYubikey')}
          </button>
        {/if}
      </form>

      {#if !creating}
        <button type="button" class="link forgot" onclick={() => (forgot = true)}>{t('vault.forgot')}</button>
      {/if}
    </div>
  </div>
</main>

{#if forgot}
  <ForgotDialog path={status.path} {place} {yubikey} onback={() => (forgot = false)} onother={openOther} onfresh={() => (startingOver = true)}
    ondone={() => { forgot = false; onunlocked(); }} />
{/if}

{#if startingOver}
  <ConfirmDialog title={t(creating ? 'vault.startOver.createTitle' : 'vault.startOver.title')} ok={t('vault.startOver.ok')} onanswer={startOver}
    text={t('vault.startOver.text', { path: status.path })} />
{/if}

{#if restoring}
  <ConfirmDialog title={t('vault.restore.title')} ok={t('vault.restore.ok')} onanswer={restore}
    text={t('vault.restore.text', { date: when(restoring.savedAt), by: restoring.savedBy })} />
{/if}

<style>
  .unlock { height: 100%; display: grid; place-items: center; padding: var(--space-4); overflow: auto; }
  /* Long messages make the screen scroll: its top stays clear of the window's strip. */
  :global(:root[data-custom]) .unlock { padding-top: var(--bar-h); }
  .box {
    width: min(720px, 100%); min-height: 380px; display: grid; grid-template-columns: 5fr 7fr; overflow: hidden;
    border: 1px solid var(--line); border-radius: var(--radius-xl); background: var(--bg);
    animation: rise-in var(--dur-enter) var(--ease-move);
  }
  .side, .body { min-width: 0; display: flex; flex-direction: column; padding: var(--space-6); }
  .side { align-items: center; gap: var(--space-3); background: var(--surface); }
  .body { justify-content: center; gap: var(--space-3); }
  h1 { margin: 0; font-size: var(--text-xl); font-weight: 600; letter-spacing: 0; }
  .choices { width: 100%; margin-top: auto; display: grid; gap: var(--space-1); }
  .current, .choices .link { padding: var(--space-2) var(--space-3); border-radius: var(--radius); text-align: left; }
  .current { background: var(--muted); font-weight: 600; }
  .choices .link:hover:not(:disabled) { background: var(--muted); text-decoration: none; }
  form { display: flex; flex-direction: column; gap: var(--space-3); }
  .big { height: 42px; flex: none; display: inline-flex; align-items: center; justify-content: center; gap: var(--space-2); font-size: var(--text-md); }
  .notice { margin: 0; overflow-wrap: anywhere; padding: var(--space-2) var(--space-3); border-radius: var(--radius); background: var(--warn-bg); color: var(--warn-fg); }
  .amber { border: 1px solid var(--warn); }
  .error { overflow-wrap: anywhere; }
  .line { min-height: 1.4em; margin-block: calc(-1 * var(--space-1)); line-height: 1.4; }
  .link { min-height: 32px; padding: 0 var(--space-2); height: auto; border: 0; background: none; color: var(--fg-muted); font-weight: 400; font-size: var(--text-help); }
  .link:hover:not(:disabled) { background: none; color: var(--fg); text-decoration: underline; }
  .forgot { align-self: center; }
  .file { display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2) var(--space-3); border: 1px solid var(--line); border-radius: var(--radius); }
  .file.bottom { width: 100%; box-sizing: border-box; margin-top: auto; }
  .where { flex: 1; min-width: 0; display: grid; }
  .where > * { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--text-help); }
  .where small { color: var(--fg-muted); }
  .change { flex: none; display: inline-flex; align-items: center; gap: var(--space-1); color: var(--accent); font-weight: 500; }
  .copies { display: grid; gap: var(--space-2); padding: var(--space-3); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); }
  .copies p { margin: 0; font-size: var(--text-sm); }
  .copies button { text-align: left; height: auto; min-height: 28px; padding: var(--space-1) var(--space-3); }
  @media (max-width: 620px) {
    .box { grid-template-columns: minmax(0, 1fr); width: min(420px, 100%); min-height: 0; }
    .side, .body { padding: var(--space-4); }
  }
</style>
