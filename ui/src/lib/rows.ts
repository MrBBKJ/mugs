/** Lists this short are drawn whole. */
const SMALL = 200;
/** Rows drawn beyond each edge of the view. */
const SPARE = 15;

/**
 * Which of `n` equally high rows to draw, ascending. Always the first and the last one (Tab into the
 * list lands on them, and the last one keeps the full scroll height) and the focused one with its
 * neighbours (removing it would lose the focus; Tab goes on to the next one).
 */
export function shownRows(n: number, top: number, view: number, height: number, focused: number | null): number[] {
  if (n <= SMALL) return Array.from({ length: n }, (_, i) => i);
  // Not measured yet: a few rows, to measure one.
  const h = height || Infinity;
  const fit = Math.ceil(view / h);
  // `top` may be from a longer folder.
  const at = Math.max(0, Math.min(Math.floor(top / h), n - fit));
  const out = new Set([0, n - 1]);
  for (let i = Math.max(0, at - SPARE); i < Math.min(n, at + fit + SPARE); i++) out.add(i);
  if (focused !== null && focused < n) for (let i = Math.max(0, focused - 1); i <= Math.min(n - 1, focused + 1); i++) out.add(i);
  return [...out].sort((a, b) => a - b);
}
