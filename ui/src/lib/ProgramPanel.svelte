<script lang="ts">
  import { notifyPrefs, setNotifyPrefs, QUIET_CHOICES, type NotifyPrefs } from './notify';
  import { onDestroy, onMount } from 'svelte';
  import { ACTIONS, EVERYWHERE, actionLabel, comboOf, fixedKeys, shortcuts, shown, usable, type ActionId } from './shortcuts.svelte';
  import { t } from './i18n';
  import { language, type LangPref } from './language.svelte';
  import { gpu } from './gpu.svelte';
  import { pasting } from './pasting.svelte';
  import { update } from './update.svelte';
  import { api, type FileSettings, type GraphicsCard } from './api';

  /** Settings of this computer only (config.json, never in the hosts file). */
  let settings = $state<FileSettings | null>(null);
  let error = $state('');
  let busy = $state(false);

  let cards = $state<GraphicsCard[]>([]);
  let copied = $state<number | null>(null);
  async function copy(i: number, command: string) {
    try {
      await api.clipboardSet(command);
      copied = i;
    } catch (e) {
      error = String(e);
    }
  }

  onMount(async () => {
    // Beside the settings: the first look at GStreamer's plugins takes a while.
    api.rdpGraphicsCards().then((c) => (cards = c), (e) => (error = String(e)));
    try {
      settings = await api.fileSettings();
    } catch (e) {
      error = String(e);
    }
  });

  async function folder(kind: 'log' | 'download', clear: boolean) {
    if (!settings) return;
    error = '';
    busy = true;
    try {
      const now = await api.settingsFolder(kind, clear);
      if (kind === 'log') settings.logFolder = now;
      else settings.downloadFolder = now;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function confirmQuit(on: boolean) {
    if (!settings) return;
    error = '';
    try {
      await api.setConfirmQuit(on);
      settings.confirmQuit = on;
    } catch (e) {
      error = String(e);
    }
  }

  async function updateCheck(on: boolean) {
    if (!settings) return;
    error = '';
    try {
      await api.setUpdateCheck(on);
      settings.updateCheck = on;
      if (!on) update.version = null;
      update.check();
    } catch (e) {
      error = String(e);
    }
  }

  async function hostCheck(minutes: number) {
    if (!settings) return;
    error = '';
    try {
      await api.setHostCheck(minutes);
      settings.hostCheckMinutes = minutes;
    } catch (e) {
      error = String(e);
    }
  }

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

  let notify = $state(notifyPrefs());
  function setNotify(change: Partial<NotifyPrefs>) {
    notify = { ...notify, ...change };
    setNotifyPrefs(notify);
  }
</script>

{#snippet folderRow(kind: 'log' | 'download', name: string, path: string | null | undefined, none: string)}
  {const pick = $derived(t(path ? 'settings.change' : 'settings.choose'))}
  <div class="set-row">
    <span class="name">{name}<span class="sub">{path ?? (settings ? none : '')}</span></span>
    {#if path}<button type="button" disabled={busy} onclick={() => folder(kind, true)} aria-label="{t('settings.folder.unset')}: {name}">{t('settings.folder.unset')}</button>{/if}
    <button type="button" disabled={busy || !settings} onclick={() => folder(kind, false)} aria-label="{pick} {name}">{pick}</button>
  </div>
{/snippet}

<div class="cards">
  <section class="set">
    <h3>{t('settings.general')}<span class="also">{t('settings.general.about')}</span></h3>
    <div class="set-row">
      <label class="name" for="pp-lang">{t('settings.language')}</label>
      <select id="pp-lang" value={language.pref} onchange={(e) => language.set(e.currentTarget.value as LangPref)}>
        <option value="system">{t('settings.language.system')}</option>
        <option value="pl" lang="pl">Polski</option>
        <option value="en" lang="en">English</option>
      </select>
    </div>
    <div class="set-row">
      <label class="name" for="pp-quit">{t('settings.quit')}<span class="sub">{t('settings.quit.about')}</span></label>
      <select id="pp-quit" disabled={!settings} value={settings?.confirmQuit ?? true ? 'ask' : 'now'}
        onchange={(e) => confirmQuit(e.currentTarget.value === 'ask')}>
        <option value="ask">{t('settings.quit.ask')}</option>
        <option value="now">{t('settings.quit.now')}</option>
      </select>
    </div>
    <div class="set-row">
      <label class="name" for="pp-update">{t('settings.update')}<span class="sub">{t('settings.update.about')}</span></label>
      <select id="pp-update" disabled={!settings} value={settings?.updateCheck ? 'on' : 'off'}
        onchange={(e) => updateCheck(e.currentTarget.value === 'on')}>
        <option value="on">{t('settings.update.on')}</option>
        <option value="off">{t('settings.update.off')}</option>
      </select>
    </div>
    <div class="set-row">
      <label class="name" for="pp-paste">{t('settings.paste')}</label>
      <select id="pp-paste" value={pasting.ask ? 'ask' : 'now'} onchange={(e) => pasting.set(e.currentTarget.value === 'ask')}>
        <option value="ask">{t('settings.paste.ask')}</option>
        <option value="now">{t('settings.paste.now')}</option>
      </select>
    </div>
  </section>

  <section class="set">
    <h3>{t('settings.gpu.card')}</h3>
    <div class="set-row">
      <label class="name" for="pp-gpu">{t('settings.gpu')}</label>
      <select id="pp-gpu" value={gpu.on ? 'on' : 'off'} onchange={(e) => gpu.set(e.currentTarget.value === 'on')}>
        <option value="on">{t('settings.gpu.on')}</option>
        <option value="off">{t('settings.gpu.off')}</option>
      </select>
    </div>
    {#each cards as c, i (i)}
      <div class="set-row">
        <span class="name">{c.name}<span class="sub">{t('settings.gpu.plugin', { name: c.plugin })}: {t(c.present ? 'settings.gpu.present' : 'settings.gpu.missing')}</span></span>
      </div>
      {#if !c.present}
        <div class="set-row">
          <code>{c.command ?? c.package}</code>
          <button type="button" onclick={() => copy(i, c.command ?? c.package)} aria-label="{t('settings.gpu.copy')}: {c.name}">{t(copied === i ? 'settings.gpu.copied' : 'settings.gpu.copy')}</button>
        </div>
      {/if}
    {/each}
  </section>

  <section class="set">
    <h3>{t('settings.notify')}</h3>
    {#each ['ended', 'waiting', 'bell', 'quiet'] as const as kind (kind)}
      <div class="set-row">
        <label class="name" for="pp-notify-{kind}">{t(`settings.notify.${kind}`)}</label>
        <select id="pp-notify-{kind}" value={notify[kind] ? 'on' : 'off'} onchange={(e) => setNotify({ [kind]: e.currentTarget.value === 'on' })}>
          <option value="on">{t('settings.notify.on')}</option>
          <option value="off">{t('settings.notify.off')}</option>
        </select>
      </div>
    {/each}
    <div class="set-row">
      <label class="name" for="pp-notify-secs">{t('settings.notify.after')}</label>
      <select id="pp-notify-secs" value={String(notify.quietSecs)} onchange={(e) => setNotify({ quietSecs: Number(e.currentTarget.value) })}>
        {#each QUIET_CHOICES as secs (secs)}<option value={String(secs)}>{secs} s</option>{/each}
      </select>
    </div>
    <div class="set-row">
      <span class="name">{t('settings.notify.test')}</span>
      <button type="button" onclick={() => api.notifyTest().catch((e) => (error = String(e)))}>{t('settings.notify.send')}</button>
    </div>
  </section>

  <section class="set">
    <h3>{t('settings.folders')}</h3>
    {@render folderRow('log', t('settings.logs'), settings?.logFolder, t('settings.logs.none'))}
    {@render folderRow('download', t('settings.downloads'), settings?.downloadFolder, t('settings.downloads.none'))}
  </section>
  {#if error}<p class="error" role="alert">{error}</p>{/if}

  <section class="set">
    <h3>{t('settings.hostStatus')}</h3>
    <div class="set-row">
      <label class="name" for="pp-hosts">{t('settings.hostStatus.every')}</label>
      <select id="pp-hosts" disabled={!settings} value={String(settings?.hostCheckMinutes ?? 0)}
        onchange={(e) => hostCheck(Number(e.currentTarget.value))}>
        <option value="0">{t('settings.hostStatus.off')}</option>
        {#each [1, 5, 15] as m (m)}<option value={String(m)}>{m} min</option>{/each}
      </select>
    </div>
  </section>

  <section class="set">
    <h3>{t('settings.shortcuts')}</h3>
    <table>
      <thead><tr><th scope="col">{t('settings.shortcuts.action')}</th><th scope="col">{t('settings.shortcuts.keys')}</th><th scope="col"><span class="sr-only">{t('settings.shortcuts.changeCol')}</span></th></tr></thead>
      <tbody>
        {#each ACTIONS as a (a.id)}
          <tr class={{ recording: recording === a.id }}>
            <th scope="row">{name(a.id)}{#if EVERYWHERE.has(a.id)}<span class="also">{t('settings.shortcuts.inSession')}</span>{/if}</th>
            <td>
              {#if recording === a.id}<span class="wait">{t('settings.shortcuts.press')}</span>
              {:else if shortcuts.keys[a.id].length}{#each shortcuts.keys[a.id] as c, i (c)}{#if i}<span class="or">{t('settings.shortcuts.or')}</span>{/if}<kbd>{shown(c)}</kbd>{/each}
              {:else}<span class="none">{t('settings.shortcuts.none')}</span>{/if}
            </td>
            <td class="actions"><div class="acts">
              <button type="button" class="quiet" onclick={() => record(a.id)} aria-label={t('settings.shortcuts.changeOf', { action: name(a.id) })}>{t('settings.shortcuts.change')}</button>
              <button type="button" class={['quiet', { ghost: !shortcuts.keys[a.id].length }]} disabled={!shortcuts.keys[a.id].length} onclick={() => { shortcuts.set(a.id, null); note = t('settings.shortcuts.cleared', { action: name(a.id) }); }} aria-label={t('settings.shortcuts.removeOf', { action: name(a.id) })}>{t('settings.shortcuts.remove')}</button>
              <button type="button" class={['quiet', { ghost: shortcuts.isDefault(a.id) }]} disabled={shortcuts.isDefault(a.id)} onclick={() => { shortcuts.reset(a.id); note = t('settings.shortcuts.restored', { action: name(a.id) }); }} aria-label={t('settings.shortcuts.defaultOf', { action: name(a.id) })}>{t('settings.shortcuts.default')}</button>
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
            <tr><th scope="row">{what}</th><td><kbd>{keys}</kbd></td></tr>
          {/each}
        </tbody>
      </table>
    </section>
  {/each}
</div>

<style>
  table { width: 100%; border-collapse: collapse; }
  th, td { padding: var(--space-2) var(--space-4); text-align: left; border-top: 1px solid var(--line); vertical-align: middle; }
  thead th { font-size: var(--text-sm); color: var(--fg-muted); font-weight: 500; border-top: 0; }
  tbody th { font-weight: 400; }
  tr.recording { background: var(--selection); }
  kbd { font: 500 12px var(--font-ui); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 1px 8px; white-space: nowrap; }
  .or, .none, .wait { color: var(--fg-muted); font-size: var(--text-sm); margin: 0 var(--space-2); }
  .none, .wait { margin: 0; }
  .wait { color: var(--fg); font-weight: 600; }
  .acts { display: grid; grid-template-columns: repeat(3, auto); justify-content: end; gap: var(--space-1); }
  /* Same three slots in every row, so the buttons stay in their columns; an unused one is just not shown. */
  .ghost { visibility: hidden; }
  .actions button { padding: 0 var(--space-2); }
  code { flex: 1; min-width: 0; overflow-wrap: anywhere; user-select: all; }
  .status { margin: 0; padding: 0 var(--space-4); min-height: 1.4em; font-size: var(--text-help); }
  .foot { padding: var(--space-2) var(--space-4) var(--space-4); }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  .also { display: block; color: var(--fg-muted); font-size: var(--text-sm); font-weight: 400; }
</style>
