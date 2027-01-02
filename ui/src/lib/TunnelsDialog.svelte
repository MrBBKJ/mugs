<script lang="ts">
  import { onMount } from 'svelte';
  import { api, type Tunnel } from './api';
  import Icon from './Icon.svelte';
  import { t } from './i18n';

  /** The port forwarding of every open SSH session, each rule switched on or off. */
  let { onclose }: { onclose: () => void } = $props();

  const FLAGS = { local: '-L', remote: '-R', dynamic: '-D' };
  const key = (r: Tunnel) => `${r.session}:${r.rule}`;

  let dialog: HTMLDialogElement;
  /** `null`: not read yet. */
  let rows = $state<Tunnel[] | null>(null);
  let failed = $state('');
  /** A refused switch, kept at its row until that row is switched again. */
  const refused = $state<Record<string, string>>({});
  const busy = new Set<string>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** An answer asked for before the last switch is out of date. */
  let turn = 0;
  let gone = false;

  async function load() {
    clearTimeout(timer);
    if (gone) return;
    const mine = ++turn;
    try {
      const list = await api.tunnelsList();
      if (mine !== turn) return;
      rows = list;
      failed = '';
    } catch (e) {
      if (mine !== turn) return;
      failed = String(e);
    }
    timer = setTimeout(load, 2000);
  }

  async function toggle(r: Tunnel, box: HTMLInputElement) {
    const k = key(r);
    if (busy.has(k)) {
      box.checked = r.state === 'on';
      return;
    }
    busy.add(k);
    turn++;
    clearTimeout(timer);
    // A slow server must not stop the other rows from being read.
    timer = setTimeout(load, 2000);
    delete refused[k];
    try {
      await api.tunnelSet(r.session, r.rule, box.checked);
    } catch (e) {
      refused[k] = String(e);
    }
    busy.delete(k);
    await load();
    // The click moved the switch already: put it where the tunnel really is.
    box.checked = rows?.find((x) => key(x) === k)?.state === 'on';
  }

  onMount(() => {
    dialog.showModal();
    load();
    return () => {
      gone = true;
      turn++;
      clearTimeout(timer);
    };
  });
</script>

<dialog bind:this={dialog} aria-labelledby="tunnels-title" oncancel={(e) => { e.preventDefault(); onclose(); }}>
  <header>
    <h2 id="tunnels-title">{t('main.tunnels')}</h2>
    <button type="button" class="icon" title={t('main.close')} aria-label={t('main.close')} onclick={onclose}><Icon name="x" size={16} /></button>
  </header>
  {#if failed}<p class="error" role="alert">{failed}</p>{/if}
  {#if rows && !rows.length}
    <p class="none">{t('main.tunnels.none')}</p>
  {:else if rows}
    <ul>
      {#each rows as r (key(r))}
        {const why = $derived(refused[key(r)] ?? r.error)}
        <li>
          <div class="what">
            <div class="head">
              <span class="host">{r.host}</span>
              <code>{FLAGS[r.kind]}</code>
              <span class={['state', r.state]}>{t(`main.tunnels.${r.state}`)}</span>
            </div>
            <div class="way">{r.listen}{#if r.target}{' → '}{r.target}{/if}</div>
            {#if why}<p class="error" role="alert">{why}</p>{/if}
          </div>
          <input type="checkbox" role="switch" aria-label="{r.host} {FLAGS[r.kind]} {r.listen}" checked={r.state === 'on'}
            onchange={(e) => toggle(r, e.currentTarget)} />
        </li>
      {/each}
    </ul>
  {/if}
</dialog>

<style>
  dialog {
    width: min(640px, calc(100vw - 32px)); max-height: calc(100vh - 32px); padding: 0; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  dialog[open] { display: flex; flex-direction: column; }
  header { display: flex; align-items: center; justify-content: space-between; gap: var(--space-3); padding: var(--space-3) var(--space-4) var(--space-3) var(--space-5); border-bottom: 1px solid var(--line); }
  h2 { margin: 0; font-size: var(--text-lg); }
  ul { margin: 0; padding: 0; list-style: none; overflow: auto; min-height: 0; }
  li { display: flex; align-items: center; gap: var(--space-4); padding: var(--space-3) var(--space-5); }
  li + li { border-top: 1px solid var(--line); }
  .what { flex: 1; min-width: 0; display: grid; gap: var(--space-1); }
  .head { display: flex; flex-wrap: wrap; align-items: baseline; gap: var(--space-2); }
  .host { font-weight: 600; overflow-wrap: anywhere; min-width: 0; }
  code, .way { font-family: var(--font-mono); font-size: var(--text-sm); }
  .way { color: var(--fg-muted); overflow-wrap: anywhere; }
  .state { font-size: var(--text-sm); color: var(--fg-muted); }
  .state.on { color: var(--ok); }
  .state.error { color: var(--danger); }
  .error { overflow-wrap: anywhere; }
  dialog > .error { padding: var(--space-3) var(--space-5) 0; }
  .none { margin: 0; padding: var(--space-6) var(--space-5); text-align: center; color: var(--fg-muted); }
</style>
