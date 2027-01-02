import type { Terminal } from '@xterm/xterm';

/**
 * Without WebGL xterm.js blinks the cursor with an endless CSS animation, which keeps the page
 * drawing every frame (about 5% of a core at rest). Here the animation is held still
 * (`cursor-clock`, see Terminal.svelte) and a timer picks its half (`cursor-off`), only while the
 * terminal has the keyboard. Returns what undoes it.
 */
export function blinkByClock(term: Terminal): () => void {
  const el = term.element, input = term.textarea;
  if (!el || !input) return () => {};
  const still = matchMedia('(prefers-reduced-motion: reduce)');
  let timer: ReturnType<typeof setInterval> | undefined;
  const stop = () => {
    clearInterval(timer);
    el.classList.remove('cursor-off');
  };
  // Also after each redraw: a cursor that moved is shown, as with the animation.
  const start = () => {
    stop();
    // xterm.js's own mark: gone too when the window is left.
    if (el.classList.contains('focus') && !still.matches) timer = setInterval(() => el.classList.toggle('cursor-off'), 600);
  };
  el.classList.add('cursor-clock');
  input.addEventListener('focus', start);
  input.addEventListener('blur', stop);
  const redraws = term.onRender(start);
  start();
  return () => {
    stop();
    el.classList.remove('cursor-clock');
    input.removeEventListener('focus', start);
    input.removeEventListener('blur', stop);
    redraws.dispose();
  };
}
