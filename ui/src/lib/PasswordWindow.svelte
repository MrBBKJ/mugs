<script lang="ts">
  import { onMount, type Snippet } from 'svelte';
  import NewPassword from './NewPassword.svelte';
  import { t } from './i18n';

  /** A small window asking for one or more passwords (never stored, cleared as soon as the call ends). */
  let { title, fields, ok, waiting = '', newPassword = false, newLabel = '', children, blocked = false, run, onclose }: {
    /** Above the password fields. */
    children?: Snippet;
    /** The button that does it stays off. */
    blocked?: boolean;
    /** The new password's label, when it is not a new master password. */
    newLabel?: string;
    title: string;
    fields: { label: string; autocomplete: 'current-password' | 'new-password'; }[];
    /** The button that does it. */
    ok: string;
    /** Shown instead of the buttons while `run` is working (e.g. "Dotknij klucza YubiKey…"). */
    waiting?: string;
    /** Adds a new password with its requirements and repeat; `run` gets it after the fields' values. */
    newPassword?: boolean;
    /** Throws the message to show; resolves when done. */
    run: (values: string[]) => Promise<void>;
    onclose: (done: boolean) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let values = $state<string[]>([]);
  let error = $state('');
  let busy = $state(false);
  let next = $state('');
  let repeat = $state('');
  let nextOk = $state(false);
  onMount(() => {
    values = fields.map(() => '');
    dialog.showModal();
    dialog.querySelector<HTMLInputElement>('input')?.focus();
  });

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    error = '';
    busy = true;
    try {
      await run(newPassword ? [...values, next] : [...values]);
      onclose(true);
    } catch (err) {
      error = String(err);
    } finally {
      values = fields.map(() => '');
      next = repeat = '';
      busy = false;
    }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="pw-title" oncancel={(e) => { e.preventDefault(); if (!busy) onclose(false); }}>
  <form onsubmit={submit}>
    <h2 id="pw-title">{title}</h2>
    {@render children?.()}
    {#each fields as f, i (i)}
      <label for="pw-{i}">{f.label}</label>
      <input id="pw-{i}" type="password" bind:value={values[i]} required autocomplete={f.autocomplete} disabled={busy} />
    {/each}
    {#if newPassword}<NewPassword idPrefix="pw-new" label={newLabel} bind:password={next} bind:confirm={repeat} bind:ok={nextOk} />{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="row">
      {#if busy && waiting}<span class="wait" role="status">{waiting}</span>{/if}
      <span class="spacer"></span>
      <button type="button" disabled={busy} onclick={() => onclose(false)}>{t('session.cancel')}</button>
      <button type="submit" class="primary" disabled={busy || blocked || (newPassword && !nextOk)}>{ok}</button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(400px, calc(100vw - 32px)); padding: var(--space-5); color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  form { display: grid; gap: var(--space-2); }
  h2 { margin: 0 0 var(--space-2); font-size: var(--text-lg); }
  input { height: var(--control-h); }
  .row { display: flex; align-items: center; gap: var(--space-2); margin-top: var(--space-3); }
  .row button { height: var(--control-h); }
  .wait { color: var(--fg-muted); }
</style>
