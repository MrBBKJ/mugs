import { test } from 'node:test';
import assert from 'node:assert/strict';
import { lockState, macTap } from './rdpKeys.ts';

test('a Mac key without its release is a whole press', () => {
  // Caps Lock: turned on comes as a press, off as a release.
  for (const down of [true, false]) assert.ok(macTap({ code: 'CapsLock', metaKey: false }, down));
  assert.ok(macTap({ code: 'KeyC', metaKey: true }, true));
  assert.ok(!macTap({ code: 'KeyV', metaKey: true }, false));
  assert.ok(!macTap({ code: 'KeyC', metaKey: false }, true));
  // Cmd+Shift+S keeps Shift held.
  for (const code of ['ShiftLeft', 'ControlRight', 'AltLeft', 'MetaLeft']) assert.ok(!macTap({ code, metaKey: true }, true), code);
});

test('Num Lock stays on where the window does not tell of it', () => {
  const caps = { getModifierState: (k: string) => k === 'CapsLock' };
  assert.deepEqual(lockState(caps, false), { caps: true, num: true, scroll: false });
  assert.deepEqual(lockState(caps, true), { caps: true, num: false, scroll: false });
});
