<!-- Folders of this computer the built-in RDP client shares with one host. Every change is saved
     at once (not with the form): the backend keeps them in this computer's settings. -->
<script lang="ts">
  import { untrack } from 'svelte';
  import Icon from './Icon.svelte';
  import { api, type RdpFolder } from './api';
  import { t } from './i18n';

  /** `host`: `null` while it is not saved yet (there is nothing to attach folders to). */
  let { host, label }: { host: string | null; label: string } = $props();

  let list = $state<RdpFolder[]>([]);
  let busy = $state(false);
  let error = $state('');

  // One call at a time: a folder is named by its place in the list.
  async function run(call: () => Promise<RdpFolder[]>) {
    if (busy) return false;
    busy = true;
    error = '';
    try {
      list = await call();
    } catch (e) {
      error = String(e);
      return false;
    } finally {
      busy = false;
    }
    return true;
  }

  $effect(() => {
    const id = host;
    // Untracked: `run` reads `busy`, which must not load the list again.
    if (id) untrack(() => run(() => api.rdpFolders(id)));
  });

  async function setMode(select: HTMLSelectElement, i: number) {
    if (!(await run(() => api.rdpFolderSet(host!, i, select.value === 'write')))) select.value = list[i].write ? 'write' : 'read';
  }
</script>

<div class="folders" role="group" aria-label={label}>
  {#if list.length}
    <ul>
      {#each list as f, i (f.path)}
        <li>
          <span class="what"><bdi>{f.name}</bdi><code><bdi>{f.path}</bdi></code></span>
          <select aria-label={t('host.share.mode', { name: f.name })} value={f.write ? 'write' : 'read'} onchange={(e) => setMode(e.currentTarget, i)}>
            <option value="read">{t('host.share.read')}</option>
            <option value="write">{t('host.share.write')}</option>
          </select>
          <button type="button" class="icon" aria-label={t('host.share.remove', { name: f.name })} title={t('host.share.remove', { name: f.name })}
            onclick={() => run(() => api.rdpFolderRemove(host!, i))}><Icon name="x" size={16} /></button>
        </li>
      {/each}
    </ul>
  {/if}
  <button type="button" class="add" disabled={!host || list.length >= 8} title={host ? undefined : t('host.share.saveFirst')}
    onclick={() => run(() => api.rdpFolderAdd(host!, false))}><Icon name="plus" size={16} />{t('host.share.add')}</button>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
</div>

<style>
  .folders { display: grid; gap: var(--space-2); min-width: 0; }
  ul { list-style: none; margin: 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius); }
  li { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); padding: var(--space-1) var(--space-1) var(--space-1) var(--space-3); }
  li + li { border-top: 1px solid var(--border); }
  .what { flex: 1 1 14ch; display: grid; min-width: 0; overflow-wrap: anywhere; }
  code { font-family: var(--font-mono); font-size: var(--text-sm); color: var(--fg-muted); }
  select { width: auto; }
  select, button { height: var(--control-h); }
  .add { justify-self: start; display: inline-flex; align-items: center; gap: var(--space-2); }
  .error { margin: 0; color: var(--danger); font-size: var(--text-help); overflow-wrap: anywhere; }
</style>
