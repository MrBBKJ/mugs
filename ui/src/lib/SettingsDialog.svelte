<script lang="ts" module>
  export type SettingsTab = 'wyglad' | 'program' | 'hosty' | 'klawisze' | 'polecenia' | 'plik' | 'serwery' | 'oprogramie';
</script>

<script lang="ts">
  import { onMount, tick } from 'svelte';
  import SettingsSearch from './SettingsSearch.svelte';
  import Tabs from './Tabs.svelte';
  import HostForm from './HostForm.svelte';
  import KeymapPanel from './KeymapPanel.svelte';
  import FilePanel from './FilePanel.svelte';
  import KeysPanel from './KeysPanel.svelte';
  import SnippetsPanel from './SnippetsPanel.svelte';
  import ProgramPanel from './ProgramPanel.svelte';
  import ThemePanel from './ThemePanel.svelte';
  import AboutPanel from './AboutPanel.svelte';
  import { DEFAULT_TABS, type DefaultsView } from './hostSections';
  import { t } from './i18n';

  let { start = 'hosty', hosts, targets, onclose, onswitched }: {
    start?: SettingsTab;
    /** Candidates for the bastion field of the defaults. */
    hosts: { id: string; name: string }[];
    /** Hosts and folders a saved command can be limited to. */
    targets: { id: string; name: string; folder: boolean }[];
    /** `changed`: defaults or key maps were saved (open sessions and the tree refresh). */
    onclose: (changed: boolean) => void;
    /** Another vault file was opened: the app is locked now. */
    onswitched: () => void;
  } = $props();

  let dialog = $state() as HTMLDialogElement;
  // svelte-ignore state_referenced_locally
  let tab = $state<string>(start);
  let changed = false;
  let keymapDirty = $state(false);
  let terminalDirty = $state(false);
  let terminalViews = $state<DefaultsView[]>([]);
  let rdpDirty = $state(false);
  /** The terminal look in Wygląd (the same defaults, its own Zapisz). */
  let lookDirty = $state(false);
  const defaultsDirty = $derived(terminalDirty || rdpDirty || lookDirty);
  /** The tab of "Hosty: domyślnie": Terminal and SSH are one form, RDP another. */
  let view = $state<DefaultsView>('terminal');
  /** Closing was asked while a key map has unsaved changes. */
  let askClose = $state(false);
  /** Section list as a scrolling row above the panel (a narrow window). */
  let stacked = $state(false);
  let innerWidth = $state(1280);
  /** Key maps need the width: below the wide dialog the section list shrinks to icons. */
  const compact = $derived(tab === 'klawisze' && innerWidth < 1232);

  const TABS = [
    { id: 'wyglad', icon: 'palette' },
    { id: 'program', icon: 'settings' },
    { id: 'hosty', icon: 'sliders' },
    { id: 'klawisze', icon: 'keyboard' },
    { id: 'polecenia', icon: 'terminal' },
    { id: 'plik', icon: 'shield' },
    { id: 'serwery', icon: 'key' },
    { id: 'oprogramie', icon: 'logo' },
  ] as const;
  const tabs = $derived(TABS.map((x) => ({ ...x, label: t(`settings.tab.${x.id}`), mark: (x.id === 'klawisze' && keymapDirty) || (x.id === 'hosty' && (terminalDirty || rdpDirty)) || (x.id === 'wyglad' && lookDirty) })));

  onMount(() => dialog.showModal());

  let query = $state('');
  /** Shows the found setting: its tab, its part of the defaults, the field itself. */
  async function goTo(id: string, el: HTMLElement) {
    tab = id;
    const part = el.closest<HTMLElement>('[data-view]')?.dataset.view;
    if (part) view = part as DefaultsView;
    await tick();
    for (let d = el.closest('details'); d; d = d.parentElement?.closest('details') ?? null) d.open = true;
    el.scrollIntoView({ block: 'center' });
    const field = el instanceof HTMLLabelElement ? (el.control as HTMLElement | null) : el.parentElement?.querySelector<HTMLElement>('select, input, button');
    field?.focus({ preventScroll: true });
    el.animate([{ background: 'var(--selection)' }, { background: 'var(--selection)', offset: 0.6 }, { background: 'transparent' }], 1600);
  }

  function close() {
    if ((keymapDirty || defaultsDirty) && !askClose) {
      askClose = true;
      tab = terminalDirty || rdpDirty ? 'hosty' : lookDirty ? 'wyglad' : 'klawisze';
      return;
    }
    onclose(changed);
  }
</script>

<svelte:window bind:innerWidth />

<dialog bind:this={dialog} class={{ wide: tab === 'klawisze' }} aria-labelledby="settings-title" oncancel={(e) => { e.preventDefault(); close(); }}>
  <header>
    <h2 id="settings-title">{t('settings.title')}</h2>
    <SettingsSearch root={dialog} {tabs} bind:query ongo={goTo} />
    <button type="button" class="x" aria-label={t('settings.closeSettings')} title={t('settings.closeEsc')} onclick={close}>×</button>
  </header>
  <div class={['layout', { stacked, compact }]} data-tabs-host>
  <nav class="side"><Tabs {tabs} bind:active={tab} prefix="settings" label={t('settings.title')} vertical below={700} bind:stacked {compact} /></nav>

  <!-- All panels stay mounted, so switching tabs keeps unsaved input. -->
  <div class="panel" role="tabpanel" id="settings-panel-wyglad" aria-labelledby="settings-tab-wyglad" hidden={tab !== 'wyglad'}>
    <ThemePanel bind:dirty={lookDirty} onsaved={() => (changed = true)} />
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-program" aria-labelledby="settings-tab-program" hidden={tab !== 'program'}>
    {#if tab === 'program' || query}<ProgramPanel />{/if}
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-hosty" aria-labelledby="settings-tab-hosty" hidden={tab !== 'hosty'}>
    <div class="defaults">
      <Tabs tabs={DEFAULT_TABS.map((t) => ({ ...t, mark: t.id === 'rdp' ? rdpDirty : terminalViews.includes(t.id) }))} bind:active={() => view, (v) => (view = v as DefaultsView)}
        prefix="defaults" label={t('settings.tab.hosty')} />
      <div role="tabpanel" id="defaults-panel-{view}" aria-labelledby="defaults-tab-{view}">
        <!-- Both forms stay mounted, so switching tabs keeps unsaved input. -->
        <div hidden={view === 'rdp'}>
          <HostForm mode={{ kind: 'defaults' }} group="terminal" bind:view {hosts} stay heading={false} bind:dirty={terminalDirty} bind:dirtyViews={terminalViews} ondone={(c) => (changed ||= c)} />
        </div>
        <div hidden={view !== 'rdp'}>
          <HostForm mode={{ kind: 'defaults' }} group="rdp" bind:view {hosts} stay heading={false} bind:dirty={rdpDirty} ondone={(c) => (changed ||= c)} />
        </div>
      </div>
    </div>
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-klawisze" aria-labelledby="settings-tab-klawisze" hidden={tab !== 'klawisze'}>
    <KeymapPanel bind:dirty={keymapDirty} onchanged={() => { changed = true; askClose = false; }} />
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-polecenia" aria-labelledby="settings-tab-polecenia" hidden={tab !== 'polecenia'}>
    <SnippetsPanel {targets} onchanged={() => (changed = true)} />
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-plik" aria-labelledby="settings-tab-plik" hidden={tab !== 'plik'}>
    <FilePanel {onswitched} folders={targets.filter((x) => x.folder).map((x) => ({ id: x.id, label: x.name }))}
      dirty={keymapDirty || defaultsDirty} onimported={() => onclose(true)} />
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-serwery" aria-labelledby="settings-tab-serwery" hidden={tab !== 'serwery'}>
    {#if tab === 'serwery' || query}<KeysPanel />{/if}
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-oprogramie" aria-labelledby="settings-tab-oprogramie" hidden={tab !== 'oprogramie'}>
    {#if tab === 'oprogramie'}<AboutPanel />{/if}
  </div>
  </div>

  {#if askClose && (keymapDirty || defaultsDirty)}
    <div class="ask" role="alert">
      {t(defaultsDirty && keymapDirty ? 'settings.unsaved.both' : defaultsDirty ? 'settings.unsaved.defaults' : 'settings.unsaved.keymap')}
      <span class="spacer"></span>
      <button type="button" onclick={() => (askClose = false)}>{t('settings.back')}</button>
      <button type="button" class="danger" onclick={() => onclose(changed)}>{t('settings.closeUnsaved')}</button>
    </div>
  {/if}
</dialog>

<style>
  dialog {
    width: min(960px, calc(100vw - 32px)); height: min(860px, calc(100vh - 32px)); padding: 0; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl);
    box-shadow: var(--shadow-modal);
  }
  /* The key map list (two selects a row) uses the room; its keyboard pictures open in their own window. */
  dialog.wide { width: min(1180px, calc(100vw - 32px)); }
  /* Widening for the key maps (and back) is a glide, not a jump: the window grows from its
     centre while the new panel fades in. */
  dialog[open] {
    display: flex; flex-direction: column;
    transition: opacity var(--dur-pop) var(--ease), transform var(--dur-enter) var(--ease-move), width var(--dur-enter) var(--ease-move);
  }
  header { display: flex; align-items: center; padding: 12px 16px 12px 24px; }
  h2 { margin: 0; font-size: var(--text-lg); }
  .x { margin-left: var(--space-2); width: 32px; height: 32px; padding: 0; border: 0; background: none; font-size: 20px; color: var(--fg-muted); }
  .x:hover { color: var(--fg); background: var(--muted); }
  .defaults { padding: var(--space-4) var(--space-5) 0; }
  .defaults [hidden] { display: none; }
  .layout { flex: 1; min-height: 0; display: grid; grid-template-columns: 240px minmax(0, 1fr); border-top: 1px solid var(--line); }
  .layout.compact:not(.stacked) { grid-template-columns: 64px minmax(0, 1fr); }
  .compact:not(.stacked) .side { padding-inline: 8px; }
  .side { padding: 16px 12px; border-right: 1px solid var(--line); overflow: auto; }
  .layout.stacked { grid-template-columns: minmax(0, 1fr); grid-template-rows: auto minmax(0, 1fr); }
  .stacked .side { padding: 4px 12px 0; border-right: 0; border-bottom: 1px solid var(--line); overflow: visible; }
  .stacked .side :global(.tabs) { border-bottom: 0; }
  .panel { position: relative; flex: 1; min-height: 0; overflow: auto; }
  /* Settings read as one column, not as a stretched form; the key maps keep the whole width for the keyboard. */
  .panel:not(#settings-panel-klawisze) > :global(*) { max-width: 720px; }
  .panel[hidden] { display: none; }
  .ask {
    display: flex; gap: var(--space-2); align-items: center; padding: 12px 20px;
    background: var(--warn-bg); color: var(--warn-fg); border-top: 1px solid var(--border);
  }
</style>
