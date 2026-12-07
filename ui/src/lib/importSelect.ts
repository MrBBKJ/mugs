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

/** `true` all picked, `false` none, `null` some (for an indeterminate box). */
export function state(rows: Row[], sel: Set<number>, i?: number): boolean | null {
  const hs = i === undefined ? [...selectAll(rows)] : hostsAt(rows, i);
  const n = hs.filter((h) => sel.has(h)).length;
  return n === 0 ? false : n === hs.length ? true : null;
}
