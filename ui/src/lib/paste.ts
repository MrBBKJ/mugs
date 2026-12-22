// Pasting into a terminal: when to ask first, and what the question shows.
import { t } from './i18n.ts';

/** Control characters other than line breaks and Tab (ESC could end bracketed paste). */
const CONTROL = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\x80-\x9f]/;

/** Characters that show as nothing or turn the text around (`model::hidden_char`): written as
 *  their code, so the preview shows what is really there. */
const HIDDEN = /[\u00ad\u061c\u180e\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb]/;

/**
 * Why a paste needs a yes: control characters always; a line break (the server runs the line at
 * once without bracketed paste) unless the program is set to paste at once (`ask`) or the tab was
 * told not to ask (`trusted`, which does not count while typing to several panes: `shared`).
 */
export function pasteCheck(text: string, { ask = true, trusted = false, shared = false } = {}): 'control' | 'lines' | null {
  if (CONTROL.test(text)) return 'control';
  return ask && (!trusted || shared) && /[\r\n]/.test(text) ? 'lines' : null;
}

/** A control character as the terminal convention writes it: ESC is ^[, BEL is ^G, DEL is ^?. */
function caret(c: string): string {
  const code = c.codePointAt(0)!;
  if (code === 0x7f) return '^?';
  if (code < 0x20) return '^' + String.fromCharCode(code + 0x40);
  return '<' + code.toString(16) + '>';
}

/** One character as the preview writes it. */
const visible = (c: string) => (c === '\t' ? '    ' : CONTROL.test(c) || HIDDEN.test(c) ? caret(c) : c);

/** Excerpts around control characters the start of the text does not show. */
const EXCERPTS = 50;

/**
 * The start of the text for the question: at most `maxLines` lines of `width` characters,
 * control characters written as ^[ (never sent to the screen as they are). Every control
 * character past what that shows gets an excerpt around it (at most fifty, then a count; the question scrolls), so
 * the question shows what it asks about.
 */
export function pastePreview(text: string, maxLines = 5, width = 80): string {
  const all = text.replace(/(\r\n|\r|\n)$/, '').split(/\r\n|\r|\n/);
  const clean = (l: string) => [...l.slice(0, width * 4)].map(visible).join('');
  const shown = all.slice(0, maxLines).map((l) => {
    const c = clean(l);
    return c.length > width ? c.slice(0, width - 1) + '…' : c;
  });
  const excerpts: string[] = [];
  let more = 0;
  all.forEach((l, line) => {
    if (!CONTROL.test(l)) return;
    const chars = [...l];
    const fits = line < maxLines && clean(l).length <= width;
    let at = 0; // place in `l` (code units), as `chars` has code points
    let end = 0; // the last excerpt of this line reaches here
    chars.forEach((c, i) => {
      const here = at;
      at += c.length;
      if (!CONTROL.test(c) || i < end) return;
      if (line < maxLines && here < width * 4 && (fits || clean(l.slice(0, here + 1)).length <= width - 1)) return;
      if (excerpts.length === EXCERPTS) return void more++;
      end = i + 40;
      excerpts.push(`${t('session.paste.at', { line: line + 1 })}: …${chars.slice(Math.max(0, i - 20), end).map(visible).join('')}…`);
    });
  });
  if (all.length > maxLines) shown.push('…');
  else if (excerpts.length) shown.push('…');
  if (more) excerpts.push(t('session.paste.more', { n: more }));
  return [...shown, ...excerpts].join('\n');
}
