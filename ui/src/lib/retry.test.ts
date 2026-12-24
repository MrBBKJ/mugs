import { test } from 'node:test';
import assert from 'node:assert/strict';
import { retryWait, slept, closedReason } from './retry.ts';

test('short waits, then every 90 s for an hour', () => {
  let now = 0;
  const waits: number[] = [];
  for (let w; (w = retryWait(waits.length, 0, now)) !== null; now += w * 1000) waits.push(w);
  assert.deepEqual(waits.slice(0, 7), [5, 10, 20, 30, 60, 90, 90]);
  assert.ok(now >= 3_600_000 && now < 3_690_000);
});

test('a new window (after sleep) has tries again', () => {
  const later = 8 * 3_600_000;
  assert.equal(retryWait(1, 0, later), null);
  assert.equal(retryWait(1, later, later), 10);
});

test('a throttled timer is not a sleep', () => {
  assert.equal(slept(0, 1000), false);
  assert.equal(slept(0, 61_000), false);
  assert.equal(slept(0, 8 * 3_600_000), true);
});

test('which endings are retried', () => {
  assert.deepEqual(closedReason('[dropped] The connection was dropped. (read frame)'), { dropped: true, text: 'The connection was dropped. (read frame)' });
  assert.ok(closedReason('Połączenie zostało zerwane.').dropped);
  assert.ok(!closedReason('The server ended the session (user initiated disconnect).').dropped);
  assert.ok(!closedReason('Connection ended.').dropped);
});
