<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { api, type Addon, type AddonAction, type AddonData } from './api';
  import { reading, type AddonRun } from './addons';
  import { windowVisible } from './windowVisible.svelte';
  import { feed, inTurn, poll } from './addonFeed.svelte';
  import { slideIn } from './motion';
  import AddonAsk from './AddonAsk.svelte';
  import AddonText from './AddonText.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';
  import Tabs from './Tabs.svelte';
  import { language } from './language.svelte';
  import { t } from './i18n';

  /** An allowed addon's views (meters and a table) beside an SSH terminal, read only while on screen. */
  let { session, addons, active, locked, onterminal, onclose }: {
    session: number;
    /** Allowed ones; not empty. */
    addons: Addon[];
    active: boolean;
    locked: boolean;
    /** An action with a terminal of its own. */
    onterminal: (run: Omit<AddonRun, 'address'>) => void;
    onclose: () => void;
  } = $props();

  const addon = $derived(addons.find((a) => a.id === feed.chosen) ?? addons[0]);
  let picked = $state('');
  const view = $derived(addon.views.find((v) => v.id === picked) ?? addon.views[0]);
  const rowActions = $derived(addon.control ? view.actions.filter((a) => a.row) : []);
  const viewActions = $derived(addon.control ? view.actions.filter((a) => !a.row) : []);
  const prefix = $derived(`addon${session}`);
  const STATES = { ok: 'check', warn: 'alert', bad: 'x', off: 'square' } as const;

  let data = $state<{ of: string; got: AddonData } | null>(null);
  // Primitives: a reread list (a new object, the same addon) must not restart this.
  const id = $derived(addon.id);
  const viewId = $derived(view.id);
  const of = $derived(`${id}/${viewId}`);
  const shown = $derived(data && data.of === of ? data.got : null);
  /** The view cannot be read here: nothing of it is shown or run. */
  const blocked = $derived(shown?.requires || shown?.denied);
  let error = $state('');
  let actionError = $state('');
  let running = $state(false);
  interface Ask { addon: string; view: string; action: AddonAction; name: string | null; row: string | null }
  let ask = $state.raw<Ask | null>(null);
  let output = $state.raw<{ title: string; text: string } | null>(null);
  /** Raised to read at once. */
  let again = $state(0);
  const every = $derived(addon.interval);
  const paused = $derived(!active || locked || !windowVisible() || running);
  $effect(() => {
    void [again, every];
    const [a, v, key] = [id, viewId, of];
    if (paused) return;
    return untrack(() => poll(session, a, v, every, (got, failed) => {
      // A failed read keeps the last table beside its error.
      if (got) data = { of: key, got };
      error = failed;
    }));
  });
  // For the host bar: after a failure it gets nothing, never old numbers.
  $effect(() => {
    feed.panel[session] = { id, view: viewId, got: error ? null : shown };
  });
  onDestroy(() => delete feed.panel[session]);
  $effect(() => {
    void of;
    error = actionError = '';
    ask = output = null;
  });
  // A modal window would stay on top of the lock screen.
  $effect(() => { if (locked) ask = output = null; });

  const titled = (q: Ask) => (q.name === null ? q.action.label[language.lang] : t('addons.named', { action: q.action.label[language.lang], name: q.name }));
  const question = (q: Ask) => (q.name === null ? `${q.action.label[language.lang]}?` : t('addons.run', { action: q.action.label[language.lang], name: q.name }));
  const start = (action: AddonAction, row: { id: string; cells: string[] } | null) =>
    (ask = { addon: id, view: viewId, action, name: row ? (row.cells[0] ?? row.id) : null, row: row?.id ?? null });

  /** `params`: `null` is "no". */
  async function answer(params: string[] | null) {
    const q = ask;
    ask = null;
    if (!q || !params || locked) return;
    actionError = '';
    if (q.action.output === 'terminal') {
      onterminal({ session, id: q.addon, view: q.view, action: q.action.id, row: q.row, params, title: titled(q) });
      return;
    }
    running = true;
    try {
      const text = await inTurn(session, () => api.addonAction(session, q.addon, q.view, q.action.id, q.row, params));
      // Asked about another view, or the file was locked meanwhile: nothing pops up.
      if (text !== null && !locked && q.addon === id && q.view === viewId) output = { title: titled(q), text };
    } catch (e) {
      actionError = String(e);
    } finally {
      running = false;
    }
  }
</script>

<aside class="addons" aria-label={t('addons.button')} transition:slideIn>
  <div class="bar">
    {#if addons.length > 1}
      <select aria-label={t('addons.pick')} value={addon.id} onchange={(e) => feed.choose(e.currentTarget.value)}>
        {#each addons as a (a.id)}<option value={a.id}>{a.name?.[language.lang] ?? a.source}</option>{/each}
      </select>
    {:else}
      <span class="title"><bdi>{addon.name?.[language.lang] ?? addon.source}</bdi></span>
    {/if}
    <button type="button" class="icon" title={t('addons.refresh')} aria-label={t('addons.refresh')} disabled={running}
      onclick={() => again++}><Icon name="refresh" size={16} /></button>
    <button type="button" class="icon" title={t('addons.close')} aria-label={t('addons.close')} onclick={onclose}><Icon name="x" size={16} /></button>
  </div>
  {#if addon.views.length > 1}
    <Tabs tabs={addon.views.map((v) => ({ id: v.id, label: v.label[language.lang] }))} bind:active={() => viewId, (v) => (picked = v)} {prefix} label={t('addons.views')} />
  {/if}

  <div class="body" id="{prefix}-panel-{view.id}" role={addon.views.length > 1 ? 'tabpanel' : undefined}
    aria-labelledby={addon.views.length > 1 ? `${prefix}-tab-${view.id}` : undefined}>
    {#if !shown && !error}<p class="hint" role="status">{t('addons.loading')}</p>{/if}
    {#if shown?.requires}
      <p class="blocked" role="status"><Icon name="alert" size={16} /><span>{t('addons.requires', { what: shown.requires.join(', ') })}</span></p>
    {:else if shown?.denied}
      <p class="blocked" role="status"><Icon name="lock" size={16} /><span>{t('addons.denied')}</span></p>
    {:else if shown}
      {#if viewActions.length}
        <div class="acts top">
          {#each viewActions as a (a.id)}
            <button type="button" disabled={running} onclick={() => start(a, null)}>{a.label[language.lang]}</button>
          {/each}
        </div>
      {/if}
      {#each shown.meters as m (m.id)}
        {const label = $derived(view.meters.find((x) => x.id === m.id)?.label[language.lang] ?? m.id)}
        {const r = $derived(reading(m.value, m.max, m.unit))}
        <div class="meter">
          <div class="line"><span>{label}</span><span class="m">{r.text}</span></div>
          <progress max="100" value={r.percent} aria-label={label}></progress>
        </div>
      {/each}
      {#if view.columns.length}
        {#if shown.rows.length}
          <!-- The first column is the row's name; the others stand under it, so nothing scrolls sideways. -->
          <table>
            <thead class="unseen"><tr>{#each view.columns as c, i (i)}<th>{c[language.lang]}</th>{/each}{#if rowActions.length}<th>{t('addons.actions')}</th>{/if}</tr></thead>
            <tbody>
              {#each shown.rows as row (row.id)}
                <tr>
                  <!-- The name and the last column (the state) share the first line, the rest stands under them. -->
                  {#each row.cells as cell, i (i)}
                    <td class={[i ? 'm' : 'n', { end: i && i === row.cells.length - 1 }]} title={view.columns[i]?.[language.lang]}>
                      {#if !i && row.state}
                        <span class={['state', row.state]} title={t(`addons.state.${row.state}`)}><Icon name={STATES[row.state]} size={14} /><span class="unseen">{t(`addons.state.${row.state}`)}</span></span>
                      {/if}
                      <bdi>{cell}</bdi></td>
                  {/each}
                  {#if rowActions.length}
                    <td class="acts">
                      {#each rowActions as a (a.id)}
                        {const what = $derived(a.label[language.lang])}
                        <button type="button" class="quiet" disabled={running} aria-label={t('addons.named', { action: what, name: row.cells[0] ?? row.id })}
                          onclick={() => start(a, row)}>{what}</button>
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

  {#if (!blocked && actionError) || error}<p class="error msg" role="alert">{actionError || error}</p>{/if}

  {#if ask?.action.params.length}
    <AddonAsk title={question(ask)} text={ask.row === null ? '' : t('addons.id', { id: ask.row })} params={ask.action.params}
      ok={ask.action.label[language.lang]} onanswer={answer} />
  {:else if ask}
    <ConfirmDialog title={question(ask)} text={ask.row === null ? '' : t('addons.id', { id: ask.row })} ok={ask.action.label[language.lang]}
      onanswer={(yes) => answer(yes ? [] : null)} />
  {/if}
  <!-- A result that came while another tab was on screen waits for this one. -->
  {#if output && active}
    <AddonText title={output.title} text={output.text} onclose={() => (output = null)} />
  {/if}
</aside>

<style>
  .addons {
    flex: none; width: 340px; max-width: 60%; display: flex; flex-direction: column; min-height: 0;
    background: var(--surface); color: var(--fg); border-left: 1px solid var(--line); font-size: var(--text-help);
  }
  /* A narrow pane (`.slot`, Main.svelte): the panel lies over the terminal, which keeps its width.
     No z-index: the questions that come later in the pane stay on top. */
  @container (max-width: 700px) {
    .addons { position: absolute; inset: 0 0 0 auto; width: max(220px, 48%); max-width: 100%; border-left-color: var(--border); box-shadow: var(--shadow-pop); }
    /* Below the terminal's search box, which would cover the close button. */
    :global(.find) ~ .addons { top: 52px; border-top: 1px solid var(--line); }
  }
  /* A narrow panel: the tabs stay whole, without a sideways scrollbar. */
  .addons :global(.tabs) { flex-wrap: wrap; }
  .addons :global(.tabs button) { padding-inline: var(--space-2); }
  .bar { display: flex; align-items: center; gap: 2px; padding: var(--space-2); }
  .bar .icon { width: var(--control-h); height: var(--control-h); flex: none; }
  .title, select { flex: 1; min-width: 0; }
  .title { padding: 0 var(--space-2); font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  select { height: var(--control-h); }
  /* position: the visually hidden labels stay in this scroll box instead of stretching the page. */
  .body { position: relative; flex: 1; min-height: 0; overflow: auto; padding: var(--space-2) var(--space-3); }
  .meter { display: grid; gap: var(--space-1); padding: var(--space-2) 0; }
  .line { display: flex; justify-content: space-between; gap: var(--space-2); }
  .m { color: var(--fg-muted); font-size: var(--text-sm); font-variant-numeric: tabular-nums; }
  progress { width: 100%; height: 6px; accent-color: var(--accent); }
  table, tbody { display: block; }
  tr { display: grid; grid-template-columns: minmax(0, 1fr) fit-content(55%); column-gap: var(--space-2); align-items: baseline; padding: 6px 0; }
  /* Rows with buttons of their own are told apart by a line. */
  tr + tr:has(.acts) { border-top: 1px solid var(--line); }
  td { display: block; padding: 0; overflow-wrap: anywhere; }
  td { grid-column: 1 / -1; }
  .n { grid-area: 1 / 1; }
  .end { grid-area: 1 / 2; text-align: right; }
  .acts { display: flex; flex-wrap: wrap; gap: var(--space-1); margin-top: var(--space-1); }
  .top { margin: 0; padding-bottom: var(--space-2); }
  .blocked { display: flex; align-items: center; gap: var(--space-2); margin: var(--space-2) 0; overflow-wrap: anywhere; color: var(--warn); }
  .blocked :global(svg) { flex: none; }
  .state { display: inline-flex; vertical-align: -2px; margin-right: var(--space-1); }
  .state.ok { color: var(--ok); }
  .state.warn { color: var(--warn); }
  .state.bad { color: var(--danger); }
  .state.off { color: var(--fg-muted); }
  .msg { margin: 0; padding: var(--space-2) var(--space-3); white-space: pre-line; max-height: 30%; overflow: auto; overflow-wrap: anywhere; }
  .unseen { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
</style>
