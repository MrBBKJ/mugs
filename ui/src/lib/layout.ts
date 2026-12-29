// Layout of the session area: one tab, or panes split again and again like tmux (up to 4 × 4).
// Pure functions on plain objects; every change returns a new layout.

export type Dir = 'row' | 'column';
/** A pane showing one tab, or two parts side by side (`row`) or one above the other (`column`). */
export type Layout = { tab: number } | { dir: Dir; ratio: number; a: Layout; b: Layout };
/** Left, top, right, bottom as fractions of the session area. */
export type Rect = [number, number, number, number];
export type Side = 'left' | 'right' | 'top' | 'bottom';

export const MAX_PANES = 16;
const MIN_RATIO = 0.1;

export const clampRatio = (r: number) => Math.min(1 - MIN_RATIO, Math.max(MIN_RATIO, r));

/** The tabs shown, left to right and top to bottom. */
export function leaves(l: Layout | null): number[] {
  if (!l) return [];
  return 'tab' in l ? [l.tab] : [...leaves(l.a), ...leaves(l.b)];
}

/** The pane `by` steps from `active` among `keys` (round); `null` with fewer than two panes. */
export function step(keys: number[], active: number | null, by: 1 | -1): number | null {
  const i = keys.indexOf(active ?? -1);
  return keys.length < 2 || i < 0 ? null : keys[(i + by + keys.length) % keys.length];
}

/** Where each pane and each divider is. `path` names a split: 'a'/'b' steps from the root. */
export function geometry(l: Layout | null) {
  const panes: { key: number; rect: Rect }[] = [];
  const dividers: { path: string; dir: Dir; rect: Rect; ratio: number }[] = [];
  const walk = (n: Layout, r: Rect, path: string) => {
    if ('tab' in n) {
      panes.push({ key: n.tab, rect: r });
      return;
    }
    const [x0, y0, x1, y1] = r;
    dividers.push({ path, dir: n.dir, rect: r, ratio: n.ratio });
    if (n.dir === 'row') {
      const x = x0 + (x1 - x0) * n.ratio;
      walk(n.a, [x0, y0, x, y1], path + 'a');
      walk(n.b, [x, y0, x1, y1], path + 'b');
    } else {
      const y = y0 + (y1 - y0) * n.ratio;
      walk(n.a, [x0, y0, x1, y], path + 'a');
      walk(n.b, [x0, y, x1, y1], path + 'b');
    }
  };
  if (l) walk(l, [0, 0, 1, 1], '');
  return { panes, dividers };
}

/** Puts `by` where the pane of `key` is. */
export function replaceLeaf(l: Layout, key: number, by: Layout): Layout {
  if ('tab' in l) return l.tab === key ? by : l;
  return { ...l, a: replaceLeaf(l.a, key, by), b: replaceLeaf(l.b, key, by) };
}

/** Takes the pane of `key` away; its neighbour takes the space. `null`: nothing left. */
export function removeLeaf(l: Layout, key: number): Layout | null {
  if ('tab' in l) return l.tab === key ? null : l;
  const a = removeLeaf(l.a, key);
  const b = removeLeaf(l.b, key);
  if (!a) return b;
  if (!b) return a;
  return { ...l, a, b };
}

/** Splits the pane of `target` in half: `key` takes the `side` half. */
export function splitLeaf(l: Layout, target: number, key: number, side: Side): Layout {
  const dir: Dir = side === 'left' || side === 'right' ? 'row' : 'column';
  const first = side === 'left' || side === 'top';
  const t: Layout = { tab: target };
  const k: Layout = { tab: key };
  return replaceLeaf(l, target, { dir, ratio: 0.5, a: first ? k : t, b: first ? t : k });
}

/** Two panes change places. */
export function swap(l: Layout, x: number, y: number): Layout {
  if ('tab' in l) return l.tab === x ? { tab: y } : l.tab === y ? { tab: x } : l;
  return { ...l, a: swap(l.a, x, y), b: swap(l.b, x, y) };
}

/** Sets the share of the first part of the split at `path`. */
export function setRatio(l: Layout, path: string, ratio: number): Layout {
  if ('tab' in l) return l;
  if (!path) return { ...l, ratio: clampRatio(ratio) };
  const [step, rest] = [path[0], path.slice(1)];
  return step === 'a' ? { ...l, a: setRatio(l.a, rest, ratio) } : { ...l, b: setRatio(l.b, rest, ratio) };
}

/** Equal parts in a line, built from halves (so every divider can still be dragged). */
function line(items: Layout[], dir: Dir): Layout {
  if (items.length === 1) return items[0];
  const half = Math.ceil(items.length / 2);
  return { dir, ratio: half / items.length, a: line(items.slice(0, half), dir), b: line(items.slice(half), dir) };
}

/**
 * Evens out the panes: neighbours split the same way get equal shares (like tmux "even"), so
 * dropping tab after tab on the right edge gives 4 equal columns, not 1/2, 1/4, 1/8, 1/8.
 * Divider positions set by hand are reset.
 */
export function balance(l: Layout | null): Layout | null {
  if (!l || 'tab' in l) return l;
  const run = (n: Layout, dir: Dir): Layout[] => ('tab' in n || n.dir !== dir ? [n] : [...run(n.a, dir), ...run(n.b, dir)]);
  return line(run(l, l.dir).map((n) => balance(n)!), l.dir);
}

/**
 * The tabs in an even grid, row by row: 4 give 2 × 2, 16 give 4 × 4, 3 give two above one.
 * At most `MAX_PANES`; fewer than two tabs: `null` (one tab, no split).
 */
export function grid(keys: number[]): Layout | null {
  const list = keys.slice(0, MAX_PANES);
  if (list.length < 2) return null;
  const cols = Math.ceil(Math.sqrt(list.length));
  const rows: Layout[] = [];
  for (let i = 0; i < list.length; i += cols) {
    rows.push(line(list.slice(i, i + cols).map((tab) => ({ tab })), 'row'));
  }
  return line(rows, 'column');
}

/** CSS `inset` for a pane: a 1 px gap (half on each side) at every inner edge, where a divider line is. */
export function insetOf([l, t, r, b]: Rect): string {
  const e = 1e-9;
  const side = (v: number, inner: boolean) => `calc(${v * 100}% + ${inner ? 0.5 : 0}px)`;
  return [side(t, t > e), side(1 - r, r < 1 - e), side(1 - b, b < 1 - e), side(l, l > e)].join(' ');
}

/** Shared typing goes past the pane with the keyboard only when it is one of at least two chosen. */
export const reachesMany = (chosen: number[], key: number) => chosen.length > 1 && chosen.includes(key);
