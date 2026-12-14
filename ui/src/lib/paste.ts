// Pasting into a terminal: when to ask first, and what the question shows.
import { t } from './i18n.ts';

/** Control characters other than line breaks and Tab (ESC could end bracketed paste). */
const CONTROL = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\x80-\x9f]/;

/** Characters that show as nothing or turn the text around (`model::hidden_char`): written as
 *  their code, so the preview shows what is really there. */
const HIDDEN = /[\u00ad\u061c\u180e\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb]/;

/** Whether a paste needs a yes: only control characters do (several lines or a lot of text go straight in). */
export const pasteCheck = (text: string): boolean => CONTROL.test(text);

/** A control character as the terminal convention writes it: ESC is ^[, BEL is ^G, DEL is ^?. */
function caret(c: string): string {
  const code = c.codePointAt(0)!;
  if (code === 0x7f) return '^?';
  if (code < 0x20) return '^' + String.fromCharCode(code + 0x40);
  return '<' + code.toString(16) + '>';
}

/** One character as the preview writes it. */
const visible = (c: string) => (c === '\t' ? '    ' : CONTROL.test(c) || HIDDEN.test(c) ? caret(c) : c);

/**
 * The start of the text for the question: at most `maxLines` lines of `width` characters,
 * control characters written as ^[ (never sent to the screen as they are). When the first
 * control character is past what that shows, an excerpt around it follows, so the question
 * always shows what it asks about.
 */
export function pastePreview(text: string, maxLines = 5, width = 80): string {
  const all = text.replace(/(\r\n|\r|\n)$/, '').split(/\r\n|\r|\n/);
  const clean = (l: string) => [...l.slice(0, width * 4)].map(visible).join('');
  const shown = all.slice(0, maxLines).map((l) => {
    const c = clean(l);
    return c.length > width ? c.slice(0, width - 1) + '…' : c;
  });
  let out = shown.join('\n') + (all.length > maxLines ? '\n…' : '');
  const line = all.findIndex((l) => CONTROL.test(l));
  if (line >= 0) {
    const at = all[line].search(CONTROL);
    const upTo = clean(all[line].slice(0, at + 1));
    const seen = line < maxLines && at < width * 4 && (clean(all[line]).length <= width || upTo.length <= width - 1);
    if (!seen) {
      const chars = [...all[line]];
      const i = [...all[line].slice(0, at)].length;
      const excerpt = chars.slice(Math.max(0, i - 20), i + 40).map(visible).join('');
      out += `${out.endsWith('\n…') ? '' : '\n…'}\n${t('session.paste.at', { line: line + 1 })}: …${excerpt}…`;
    }
  }
  return out;
}

/** The question's text: why it matters, then the start of the text. */
export const pasteQuestion = (preview: string): string => `${t('session.paste.text')}\n\n${preview}`;
