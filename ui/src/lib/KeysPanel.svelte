<script lang="ts">
  import { onMount } from 'svelte';
  import { api, type KnownKey } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';
  import { t } from './i18n';

  async function copy(fp: string) {
    error = done = '';
    try {
      await navigator.clipboard.writeText(fp);
      done = t('settings.keys.copied');
    } catch {
      error = t('settings.keys.copyFailed');
    }
  }

  const kindLabel = (k: KnownKey) => (k.kind === 'proxmox' ? 'Proxmox' : k.kind.toUpperCase());

  let keys = $state<KnownKey[] | null>(null);
  let error = $state('');
  let done = $state('');
  let ask = $state<KnownKey | null>(null);
  let query = $state('');
  /** Servers matching the search (host, name from the tree, kind). */
  const shownKeys = $derived((keys ?? []).filter((k) => `${k.host} ${k.name ?? ''} ${k.kind}`.toLowerCase().includes(query.trim().toLowerCase())));

  async function load() {
    try {
      keys = await api.knownKeys();
    } catch (e) {
      error = String(e);
    }
  }
  onMount(load);

  async function remove(yes: boolean) {
    const k = ask;
    ask = null;
    if (!yes || !k) return;
    error = done = '';
    try {
      await api.removeKnownKey(k);
      done = t(k.kind === 'ca' ? 'settings.keys.caDeleted' : 'settings.keys.deleted', { host: k.host });
    } catch (e) {
      error = String(e);
    }
    await load();
  }

  let caPattern = $state('');
  let caKey = $state('');
  let caError = $state('');
  async function addCa(e: SubmitEvent) {
    e.preventDefault();
    error = done = caError = '';
    try {
      await api.hostCaAdd(caPattern.trim(), caKey.trim());
      done = t('settings.keys.caAdded', { host: caPattern.trim() });
      caPattern = caKey = '';
    } catch (err) {
      // The system's own question was cancelled: not an error.
      if (!/^(Anulowano|Cancelled)\.$/.test(String(err))) caError = String(err);
    }
    await load();
  }
</script>

<div class="cards">
  <div class="search"><Icon name="search" size={16} /><input type="search" bind:value={query} placeholder={t('settings.keys.search')} aria-label={t('settings.keys.search')} /></div>
  {#if keys && !keys.length}
    <p class="hint">{t('settings.keys.none')}</p>
  {:else if keys && !shownKeys.length}
    <p class="hint">{t('settings.keys.noMatch')}</p>
  {:else if keys}
    <table>
      <thead><tr><th>{t('settings.keys.server')}</th><th>{t('settings.keys.kind')}</th><th>{t('settings.keys.fingerprint')}</th><th><span class="sr-only">{t('settings.keys.actions')}</span></th></tr></thead>
      <tbody>
        {#each shownKeys as k (`${k.kind}${k.line}`)}
          <tr>
            <td>{k.host}{#if k.name}<span class="name">({k.name})</span>{/if}</td>
            <td>{kindLabel(k)}{k.revoked ? t('settings.keys.revoked') : ''}</td>
            <td class="fp">
              {#if k.fingerprint}
                {k.fingerprint}
                <button type="button" class="icon" aria-label={t('settings.keys.copy')} title={t('settings.keys.copy')}
                  onclick={() => copy(k.fingerprint!)}><Icon name="copy" size={14} /></button>
              {:else}{t('settings.keys.unreadable')}{/if}
            </td>
            <td class="act"><button type="button" class="danger" onclick={() => (ask = k)}>{t('settings.deleteAsk')}</button></td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
  <form class="ca" onsubmit={addCa} aria-labelledby="ca-title">
    <h3 id="ca-title">{t('settings.keys.ca')}</h3>
    <label for="f-ca-pattern">{t('settings.keys.caPattern')}</label>
    <input id="f-ca-pattern" bind:value={caPattern} required maxlength="255" spellcheck="false" autocomplete="off" />
    <label for="f-ca-key">{t('settings.keys.caKey')}</label>
    <input id="f-ca-key" class="key" bind:value={caKey} required maxlength="16384" spellcheck="false" autocomplete="off" placeholder="ssh-ed25519 AAAA…" />
    <button type="submit" disabled={!caPattern.trim() || !caKey.trim()}>{t('settings.keys.caAdd')}</button>
    {#if caError}<p class="error" role="alert">{caError}</p>{/if}
  </form>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if done}<p class="done" role="status">{done}</p>{/if}
</div>

{#if ask}
  {const ca = $derived(ask?.kind === 'ca')}
  <ConfirmDialog title={t(ca ? 'settings.keys.caAsk' : 'settings.keys.ask')} ok={t(ca ? 'settings.keys.caAskOk' : 'settings.keys.askOk')} onanswer={remove}
    text={t(ca ? 'settings.keys.caAskText' : 'settings.keys.askText', { host: ask.host, kind: kindLabel(ask) })} />
{/if}

<style>
  .hint { margin: 0; }
  .search { position: relative; display: flex; align-items: center; }
  .search :global(svg) { position: absolute; left: var(--space-3); color: var(--fg-muted); pointer-events: none; }
  .search input { width: 100%; height: var(--control-h); padding-left: 36px; }
  table { border-collapse: collapse; width: 100%; font-size: var(--text-sm); }
  th, td { text-align: left; padding: var(--space-2); border-bottom: 1px solid var(--border); vertical-align: middle; }
  th { color: var(--fg-muted); font-weight: 500; }
  .fp { font-family: var(--font-mono); overflow-wrap: anywhere; }
  .fp .icon { display: inline-grid; width: 24px; height: 24px; vertical-align: middle; }
  .act { text-align: right; }
  .act button { height: var(--control-h); }
  .name { margin-left: 0.4em; color: var(--fg-muted); }
  .ca { display: grid; grid-template-columns: minmax(140px, max-content) minmax(0, 1fr); gap: var(--space-2) var(--space-4); align-items: center; margin-top: var(--space-4); }
  .ca h3 { grid-column: 1 / -1; margin: 0; font-size: var(--text-md); font-weight: 500; }
  .ca input { height: var(--control-h); min-width: 0; }
  .ca .key { font-family: var(--font-mono); }
  .ca button { grid-column: 2; justify-self: start; height: var(--control-h); }
  .ca .error { grid-column: 1 / -1; margin: 0; }
  .done { margin: 0; color: var(--accent); }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
</style>
