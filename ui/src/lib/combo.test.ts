import { test } from 'node:test';
import assert from 'node:assert/strict';
import { comboOf, shown, usable } from './combo.ts';

const key = (code: string, m: { ctrl?: boolean; alt?: boolean; shift?: boolean; meta?: boolean } = {}) =>
  ({ code, ctrlKey: !!m.ctrl, altKey: !!m.alt, shiftKey: !!m.shift, metaKey: !!m.meta });

test('a key press becomes a combination, a modifier alone does not', () => {
  assert.equal(comboOf(key('KeyW', { ctrl: true, shift: true }), false), 'Ctrl+Shift+KeyW');
  assert.equal(comboOf(key('Digit2', { alt: true, ctrl: true }), false), 'Ctrl+Alt+Digit2');
  assert.equal(comboOf(key('KeyK', { ctrl: true }), false), 'Ctrl+KeyK');
  assert.equal(comboOf(key('KeyK', { meta: true }), true), 'Ctrl+KeyK', '⌘ is the command key on a Mac');
  assert.equal(comboOf(key('KeyK', { ctrl: true }), true), 'Other+KeyK', '⌃ on a Mac is not ⌘');
  assert.equal(comboOf(key('KeyK', { meta: true }), false), 'Other+KeyK', 'Win is not Ctrl');
  assert.equal(comboOf(key('ShiftLeft', { shift: true })), null);
  const altGr = { ...key('BracketLeft', { ctrl: true, alt: true }), key: '[', getModifierState: (k: string) => k === 'AltGraph' };
  assert.equal(comboOf(altGr, false), null, 'AltGr (Ctrl+Alt on Windows) types a character');
  assert.equal(comboOf({ ...altGr, key: 'Unidentified' }, false), 'Ctrl+Alt+BracketLeft', 'nothing typed: still a shortcut');
  assert.equal(comboOf(key('BracketLeft', { ctrl: true, alt: true }), false), 'Ctrl+Alt+BracketLeft');
});

test('combinations are written for people: Windows and Linux', () => {
  assert.equal(shown('Ctrl+Shift+PageDown', false), 'Ctrl Shift PgDn');
  assert.equal(shown('Ctrl+Comma', false), 'Ctrl ,');
  assert.equal(shown('Ctrl+Alt+Digit1', false), 'Ctrl Alt 1');
  assert.equal(shown('Ctrl+Alt+BracketRight', false), 'Ctrl Alt ]');
  assert.equal(shown('Alt+F5', false), 'Alt F5');
});

test('combinations are written the Mac way on a Mac: Ctrl is ⌘, Apple order', () => {
  assert.equal(shown('Ctrl+Shift+KeyW', true), '⇧⌘W');
  assert.equal(shown('Ctrl+Comma', true), '⌘,');
  assert.equal(shown('Ctrl+Alt+BracketRight', true), '⌥⌘]');
  assert.equal(shown('Ctrl+Alt+Digit1', true), '⌥⌘1');
  assert.equal(shown('Ctrl+Shift+PageDown', true), '⇧⌘ Fn ↓');
  assert.equal(shown('Alt+F5', true), '⌥ Fn F5');
  assert.equal(shown('Ctrl+ArrowUp', true), '⌘↑');
  assert.equal(shown('Ctrl+Alt+Space', true), '⌥⌘ Spacja');
});

test('plain keys and taken combinations are refused', () => {
  assert.ok(usable('Shift+KeyA'));
  assert.ok(usable('KeyA'));
  assert.ok(usable('Ctrl+Shift+KeyC'));
  assert.ok(usable('Alt+F4', false));
  assert.equal(usable('Ctrl+Alt+KeyB'), null);
  assert.equal(usable('Alt+F5'), null);
});

test('each system keeps its own combinations', () => {
  assert.match(usable('Other+KeyK', true)!, /⌃/);
  assert.match(usable('Other+Ctrl+KeyK', false)!, /Win/);
  assert.equal(shown('Other+KeyK', true), '⌃K');
  assert.equal(shown('Other+KeyK', false), 'Win K');
  assert.match(usable('KeyA', true)!, /⌘/);
  assert.doesNotMatch(usable('KeyA', false)!, /⌘/);
  assert.ok(usable('Ctrl+KeyQ', true), '⌘Q quits on a Mac');
  assert.ok(usable('Ctrl+KeyV', true), '⌘V pastes on a Mac');
  assert.equal(usable('Ctrl+KeyQ', false), null);
  assert.equal(usable('Alt+F4', true), null);
  assert.ok(usable('Alt+F4', false));
});
