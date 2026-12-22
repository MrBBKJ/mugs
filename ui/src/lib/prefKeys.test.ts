import assert from 'node:assert/strict';
import { test } from 'node:test';
import { pickPrefs, prefChanges } from './prefKeys.ts';

test('only known settings, only short strings', () => {
  assert.deepEqual(pickPrefs({ language: 'en', terminalGpu: 'off', theme: 5, notify: 'x'.repeat(9000) }, true), [['language', 'en']]);
});

test('a file cannot turn the paste question off', () => {
  assert.deepEqual(pickPrefs({ terminalPaste: 'now' }, true), []);
  assert.deepEqual(pickPrefs({ terminalPaste: 'now' }, false), [['terminalPaste', 'now']]);
  assert.deepEqual(pickPrefs({ terminalPaste: 'ask' }, false), [['terminalPaste', 'ask']]);
});

const rules = {
  themes: ['system', 'dark'], shortcuts: { lock: ['Ctrl+Shift+KeyL'] }, langs: ['pl', 'en'],
  notify: { ended: true, waiting: true, bell: false, quiet: true, quietSecs: 10 }, quiet: [5, 10],
};
const here = {
  theme: { name: 'dark', custom: { bg: '#000000', surface: '#111111', fg: '#ffffff', accent: '#ff0000' } },
  shortcuts: { lock: ['Ctrl+Shift+KeyL'] }, language: 'system', notify: rules.notify, terminalPaste: 'ask',
};

test('the preview lists only what reading the file would change', () => {
  // The live state holds more than the file does.
  assert.deepEqual(prefChanges({ ...here, theme: { ...here.theme, systemDark: true } as never }, { theme: JSON.stringify(here.theme) }, rules), []);
  assert.deepEqual(prefChanges(here, {
    theme: '{"name":"nope","custom":{"bg":"red"}}', shortcuts: '{"lock":"x"}', language: 'xx', notify: 'garbage', terminalPaste: 'now',
  }, rules), []);
  assert.deepEqual(prefChanges(here, { language: 'en', notify: '{"bell":true,"quietSecs":7}', shortcuts: '{"lock":[]}' }, rules), [
    { key: 'shortcuts', id: 'lock', from: ['Ctrl+Shift+KeyL'], to: [] },
    { key: 'language', id: undefined, from: 'system', to: 'en' },
    { key: 'notify', id: 'bell', from: false, to: true },
  ]);
});
