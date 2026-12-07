// Pasting into a terminal: when to ask first, and what the question shows.

/** Above this many characters a paste is "large" and asked about even on one line. */
export const LARGE_PASTE = 5000;

/** Control characters other than line breaks and Tab (ESC could end bracketed paste). */
const CONTROL = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\x80-\x9f]/;

export interface PasteCheck {
  lines: number;
  chars: number;
  control: boolean;
  large: boolean;
}

/**
 * Why a paste needs a yes: `null` when it is one plain line. Every line break is a press of
 * Enter, so the server may run the lines as commands (a trailing break runs the only one).
 */
export function pasteCheck(text: string): PasteCheck | null {
  const breaks = text.match(/\r\n|\r|\n/g)?.length ?? 0;
  const control = CONTROL.test(text);
  const large = text.length > LARGE_PASTE;
  if (!breaks && !control && !large) return null;
  return { lines: breaks + 1 - (/(\r\n|\r|\n)$/.test(text) ? 1 : 0), chars: text.length, control, large };
}

/** A control character as the terminal convention writes it: ESC is ^[, BEL is ^G, DEL is ^?. */
function caret(c: string): string {
  const code = c.charCodeAt(0);
  if (code === 0x7f) return '^?';
  if (code < 0x20) return '^' + String.fromCharCode(code + 0x40);
  return '<' + code.toString(16) + '>';
}

/**
 * The start of the text for the question: at most `maxLines` lines of `width` characters,
 * control characters written as ^[ (never sent to the screen as they are).
 */
export function pastePreview(text: string, maxLines = 5, width = 80): string {
  const all = text.replace(/(\r\n|\r|\n)$/, '').split(/\r\n|\r|\n/);
  const shown = all.slice(0, maxLines).map((l) => {
    const clean = [...l.slice(0, width * 4)].map((c) => (c === '\t' ? '    ' : CONTROL.test(c) ? caret(c) : c)).join('');
    return clean.length > width ? clean.slice(0, width - 1) + '…' : clean;
  });
  return shown.join('\n') + (all.length > maxLines ? '\n…' : '');
}

/** The question's text: what is in the clipboard and why it matters. */
export function pasteQuestion(c: PasteCheck, preview: string): string {
  const what: string[] = [];
  const few = c.lines % 10 >= 2 && c.lines % 10 <= 4 && (c.lines % 100 < 12 || c.lines % 100 > 14);
  if (c.lines > 1) what.push(`${c.lines} ${few ? 'linie' : 'linii'}`);
  else if (c.lines === 1 && !c.large && !c.control) what.push('linię zakończoną Enterem');
  if (c.large) what.push(`${c.chars} znaków`);
  if (c.control) what.push('znaki sterujące (pokazane jako ^ i znak, np. ^[ to Esc)');
  return `Schowek zawiera ${what.join(', ')}. Każdy koniec linii działa jak Enter: serwer może od razu wykonać te polecenia.\n\n${preview}`;
}
