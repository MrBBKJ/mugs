import assert from 'node:assert/strict';
import test, { mock } from 'node:test';
import { Acks } from './acks.ts';

test('acks wait for the session id, then go out in batches', () => {
  mock.timers.enable({ apis: ['setTimeout'] });
  const sent: [number, number][] = [];
  const acks = new Acks((id, n) => sent.push([id, n]));
  acks.add(100); // before the id: kept
  mock.timers.tick(100);
  assert.deepEqual(sent, []);
  acks.start(7);
  assert.deepEqual(sent, [[7, 100]]);
  for (let i = 0; i < 10; i++) acks.add(1000); // small chunks: one call after 50 ms
  assert.equal(sent.length, 1);
  mock.timers.tick(50);
  assert.deepEqual(sent.at(-1), [7, 10000]);
  acks.add(70 * 1024); // a big frame: at once
  assert.deepEqual(sent.at(-1), [7, 70 * 1024]);
  acks.add(5);
  acks.stop(); // the session ended: nothing more goes out
  mock.timers.tick(100);
  assert.equal(sent.length, 3);
  mock.timers.reset();
});
