<script lang="ts">
  import { onMount } from 'svelte';
  import { MAX_NAME } from './workspaces';
  import { t } from './i18n';

  /** The name to save a working layout under. */
  let { onsave, onclose }: { onsave: (name: string) => void; onclose: () => void } = $props();

  let dialog: HTMLDialogElement;
  let name = $state('');
  onMount(() => dialog.showModal());

  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (name.trim()) onsave(name.trim());
  }
</script>

<dialog bind:this={dialog} aria-labelledby="workspace-title" oncancel={(e) => { e.preventDefault(); onclose(); }}>
  <form onsubmit={submit}>
    <h2 id="workspace-title">{t('main.workspace.saveTitle')}</h2>
    <label>{t('main.workspace.name')}
      <input bind:value={name} required maxlength={MAX_NAME} autocomplete="off" spellcheck="false" />
    </label>
    <div class="row">
      <button type="button" onclick={onclose}>{t('vault.cancel')}</button>
      <button type="submit" class="primary" disabled={!name.trim()}>{t('main.workspace.saveOk')}</button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(360px, calc(100vw - 32px)); padding: 20px; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  form, label { display: grid; gap: var(--space-2); }
  form { gap: var(--space-3); }
  h2 { margin: 0; font-size: var(--text-lg); }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
</style>
