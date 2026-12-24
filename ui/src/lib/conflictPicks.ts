import type { ConflictView, ImportChange, Side } from './api';

/** Every differing host, and the rest when it differs, has the user's pick. */
export const allPicked = (view: Pick<ConflictView, 'hosts' | 'rest'>, picks: Record<string, Side>, rest: Side | null) =>
  view.hosts.every((h) => Object.hasOwn(picks, h.id)) && (!view.rest.length || rest !== null);

/** A field whose values are not shown: only that it `differs`, or whether each side has one (`set`). */
export function hiddenValue(c: ImportChange): 'set' | 'differs' | null {
  if (c.field === 'notes' || c.field === 'connection_notes') return 'differs';
  if (c.field !== 'password' && c.field !== 'proxmox_token') return null;
  return !c.from === !c.to ? 'differs' : 'set';
}

/** A host or folder only one version has lists what that one holds, not "from → to". */
export const oneSide = (h: { ours: string | null; theirs: string | null }) =>
  h.ours === null ? 'to' : h.theirs === null ? 'from' : null;
