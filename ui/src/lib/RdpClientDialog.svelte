<script lang="ts">
  import { onMount } from 'svelte';
  import { t } from './i18n';
  import type { RdpBackend } from './api';

  /** Asked once on Windows, when the hosts file's RDP defaults pick no client: the built-in one
   *  or Windows' own (mstsc) in a tab. `onanswer(null)` is "ask later" (Esc too). */
  let { onanswer }: { onanswer: (backend: RdpBackend | null) => void } = $props();

  const CHOICES = [
    ['builtin', 'main.rdpClient.builtin', 'main.rdpClient.builtin.about'],
    ['embedded', 'main.rdpClient.embedded', 'main.rdpClient.embedded.about'],
  ] as const;

  let picked = $state<RdpBackend>('builtin');
  let dialog: HTMLDialogElement;
  onMount(() => {
    dialog.showModal();
    dialog.querySelector<HTMLInputElement>('input:checked')?.focus();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="rdp-client-title" aria-describedby="rdp-client-text"
  oncancel={(e) => { e.preventDefault(); onanswer(null); }}>
  <form method="dialog" onsubmit={(e) => { e.preventDefault(); onanswer(picked); }}>
    <h2 id="rdp-client-title">{t('main.rdpClient.title')}</h2>
    <p id="rdp-client-text">{t('main.rdpClient.text')}</p>
    <div class="choices" role="radiogroup" aria-labelledby="rdp-client-title">
      {#each CHOICES as [value, label, about] (value)}
        <label class="choice">
          <input type="radio" name="rdp-client" bind:group={picked} {value} />
          <span><b>{t(label)}</b><small>{t(about)}</small></span>
        </label>
      {/each}
    </div>
    <p class="hint">{t('main.rdpClient.later.hint')}</p>
    <div class="row">
      <button type="button" onclick={() => onanswer(null)}>{t('main.rdpClient.later')}</button>
      <button type="submit" class="primary">{t('main.rdpClient.save')}</button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(480px, calc(100vw - 32px)); padding: 20px; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  h2 { margin: 0 0 var(--space-2); font-size: var(--text-lg); }
  p { margin: 0 0 var(--space-3); }
  .hint { color: var(--fg-muted); font-size: var(--text-sm); }
  .choices { display: grid; gap: var(--space-2); margin-bottom: var(--space-3); }
  .choice {
    display: grid; grid-template-columns: auto minmax(0, 1fr); gap: var(--space-2); align-items: start;
    padding: var(--space-3); border: 1px solid var(--line); border-radius: var(--radius-lg); cursor: pointer;
  }
  .choice:hover { border-color: var(--fg-muted); }
  .choice:has(input:checked) { border-color: var(--accent); background: var(--selection); }
  .choice input { margin: 2px 0 0; }
  .choice span { display: grid; gap: 2px; }
  .choice small { color: var(--fg-muted); font-size: var(--text-sm); }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
</style>
