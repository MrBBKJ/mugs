<script lang="ts">
  import { untrack } from 'svelte';
  import { api, type Addon, type AddonData } from './api';
  import { reading } from './addons';
  import { slideIn } from './motion';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';
  import { language } from './language.svelte';
  import { t } from './i18n';

  /** An allowed addon's meters and table beside an SSH terminal, read only while on screen. */
  let { session, addons, active, locked, onclose }: {
    session: number;
    /** Allowed ones; not empty. */
    addons: Addon[];
    active: boolean;
    locked: boolean;
    onclose: () => void;
  } = $props();

  function saved() {
    try {
      return localStorage.getItem('addon') ?? '';
    } catch {
      return '';
    }
  }
  let chosen = $state(saved());
  const addon = $derived(addons.find((a) => a.id === chosen) ?? addons[0]);
  function choose(id: string) {
    chosen = id;
    try {
      localStorage.setItem('addon', id);
    } catch {
      // No storage: the choice lasts while the panel is open.
    }
  }

  let data = $state<{ of: string; got: AddonData } | null>(null);
  const shown = $derived(data && data.of === addon.id ? data.got : null);
  let error = $state('');
  let actionError = $state('');
  let running = $state(false);
  let ask = $state<{ addon: string; action: string; title: string; name: string; row: string } | null>(null);
  let visible = $state(document.visibilityState === 'visible');
  /** Raised to read at once. */
  let again = $state(0);
  /** A read on its way: the next one waits for it (no two commands of ours at a time). */
  let inFlight: Promise<unknown> = Promise.resolve();

  // Primitives: a reread list (a new object, the same addon) must not restart this.
  const id = $derived(addon.id);
  const every = $derived(addon.interval);
  const paused = $derived(!active || locked || !visible || running);
  $effect(() => {
    void [again, every];
    const of = id;
    if (paused) return;
    let current = true;
    let timer: ReturnType<typeof setTimeout>;
    const read = async () => {
      await inFlight;
      if (!current) return;
      const call = api.addonView(session, of);
      inFlight = call.catch(() => {});
      try {
        const got = await call;
        if (!current) return;
        data = { of, got };
        error = '';
      } catch (e) {
        if (!current) return;
        error = String(e);
      }
      timer = setTimeout(read, every * 1000);
    };
    untrack(read);
    return () => { current = false; clearTimeout(timer); };
  });
  $effect(() => {
    void id;
    error = actionError = '';
    ask = null;
  });
  // A modal question would stay on top of the lock screen.
  $effect(() => { if (locked) ask = null; });

  async function answer(yes: boolean) {
    const q = ask;
    ask = null;
    if (!q || !yes || locked) return;
    actionError = '';
    running = true;
    try {
      await api.addonAction(session, q.addon, q.action, q.row);
    } catch (e) {
      actionError = String(e);
    } finally {
      running = false;
    }
  }
</script>

<svelte:document onvisibilitychange={() => (visible = document.visibilityState === 'visible')} />

<aside class="addons" aria-label={t('addons.button')} transition:slideIn>
  <div class="bar">
    {#if addons.length > 1}
      <select aria-label={t('addons.pick')} value={addon.id} onchange={(e) => choose(e.currentTarget.value)}>
        {#each addons as a (a.id)}<option value={a.id}>{a.name?.[language.lang] ?? a.source}</option>{/each}
      </select>
    {:else}
      <span class="title"><bdi>{addon.name?.[language.lang] ?? addon.source}</bdi></span>
    {/if}
    <button type="button" class="icon" title={t('addons.refresh')} aria-label={t('addons.refresh')} disabled={running}
      onclick={() => again++}><Icon name="refresh" size={16} /></button>
    <button type="button" class="icon" title={t('addons.close')} aria-label={t('addons.close')} onclick={onclose}><Icon name="x" size={16} /></button>
  </div>

  <div class="body">
    {#if !shown && !error}<p class="hint" role="status">{t('addons.loading')}</p>{/if}
    {#if shown}
      {#each shown.meters as m (m.id)}
        {const label = $derived(addon.meters.find((x) => x.id === m.id)?.label[language.lang] ?? m.id)}
        {const r = $derived(reading(m.value, m.max, m.unit))}
        <div class="meter">
          <div class="line"><span>{label}</span><span class="m">{r.text}</span></div>
          <progress max="100" value={r.percent} aria-label={label}></progress>
        </div>
      {/each}
      {#if addon.columns.length}
        {#if shown.rows.length}
          <!-- The first column is the row's name; the others stand under it, so nothing scrolls sideways. -->
          <table>
            <thead class="unseen"><tr>{#each addon.columns as c, i (i)}<th>{c[language.lang]}</th>{/each}{#if addon.control && addon.actions.length}<th>{t('addons.actions')}</th>{/if}</tr></thead>
            <tbody>
              {#each shown.rows as row (row.id)}
                <tr>
                  {#each row.cells as cell, i (i)}<td class={i ? 'm' : 'n'} title={addon.columns[i]?.[language.lang]}><bdi>{cell}</bdi></td>{/each}
                  {#if addon.control && addon.actions.length}
                    <td class="acts">
                      {#each addon.actions as a (a.id)}
                        {const what = $derived(a.label[language.lang])}
                        <button type="button" class="quiet" disabled={running} aria-label={t('addons.named', { action: what, name: row.cells[0] ?? row.id })}
                          onclick={() => (ask = { addon: addon.id, action: a.id, title: what, name: row.cells[0] ?? row.id, row: row.id })}>{what}</button>
                      {/each}
                    </td>
                  {/if}
                </tr>
              {/each}
            </tbody>
          </table>
        {:else}<p class="hint">{t('addons.empty')}</p>{/if}
        {#if shown.more}<p class="hint">{t('addons.more', { n: shown.rows.length })}</p>{/if}
      {/if}
    {/if}
  </div>

  {#if actionError || error}<p class="error msg" role="alert">{actionError || error}</p>{/if}

  {#if ask}
    <ConfirmDialog title={t('addons.run', { action: ask.title, name: ask.name })} text={t('addons.id', { id: ask.row })} ok={ask.title} onanswer={answer} />
  {/if}
</aside>

<style>
  .addons {
    flex: none; width: 340px; max-width: 60%; display: flex; flex-direction: column; min-height: 0;
    background: var(--surface); color: var(--fg); border-left: 1px solid var(--line); font-size: var(--text-help);
  }
  .bar { display: flex; align-items: center; gap: 2px; padding: var(--space-2); border-bottom: 1px solid var(--line); }
  .bar .icon { width: var(--control-h); height: var(--control-h); flex: none; }
  .title, select { flex: 1; min-width: 0; }
  .title { padding: 0 var(--space-2); font-weight: 500; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  select { height: var(--control-h); }
  .body { flex: 1; min-height: 0; overflow: auto; padding: var(--space-2) var(--space-3); }
  .meter { display: grid; gap: var(--space-1); padding: var(--space-2) 0; }
  .line { display: flex; justify-content: space-between; gap: var(--space-2); }
  .m { color: var(--fg-muted); font-size: var(--text-sm); font-variant-numeric: tabular-nums; }
  progress { width: 100%; height: 6px; accent-color: var(--accent); }
  table, tbody { display: block; }
  tr { display: grid; padding: var(--space-2) 0; }
  tr + tr { border-top: 1px solid var(--line); }
  td { display: block; padding: 0; overflow-wrap: anywhere; }
  .n { font-weight: 500; }
  .acts { display: flex; flex-wrap: wrap; gap: var(--space-1); margin-top: var(--space-1); }
  .msg { margin: 0; padding: var(--space-2) var(--space-3); white-space: pre-line; max-height: 30%; overflow: auto; overflow-wrap: anywhere; }
  .unseen { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
</style>
