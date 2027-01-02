<script lang="ts">
  import { notifyPrefs, setNotifyPrefs, QUIET_CHOICES, type NotifyPrefs } from './notify';
  import { onMount } from 'svelte';
  import { t } from './i18n';
  import { language, type LangPref } from './language.svelte';
  import { gpu } from './gpu.svelte';
  import { chrome } from './chrome.svelte';
  import { pasting } from './pasting.svelte';
  import { MAC } from './combo';
  import { api, type FileSettings, type GraphicsCard } from './api';

  /** Settings of this computer only (config.json, never in the hosts file). */
  let settings = $state<FileSettings | null>(null);
  /** An error, shown under the section it belongs to. */
  type Section = 'general' | 'rdp' | 'notify' | 'status' | 'folders';
  let errors = $state<Partial<Record<Section, string>>>({});
  let busy = $state(false);

  let cards = $state<GraphicsCard[]>([]);
  let copied = $state<number | null>(null);
  async function copy(i: number, command: string) {
    try {
      await api.clipboardSet(command);
      copied = i;
    } catch (e) {
      errors.rdp = String(e);
    }
  }

  onMount(async () => {
    // Beside the settings: the first look at GStreamer's plugins takes a while.
    api.rdpGraphicsCards().then((c) => (cards = c), (e) => (errors.rdp = String(e)));
    try {
      settings = await api.fileSettings();
    } catch (e) {
      errors.general = String(e);
    }
  });

  /** config.json only, never the hosts file: a synced, untrusted file must not switch on automatic download. */
  async function setFiles(patch: Partial<Pick<FileSettings, 'rdpFilesClipboard' | 'rdpMaxFileGb' | 'rdpMaxTotalGb'>>) {
    if (!settings) return false;
    errors.rdp = '';
    // Taken over before the call: a second change made meanwhile sends this one too.
    const before = Object.fromEntries(Object.keys(patch).map((k) => [k, settings![k as keyof typeof patch]]));
    Object.assign(settings, patch);
    try {
      await api.setRdpFiles(settings.rdpFilesClipboard, settings.rdpMaxFileGb, settings.rdpMaxTotalGb);
      return true;
    } catch (e) {
      Object.assign(settings, before);
      errors.rdp = String(e);
      return false;
    }
  }
  // Svelte does not set an input to the value it already holds, so a refused one is put back by hand.
  async function filesMode(el: HTMLSelectElement) {
    if (!(await setFiles({ rdpFilesClipboard: el.value === 'clip' }))) el.value = settings?.rdpFilesClipboard ? 'clip' : 'ask';
  }
  async function filesLimit(el: HTMLInputElement, key: 'rdpMaxFileGb' | 'rdpMaxTotalGb') {
    const v = el.valueAsNumber;
    const ok = Number.isInteger(v) ? await setFiles({ [key]: v }) : ((errors.rdp = t('host.files.limits')), false);
    if (!ok && settings) el.value = String(settings[key]);
  }

  async function folder(kind: 'log' | 'download', clear: boolean) {
    if (!settings) return;
    errors.folders = '';
    busy = true;
    try {
      const now = await api.settingsFolder(kind, clear);
      if (kind === 'log') settings.logFolder = now;
      else settings.downloadFolder = now;
    } catch (e) {
      errors.folders = String(e);
    } finally {
      busy = false;
    }
  }

  async function systemTitlebar(el: HTMLInputElement) {
    const on = el.checked;
    errors.general = '';
    try {
      await api.setSystemTitlebar(on);
      chrome.systemTitlebar = on;
    } catch (e) {
      el.checked = chrome.systemTitlebar;
      errors.general = String(e);
    }
  }

  async function confirmQuit(el: HTMLInputElement) {
    if (!settings) return;
    const on = el.checked;
    errors.general = '';
    try {
      await api.setConfirmQuit(on);
      settings.confirmQuit = on;
    } catch (e) {
      el.checked = settings.confirmQuit;
      errors.general = String(e);
    }
  }

  async function hostCheck(minutes: number) {
    if (!settings) return;
    errors.status = '';
    try {
      await api.setHostCheck(minutes);
      settings.hostCheckMinutes = minutes;
    } catch (e) {
      errors.status = String(e);
    }
  }

  let notify = $state(notifyPrefs());
  function setNotify(change: Partial<NotifyPrefs>) {
    notify = { ...notify, ...change };
    setNotifyPrefs(notify);
  }
</script>

{#snippet folderRow(kind: 'log' | 'download', name: string, path: string | null | undefined, none: string)}
  {const pick = $derived(t(path ? 'settings.change' : 'settings.choose'))}
  <div class="set-row">
    <span class="name keep">{name}</span>
    <span class="path" title={path}>{path ?? (settings ? none : '')}</span>
    {#if path}<button type="button" disabled={busy} onclick={() => folder(kind, true)} aria-label="{t('settings.folder.unset')}: {name}">{t('settings.folder.unset')}</button>{/if}
    <button type="button" disabled={busy || !settings} onclick={() => folder(kind, false)} aria-label="{pick} {name}">{pick}</button>
  </div>
{/snippet}

{#snippet failed(s: Section)}
  {#if errors[s]}<p class="error" role="alert">{errors[s]}</p>{/if}
{/snippet}

<div class="cards">
  <section class="set">
    <h3>{t('settings.general')}</h3>
    <div class="set-row">
      <label class="name" for="pp-lang">{t('settings.language')}</label>
      <select id="pp-lang" value={language.pref} onchange={(e) => language.set(e.currentTarget.value as LangPref)}>
        <option value="system">{t('settings.language.system')}</option>
        <option value="pl" lang="pl">Polski</option>
        <option value="en" lang="en">English</option>
      </select>
    </div>
    <div class="set-row">
      <label class="name" for="pp-hosts-on">{t('settings.hostStatus.on')}</label>
      <input id="pp-hosts-on" type="checkbox" role="switch" disabled={!settings} checked={!!settings?.hostCheckMinutes}
        onchange={async (e) => { const el = e.currentTarget; await hostCheck(el.checked ? 5 : 0); el.checked = !!settings?.hostCheckMinutes; }} />
    </div>
    {#if settings?.hostCheckMinutes}
      <div class="set-row">
        <label class="name" for="pp-hosts">{t('settings.hostStatus.every')}</label>
        <select id="pp-hosts" value={String(settings.hostCheckMinutes)} onchange={(e) => hostCheck(Number(e.currentTarget.value))}>
          {#each [1, 5, 15] as m (m)}<option value={String(m)}>{m} min</option>{/each}
        </select>
      </div>
    {/if}
    {@render failed('status')}
    <div class="set-row">
      <label class="name" for="pp-quit">{t('settings.quit')}</label>
      <input id="pp-quit" type="checkbox" role="switch" disabled={!settings} checked={settings?.confirmQuit ?? true}
        onchange={(e) => confirmQuit(e.currentTarget)} />
    </div>
    {#if chrome.os === 'linux'}
      <div class="set-row">
        <label class="name" for="pp-titlebar">{t('settings.systemTitlebar')}
          {#if chrome.systemTitlebar === chrome.custom}<span class="sub">{t('settings.afterRestart')}</span>{/if}</label>
        <input id="pp-titlebar" type="checkbox" role="switch" checked={chrome.systemTitlebar} onchange={(e) => systemTitlebar(e.currentTarget)} />
      </div>
    {/if}
    {@render failed('general')}
  </section>

  <section class="set">
    <h3>{t('settings.notify')}</h3>
    {#each ['ended', 'waiting', 'bell', 'quiet'] as const as kind (kind)}
      <div class="set-row">
        <label class="name" for="pp-notify-{kind}">{t(`settings.notify.${kind}`)}</label>
        <input id="pp-notify-{kind}" type="checkbox" role="switch" checked={notify[kind]} onchange={(e) => setNotify({ [kind]: e.currentTarget.checked })} />
      </div>
    {/each}
    <div class="set-row">
      <label class="name" for="pp-notify-secs">{t('settings.notify.after')}</label>
      <select id="pp-notify-secs" disabled={!notify.quiet} value={String(notify.quietSecs)} onchange={(e) => setNotify({ quietSecs: Number(e.currentTarget.value) })}>
        {#each QUIET_CHOICES as secs (secs)}<option value={String(secs)}>{secs} s</option>{/each}
      </select>
    </div>
    <div class="set-row">
      <span class="name">{t('settings.notify.test')}</span>
      <button type="button" onclick={() => api.notifyTest().catch((e) => (errors.notify = String(e)))}>{t('settings.notify.send')}</button>
    </div>
    {@render failed('notify')}
  </section>

  <section class="set">
    <h3>Terminal</h3>
    <div class="set-row">
      <label class="name" for="pp-paste">{t('settings.paste')}</label>
      <input id="pp-paste" type="checkbox" role="switch" checked={pasting.ask} onchange={(e) => pasting.set(e.currentTarget.checked)} />
    </div>
    <div class="set-row">
      <label class="name" for="pp-gpu">{t('settings.gpu')}</label>
      <input id="pp-gpu" type="checkbox" role="switch" checked={gpu.on} onchange={(e) => gpu.set(e.currentTarget.checked)} />
    </div>
  </section>

  <section class="set">
    <h3>RDP</h3>
    <div class="set-row">
      <label class="name" for="pp-rdp-files">{t('host.files')}</label>
      <select id="pp-rdp-files" title={settings?.rdpFilesClipboard ? t('host.files.auto') : undefined} disabled={!settings} value={settings?.rdpFilesClipboard ? 'clip' : 'ask'} onchange={(e) => filesMode(e.currentTarget)}>
        <option value="ask">{t('host.files.ask')}</option>
        <option value="clip">{t('host.files.clip', { keys: MAC ? '⌘V' : 'Ctrl V' })}</option>
      </select>
    </div>
    <div class="set-row">
      <label class="name" for="pp-rdp-max-file">{t('host.files.maxFile')}</label>
      <input id="pp-rdp-max-file" type="number" required min="1" max="64" step="1" disabled={!settings} value={settings?.rdpMaxFileGb ?? 4}
        onchange={(e) => filesLimit(e.currentTarget, 'rdpMaxFileGb')} />
    </div>
    <div class="set-row">
      <label class="name" for="pp-rdp-max-total">{t('host.files.maxTotal')}</label>
      <input id="pp-rdp-max-total" type="number" required min="1" max="256" step="1" disabled={!settings} value={settings?.rdpMaxTotalGb ?? 16}
        onchange={(e) => filesLimit(e.currentTarget, 'rdpMaxTotalGb')} />
    </div>
    {#each cards as c, i (i)}
      <div class="set-row">
        <span class="name">{c.name}</span>
        <span class="value">{t('settings.gpu.plugin', { name: c.plugin })}: {t(c.present ? 'settings.gpu.present' : 'settings.gpu.missing')}</span>
      </div>
      {#if !c.present}
        <div class="set-row">
          <code>{c.command ?? c.package}</code>
          <button type="button" onclick={() => copy(i, c.command ?? c.package)} aria-label="{t('settings.gpu.copy')}: {c.name}">{t(copied === i ? 'settings.gpu.copied' : 'settings.gpu.copy')}</button>
        </div>
      {/if}
    {/each}
    {@render failed('rdp')}
  </section>

  <section class="set">
    <h3>{t('settings.folders')}</h3>
    {@render folderRow('log', t('settings.logs'), settings?.logFolder, t('settings.logs.none'))}
    {@render folderRow('download', t('settings.downloads'), settings?.downloadFolder, t('settings.downloads.none'))}
    {@render failed('folders')}
  </section>
</div>

<style>
  /* One line per setting: the name keeps its width, the control or the path gives way. */
  .set-row > label.name, .keep { flex: 1 0 auto; }
  /* The one column may be narrower than a long path (which is then cut). */
  .cards { grid-template-columns: minmax(0, 1fr); }
  button { flex: none; }
  code { flex: 1; min-width: 0; overflow-wrap: anywhere; user-select: all; }
  .set-row > input[type='number'] { width: 160px; }
  .path {
    flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
    color: var(--fg-muted); font-size: var(--text-sm);
  }
  .error { margin: 0; padding: var(--space-2) var(--space-4) var(--space-3); }
</style>
