<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { t } from './i18n';

  /** A name for a file or folder on the server. Sent as typed: spaces belong to a file name. */
  let { title, path, value, ok, onsave, onclose }: {
    title: string;
    /** Where it happens, in full. */
    path: string;
    value: string;
    ok: string;
    onsave: (name: string) => void;
    onclose: () => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let input: HTMLInputElement;
  let name = $state(untrack(() => value));
  onMount(() => {
    dialog.showModal();
    input.focus();
    input.select();
  });

  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (name) onsave(name);
  }
</script>

<dialog bind:this={dialog} aria-labelledby="name-title" aria-describedby="name-path" oncancel={(e) => { e.preventDefault(); onclose(); }}>
  <form onsubmit={submit}>
    <h2 id="name-title">{title}</h2>
    <code id="name-path">{path}</code>
    <label>{t('session.sftp.name')}
      <input bind:this={input} bind:value={name} required autocomplete="off" spellcheck="false" />
    </label>
    <div class="row">
      <button type="button" onclick={onclose}>{t('vault.cancel')}</button>
      <button type="submit" class="primary" disabled={!name}>{ok}</button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 32px)); padding: 20px; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  form, label { display: grid; gap: var(--space-2); }
  label { color: var(--fg-muted); font-weight: 400; }
  input { color: var(--fg); }
  form { gap: var(--space-3); grid-template-columns: minmax(0, 1fr); }
  h2 { margin: 0; font-size: var(--text-lg); }
  code { font: var(--text-sm) var(--font-mono); color: var(--fg-muted); overflow-wrap: anywhere; max-height: 30vh; overflow: auto; }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
</style>
