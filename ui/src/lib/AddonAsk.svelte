<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import type { AddonParam } from './api';
  import { PARAM } from './addons';
  import { language } from './language.svelte';
  import { t } from './i18n';

  /** An action's parameters; sending them is the yes to running it. */
  let { title, text = '', params, ok, onanswer }: {
    title: string;
    text?: string;
    params: AddonParam[];
    ok: string;
    /** In the order declared; `null`: cancelled. */
    onanswer: (values: string[] | null) => void;
  } = $props();

  let values = $state(untrack(() => params.map((p) => p.options?.[0] ?? p.default ?? '')));
  let dialog: HTMLDialogElement;
  onMount(() => {
    dialog.showModal();
    dialog.querySelector<HTMLElement>('input, select')?.focus();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="addon-ask-title" oncancel={(e) => { e.preventDefault(); onanswer(null); }}>
  <h2 id="addon-ask-title">{title}</h2>
  <form onsubmit={(e) => { e.preventDefault(); onanswer($state.snapshot(values)); }}>
    {#if text}<p class="hint">{text}</p>{/if}
    {#each params as p, i (p.id)}
      <label>{p.label[language.lang]}
        {#if p.options}
          <select bind:value={values[i]}>{#each p.options as o (o)}<option value={o}>{o}</option>{/each}</select>
        {:else}
          <input bind:value={values[i]} required pattern={PARAM} autocomplete="off" autocapitalize="off" spellcheck="false" />
        {/if}
      </label>
    {/each}
    <div class="row">
      <button type="button" onclick={() => onanswer(null)}>{t('addons.cancel')}</button>
      <button type="submit" class="primary">{ok}</button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 32px)); max-height: calc(100vh - 32px); padding: 20px; color: var(--fg); overflow: auto;
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  h2 { margin: 0 0 var(--space-3); font-size: var(--text-lg); overflow-wrap: anywhere; }
  form { display: grid; gap: var(--space-3); }
  p { margin: 0; }
  label { display: grid; gap: var(--space-1); }
  :is(input, select, button) { height: var(--control-h); }
  input:user-invalid { border-color: var(--danger); }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
</style>
