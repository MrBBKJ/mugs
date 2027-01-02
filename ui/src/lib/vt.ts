/** Terminal helpers: screen size, VT keys and identity, key maps, colours. Pure (tested by `npm run test:ui`). */

import type { Action, Binding, Colors, LookValues, Nrcs } from './api';
import { altGraph, MAC } from './combo.ts';
import { labels, t } from './i18n.ts';

/** Font size of a screen that follows the window, and the bounds of a scaled one. */
export const BASE_FONT = 14;
export const MIN_FONT = 6;
export const MAX_FONT = 40;
/** Columns after the server's `ESC[?3h` (DECCOLM). */
export const WIDE_COLS = 132;

export interface Cell { width: number; height: number }

/**
 * Largest font size, in half-pixel steps, at which `cols` columns (and `rows` rows when
 * given) fit into `width`×`height` pixels. `cell` was measured at font size `at`; cells
 * grow in proportion to the font, give or take the rounding `fits` checks afterwards.
 */
export function fontFor(
  width: number, height: number, cols: number, rows: number | null, cell: Cell, at: number, max: number,
): number {
  const byWidth = (at * width) / (cols * cell.width);
  const byHeight = rows ? (at * height) / (rows * cell.height) : Infinity;
  const size = Math.floor(Math.min(byWidth, byHeight, max) * 2) / 2;
  return Math.max(MIN_FONT, size);
}

export function fits(width: number, height: number, cols: number, rows: number | null, cell: Cell): boolean {
  return cols * cell.width <= width && (!rows || rows * cell.height <= height);
}

/**
 * Reply to the primary device attributes query (`ESC[c`) for VT220 and VT320 types, so the
 * server sees the terminal it was told about; `null` leaves xterm.js's own (VT100 class).
 * Advertised: 132 columns (1), selective erase (6), national character sets (9).
 */
export function deviceAttributes(type: string | null): string | null {
  const t = (type ?? '').toLowerCase();
  if (/^vt102/.test(t)) return '\x1b[?6c';
  if (/^vt2\d\d/.test(t)) return '\x1b[?62;1;6;9c';
  if (/^vt3\d\d/.test(t)) return '\x1b[?63;1;6;9c';
  if (/^vt4\d\d/.test(t)) return '\x1b[?64;1;6;9c';
  if (/^vt5\d\d/.test(t)) return '\x1b[?65;1;6;9c';
  return null;
}

/**
 * The shell's folder from OSC 7 (`file://host/percent/encoded`), as base64 bytes for SFTP.
 * The server writes it, so: only an absolute path, at most 4096 bytes, no control characters.
 * shortcut: unencoded non-ASCII is taken as UTF-8 (shells encode it); encode with the host's
 * character set in Rust if one does not.
 */
export function osc7Path(data: string): string | null {
  if (data.length > 16384) return null;
  const path = /^file:\/\/[^/]*(\/[^]*)$/.exec(data)?.[1];
  if (!path) return null;
  const bytes = (path.match(/%[0-9a-fA-F]{2}|[^]/gu) ?? []).flatMap((p) =>
    p.length === 3 && p[0] === '%' ? [parseInt(p.slice(1), 16)] : [...new TextEncoder().encode(p)]);
  if (bytes.length > 4096 || bytes.some((b) => b < 0x20 || b === 0x7f)) return null;
  if (/\p{Cc}/u.test(new TextDecoder().decode(new Uint8Array(bytes)))) return null;
  return btoa(String.fromCharCode(...bytes));
}

// ---- key maps (M8 stage 3) ----

/** Modes the server sets that change what keys send (from `term.modes`). */
export interface KeyModes { appCursor: boolean; appKeypad: boolean }

/** VT220 function key → the number in `CSI n ~` (F6–F20) and in DECUDK key selectors. */
const FKEY_CODE: Record<number, number> = {
  5: 15, 6: 17, 7: 18, 8: 19, 9: 20, 10: 21, 11: 23, 12: 24, 13: 25, 14: 26, 15: 28, 16: 29, 17: 31, 18: 32, 19: 33, 20: 34,
};
const EDIT: Record<string, number> = { find: 1, 'insert-here': 2, remove: 3, select: 4, prev: 5, next: 6 };
const ARROWS: Record<string, string> = { up: 'A', down: 'B', right: 'C', left: 'D' };
const KEYPAD: Record<string, [string, string]> = {
  'kp-minus': ['-', 'm'], 'kp-comma': [',', 'l'], 'kp-period': ['.', 'n'], 'kp-enter': ['\r', 'M'],
};

/**
 * What a terminal key (a name from `vtKeys`) sends: VT220 sequences, cursor and keypad keys
 * by the modes the server set. `udk` holds server-programmed keys (DECUDK) by F number;
 * an unprogrammed one sends nothing, as on a VT220. `null`: unknown name.
 */
export function vtKeyBytes(name: string, modes: KeyModes, udk: Map<number, string>): string | null {
  const f = /^f(\d+)$/.exec(name);
  if (f) {
    const n = Number(f[1]);
    if (n >= 1 && n <= 4) return '\x1bO' + 'PQRS'[n - 1];
    return FKEY_CODE[n] ? `\x1b[${FKEY_CODE[n]}~` : null;
  }
  const u = /^udk-f(\d+)$/.exec(name);
  if (u) return FKEY_CODE[Number(u[1])] && Number(u[1]) >= 6 ? (udk.get(Number(u[1])) ?? '') : null;
  if (name === 'help') return '\x1b[28~';
  if (name === 'do') return '\x1b[29~';
  if (name in EDIT) return `\x1b[${EDIT[name]}~`;
  const pf = /^pf([1-4])$/.exec(name);
  if (pf) return '\x1bO' + 'PQRS'[Number(pf[1]) - 1];
  if (name in ARROWS) return (modes.appCursor ? '\x1bO' : '\x1b[') + ARROWS[name];
  const kp = /^kp-(\d)$/.exec(name);
  if (kp) return modes.appKeypad ? '\x1bO' + 'pqrstuvwxy'[Number(kp[1])] : kp[1];
  if (name in KEYPAD) return modes.appKeypad ? '\x1bO' + KEYPAD[name][1] : KEYPAD[name][0];
  return { backspace: '\x7f', tab: '\t', return: '\r', escape: '\x1b' }[name] ?? null;
}

/** Labels for the key map editor. */
export function vtKeyLabel(name: string): string {
  const special: Record<string, string> = {
    find: 'Find', 'insert-here': 'Insert Here', remove: 'Remove', select: 'Select', prev: 'Prev Screen',
    next: 'Next Screen', help: 'Help (F15)', do: 'Do (F16)', up: '↑', down: '↓', left: '←', right: '→',
    'kp-minus': 'Keypad −', 'kp-comma': 'Keypad ,', 'kp-period': 'Keypad .', 'kp-enter': 'Keypad Enter',
    backspace: 'Backspace (DEL)', tab: 'Tab', return: 'Return', escape: 'Esc',
  };
  if (special[name]) return special[name];
  const u = /^udk-f(\d+)$/.exec(name);
  if (u) return `UDK F${u[1]} (Shift+F${u[1]} VT220)`;
  const k = /^kp-(\d)$/.exec(name);
  if (k) return `Keypad ${k[1]}`;
  return name.toUpperCase();
}

/** Groups of terminal keys, in the order a key picker lists them. */
export type VtKeyGroup = 'fn' | 'udk' | 'edit' | 'cursor' | 'keypad' | 'other';
export const VT_KEY_GROUPS: VtKeyGroup[] = ['fn', 'udk', 'edit', 'cursor', 'keypad', 'other'];
export function vtKeyGroup(name: string): VtKeyGroup {
  if (/^udk-/.test(name)) return 'udk';
  if (/^f\d+$/.test(name) || name === 'help' || name === 'do') return 'fn';
  if (['find', 'insert-here', 'remove', 'select', 'prev', 'next'].includes(name)) return 'edit';
  if (['up', 'down', 'left', 'right'].includes(name)) return 'cursor';
  if (/^(pf\d|kp-)/.test(name)) return 'keypad';
  return 'other';
}

/**
 * Text with escapes as typed in the editor: `\e` ESC, `\r`, `\n`, `\t`, `\\`, `\^` (a caret),
 * `\xHH` (00–7F), `\u{H…}` (any character) and `^X` (Ctrl+X, `^?` = DEL). Throws a message for a bad escape.
 */
export function parseSend(src: string): string {
  let out = '';
  for (let i = 0; i < src.length; i++) {
    const c = src[i];
    if (c === '\\') {
      const n = src[++i];
      if (n === undefined) throw t('settings.send.trailing');
      if (n === 'x') {
        const hex = src.slice(i + 1, i + 3);
        if (!/^[0-7][0-9a-fA-F]$/.test(hex)) throw t('settings.send.hex', { hex });
        out += String.fromCharCode(parseInt(hex, 16));
        i += 2;
        continue;
      }
      if (n === 'u') {
        const m = /^\{([0-9a-fA-F]{1,6})\}/.exec(src.slice(i + 1));
        const code = m ? parseInt(m[1], 16) : NaN;
        if (!(code <= 0x10ffff) || (code >= 0xd800 && code <= 0xdfff)) throw t('settings.send.uni');
        out += String.fromCodePoint(code);
        i += m![0].length;
        continue;
      }
      const map: Record<string, string> = { e: '\x1b', r: '\r', n: '\n', t: '\t', '\\': '\\', '^': '^' };
      if (!(n in map)) throw t('settings.send.unknown', { c: n });
      out += map[n];
    } else if (c === '^' && i + 1 < src.length) {
      const n = src[++i].toUpperCase();
      if (n === '?') out += '\x7f';
      else if (n >= '@' && n <= '_') out += String.fromCharCode(n.charCodeAt(0) - 64);
      else throw t('settings.send.ctrl', { c: src[i] });
    } else {
      out += c;
    }
  }
  return out;
}

/** C1 controls, text-direction and other characters that show as nothing (`model::hidden_char` and more). */
const UNSEEN = /[\x80-\x9f\u2800\p{Cf}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/u;

/** The editor form of `text` (inverse of `parseSend`). */
export function formatSend(text: string): string {
  let out = '';
  for (const c of text) {
    const code = c.codePointAt(0)!;
    if (c === '\x1b') out += '\\e';
    else if (c === '\r') out += '\\r';
    else if (c === '\n') out += '\\n';
    else if (c === '\t') out += '\\t';
    else if (c === '\\') out += '\\\\';
    else if (c === '^') out += '\\^';
    else if (code === 0x7f) out += '^?';
    else if (code < 0x20) out += '^' + String.fromCharCode(code + 64);
    else if (UNSEEN.test(c)) out += `\\u{${code.toString(16).toUpperCase()}}`;
    else out += c;
  }
  return out;
}

/** UTF-8 bytes in hex, for the editor's preview. */
export function bytesPreview(text: string): string {
  return [...new TextEncoder().encode(text)].map((b) => b.toString(16).padStart(2, '0')).join(' ');
}

/** "Ctrl+Shift+F1", "Num 7", "A"; on a Mac "⌃⇧F1" (here Ctrl is the real Control key, ⌘ is Meta). */
export function keyLabel(b: Pick<Binding, 'key' | 'ctrl' | 'alt' | 'shift' | 'meta'>, mac = false): string {
  const key = b.key.replace(/^Key(.)$/, '$1').replace(/^Digit(.)$/, '$1').replace(/^Numpad/, 'Num ');
  if (!mac) return [b.ctrl && 'Ctrl', b.alt && 'Alt', b.shift && 'Shift', b.meta && 'Meta', key].filter(Boolean).join('+');
  const mods = [b.ctrl && '⌃', b.alt && '⌥', b.shift && '⇧', b.meta && '⌘'].filter(Boolean).join('');
  return mods && key.length > 1 ? `${mods} ${key}` : mods + key;
}

export function matches(b: Binding, e: KeyboardEvent, mac = MAC): boolean {
  // AltGr (Ctrl+Alt on Windows): the character typed with it is no binding.
  if (!mac && altGraph(e)) return false;
  return b.key === e.code && !!b.ctrl === e.ctrlKey && !!b.alt === e.altKey && !!b.shift === e.shiftKey && !!b.meta === e.metaKey;
}

/** What an action sends (`null`: not a sending action, or an unknown key). */
export function actionText(a: Action, modes: KeyModes, udk: Map<number, string>): string | null {
  if (a.kind === 'send') return a.text;
  if (a.kind === 'terminal') return vtKeyBytes(a.key, modes, udk);
  return null;
}

// ---- server-programmed keys (DECUDK, stage 5) ----

/** DECUDK key selector → F number. */
const UDK_SELECTOR: Record<number, number> = Object.fromEntries(
  Object.entries(FKEY_CODE).filter(([f]) => Number(f) >= 6).map(([f, code]) => [code, Number(f)]),
);
/** Bytes all programmed keys may hold together (as a VT220). */
export const UDK_MAX_BYTES = 256;

export interface UdkState { keys: Map<number, string>; locked: boolean }

/**
 * Applies `DCS Pc ; Pl | Ky/hex ; … ST`. Pc 0 (or none) clears every key first, 1 only the
 * ones loaded; Pl 0 (or none) locks the keys afterwards, so later definitions are ignored.
 * A definition that would exceed `UDK_MAX_BYTES`, or is malformed, changes nothing.
 */
export function applyUdk(state: UdkState, params: number[], data: string): UdkState {
  // Two hex digits per byte plus selectors: anything longer cannot fit the limit.
  if (state.locked || data.length > 2 * UDK_MAX_BYTES + 15 * 4) return state;
  const [pc = 0, pl = 0] = params;
  const keys = pc === 0 ? new Map<number, string>() : new Map(state.keys);
  for (const part of data.split(';')) {
    if (!part) continue;
    const m = /^(\d+)\/([0-9a-fA-F]*)$/.exec(part);
    const f = m ? UDK_SELECTOR[Number(m[1])] : undefined;
    if (!m || !f || m[2].length % 2) return state;
    let text = '';
    for (let i = 0; i < m[2].length; i += 2) text += String.fromCharCode(parseInt(m[2].slice(i, i + 2), 16));
    keys.set(f, text);
  }
  const total = [...keys.values()].reduce((n, t) => n + t.length, 0);
  if (total > UDK_MAX_BYTES) return state;
  return { keys, locked: pl === 0 };
}

// ---- national character sets (stage 5) ----

/** `ESC ( X` designates the set to G0. */
export const NRCS_FINAL: Record<Nrcs, string> = {
  british: 'A', dutch: '4', finnish: 'C', french: 'R', 'french-canadian': 'Q', german: 'K',
  italian: 'Y', 'norwegian-danish': 'E', spanish: 'Z', swedish: 'H', swiss: '=',
};

// ---- appearance (stage 4) ----

export interface Palette { background: string; foreground: string; cursor: string; selection: string; ansi: string[] }

const TANGO = ['#2e3436', '#cc0000', '#4e9a06', '#c4a000', '#3465a4', '#75507b', '#06989a', '#d3d7cf',
  '#555753', '#ef2929', '#8ae234', '#fce94f', '#729fcf', '#ad7fa8', '#34e2e2', '#eeeeec'];
const SOLARIZED = ['#073642', '#dc322f', '#859900', '#b58900', '#268bd2', '#d33682', '#2aa198', '#eee8d5',
  '#002b36', '#cb4b16', '#586e75', '#657b83', '#839496', '#6c71c4', '#93a1a1', '#fdf6e3'];

const DRACULA = ['#21222c', '#ff5555', '#50fa7b', '#f1fa8c', '#bd93f9', '#ff79c6', '#8be9fd', '#f8f8f2',
  '#6272a4', '#ff6e6e', '#69ff94', '#ffffa5', '#d6acff', '#ff92df', '#a4ffff', '#ffffff'];

/** Light ANSI colours of own themes and Graphite (dark ones: TANGO); the navy and cream schemes have their own. */
const LIGHT_ANSI = ['#000000', '#c91b00', '#00a600', '#a68b00', '#0225c7', '#c930c7', '#00a5b4', '#bfbfbf',
  '#686868', '#e1251b', '#00b800', '#b39a00', '#4a5aff', '#e33fe3', '#00a8b4', '#4d4d4d'];
export const PLAIN_ANSI = { dark: TANGO, light: LIGHT_ANSI };

// Navy and cream: text colours 4.5:1 or more on their background (tested); navy's black is a background colour.
const DARK_ANSI = ['#3e434c', '#f47c7c', '#6fce7a', '#f0c35a', '#7db0f5', '#d69be0', '#5fd0d6', '#d5dbe6',
  '#9298a3', '#ff9d9d', '#96e6a0', '#ffdc8a', '#a8ccff', '#ecbdf4', '#94e8ec', '#ffffff'];
const CREAM_ANSI = ['#16213a', '#b42318', '#17702f', '#8a5a00', '#1d55b0', '#8b2a8f', '#0b6a73', '#6a6c73',
  '#4d586f', '#c0261c', '#1a7a34', '#925f00', '#2a62c0', '#a1359f', '#0c727c', '#5c6170'];

/** Built-in colour schemes (`model::Colors` names); `app` is the program's theme, see `appScheme`. */
export const SCHEMES: Record<Exclude<Colors['scheme'], 'custom' | 'app'>, { label: string } & Palette> = {
  dark: { get label() { return t('common.scheme.dark'); }, background: '#1b1d21', foreground: '#dfe2e7', cursor: '#3cc8b4', selection: '#3e434c', ansi: DARK_ANSI },
  light: { get label() { return t('common.scheme.light'); }, background: '#fbf7ee', foreground: '#1d2740', cursor: '#1f3157', selection: '#d8d8da', ansi: CREAM_ANSI },
  dracula: { get label() { return t('common.scheme.dracula'); }, background: '#282a36', foreground: '#f8f8f2', cursor: '#f8f8f2', selection: '#44475a', ansi: DRACULA },
  'solarized-dark': { get label() { return t('common.scheme.solarized-dark'); }, background: '#002b36', foreground: '#839496', cursor: '#93a1a1', selection: '#073642', ansi: SOLARIZED },
  'solarized-light': { get label() { return t('common.scheme.solarized-light'); }, background: '#fdf6e3', foreground: '#657b83', cursor: '#586e75', selection: '#eee8d5', ansi: SOLARIZED },
  green: {
    get label() { return t('common.scheme.green'); }, background: '#000000', foreground: '#33ff33', cursor: '#33ff33', selection: '#145214',
    ansi: ['#000000', '#1f7a1f', '#33ff33', '#66ff66', '#1f7a1f', '#33cc33', '#66ff66', '#99ff99',
      '#0f3d0f', '#33cc33', '#66ff66', '#99ff99', '#33cc33', '#66ff66', '#99ff99', '#ccffcc'],
  },
  amber: {
    get label() { return t('common.scheme.amber'); }, background: '#000000', foreground: '#ffb000', cursor: '#ffb000', selection: '#523800',
    ansi: ['#000000', '#995c00', '#ffb000', '#ffc640', '#995c00', '#cc8d00', '#ffc640', '#ffd480',
      '#4d2e00', '#cc8d00', '#ffc640', '#ffd480', '#cc8d00', '#ffc640', '#ffd480', '#ffe9bf'],
  },
  vt: {
    get label() { return t('common.scheme.vt'); }, background: '#000000', foreground: '#e5e5e5', cursor: '#e5e5e5', selection: '#4d4d4d',
    ansi: ['#000000', '#cd0000', '#00cd00', '#cdcd00', '#0000ee', '#cd00cd', '#00cdcd', '#e5e5e5',
      '#7f7f7f', '#ff0000', '#00ff00', '#ffff00', '#5c5cff', '#ff00ff', '#00ffff', '#ffffff'],
  },
};

/** Names for the colour list: the program's theme first. */
export const SCHEME_NAMES: Record<Exclude<Colors['scheme'], 'custom'>, string> = labels({
  app: 'common.scheme.app',
  'dark': 'common.scheme.dark',
  'light': 'common.scheme.light',
  'dracula': 'common.scheme.dracula',
  'solarized-dark': 'common.scheme.solarized-dark',
  'solarized-light': 'common.scheme.solarized-light',
  'green': 'common.scheme.green',
  'amber': 'common.scheme.amber',
  'vt': 'common.scheme.vt',
});

/** The terminal colours of the program's current theme; set by `theme.svelte.ts`. */
export const appScheme = { palette: (): Palette => SCHEMES.dark };

export function palette(c: Colors): Palette {
  return c.scheme === 'custom' ? c : c.scheme === 'app' ? appScheme.palette() : SCHEMES[c.scheme];
}

const ANSI_NAMES = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white'] as const;

/** xterm.js `theme` option for a scheme. */
export function xtermTheme(c: Colors): Record<string, string> {
  const p = palette(c);
  const theme: Record<string, string> = {
    background: p.background, foreground: p.foreground, cursor: p.cursor, cursorAccent: p.background,
    selectionBackground: p.selection,
  };
  ANSI_NAMES.forEach((n, i) => {
    theme[n] = p.ansi[i];
    theme['bright' + n[0].toUpperCase() + n.slice(1)] = p.ansi[i + 8];
  });
  return theme;
}

/** CSS colour of a host's warning tab colour. */
export const TAB_COLORS: Record<NonNullable<LookValues['tabColor']>, { label: string; css: string | null }> = {
  none: { get label() { return t('common.tabColor.none'); }, css: null },
  red: { get label() { return t('common.tabColor.red'); }, css: '#dc2626' },
  orange: { get label() { return t('common.tabColor.orange'); }, css: '#ea580c' },
  yellow: { get label() { return t('common.tabColor.yellow'); }, css: '#ca8a04' },
  green: { get label() { return t('common.tabColor.green'); }, css: '#16a34a' },
  blue: { get label() { return t('common.tabColor.blue'); }, css: '#2563eb' },
  purple: { get label() { return t('common.tabColor.purple'); }, css: '#9333ea' },
};

/** Only the Nerd Font icons (Arch: `ttf-nerd-fonts-symbols-mono`): icons work with any font. */
const NERD_SYMBOLS = 'Symbols Nerd Font Mono';
/** The same icons, shipped with the program (app.css). */
const OWN_SYMBOLS = 'Mugs Symbols';

/**
 * Font stack: the chosen font first, then the app's monospace fonts, then the Nerd Font
 * symbols for icons (lsd, starship) that the fonts before do not have.
 */
export function fontStack(family: string | null, fallback: string): string {
  return `${family ? `"${family}", ` : ''}${fallback}, "${NERD_SYMBOLS}", "${OWN_SYMBOLS}"`;
}

/**
 * Whether a font is installed here: text in it must differ in width from the generic fonts.
 * (WebViews cannot list local fonts; a missing one silently falls back.)
 */
export function fontInstalled(name: string): boolean {
  const ctx = typeof document === 'undefined' ? null : document.createElement('canvas').getContext('2d');
  if (!ctx) return true;
  const text = 'mmmmmmmmmmlli10OW@#';
  return ['monospace', 'serif', 'sans-serif'].some((generic) => {
    ctx.font = `72px ${generic}`;
    const plain = ctx.measureText(text).width;
    ctx.font = `72px "${name}", ${generic}`;
    return ctx.measureText(text).width !== plain;
  });
}

/** `2026-12-22 14:03:11`, this computer's time. */
export function localStamp(d: Date): string {
  const p = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/**
 * Written when a session ends, keeping the history. CAN first (a half-sent sequence of the server's
 * must not take our line in), then: the normal screen, no mouse, focus or bracketed paste reports,
 * a soft reset (colours, scroll region, cursor, keys). None of it makes the terminal answer.
 */
export const SESSION_END = '\x18\x1b[?1047l\x1b[?9;1000;1002;1003;1004;1006;1016;2004l\x1b[!p\x1b>';

/** The line that says when the session ended, below the last row with text (`row`, from 0). Local text only. */
export const endLine = (row: number, text: string) => `\x1b[${row + 1};1H\r\n\x1b[0;7m ${text} \x1b[0m\r\n`;

/** Output that wipes the screen (ED 2, RIS, home + ED 0), as some servers send at login. */
export const clearsScreen = (text: string) => /\x1b\[2J|\x1bc|\x1b\[(?:1;1)?H\x1b\[0?J/.test(text);

/** Moves the `used` rows at the top of the screen into the history and goes home. */
export const intoHistory = (rows: number, used: number) => `\x1b[${rows};1H${'\r\n'.repeat(used)}\x1b[H`;

/** A link in the terminal opens only on Ctrl+click (⌘+click on a Mac), and only a web address. */
export function opensLink(e: { button: number; ctrlKey: boolean; metaKey: boolean }, uri: string, mac: boolean): boolean {
  return e.button === 0 && (mac ? e.metaKey : e.ctrlKey) && /^https?:\/\//i.test(uri);
}
