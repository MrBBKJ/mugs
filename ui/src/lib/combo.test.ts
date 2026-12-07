import { test } from 'node:test';
import assert from 'node:assert/strict';
import { comboOf, shown, usable } from './combo.ts';

const key = (code: string, m: { ctrl?: boolean; alt?: boolean; shift?: boolean; meta?: boolean } = {}) =>
  ({ code, ctrlKey: !!m.ctrl, altKey: !!m.alt, shiftKey: !!m.shift, metaKey: !!m.meta });

test('a key press becomes a combination, a modifier alone does not', () => {
  assert.equal(comboOf(key('KeyW', { ctrl: true, shift: true })), 'Ctrl+Shift+KeyW');
  assert.equal(comboOf(key('Digit2', { alt: true, ctrl: true })), 'Ctrl+Alt+Digit2');
  assert.equal(comboOf(key('KeyK', { meta: true })), 'Ctrl+KeyK', 'Cmd counts as Ctrl');
  assert.equal(comboOf(key('ShiftLeft', { shift: true })), null);
});

test('combinations are written for people', () => {
  assert.equal(shown('Ctrl+Shift+PageDown'), 'Ctrl Shift PgDn');
  assert.equal(shown('Ctrl+Comma'), 'Ctrl ,');
  assert.equal(shown('Ctrl+Alt+Digit1'), 'Ctrl Alt 1');
});

test('plain keys and taken combinations are refused', () => {
  assert.ok(usable('Shift+KeyA'));
  assert.ok(usable('KeyA'));
  assert.ok(usable('Ctrl+Shift+KeyC'));
  assert.ok(usable('Alt+F4'));
  assert.equal(usable('Ctrl+Alt+KeyB'), null);
  assert.equal(usable('Alt+F5'), null);
});
