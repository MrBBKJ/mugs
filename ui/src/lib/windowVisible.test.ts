import { test } from 'node:test';
import assert from 'node:assert/strict';
import { backend } from './runesHooks.mjs';

const page = Object.assign(new EventTarget(), { visibilityState: 'visible' });
Object.assign(globalThis, { document: page });
let raw!: (m: { index: number; message: boolean }) => void;
let index = 0;
const emit = (message: boolean) => raw({ index: index++, message });
Object.assign((window as any).__TAURI_INTERNALS__, {
  metadata: { currentWindow: { label: 'rdp-7' }, currentWebview: { label: 'rdp-7' } },
  transformCallback: (on: typeof raw) => ((raw = on), 1),
});
const { windowVisible } = await import('./windowVisible.svelte.ts');

test('seen only while the page is shown and this window is not minimized', () => {
  const [cmd, args] = backend.calls[0] as any;
  assert.equal(cmd, 'minimized_events');
  // Which window is the backend's to say, not the page's.
  assert.deepEqual(Object.keys(args), ['events']);

  const hide = (state: string) => {
    page.visibilityState = state;
    page.dispatchEvent(new Event('visibilitychange'));
  };
  assert.equal(windowVisible(), true);
  emit(true);
  assert.equal(windowVisible(), false);
  // A page shown again does not undo a minimized window, nor the other way round.
  hide('hidden');
  hide('visible');
  assert.equal(windowVisible(), false);
  hide('hidden');
  emit(false);
  assert.equal(windowVisible(), false);
  hide('visible');
  assert.equal(windowVisible(), true);
});
