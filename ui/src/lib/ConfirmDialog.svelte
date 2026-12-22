<script lang="ts">
  import { onMount } from 'svelte';
  import { t } from './i18n';

  /** Asks before something that cannot be undone. "Anuluj" has the focus, Esc cancels. */
  let { title, text = '', code = '', remember = '', ok, onanswer }: {
    title: string;
    text?: string;
    /** The button that does it, e.g. "Usuń". */
    ok: string;
    /** Shown as it is, in the terminal's font (a preview). */
    code?: string;
    /** The label of a box to tick ("do not ask again"); its state comes with the answer. */
    remember?: string;
    onanswer: (yes: boolean, remembered: boolean) => void;
  } = $props();

  let remembered = $state(false);
  let dialog: HTMLDialogElement;
  let cancel: HTMLButtonElement;
  onMount(() => {
    dialog.showModal();
    cancel.focus();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="confirm-title" aria-describedby={text || code ? 'confirm-text' : undefined}
  oncancel={(e) => { e.preventDefault(); onanswer(false, false); }}>
  <h2 id="confirm-title">{title}</h2>
  <div id="confirm-text">
    {#if text}<p>{text}</p>{/if}
    {#if code}<pre>{code}</pre>{/if}
  </div>
  {#if remember}<label class="remember"><input type="checkbox" bind:checked={remembered} />{remember}</label>{/if}
  <div class="row">
    <button type="button" bind:this={cancel} onclick={() => onanswer(false, false)}>{t('vault.cancel')}</button>
    <button type="button" class="danger" onclick={() => onanswer(true, remembered)}>{ok}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 32px)); padding: 20px; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  h2 { margin: 0 0 var(--space-3); font-size: var(--text-lg); }
  p { margin: 0 0 var(--space-3); white-space: pre-line; }
  pre {
    margin: 0 0 var(--space-3); padding: var(--space-2) var(--space-3); max-height: 40vh; overflow: auto;
    font: var(--text-sm) var(--font-mono); white-space: pre-wrap; overflow-wrap: anywhere;
    background: var(--term-bg); color: var(--term-fg); border: 1px solid var(--line); border-radius: var(--radius);
  }
  .remember { display: flex; align-items: center; gap: var(--space-2); margin: 0 0 var(--space-3); min-height: var(--control-h); }
  .remember input { width: 16px; height: 16px; margin: 0; accent-color: var(--accent); }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
</style>
