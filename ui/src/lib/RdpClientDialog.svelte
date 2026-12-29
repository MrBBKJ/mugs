<script lang="ts">
  import { onMount } from 'svelte';
  import { t } from './i18n';
  import type { RdpBackend } from './api';

  /** Asked once on Windows, when the hosts file's RDP defaults pick no client: the built-in one
   *  or Windows' own (mstsc) in a tab. `onanswer(null)` is "ask later" (Esc too). */
  let { onanswer }: { onanswer: (backend: RdpBackend | null) => void } = $props();

  const CHOICES = [
    ['builtin', 'Mugs', 'main.rdpClient.builtin', 'main.rdpClient.builtin.about'],
    ['embedded', 'mstsc', 'main.rdpClient.embedded', 'main.rdpClient.embedded.about'],
  ] as const;

  let picked = $state<RdpBackend>('builtin');
  let dialog: HTMLDialogElement;
  onMount(() => {
    dialog.showModal();
    dialog.querySelector<HTMLInputElement>('input:checked')?.focus();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="rdp-client-title"
  oncancel={(e) => { e.preventDefault(); onanswer(null); }}>
  <form method="dialog" onsubmit={(e) => { e.preventDefault(); onanswer(picked); }}>
    <h2 id="rdp-client-title">{t('main.rdpClient.title')}</h2>
    <div class="choices" role="radiogroup" aria-labelledby="rdp-client-title">
      {#each CHOICES as [value, mark, label, about] (value)}
        <label class="choice">
          <input type="radio" name="rdp-client" bind:group={picked} {value} />
          <span class="thumb" aria-hidden="true">{mark}</span>
          <b>{t(label)}</b><small>{t(about)}</small>
        </label>
      {/each}
    </div>
    <div class="row">
      <button type="button" onclick={() => onanswer(null)}>{t('main.rdpClient.later')}</button>
      <button type="submit" class="primary">{t('main.rdpClient.save')}</button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(712px, calc(100vw - 32px)); padding: 20px; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  h2 { margin: 0 0 14px; font-size: var(--text-lg); font-weight: 600; }
  .choices { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: var(--space-3); margin-bottom: 14px; }
  .choice {
    position: relative; display: grid; gap: 6px; align-content: start; background: var(--bg);
    padding: var(--space-3); border: 1px solid var(--line); border-radius: var(--radius-lg); cursor: pointer;
  }
  .choice:hover { border-color: var(--fg-muted); }
  .choice:has(input:checked) { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .choice:has(input:focus-visible) { outline: 2px solid var(--accent); outline-offset: 3px; }
  /* The tile shows the choice; the radio stays for the keyboard and screen readers. */
  .choice input { position: absolute; opacity: 0; margin: 0; pointer-events: none; }
  .thumb { height: 70px; display: grid; place-items: center; border-radius: var(--radius); background: var(--muted); color: var(--logo-mug, var(--accent)); font-size: var(--text-lg); font-weight: 400; }
  .choice small { color: var(--fg-muted); font-size: var(--text-sm); }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
  .row button { height: 36px; padding: 0 14px; }
</style>
