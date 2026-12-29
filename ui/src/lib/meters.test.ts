// Run with `npm run test:ui`: meters that nobody sees send no commands to the server.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { backend } from './runesHooks.mjs';

const page = Object.assign(new EventTarget(), { visibilityState: 'visible' });
Object.assign(globalThis, { document: page });
let raw!: (m: { index: number; message: boolean }) => void;
let index = 0;
const emit = (message: boolean) => raw({ index: index++, message });
Object.assign((window as any).__TAURI_INTERNALS__, {
  metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
  transformCallback: (on: typeof raw) => ((raw = on), 1),
});
const { readMeters } = await import('./addonFeed.svelte.ts');

const sent = () => backend.calls.filter((c: any) => c[0] === 'addon_view').length;
const settle = () => new Promise((r) => setTimeout(r, 10));
const read = (seen: boolean, locked: boolean, session = 1) => readMeters(seen, locked, session, 'monitor', 'resources', 60, () => {});

test('a hidden pane, the lock screen and a minimized window read nothing', async () => {
  assert.equal(read(false, false), undefined);
  assert.equal(read(true, true), undefined);
  emit(true);
  assert.equal(read(true, false), undefined);
  emit(false);
  page.visibilityState = 'hidden';
  page.dispatchEvent(new Event('visibilitychange'));
  assert.equal(read(true, false), undefined);
  page.visibilityState = 'visible';
  page.dispatchEvent(new Event('visibilitychange'));
  await settle();
  assert.equal(sent(), 0);

  const stop = read(true, false)!;
  await settle();
  assert.equal(sent(), 1);
  stop();
  // Stopped before its turn came: not sent either.
  read(true, false, 2)!();
  await settle();
  assert.equal(sent(), 1);
});
