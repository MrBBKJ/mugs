import { test, mock } from 'node:test';
import assert from 'node:assert/strict';
import { blinkByClock } from './blink.ts';

test('the cursor blinks by the clock only while the terminal has the keyboard', () => {
  mock.timers.enable({ apis: ['setInterval'] });
  globalThis.matchMedia = (() => ({ matches: false })) as unknown as typeof matchMedia;
  const classes = new Set<string>();
  const el = { classList: {
    add: (c: string) => classes.add(c), remove: (c: string) => classes.delete(c), contains: (c: string) => classes.has(c),
    toggle: (c: string) => (classes.delete(c) ? false : !!classes.add(c)),
  } };
  const input = new EventTarget();
  let render = () => {};
  const undo = blinkByClock({ element: el, textarea: input, onRender: (f: () => void) => { render = f; return { dispose: () => (render = () => {}) }; } } as never);
  mock.timers.tick(600);
  assert.equal(classes.has('cursor-off'), false, 'no keyboard: still');
  classes.add('focus');
  input.dispatchEvent(new Event('focus'));
  mock.timers.tick(600);
  assert.ok(classes.has('cursor-off'));
  render();
  assert.equal(classes.has('cursor-off'), false, 'a redraw shows it');
  mock.timers.tick(600);
  classes.delete('focus');
  input.dispatchEvent(new Event('blur'));
  mock.timers.tick(600);
  assert.equal(classes.has('cursor-off'), false);
  classes.add('focus');
  render();
  undo();
  mock.timers.tick(600);
  assert.deepEqual([...classes], ['focus']);
  mock.timers.reset();
});
