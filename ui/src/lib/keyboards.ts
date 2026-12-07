/** Keyboard pictures for the key map editor: a PC keyboard and a VT220 (LK201) keyboard. */

/** A key cap in key units (1 = one letter key): position, size, label. */
export interface Cap { id: string; label: string; x: number; y: number; w: number; h: number; /** Shorter label for small keys (the full one stays in the tooltip). */ short?: string }

type Spec = string | [id: string, label?: string, w?: number, h?: number] | number;

/** Short forms of labels that do not fit a small key (nowrap, never broken mid-word). */
const SHORT: Record<string, string> = {
  '⌫ Backspace': '⌫ Bksp', AltGr: 'AGr', PrtSc: 'Prt', ScrLk: 'Scr', Pause: 'Pau', Home: 'Hom', Find: 'Fnd', PgUp: 'PgU', PgDn: 'PgD',
  Enter: 'Ent', Menu: 'Mnu', Num: 'Nm', 'Insert Here': 'Ins', Remove: 'Rem', Select: 'Sel', Prev: 'Prv', Next: 'Nxt', Return: 'Ret',
  'DEL ⌫': 'DEL', 'UDK Help': 'uHlp', 'UDK Do': 'uDo',
};

/** Lays out one row from `x0` at height `y`; a number is a gap of that many units. */
function row(y: number, x0: number, specs: Spec[]): Cap[] {
  const out: Cap[] = [];
  let x = x0;
  for (const s of specs) {
    if (typeof s === 'number') {
      x += s;
      continue;
    }
    const [id, label = id, w = 1, h = 1] = typeof s === 'string' ? [s] : s;
    const short = SHORT[label] ?? (/^UDK F\d+$/.test(label) ? 'u' + label.slice(4) : undefined);
    out.push(short && short !== label ? { id, label, x, y, w, h, short } : { id, label, x, y, w, h });
    x += w;
  }
  return out;
}

const letters = (s: string) => [...s].map((c) => [`Key${c}`, c] as Spec);
const fkeys = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => `F${from + i}`);

/** PC keyboard, `KeyboardEvent.code` as id. Main block, navigation block, numeric keypad. */
export const PC: Cap[] = [
  ...row(0, 0, [['Escape', 'Esc'], 1, ...fkeys(1, 4), 0.5, ...fkeys(5, 8), 0.5, ...fkeys(9, 12)]),
  ...row(1.5, 0, [
    ['Backquote', '`'], ...Array.from({ length: 10 }, (_, i) => [`Digit${(i + 1) % 10}`, String((i + 1) % 10)] as Spec),
    ['Minus', '-'], ['Equal', '='], ['Backspace', '⌫ Backspace', 2],
  ]),
  ...row(2.5, 0, [['Tab', 'Tab', 1.5], ...letters('QWERTYUIOP'), ['BracketLeft', '['], ['BracketRight', ']'], ['Backslash', '\\', 1.5]]),
  ...row(3.5, 0, [['CapsLock', 'Caps', 1.75], ...letters('ASDFGHJKL'), ['Semicolon', ';'], ['Quote', "'"], ['Enter', 'Enter', 2.25]]),
  ...row(4.5, 0, [['ShiftLeft', 'Shift', 2.25], ...letters('ZXCVBNM'), ['Comma', ','], ['Period', '.'], ['Slash', '/'], ['ShiftRight', 'Shift', 2.75]]),
  ...row(5.5, 0, [
    ['ControlLeft', 'Ctrl', 1.25], ['MetaLeft', 'Win', 1.25], ['AltLeft', 'Alt', 1.25], ['Space', '', 6.25],
    ['AltRight', 'AltGr', 1.25], ['MetaRight', 'Win', 1.25], ['ContextMenu', 'Menu', 1.25], ['ControlRight', 'Ctrl', 1.25],
  ]),
  ...row(0, 15.25, [['PrintScreen', 'PrtSc'], ['ScrollLock', 'ScrLk'], ['Pause', 'Pause']]),
  ...row(1.5, 15.25, [['Insert', 'Ins'], ['Home', 'Home'], ['PageUp', 'PgUp']]),
  ...row(2.5, 15.25, [['Delete', 'Del'], ['End', 'End'], ['PageDown', 'PgDn']]),
  ...row(4.5, 16.25, [['ArrowUp', '↑']]),
  ...row(5.5, 15.25, [['ArrowLeft', '←'], ['ArrowDown', '↓'], ['ArrowRight', '→']]),
  ...row(1.5, 18.5, [['NumLock', 'Num'], ['NumpadDivide', '/'], ['NumpadMultiply', '*'], ['NumpadSubtract', '-']]),
  ...row(2.5, 18.5, [['Numpad7', '7'], ['Numpad8', '8'], ['Numpad9', '9'], ['NumpadAdd', '+', 1, 2]]),
  ...row(3.5, 18.5, [['Numpad4', '4'], ['Numpad5', '5'], ['Numpad6', '6']]),
  ...row(4.5, 18.5, [['Numpad1', '1'], ['Numpad2', '2'], ['Numpad3', '3'], ['NumpadEnter', 'Enter', 1, 2]]),
  ...row(5.5, 18.5, [['Numpad0', '0', 2], ['NumpadDecimal', '.']]),
];

/** Modifier keys: clicking one switches the layer shown instead of selecting it. */
export const MODIFIER_CAPS: Record<string, 'ctrl' | 'alt' | 'shift' | 'meta'> = {
  ControlLeft: 'ctrl', ControlRight: 'ctrl', AltLeft: 'alt', AltRight: 'alt',
  ShiftLeft: 'shift', ShiftRight: 'shift', MetaLeft: 'meta', MetaRight: 'meta',
};

const vt = (ids: string[], labels: Record<string, string> = {}) => ids.map((id) => [id, labels[id] ?? id.toUpperCase()] as Spec);

/**
 * VT220 keyboard (LK201), terminal key names (`model::VT_KEYS`) as ids: the top row F6–F20,
 * the editing keypad, the numeric keypad with PF1–PF4, then keys a PC has and the VT220
 * does not (F1–F5 as xterm sends them, Backspace as DEL, Tab, Return, Esc).
 * `udk` shows the server-programmed versions of F6–F20 in the top row.
 */
export function vtKeyboard(udk: boolean): Cap[] {
  const top = (from: number, to: number) =>
    Array.from({ length: to - from + 1 }, (_, i) => {
      const n = from + i;
      return (udk ? [`udk-f${n}`, `UDK F${n}`] : [`f${n}`, `F${n}`]) as Spec;
    });
  const help: Spec = udk ? ['udk-f15', 'UDK Help', 1.5] : ['help', 'Help', 1.5];
  const doKey: Spec = udk ? ['udk-f16', 'UDK Do', 1.5] : ['do', 'Do', 1.5];
  return [
    ...row(0, 0, [...top(6, 10), 0.5, ...top(11, 14), 0.5, help, doKey, 0.5, ...top(17, 20)]),
    ...row(1.5, 0, vt(['find', 'insert-here', 'remove'], { find: 'Find', 'insert-here': 'Insert Here', remove: 'Remove' })),
    ...row(2.5, 0, vt(['select', 'prev', 'next'], { select: 'Select', prev: 'Prev', next: 'Next' })),
    ...row(3.5, 1, [['up', '↑']]),
    ...row(4.5, 0, [['left', '←'], ['down', '↓'], ['right', '→']]),
    ...row(1.5, 3.5, vt(['pf1', 'pf2', 'pf3', 'pf4'])),
    ...row(2.5, 3.5, [['kp-7', '7'], ['kp-8', '8'], ['kp-9', '9'], ['kp-minus', '−']]),
    ...row(3.5, 3.5, [['kp-4', '4'], ['kp-5', '5'], ['kp-6', '6'], ['kp-comma', ',']]),
    ...row(4.5, 3.5, [['kp-1', '1'], ['kp-2', '2'], ['kp-3', '3'], ['kp-enter', 'Enter', 1, 2]]),
    ...row(5.5, 3.5, [['kp-0', '0', 2], ['kp-period', '.']]),
    ...row(1.5, 8, vt(['f1', 'f2', 'f3', 'f4', 'f5'], { f1: 'F1', f2: 'F2', f3: 'F3', f4: 'F4', f5: 'F5' })),
    ...row(2.5, 8, [['backspace', 'DEL ⌫', 1.5], ['tab', 'Tab', 1.25], ['return', 'Return', 1.25], ['escape', 'Esc']]),
  ];
}

/** Width and height of a layout in key units. */
export function extent(caps: Cap[]): { w: number; h: number } {
  return {
    w: Math.max(...caps.map((c) => c.x + c.w)),
    h: Math.max(...caps.map((c) => c.y + c.h)),
  };
}
