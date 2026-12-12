import { cubicOut } from 'svelte/easing';

/** Svelte transitions for things that come and go in code (an overlay, a side panel), in the
 *  rhythm of the CSS tokens in app.css. With less motion asked for they take no time. */

/** Less motion asked for (the system setting). */
export const still = () => typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;
/** A duration token (`--dur-pop`…) in ms as `el` sees it; 0 with less motion. */
export const ms = (el: Element, token = '--dur-pop', fallback = 240) =>
  still() ? 0 : parseFloat(getComputedStyle(el).getPropertyValue(token)) || fallback;

/** One highlight slides to the picked item of a list (an action on the list; the list draws it
 *  from `--mx`, `--my`, `--mw`, `--mh`). `data-mark` on the list: "placed" once measured, "glide"
 *  two frames later, so it slides from then on (a transition: a quick second pick turns it round)
 *  but never flies in from a corner on the first show, nor after the list was hidden. `pick`
 *  finds the picked item; a new argument (a new pick or `deps`) measures again. */
export function slideMark(node: HTMLElement, arg: { pick: string; deps?: unknown }) {
  let pick = arg.pick;
  function place() {
    const on = node.querySelector<HTMLElement>(pick);
    if (!on?.offsetWidth) {
      delete node.dataset.mark;
      return;
    }
    const s = node.style;
    s.setProperty('--mx', `${on.offsetLeft}px`);
    s.setProperty('--my', `${on.offsetTop}px`);
    s.setProperty('--mw', `${on.offsetWidth}px`);
    s.setProperty('--mh', `${on.offsetHeight}px`);
    if (node.dataset.mark) return;
    node.dataset.mark = 'placed';
    requestAnimationFrame(() => requestAnimationFrame(() => node.dataset.mark && (node.dataset.mark = 'glide')));
  }
  const ro = new ResizeObserver(place);
  ro.observe(node);
  place();
  return {
    update(a: { pick: string; deps?: unknown }) {
      pick = a.pick;
      place();
    },
    destroy: () => ro.disconnect(),
  };
}

/** Fades in and out. */
export function fade(el: Element) {
  return { duration: ms(el, '--dur-pop', 240), easing: cubicOut, css: (t: number) => `opacity: ${t}` };
}

/** Folds open and shut (a list under a "show more" button): the height opens from the top while
 *  the content fades in; a click half-way turns it round. */
export function drawer(el: HTMLElement) {
  const h = el.offsetHeight;
  return {
    duration: ms(el, '--dur-pop', 240), easing: cubicOut,
    css: (t: number) => `overflow: hidden; height: ${t * h}px; opacity: ${Math.min(1, t * 1.5)}`,
  };
}

/** Slides in from the side it sits on (`x` > 0: the right) and back out. */
export function slideIn(el: Element, { x = 16 }: { x?: number } = {}) {
  return {
    duration: ms(el, '--dur-enter', 300), easing: cubicOut,
    css: (t: number, u: number) => `opacity: ${t}; transform: translateX(${u * x}px)`,
  };
}
