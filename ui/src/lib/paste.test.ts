// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { LARGE_PASTE, pasteCheck, pastePreview, pasteQuestion } from './paste.ts';

test('one plain line is pasted without a question', () => {
  assert.equal(pasteCheck('ls -la /tmp'), null);
  assert.equal(pasteCheck('a\tb'), null);
});

test('line breaks, control characters and large pastes are asked about', () => {
  assert.deepEqual(pasteCheck('ls\nrm -rf x\n'), { lines: 2, chars: 12, control: false, large: false });
  assert.equal(pasteCheck('reboot\n')!.lines, 1, 'a trailing Enter runs the only line');
  assert.equal(pasteCheck('a\r\nb')!.lines, 2);
  assert.ok(pasteCheck('x\x1b[201~; reboot')!.control, 'ESC could end bracketed paste');
  assert.ok(pasteCheck('\x9b201~')!.control, 'C1 CSI too');
  assert.ok(pasteCheck('x'.repeat(LARGE_PASTE + 1))!.large);
});

test('the preview is short and shows control characters as symbols', () => {
  assert.equal(pastePreview('a\x1bb\x07\n\tc\n'), 'a^[b^G\n    c', 'a trailing Enter adds no empty line');
  assert.equal(pastePreview('\x9b\x7f'), '<9b>^?');
  const many = Array.from({ length: 9 }, (_, i) => `linia ${i}`).join('\n');
  assert.equal(pastePreview(many).split('\n').length, 6);
  assert.ok(pastePreview(many).endsWith('\n…'));
  assert.equal(pastePreview('x'.repeat(200)).length, 80);
});

test('the question says why', () => {
  const t = pasteQuestion(pasteCheck('reboot\n')!, 'reboot');
  assert.match(t, /linię zakończoną Enterem/);
  assert.match(pasteQuestion(pasteCheck('a\nb')!, ''), /2 linie/);
  assert.match(pasteQuestion(pasteCheck('a\nb\nc\nd\ne')!, ''), /5 linii/);
});
