import { test } from 'node:test';
import assert from 'node:assert/strict';
import './runesHooks.mjs';
const { flushSync } = await import('svelte');
const { effect_root } = await import('svelte/internal/client' as string);
const { TabsState } = await import('./tabsState.svelte.ts');
const { leaves } = await import('./layout.ts');

/** Tabs to the hosts `names`, the last one active. */
function make(...names: string[]) {
  let tabs!: InstanceType<typeof TabsState>;
  effect_root(() => {
    tabs = new TabsState((h: string) => ({ name: h.toUpperCase(), address: h, protocol: h.startsWith('r') ? 'rdp' : 'ssh' }));
  });
  const keys = names.map((n) => tabs.connect(n));
  flushSync();
  return { tabs, keys };
}

test('closing the active tab goes to its neighbour, the last one leaves nothing', () => {
  const { tabs, keys: [a, b, c] } = make('a', 'b', 'c');
  tabs.select(b);
  tabs.close(b);
  assert.equal(tabs.active, c);
  tabs.close(c);
  assert.equal(tabs.active, a);
  tabs.close(a);
  assert.deepEqual([tabs.active, tabs.list.length, tabs.shown], [null, 0, []]);
});

test('closing a tab that is not looked at keeps the active one', () => {
  const { tabs, keys: [a, , c] } = make('a', 'b', 'c');
  tabs.close(a);
  assert.equal(tabs.active, c);
});

test('closing a pane: its neighbour takes the keyboard, a split of one ends', () => {
  const { tabs, keys: [a, b] } = make('a', 'b');
  tabs.split('row');
  assert.deepEqual(leaves(tabs.layout!), [b, a]);
  tabs.close(b);
  assert.deepEqual([tabs.layout, tabs.groups.length, tabs.active], [null, 0, a]);
});

test('closing a tab of a split that is off screen changes only that split', () => {
  const { tabs, keys: [a, b] } = make('a', 'b');
  tabs.split('row');
  const c = tabs.connect('c');
  tabs.close(a);
  assert.deepEqual([tabs.groups.length, tabs.active, tabs.view], [0, c, null]);
  assert.deepEqual(tabs.list.map((t) => t.key), [b, c]);
});

test('connecting again: a terminal keeps its view, a desktop gets a new one', () => {
  const { tabs, keys: [term, desk] } = make('a', 'r');
  let again = 0;
  Object.assign(tabs.find(term)!, { again: () => again++, status: 'closed' });
  tabs.reconnect(term);
  assert.deepEqual([again, tabs.find(term)!.gen, tabs.find(term)!.status, tabs.active], [1, 0, 'connecting', term]);
  Object.assign(tabs.find(desk)!, { status: 'error', popout: { away: true, toggle: () => {} }, via: ['j'] });
  tabs.reconnect(desk);
  const t = tabs.find(desk)!;
  assert.deepEqual([t.gen, t.status, t.popout, t.via], [1, 'connecting', undefined, []]);
});

test('a second session made by splitting does not reconnect the first one', () => {
  const { tabs, keys: [a] } = make('a');
  tabs.find(a)!.again = () => {};
  tabs.find(a)!.pasteTrusted = true;
  tabs.split('row');
  assert.equal(tabs.list[1].again, undefined);
  assert.equal(tabs.list[1].pasteTrusted, undefined);
});

test('every monitor is the wish of one tab: kept on reconnect, not copied to another', () => {
  const { tabs } = make();
  const key = tabs.connect('r1', true);
  tabs.reconnect(key);
  assert.equal(tabs.find(key)!.allMonitors, true);
  // No other tab: the split makes a second session to the same host.
  tabs.split('row');
  tabs.duplicate(key, false);
  tabs.connect('r1');
  assert.deepEqual(tabs.list.map((t) => !!t.allMonitors), [true, false, false, false]);
});
