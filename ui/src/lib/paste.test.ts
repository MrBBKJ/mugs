// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { pasteCheck, pastePreview } from './paste.ts';

test('one line without Enter goes straight in, however long', () => {
  assert.equal(pasteCheck('ls -la /tmp'), null);
  assert.equal(pasteCheck('a\tb'), null);
  assert.equal(pasteCheck('x'.repeat(100_000)), null);
});

test('any line break is asked about', () => {
  for (const text of ['ls\n', 'ls\r', 'a\r\nb', 'ls\nrm -rf x']) assert.equal(pasteCheck(text), 'lines', JSON.stringify(text));
});

test('"paste at once" and "do not ask again" skip line breaks only; several panes still ask', () => {
  assert.equal(pasteCheck('a\nb', { ask: false }), null);
  assert.equal(pasteCheck('a\nb', { trusted: true }), null);
  assert.equal(pasteCheck('a\nb', { trusted: true, shared: true }), 'lines');
  assert.equal(pasteCheck('a\nb', { ask: false, shared: true }), null, 'the program-wide choice holds');
  assert.equal(pasteCheck('a\x1b\n', { ask: false, trusted: true }), 'control');
});

test('control characters are asked about', () => {
  assert.equal(pasteCheck('x\x1b[201~; reboot'), 'control', 'ESC could end bracketed paste');
  assert.equal(pasteCheck('\x9b201~'), 'control', 'C1 CSI too');
});

test('the preview is short and shows control characters as symbols', () => {
  assert.equal(pastePreview('a\x1bb\x07\n\tc\n'), 'a^[b^G\n    c', 'a trailing Enter adds no empty line');
  assert.equal(pastePreview('\x9b\x7f'), '<9b>^?');
  const many = Array.from({ length: 9 }, (_, i) => `linia ${i}`).join('\n');
  assert.equal(pastePreview(many).split('\n').length, 6);
  assert.ok(pastePreview(many).endsWith('\n…'));
  assert.equal(pastePreview('x'.repeat(200)).length, 80);
});

test('a control character past the preview is still shown', () => {
  const late = Array.from({ length: 9 }, (_, i) => `linia ${i}`).join('\n') + '\x1b[201~; reboot';
  const p = pastePreview(late);
  assert.match(p, /wiersz 9: …linia 8\^\[\[201~; reboot…$/);
  const far = 'x'.repeat(300) + '\x07';
  assert.match(pastePreview(far), /wiersz 1: …x{20}\^G…$/);
  assert.ok(!pastePreview('a\x1bb').includes('wiersz'), 'seen already: no excerpt');
  assert.equal(pastePreview('a\u202eb\x1b'), 'a<202e>b^[', 'a character that turns the text around is shown by its code');
});

test('a harmless control character does not hide a later one', () => {
  const p = pastePreview('a\x07\n' + 'x\n'.repeat(7) + '\x1b[201~; reboot');
  assert.match(p, /^a\^G\n/);
  assert.match(p, /wiersz 9: …\^\[\[201~; reboot…$/);
});

test('decoys do not push a later control character out; past the cap the rest is counted', () => {
  const p = pastePreview('x\n'.repeat(5) + '\x07\n'.repeat(5) + 'x\n'.repeat(9) + '\x1b[201~; reboot');
  assert.match(p, /\^\[\[201~; reboot/);
  const many = pastePreview('x\n'.repeat(5) + '\x07\n'.repeat(53));
  assert.equal(many.match(/wiersz/g)!.length, 50);
  assert.ok(many.endsWith('Pozostałe znaki sterujące: 3'));
  assert.equal(pastePreview('x\n'.repeat(5) + '\x07\x07\x07').match(/wiersz/g)!.length, 1);
});
