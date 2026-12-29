import { written } from './paste.ts';

// Login commands as the approval card lists them: every line that is sent, in little room.
// Nothing is left out: what is folded together says what it was and how many.

export interface Part {
  text: string;
  /** `odd`: not plain ASCII (a look-alike letter, an unusual space, a tab). `gap`: a run of spaces. */
  kind: '' | 'odd' | 'gap';
}
export interface Row {
  from: number;
  /** Last line of a run of empty lines, else the same as `from`. */
  to: number;
  /** Empty for a run of empty lines (each still an Enter). */
  parts: Part[];
}

/** A run of `n` spaces or tabs as one sign. */
const run = (sign: string, n: number) => (n > 1 ? `${sign}×${n}` : sign);

/** Also spaces at the very end of a line, however few. */
const SPLIT = /( {4,}| +$|\t+|[^\x20-\x7e\t]+)/;

function parts(line: string): Part[] {
  return line
    .split(SPLIT)
    .map((s, i): Part => {
      if (i % 2 === 0) return { text: s, kind: '' };
      if (s[0] === ' ') return { text: run('␣', s.length), kind: 'gap' };
      if (s[0] === '\t') return { text: run('⇥', s.length), kind: 'odd' };
      // Other letters, unusual spaces and what shows as nothing: the last two as their code.
      return { text: written(s), kind: 'odd' };
    })
    .filter((p) => p.text);
}

/** `text` as typed: the trailing blank is not sent (`sendLoginSoon` in Terminal.svelte).
 *  `whole`: all of it is sent (a saved command), so the trailing blank is shown. */
export function commandRows(text: string, whole = false): Row[] {
  const rows: Row[] = [];
  (whole ? text : text.replace(/\s+$/, '')).split('\n').forEach((line, i) => {
    const last = rows.at(-1);
    if (!line && last && !last.parts.length) last.to = i + 1;
    else rows.push({ from: i + 1, to: i + 1, parts: parts(line) });
  });
  return rows;
}
