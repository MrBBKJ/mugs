// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { commandRows } from './commandRows.ts';
import { approveAndSend, snippetSend, type Session } from './snippets.ts';

function sessions() {
  const got: string[] = [];
  const open = (key: number): Session => ({ status: 'open', write: (d, how) => got.push(how === 'exact' ? `${key}:${d}` : `unchecked ${key}`) });
  const tabs = new Map([1, 2].map((k) => [k, open(k)]));
  return { got, tabs, open, find: (k: number) => tabs.get(k) };
}
const s = { id: 'a', digest: 'd', text: 'ls\npwd', enter: true };

test('approval first, then the shown text once to each chosen pane', async () => {
  const { got, find } = sessions();
  const shown = { ...s };
  const send = snippetSend(shown, 1, [1, 2], find);
  shown.text = 'rm x';
  await approveAndSend(shown, send, async (id, digest) => {
    assert.deepEqual([id, digest, got.length], ['a', 'd', 0]);
  });
  assert.deepEqual(got, ['1:ls\rpwd\r', '2:ls\rpwd\r']);
});

test('a refused approval sends nothing', async () => {
  const { got, find } = sessions();
  await assert.rejects(approveAndSend(s, snippetSend(s, 1, [], find), () => Promise.reject('changed')));
  assert.deepEqual(got, []);
});

test('a chosen session that is gone, reconnected or closed gets nothing, nor do the others', () => {
  for (const change of ['gone', 'again', 'closed']) {
    const { got, tabs, open, find } = sessions();
    const send = snippetSend(s, 1, [2], find);
    if (change === 'gone') tabs.delete(1);
    else if (change === 'again') tabs.set(1, open(1));
    else tabs.get(1)!.status = 'closed';
    send();
    assert.deepEqual(got, [], change);
  }
});

test('the preview of a saved command shows what a trailing blank or hidden character hides', () => {
  const shown = (text: string) => commandRows(text, true).map((r) => r.parts.map((p) => p.text).join(''));
  assert.deepEqual(shown('rm x\n\n'), ['rm x', '']);
  assert.deepEqual(shown('a \nb\t'), ['a␣', 'b⇥']);
  assert.deepEqual(shown('a\u200b\u202eb\u00a0c' + ' '.repeat(9)), ['a<U+200B><U+202E>b<U+00A0>c␣×9']);
});
