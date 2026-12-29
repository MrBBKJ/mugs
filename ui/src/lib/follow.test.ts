import assert from 'node:assert/strict';
import test from 'node:test';
import { follower } from './follow.ts';

/** A panel whose reads end only when the test says so. */
function panel() {
  const reads: { path: string; done: () => Promise<unknown> }[] = [];
  const shown: string[] = [];
  const state = { locked: false };
  const f = follower<{ path: string }>({
    read: (path) => new Promise((ok) => reads.push({ path, done: () => { ok({ path }); return new Promise((r) => setImmediate(r)); } })),
    blocked: () => state.locked,
    show: (l) => shown.push(l.path),
  });
  return { f, reads, shown, state };
}

test('one read at a time, and only the latest folder waits', async () => {
  const { f, reads, shown } = panel();
  for (const p of ['/a', '/b', '/c', '/d']) f.reported(p);
  assert.deepEqual(reads.map((r) => r.path), ['/a']);
  await reads[0].done();
  assert.deepEqual(reads.map((r) => r.path), ['/a', '/d']);
  await reads[1].done();
  assert.deepEqual(shown, ['/d']);
  f.reported('/d');
  assert.equal(reads.length, 2, 'the same prompt again');
});

test('a move by hand wins, and a locked screen reads nothing until later', async () => {
  const { f, reads, shown, state } = panel();
  f.reported('/a');
  f.byHand();
  await reads[0].done();
  state.locked = true;
  f.reported('/b');
  assert.equal(reads.length, 1);
  state.locked = false;
  f.drain();
  await reads[1].done();
  assert.deepEqual(shown, ['/b']);
});

test('one OSC 7 does not switch exec off for good', async () => {
  const { f, reads, shown } = panel();
  f.reported('/fake');
  await reads[0].done();
  f.asked('/real');
  await reads[1].done();
  assert.deepEqual(shown, ['/fake', '/real']);
  f.asked('/real');
  assert.equal(reads.length, 2);
  f.reported('/fake');
  assert.equal(reads.length, 3, 'the report counts again after exec moved the panel');
});

test('an upload is asked about only in a folder that came from the terminal output', async () => {
  const { f, reads } = panel();
  f.reported('/a');
  await reads[0].done();
  assert.ok(f.mustAsk('/a'));
  f.byHand();
  f.shownByHand(true);
  assert.ok(f.mustAsk('/a'), 'refresh keeps it');
  f.trust('/a');
  assert.ok(!f.mustAsk('/a'));
  f.reported('/b');
  await reads[1].done();
  f.byHand();
  assert.ok(f.mustAsk('/b'), 'pending or failed: the reported folder is still on screen');
  f.shownByHand(false);
  assert.ok(!f.mustAsk('/b'), 'clicked');
  f.asked('/c');
  await reads[2].done();
  assert.ok(!f.mustAsk('/c'), 'exec');
});
