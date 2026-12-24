<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from './api';
  import { t } from './i18n';

  /** What an action answered: the server's words, as plain text only. */
  let { title, text, onclose }: { title: string; text: string; onclose: () => void } = $props();

  let dialog: HTMLDialogElement;
  let close: HTMLButtonElement;
  let error = $state('');
  onMount(() => {
    dialog.showModal();
    close.focus();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="addon-text-title" oncancel={(e) => { e.preventDefault(); onclose(); }}>
  <h2 id="addon-text-title">{title}</h2>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (scrolled with the keyboard) -->
  <pre tabindex="0" role="region" aria-labelledby="addon-text-title">{text}</pre>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <div class="row">
    <button type="button" onclick={() => api.clipboardSet(text).catch((e) => (error = String(e)))}>{t('addons.copy')}</button>
    <button type="button" bind:this={close} onclick={onclose}>{t('addons.closeText')}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(800px, calc(100vw - 32px)); max-height: calc(100vh - 32px); padding: 20px; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  h2 { margin: 0 0 var(--space-3); font-size: var(--text-lg); overflow-wrap: anywhere; }
  pre {
    margin: 0 0 var(--space-3); padding: var(--space-2) var(--space-3); max-height: 60vh; overflow: auto;
    font: var(--text-sm) var(--font-mono); white-space: pre-wrap; overflow-wrap: anywhere;
    background: var(--term-bg); color: var(--term-fg); border: 1px solid var(--line); border-radius: var(--radius);
  }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
  .row button { height: var(--control-h); }
</style>
