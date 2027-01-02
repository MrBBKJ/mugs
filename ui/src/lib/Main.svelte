<script lang="ts">
  import { notifyPrefs, tell } from './notify';
  import { parseQuick, quickHosts, type QuickTarget } from './quick';
  import { launchLine } from './launch';
  import Icon from './Icon.svelte';
  import { chrome } from './chrome.svelte';
  import WindowButtons from './WindowButtons.svelte';
  import TreeItem from './TreeItem.svelte';
  import HostCard from './HostCard.svelte';
  import { ms, still } from './motion';
  import { filterTree, hostsOf } from './treeFilter';
  import Palette from './Palette.svelte';
  import type { PaletteRow } from './palette';
  import Message from './Message.svelte';
  import Editor, { type EditorMode } from './Editor.svelte';
  import Terminal from './Terminal.svelte';
  import RdpView from './RdpView.svelte';
  import VncView from './VncView.svelte';
  import { type ProxmoxAction, type ProxmoxError, type ProxmoxVm, api, type Addon, type LaunchRequest, type RdpBackend, type Snippet, type SortBy, type TreeNode } from './api';
  import ContextMenu, { type MenuItem } from './ContextMenu.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import { commandRows } from './commandRows';
  import { approveAndSend, snippetSend } from './snippets';
  import AddonBar from './AddonBar.svelte';
  import { isAddonHost } from './addons';
  import { fullScreen } from './fullscreen';
  import { feed } from './addonFeed.svelte';
  import NotesPanel from './NotesPanel.svelte';
  import ProxmoxDialog from './ProxmoxDialog.svelte';
  import SerialDialog from './SerialDialog.svelte';
  import WorkspaceDialog from './WorkspaceDialog.svelte';
  import TunnelsDialog from './TunnelsDialog.svelte';
  import { capture, MAX_TABS, removeWorkspace, saveWorkspace, workspaces, type Workspace } from './workspaces';
  import { others } from './fmt';
  import { asking } from './transfers.svelte';
  import type { TabStatus } from './connection.svelte';
  import { localTarget, SHELL_HOST } from './localHost';
  import { ACTIONS, answering, consoleHost, consoleTarget, directTo, sortVms, type Direct } from './proxmox';
  import { connectItems, said } from './proxmoxMenu';
  import type { HostPreset } from './HostForm.svelte';
  import RdpClientDialog from './RdpClientDialog.svelte';
  import { onDestroy, onMount, untrack, tick } from 'svelte';
  import { WINDOWS } from './combo';
  import ConflictDialog from './ConflictDialog.svelte';
  import SettingsDialog, { type SettingsTab } from './SettingsDialog.svelte';
  import ImportDialog from './ImportDialog.svelte';
  import ExportDialog from './ExportDialog.svelte';
  import StartScreen from './StartScreen.svelte';
  import TabEntry from './TabEntry.svelte';
  import PaneHead, { type PaneAction } from './PaneHead.svelte';
  import { forgetAnswers, settingsRevision, appLock } from './revision.svelte';
  import { TAB_COLORS } from './vt';
  import { fileState } from './fileState.svelte';
  import { update } from './update.svelte';
  import { TreeState, type Machines } from './treeState.svelte';
  import { ancestors } from './treeNav';
  import { TabsState, type Tab, type Zone } from './tabsState.svelte';
  import { clampRatio, insetOf, leaves, MAX_PANES, setRatio, type Layout, type Rect, reachesMany } from './layout';
  import { lastTabs, recentHosts, rememberTabs } from './recent';
  import { MAC, TREE_KEYS, shortcuts, type ActionId } from './shortcuts.svelte';
  import { t, type Key } from './i18n';
  import { certWarning } from './cert';
  import { nowSec } from './clock';

  let { onlock, onswitched = onlock, locked = false }: {
    onlock: () => void;
    /** Another hosts file was opened: its sessions are gone, start afresh. */
    onswitched?: () => void;
    /** The file is locked: the lock screen covers this; sessions keep running. */
    locked?: boolean;
  } = $props();
  // Locked: nothing of this window may stay on top of the lock screen (dialogs, menus).
  // Unlocked again: the tree is read anew (the file may have changed meanwhile).
  let wasLocked = false;
  $effect(() => {
    appLock.on = locked;
    if (locked) {
      editor = null;
      settings = null;
      importing = false;
      exporting = null;
      menu = null;
      notesFor = null;
      proxmoxFor = null;
      askRdpClient = false;
      workspaceAsk = false;
      palette = false;
      tunnelsOpen = false;
      // "Lock" was what the notice asked for: unlocked again, the file is read anew.
      if (untrack(() => fileState.fix) === 'lock') fileState.notice = '';
      wasLocked = true;
      forgetAnswers();
    } else if (wasLocked) {
      wasLocked = false;
      untrack(reload);
      untrack(checkRdpClient);
    }
  });

  /** Windows, and the hosts file's RDP defaults pick no client yet: which one (asked until
   *  answered; "later" asks again at the next start). Elsewhere only the built-in one runs. */
  let askRdpClient = $state(false);
  async function checkRdpClient() {
    if (!WINDOWS) return;
    try {
      askRdpClient = (await api.defaults('rdp')).own.rdpBackend === null;
    } catch {
      // The file is not open (locked meanwhile): asked after unlocking.
    }
  }
  onMount(checkRdpClient);
  onMount(() => update.watch());
  async function answerRdpClient(backend: RdpBackend | null) {
    askRdpClient = false;
    if (!backend) return;
    try {
      await api.setDefaultRdpBackend(backend);
      settingsRevision.n++;
      say(t('main.rdpClient.saved', { client: t(backend === 'embedded' ? 'main.rdpClient.embedded' : 'main.rdpClient.builtin') }));
    } catch (e) {
      const m = (e as { message?: string } | null)?.message;
      error = m ?? String(e);
    }
  }

  let nodes = $state<TreeNode[]>([]);
  let error = $state('');
  let editor = $state<EditorMode | null>(null);
  /** The settings window, on this tab; `null`: closed. */
  let settings = $state<SettingsTab | null>(null);
  let importing = $state(false);
  /** The host or folder whose export window is open. */
  let exporting = $state<string | null>(null);
  /** Another version of the file waits for the user's choice (edits are refused meanwhile). */
  let conflictPending = $state(false);
  let showConflict = $state(false);

  async function checkConflict() {
    try {
      const c = await api.conflict();
      conflictPending = !!c;
      if (c) showConflict = true;
    } catch {
      // locked meanwhile
    }
  }

  checkConflict();
  $effect(() => {
    if (fileState.conflict) untrack(checkConflict);
  });
  $effect(() => {
    if (fileState.reloaded) untrack(reload);
  });
  let version = $state('');
  api.version().then((v) => (version = v), () => (version = '?'));
  const openUpdate = () => api.updateOpen().catch((e) => (fileState.notice = String(e)));
  /** macOS with the program's bar: the system's buttons are in its left corner. */
  const macBar = $derived(chrome.custom && chrome.os === 'macos');
  const brandUpd = $derived(!macBar && !!update.version);
  /** Empty places of the bar move the window (double click maximizes it). */
  const drag = $derived(chrome.custom ? true : undefined);
  function openPalette() {
    menu = null;
    tree.unhint();
    paletteStart = null;
    palette = true;
  }
  const updateAbout = $derived(update.version ? `${t('main.update', { version: update.version })}: ${t('main.update.title')}` : '');

  const tabs = new TabsState((host) => quickHosts.get(host) ?? index.get(host));

  /** `bad`: nothing to connect to in `text`; `failed`: refused, shown in `error`. */
  async function quickConnect(text: string): Promise<'done' | 'bad' | 'failed'> {
    const to = parseQuick(text);
    return to ? connectQuick(to) : 'bad';
  }
  async function connectQuick(to: QuickTarget): Promise<'done' | 'failed'> {
    try {
      const id = await api.quickHost(to.protocol, to.user, to.address, to.port);
      quickHosts.set(id, { name: (to.user ? `${to.user}@` : '') + to.address, address: to.address, protocol: to.protocol });
      tabs.connect(id);
      return 'done';
    } catch (e) {
      error = String(e);
      return 'failed';
    }
  }
  let views: HTMLDivElement;

  const tree = new TreeState(
    (id) => (index.get(id)?.folder ? tree.toggle(id) : tabs.connect(id)),
    (id, parent, before) => run(() => api.move(id, parent, before)),
    openMenu,
    (id, folder) => ancestors(id, (x) => index.get(x)?.parent).includes(folder),
  );
  // Hosts with a session, for the tree: waiting for the user first (it needs an answer),
  // then open, then connecting.
  $effect(() => {
    const live: Record<string, 'open' | 'connecting' | 'waiting'> = {};
    const rank = { waiting: 3, open: 2, connecting: 1 } as const;
    for (const t of tabs.list) {
      if (t.status !== 'waiting' && t.status !== 'open' && t.status !== 'connecting') continue;
      if (!live[t.host] || rank[t.status] > rank[live[t.host]]) live[t.host] = t.status;
    }
    tree.live = live;
  });
  // Host status: read from the backend (which does the checking) while unlocked; closing the
  // settings asks at once.
  $effect(() => {
    void settings;
    if (locked) {
      tree.reach = null;
      return;
    }
    let current = true;
    let timer: ReturnType<typeof setTimeout>;
    // The next question only after the answer. `null` (off): no more until this runs again
    // (settings, unlock).
    const ask = async () => {
      const r = await api.hostStatus().catch(() => undefined);
      if (!current) return;
      if (r !== undefined) tree.reach = r;
      // Nothing yet (just unlocked): the first answers show as they come in.
      if (r !== null) timer = setTimeout(ask, r && Object.keys(r).length ? 3000 : 700);
    };
    ask();
    return () => { current = false; clearTimeout(timer); };
  });
  /** The window of the open sessions' port forwarding, and the button its focus goes back to. */
  let tunnelsOpen = $state(false);
  let tunnelsBack: HTMLElement | null = null;
  async function closeTunnels() {
    tunnelsOpen = false;
    await tick();
    tunnelsBack?.focus();
  }
  /** Ctrl K. */
  let palette = $state(false);
  /** Opened by `mugs name`: its text, and hosts only; `null`: everything. */
  let paletteStart = $state<string | null>(null);

  // Requests from outside: a name is searched for, a link is asked about; nothing connects by itself.
  let linkAsk = $state<Extract<LaunchRequest, { kind: 'link' }> | null>(null);
  const launch = launchLine(api.launchNext, () => !locked && !document.querySelector('dialog[open]'), (r) => {
    menu = null;
    tree.unhint();
    if (r.kind === 'link') linkAsk = r;
    else {
      paletteStart = r.text;
      palette = true;
    }
  });
  onDestroy(launch.stop);
  $effect(() => {
    void fileState.launch;
    if (!locked) untrack(launch.poke);
  });
  function answerLink(yes: boolean) {
    const l = linkAsk;
    linkAsk = null;
    // The fields as shown, not read again from a string.
    if (yes && l) void connectQuick({ protocol: l.protocol, user: l.user, address: l.host, port: l.port });
  }
  const focusSession = (key: number) => views.querySelector<HTMLElement>(`[data-key="${key}"] :is(.xterm-helper-textarea, canvas)`)?.focus();
  /** The tab a command from the palette would go to: a terminal that takes text now. */
  const typing = $derived.by(() => {
    const tab = tabs.find(tabs.active ?? -1);
    return tab && tab.rdp === false && tab.status === 'open' && tab.write ? tab : null;
  });
  async function picked(row: PaletteRow) {
    const tab = typing;
    // The session behind the palette takes the keyboard only once the window is gone.
    await tick();
    if (locked) return;
    if (row.kind === 'host') tabs.connect(row.host);
    else if (row.kind === 'tab') {
      tabs.select(row.key);
      await tick();
      // A session that asks something keeps the keyboard where its question put it.
      if (tabs.find(row.key)?.status === 'open') focusSession(row.key);
    } else if (tab) {
      focusSession(tab.key);
      sendSnippet(tab, row.snippet);
    }
  }
  function closeSearch() {
    if (tree.filter) endSearch();
  }
  const waiting = $derived(tabs.list.filter((t) => t.status === 'waiting').length);
  const sessionsAbout = $derived(t('main.mugs', { n: tabs.list.length }) + (waiting ? t('main.waitingSuffix', { n: waiting }) : ''));
  /** The tab whose remote desktop fills the screen. Nothing of the layout changes meanwhile, so
   *  leaving brings back the panel, the splits and the bars as they were. */
  let full = $state<number | null>(null);
  /** What waited already when it was entered: only something new ends it. */
  let before = { waiting: 0, conflict: false };
  function setFull(key: number, on: boolean) {
    if (on) {
      before = { waiting, conflict: conflictPending };
      tabs.active = key;
      full = key;
    } else if (full === key) full = null;
  }
  // A question that needs the program around it: nobody is left with a bare screen.
  $effect(() => {
    if (full === null) return;
    if (asking[0] || ask || snippetAsk || showConflict || settings || editor || importing || exporting || askRdpClient || palette || linkAsk || serialAsk || workspaceAsk || tunnelsOpen || notesFor || proxmoxFor
      || waiting > before.waiting || (conflictPending && !before.conflict)) full = null;
  });
  const isFull = $derived(full !== null);
  $effect(() => {
    if (isFull) return untrack(() => fullScreen(() => (full = null), (why) => (fileState.notice = why)));
  });
  /** The host whose notes are open in a window of their own (no session needed). */
  let notesFor = $state<string | null>(null);
  let proxmoxFor = $state<string | null>(null);
  /** Opens the notes beside the tab's session and puts the cursor in a new one. One panel beside
   *  a session at a time. Only hosts of the file have notes (not quick connect or this computer). */
  async function openNotes(tab: Tab) {
    if (!index.has(tab.host)) return;
    full = null;
    if (tab.files?.open) tab.files.toggle();
    if (tab.addons?.open) tab.addons.toggle();
    tab.notes = true;
    await tick();
    views.querySelector<HTMLElement>(`[data-key="${tab.key}"] .notes textarea`)?.focus();
  }
  /** Closes it; the keyboard goes back to the session. */
  async function closeNotes(tab: Tab) {
    tab.notes = false;
    await tick();
    views.querySelector<HTMLElement>(`[data-key="${tab.key}"] :is(.xterm-helper-textarea, canvas)`)?.focus();
  }
  function toggleNotes() {
    const tab = tabs.find(tabs.active ?? -1);
    if (!tab) return;
    if (tab.notes && document.activeElement?.closest('.notes')) closeNotes(tab);
    else openNotes(tab);
  }
  // A press in the notes must not pick the pane yet: the terminal would take the keyboard before the
  // note field has it. Its focus picks the pane right after.
  const inNotes = (e: Event) => !!(e.target as Element).closest('.notes, dialog');
  function notesDialog(d: HTMLDialogElement) {
    d.showModal();
    d.querySelector('textarea')?.focus();
  }
  /** Tabs open last time (before locking or closing the program), offered on the start screen. */
  let restorable = $state(lastTabs());
  const reopen = $derived(restorable.filter((h) => index.get(h)?.folder === false));
  $effect(() => {
    // Not a console: its id holds the machine's name, which stays out of this computer's memory.
    const hosts = tabs.list.map((t) => t.host).filter((h) => !consoleTarget(h) && !isAddonHost(h));
    // An empty start keeps the offer until it is used or new tabs replace it.
    if (!hosts.length && untrack(() => restorable.length)) return;
    restorable = [];
    rememberTabs(hosts);
  });
  /** The port and speed window of a serial line. */
  let serialAsk = $state(false);
  function computerMenu(e: MouseEvent) {
    const b = e.currentTarget as HTMLElement;
    const r = b.getBoundingClientRect();
    menu = {
      x: r.left, y: r.bottom + 4, label: t('main.thisComputer'), back: b,
      items: [
        { label: t('main.localTerminal'), icon: 'terminal', action: () => tabs.connect(SHELL_HOST) },
        { label: t('main.serial.open'), icon: 'plug', action: () => (serialAsk = true) },
      ],
    };
  }
  function restoreTabs() {
    const hosts = reopen;
    restorable = [];
    for (const h of hosts) tabs.connect(h);
    if (hosts.length > 1) tabs.grid();
  }
  /** Saved working layouts (this computer only). */
  let spaces = $state(workspaces());
  let workspaceAsk = $state(false);
  /** A host id a saved tab can be opened from now. */
  const hasHost = (h: string) => !!localTarget(h) || index.get(h)?.folder === false;
  const saveable = (h: string) => !quickHosts.has(h) && !consoleTarget(h) && !isAddonHost(h);
  function openWorkspace(w: Workspace) {
    tabs.openWorkspace(w, hasHost);
  }
  function saveAs(name: string) {
    workspaceAsk = false;
    const w = capture(name, tabs.list, tabs.groups, tabs.active, saveable);
    const write = () => {
      if (!w || !saveWorkspace(w)) return void (error = t('main.workspace.failed'));
      spaces = workspaces();
      say(t('main.workspace.saved', { name }));
    };
    if (!w && tabs.list.filter((x) => saveable(x.host)).length > MAX_TABS) error = t('main.workspace.tooMany', { n: MAX_TABS });
    else if (spaces.some((x) => x.name === name)) ask = { title: t('main.workspace.replace.title'), text: name, ok: t('main.workspace.replace.ok'), action: write };
    else write();
  }
  function askRemoveWorkspace(name: string) {
    ask = {
      title: t('main.workspace.remove.title'), text: name, ok: t('main.workspace.remove.ok'),
      action: () => {
        if (!removeWorkspace(name)) error = t('main.workspace.failed');
        spaces = workspaces();
      },
    };
  }
  /** Hosts connected to lately that are still in the tree (start screen). */
  const recent = $derived(tabs.list.length ? [] : recentHosts().filter((r) => index.get(r.id)?.folder === false).slice(0, 6));
  /** The tree as shown: everything, or only what the search finds. */
  const visible = $derived(filterTree(nodes, tree.filter, machinesOf));
  function machinesOf(id: string) {
    const m = tree.machines[id];
    return m && 'vms' in m ? m.vms : [];
  }
  function searchKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      if (tree.filter) tree.filter = '';
      else (e.currentTarget as HTMLInputElement).blur();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      // A search for a machine's name opens its console, not its Proxmox host.
      const first = hostsOf(filterTree(nodes, tree.filter))[0];
      const server = first ? undefined : hostsOf(visible).find((n) => n.only);
      if (first) {
        tree.selected = first.id;
        tabs.connect(first.id);
      } else if (server?.only) {
        const v = machinesOf(server.id).find((m) => server.only!.includes(m.vm));
        if (v) openMachine(server.id, v);
      } else if (/[@.:]/.test(tree.filter)) {
        // No host found and it reads like an address: quick connect.
        quickConnect(tree.filter).then((result) => { if (result === 'done') tree.filter = ''; });
      }
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      document.querySelector<HTMLElement>('.tree .label')?.focus();
    }
  }
  /** Ends the search and shows the selected host where it is in the whole tree. */
  function endSearch() {
    const sel = tree.selected;
    tree.filter = '';
    if (sel) showInTree(sel);
  }

  /** The left panel with the tree; collapsed, only the tabs remain. Remembered per device. */
  let sidebarOpen = $state(readSidebar());
  function readSidebar(): boolean {
    try {
      return localStorage.getItem('sidebar') !== 'closed';
    } catch {
      return true;
    }
  }
  /** The panel slides in and out (the column narrows); meanwhile terminals keep their size and
   *  fit once at the end (`data-sliding`, Terminal), so the server gets one resize, not twenty. */
  let sliding = $state(false);
  let slideTimer: ReturnType<typeof setTimeout> | undefined;
  function toggleSidebar() {
    const wait = still() ? 0 : ms(document.documentElement) + 40;
    sliding = true;
    document.documentElement.dataset.sliding = '';
    clearTimeout(slideTimer);
    slideTimer = setTimeout(() => {
      sliding = false;
      delete document.documentElement.dataset.sliding;
      window.dispatchEvent(new Event('mugs-relayout'));
    }, wait);
    sidebarOpen = !sidebarOpen;
    try {
      localStorage.setItem('sidebar', sidebarOpen ? 'open' : 'closed');
    } catch {
      // private window: not remembered
    }
  }

  /** Width of the tree panel (px), draggable by its edge. Remembered per device. */
  const SIDEBAR_DEFAULT = 300, SIDEBAR_MAX = 520, SIDEBAR_STEP = 16;
  // macOS: the system's buttons and the panel's toggle stand beside the three tools.
  const SIDEBAR_MIN = $derived(macBar ? 240 : 200);
  /** The program's own width (not `innerWidth`, which can count a scrollbar or zoom). */
  let winWidth = $state(1280);
  let sidebarRaw = $state(readSidebarWidth());
  // With the program's bar, the right part keeps room for a tab and the window's buttons.
  const sidebarMax = $derived(Math.max(SIDEBAR_MIN, Math.min(SIDEBAR_MAX, Math.floor(winWidth * 0.6), chrome.custom ? winWidth - 560 : SIDEBAR_MAX)));
  const sidebarWidth = $derived(Math.min(sidebarMax, Math.max(SIDEBAR_MIN, sidebarRaw)));
  function readSidebarWidth(): number {
    try {
      const n = Number(localStorage.getItem('sidebarWidth'));
      return Number.isFinite(n) && n > 0 ? n : SIDEBAR_DEFAULT;
    } catch {
      return SIDEBAR_DEFAULT;
    }
  }
  function setSidebarWidth(w: number, save = true) {
    // Kept within the absolute limits only: a narrow window shows less (sidebarWidth) but does not
    // shrink what is remembered, so a double click or a wider window gets the real width back.
    sidebarRaw = Math.round(Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, w)));
    if (!save) return;
    try {
      localStorage.setItem('sidebarWidth', String(sidebarRaw));
    } catch {
      // private window: not remembered
    }
  }
  function dragSidebar(e: PointerEvent) {
    if (e.button !== 0) return;
    const bar = e.currentTarget as HTMLElement;
    bar.setPointerCapture(e.pointerId);
    const left = (bar.closest('.shell') as HTMLElement).getBoundingClientRect().left;
    follow(bar, (m) => setSidebarWidth(m.clientX - left, false), () => setSidebarWidth(sidebarRaw));
  }
  /** The pointer's moves over a captured divider, until it is let go. */
  function follow(bar: HTMLElement, move: (m: PointerEvent) => void, done?: () => void) {
    const up = () => {
      bar.removeEventListener('pointermove', move);
      bar.removeEventListener('pointerup', up);
      bar.removeEventListener('pointercancel', up);
      done?.();
    };
    bar.addEventListener('pointermove', move);
    bar.addEventListener('pointerup', up);
    bar.addEventListener('pointercancel', up);
  }
  function sidebarKey(e: KeyboardEvent) {
    const to = { ArrowLeft: sidebarWidth - SIDEBAR_STEP, ArrowRight: sidebarWidth + SIDEBAR_STEP, Home: SIDEBAR_MIN, End: sidebarMax }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    setSidebarWidth(to);
  }

  /** Right-click menu of the tree. */
  let menu = $state<{ x: number; y: number; items: MenuItem[]; label: string; back: HTMLElement | null } | null>(null);

  /** The list a node sits in (its siblings, itself included). */
  function siblings(parent: string | null): TreeNode[] {
    if (parent === null) return nodes;
    const find = (list: TreeNode[]): TreeNode[] | null => {
      for (const n of list) {
        if (n.id === parent) return n.children;
        const r = find(n.children);
        if (r) return r;
      }
      return null;
    };
    return find(nodes) ?? [];
  }

  /** Moves a node one place up (`-1`) or down (`1`) among its siblings. */
  function shift(id: string, by: -1 | 1) {
    const parent = index.get(id)?.parent ?? null;
    const list = siblings(parent);
    const i = list.findIndex((n) => n.id === id);
    if (i < 0 || i + by < 0 || i + by >= list.length) return;
    const before = by < 0 ? list[i - 1].id : (list[i + 2]?.id ?? null);
    run(() => api.move(id, parent, before));
  }

  /** "Sort" with its ways in a submenu: the whole tree (`folder` null) or one folder, with all
   *  the subfolders in it. */
  function sortItem(folder: TreeNode | null, disabled: boolean): MenuItem {
    const by = (key: Key, s: SortBy): MenuItem => ({ label: t(key), action: () => run(() => api.sort(folder?.id ?? null, s, true)) });
    return {
      label: t(folder ? 'main.sortFolder' : 'main.sort'),
      icon: 'arrowUpDown',
      disabled,
      submenu: [by('main.sort.name', 'name'), by('main.sort.nameDesc', 'name-desc'), by('main.sort.address', 'address'), by('main.sort.protocol', 'protocol')],
    };
  }

  /** What the "⋯" button and the empty area share: import, sort, open and close every folder. */
  function treeItems(): MenuItem[] {
    return [
      { label: t('main.importHosts'), icon: 'download', action: () => (importing = true) },
      'separator',
      sortItem(null, !nodes.length),
      'separator',
      { label: t('main.expandAll'), icon: 'expandAll', action: () => expandAll(true) },
      { label: t('main.collapseAll'), icon: 'collapseAll', action: () => expandAll(false) },
    ];
  }

  async function openMenu(e: MouseEvent | KeyboardEvent, node: TreeNode | null) {
    e.preventDefault();
    const at = e instanceof MouseEvent && e.clientX ? { x: e.clientX, y: e.clientY } : (() => {
      const r = (e.target as HTMLElement).getBoundingClientRect();
      return { x: r.left + 16, y: r.bottom };
    })();
    const back = e.target instanceof HTMLElement ? e.target.closest<HTMLElement>('button, [tabindex], nav') : null;
    // Asked at every opening: a monitor may have been plugged in since.
    const many = node?.protocol === 'rdp' && await api.rdpMonitors().catch(() => false);
    // Locked, or another row's menu was asked for meanwhile.
    if (locked || (node && tree.selected !== node.id)) return;
    let items: MenuItem[];
    if (!node) {
      items = [
        { label: t('main.newHost'), icon: 'plus', action: () => create(false, null) },
        { label: t('main.newFolder'), icon: 'folderPlus', action: () => create(true, null) },
        'separator',
        ...treeItems(),
      ];
    } else {
      items = node.folder
        ? [
            { label: t('main.connectAll'), icon: 'plug', action: () => connectAll(node), disabled: !hostsIn(node).length },
            { label: t('main.newHostHere'), icon: 'plus', action: () => create(false, node.id) },
            { label: t('main.newFolderHere'), icon: 'folderPlus', action: () => create(true, node.id) },
            'separator',
            { ...fixed(t('main.rename'), TREE_KEYS.edit), icon: 'pencil', action: () => (editor = { kind: 'edit', id: node.id }) },
            { label: t('main.duplicate'), icon: 'copy', action: () => duplicate(node.id) },
            sortItem(node, !node.children?.length),
            { label: t('settings.file.export'), icon: 'upload', action: () => (exporting = node.id) },
            'separator',
            { ...fixed(t('main.remove'), TREE_KEYS.remove), icon: 'trash', danger: true, action: () => askRemove(node.id) },
          ]
        : [
            { ...fixed(t('main.connect'), 'Enter'), icon: 'plug', action: () => tabs.connect(node.id) },
            ...(many ? [{ label: t('main.connectAllMonitors'), icon: 'monitor' as const, action: () => tabs.connect(node.id, true) }] : []),
            { label: t('main.connectBeside'), icon: 'columns', action: () => tabs.connectBeside(node.id), disabled: !tabs.list.length || tabs.shown.length >= MAX_PANES },
            'separator',
            { ...fixed(t('main.edit'), TREE_KEYS.edit), icon: 'pencil', action: () => (editor = { kind: 'edit', id: node.id }) },
            { label: t('main.duplicate'), icon: 'copy', action: () => duplicate(node.id) },
            { label: t('main.notes'), icon: 'note', action: () => (notesFor = node.id) },
            ...(node.proxmox || node.proxmoxLinked ? [{ label: t('main.proxmox.menu'), icon: 'monitor' as const, action: () => (proxmoxFor = node.id) }] : []),
            { label: t('main.copyAddress'), icon: 'copy', action: () => copyText(node.address ?? ''), disabled: !node.address },
            { label: t('settings.file.export'), icon: 'upload', action: () => (exporting = node.id) },
            'separator',
            { ...fixed(t('main.remove'), TREE_KEYS.remove), icon: 'trash', danger: true, action: () => askRemove(node.id) },
          ];
    }
    menu = { ...at, items, label: node ? t('main.menu.of', { name: node.name }) : t('main.menu.tree'), back };
  }

  /** The "⋯" button above the tree. */
  function moreMenu(e: MouseEvent) {
    const b = e.currentTarget as HTMLElement;
    const r = b.getBoundingClientRect();
    const items: MenuItem[] = [
      { label: t('main.newFolder'), icon: 'folderPlus', action: () => create(true) },
      { label: t('main.tunnels.menu'), icon: 'arrowRight', action: () => { tunnelsBack = b; tunnelsOpen = true; } },
      'separator', ...treeItems(),
    ];
    menu = { x: r.left, y: r.bottom + 4, label: t('main.menu.tree'), back: b, items };
  }

  /** A copy right after the original (with its password, copied by the backend), selected. */
  function duplicate(id: string) {
    run(async () => {
      const copy = await api.duplicate(id);
      tree.selected = copy;
    });
  }

  /** Right click on a tab or a pane's header. */
  function tabMenu(e: MouseEvent | KeyboardEvent, tab: Tab) {
    e.preventDefault();
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const at = e instanceof MouseEvent && e.clientX ? { x: e.clientX, y: e.clientY } : { x: r.left + 8, y: r.bottom };
    const others = tabs.list.filter((t) => t.key !== tab.key).map((t) => t.key);
    menu = {
      ...at,
      label: t('main.menu.tab', { name: tab.title }),
      back: e.currentTarget instanceof HTMLElement ? e.currentTarget.querySelector<HTMLElement>('button') : null,
      items: [
        { label: t('main.reconnect'), icon: 'refresh', action: () => tabs.reconnect(tab.key), disabled: isAddonHost(tab.host) },
        { ...keyed(t('main.duplicate'), 'duplicate'), icon: 'copy', action: () => tabs.duplicate(tab.key, false), disabled: isAddonHost(tab.host) },
        { label: t('main.duplicateBeside'), icon: 'columns', action: () => tabs.duplicate(tab.key, true), disabled: tabs.shown.length >= MAX_PANES || isAddonHost(tab.host) },
        'separator',
        ...(tab.rdp ? [] : [tab.watchQuiet
          ? { label: t('main.noWatch'), icon: 'coffee' as const, action: () => (tab.watchQuiet = false) }
          : { label: t('main.watchQuiet'), icon: 'coffee' as const, action: () => watchQuiet(tab) }]),
        ...(tab.log ? [tab.log.on
          ? { label: t('main.stopLog'), icon: 'record' as const, action: tab.log.toggle }
          : { label: t('main.startLog'), icon: 'record' as const, action: tab.log.toggle }] : []),
        ...(tab.popout ? [{ label: t(tab.popout.away ? 'session.rdp.back' : 'main.ownWindow'), icon: tab.popout.away ? 'popIn' as const : 'popOut' as const, action: tab.popout.toggle }] : []),
        ...(tab.monitors ? [{ label: t(tab.monitors.on ? 'session.rdp.oneMonitor' : 'session.rdp.allMonitors'), icon: 'monitor' as const, action: tab.monitors.toggle }] : []),
        { label: t('main.editHost'), icon: 'pencil', action: () => (editor = { kind: 'edit', id: tab.host }), disabled: !index.has(tab.host) },
        'separator',
        { ...keyed(t('main.close'), 'closeTab'), icon: 'x', action: () => tabs.close(tab.key) },
        { label: t('main.closeOthers'), action: () => others.forEach((k) => tabs.close(k)), disabled: !others.length },
      ],
    };
    if (tabs.groupOf(tab.key) >= 0) {
      menu.items.splice(3, 0, { label: t('main.detach'), icon: 'ungroup', action: () => tabs.detach(tab.key) });
    }
  }

  /** Arrows, Home and End move between the tab bar's entries (Enter or Space then opens one). */
  let tabStrip: HTMLDivElement | undefined;
  /** A tab closed (or moved): the others glide to their new places instead of jumping (FLIP:
   *  where each was before the change, then from there to where it is). */
  let tabLefts = new Map<Element, number>();
  $effect.pre(() => {
    void tabs.bar.length; void tabs.bar.map((i) => ('tab' in i ? i.tab.key : i.group));
    if (tabStrip) tabLefts = new Map([...tabStrip.children].map((el) => [el, el.getBoundingClientRect().left]));
  });
  $effect(() => {
    void tabs.bar.length; void tabs.bar.map((i) => ('tab' in i ? i.tab.key : i.group));
    if (!tabStrip || still()) return;
    const duration = ms(tabStrip);
    for (const el of tabStrip.children) {
      const was = tabLefts.get(el);
      const dx = was === undefined ? 0 : was - el.getBoundingClientRect().left;
      if (Math.abs(dx) > 1) el.animate([{ transform: `translateX(${dx}px)` }, { transform: 'none' }], { duration, easing: 'cubic-bezier(0.33, 1, 0.68, 1)' });
    }
  });
  /** More tabs than fit: arrows on both sides, each off at its end of the strip. */
  let scrolled = $state({ over: false, left: false, right: false });
  function measureTabs() {
    if (!tabStrip) return;
    const max = tabStrip.scrollWidth - tabStrip.clientWidth;
    scrolled = { over: max > 1, left: tabStrip.scrollLeft > 1, right: tabStrip.scrollLeft < max - 1 };
  }
  $effect(() => {
    void tabs.bar.length; void tabs.bar.map((i) => ('tab' in i ? i.tab.key : i.group));
    if (!tabStrip) return;
    // The strip and every entry: a renamed host or a resized window changes what fits.
    // A narrower strip (arrows or a button appeared) must not hide the chosen tab. Only its width:
    // a renamed tab must not undo scrolling by hand.
    let width = tabStrip.clientWidth;
    const sizes = new ResizeObserver(() => {
      if (tabStrip && tabStrip.clientWidth !== width) {
        width = tabStrip.clientWidth;
        showActiveTab();
      }
      measureTabs();
    });
    sizes.observe(tabStrip);
    for (const el of tabStrip.children) sizes.observe(el);
    measureTabs();
    return () => sizes.disconnect();
  });
  function scrollTabs(side: -1 | 1) {
    tabStrip?.scrollBy({ left: side * tabStrip.clientWidth * 0.8, behavior: still() ? 'auto' : 'smooth' });
  }
  /** The wheel scrolls the (scrollbar-less) tab strip sideways. */
  function tabWheel(e: WheelEvent) {
    if (tabStrip && e.deltaX === 0 && e.deltaY !== 0) tabStrip.scrollLeft += e.deltaY;
  }
  /** The whole entry with its close button, after it has its width; scroll-padding keeps it clear of the buttons. */
  const showActiveTab = () => requestAnimationFrame(() => tabStrip?.querySelector('[role="tab"][aria-selected="true"]')?.closest('.tab')
    ?.scrollIntoView({ inline: 'nearest', block: 'nearest' }));
  $effect(() => {
    void [tabs.active, tabs.view, tabs.bar.length];
    showActiveTab();
  });

  /** The menu of a split's entry in the tab bar. */
  function groupMenu(e: MouseEvent, g: number) {
    e.preventDefault();
    const keys = leaves(tabs.groups[g]);
    // From the keyboard (menu key, Shift+F10) there is no pointer: under the entry.
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    menu = {
      ...(e.clientX ? { x: e.clientX, y: e.clientY } : { x: r.left + 8, y: r.bottom }), label: t('main.menu.group'),
      back: e.currentTarget instanceof HTMLElement ? e.currentTarget.querySelector<HTMLElement>('button') : null,
      items: [
        { label: t('main.showGroup'), action: () => tabs.selectGroup(g) },
        { label: t('main.ungroup'), action: () => tabs.ungroup(g) },
        'separator',
        { label: t('main.closeGroup', { n: keys.length }), action: () => keys.forEach((k) => tabs.close(k)) },
      ],
    };
  }

  /** Hosts inside a folder (with subfolders), in tree order. */
  const hostsIn = (n: TreeNode) => hostsOf(n.children).map((h) => h.id);

  /** Every host of the folder (up to 16) in new tabs, in an even grid. */
  function connectAll(n: TreeNode) {
    const all = hostsIn(n);
    tabs.openGrid(all);
    if (all.length > MAX_PANES) error = t('main.tooMany', { n: all.length });
  }

  /** Opens (`open`) or closes every folder of the tree. */
  function expandAll(open: boolean) {
    const walk = (list: TreeNode[]) => list.forEach((c) => {
      if (c.proxmox) tree.showMachines(c.id, open);
      if (!c.folder) return;
      if (open) tree.expanded.add(c.id);
      else tree.expanded.delete(c.id);
      walk(c.children);
    });
    walk(nodes);
  }

  /** Selects the host in the tree: opens its folders and the panel. */
  function showInTree(host: string, openPanel = true) {
    if (openPanel && !sidebarOpen) toggleSidebar();
    for (const p of ancestors(host, (id) => index.get(id)?.parent)) tree.expanded.add(p);
    tree.selected = host;
    setTimeout(() => document.querySelector(`[data-node="${host}"]`)?.scrollIntoView({ block: 'nearest' }));
  }

  // A tab chosen: its host is selected in the tree (its folders open), the panel stays as it is.
  $effect(() => {
    // Reads only the chosen tab: closing another one must not move the selection (`find` scans the list).
    const key = tabs.active;
    const host = key === null ? undefined : untrack(() => tabs.find(key)?.host);
    if (host) untrack(() => index.has(host) && showInTree(host, false));
  });

  async function copyText(text: string) {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      error = t('main.copyFailed');
    }
  }

  /** Asks before deleting a host or a folder; open sessions to it keep running. */
  let ask = $state<{ title: string; text: string; ok: string; action: () => void } | null>(null);
  function askRemove(id: string) {
    const n = index.get(id);
    if (!n) return;
    const find = (list: TreeNode[]): TreeNode | undefined => list.find((x) => x.id === id) ?? list.map((x) => find(x.children)).find(Boolean);
    const node = find(nodes);
    const inside = node ? hostsIn(node).length : 0;
    ask = n.folder
      ? {
          title: t('main.removeFolder.title'),
          text: t('main.removeFolder.text', { name: n.name, inside: inside ? t('main.removeFolder.inside', { n: inside }) : '' }),
          ok: t('main.removeFolder.ok'),
          action: () => run(() => api.remove(id)),
        }
      : {
          title: t('main.removeHost.title'),
          text: t('main.removeHost.text', { name: n.name }),
          ok: t('main.removeHost.ok'),
          action: () => run(() => api.remove(id)),
        };
  }

  function closeMenu() {
    const back = menu?.back;
    const inMenu = !!document.activeElement?.closest('[role=menu]');
    menu = null;
    // The focus goes back to the row the menu was opened from (a click elsewhere then moves it there).
    if (inMenu && back?.isConnected) back.focus();
  }

  // The card goes with anything that covers or moves its row.
  $effect(() => {
    void [menu, locked, sidebarOpen, isFull, nodes, tree.filter, editor];
    untrack(() => tree.unhint());
  });

  const index = $derived.by(() => {
    const m = new Map<string, { parent: string | null; folder: boolean; name: string; address: string | null; protocol: TreeNode['protocol']; tabColor: TreeNode['tabColor']; proxmox: boolean }>();
    const walk = (list: TreeNode[], parent: string | null) =>
      list.forEach((n) => {
        m.set(n.id, { parent, folder: n.folder, name: n.name, address: n.address, protocol: n.protocol, tabColor: n.tabColor, proxmox: n.proxmox });
        walk(n.children, n.id);
      });
    walk(nodes, null);
    return m;
  });
  /** Folders an item can go into ("Produkcja / Linux"), in tree order, without `skip` and what is
   *  inside it (a folder cannot go into itself). */
  function folderChoices(skip: string | null): { id: string; label: string }[] {
    const out: { id: string; label: string }[] = [];
    const walk = (list: TreeNode[], path: string) =>
      list.forEach((n) => {
        if (!n.folder || n.id === skip) return;
        const label = path ? `${path} / ${n.name}` : n.name;
        out.push({ id: n.id, label });
        walk(n.children, label);
      });
    walk(nodes, '');
    return out;
  }
  /** Hosts (no folders) for the bastion lists of the editors. */
  const hostList = $derived([...index].filter(([, n]) => !n.folder).map(([id, n]) => ({ id, name: n.name })));

  /** A tab in words: name, protocol and address, state, colour (not only shown by colour). */
  function tabAbout(tab: Tab): string {
    const state = t(({ connecting: 'main.about.connecting', waiting: 'main.state.waiting', open: 'main.about.open', closed: 'main.state.closed', error: 'main.state.error' } as const)[tab.status]);
    const color = Object.values(TAB_COLORS).find((c) => c.css && c.css === tab.color);
    const act = tab.activity === 'bell' ? t('main.about.bell') : tab.activity === 'quiet' ? t('main.about.quiet') : tab.activity === 'output' ? t('main.about.output')
      : tab.watchQuiet ? t('main.about.watching') : '';
    return [`${tab.title}: ${tab.protocol} ${tab.address}`, state, act, color && t('main.colorOf', { color: color.label.toLowerCase() }), tab.warning, certWarning(tab.certUntil, nowSec())]
      .filter(Boolean).join(', ');
  }


  /** A tab (or a pane's header) being dragged; where it would land on the session area. */
  let tabDrag = $state<number | null>(null);
  let dropZone = $state<Zone | null>(null);
  /** Tab bar: the dragged tab would go before this one (`-1`: at the end). */
  let tabBefore = $state<number | null>(null);

  function startTabDrag(e: DragEvent, key: number) {
    e.dataTransfer?.setData('application/x-mrm-tab', String(key));
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
    // After the drag has started: the drop layer then covers the views (and the header).
    setTimeout(() => (tabDrag = key));
  }
  /** A split's entry dragged along the tab bar (only reorders; it is not dropped on panes). */
  let groupDrag = $state<number | null>(null);
  function startGroupDrag(e: DragEvent, g: number) {
    e.dataTransfer?.setData('application/x-mrm-group', String(g));
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
    setTimeout(() => (groupDrag = g));
  }
  const barDrag = () => tabDrag !== null || groupDrag !== null;
  /** Over an entry of the tab bar: what is dragged would go before tab `before`. */
  function barOver(e: DragEvent, before: number) {
    if (!barDrag()) return;
    e.preventDefault();
    e.stopPropagation();
    tabBefore = before;
  }
  function barDrop(e: DragEvent, before: number) {
    if (!barDrag()) return;
    e.preventDefault();
    e.stopPropagation();
    if (tabDrag !== null) tabs.move(tabDrag, before);
    else if (groupDrag !== null) tabs.moveGroup(groupDrag, before);
    endTabDrag();
  }
  function endTabDrag() {
    groupDrag = null;
    tabDrag = null;
    dropZone = null;
    tabBefore = null;
  }

  /** Where a tab dragged over the session area would land. */
  function zoneAt(e: DragEvent): Zone {
    const box = views.getBoundingClientRect();
    return tabs.zoneAt((e.clientX - box.left) / box.width, (e.clientY - box.top) / box.height);
  }

  /** A host dragged from the tree (folders are only moved within the tree). */
  const hostDrag = $derived(tree.dragging && index.get(tree.dragging)?.folder === false ? tree.dragging : null);

  /** Drags the divider of the split at `path` (its part of the area is `rect`). */
  function dragDivider(e: PointerEvent, path: string, dir: 'row' | 'column', [l, t, rr, b]: Rect) {
    if (e.button !== 0) return;
    const bar = e.currentTarget as HTMLElement;
    bar.setPointerCapture(e.pointerId);
    follow(bar, (m) => {
      if (!tabs.layout) return;
      const box = views.getBoundingClientRect();
      const ratio = dir === 'row'
        ? ((m.clientX - box.left) / box.width - l) / (rr - l)
        : ((m.clientY - box.top) / box.height - t) / (b - t);
      tabs.layout = setRatio(tabs.layout, path, ratio);
    });
  }

  function dividerKey(e: KeyboardEvent, path: string, ratio: number) {
    const step = { ArrowLeft: -0.05, ArrowUp: -0.05, ArrowRight: 0.05, ArrowDown: 0.05 }[e.key];
    if (step === undefined || !tabs.layout) return;
    e.preventDefault();
    tabs.layout = setRatio(tabs.layout, path, clampRatio(ratio + step));
  }

  function edit() {
    if (tree.selected) editor = { kind: 'edit', id: tree.selected };
  }

  /** The library of saved commands (Ustawienia → Polecenia). */
  let snippets = $state<Snippet[]>([]);
  /** Hosts and folders a command can be limited to. */
  const targets = $derived([...index].map(([id, n]) => ({ id, name: n.name, folder: n.folder })));
  /** Commands for a host: everywhere, for the host, or for a folder it is in. */
  function snippetsFor(host: string): Snippet[] {
    const up = new Set<string>();
    for (let id: string | null = host; id; id = index.get(id)?.parent ?? null) up.add(id);
    return snippets.filter((s) => !s.target || up.has(s.target));
  }
  /** A command not yet approved on this computer, waiting for the answer. */
  let snippetAsk = $state<{ s: Snippet; to: string; send: () => void } | null>(null);
  const sendingTo = (tab: Tab) => tabs.broadcast && reachesMany(group(), tab.key)
    ? t('main.snippets.toShared', { n: sharedPanes() }) : t('main.snippets.to', { name: tab.title });
  /** Sends a saved command to the tab (and, when writing to all panes, to the others too). */
  function sendSnippet(tab: Tab, s: Snippet) {
    const others = tabs.broadcast && group().includes(tab.key) ? group() : [];
    const send = snippetSend(s, tab.key, others, (k) => tabs.find(k));
    if (s.approved) send();
    else snippetAsk = { s: { ...s }, to: sendingTo(tab), send };
  }
  function snippetQuestion({ s, to }: { s: Snippet; to: string }): string {
    const target = !s.target ? t('settings.snippets.all') : index.get(s.target)?.name ?? t('settings.snippets.gone');
    return [to, `${t('settings.snippets.for')}: ${target}`, t(s.enter ? 'main.snippets.enterYes' : 'main.snippets.enterNo')].join('\n');
  }
  async function answerSnippet(yes: boolean) {
    const a = snippetAsk;
    snippetAsk = null;
    if (!yes || !a) return;
    try {
      await approveAndSend(a.s, a.send, api.snippetApprove);
    } catch (e) {
      error = String(e);
    }
    try {
      snippets = await api.snippets();
    } catch { /* the old list asks again */ }
  }
  function snippetMenu(b: HTMLElement) {
    const r = b.getBoundingClientRect();
    const tab = tabs.find(tabs.active ?? -1);
    if (!tab) return;
    const list = snippetsFor(tab.host);
    menu = {
      x: r.left, y: r.bottom + 4, label: t('main.snippets'), back: b,
      items: [
        { heading: sendingTo(tab) },
        ...list.map((s) => ({ label: s.name, action: () => sendSnippet(tab, s), disabled: !tab.write })),
        ...(list.length ? [] : [{ heading: t('main.snippets.none') }]),
        'separator' as const,
        { label: t('main.snippets.manage'), action: () => (settings = 'polecenia') },
      ],
    };
  }

  /** The session's own buttons, on its host bar. */
  function sessionActions(tab: Tab): PaneAction[] {
    const pick = () => (tabs.active = tab.key);
    const { files, addons: panel } = tab;
    const list: PaneAction[] = [];
    if (files) list.push({ label: t('main.files'), tip: t('main.files.tip'), icon: 'folder', pressed: files.open,
      run: () => { pick(); if (!files.open) tab.notes = false; files.toggle(); } });
    if (addons.length && panel) list.push({ label: t('addons.button'), tip: t('addons.button'), icon: 'puzzle', pressed: panel.open,
      run: () => { pick(); if (!panel.open) tab.notes = false; panel.toggle(); } });
    if (index.has(tab.host)) list.push({ label: t('main.notes'), tip: withKeys(t('main.notes'), 'notes'), icon: 'note', pressed: !!tab.notes,
      run: () => { pick(); if (tab.notes) closeNotes(tab); else openNotes(tab); } });
    if (tab.rdp === false) list.push({ label: t('main.snippets'), tip: t('main.snippets.tip'), icon: 'terminal', expanded: menu?.label === t('main.snippets'),
      run: (b) => { pick(); snippetMenu(b); } });
    return list;
  }
  /** A narrow pane: the same buttons in one menu. */
  function paneMenu(tab: Tab, b: HTMLElement) {
    const r = b.getBoundingClientRect();
    menu = {
      x: r.left, y: r.bottom + 4, label: t('main.pane.more'), back: b,
      // The next menu (commands) opens after this one is gone.
      items: sessionActions(tab).map((a) => ({ label: a.label, icon: a.icon, checked: a.pressed, action: () => void tick().then(() => a.run(b)) })),
    };
  }
  function openMeters(tab: Tab, addon: string) {
    tabs.active = tab.key;
    feed.choose(addon);
    if (!tab.addons!.open) { tab.notes = false; tab.addons!.toggle(); }
  }

  const quietTimers = new Map<number, ReturnType<typeof setTimeout>>();
  function watchQuiet(tab: Tab) {
    tab.watchQuiet = true;
    restartQuiet(tab);
  }
  function restartQuiet(tab: Tab) {
    clearTimeout(quietTimers.get(tab.key));
    quietTimers.set(tab.key, setTimeout(() => {
      const now = tabs.find(tab.key);
      if (!now?.watchQuiet) return;
      now.watchQuiet = false;
      now.activity = 'quiet';
      say(t('main.quiet', { name: now.title }));
      api.attention().catch(() => {});
      tell('quiet', now.title, t('main.notify.quiet'));
    }, notifyPrefs().quietSecs * 1000));
  }
  /** A session that was open and no longer is, or one that asks something: told to a user
   *  who is elsewhere (the backend checks the window's focus). */
  function status(tab: Tab, s: TabStatus) {
    const ended = tab.status === 'open' && s !== 'open';
    if (s === 'waiting' && tab.status !== 'waiting') tell('waiting', tab.title, t('main.notify.waiting'));
    // A server that keeps dropping notifies once, until the tab is looked at (as the bell).
    else if (ended && !tab.endedTold) {
      tab.endedTold = !windowFocused;
      tell('ended', tab.title, t('main.notify.ended'));
    }
    tab.status = s;
  }
  function output(tab: Tab) {
    if (!tabs.shown.includes(tab.key) && !tab.activity) tab.activity = 'output';
    if (tab.watchQuiet) restartQuiet(tab);
  }
  /** The window is in front (a bell in the tab in view is then already seen). */
  let windowFocused = $state(document.hasFocus());
  let flashed = 0;
  function bell(tab: Tab) {
    // A server that keeps ringing notifies once, until the tab is looked at.
    if ((tab.key === tabs.active && windowFocused) || tab.activity === 'bell') return;
    tab.activity = 'bell';
    tell('bell', tab.title, t('main.notify.bell'));
    // One limit for all tabs: several ringing servers must not flood the system.
    if (Date.now() - flashed < 3000) return;
    flashed = Date.now();
    api.attention().catch(() => {});
  }
  // Looked at: the marks go (new data once on screen, a bell or "quiet" once selected).
  $effect(() => {
    for (const k of tabs.shown) {
      const t = tabs.find(k);
      if (t?.activity === 'output' || (t?.activity && k === tabs.active && windowFocused)) t.activity = undefined;
      if (t?.endedTold && k === tabs.active && windowFocused) t.endedTold = false;
    }
  });

  /** Terminal panes on screen (RDP panes never get shared typing). */
  const terminalPanes = () => tabs.shown.filter((k) => tabs.find(k)?.rdp === false);
  /** The panes typing goes to: terminal panes on screen the user did not leave out. */
  const group = () => terminalPanes().filter((k) => tabs.find(k)?.listen === true);
  const sharedPanes = () => group().length;
  /** A Telnet pane among them: what is typed (also a password for sudo) goes there unencrypted. */
  const sharedTelnet = () => group().some((k) => tabs.find(k)?.protocol === 'Telnet');
  /** Sharing is on, but typing stays in the pane with the keyboard (left out, a desktop, or the only one chosen). */
  const alone = $derived.by(() => {
    const tab = tabs.broadcast ? tabs.find(tabs.active ?? -1) : undefined;
    return tab && !reachesMany(group(), tab.key) ? tab.title : null;
  });
  /** What is typed in pane `from` goes to the other chosen panes, as typed there. */
  function share(from: number, data: string, how?: 'paste' | 'exact') {
    for (const k of group()) if (k !== from) tabs.find(k)?.write?.(data, how);
  }
  const peersAsSent = (from: number, text: string) => group().filter((k) => k !== from).map((k) => tabs.find(k)?.asSent?.(text) ?? Promise.resolve(null));
  /** Starts typing to several panes, all terminal panes on screen chosen. */
  function startSharing() {
    for (const k of terminalPanes()) { const t = tabs.find(k); if (t) t.listen = true; }
    tabs.broadcast = true;
  }
  // Only while panes are on screen side by side.
  $effect(() => { if (tabs.broadcast && terminalPanes().length < 2) tabs.broadcast = false; });
  // Turned off, the choice goes too: a pane added later must not be in it when it is turned on again.
  $effect(() => {
    if (!tabs.broadcast) untrack(() => { for (const t of tabs.list) if (t.listen) t.listen = undefined; });
  });

  /** How the panes lie: splits all one way (side by side, one under another) or both (a grid). */
  const layoutKind = $derived.by(() => {
    const dirs = new Set<string>();
    const walk = (n: Layout) => { if (!('tab' in n)) { dirs.add(n.dir); walk(n.a); walk(n.b); } };
    if (tabs.layout) walk(tabs.layout);
    return dirs.size === 0 ? 'single' : dirs.size > 1 ? 'grid' : dirs.has('row') ? 'row' : 'column';
  });
  /** The layout of the session area in words, for its button. */
  const layoutName = $derived(t(`main.layout.${layoutKind}`) + (tabs.layout ? ` (${tabs.shown.length})` : ''));
  function layoutMenu(e: MouseEvent) {
    const b = e.currentTarget as HTMLElement;
    const r = b.getBoundingClientRect();
    const full = tabs.shown.length >= MAX_PANES;
    menu = {
      x: r.right - 320, y: r.bottom + 4, label: t('main.layout.menu'), back: b,
      items: [
        { label: t('main.layout.singleItem'), help: t('main.layout.singleHelp'), keys: shortcuts.label('layoutSingle'), panes: [1, 1], checked: layoutKind === 'single', action: () => (tabs.layout = null) },
        { label: t('main.layout.rowItem'), help: t('main.layout.rowHelp'), keys: shortcuts.label('layoutRow'), panes: [2, 1], checked: layoutKind === 'row', action: () => tabs.split('row'), disabled: full },
        { label: t('main.layout.columnItem'), help: t('main.layout.columnHelp'), keys: shortcuts.label('layoutColumn'), panes: [1, 2], checked: layoutKind === 'column', action: () => tabs.split('column'), disabled: full },
        { label: t('main.layout.gridItem'), help: t('main.layout.gridHelp'), keys: shortcuts.label('layoutGrid'), panes: [2, 2], checked: layoutKind === 'grid', action: () => tabs.grid(), disabled: tabs.list.length < 2 },
        'separator',
        { label: t('main.workspace.save'), icon: 'plus', action: () => (workspaceAsk = true), disabled: !tabs.list.some((x) => saveable(x.host)) },
        ...(spaces.length ? [
          { label: t('main.workspace.open'), submenu: spaces.map((w) => ({ label: w.name, action: () => openWorkspace(w), disabled: !w.tabs.some(hasHost) })) },
          { label: t('main.workspace.remove'), submenu: spaces.map((w) => ({ label: w.name, action: () => askRemoveWorkspace(w.name) })) },
        ] : []),
        'separator',
        { heading: t('main.layout.drag') },
      ],
    };
  }

  /** Addons allowed to run. Read beside the tree: a broken addons file must not hide the hosts. */
  let addons = $state<Addon[]>([]);
  function readAddons() {
    api.addons().then((l) => (addons = l.installed.filter((a) => a.state === 'ready')), () => (addons = []));
  }

  async function reload() {
    forgetAnswers();
    readAddons();
    try {
      [nodes, snippets] = await Promise.all([api.tree(), api.snippets()]);
      if (tree.selected && !index.has(tree.selected)) tree.selected = null;
      // A desktop has no look of its own to tell of a folder's new colour (terminals do).
      for (const t of tabs.list) {
        const n = t.rdp ? index.get(t.host) : undefined;
        if (n) t.color = n.tabColor ? TAB_COLORS[n.tabColor].css : null;
      }
    } catch (e) {
      error = String(e);
    }
  }

  async function run(action: () => Promise<unknown>) {
    error = '';
    try {
      await action();
    } catch (e) {
      error = String(e);
      await checkConflict();
    }
    await reload();
  }

  reload();

  /** New items go into `into`, or else into the selected folder, or next to the selected host. */
  function create(folder: boolean, into?: string | null) {
    const sel = tree.selected ? index.get(tree.selected) : undefined;
    const parent = into !== undefined ? into : !sel ? null : sel.folder ? tree.selected : sel.parent;
    if (parent) tree.expanded.add(parent);
    editor = { kind: 'new', folder, parent };
  }

  // Machines under the Proxmox hosts: read while unlocked and the window is seen, again 30 s
  // after each answer, 5 min after a failure (a refused token every 30 s gets an address banned
  // by fail2ban). Never answers a question: a host that needs one says so in its row, and
  // closing the Proxmox window (where it is answered) reads at once.
  const pveIds = $derived([...index].filter(([, n]) => n.proxmox).map(([id]) => id).join());
  let readMachines = (_host: string) => {};
  $effect(() => {
    void proxmoxFor;
    const ids = pveIds ? pveIds.split(',') : [];
    if (locked) {
      tree.machines = {};
      return;
    }
    let current = true;
    const timers = new Map<string, ReturnType<typeof setTimeout>>();
    const reading = new Set<string>();
    const load = async (id: string) => {
      if (!current || document.hidden || reading.has(id)) return;
      reading.add(id);
      let found: Machines;
      try {
        found = { vms: sortVms(await api.proxmoxVms(id, {})) };
      } catch (e) {
        const p = e as ProxmoxError;
        found = { note: p?.kind && p.kind !== 'cancelled' ? p.kind : 'failed', message: said(e) };
      }
      reading.delete(id);
      if (!current) return;
      tree.machines[id] = found;
      clearTimeout(timers.get(id));
      timers.set(id, setTimeout(load, 'note' in found ? 300_000 : 30_000, id));
    };
    const all = () => ids.forEach(load);
    readMachines = load;
    untrack(all);
    document.addEventListener('visibilitychange', all);
    return () => {
      current = false;
      timers.forEach(clearTimeout);
      document.removeEventListener('visibilitychange', all);
    };
  });

  const hostsWith = (protocol: Direct) => [...index].filter(([, n]) => !n.folder && n.protocol === protocol).map(([id]) => id);
  /** A new host for a machine, in its Proxmox host's folder. */
  function newMachineHost(server: string, preset: HostPreset) {
    editor = { kind: 'new', folder: false, parent: index.get(server)?.parent ?? null, preset };
  }
  function openMachine(server: string, v: ProxmoxVm) {
    if (v.status !== 'stopped') tabs.connect(consoleHost({ host: server, vm: v.vm, type: v.type, name: v.name }));
  }
  /** A question (the server or its certificate) is answered in the Proxmox window. */
  const inWindow = (server: string) => async () => {
    if (!locked) proxmoxFor = server;
    return false;
  };
  async function directMachine(server: string, v: ProxmoxVm, protocol: Direct) {
    error = '';
    try {
      const found = await directTo(api, hostsWith(protocol), server, v, protocol, inWindow(server));
      if (locked) return;
      if (typeof found === 'string') tabs.connect(found);
      else if (found) newMachineHost(server, found);
    } catch (e) {
      error = said(e);
    }
  }
  async function powerMachine(server: string, v: ProxmoxVm, action: ProxmoxAction) {
    error = '';
    try {
      // The system window of the backend asks first.
      if (!(await answering((a) => api.proxmoxPower(server, v.vm, action, a), inWindow(server)))) return;
      readMachines(server);
      // Proxmox only starts a task: the state changes a moment later.
      setTimeout(() => readMachines(server), 4000);
    } catch (e) {
      error = said(e);
    }
  }
  tree.pve = {
    open: openMachine,
    window: (server) => (proxmoxFor = server),
    menu: (e, server, v) => {
      const back = e.currentTarget as HTMLElement;
      const r = back.getBoundingClientRect();
      const at = e instanceof MouseEvent && e.clientX ? { x: e.clientX, y: e.clientY } : { x: r.left + 16, y: r.bottom };
      menu = {
        ...at, back, label: t('main.menu.of', { name: v.name || v.vm }),
        items: [
          ...connectItems(v, () => openMachine(server, v), (p) => void directMachine(server, v, p)),
          'separator',
          ...ACTIONS[v.status].map((a): MenuItem => ({
            label: t(`main.proxmox.${a}`), icon: a === 'start' ? 'arrowRight' : 'x', danger: a === 'stop', action: () => void powerMachine(server, v, a),
          })),
        ],
      };
    },
  };

  async function lock() {
    editor = null;
    await api.lock();
    onlock();
  }

  /** A menu entry: the keys as a chip at the end, the full "label (keys)" as the accessible name. */
  function keyed(label: string, id: ActionId, more?: string): { label: string; keys?: string; name?: string } {
    const keys = shortcuts.label(id);
    return keys ? { label, keys, name: withKeys(label, id, more) } : { label, name: more ? `${label} (${more})` : undefined };
  }

  /** A menu entry with fixed keys (not remappable): the chip at the end, the full name for screen readers. */
  function fixed(label: string, keys: string): { label: string; keys: string; name: string } {
    return { label, keys, name: `${label} (${keys})` };
  }

  /** "Zablokuj plik (Ctrl Shift L)": a label with the action's keys, when it has any. */
  function withKeys(label: string, id: ActionId, more?: string): string {
    const keys = [shortcuts.label(id), more].filter(Boolean).join(', ');
    return keys ? `${label} (${keys})` : label;
  }

  /** The tab whose terminal or remote desktop has the keyboard (`null`: the page's own parts). */
  let sessionFocus = $state<number | null>(null);
  function focusIn(e: FocusEvent) {
    const el = e.target as Element;
    const key = el.closest?.('.xterm, canvas') ? (el.closest('.slot') as HTMLElement | null)?.dataset.key : undefined;
    sessionFocus = key === undefined ? null : Number(key);
  }
  // The embedded client has no DOM focus: the page loses it, so "active embed, window not focused" counts.
  const focusedTab = $derived(sessionFocus ?? (!windowFocused && tabs.find(tabs.active ?? -1)?.embedded ? tabs.active : null));

  function onkeydown(e: KeyboardEvent) {
    // Most shortcuts work only outside a session: in a terminal or a remote desktop every key
    // belongs to the server (decision of the user, 2026-12-04), so nothing overlaps (e.g. Ctrl+L
    // clears the screen there). Moving between tabs and panes, duplicating and closing work there
    // too (`EVERYWHERE`, 2026-12-08): the session lets those keys through to here.
    if ((e.target as Element | null)?.closest?.('.xterm, canvas') && !shortcuts.everywhere(e)) return;
    // Under the lock screen none (it is typed into the password field).
    if (locked) return;
    const id = shortcuts.match(e);
    if (!id) return;
    // In a dialog (host editor, Settings, import, a question, any open <dialog>) only locking
    // and its own keys work.
    const inDialog = !!(e.target as Element | null)?.closest?.('dialog[open]');
    if ((editor || settings || importing || exporting || workspaceAsk || tunnelsOpen || ask || snippetAsk || showConflict || notesFor || proxmoxFor || palette || linkAsk || inDialog) && id !== 'lock') return;
    const full = tabs.shown.length >= MAX_PANES;
    const act: Record<ActionId, () => void> = {
      search: openPalette,
      find: () => {}, // a terminal tab's own (Terminal.svelte)
      newHost: () => create(false),
      settings: () => (settings ??= 'hosty'),
      lock: () => lock(),
      closeTab: () => tabs.active !== null && tabs.close(tabs.active),
      duplicate: () => tabs.active !== null && tabs.duplicate(tabs.active, false),
      nextTab: () => tabs.go(1),
      prevTab: () => tabs.go(-1),
      layoutSingle: () => (tabs.layout = null),
      layoutRow: () => !full && tabs.split('row'),
      layoutColumn: () => !full && tabs.split('column'),
      layoutGrid: () => tabs.list.length > 1 && tabs.grid(),
      nextPane: () => tabs.pane(1),
      prevPane: () => tabs.pane(-1),
      broadcast: () => (tabs.broadcast ? (tabs.broadcast = false) : terminalPanes().length >= 2 && startSharing()),
      sidebar: () => toggleSidebar(),
      notes: () => toggleNotes(),
    };
    e.preventDefault();
    act[id]();
  }

  /** "Zapisano host …": shown a few seconds under the tree (collapsed: beside the tabs) after the editor closes. */
  let saved = $state('');
  let savedTimer: ReturnType<typeof setTimeout> | undefined;
  onDestroy(() => {
    for (const t of quietTimers.values()) clearTimeout(t);
    clearTimeout(savedTimer);
    clearTimeout(slideTimer);
  });
  function say(message: string) {
    saved = message;
    clearTimeout(savedTimer);
    savedTimer = setTimeout(() => (saved = ''), 5000);
  }
  /** `connect`: the id of a host just added with "Dodaj i połącz". */
  async function closeEditor(changed: boolean, message?: string, connect?: string) {
    editor = null;
    if (message) say(message);
    if (changed) {
      settingsRevision.n++;
      await reload();
    }
    if (connect && index.get(connect) && !index.get(connect)?.folder) tabs.connect(connect);
  }
</script>

<svelte:window {onkeydown} onfocusin={focusIn} onfocusout={() => (sessionFocus = null)} onfocus={() => (windowFocused = true)} onblur={() => (windowFocused = false)} />

<!-- In one place at a time: under the tree, or (the column collapsed) right of the tabs. -->
{#snippet messages()}
  {#if conflictPending && !showConflict}
    <Message kind="warn" class="conflict" role="alert" text={t('main.conflict')}>
      {#snippet action()}<button type="button" onclick={() => (showConflict = true)}>{t('main.chooseVersion')}</button>{/snippet}
    </Message>
  {/if}
  {#if error}<Message kind="err" role="alert" text={error} onclose={() => (error = '')} />{/if}
  <div class="live" role="status">{#if saved}<Message kind="ok" text={saved} />{/if}</div>
  {#if fileState.notice}
    {const fix = $derived(fileState.fix === 'lock' || (fileState.fix === 'update' && update.version) ? fileState.fix : null)}
    <Message kind={fileState.fix ? 'warn' : 'info'} class="notice" role="status" text={fileState.notice} onclose={() => (fileState.notice = '')}
      action={fix ? repair : undefined} />
  {/if}
{/snippet}

{#snippet repair()}
  {#if fileState.fix === 'lock'}
    <button type="button" onclick={lock}>{t('main.lock')}</button>
  {:else if update.version}
    <button type="button" title={t('main.update.title')} onclick={openUpdate}>{t('main.update.get', { version: update.version })}</button>
  {/if}
{/snippet}

{#snippet sideToggle()}
    <button class="icon side-toggle" aria-controls="sidebar" aria-expanded={sidebarOpen}
      title={sidebarOpen ? t('main.hideTree') : `${t('main.showTree')} (Mugs ${version})`}
      aria-label={t(sidebarOpen ? 'main.hideTree' : 'main.showTree')} onclick={toggleSidebar}><Icon name="panel" size={16} /></button>
{/snippet}

{#snippet sessionCount()}
  {#if tabs.list.length}
    <span class="count" title="{sessionsAbout}&#10;{t('main.openSessions', { n: tabs.list.length })}">
      <Icon name="logo" size={14} /><span aria-hidden="true">{tabs.list.length}</span>
      {#if waiting}<span class="waiting" aria-hidden="true"><Icon name="clock" size={13} />{waiting}</span>{/if}
      <span class="sr-only">{sessionsAbout}</span>
    </span>
  {/if}
{/snippet}

<div class={['shell', { collapsed: !sidebarOpen, sliding, full: isFull, mac: macBar }]} style:--sidebar-w="{sidebarWidth}px" bind:clientWidth={winWidth}>
  <aside class="sidebar" id="sidebar" inert={!sidebarOpen || isFull} aria-hidden={!sidebarOpen || isFull}>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
    <div class="sizer" role="separator" tabindex="0" aria-orientation="vertical" aria-label={t('main.sidebar.width')}
      aria-valuenow={sidebarWidth} aria-valuemin={SIDEBAR_MIN} aria-valuemax={sidebarMax} title={t('main.sidebar.widthTip')}
      onpointerdown={dragSidebar} onkeydown={sidebarKey} ondblclick={() => setSidebarWidth(SIDEBAR_DEFAULT)}></div>
    <div class={['brand', brandUpd && 'with-upd', brandUpd && sidebarWidth < 290 && 'tight', brandUpd && sidebarWidth < 252 && 'tighter']} role="toolbar" aria-label={t('main.sidebar.hosts')}
      data-tauri-drag-region={chrome.custom ? 'deep' : undefined}>
      <!-- The system's bar already names the program, as does the menu bar on macOS. -->
      {#if chrome.custom && !macBar}
        <span class="logo" aria-hidden="true"><Icon name="logo" size={17} stroke={1.75} /></span>
        <span class="app-name">Mugs</span>
      {/if}
      {#if brandUpd}<button type="button" class="upd" title={updateAbout} aria-label={updateAbout} onclick={openUpdate}>{update.version}</button>{/if}
      <span class="spacer"></span>
      <button type="button" class="icon" title={t('main.thisComputer')} aria-label={t('main.thisComputer')} aria-haspopup="menu"
        aria-expanded={menu?.label === t('main.thisComputer')} onclick={computerMenu}><Icon name="terminal" /></button>
      <button type="button" class="icon" title={withKeys(t('main.newHost'), 'newHost')} aria-label={t('main.newHost')}
        onclick={() => create(false)}><Icon name="plus" /></button>
      <button class="icon" title={t('main.sidebar.moreTip')} aria-label={t('main.menu.tree')} aria-haspopup="menu"
        aria-expanded={menu?.label === t('main.menu.tree')} onclick={moreMenu}><Icon name="more" /></button>
    </div>
    <div class="find-row">
      <div class="search">
        <Icon name="search" size={14} />
        <input type="search" bind:value={tree.filter} placeholder={t('main.search')}
          aria-label={t('main.search.label')} maxlength="400" autocomplete="off" autocapitalize="off"
          spellcheck="false" onkeydown={searchKey} />
        {#if tree.filter}
          <button class="icon" type="button" title={t('main.search.all')} aria-label={t('main.search.clear')}
            onmousedown={(e) => e.preventDefault()} onclick={closeSearch}><Icon name="x" size={14} /></button>
        {/if}
      </div>
    </div>

    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <nav class={['tree', { drop: !!tree.drop && tree.drop.row === null }]} aria-label={t('main.tree.label')}
      onscroll={(e) => {
        tree.unhint();
        // Scrolled by the keyboard's own move: the focused row keeps its card.
        const row = document.activeElement;
        if (!(row instanceof HTMLElement) || !row.dataset.node || index.get(row.dataset.node)?.folder || !row.matches(':focus-visible')) return;
        const [r, box] = [row, e.currentTarget].map((el) => el.getBoundingClientRect());
        if (r.bottom > box.top && r.top < box.bottom) tree.hintSoon(row.dataset.node, row);
      }}
      onclick={(e) => { if (e.target === e.currentTarget) tree.selected = null; }}
      oncontextmenu={(e) => { if (!e.defaultPrevented) { tree.selected = null; openMenu(e, null); } }}
      onkeydown={(e) => {
        if (e.key === 'Escape') {
          if (tree.filter) endSearch();
          else tree.selected = null;
        }
        // On a machine's row these keys must not reach a host selected meanwhile.
        if ((e.target as Element).closest('.machine, .note')) return;
        if (e.key === 'F2') edit();
        if ((e.key === 'Delete' || (MAC && e.metaKey && e.key === 'Backspace')) && tree.selected) {
          e.preventDefault();
          askRemove(tree.selected);
        }
        if (e.altKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown') && tree.selected) {
          e.preventDefault();
          shift(tree.selected, e.key === 'ArrowUp' ? -1 : 1);
        }
        if (e.target === e.currentTarget && (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey))) openMenu(e, null);
      }}
      ondragover={(e) => {
        if (!tree.dragging) return;
        e.preventDefault();
        tree.drop = { parent: null, before: null, row: null, at: 'into' };
      }}
      ondrop={(e) => {
        if (!tree.dragging) return;
        e.preventDefault();
        // The empty area below the tree: to the end of the top level.
        tree.move(tree.dragging, null, null);
        tree.dragging = tree.drop = null;
      }}>
      {#if visible.length}
        <ul>
          {#each visible as node, i (node.id)}
            <TreeItem {node} depth={0} parent={null} next={visible[i + 1]?.id ?? null} {tree} />
          {/each}
        </ul>
      {:else if nodes.length}
        <p class="empty">{t('main.tree.noResults', { query: tree.filter })}</p>
      {:else}
        <p class="empty">{t('main.noHosts')}</p>
      {/if}
    </nav>
    <div class="msgs">{#if sidebarOpen}{@render messages()}{/if}</div>
    <div class="side-foot">
      <button class="icon" title={withKeys(t('main.settings'), 'settings')} aria-label={t('main.settings')} onclick={() => (settings = 'program')}><Icon name="settings" /></button>
      <span class="spacer">{#if sidebarOpen}{@render sessionCount()}{/if}</span>
      <button type="button" title={withKeys(t('main.lockFile'), 'lock', t('main.lockOutside'))} aria-label={t('main.lock')} onclick={lock}><Icon name="lock" size={14} />{#if sidebarWidth >= 260 || !tabs.list.length}{' '}{t('main.lock')}{/if}</button>
    </div>
  </aside>

  <!-- macOS: outside the bar of the tabs, whose colours it would take while typing into several panes. -->
  {#if macBar}{@render sideToggle()}{/if}
  <main class="sessions">
    <div class={['tabbar', { many: tabs.broadcast }]} data-tauri-drag-region={drag}>
    {#if !macBar}{@render sideToggle()}{/if}
    {#if scrolled.over}
      <button type="button" class="icon tab-arrow back" disabled={!scrolled.left} aria-label={t('main.tabbar.left')}
        title={t('main.tabbar.left')} onclick={() => scrollTabs(-1)}><Icon name="chevron" size={16} /></button>
    {/if}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="tabs" role="tablist" aria-label={t('main.sessions')} tabindex="-1" onwheel={tabWheel} onscroll={measureTabs} bind:this={tabStrip} data-tauri-drag-region={drag}
      ondragover={(e) => { if (barDrag()) { e.preventDefault(); tabBefore ??= -1; } }}
      ondragleave={(e) => { if (e.target === e.currentTarget) tabBefore = null; }}
      ondrop={(e) => barDrop(e, tabBefore ?? -1)}>
      {#each tabs.bar as item ('tab' in item ? item.tab.key : `g${item.tabs[0]?.key}`)}
        {#if 'tab' in item}
          <TabEntry {item} {tabs} {focusedTab} about={tabAbout} dragged={tabDrag === item.tab.key}
            dropBefore={tabBefore === item.tab.key && tabDrag !== item.tab.key}
            ondragstart={(e) => startTabDrag(e, item.tab.key)} ondragend={endTabDrag}
            oncontextmenu={(e) => tabMenu(e, item.tab)}
            onover={(e) => barOver(e, item.tab.key)} ondrop={(e) => barDrop(e, item.tab.key)} />
        {:else}
          <TabEntry {item} {tabs} {focusedTab} about={tabAbout} dragged={groupDrag === item.group}
            dropBefore={tabBefore === item.tabs[0]?.key && groupDrag !== item.group}
            ondragstart={(e) => startGroupDrag(e, item.group)} ondragend={endTabDrag}
            oncontextmenu={(e) => groupMenu(e, item.group)}
            onover={(e) => barOver(e, item.tabs[0]?.key ?? -1)} ondrop={(e) => barDrop(e, item.tabs[0]?.key ?? -1)} />
        {/if}
      {/each}
    </div>
    {#if scrolled.over}
      <button type="button" class="icon tab-arrow" disabled={!scrolled.right} aria-label={t('main.tabbar.right')}
        title={t('main.tabbar.right')} onclick={() => scrollTabs(1)}><Icon name="chevron" size={16} /></button>
    {/if}
      <button type="button" class="icon new-tab" title={withKeys(t('main.newTab'), 'search')} aria-label={t('main.newTab')}
        aria-haspopup="dialog" onclick={openPalette}><Icon name="plus" size={16} /></button>
      <!-- The empty part of the bar: it moves the window, and takes a tab dropped past the last one. -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="bar-space" data-tauri-drag-region={drag}
        ondragover={(e) => { if (barDrag()) { e.preventDefault(); tabBefore = -1; } }}
        ondragleave={() => (tabBefore = null)}
        ondrop={(e) => barDrop(e, -1)}></div>
      <div class="bar-msgs">{#if !sidebarOpen}{@render messages()}{/if}</div>
      {#if !tabs.broadcast && terminalPanes().length >= 2}
        <button type="button" class="layout-button" aria-pressed="false" onclick={startSharing} aria-label={t('main.broadcast.start')}
          title={t('main.broadcast.startTip')}>
          <Icon name="keyboard" size={16} /></button>
      {/if}
      {#if tabs.list.length}
        <button type="button" class="layout-button" aria-haspopup="menu" aria-expanded={menu?.label === t('main.layout.menu')}
          aria-label={t('main.layout', { name: layoutName })} title={t('main.layout', { name: layoutName })}
          onclick={layoutMenu}><Icon name={tabs.layout ? 'columns' : 'square'} size={16} />
          <Icon name="chevronDown" size={14} /></button>
      {/if}
      {#if tabs.broadcast}
        <div class="many-text" role="status" title={alone !== null ? t('main.broadcast.alone', { name: alone }) : t('main.broadcast.tip')}>
          <Icon name="keyboard" size={16} />
          <span class="many-main">{alone !== null ? t('main.broadcast.alone', { name: alone }) : t('main.broadcast.on', { n: sharedPanes() })}</span>
          {#if alone === null && sharedTelnet()}
            <span class="many-telnet" title={t('main.broadcast.telnet')}><Icon name="lockOpen" size={14} /><span>{t('main.broadcast.telnet')}</span></span>
          {/if}
        </div>
        <button type="button" class="many-off" onclick={() => (tabs.broadcast = false)}
          title={t('main.broadcast.off')} aria-label={t('main.broadcast.off')}>{t('main.broadcast.offShort')}<Icon name="x" size={13} /></button>
      {/if}
      {#if !sidebarOpen}{@render sessionCount()}{/if}
      {#if !sidebarOpen || macBar}
        {#if update.version}<button type="button" class="icon upd-icon" title={updateAbout} aria-label={updateAbout} onclick={openUpdate}><Icon name="download" size={16} /></button>{/if}
      {/if}
      {#if chrome.custom && !macBar}
        <span class="bar-sep" aria-hidden="true"></span>
        <WindowButtons />
      {/if}
    </div>
    <div class="views" bind:this={views}>
      {#each tabs.list as tab (tab.key)}
        {const pane = $derived(tabs.shown.indexOf(tab.key))}
        {const rect = $derived(tabs.layout ? tabs.geo.panes[pane]?.rect : undefined)}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class={['slot', { off: pane < 0 || (isFull && full !== tab.key), focus: !isFull && !!tabs.layout && tab.key === focusedTab, shared: tabs.broadcast && pane >= 0 && !tab.rdp && (alone === null ? tab.listen === true : tab.key === tabs.active) }]} data-key={tab.key} style:--tab-color={tab.color}
          style:inset={rect && full !== tab.key ? insetOf(rect) : '0'} onfocusin={() => { if (pane >= 0) tabs.active = tab.key; }}
          onpointerdown={(e) => { if (pane >= 0 && !inNotes(e)) tabs.active = tab.key; }}>
          <!-- Also for a tab not shown: its view keeps the size it will have. -->
          {#if full !== tab.key}
            <PaneHead {tab} split={!!tabs.layout && pane >= 0} focused={tab.key === tabs.active} sharing={tabs.broadcast} actions={sessionActions(tab)}
              onmore={(b) => paneMenu(tab, b)} onclose={() => tabs.close(tab.key)}
              ondragstart={(e) => startTabDrag(e, tab.key)} ondragend={endTabDrag} oncontextmenu={(e) => tabMenu(e, tab)}>
              {#snippet meters(wide: boolean)}
                {#if tab.status === 'open' && tab.addons}
                  {#each addons.filter((a) => a.views.some((v) => v.meters.length) && feed.onBar.includes(a.id)) as a (`${tab.addons.session}/${a.id}`)}
                    <AddonBar session={tab.addons.session} addon={a} seen={wide && pane >= 0 && !isFull} {locked} onopen={() => openMeters(tab, a.id)} />
                  {/each}
                {/if}
              {/snippet}
            </PaneHead>
          {/if}
          <div class={['pane-body', { over: !tab.embedded && tab.status === 'open' && !tab.warning }]}>
          <div class="pane-view">
          {#key tab.gen}
          {#if tab.protocol === 'VNC'}
            <VncView host={tab.host} {locked} active={pane >= 0 && (!isFull || full === tab.key)} keyboard={tab.key === tabs.active} full={full === tab.key} onfull={(on) => setFull(tab.key, on)} onstatus={(s) => status(tab, s)} ongiveup={() => tabs.close(tab.key)}
              onopened={(o) => { tab.connectedAt = o.connectedAt; tab.via = o.via; tab.warning = consoleTarget(tab.host) ? '' : t('main.vncPlain'); }} />
          {:else if tab.rdp}
            <RdpView place={rect?.join()} host={tab.host} {locked} muted={tab.muted} onsound={(on) => (tab.playing = on)} active={pane >= 0 && (!isFull || full === tab.key)} keyboard={tab.key === tabs.active} full={full === tab.key} shares={tab.shares} onfull={(on) => setFull(tab.key, on)} onpopout={(p) => (tab.popout = p)} onmonitors={(m) => (tab.monitors = m)} multimon={!!tab.allMonitors} onmultimon={(all) => (tab.allMonitors = all)} onstatus={(s) => status(tab, s)} ongiveup={() => tabs.close(tab.key)} onopened={(o) => { tab.connectedAt = o.connectedAt; tab.via = o.via; tab.embedded = o.embed !== null; tab.shares = !o.drives ? undefined : !o.external && o.embed === null ? 'folders' : 'drives'; }} />
          {:else}
            <Terminal host={tab.host} active={pane >= 0 && !isFull} keyboard={tab.key === tabs.active} {locked} trusted={tab.pasteTrusted} ontrust={() => (tab.pasteTrusted = true)} onstatus={(s) => status(tab, s)} ongiveup={() => tabs.close(tab.key)}
              onopened={(o) => { tab.connectedAt = o.connectedAt; tab.certUntil = o.certValidUntil; tab.via = o.via; tab.warning = o.protocol === 'telnet' ? t('main.telnetPlain') : o.legacySsh ? t('main.legacy') : o.oldOpenssh ? t('main.warn.openssh', { version: o.oldOpenssh }) : ''; tab.termType = o.terminalType ?? (o.protocol === 'telnet' ? 'XTERM' : 'xterm-256color'); }}
              onsize={(c, r) => (tab.size = `${c} × ${r}`)}
              onlook={(l) => (tab.color = l.tabColor ? TAB_COLORS[l.tabColor].css : null)} onlog={(l) => (tab.log = l)}
              onwriter={(w, a) => { tab.write = w; tab.asSent = a; }} onreconnect={(f) => (tab.again = f)} onbroadcast={tabs.broadcast && tab.listen === true && tab.key === tabs.active ? (d, how) => share(tab.key, d, how) : undefined} peersAsSent={tabs.broadcast && tab.listen === true && tab.key === tabs.active ? (text) => peersAsSent(tab.key, text) : undefined}
              onoutput={() => output(tab)} onbell={() => bell(tab)} onfiles={(f) => (tab.files = f)} onfilemenu={(m) => { if (!locked) menu = m; }} {addons} onaddons={(p) => (tab.addons = p)} onrun={(h) => tabs.connect(h)} name={tab.title} />
          {/if}
          {/key}
          </div>
          <!-- Beside the view; over it in a narrow pane, except an embedded Windows client (NotesPanel). -->
          {#if tab.notes && !locked && full !== tab.key && index.has(tab.host)}
            <NotesPanel host={tab.host} connectedAt={tab.connectedAt ?? null} title={t('main.notes')} onclose={() => closeNotes(tab)} />
          {/if}
          </div>
        </div>
      {:else}
        <StartScreen {recent} first={hostList.slice(0, 5).map((h) => h.id)} {reopen} host={(id) => index.get(id)!} {sidebarOpen} onsidebar={toggleSidebar}
          empty={!hostList.length} onnew={() => create(false)} onimport={() => (importing = true)}
          onconnect={(id) => tabs.connect(id)} onquick={quickConnect} onrestore={restoreTabs}
          workspaces={spaces.filter((w) => w.tabs.some(hasHost))} onworkspace={openWorkspace}
          ondismiss={() => { restorable = []; rememberTabs([]); }} />
      {/each}
      {#each tabs.geo.dividers as d (d.path)}
        {const [l, top, rr, b] = $derived(d.rect)}
        {const at = $derived(d.dir === 'row' ? l + (rr - l) * d.ratio : top + (b - top) * d.ratio)}
        <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
        <div class="divider {d.dir}" role="separator" tabindex="0" aria-label={t('main.divider')}
          aria-orientation={d.dir === 'row' ? 'vertical' : 'horizontal'} aria-valuenow={Math.round(d.ratio * 100)}
          aria-valuemin={10} aria-valuemax={90}
          style:left={d.dir === 'row' ? `calc(${at * 100}% - 3.5px)` : `${l * 100}%`}
          style:top={d.dir === 'column' ? `calc(${at * 100}% - 3.5px)` : `${top * 100}%`}
          style:width={d.dir === 'column' ? `${(rr - l) * 100}%` : null}
          style:height={d.dir === 'row' ? `${(b - top) * 100}%` : null}
          onpointerdown={(e) => dragDivider(e, d.path, d.dir, d.rect)} onkeydown={(e) => dividerKey(e, d.path, d.ratio)}></div>
      {/each}
      {#if tabDrag !== null || hostDrag}
        <!-- Covers terminals and RDP canvases while a tab (or a host from the tree) is dragged. -->
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="drop-layer"
          ondragover={(e) => { e.preventDefault(); if (e.dataTransfer) e.dataTransfer.dropEffect = 'move'; dropZone = zoneAt(e); }}
          ondragleave={(e) => { if (e.target === e.currentTarget) dropZone = null; }}
          ondrop={(e) => {
            e.preventDefault();
            const z = zoneAt(e);
            if (tabDrag !== null) tabs.drop(tabDrag, z);
            else if (hostDrag) tabs.openAt(hostDrag, z);
            endTabDrag();
            tree.dragging = tree.drop = null;
          }}>
          {#if dropZone}
            <div class="drop-zone" style:inset={tabs.zoneInset(dropZone)}>
              {t(dropZone.side === 'center' ? 'main.drop.here' : 'main.drop.split')}
            </div>
          {/if}
        </div>
      {/if}
    </div>
  </main>
</div>

{#if asking[0] && !locked}
  {const q = $derived(asking[0])}
  {const names = $derived(q.replaceAsk?.names ?? [])}
  {const total = $derived(q.replaceAsk?.total ?? 0)}
  <ConfirmDialog title={t('session.sftp.replace.title')}
    text={t('session.sftp.replace.text', { names: names.join(', ') + (total > names.length ? ' ' + others(total - names.length) : '') })}
    ok={t('session.sftp.replace.ok')} onanswer={(yes) => q.answerReplace(yes)} />
{/if}

{#if notesFor && index.has(notesFor)}
  <dialog class="notes-dialog" {@attach notesDialog} aria-label={t('main.notes')} oncancel={(e) => { e.preventDefault(); notesFor = null; }}>
    <NotesPanel host={notesFor} title={t('main.notes.of', { name: index.get(notesFor)!.name })} onclose={() => (notesFor = null)} />
  </dialog>
{/if}

{#if proxmoxFor && index.has(proxmoxFor)}
  <ProxmoxDialog host={proxmoxFor} name={index.get(proxmoxFor)!.name} address={index.get(proxmoxFor)!.address}
    servers={[...index].filter(([id, n]) => n.proxmox && id !== proxmoxFor).map(([id, n]) => ({ id, name: n.name }))}
    hosts={hostsWith}
    onconsole={(c) => { proxmoxFor = null; tabs.connect(consoleHost(c)); }}
    onconnect={(id) => { proxmoxFor = null; tabs.connect(id); }}
    onnewhost={(server, preset) => { proxmoxFor = null; newMachineHost(server, preset); }}
    onsaved={reload} onclose={() => (proxmoxFor = null)} />
{/if}

{#if serialAsk}
  <SerialDialog onclose={() => (serialAsk = false)} onconnect={(h) => { serialAsk = false; tabs.connect(h); }} />
{/if}

{#if workspaceAsk}
  <WorkspaceDialog onclose={() => (workspaceAsk = false)} onsave={saveAs} />
{/if}

{#if tunnelsOpen}
  <TunnelsDialog onclose={closeTunnels} />
{/if}

{#if ask}
  <ConfirmDialog title={ask.title} text={ask.text} ok={ask.ok} onanswer={(yes) => { const a = ask; ask = null; if (yes) a?.action(); }} />
{/if}

{#if linkAsk && !locked}
  <ConfirmDialog title={t('main.link.title')} ok={t('main.connect')} safe onanswer={answerLink}
    fields={[
      [t('host.protocol'), linkAsk.protocol.toUpperCase()],
      [t('host.address'), linkAsk.host],
      [t('main.serial.port'), String(linkAsk.port ?? (linkAsk.protocol === 'rdp' ? 3389 : 22))],
      ...(linkAsk.user ? [[t('host.user'), linkAsk.user] as [string, string]] : []),
    ]} />
{/if}

{#if snippetAsk}
  <ConfirmDialog title={t('main.snippets.ask', { name: snippetAsk.s.name })} text={snippetQuestion(snippetAsk)}
    rows={commandRows(snippetAsk.s.text, true)} ok={t('main.snippets.approve')} onanswer={answerSnippet} />
{/if}

{#if askRdpClient && !ask && !snippetAsk && !settings && !editor && !linkAsk && !palette}
  <RdpClientDialog onanswer={answerRdpClient} />
{/if}

{#if tree.hint}
  {const n = $derived(index.get(tree.hint!.id))}
  {#if n}
    {#key tree.hint}
      <HostCard id={tree.hint.id} row={tree.hint.row} name={n.name} address={n.address ?? ''} protocol={n.protocol ?? 'ssh'}
        reach={!tree.reach ? null : tree.hint.id in tree.reach ? (tree.reach[tree.hint.id] ? 'up' : 'down') : 'unknown'}
        live={tree.live[tree.hint.id]} onclose={() => tree.unhint()} />
    {/key}
  {/if}
{/if}

{#if palette}
  {const all = $derived(paletteStart === null)}
  <Palette start={paletteStart ?? ''} tabs={all ? tabs.list : []} {nodes} snippets={all && typing ? snippetsFor(typing.host) : []} to={typing ? sendingTo(typing) : ''}
    onpick={picked} onclose={() => (palette = false)} />
{/if}

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} items={menu.items} label={menu.label} onclose={closeMenu} />
{/if}

{#if showConflict}
  <ConflictDialog onclose={async (resolved) => {
    showConflict = false;
    // "Later" keeps the banner; after a choice, another pending conflict (if any) opens next.
    if (resolved) { error = ''; await reload(); await checkConflict(); }
  }} />
{/if}

{#if importing}
  <ImportDialog folders={folderChoices(null)} onclose={async (folder, message) => {
    importing = false;
    // No message: closed without importing. The tree is read either way (hosts may be in while
    // the program settings failed to save).
    if (message) settingsRevision.n++;
    await reload();
    if (folder) tree.selected = folder;
    if (message) say(message);
  }} />
{/if}
{#if exporting}
  <ExportDialog only={exporting} onclose={() => (exporting = null)} ondone={() => say(t('settings.file.exported'))} />
{/if}
{#if settings}
  <SettingsDialog start={settings} hosts={hostList} {targets}
    onclose={async (changed) => { settings = null; if (changed) settingsRevision.n++; await reload(); }}
    onswitched={() => { settings = null; onswitched(); }}
    onstale={() => { settingsRevision.n++; reload(); }} />
{/if}

{#if editor}
  <Editor mode={editor} onclose={closeEditor} onproxmox={(id) => { editor = null; proxmoxFor = id; }}
    hosts={hostList} folders={folderChoices(editor.kind === 'edit' ? editor.id : null)}
    at={editor.kind === 'edit' ? (index.get(editor.id)?.parent ?? null) : editor.kind === 'new' ? editor.parent : null} />
{/if}

<style>
  .shell {
    position: relative; display: grid; grid-template-columns: var(--sidebar-w, 300px) minmax(0, 1fr); grid-template-rows: minmax(0, 1fr); height: 100%;
  }
  /* Collapsed, the panel's column is 0 wide; the panel keeps its width and is pushed out to the
     left (its right edge follows the column's), so it slides away instead of squeezing its tree.
     The slide runs only on the toggle, not while its edge is dragged. */
  .shell.collapsed { grid-template-columns: 0px minmax(0, 1fr); }
  .shell.sliding { transition: grid-template-columns var(--dur-pop) var(--ease-move); }
  .shell > .sidebar { width: var(--sidebar-w, 300px); justify-self: end; }
  .shell.collapsed > .sidebar { visibility: hidden; }
  .shell.sliding.collapsed > .sidebar { transition: visibility 0s linear var(--dur-pop); }
  /* macOS: the toggle sits by the system's buttons, whether the panel is shown or not. */
  .mac .side-toggle { position: absolute; z-index: 4; top: calc((var(--bar-h) - 32px) / 2); left: calc(var(--lights) + 4px); margin: 0; }
  .mac .brand { padding-left: calc(var(--lights) + 44px); }
  .mac.collapsed .tabbar { padding-left: calc(var(--lights) + 44px); }
  /* On the amber bar (typing into several panes) the panel's toggle takes its ink. */
  .mac.collapsed:has(.tabbar.many) > .side-toggle { color: #241800; }
  .side-toggle {
    flex: none; align-self: center; width: 32px; height: 32px; margin: 0 4px; padding: 0; display: grid; place-items: center;
    border: 0; border-radius: var(--radius); background: none; color: var(--fg-muted);
  }
  .side-toggle:hover { color: var(--fg); background: var(--muted); }
  .side-toggle[aria-expanded='false'] { color: var(--accent); }
  /* A remote desktop on the whole screen: one cell, nothing of the program around it. */
  .shell.full { grid-template-columns: minmax(0, 1fr); }
  .shell.full > .sidebar, .shell.full > .side-toggle, .full .tabbar, .full .divider { display: none; }
  .shell.full .sessions { grid-template-rows: minmax(0, 1fr); }
  .sidebar {
    display: grid; grid-template-rows: auto auto minmax(0, 1fr) fit-content(40%) auto; grid-template-columns: minmax(0, 1fr); min-height: 0;
    background: var(--surface); border-right: 1px solid var(--line); position: relative;
  }
  /* Same look as the session dividers: a wide grip, a line on hover and focus. */
  .sizer { position: absolute; z-index: 3; top: 0; bottom: 0; right: -4px; width: 8px; cursor: col-resize; touch-action: none; }
  .sizer::before { content: ''; position: absolute; inset: 0 3px; background: transparent; }
  .sizer:hover::before, .sizer:focus-visible::before { inset: 0 2px; background: var(--accent); }
  .sizer:focus-visible { outline: none; }
  /* The bar's part over the panel; it covers the panel's right border. */
  .brand { position: relative; display: flex; align-items: center; gap: 4px; height: var(--bar-h); margin-right: -1px; padding: 0 9px 0 14px; background: var(--frame); }
  /* The drag script takes only the bar itself and what has no own job. */
  .logo, .app-name { pointer-events: none; }
  /* Boxes of the three buttons are 32 square and the last one ends on the same edge as the buttons below. */
  .brand button.icon { width: var(--control-h); height: var(--control-h); flex: none; }
  .logo {
    flex: none; width: 24px; height: 24px; margin-right: 4px; display: grid; place-items: center; border-radius: var(--radius);
    background: var(--logo-bg, var(--accent)); color: var(--logo-ink, var(--on-accent));
  }
  /* The new version's tag needs room: a narrow column drops the name, then tightens. */
  .upd {
    flex: none; min-height: 24px; height: 24px; margin-left: var(--space-1); padding: 0 6px; border: 0; border-radius: var(--radius-sm);
    background: var(--accent); color: var(--on-accent); font-size: var(--text-sm); font-weight: 600; font-variant-numeric: tabular-nums;
  }
  .upd:hover:not(:disabled) { background: color-mix(in srgb, var(--accent) 82%, var(--fg)); }
  .brand.with-upd { gap: 2px; padding-left: 12px; }
  .brand.tight .app-name { display: none; }
  .brand.tighter { gap: 1px; padding-inline: 6px; }
  .brand.with-upd .logo { margin-right: 0; }
  .brand.tighter button.icon { width: 26px; }
  .brand.tighter .upd { margin: 0; padding: 0 4px; }
  .upd-icon { flex: none; align-self: center; width: 32px; height: 32px; padding: 0; display: grid; place-items: center; color: var(--accent); }
  .app-name { min-width: 0; font-weight: 600; letter-spacing: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .find-row { margin: 8px 16px; }
  .find-row .search { margin: 0; }
  .side-foot { display: flex; align-items: center; gap: 4px; padding: 12px 16px; border-top: 1px solid var(--line); }
  .side-foot .spacer { display: flex; justify-content: flex-end; min-width: 0; padding: 0 var(--space-2); }
  .count { flex: none; align-self: center; display: flex; align-items: center; gap: 4px; font-size: var(--text-sm); color: var(--fg-muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .count > :global(svg) { color: var(--accent); }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
  .waiting { display: flex; align-items: center; gap: 2px; margin-left: 4px; padding: 0 4px; border-radius: var(--radius-sm); color: var(--warn-fg); background: var(--warn-bg); font-weight: 600; }
  .side-foot button:not(.icon) { display: flex; align-items: center; gap: 8px; background: none; }
  .search {
    display: flex; align-items: center; gap: 8px; margin: 12px 16px 8px;
    padding: 0 8px 0 12px; border: 1px solid var(--border); border-radius: var(--radius);
    background: var(--bg); color: var(--fg-muted);
  }
  /* The field itself has no outline, so the box shows the keyboard focus (same ring as other fields). */
  .search:focus-within { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .search:has(input:focus-visible) { outline: 2px solid var(--ring, var(--accent)); outline-offset: 1px; }
  .search input { flex: 1; min-width: 0; height: 32px; padding: 0; border: 0; outline: 0; background: none; color: var(--fg); font: inherit; }
  .search input::-webkit-search-cancel-button { display: none; }
  .search .icon { width: 24px; height: 24px; }
  .tree { overflow: auto; padding: 4px 0; border: 1px solid transparent; }
  .tree.drop { border-color: var(--accent); }
  .tree ul { margin: 0; padding: 0; }
  .empty { padding: var(--space-3); margin: 0; color: var(--fg-muted); }
  /* Messages: under the tree, whole (scrolling when long); in the tab bar one line each, cut short. */
  .msgs { min-height: 0; overflow: auto; font-size: var(--text-sm); line-height: 1.4; }
  .msgs:has(:global(.msg)) { display: flex; flex-direction: column; gap: var(--space-2); padding: var(--space-2); border-top: 1px solid var(--line); }
  .msgs > :global(*) { flex: none; }
  .live:empty { display: none; }
  .bar-msgs { flex: 0 1 auto; min-width: 0; max-width: 50%; align-self: center; display: flex; align-items: center; gap: var(--space-2); font-size: var(--text-sm); }
  .bar-msgs:not(:has(:global(.msg))) { display: none; }
  .bar-msgs .live { display: flex; min-width: 0; }
  .bar-msgs .live:empty { display: none; }
  .sessions { display: grid; grid-template-rows: auto 1fr; min-width: 0; min-height: 0; }
  .tabbar {
    display: flex; align-items: flex-end; gap: 4px; min-width: 0; height: var(--bar-h); padding-right: 8px;
    background: var(--frame); color: var(--fg); user-select: none;
  }
  :global(:root[data-custom]:not([data-os='macos'])) .tabbar { padding-right: 0; }
  /* Typing into several panes: the whole bar turns amber, in every theme (its own dark ink). */
  .tabbar.many {
    color-scheme: light; --surface: #f2b84b; --frame: #f2b84b; --fg: #241800; --fg-muted: #3d2c00; --muted: rgb(36 24 0 / 0.12);
    --line: rgb(36 24 0 / 0.35); --border: #5a3800; --accent: #241800; --ring: #241800; --warn: #5a3800; --danger: #8a1a12;
  }
  .tabs { flex: 0 1 auto; min-width: 0; display: flex; align-items: flex-end; gap: 4px; height: 100%; overflow-x: auto; overflow-y: hidden; scrollbar-width: none; scroll-padding-inline: var(--space-4); padding: 0 9px; }
  .tabs::-webkit-scrollbar { display: none; }
  .tab-arrow { flex: none; align-self: center; width: 24px; height: 32px; padding: 0; display: grid; place-items: center; }
  .tab-arrow.back :global(svg) { transform: rotate(180deg); }
  .new-tab { flex: none; align-self: center; }
  /* Room to take the window by, also with the tabs filling the bar. */
  .bar-space { flex: 1 1 0; min-width: 24px; align-self: stretch; }
  .bar-sep { flex: none; align-self: center; width: 1px; height: 16px; margin-left: 4px; background: var(--line); }
  .layout-button {
    flex: none; align-self: center; display: flex; align-items: center; gap: 4px; height: 32px; padding: 0 8px;
    border-color: transparent; background: none; white-space: nowrap;
  }
  .layout-button:hover:not(:disabled) { background: color-mix(in srgb, var(--fg) 12%, transparent); }
  .views { position: relative; min-height: 0; background: var(--bg); }
  /* The header's contents follow the pane's width (container queries below). */
  .slot { position: absolute; display: flex; flex-direction: column; container-type: inline-size; }
  .pane-body { position: relative; flex: 1; min-height: 0; display: flex; }
  .pane-view { position: relative; flex: 1; min-width: 0; }
  .notes-dialog {
    width: min(520px, calc(100vw - 32px)); height: min(640px, calc(100vh - 64px)); padding: 0; overflow: hidden; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  .notes-dialog[open] { display: flex; }
  .notes-dialog > :global(.notes) { width: 100%; max-width: none; border: 0; }
  .drop-layer { position: absolute; inset: 0; z-index: 10; }
  .drop-zone {
    position: absolute; display: grid; place-items: center; pointer-events: none;
    background: color-mix(in srgb, var(--accent) 22%, transparent); border: 2px solid var(--accent); border-radius: var(--radius);
    color: var(--fg); font-weight: 500;
  }
  .slot.off { visibility: hidden; pointer-events: none; }
  /* The pane with the keyboard: framed in its host's colour (the accent when it has none). */
  /* Only while the keyboard is inside this pane (the tab shows it too). */
  .slot.focus { outline: 1px solid var(--accent); outline-offset: -1px; z-index: 1; }
  /* The panes typing goes to: a frame over the content, so no pane changes size. */
  .slot.shared::after { content: ''; position: absolute; inset: 0; border: 3px solid var(--warn); pointer-events: none; z-index: 2; }
  .many-text { flex: 0 1 auto; align-self: center; display: flex; align-items: center; gap: 8px; min-width: 72px; font-weight: 600; white-space: nowrap; }
  .many-text > :global(svg) { flex: none; }
  /* Little room: two lines rather than losing the number. */
  .many-main { min-width: 0; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; white-space: normal; line-height: 1.2; }
  .many-telnet { flex: none; display: flex; align-items: center; gap: 4px; }
  /* Narrow: the open lock alone (its words stay for screen readers). */
  @media (max-width: 1400px) {
    .many-telnet > span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  }
  .tabbar.many .bar-space { min-width: 16px; }
  @media (max-width: 1000px) {
    .tabbar.many { gap: 2px; }
    .tabbar.many .side-toggle { margin: 0; }
    /* Little room beside the window's buttons: the wheel and the keyboard still reach every tab. */
    .tabbar.many .tab-arrow, .tabbar.many .new-tab { display: none; }
    .tabbar.many .layout-button { gap: 2px; padding: 0 6px; }
    .many-text { gap: 4px; }
    .many-text > :global(svg) { display: none; }
    .tabbar.many .many-off { gap: 2px; padding: 0 8px; }
  }
  .many-off { flex: none; align-self: center; display: flex; align-items: center; gap: 6px; height: 32px; background: rgb(36 24 0 / 0.14); white-space: nowrap; }
  /* A 1 px line between the panes; the grab area around it is wider. */
  .divider { position: absolute; z-index: 2; background: none; }
  .divider::before { content: ''; position: absolute; background: var(--border); }
  .divider:hover::before, .divider:focus-visible::before { background: var(--accent); }
  .divider:focus-visible { outline: none; }
  .divider.row { width: 7px; cursor: col-resize; }
  .divider.row::before { inset: 0 3px; }
  .divider.row:hover::before, .divider.row:focus-visible::before { inset: 0 2px; }
  .divider.column { height: 7px; cursor: row-resize; }
  .divider.column::before { inset: 3px 0; }
  .divider.column:hover::before, .divider.column:focus-visible::before { inset: 2px 0; }
</style>
