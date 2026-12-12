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

function parts(line: string): Part[] {
  return line
    .split(/( {4,}|\t+|[^\S \t]+|[^\x20-\x7e\s]+)/)
    .map((s, i): Part => {
      if (i % 2 === 0) return { text: s, kind: '' };
      if (s[0] === ' ') return { text: run('␣', s.length), kind: 'gap' };
      if (s[0] === '\t') return { text: run('⇥', s.length), kind: 'odd' };
      // No-break and other unusual spaces: they look like a space, the shell does not take them for one.
      if (/^\s/.test(s)) return { text: run('⍽', s.length), kind: 'odd' };
      return { text: s, kind: 'odd' };
    })
    .filter((p) => p.text);
}

/** `text` as typed: the trailing blank is not sent (`sendLoginSoon` in Terminal.svelte). */
export function commandRows(text: string): Row[] {
  const rows: Row[] = [];
  text.replace(/\s+$/, '').split('\n').forEach((line, i) => {
    const last = rows.at(-1);
    if (!line && last && !last.parts.length) last.to = i + 1;
    else rows.push({ from: i + 1, to: i + 1, parts: parts(line) });
  });
  return rows;
}
