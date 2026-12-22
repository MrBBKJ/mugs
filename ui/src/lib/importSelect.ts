export interface Row { depth: number; folder: boolean }

/** Hosts (not folders) below row `i`, or `i` itself for a host. */
function hostsAt(rows: Row[], i: number): number[] {
  if (!rows[i].folder) return [i];
  const out: number[] = [];
  for (let j = i + 1; j < rows.length && rows[j].depth > rows[i].depth; j++) if (!rows[j].folder) out.push(j);
  return out;
}

export const selectAll = (rows: Row[]): Set<number> => new Set(rows.flatMap((r, i) => (r.folder ? [] : [i])));

/** A host toggles itself; a folder toggles everything in it (all selected: clears them, else selects them). */
export function toggleRow(rows: Row[], sel: Set<number>, i: number): Set<number> {
  const hs = hostsAt(rows, i);
  const next = new Set(sel);
  const all = hs.length > 0 && hs.every((h) => sel.has(h));
  for (const h of hs) (all ? next.delete(h) : next.add(h));
  return next;
}

/** Only the node `id`, a folder with all that is in it (nothing when it is not there). */
export function pickOnly(rows: (Row & { node: { id: string } })[], id: string): Set<number> {
  const i = rows.findIndex((r) => r.node.id === id);
  return i < 0 ? new Set() : toggleRow(rows, new Set(), i);
}

/** `true` all picked, `false` none, `null` some (for an indeterminate box). */
export function state(rows: Row[], sel: Set<number>, i?: number): boolean | null {
  const hs = i === undefined ? [...selectAll(rows)] : hostsAt(rows, i);
  const n = hs.filter((h) => sel.has(h)).length;
  return n === 0 ? false : n === hs.length ? true : null;
}

/** The host tree as rows in preorder. An empty folder is a row of its own that can be picked like a host
 *  (`folder: false`); `dir` says it is a folder. */
export function treeRows<N extends { folder: boolean; children: N[] }>(nodes: N[], depth = 0): (Row & { node: N; dir: boolean })[] {
  return nodes.flatMap((node) => [
    { depth, node, dir: node.folder, folder: node.folder && node.children.length > 0 },
    ...treeRows(node.children, depth + 1),
  ]);
}

/** Ids for an export: `null` all of them, else the picked rows and the wholly picked folders. */
export function pickedIds(rows: (Row & { node: { id: string } })[], sel: Set<number>): string[] | null {
  if (rows.length && state(rows, sel) === true) return null;
  return rows.flatMap((r, i) => (state(rows, sel, i) === true ? [r.node.id] : []));
}

/** Half-picked folder: the box shows a dash (a Svelte action). */
export function dash(node: HTMLInputElement, v: boolean | null) {
  node.indeterminate = v === null;
  return { update: (n: boolean | null) => { node.indeterminate = n === null; } };
}
