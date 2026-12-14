// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { pasteCheck, pastePreview, pasteQuestion } from './paste.ts';

test('plain text goes straight in, however many lines or characters', () => {
  assert.equal(pasteCheck('ls -la /tmp'), false);
  assert.equal(pasteCheck('a\tb'), false);
  assert.equal(pasteCheck('ls\nrm -rf x\n'), false);
  assert.equal(pasteCheck('a\r\nb'), false);
  assert.equal(pasteCheck('x'.repeat(100_000)), false);
});

test('control characters are asked about', () => {
  assert.ok(pasteCheck('x\x1b[201~; reboot'), 'ESC could end bracketed paste');
  assert.ok(pasteCheck('\x9b201~'), 'C1 CSI too');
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

test('the question says why, then shows the text', () => {
  const q = pasteQuestion('a^[b');
  assert.match(q, /znaki sterujące/);
  assert.ok(q.endsWith('\n\na^[b'));
});
