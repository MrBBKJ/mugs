export type Mark = 'nowy' | 'zmieniony' | 'usunięty';
export interface DiffRow { mark: Mark; name: string }

/** One version's card: what only it has (nowy), what differs (zmieniony), what only the other has (usunięty here). */
export const conflictRows = (onlyHere: string[], onlyThere: string[], changed: string[]): DiffRow[] => [
  ...onlyHere.map((name) => ({ mark: 'nowy' as const, name })),
  ...changed.map((name) => ({ mark: 'zmieniony' as const, name })),
  ...onlyThere.map((name) => ({ mark: 'usunięty' as const, name })),
];
