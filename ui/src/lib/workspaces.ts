// Working layouts: a named set of tabs and their splits, opened again later. Kept on this
// computer only (window storage, host ids, no names, addresses or passwords), never in the
// hosts file.
import { clampRatio, leaves, MAX_PANES, removeLeaf, type Layout } from './layout.ts';

export interface Workspace {
  name: string;
  /** Host ids in tab order (the same host may be there twice). */
  tabs: string[];
  /** The splits; a leaf's `tab` is a number on `tabs`. */
  groups: Layout[];
  /** Number of the chosen tab. */
  active: number;
}

export const MAX_TABS = 64;
export const MAX_NAME = 64;
const KEY = 'workspaces';
/** Serial lines carry the port name in the id (up to 200 characters). */
const MAX_ID = 256;

/** The layout with its leaves renumbered; those without a new number are left out.
 *  `null`: fewer than two panes (no split). */
export function relabel(l: Layout, to: (n: number) => number | undefined): Layout | null {
  let kept: Layout | null = l;
  for (const n of leaves(l)) if (kept && to(n) === undefined) kept = removeLeaf(kept, n);
  if (!kept || 'tab' in kept) return null;
  const walk = (x: Layout): Layout => ('tab' in x ? { tab: to(x.tab)! } : { ...x, a: walk(x.a), b: walk(x.b) });
  return walk(kept);
}

/** The open tabs as a layout to save; `keep` says which hosts can be saved.
 *  `null`: nothing to save, or more tabs than fit. */
export function capture(
  name: string, open: { key: number; host: string }[], groups: Layout[], active: number | null, keep: (host: string) => boolean,
): Workspace | null {
  const tabs = open.filter((t) => keep(t.host));
  if (!tabs.length || tabs.length > MAX_TABS) return null;
  const number = new Map(tabs.map((t, i) => [t.key, i]));
  return {
    name,
    tabs: tabs.map((t) => t.host),
    groups: groups.map((g) => relabel(g, (k) => number.get(k))).filter((g) => g !== null),
    active: number.get(active ?? -1) ?? 0,
  };
}

/** A split from storage, rebuilt; `null`: not one. `used` holds the tabs already in a split. */
function split(raw: unknown, tabs: number, used: Set<number>): Layout | null {
  const mine = new Set<number>();
  const walk = (n: any, depth: number): Layout | null => {
    if (depth > MAX_PANES || !n) return null;
    if ('tab' in n) {
      if (!Number.isInteger(n.tab) || n.tab < 0 || n.tab >= tabs || used.has(n.tab) || mine.has(n.tab)) return null;
      mine.add(n.tab);
      return mine.size > MAX_PANES ? null : { tab: n.tab };
    }
    if ((n.dir !== 'row' && n.dir !== 'column') || !Number.isFinite(n.ratio)) return null;
    const a = walk(n.a, depth + 1);
    const b = a && walk(n.b, depth + 1);
    return a && b ? { dir: n.dir, ratio: clampRatio(n.ratio), a, b } : null;
  };
  const l = walk(raw, 0);
  if (!l || 'tab' in l) return null;
  for (const n of mine) used.add(n);
  return l;
}

/** The saved layouts (only well-formed ones, each name once). */
export function workspaces(): Workspace[] {
  try {
    const list = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    if (!Array.isArray(list)) return [];
    const out: Workspace[] = [];
    for (const w of list) {
      const name = w?.name;
      if (typeof name !== 'string' || !name || name.length > MAX_NAME || out.some((o) => o.name === name)) continue;
      const tabs: unknown = w.tabs;
      if (!Array.isArray(tabs) || !tabs.length || tabs.length > MAX_TABS) continue;
      if (!tabs.every((h) => typeof h === 'string' && h.length <= MAX_ID)) continue;
      const used = new Set<number>();
      const groups = (Array.isArray(w.groups) ? w.groups : []).map((g: unknown) => split(g, tabs.length, used)).filter((g: Layout | null) => g !== null);
      const active = Number.isInteger(w.active) && w.active >= 0 && w.active < tabs.length ? w.active : 0;
      out.push({ name, tabs, groups, active });
    }
    return out;
  } catch {
    return [];
  }
}

function store(list: Workspace[]): boolean {
  try {
    localStorage.setItem(KEY, JSON.stringify(list));
    return true;
  } catch {
    return false;
  }
}

/** Saves `w`, in place of the one with its name; `false`: could not be written. */
export function saveWorkspace(w: Workspace): boolean {
  const list = workspaces();
  const i = list.findIndex((x) => x.name === w.name);
  if (i < 0) list.push(w);
  else list[i] = w;
  return store(list);
}

export const removeWorkspace = (name: string) => store(workspaces().filter((w) => w.name !== name));
