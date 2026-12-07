<script lang="ts">
  import { onMount } from 'svelte';
  import { api, type KnownKey } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';

  /** `SHA256:k3Jx…9Qa`: enough to compare by eye; the whole one is in the tooltip and copied. */
  const short = (fp: string) => (fp.length > 24 ? `${fp.slice(0, 11)}…${fp.slice(-4)}` : fp);
  async function copy(fp: string) {
    error = done = '';
    try {
      await navigator.clipboard.writeText(fp);
      done = 'Skopiowano odcisk.';
    } catch {
      error = 'Nie udało się skopiować do schowka.';
    }
  }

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
      done = `Usunięto klucz ${k.host}.`;
    } catch (e) {
      error = String(e);
    }
    await load();
  }
</script>

<div class="cards">
  <div class="search"><Icon name="search" size={16} /><input type="search" bind:value={query} placeholder="Szukaj serwera" aria-label="Szukaj serwera" /></div>
  {#if keys && !keys.length}
    <p class="hint">Brak zapamiętanych kluczy.</p>
  {:else if keys && !shownKeys.length}
    <p class="hint">Nic nie pasuje.</p>
  {:else if keys}
    <table>
      <thead><tr><th>Serwer</th><th>Rodzaj</th><th>Odcisk</th><th><span class="sr-only">Akcje</span></th></tr></thead>
      <tbody>
        {#each shownKeys as k (`${k.kind}${k.line}`)}
          <tr>
            <td>{k.host}{#if k.name}<span class="name">({k.name})</span>{/if}</td>
            <td>{k.kind.toUpperCase()}{k.revoked ? ', odwołany' : ''}</td>
            <td class="fp" title={k.fingerprint ?? ''}>
              {#if k.fingerprint}
                {short(k.fingerprint)}
                <button type="button" class="icon" aria-label="Kopiuj pełny odcisk" title="Kopiuj pełny odcisk"
                  onclick={() => copy(k.fingerprint!)}><Icon name="copy" size={14} /></button>
              {:else}nieczytelny wpis{/if}
            </td>
            <td class="act"><button type="button" class="danger" onclick={() => (ask = k)}>Usuń…</button></td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if done}<p class="done" role="status">{done}</p>{/if}
</div>

{#if ask}
  <ConfirmDialog title="Usunąć zapamiętany klucz?" ok="Usuń klucz" onanswer={remove}
    text={`Serwer ${ask.host} (${ask.kind.toUpperCase()}).\nPrzy następnym połączeniu program zapyta, czy zaufać kluczowi, który pokaże serwer. Zrób to tylko wtedy, gdy wiesz, dlaczego klucz się zmienił: inaczej ktoś może podszywać się pod serwer.`} />
{/if}

<style>
  .hint { margin: 0; }
  .search { position: relative; display: flex; align-items: center; }
  .search :global(svg) { position: absolute; left: var(--space-3); color: var(--fg-muted); pointer-events: none; }
  .search input { width: 100%; height: var(--control-h); padding-left: 36px; }
  table { border-collapse: collapse; width: 100%; font-size: var(--text-sm); }
  th, td { text-align: left; padding: var(--space-2); border-bottom: 1px solid var(--border); vertical-align: middle; }
  th { color: var(--fg-muted); font-weight: 500; }
  .fp { font-family: var(--font-mono); white-space: nowrap; }
  .fp .icon { display: inline-grid; width: 24px; height: 24px; vertical-align: middle; }
  .act { text-align: right; }
  .act button { height: var(--control-h); }
  .name { margin-left: 0.4em; color: var(--fg-muted); }
  .done { margin: 0; color: var(--accent); }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
</style>
