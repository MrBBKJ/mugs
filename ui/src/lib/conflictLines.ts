// How a difference between two versions of the hosts file reads (the conflict question, the backups).
import type { HostConflict, ImportChange } from './api';
import { hiddenValue } from './conflictPicks';
import { t } from './i18n';
import { fileLine } from './importChanges';

/** Renamed or moved: both paths. */
export const hostName = ({ ours, theirs }: HostConflict) =>
  ours === null || theirs === null || ours === theirs ? (ours ?? theirs ?? '') : `${ours} \u2192 ${theirs}`;

/** `only`: one version has the entry, so its value alone; `rdp`: what stands after "RDP". */
export function changeLine(c: ImportChange, only: 'from' | 'to' | null = null, rdp = ' · ') {
  const l = fileLine(c);
  const name = c.section === 'rdp' ? `RDP${rdp}${l.name}` : l.name;
  const hidden = hiddenValue(c);
  if (only) {
    if (!hidden) return `${name}: ${l[only]}`;
    return `${name}: ${t('vault.conflict.set')}`;
  }
  if (!hidden) return `${name}: ${l.from} \u2192 ${l.to}`;
  if (hidden === 'differs') return `${name}: ${t('vault.conflict.differs')}`;
  const word = (v: unknown) => t(v ? 'vault.conflict.set' : 'vault.conflict.absent');
  return `${name}: ${word(c.from)} \u2192 ${word(c.to)}`;
}
