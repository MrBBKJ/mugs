<script lang="ts">
  import { onDestroy } from 'svelte';
  import { ACTIONS, EVERYWHERE, actionLabel, comboOf, fixedKeys, shortcuts, shown, usable, type ActionId } from './shortcuts.svelte';
  import Icon from './Icon.svelte';
  import { t } from './i18n';

  /** The action waiting for its new keys (the next combination pressed). */
  let recording = $state<ActionId | null>(null);
  let note = $state('');
  const name = actionLabel;

  function record(id: ActionId) {
    recording = id;
    note = t('settings.shortcuts.pressNew');
  }

  // Before anything else in the window (the program's own shortcuts, the dialog's Esc).
  function capture(e: KeyboardEvent) {
    if (!recording) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (e.key === 'Escape' && !e.ctrlKey && !e.altKey) {
      recording = null;
      note = '';
      return;
    }
    const c = comboOf(e);
    if (!c) return;
    const bad = usable(c);
    if (bad) {
      note = t('settings.shortcuts.pressOther', { keys: shown(c), why: bad });
      return;
    }
    const id = recording;
    const other = shortcuts.usedBy(c);
    if (other && other !== id) {
      shortcuts.keys[other] = shortcuts.keys[other].filter((k) => k !== c);
      shortcuts.set(other, shortcuts.keys[other][0] ?? null);
    }
    shortcuts.set(id, c);
    recording = null;
    note = other && other !== id
      ? t('settings.shortcuts.taken', { action: name(id), keys: shown(c), other: name(other) })
      : t('settings.shortcuts.set', { action: name(id), keys: shown(c) });
  }
  window.addEventListener('keydown', capture, true);
  onDestroy(() => window.removeEventListener('keydown', capture, true));
</script>

<div class="cards">
  <section class="set">
    <h3>{t('settings.shortcuts')}</h3>
    <table>
      <thead class="sr-only"><tr><th scope="col">{t('settings.shortcuts.action')}</th><th scope="col">{t('settings.shortcuts.keys')}</th><th scope="col"><span class="sr-only">{t('settings.shortcuts.changeCol')}</span></th></tr></thead>
      <tbody>
        {#each ACTIONS as a (a.id)}
          <tr class={{ recording: recording === a.id }}>
            <th scope="row"><div class="nm"><span class="cut" title={name(a.id)}>{name(a.id)}</span>{#if EVERYWHERE.has(a.id)}<span class="also" title={t('settings.shortcuts.inSession')}><Icon name="terminal" size={14} /><span class="sr-only">{t('settings.shortcuts.inSession')}</span></span>{/if}</div></th>
            <td>
              {#if recording === a.id}<span class="wait">{t('settings.shortcuts.press')}</span>
              {:else if shortcuts.keys[a.id].length}{#each shortcuts.keys[a.id] as c, i (c)}{#if i}<span class="or">{t('settings.shortcuts.or')}</span>{/if}<kbd>{shown(c)}</kbd>{/each}
              {:else}<span class="none">{t('settings.shortcuts.none')}</span>{/if}
            </td>
            <td class="actions"><div class="acts">
              <button type="button" class="quiet" onclick={() => record(a.id)} aria-label={t('settings.shortcuts.changeOf', { action: name(a.id) })}>{t('settings.shortcuts.change')}</button>
              <button type="button" class={['quiet', { ghost: !shortcuts.keys[a.id].length }]} disabled={!shortcuts.keys[a.id].length} onclick={() => { shortcuts.set(a.id, null); note = t('settings.shortcuts.cleared', { action: name(a.id) }); }} aria-label={t('settings.shortcuts.removeOf', { action: name(a.id) })}>{t('settings.shortcuts.remove')}</button>
              {#if !shortcuts.isDefault(a.id)}
                <button type="button" class="quiet reset" onclick={() => { shortcuts.reset(a.id); note = t('settings.shortcuts.restored', { action: name(a.id) }); }} aria-label={t('settings.shortcuts.defaultOf', { action: name(a.id) })}>{t('settings.shortcuts.default')}</button>
              {/if}
            </div></td>
          </tr>
        {/each}
      </tbody>
    </table>
    <p class="status" role="status">{note}</p>
    <div class="foot"><button type="button" onclick={() => { shortcuts.reset(); note = t('settings.shortcuts.resetAllDone'); }}>{t('settings.shortcuts.resetAll')}</button></div>
  </section>

  {#each fixedKeys() as g (g.where)}
    <section class="set">
      <h3>{g.where}</h3>
      <table>
        <tbody>
          {#each g.items as [keys, what] (keys)}
            <tr><th scope="row"><div class="nm"><span class="cut" title={what}>{what}</span></div></th><td><kbd>{keys}</kbd></td></tr>
          {/each}
        </tbody>
      </table>
    </section>
  {/each}
</div>

<style>
  /* The one column may be narrower than a long name (which is then cut). */
  .cards { grid-template-columns: minmax(0, 1fr); }
  table, tbody { display: block; }
  /* Each row its own line, not shared columns: the name takes what this row's keys and buttons leave. */
  tr { display: flex; align-items: center; gap: var(--space-2); min-height: 37px; padding: 0 var(--space-3) 0 var(--space-4); border-top: 1px solid var(--line); }
  th, td { padding: 0; text-align: left; white-space: nowrap; }
  th { flex: 1; min-width: 0; font-weight: 400; }
  tr.recording { background: var(--selection); }
  kbd { font: 500 12px var(--font-ui); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 1px 8px; white-space: nowrap; }
  .or, .none, .wait { color: var(--fg-muted); font-size: var(--text-sm); margin: 0 var(--space-1); }
  .none, .wait { margin: 0; }
  .wait { color: var(--fg); font-weight: 600; }
  .nm { display: flex; align-items: center; gap: var(--space-2); }
  .cut { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* "Default" stands first, so change and remove stay in their columns; in the code it is last,
     so the settings search still focuses "change". */
  .acts { display: flex; }
  .reset { order: -1; }
  .ghost { visibility: hidden; }
  .actions button { padding: 0 var(--space-1); color: var(--accent); }
  .status { margin: 0; padding: 0 var(--space-4); min-height: 1.4em; font-size: var(--text-help); border-top: 1px solid var(--line); }
  .foot { padding: var(--space-2) var(--space-4) var(--space-4); }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  .also { position: relative; flex: none; display: flex; color: var(--fg-muted); }
</style>
