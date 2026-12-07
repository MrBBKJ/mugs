/** The folders above `id`, nearest first (`parentOf` maps an id to its folder; a loop in it ends the walk). */
export function ancestors(id: string, parentOf: (id: string) => string | null | undefined): string[] {
  const out: string[] = [];
  for (let p = parentOf(id) ?? null; p && !out.includes(p); p = parentOf(p) ?? null) out.push(p);
  return out;
}
