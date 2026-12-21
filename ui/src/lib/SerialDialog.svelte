<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from './api';
  import { BAUDS, serialHost } from './localHost';
  import { t } from './i18n';

  /** Port and speed of a serial line (8 data bits, no parity, 1 stop bit). */
  let { onconnect, onclose }: { onconnect: (host: string) => void; onclose: () => void } = $props();

  const KEY = 'serialLast';
  let dialog: HTMLDialogElement;
  let ports = $state<string[]>([]);
  let port = $state('');
  let baud = $state(9600);

  onMount(() => {
    try {
      const last = JSON.parse(localStorage.getItem(KEY) ?? '{}');
      if (typeof last.port === 'string') port = last.port;
      if (BAUDS.includes(last.baud)) baud = last.baud;
    } catch {
      // nothing remembered
    }
    api.serialPorts().then((p) => { ports = p; port ||= p[0] ?? ''; }).catch(() => {});
    dialog.showModal();
  });

  function submit(e: SubmitEvent) {
    e.preventDefault();
    const name = port.trim();
    if (!name) return;
    try {
      localStorage.setItem(KEY, JSON.stringify({ port: name, baud }));
    } catch {
      // private window: not remembered
    }
    onconnect(serialHost(name, baud));
  }
</script>

<dialog bind:this={dialog} aria-labelledby="serial-title" oncancel={(e) => { e.preventDefault(); onclose(); }}>
  <form onsubmit={submit}>
    <h2 id="serial-title">{t('main.serial')}</h2>
    <label>{t('main.serial.port')}
      <input bind:value={port} list="serial-ports" required maxlength="200" autocomplete="off" spellcheck="false" />
      <datalist id="serial-ports">{#each ports as p (p)}<option value={p}></option>{/each}</datalist>
    </label>
    <label>{t('main.serial.speed')}
      <select bind:value={baud}>{#each BAUDS as b (b)}<option value={b}>{b}</option>{/each}</select>
    </label>
    <div class="row">
      <button type="button" onclick={onclose}>{t('vault.cancel')}</button>
      <button type="submit" class="primary">{t('main.connect')}</button>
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
