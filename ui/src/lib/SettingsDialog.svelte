<script lang="ts" module>
  export type SettingsTab = 'program' | 'wyglad' | 'hosty' | 'skroty' | 'klawisze' | 'polecenia' | 'dodatki' | 'plik' | 'serwery' | 'oprogramie';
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
  import AddonsPanel from './AddonsPanel.svelte';
  import ProgramPanel from './ProgramPanel.svelte';
  import ThemePanel from './ThemePanel.svelte';
  import ShortcutsPanel from './ShortcutsPanel.svelte';
  import AboutPanel from './AboutPanel.svelte';
  import { DEFAULT_TABS, type DefaultsView } from './hostSections';
  import { t } from './i18n';

  let { start = 'hosty', hosts, targets, onclose, onswitched, onstale }: {
    start?: SettingsTab;
    /** Candidates for the bastion field of the defaults. */
    hosts: { id: string; name: string }[];
    /** Hosts and folders a saved command can be limited to. */
    targets: { id: string; name: string; folder: boolean }[];
    /** `changed`: defaults or key maps were saved (open sessions and the tree refresh). */
    onclose: (changed: boolean) => void;
    /** Another vault file was opened: the app is locked now. */
    onswitched: () => void;
    /** The hosts file changed under the dialog. */
    onstale: () => void;
  } = $props();

  let dialog = $state() as HTMLDialogElement;
  // svelte-ignore state_referenced_locally
  let tab = $state<string>(start);
  let changed = false;
  let keymapDirty = $state(false);
  let terminalDirty = $state(false);
  let terminalViews = $state<DefaultsView[]>([]);
  let rdpDirty = $state(false);
  const defaultsDirty = $derived(terminalDirty || rdpDirty);
  let snippetDirty = $state(false);
  const dirty = $derived(keymapDirty || defaultsDirty || snippetDirty);
  /** The tab of "Hosty: domyślnie": Terminal, Wygląd and SSH are one form, RDP another. */
  let view = $state<DefaultsView>('terminal');
  /** Closing was asked while something has unsaved changes. */
  let askClose = $state(false);
  // Saved after the question: the next unsaved change is asked about again.
  $effect(() => {
    if (!dirty) askClose = false;
  });
  /** Section list as a scrolling row above the panel (a narrow window). */
  let stacked = $state(false);
  let innerWidth = $state(1280);
  /** Key maps need the width: below the wide dialog the section list shrinks to icons. */
  const compact = $derived(tab === 'klawisze' && innerWidth < 1232);

  const TABS = [
    { id: 'program', icon: 'settings' },
    { id: 'wyglad', icon: 'palette' },
    { id: 'hosty', icon: 'sliders' },
    { id: 'skroty', icon: 'command' },
    { id: 'klawisze', icon: 'keyboard' },
    { id: 'polecenia', icon: 'terminal' },
    { id: 'dodatki', icon: 'puzzle' },
    { id: 'plik', icon: 'shield' },
    { id: 'serwery', icon: 'key' },
    { id: 'oprogramie', icon: 'logo' },
  ] as const;
  const marked = $derived<Partial<Record<SettingsTab, boolean>>>({ hosty: defaultsDirty, klawisze: keymapDirty, polecenia: snippetDirty });
  const tabs = $derived(TABS.map((x) => ({ ...x, label: t(`settings.tab.${x.id}`), mark: marked[x.id] })));

  onMount(() => dialog.showModal());

  let query = $state('');
  /** Shows the found setting: its tab, its part of the defaults, the field itself. */
  async function goTo(id: string, el: HTMLElement) {
    tab = id;
    // A found subtab name is the tab button itself.
    const part = el.closest<HTMLElement>('[data-view]')?.dataset.view ?? /^defaults-tab-(\w+)/.exec(el.id)?.[1];
    if (part) view = part as DefaultsView;
    await tick();
    for (let d = el.closest('details'); d; d = d.parentElement?.closest('details') ?? null) d.open = true;
    el.scrollIntoView({ block: 'center' });
    const field = el.getAttribute('role') === 'tab' ? el
      : el instanceof HTMLLabelElement ? (el.control as HTMLElement | null)
      // A group's caption inside a grid: the choices right after it, not the grid's first field.
      : (el.matches('.label') ? el.nextElementSibling : el.parentElement)?.querySelector<HTMLElement>('select, input, button');
    field?.focus({ preventScroll: true });
    el.animate([{ background: 'var(--selection)' }, { background: 'var(--selection)', offset: 0.6 }, { background: 'transparent' }], 1600);
  }

  function close() {
    if (dirty && !askClose) {
      askClose = true;
      tab = defaultsDirty ? 'hosty' : keymapDirty ? 'klawisze' : 'polecenia';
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
  <div class="panel" role="tabpanel" id="settings-panel-program" aria-labelledby="settings-tab-program" hidden={tab !== 'program'}>
    {#if tab === 'program' || query}<ProgramPanel />{/if}
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-wyglad" aria-labelledby="settings-tab-wyglad" hidden={tab !== 'wyglad'}>
    <ThemePanel />
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-hosty" aria-labelledby="settings-tab-hosty" hidden={tab !== 'hosty'}>
    <div class="defaults">
      <Tabs tabs={DEFAULT_TABS.map((v) => ({ id: v.id, label: v.label, mark: v.id === 'rdp' ? rdpDirty : terminalViews.includes(v.id) }))}
        bind:active={() => view, (v) => (view = v as DefaultsView)} prefix="defaults" label={t('settings.tab.hosty')} />
      <!-- Both forms stay mounted, so switching tabs keeps unsaved input; each holds the panels of its tabs. -->
      <div hidden={view === 'rdp'}>
        <HostForm mode={{ kind: 'defaults' }} group="terminal" bind:view {hosts} stay heading={false} bind:dirty={terminalDirty} bind:dirtyViews={terminalViews} ondone={(c) => (changed ||= c)} />
      </div>
      <div hidden={view !== 'rdp'}>
        <HostForm mode={{ kind: 'defaults' }} group="rdp" bind:view {hosts} stay heading={false} bind:dirty={rdpDirty} ondone={(c) => (changed ||= c)} />
      </div>
    </div>
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-skroty" aria-labelledby="settings-tab-skroty" hidden={tab !== 'skroty'}>
    {#if tab === 'skroty' || query}<ShortcutsPanel />{/if}
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-klawisze" aria-labelledby="settings-tab-klawisze" hidden={tab !== 'klawisze'}>
    <KeymapPanel bind:dirty={keymapDirty} onchanged={() => { changed = true; askClose = false; }} />
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-polecenia" aria-labelledby="settings-tab-polecenia" hidden={tab !== 'polecenia'}>
    <SnippetsPanel {targets} bind:dirty={snippetDirty} onchanged={() => (changed = true)} />
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-dodatki" aria-labelledby="settings-tab-dodatki" hidden={tab !== 'dodatki'}>
    {#if tab === 'dodatki' || query}<AddonsPanel />{/if}
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-plik" aria-labelledby="settings-tab-plik" hidden={tab !== 'plik'}>
    <!-- Read anew each time it is looked at: saves made on other tabs move the backups along. -->
    {#if tab === 'plik' || query}
      <FilePanel {onswitched} folders={targets.filter((x) => x.folder).map((x) => ({ id: x.id, label: x.name }))}
        {dirty} onimported={() => onclose(true)} {onstale} />
    {/if}
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-serwery" aria-labelledby="settings-tab-serwery" hidden={tab !== 'serwery'}>
    {#if tab === 'serwery' || query}<KeysPanel />{/if}
  </div>
  <div class="panel" role="tabpanel" id="settings-panel-oprogramie" aria-labelledby="settings-tab-oprogramie" hidden={tab !== 'oprogramie'}>
    {#if tab === 'oprogramie' || query}<AboutPanel />{/if}
  </div>
  </div>

  {#if askClose && dirty}
    <div class="ask" role="alert">
      {t('settings.unsaved', { what: tabs.filter((x) => x.mark).map((x) => x.label).join(', ') })}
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
  .side { padding: 12px; border-right: 1px solid var(--line); overflow: auto; }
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
