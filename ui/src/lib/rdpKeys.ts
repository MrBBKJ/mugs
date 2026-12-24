// What a remote desktop needs from a key press beyond the key itself.

/** macOS: a Mac reports Caps Lock once per change and no release of a key let go while Command
 *  is held, so such a press is let go at once. A release that does come is sent as it is (a second
 *  press there would paste twice), and modifiers are released as anywhere. */
export const macTap = (e: { code: string; metaKey: boolean }, down: boolean) =>
  e.code === 'CapsLock' || (down && e.metaKey && !/^(Meta|OS|Shift|Control|Alt)/.test(e.code));

export const LOCK_KEYS: readonly string[] = ['CapsLock', 'NumLock', 'ScrollLock'];

/** This computer's lock keys. Only Windows' engine tells of Num and Scroll Lock: elsewhere Num
 *  Lock counts as on, so a server is never left with it off. */
export const lockState = (e: { getModifierState: (key: string) => boolean }, windows: boolean) => ({
  caps: e.getModifierState('CapsLock'),
  num: !windows || e.getModifierState('NumLock'),
  scroll: windows && e.getModifierState('ScrollLock'),
});
