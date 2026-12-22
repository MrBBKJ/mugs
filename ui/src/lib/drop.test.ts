import assert from 'node:assert/strict';
import test from 'node:test';
import { deliverDrop } from './drop.ts';

test('a drop reaches only the file panel under it', () => {
  const got: number[] = [];
  const panel = { dispatchEvent: (e: CustomEvent<number>) => got.push(e.detail) };
  const at = (found: unknown) => ({ elementFromPoint: (x: number, y: number) => (x === 10 && y === 20 ? found : null) }) as unknown as Document;
  deliverDrop(at({ closest: () => panel }), { x: 1, y: 1, token: 1 });
  deliverDrop(at({ closest: () => null }), { x: 10, y: 20, token: 2 });
  deliverDrop(at({ closest: (s: string) => (s === '[data-filedrop]' ? panel : null) }), { x: 10, y: 20, token: 3 });
  assert.deepEqual(got, [3]);
});
