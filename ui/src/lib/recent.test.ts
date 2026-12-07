// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { lastTabs, recentHosts, remember, rememberTabs, when } from './recent.ts';

test('the newest host comes first, once, and the list stays short', () => {
  const store = new Map<string, string>();
  (globalThis as any).localStorage = {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => store.set(k, v),
  };
  for (let i = 0; i < 10; i++) remember(`h${i}`, i);
  remember('h5', 100);
  const ids = recentHosts().map((r) => r.id);
  assert.deepEqual(ids, ['h5', 'h9', 'h8', 'h7', 'h6', 'h4', 'h3', 'h2']);
  // Junk from storage is skipped, not shown.
  store.set('recent', JSON.stringify([{ id: 'ok', at: 1 }, { id: 5 }, 'x', { id: 'y'.repeat(100), at: 2 }]));
  assert.deepEqual(recentHosts().map((r) => r.id), ['ok']);
  store.set('recent', '{broken');
  assert.deepEqual(recentHosts(), []);
});

test('times read as today, yesterday or a date', () => {
  const now = new Date(2026, 11, 3, 15, 0).getTime();
  assert.match(when(new Date(2026, 11, 3, 14, 12).getTime(), now), /^dziś, 14:12$/);
  assert.match(when(new Date(2026, 11, 2, 9, 5).getTime(), now), /^wczoraj, 09:05$/);
  assert.match(when(new Date(2026, 10, 28, 9, 5).getTime(), now), /^28 listopada$/);
});

test('the tabs open last time come back in order, without junk', () => {
  const store = new Map<string, string>();
  (globalThis as any).localStorage = {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => store.set(k, v),
  };
  assert.deepEqual(lastTabs(), []);
  rememberTabs(Array.from({ length: 20 }, (_, i) => `h${i}`));
  assert.equal(lastTabs().length, 16);
  store.set('lastTabs', JSON.stringify(['a', 7, 'b', 'x'.repeat(65)]));
  assert.deepEqual(lastTabs(), ['a', 'b']);
});
