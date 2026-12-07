/** Pure helpers of the key map editor: layers, the same-key test, counts. Tested by `npm run test:ui`. */

import type { Action, Binding } from './api';

export type Layer = { ctrl: boolean; alt: boolean; shift: boolean; meta: boolean };

/** Kinds of function, in the order the picker offers them. */
export const KIND_LABELS: Record<Action['kind'], string> = {
  terminal: 'Klawisz terminala', send: 'Tekst', copy: 'Kopiuj', paste: 'Wklej', nothing: 'Nic',
};

/** Two bindings are for the same PC key in the same layer. */
export const same = (a: Binding, b: Binding) =>
  a.key === b.key && !!a.ctrl === !!b.ctrl && !!a.alt === !!b.alt && !!a.shift === !!b.shift && !!a.meta === !!b.meta;

/** No modifier held: the first chip. */
export const noLayer = (l: Layer) => !l.ctrl && !l.alt && !l.shift && !l.meta;

/** "1 zmiana", "3 zmiany", "5 zmian" (Polish plural). */
export function changeCount(n: number): string {
  const few = n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14);
  return `${n} ${n === 1 ? 'zmiana' : few ? 'zmiany' : 'zmian'}`;
}

/** The function a PC key has in `layer`: own binding first, else the template's. */
export function effective(own: Binding[], template: Binding[], code: string, layer: Layer): { own?: Binding; template?: Binding } {
  const probe: Binding = { key: code, ...layer, action: { kind: 'nothing' } };
  return { own: own.find((b) => same(b, probe)), template: template.find((b) => same(b, probe)) };
}
