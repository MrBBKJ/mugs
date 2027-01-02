import assert from 'node:assert/strict';
import { test } from 'node:test';
import { launchLine } from './launch.ts';

const later = () => new Promise((r) => setTimeout(r, 20));

test('one at a time, never over an open window', async () => {
  const queue = ['a', 'b'];
  const shown: string[] = [];
  let open = true;
  const line = launchLine(async () => queue.shift() ?? null, () => !open, (r) => { shown.push(r); open = true; }, 1);
  line.poke();
  await later();
  assert.deepEqual(queue, ['a', 'b']);
  open = false;
  await later();
  assert.deepEqual(shown, ['a']);
  open = false;
  await later();
  assert.deepEqual(shown, ['a', 'b']);
  line.stop();
});

test('kept when a window opens during the call; a signal during the call is not lost', async () => {
  const shown: string[] = [];
  let open = false;
  let answer = (_: string | null) => {};
  let calls = 0;
  const line = launchLine(() => new Promise<string | null>((r) => { calls++; answer = r; }), () => !open, (r) => shown.push(r), 1);
  line.poke();
  line.poke();
  open = true;
  answer('a');
  await later();
  assert.deepEqual(shown, []);
  open = false;
  await later();
  assert.deepEqual(shown, ['a']);
  // Asked for the next one; "nothing" arrives after a new signal.
  line.poke();
  answer(null);
  await later();
  const before = calls;
  answer('b');
  await later();
  assert.ok(before > 1);
  assert.deepEqual(shown, ['a', 'b']);
  line.stop();
});
