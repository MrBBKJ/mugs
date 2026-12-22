// Search in a host's connection notes.
import { fold, words } from './treeFilter.ts';

/** Every word of the query in the note's text or its shown dates. */
export function filterNotes<T extends { text: string }>(notes: T[], query: string, dates: (n: T) => string): T[] {
  const ws = words(query);
  if (!ws.length) return notes;
  return notes.filter((n) => {
    const text = fold(`${n.text} ${dates(n)}`);
    return ws.every((w) => text.includes(w));
  });
}
