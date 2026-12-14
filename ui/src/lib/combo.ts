// Key combinations for the program's shortcuts (see shortcuts.svelte.ts): read from a key
// press, written for people, checked.
import { t } from './i18n.ts';

/** A key with its modifiers: `Ctrl+Shift+KeyW` (modifiers in this order, then `KeyboardEvent.code`). */
export type Combo = string;

/** The program runs on macOS: keys are written the Mac way (⌘ ⌥ ⇧ ⌃), elsewhere as Ctrl Alt Shift. */
export const MAC = typeof navigator !== 'undefined' && /^Mac/.test(navigator.platform ?? '');
/** Windows: where Windows' own RDP clients (mstsc, embedded) exist. */
export const WINDOWS = typeof navigator !== 'undefined' && /^Win/.test(navigator.platform ?? '');

/** AltGr typed a character (the layout's third level), so the press is no combination. A press
 *  with AltGr that types nothing (`key` is 'Unidentified', 'Dead' or a key name) still is. */
export const altGraph = (e: { key?: string; getModifierState?: (key: string) => boolean }) =>
  !!e.getModifierState?.('AltGraph') && [...(e.key ?? '')].length === 1;

const MODIFIERS = new Set(['ControlLeft', 'ControlRight', 'ShiftLeft', 'ShiftRight', 'AltLeft', 'AltRight', 'MetaLeft', 'MetaRight', 'OSLeft', 'OSRight']);

/** The combination pressed (`null` for a modifier alone). `Ctrl` is the system's command key: ⌘ on
 *  a Mac, Ctrl elsewhere. The other one (⌃ Control on a Mac, Win/Super elsewhere) is written
 *  `Other`: it belongs to the terminal and the system, so no shortcut of the program has it. */
export function comboOf(
  e: Pick<KeyboardEvent, 'code' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey'> & { key?: string; getModifierState?: (key: string) => boolean },
  mac = MAC,
): Combo | null {
  if (!e.code || MODIFIERS.has(e.code)) return null;
  // AltGr (Ctrl+Alt on Windows): a character typed with it (~ [ ] @ on many layouts) is no shortcut.
  if (!mac && altGraph(e)) return null;
  const [cmd, other] = mac ? [e.metaKey, e.ctrlKey] : [e.ctrlKey, e.metaKey];
  const mods = [other ? 'Other' : '', cmd ? 'Ctrl' : '', e.altKey ? 'Alt' : '', e.shiftKey ? 'Shift' : ''].filter(Boolean);
  return [...mods, e.code].join('+');
}

const KEY_NAMES: Record<string, string> = {
  Comma: ',', Period: '.', Slash: '/', Semicolon: ';', Quote: "'", BracketLeft: '[', BracketRight: ']',
  Backslash: '\\', Minus: '−', Equal: '=', Backquote: '`', PageDown: 'PgDn', PageUp: 'PgUp',
  ArrowUp: '↑', ArrowDown: '↓', ArrowLeft: '←', ArrowRight: '→', Escape: 'Esc',
  Enter: 'Enter', Tab: 'Tab', Backspace: 'Backspace', Delete: 'Delete', Insert: 'Insert', Home: 'Home', End: 'End',
};

/** Mac keyboards: no PgDn, Home, End or Insert keys (Fn with the arrows), symbols for the rest. */
const MAC_KEY_NAMES: Record<string, string> = {
  PageDown: 'Fn ↓', PageUp: 'Fn ↑', Home: 'Fn ←', End: 'Fn →', Enter: '↩', Tab: '⇥', Backspace: '⌫', Delete: '⌦', Escape: 'Esc',
};

function keyName(p: string, mac: boolean): string {
  if (mac && MAC_KEY_NAMES[p]) return MAC_KEY_NAMES[p];
  if (mac && /^F\d+$/.test(p)) return `Fn ${p}`;
  if (p === 'Space') return t('settings.key.space');
  return KEY_NAMES[p] ?? p.replace(/^Key/, '').replace(/^Digit/, '').replace(/^Numpad/, 'Num ');
}

/** `Ctrl+Shift+KeyW` → `Ctrl Shift W`; on a Mac `⇧⌘W` (the stored Ctrl is ⌘ there, Apple's order ⌥⇧⌘). */
export function shown(c: Combo, mac = MAC): string {
  const parts = c.split('+');
  const key = keyName(parts.at(-1)!, mac);
  if (!mac) return [...parts.slice(0, -1).map((m) => (m === 'Other' ? 'Win' : m)), key].join(' ');
  const mods = ['Other', 'Alt', 'Shift', 'Ctrl'].filter((m) => parts.includes(m)).map((m) => ({ Other: '⌃', Alt: '⌥', Shift: '⇧', Ctrl: '⌘' })[m]).join('');
  // A worded key ("Fn ↓", "Spacja") stands apart from the symbols.
  return mods && key.length > 1 && !/^[←→↑↓↩⇥⌫⌦]$/.test(key) ? `${mods} ${key}` : mods + key;
}

/** A combination may be a shortcut: with Ctrl or Alt (plain keys are for typing), not one the
 *  window or the system keeps. */
export function usable(c: Combo, mac = MAC): string | null {
  const parts = c.split('+');
  if (parts.includes('Other')) return t(mac ? 'settings.usable.controlMac' : 'settings.usable.win');
  if (!parts.includes('Ctrl') && !parts.includes('Alt')) return t(mac ? 'settings.usable.needModMac' : 'settings.usable.needMod');
  if (['Ctrl+Shift+KeyC', 'Ctrl+Shift+KeyV'].includes(c)) return t('settings.usable.copyPaste');
  // macOS: ⌘C / ⌘V / ⌘X / ⌘A / ⌘Z edit, ⌘Q / ⌘H / ⌘M / ⌘W / ⌘Tab belong to the window and the system.
  if (mac && ['KeyC', 'KeyV', 'KeyX', 'KeyA', 'KeyZ'].map((k) => `Ctrl+${k}`).includes(c)) return t('settings.usable.editMac');
  if (mac && ['Ctrl+KeyQ', 'Ctrl+KeyH', 'Ctrl+KeyM', 'Ctrl+KeyW', 'Ctrl+Tab', 'Ctrl+Space', 'Ctrl+Shift+KeyZ'].includes(c)) return t('settings.usable.macos');
  if (!mac && ['Alt+F4', 'Ctrl+Alt+Delete', 'Alt+Tab'].includes(c)) return t('settings.usable.system');
  return null;
}

