<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from './api';
  import Icon from './Icon.svelte';
  import NewPassword from './NewPassword.svelte';
  import type { IconName } from './icons';

  /** "Nie pamiętasz hasła?": three ways on. The YubiKey one unlocks the file, then sets a new
   *  master password without the old one (the same key is touched again), then offers to add
   *  the key again (changing the password clears the key list). */
  let { path, yubikey, onback, onother, onfresh, ondone }: {
    path: string;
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
  onMount(() => {
    dialog.showModal();
    dialog.querySelector<HTMLElement>('.opt')?.focus();
  });
  $effect(() => { if (step === 'newpw') first?.focus(); });

  async function unlock() {
    error = '';
    busy = touching = true;
    try {
      await api.unlockYubikey();
      step = 'newpw';
    } catch (err) {
      error = String(err);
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
      warning = (await api.changePasswordYubikey(password)) ?? '';
      confirm = '';
      step = 'readd';
    } catch (err) {
      error = String(err);
    } finally {
      busy = touching = false;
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
    { icon: 'key', label: 'Odblokuj YubiKeyem', sub: 'Potem ustawisz nowe hasło', run: unlock, show: yubikey },
    { icon: 'folder', label: 'Otwórz inny plik', sub: 'Np. starszy plik z innym hasłem', run: onother, show: true },
    { icon: 'plus', label: 'Zacznij od nowa', sub: 'Pusty plik i nowe hasło; sesje zostaną zamknięte', run: onfresh, show: true },
  ]);
</script>

<dialog bind:this={dialog} aria-labelledby="fg-title"
  oncancel={(e) => { e.preventDefault(); if (step === 'choose' && !busy) onback(); }}
  onclose={() => { if (dialog?.isConnected) dialog.showModal(); }}>
  {#if step === 'choose'}
    <h2 id="fg-title">Nie pamiętasz hasła?</h2>
    <p>Hasła głównego nie da się odzyskać. Plik <span class="path" title={path}>{path}</span> zostaje nietknięty.</p>
    <div class="options">
      {#each options.filter((o) => o.show) as o (o.label)}
        <button type="button" class="opt" disabled={busy} onclick={o.run}>
          <Icon name={o.icon} />
          <span>{touching && o.run === unlock ? 'Dotknij klucza YubiKey…' : o.label}<small>{o.sub}</small></span>
        </button>
      {/each}
    </div>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="row"><button type="button" disabled={busy} onclick={onback}>Wróć</button></div>
  {:else if step === 'newpw'}
    <h2 id="fg-title">Nowe hasło główne</h2>
    <form onsubmit={setPassword}>
      <NewPassword idPrefix="fg" bind:password bind:confirm bind:ok bind:first />
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="row">
        <button type="button" disabled={busy} onclick={finish}>Anuluj</button>
        <button type="submit" class="primary" disabled={busy || !ok}>{touching ? 'Dotknij klucza YubiKey…' : 'Ustaw hasło'}</button>
      </div>
    </form>
  {:else}
    <h2 id="fg-title">Dodaj YubiKey ponownie</h2>
    {#if warning}<p class="warn" role="alert">{warning}</p>{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="row">
      <button type="button" disabled={busy} onclick={finish}>Pomiń</button>
      <button type="button" class="primary" disabled={busy} onclick={addAgain}>{touching ? 'Dotknij klucza YubiKey…' : 'Dodaj YubiKey'}</button>
    </div>
  {/if}
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 32px)); padding: var(--space-6); color: var(--fg); box-sizing: border-box;
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  dialog[open] { display: flex; flex-direction: column; gap: var(--space-4); }
  h2 { margin: 0; font-size: var(--text-lg); font-weight: 600; }
  p { margin: 0; color: var(--fg-muted); overflow-wrap: anywhere; }
  .path { color: var(--fg); }
  form { display: flex; flex-direction: column; gap: var(--space-3); }
  .options { display: flex; flex-direction: column; gap: var(--space-2); }
  .opt { display: flex; align-items: center; gap: var(--space-3); width: 100%; height: auto; min-height: 56px; padding: var(--space-2) var(--space-4); text-align: left; background: transparent; }
  .opt small { display: block; margin-top: 2px; font-weight: 400; font-size: var(--text-help); color: var(--fg-muted); }
  .error { color: var(--danger); }
  .warn { padding: var(--space-2) var(--space-3); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); font-size: var(--text-help); }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
</style>
