import { mock, test } from 'node:test';
import assert from 'node:assert/strict';
import { coalesce } from './coalesce.ts';

test('many calls run once; later ones again; cancel drops what waits', () => {
  mock.timers.enable({ apis: ['setTimeout'] });
  let runs = 0;
  const f = coalesce(() => runs++, 50);
  for (let i = 0; i < 100; i++) f();
  mock.timers.tick(50);
  assert.equal(runs, 1);
  f();
  mock.timers.tick(50);
  assert.equal(runs, 2);
  f();
  f.cancel();
  mock.timers.tick(50);
  assert.equal(runs, 2);
  mock.timers.reset();
});
