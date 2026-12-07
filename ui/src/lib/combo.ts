// Key combinations for the program's shortcuts (see shortcuts.svelte.ts): read from a key
// press, written for people, checked.

/** A key with its modifiers: `Ctrl+Shift+KeyW` (modifiers in this order, then `KeyboardEvent.code`). */
export type Combo = string;

const MODIFIERS = new Set(['ControlLeft', 'ControlRight', 'ShiftLeft', 'ShiftRight', 'AltLeft', 'AltRight', 'MetaLeft', 'MetaRight', 'OSLeft', 'OSRight']);

/** The combination pressed (`null` for a modifier alone). Cmd counts as Ctrl (macOS). */
export function comboOf(e: Pick<KeyboardEvent, 'code' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey'>): Combo | null {
  if (!e.code || MODIFIERS.has(e.code)) return null;
  const mods = [e.ctrlKey || e.metaKey ? 'Ctrl' : '', e.altKey ? 'Alt' : '', e.shiftKey ? 'Shift' : ''].filter(Boolean);
  return [...mods, e.code].join('+');
}

const KEY_NAMES: Record<string, string> = {
  Comma: ',', Period: '.', Slash: '/', Semicolon: ';', Quote: "'", BracketLeft: '[', BracketRight: ']',
  Backslash: '\\', Minus: '−', Equal: '=', Backquote: '`', PageDown: 'PgDn', PageUp: 'PgUp',
  ArrowUp: '↑', ArrowDown: '↓', ArrowLeft: '←', ArrowRight: '→', Escape: 'Esc', Space: 'Spacja',
  Enter: 'Enter', Tab: 'Tab', Backspace: 'Backspace', Delete: 'Delete', Insert: 'Insert', Home: 'Home', End: 'End',
};

/** `Ctrl+Shift+KeyW` → `Ctrl Shift W`. */
export function shown(c: Combo): string {
  return c.split('+').map((p) =>
    KEY_NAMES[p] ?? p.replace(/^Key/, '').replace(/^Digit/, '').replace(/^Numpad/, 'Num ')).join(' ');
}

/** A combination may be a shortcut: with Ctrl or Alt (plain keys are for typing), not one the
 *  window or the system keeps. */
export function usable(c: Combo): string | null {
  const parts = c.split('+');
  if (!parts.includes('Ctrl') && !parts.includes('Alt')) return 'Skrót musi zawierać Ctrl albo Alt.';
  if (['Ctrl+Shift+KeyC', 'Ctrl+Shift+KeyV'].includes(c)) return 'Ten skrót służy w terminalu do kopiowania i wklejania.';
  if (['Alt+F4', 'Ctrl+Alt+Delete', 'Alt+Tab'].includes(c)) return 'Tego skrótu używa system.';
  return null;
}

