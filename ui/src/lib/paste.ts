// Pasting into a terminal: when to ask first, and what the question shows.
import { t } from './i18n.ts';

/** Control characters other than line breaks and Tab (ESC could end bracketed paste). */
const CONTROL = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\x80-\x9f]/;

/** Shows as nothing, reads as a space or turns the text around: format, default-ignorable and
 *  variation selector characters, the blank Braille pattern and every separator but the space. */
const UNSEEN = /(?! )[\p{Cf}\p{Default_Ignorable_Code_Point}\p{Variation_Selector}\p{Z}\u2800]/u;

const code = (c: string) => `<U+${c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, '0')}>`;

/**
 * Why a paste needs a yes: control characters always; a line break (the server runs the line at
 * once without bracketed paste) unless the program is set to paste at once (`ask`) or the tab was
 * told not to ask (`trusted`, which does not count while typing to several panes: `shared`).
 */
export function pasteCheck(text: string, { ask = true, trusted = false, shared = false, changed = false } = {}): 'control' | 'changed' | 'lines' | null {
  if (CONTROL.test(text)) return 'control';
  // The encoding changes it: asked whatever the settings.
  if (changed) return 'changed';
  return ask && (!trusted || shared) && /[\r\n]/.test(text) ? 'lines' : null;
}

/** A control character as the terminal convention writes it: ESC is ^[, BEL is ^G, DEL is ^?. */
function caret(c: string): string {
  const code = c.codePointAt(0)!;
  if (code === 0x7f) return '^?';
  if (code < 0x20) return '^' + String.fromCharCode(code + 0x40);
  return '<' + code.toString(16) + '>';
}

/** One character as the questions write it. A lone CR is sent, so it is shown. */
export const visible = (c: string) =>
  c === '\t' ? '    ' : c === '\r' ? '^M' : CONTROL.test(c) ? caret(c) : UNSEEN.test(c) ? code(c) : c;

/** Excerpts around control characters the start of the text does not show. */
const EXCERPTS = 50;

/** Padding that would push the rest of a line out of sight. */
const GAP = new RegExp(`(?:[ \\t]|${UNSEEN.source}){4,}`, 'gu');
/** A run as one sign with its length; unusual characters in it are named (at most eight). */
export const fold = (l: string) => l.replace(GAP, (s) => {
  const chars = [...s];
  const odd = [...new Set(chars.filter((c) => UNSEEN.test(c)))];
  return `${odd.length ? odd.slice(0, 8).map(code).join('') + (odd.length > 8 ? '…' : '') : '␣'}×${chars.length}`;
});
/** Untrusted text as a question shows it. */
export const written = (s: string) => [...fold(s)].map(visible).join('');

/** Lines of the end of the text shown when not all fit. */
const TAIL = 5;

/**
 * The text for the question: at most `maxLines` lines of `width` characters, from the start and
 * the end of the text, with a count of the lines left out. Long lines keep their end too.
 * Control characters are written as ^[ (never sent to the screen as they are). Every control
 * character past the start gets an excerpt around it (at most fifty, then a count; the question
 * scrolls), so the question shows what it asks about.
 */
export function pastePreview(text: string, maxLines = 5, width = 80): string {
  // Trailing blank lines would leave the shown end of the text empty.
  // A loop: the same as a regex ending in $ is quadratic on a long run of spaces.
  let stop = text.length;
  while (stop && ' \t\r\n'.includes(text[stop - 1])) stop--;
  const all = text.slice(0, stop).split(/\r\n|\r|\n/).map(fold);
  const clean = (l: string) => [...l].map(visible).join('');
  const tail = Math.min(TAIL, maxLines >> 1);
  const head = all.length > maxLines ? maxLines - tail : maxLines;
  const keep = Math.floor(width / 4); // of a cut line's end
  const start = width - 1 - keep;
  const isCut = (l: string) => l.length > width * 4 || clean(l).length > width;
  const row = (l: string) =>
    isCut(l) ? clean(l.slice(0, width * 4)).slice(0, start) + '…' + clean(l.slice(-width * 4)).slice(-keep) : clean(l);
  const shown = all.slice(0, head).map(row);
  if (all.length > maxLines) shown.push(t('session.paste.hidden', { n: all.length - maxLines }), ...all.slice(-tail).map(row));
  const excerpts: string[] = [];
  let more = 0;
  all.forEach((l, line) => {
    if (!CONTROL.test(l)) return;
    const chars = [...l];
    const room = isCut(l) ? start : width; // shown from the start of the row
    let at = 0; // place in `l` (code units), as `chars` has code points
    let end = 0; // the last excerpt of this line reaches here
    chars.forEach((c, i) => {
      const here = at;
      at += c.length;
      if (!CONTROL.test(c) || i < end) return;
      if (line < head && here < room && clean(l.slice(0, here + 1)).length <= room) return;
      if (excerpts.length === EXCERPTS) return void more++;
      end = i + 40;
      excerpts.push(`${t('session.paste.at', { line: line + 1 })}: …${chars.slice(Math.max(0, i - 20), end).map(visible).join('')}…`);
    });
  });
  if (excerpts.length) shown.push('…');
  if (more) excerpts.push(t('session.paste.more', { n: more }));
  return [...shown, ...excerpts].join('\n');
}
