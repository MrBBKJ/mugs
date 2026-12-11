<script lang="ts">
  import { onMount } from 'svelte';
  import { t } from './i18n';

  /** Asks before something that cannot be undone. "Anuluj" has the focus, Esc cancels. */
  let { title, text = '', ok, onanswer }: {
    title: string;
    text?: string;
    /** The button that does it, e.g. "Usuń". */
    ok: string;
    onanswer: (yes: boolean) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let cancel: HTMLButtonElement;
  onMount(() => {
    dialog.showModal();
    cancel.focus();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="confirm-title" aria-describedby={text ? 'confirm-text' : undefined}
  oncancel={(e) => { e.preventDefault(); onanswer(false); }}>
  <h2 id="confirm-title">{title}</h2>
  {#if text}<p id="confirm-text">{text}</p>{/if}
  <div class="row">
    <button type="button" bind:this={cancel} onclick={() => onanswer(false)}>{t('vault.cancel')}</button>
    <button type="button" class="danger" onclick={() => onanswer(true)}>{ok}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 32px)); padding: 20px; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  h2 { margin: 0 0 var(--space-3); font-size: var(--text-lg); }
  p { margin: 0 0 var(--space-3); white-space: pre-line; }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
</style>
