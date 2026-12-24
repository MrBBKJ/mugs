import { test } from 'node:test';
import assert from 'node:assert/strict';
import { addonHost, addonRun, openOnce, PARAM, reading } from './addons.ts';
import { bytes } from './fmt.ts';

test('a meter in words, its bar within 0–100', () => {
  assert.deepEqual(reading(37, 100, '%'), { text: '37%', percent: 37 });
  assert.deepEqual(reading(1024, 2048, 'B'), { text: `${bytes(1024)} / ${bytes(2048)} (50%)`, percent: 50 });
  assert.equal(reading(5, 0, '%').percent, 0);
  assert.equal(reading(150, 100, '%').percent, 100);
});

test('a parameter is what the backend takes', () => {
  const ok = (v: string) => new RegExp(`^(?:${PARAM})$`, 'v').test(v);
  for (const v of ['10', '/var/log/x,y=%+', 'a@b:1', 'a-b_c.d']) assert.ok(ok(v), v);
  for (const v of ['', '-x', '.a', 'a b', 'a;b', '$(x)', "a'b", 'a\\b', 'zażółć', 'x'.repeat(129)]) assert.ok(!ok(v), v);
});

test('an add-on terminal opens once; only a question for consent allows another try', async () => {
  const host = addonHost({ session: 1, id: 'i', view: 'v', action: 'a', row: null, params: [], title: 't', address: '' });
  let calls = 0;
  await assert.rejects(openOnce(host, async () => { calls++; throw { kind: 'confirmRun' }; }, 'spent'));
  assert.ok(addonRun(host));
  assert.equal(await openOnce(host, async () => { calls++; return 7; }, 'spent'), 7);
  await assert.rejects(openOnce(host, async () => { calls++; }, 'spent'), { message: 'spent' });
  assert.equal(calls, 2);
});
