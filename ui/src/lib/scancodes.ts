// PC set-1 scancodes by DOM `KeyboardEvent.code` (physical key, layout independent).
// Extended keys carry 0xE0 in the high byte, as rdp-proto expects.
const row = (codes: string[], first: number) => codes.map((c, i) => [c, first + i] as const);

export const SCANCODES: Record<string, number> = Object.fromEntries([
  ['Escape', 0x01],
  ...row(['Digit1', 'Digit2', 'Digit3', 'Digit4', 'Digit5', 'Digit6', 'Digit7', 'Digit8', 'Digit9', 'Digit0', 'Minus', 'Equal', 'Backspace'], 0x02),
  ...row(['Tab', 'KeyQ', 'KeyW', 'KeyE', 'KeyR', 'KeyT', 'KeyY', 'KeyU', 'KeyI', 'KeyO', 'KeyP', 'BracketLeft', 'BracketRight', 'Enter', 'ControlLeft'], 0x0F),
  ...row(['KeyA', 'KeyS', 'KeyD', 'KeyF', 'KeyG', 'KeyH', 'KeyJ', 'KeyK', 'KeyL', 'Semicolon', 'Quote', 'Backquote', 'ShiftLeft', 'Backslash'], 0x1E),
  ...row(['KeyZ', 'KeyX', 'KeyC', 'KeyV', 'KeyB', 'KeyN', 'KeyM', 'Comma', 'Period', 'Slash', 'ShiftRight', 'NumpadMultiply', 'AltLeft', 'Space', 'CapsLock'], 0x2C),
  ...row(['F1', 'F2', 'F3', 'F4', 'F5', 'F6', 'F7', 'F8', 'F9', 'F10', 'NumLock', 'ScrollLock'], 0x3B),
  ...row(['Numpad7', 'Numpad8', 'Numpad9', 'NumpadSubtract', 'Numpad4', 'Numpad5', 'Numpad6', 'NumpadAdd', 'Numpad1', 'Numpad2', 'Numpad3', 'Numpad0', 'NumpadDecimal'], 0x47),
  ['IntlBackslash', 0x56],
  ['F11', 0x57],
  ['F12', 0x58],
  ['NumpadEnter', 0xE01C],
  ['ControlRight', 0xE01D],
  ['NumpadDivide', 0xE035],
  ['PrintScreen', 0xE037],
  ['AltRight', 0xE038],
  ['Home', 0xE047],
  ['ArrowUp', 0xE048],
  ['PageUp', 0xE049],
  ['ArrowLeft', 0xE04B],
  ['ArrowRight', 0xE04D],
  ['End', 0xE04F],
  ['ArrowDown', 0xE050],
  ['PageDown', 0xE051],
  ['Insert', 0xE052],
  ['Delete', 0xE053],
  ['MetaLeft', 0xE05B],
  ['MetaRight', 0xE05C],
  ['ContextMenu', 0xE05D],
]);
