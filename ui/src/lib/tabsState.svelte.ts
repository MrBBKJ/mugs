import { remember } from './recent';
import { isDesktop, PROTOCOLS, type TreeNode } from './api';
import { TAB_COLORS } from './vt';
import { t } from './i18n';
import { localTarget } from './localHost';
import { consoleTarget } from './proxmox';
import { quickHosts } from './quick';
import { addonRun, isAddonHost } from './addons';
import type { TabStatus } from './connection.svelte';
import {
  balance, geometry, grid, leaves, MAX_PANES, removeLeaf, replaceLeaf, splitLeaf, step, swap,
  type Layout, type Rect, type Side as Edge,
} from './layout';
import { relabel, type Workspace } from './workspaces';

export interface Tab {
  key: number; host: string; title: string; address: string; protocol: string; rdp: boolean;
  status: TabStatus; warning: string; color: string | null;
  /** Bastions on the way (after connecting), for the pane header. */
  via: string[];
  /** Raised to connect again: the view is made anew. */
  gen: number;
  /** Saving the terminal output to a file (set by the terminal view once connected). */
  log?: { on: boolean; toggle: () => void };
  /** Writes to this session as if typed (set by the terminal view once connected). */
  write?: (data: string, how?: 'paste' | 'exact') => void;
  asSent?: (text: string) => Promise<string | null>;
  /** Terminals: connects again in the same view. */
  again?: () => void;
  /** Something happened while the user looked elsewhere (cleared when the tab is looked at). */
  activity?: 'output' | 'bell' | 'quiet';
  /** "Session ended" was told and the tab not looked at since. */
  endedTold?: boolean;
  /** Tell the user once the output stops for a while (a long command finished). */
  watchQuiet?: boolean;
  /** SSH: the file panel (set by the terminal view once connected). */
  files?: { open: boolean; toggle: () => void };
  /** The notes beside the session are open. */
  notes?: boolean;
  /** When the session started (Unix seconds), for notes about it. */
  connectedAt?: number;
  /** SSH: when the certificate it logged in with ends (Unix seconds). */
  certUntil?: number | null;
  /** SSH: the addons panel. */
  addons?: { session: number; open: boolean; toggle: () => void };
  /** Terminals: the type the server was told and columns × rows, for the pane header. */
  termType?: string;
  size?: string;
  /** Takes part in typing to several panes: only when chosen (all panes on screen when it is
   *  turned on; a pane added later stays out until its "Pisz razem" is ticked). */
  listen?: boolean;
  /** RDP, built-in client: the server's sound is being heard here; muted by the user (kept when connecting again). */
  playing?: boolean;
  muted?: boolean;
  /** Terminals: "do not ask again" about pasting several lines; kept when connecting again. */
  pasteTrusted?: boolean;
  /** RDP in Windows' own client: its window takes the keyboard, the page cannot see where it is. */
  embedded?: boolean;
  /** RDP, built-in client, while open: its desktop's own window (set by the view). */
  popout?: { away: boolean; toggle: () => void };
  /** RDP on a computer with several monitors: the switch to all of them and back (set by the view). */
  monitors?: { on: boolean; toggle: () => void };
  /** RDP: this tab's desktop takes every monitor (kept when connecting again, never saved). */
  allMonitors?: boolean;
  /** What of this computer the server sees: its drives (Windows' own client) or chosen folders. */
  shares?: 'drives' | 'folders';
}

export type Side = Edge | 'center';
/** Where a dragged tab would land: a pane (in `shown` order) and its edge or middle. */
export interface Zone { pane: number; side: Side }

/** What a new tab shows of its host before connecting. */
export type HostInfo = { name: string; address: string | null; protocol: TreeNode['protocol']; tabColor?: TreeNode['tabColor'] } | undefined;

/** An entry of the tab bar: a session alone, or a split (several sessions, one entry). */
export type BarItem = { tab: Tab } | { group: number; layout: Layout; tabs: Tab[] };

/**
 * The session tabs and how they share the screen. Each split (tmux-like, up to 4 × 4) is one
 * entry of the tab bar: choosing another tab shows that tab and leaves the split as it was.
 */
export class TabsState {
  list = $state<Tab[]>([]);
  /** The tab with the keyboard (in a split: the focused pane's tab). */
  active = $state<number | null>(null);
  /** What is typed in a chosen terminal pane on screen also goes to the other chosen ones. */
  broadcast = $state(false);
  /** The splits; a tab is in one at most. */
  groups = $state<Layout[]>([]);
  /** The split on screen (`null`: the active tab alone). */
  view = $state<number | null>(null);
  /** The split on screen; setting it changes that split (`null` ends it), or makes a new one. */
  get layout(): Layout | null {
    return this.view === null ? null : (this.groups[this.view] ?? null);
  }
  set layout(l: Layout | null) {
    const one = !l || 'tab' in l;
    if (this.view === null) {
      if (one) return;
      this.groups.push(l);
      this.view = this.groups.length - 1;
    } else if (one) {
      this.groups.splice(this.view, 1);
      this.view = null;
    } else {
      this.groups[this.view] = l;
    }
    this.tidy();
  }
  geo = $derived(geometry(this.layout));
  /** Tabs on screen, in pane order (without a split: the active tab). */
  shown = $derived(this.layout ? leaves(this.layout) : this.active !== null ? [this.active] : []);
  /** The tab bar: tabs in their order, each split once, where its first tab is. */
  bar = $derived.by((): BarItem[] => {
    const seen = new Set<number>();
    const out: BarItem[] = [];
    for (const t of this.list) {
      const g = this.groupOf(t.key);
      if (g < 0) out.push({ tab: t });
      else if (!seen.has(g)) {
        seen.add(g);
        out.push({ group: g, layout: this.groups[g], tabs: leaves(this.groups[g]).map((k) => this.find(k)!).filter(Boolean) });
      }
    }
    return out;
  });

  groupOf = (key: number) => this.groups.findIndex((l) => leaves(l).includes(key));

  /** A tab is in one split at most (the one on screen keeps it); a split of one is no split. */
  private tidy() {
    const keep = this.layout ? leaves(this.layout) : [];
    for (let g = this.groups.length - 1; g >= 0; g--) {
      if (g === this.view) continue;
      let l: Layout | null = this.groups[g];
      for (const k of keep) if (l && leaves(l).includes(k)) l = removeLeaf(l, k);
      if (!l || 'tab' in l) {
        this.groups.splice(g, 1);
        if (this.view !== null && this.view > g) this.view--;
      } else if (l !== this.groups[g]) this.groups[g] = balance(l)!;
    }
  }

  /** Takes the tab out of its split: it is then shown alone, in a tab of its own. */
  detach(key: number) {
    const g = this.groupOf(key);
    if (g < 0) return;
    const rest = removeLeaf(this.groups[g], key);
    if (!rest || 'tab' in rest) this.ungroup(g);
    else this.groups[g] = balance(rest)!;
    this.select(key);
  }

  /** Ends split `g`: its sessions stay, each a tab of its own. */
  ungroup(g: number) {
    if (g === this.view) this.view = null;
    this.groups.splice(g, 1);
    if (this.view !== null && this.view > g) this.view--;
  }
  /** Tabs most recently used first (the second pane of a new split). */
  private recent: number[] = [];
  private next = 1;

  /** Made while a component starts (it keeps `recent` up to date). */
  constructor(private readonly info: (host: string) => HostInfo) {
    $effect(() => {
      const k = this.active;
      if (k !== null) this.recent = [k, ...this.recent.filter((r) => r !== k)].slice(0, 32);
    });
    // A host edited in the tree renames its open tabs (a deleted one keeps its last name).
    $effect(() => {
      for (const tab of this.list) {
        const n = this.info(tab.host);
        if (!n) continue;
        if (tab.title !== n.name) tab.title = n.name;
        if (tab.address !== (n.address ?? '')) tab.address = n.address ?? '';
      }
    });
  }

  find = (key: number) => this.list.find((t) => t.key === key);

  /** A new tab connecting to `host`, not placed on screen yet. */
  add(host: string): number {
    const key = this.next++;
    const local = localTarget(host);
    const console = consoleTarget(host);
    if (isAddonHost(host)) {
      const run = addonRun(host);
      this.list.push({
        key, host, title: run?.title ?? '?', address: run?.address ?? '',
        protocol: 'SSH', rdp: false, status: 'connecting', warning: '', color: null, via: [], gen: 0,
      });
      return key;
    }
    if (!local && !console && !quickHosts.has(host)) remember(host);
    const n = this.info(host);
    if (console) {
      const desktop = console.type === 'qemu';
      this.list.push({
        key, host, title: console.name || String(console.vm), address: this.info(console.host)?.name ?? '',
        protocol: desktop ? 'VNC' : 'Proxmox', rdp: desktop, status: 'connecting', warning: '', color: null, via: [], gen: 0,
      });
      return key;
    }
    this.list.push({
      key, host,
      title: local ? (local.kind === 'shell' ? t('main.localTerminal') : local.port) : (n?.name ?? '?'),
      address: local?.kind === 'serial' ? String(local.baud) : (n?.address ?? ''),
      protocol: local ? (local.kind === 'shell' ? 'Shell' : 'Serial') : PROTOCOLS[n?.protocol ?? 'ssh'].label,
      // The colour from the tree at once (a red folder's tab is red while it asks for a password);
      // the session's look confirms it when it opens.
      rdp: isDesktop(n?.protocol), status: 'connecting', warning: '', color: n?.tabColor ? TAB_COLORS[n.tabColor].css : null, via: [], gen: 0,
    });
    return key;
  }

  /** A new session in a tab of its own (a split on screen stays as it is, under its tab). */
  connect(host: string, allMonitors?: boolean): number {
    const key = this.add(host);
    if (allMonitors) this.find(key)!.allMonitors = true;
    this.view = null;
    this.active = key;
    return key;
  }

  /** The same tab connects again, the old session closed: a terminal keeps its view and history
   *  (`again`), a desktop gets a new view. */
  reconnect(key: number) {
    const t = this.find(key);
    // An add-on's terminal runs its command once.
    if (!t || isAddonHost(t.host)) return;
    this.active = key;
    // Set first: an open session replaced on purpose is not told as "ended".
    t.status = 'connecting';
    if (t.again) return t.again();
    t.gen++;
    // What the old view set: the new one sets its own.
    t.write = t.asSent = t.log = t.files = t.addons = undefined;
    t.via = [];
    t.embedded = undefined;
    t.popout = undefined;
    t.monitors = undefined;
    t.shares = undefined;
  }

  /** New tabs for `hosts` (up to 16) in an even grid; returns how many were opened. */
  openGrid(hosts: string[]): number {
    const keys = hosts.slice(0, MAX_PANES).map((h) => this.add(h));
    if (keys.length) this.active = keys[0];
    this.view = null;
    this.setLayout(grid(keys));
    return keys.length;
  }

  /** Adds the tabs of a saved layout (hosts `has` does not know are left out) with its splits
   *  and proportions; nothing is closed. */
  openWorkspace(w: Workspace, has: (host: string) => boolean) {
    const keys = w.tabs.map((h) => (has(h) ? this.add(h) : undefined));
    const first = keys[w.active] ?? keys.find((k) => k !== undefined);
    if (first === undefined) return;
    for (const g of w.groups) {
      const l = relabel(g, (i) => keys[i]);
      if (l) this.groups.push(l);
    }
    this.select(first);
  }

  /** A new session to `host` next to the focused pane. */
  connectBeside(host: string) {
    if (this.active === null) {
      this.connect(host);
      return;
    }
    const key = this.add(host);
    this.layout = balance(splitLeaf(this.layout ?? { tab: this.active }, this.active, key, 'right'));
    this.active = key;
  }

  /** A second session to the same host: a new tab, or (`beside`) a split next to this one. */
  duplicate(key: number, beside: boolean) {
    const t = this.find(key);
    if (!t || isAddonHost(t.host)) return;
    const copy = this.add(t.host);
    // Beside: in the split the tab is in (or a new one with it); else a tab of its own.
    const g = this.groupOf(key);
    this.view = beside && g >= 0 ? g : null;
    if (beside && (g < 0 || leaves(this.groups[g]).length < MAX_PANES)) {
      this.layout = balance(splitLeaf(this.layout ?? { tab: key }, key, copy, 'right'));
    }
    this.active = copy;
  }

  /** Sets the panes; a layout with one pane left is no split. */
  setLayout(l: Layout | null) {
    this.layout = l && !('tab' in l) ? l : null;
    if (l && 'tab' in l) this.active = l.tab;
  }

  close(key: number) {
    const i = this.list.findIndex((t) => t.key === key);
    if (i < 0) return;
    this.list.splice(i, 1);
    const g = this.groupOf(key);
    if (g >= 0) {
      // Its neighbour takes the space.
      const rest = removeLeaf(this.groups[g], key);
      if (g === this.view) {
        if (this.active === key) this.active = rest ? leaves(rest)[0] : null;
        this.setLayout(balance(rest));
      } else if (!rest || 'tab' in rest) this.ungroup(g);
      else this.groups[g] = balance(rest)!;
      return;
    }
    if (this.active === key) {
      const next = this.list[Math.min(i, this.list.length - 1)]?.key;
      if (next === undefined) this.active = null;
      else this.select(next);
    }
  }

  /** A tab chosen: its split comes on screen with it focused, or it alone (splits stay as they are). */
  select(key: number) {
    const g = this.groupOf(key);
    this.view = g >= 0 ? g : null;
    this.active = key;
  }

  /** A split's entry chosen: it comes on screen, focused where it was used last. */
  selectGroup(g: number) {
    const keys = leaves(this.groups[g]);
    this.select(this.recent.find((k) => keys.includes(k)) ?? keys[0]);
  }

  /** The next (`1`) or previous (`-1`) pane of the split on screen gets the keyboard. */
  pane(by: 1 | -1) {
    const k = step(this.shown, this.active, by);
    if (k !== null) this.active = k;
  }

  /** The next (`1`) or previous (`-1`) entry of the tab bar, round. */
  go(by: 1 | -1) {
    const bar = this.bar;
    if (!bar.length) return;
    const i = bar.findIndex((b) => ('tab' in b ? this.view === null && b.tab.key === this.active : b.group === this.view));
    const next = bar[(i + by + bar.length) % bar.length];
    if ('tab' in next) this.select(next.tab.key);
    else this.selectGroup(next.group);
  }

  /** A tab not on screen and in no split (those stay as they are), used last first
   *  (`undefined`: none). */
  private hidden = () => {
    const free = (k: number) => !this.shown.includes(k) && this.groupOf(k) < 0 && this.list.some((t) => t.key === k);
    return this.recent.find(free) ?? this.list.find((t) => free(t.key))?.key;
  };

  /**
   * Splits the focused pane: the new half (right or below) shows the tab used last that is not
   * on screen and in no split, or a second session to the same host when there is none.
   */
  split(dir: 'row' | 'column') {
    if (this.active === null || this.shown.length >= MAX_PANES) return;
    const first = this.active;
    const base = this.layout ?? { tab: first };
    let other = this.hidden();
    if (other === undefined) {
      if (isAddonHost(this.find(first)!.host)) return;
      const key = this.next++;
      const host = this.find(first)!;
      this.list.push({ ...host, key, status: 'connecting', warning: '', via: [], gen: 0, log: undefined, write: undefined, asSent: undefined, activity: undefined, watchQuiet: false, endedTold: false, certUntil: undefined, files: undefined, addons: undefined, again: undefined, playing: false, listen: undefined, embedded: undefined, popout: undefined, monitors: undefined, allMonitors: undefined, shares: undefined, termType: undefined, size: undefined, pasteTrusted: undefined });
      other = key;
    }
    this.layout = balance(splitLeaf(base, first, other, dir === 'row' ? 'right' : 'bottom'));
  }

  /**
   * Open tabs in an even grid (2 × 2, 3 × 3, 4 × 4), in the tab bar's order. With more than 16,
   * the ones on screen and used last are picked.
   */
  grid() {
    const pos = (k: number) => this.list.findIndex((t) => t.key === k);
    const picked = [...new Set([...this.shown, ...this.recent, ...this.list.map((t) => t.key)])].filter((k) => pos(k) >= 0);
    this.setLayout(grid(picked.slice(0, MAX_PANES).sort((x, y) => pos(x) - pos(y))));
  }

  /** The visible panes as fractions of the session area. */
  private paneRects = (): Rect[] => (this.layout ? this.geo.panes.map((p) => p.rect) : [[0, 0, 1, 1]]);

  /** The pane under the point (`x`, `y`: fractions of the session area) and its part: an edge
   *  (outer quarter) splits, the middle replaces. */
  zoneAt(x: number, y: number): Zone {
    const rects = this.paneRects();
    const pane = Math.max(0, rects.findIndex(([l, t, rr, b]) => x >= l && x <= rr && y >= t && y <= b));
    const [l, t, rr, b] = rects[pane];
    const fx = (x - l) / (rr - l);
    const fy = (y - t) / (b - t);
    const edges: [Edge, number][] = [['left', fx], ['right', 1 - fx], ['top', fy], ['bottom', 1 - fy]];
    const [side, d] = edges.reduce((m, c) => (c[1] < m[1] ? c : m));
    // A full grid cannot split further: the tab replaces the pane.
    return { pane, side: d < 0.25 && this.shown.length < MAX_PANES ? side : 'center' };
  }

  /** CSS inset of the drop marker: the half that the tab would take, or the whole pane. */
  zoneInset(z: Zone): string {
    let [l, t, r, b] = this.paneRects()[z.pane];
    if (z.side === 'left') r = (l + r) / 2;
    if (z.side === 'right') l = (l + r) / 2;
    if (z.side === 'top') b = (t + b) / 2;
    if (z.side === 'bottom') t = (t + b) / 2;
    const pc = (v: number) => `${v * 100}%`;
    return `${pc(t)} ${pc(1 - r)} ${pc(1 - b)} ${pc(l)}`;
  }

  /**
   * A tab dropped on the session area. The middle of a pane shows it there (two panes swap when
   * it is already on screen); an edge splits that pane: the tab takes that half and the pane's
   * session the other half (a tab already on screen leaves its old pane).
   */
  drop(key: number, z: Zone) {
    const target = this.shown[z.pane];
    if (target === undefined) return;
    if (z.side === 'center') {
      if (this.layout && key !== target) {
        this.layout = this.shown.includes(key) ? swap(this.layout, key, target) : replaceLeaf(this.layout, target, { tab: key });
      }
      this.active = key;
      return;
    }
    let base: Layout | null = this.layout ?? { tab: target };
    let onto = target;
    if (key === target) {
      // Its own pane's edge: alone on screen, it splits with the tab used last; in a split, nothing to do.
      const other = this.hidden();
      if (this.layout || other === undefined) return;
      base = { tab: other };
      onto = other;
    } else if (this.shown.includes(key)) {
      base = removeLeaf(base, key);
    }
    if (!base) return;
    // Equal shares again: four drops on the right edge give four equal columns.
    this.layout = balance(splitLeaf(base, onto, key, z.side));
    this.active = key;
  }

  /** A host from the tree dropped on the session area: a new session placed like a dropped tab. */
  openAt(host: string, z: Zone) {
    if (!this.shown.length) {
      this.connect(host);
      return;
    }
    this.drop(this.add(host), z);
  }

  /** Reorders the tab bar: split `g` (its tabs, in their order) goes before `before` (`-1`: at
   *  the end). */
  moveGroup(g: number, before: number) {
    const keys = this.groups[g] ? leaves(this.groups[g]) : [];
    if (!keys.length || keys.includes(before)) return;
    const moved = this.list.filter((t) => keys.includes(t.key));
    const rest = this.list.filter((t) => !keys.includes(t.key));
    const at = rest.findIndex((t) => t.key === before);
    rest.splice(at < 0 ? rest.length : at, 0, ...moved);
    this.list.splice(0, this.list.length, ...rest);
  }

  /** Reorders the tab bar: `key` goes before `before` (`-1`: at the end). */
  move(key: number, before: number) {
    const from = this.list.findIndex((t) => t.key === key);
    if (from < 0 || key === before) return;
    const [t] = this.list.splice(from, 1);
    const at = this.list.findIndex((x) => x.key === before);
    this.list.splice(at < 0 ? this.list.length : at, 0, t);
  }
}
