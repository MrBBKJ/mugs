import assert from 'node:assert/strict';
import { test } from 'node:test';
import { pickPrefs } from './prefKeys.ts';

test('only known settings, only short strings', () => {
  assert.deepEqual(pickPrefs({ language: 'en', terminalGpu: 'off', theme: 5, notify: 'x'.repeat(9000) }, true), [['language', 'en']]);
});

test('a file cannot turn the paste question off', () => {
  assert.deepEqual(pickPrefs({ terminalPaste: 'now' }, true), []);
  assert.deepEqual(pickPrefs({ terminalPaste: 'now' }, false), [['terminalPaste', 'now']]);
  assert.deepEqual(pickPrefs({ terminalPaste: 'ask' }, false), [['terminalPaste', 'ask']]);
});
