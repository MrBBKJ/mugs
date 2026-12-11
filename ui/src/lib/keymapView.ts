/** Pure helpers of the key map editor: layers, the same-key test, counts. Tested by `npm run test:ui`. */

import type { Action, Binding } from './api';
import { labels, t } from './i18n.ts';

export type Layer = { ctrl: boolean; alt: boolean; shift: boolean; meta: boolean };

/** Kinds of function, in the order the picker offers them. */
export const KIND_LABELS = labels<Action['kind']>({
  terminal: 'common.kind.terminal',
  send: 'common.kind.send',
  copy: 'common.kind.copy',
  paste: 'common.kind.paste',
  nothing: 'common.kind.nothing',
});

/** Two bindings are for the same PC key in the same layer. */
export const same = (a: Binding, b: Binding) =>
  a.key === b.key && !!a.ctrl === !!b.ctrl && !!a.alt === !!b.alt && !!a.shift === !!b.shift && !!a.meta === !!b.meta;

/** No modifier held: the first chip. */
export const noLayer = (l: Layer) => !l.ctrl && !l.alt && !l.shift && !l.meta;

/** "1 zmiana", "3 zmiany", "5 zmian"; "1 change", "3 changes". */
export const changeCount = (n: number): string => t('common.changes', { n });

/** The function a PC key has in `layer`: own binding first, else the template's. */
export function effective(own: Binding[], template: Binding[], code: string, layer: Layer): { own?: Binding; template?: Binding } {
  const probe: Binding = { key: code, ...layer, action: { kind: 'nothing' } };
  return { own: own.find((b) => same(b, probe)), template: template.find((b) => same(b, probe)) };
}
