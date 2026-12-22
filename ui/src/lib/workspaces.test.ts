// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { Layout } from './layout.ts';
import { capture, MAX_TABS, relabel, removeWorkspace, saveWorkspace, workspaces } from './workspaces.ts';

const store = new Map<string, string>();
(globalThis as any).localStorage = {
  getItem: (k: string) => store.get(k) ?? null,
  setItem: (k: string, v: string) => store.set(k, v),
};
const leaf = (tab: number): Layout => ({ tab });
const row = (a: Layout, b: Layout, ratio = 0.5): Layout => ({ dir: 'row', ratio, a, b });
const open = (...hosts: string[]) => hosts.map((host, i) => ({ key: i + 10, host }));

test('tabs and splits are saved as numbers and read back; quick connections stay out', () => {
  store.clear();
  // The same host twice, a quick connection inside a split, a long serial line.
  const serial = `serial:9600:/dev/serial/by-id/${'x'.repeat(150)}`;
  const w = capture('a', open('h1', 'quick', 'h1', 'local', serial), [row(leaf(10), row(leaf(11), leaf(12)), 0.3), row(leaf(13), leaf(14), 0.7)], 11, (h) => h !== 'quick')!;
  assert.deepEqual(w, { name: 'a', tabs: ['h1', 'h1', 'local', serial], groups: [row(leaf(0), leaf(1), 0.3), row(leaf(2), leaf(3), 0.7)], active: 0 });
  assert.equal(saveWorkspace(w), true);
  assert.deepEqual(workspaces(), [w]);
  // The same name replaces it.
  saveWorkspace({ ...w, tabs: ['h2'], groups: [] });
  assert.deepEqual(workspaces().map((x) => x.tabs), [['h2']]);
  removeWorkspace('a');
  assert.deepEqual(workspaces(), []);
  assert.equal(capture('q', open('quick'), [], 10, () => false), null);
  assert.equal(capture('many', open(...Array<string>(MAX_TABS + 1).fill('h')), [], null, () => true), null);
});

test('a missing tab leaves its split; renumbering does not collide', () => {
  const l = row(leaf(0), row(leaf(1), leaf(2), 0.7), 0.3);
  assert.deepEqual(relabel(l, (n) => [2, undefined, 0][n]), row(leaf(2), leaf(0), 0.3));
  assert.deepEqual(relabel(l, (n) => n + 1), row(leaf(1), row(leaf(2), leaf(3), 0.7), 0.3));
  assert.equal(relabel(row(leaf(0), leaf(1)), (n) => (n ? undefined : 5)), null);
});

test('junk from storage is left out', () => {
  const line = (from: number, to: number): Layout => (from === to ? leaf(from) : row(leaf(from), line(from + 1, to)));
  const tabs = Array<string>(20).fill('h');
  store.set('workspaces', JSON.stringify([
    null,
    { name: '', tabs: ['h'] },
    { name: 'bad id', tabs: ['h', 5] },
    { name: 'ok', tabs, groups: [row(leaf(0), leaf(1), 9), row(leaf(1), leaf(2)), row(leaf(3), leaf(3)), row(leaf(3), leaf(99)), line(3, 19), { dir: 'x' }, leaf(4)], active: 50 },
    { name: 'ok', tabs: ['other'] },
  ]));
  assert.deepEqual(workspaces(), [{ name: 'ok', tabs, groups: [row(leaf(0), leaf(1), 0.9)], active: 0 }]);
  store.set('workspaces', '{broken');
  assert.deepEqual(workspaces(), []);
});
