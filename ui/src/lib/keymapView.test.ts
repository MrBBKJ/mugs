import { test } from 'node:test';
import assert from 'node:assert/strict';
import { changeCount, effective, same } from './keymapView.ts';

const none = { ctrl: false, alt: false, shift: false, meta: false };

test('changeCount uses Polish plural forms', () => {
  assert.deepEqual([0, 1, 2, 4, 5, 12, 13, 22, 25].map(changeCount),
    ['0 zmian', '1 zmiana', '2 zmiany', '4 zmiany', '5 zmian', '12 zmian', '13 zmian', '22 zmiany', '25 zmian']);
});

test('effective: own wins over the template, layers are separate keys', () => {
  const t = { key: 'F1', action: { kind: 'terminal' as const, key: 'pf1' } };
  const o = { key: 'F1', action: { kind: 'nothing' as const } };
  const s = { key: 'F1', shift: true, action: { kind: 'copy' as const } };
  assert.equal(effective([o], [t], 'F1', none).own, o);
  assert.equal(effective([o], [t], 'F1', none).template, t);
  assert.equal(effective([o, s], [t], 'F1', { ...none, shift: true }).own, s);
  assert.equal(effective([], [], 'F2', none).own, undefined);
  assert.ok(same(t, o) && !same(t, s));
});

