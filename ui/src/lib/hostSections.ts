import type { Group, Protocol } from './api';
import type { IconName } from './icons';
import { t } from './i18n.ts';

export type SectionId = 'ogolne' | 'terminal' | 'wyglad' | 'pulpit' | 'zasoby' | 'zaawansowane';

const ALL: Record<SectionId, { label: string; icon: IconName }> = {
  ogolne: { get label() { return t('common.section.ogolne'); }, icon: 'pencil' },
  terminal: { get label() { return t('common.section.terminal'); }, icon: 'terminal' },
  wyglad: { get label() { return t('common.section.wyglad'); }, icon: 'palette' },
  pulpit: { get label() { return t('common.section.pulpit'); }, icon: 'monitor' },
  zasoby: { get label() { return t('common.section.zasoby'); }, icon: 'plug' },
  zaawansowane: { get label() { return t('common.section.zaawansowane'); }, icon: 'sliders' },
};

const BY_PROTOCOL: Record<Protocol, SectionId[]> = {
  ssh: ['ogolne', 'terminal', 'wyglad', 'zaawansowane'],
  telnet: ['ogolne', 'terminal', 'wyglad', 'zaawansowane'],
  rdp: ['ogolne', 'pulpit', 'zasoby', 'zaawansowane'],
};

/** The sections of a host's editor for its protocol (the fields of the others stay hidden, not erased). */
export const sectionsFor = (p: Protocol) => BY_PROTOCOL[p].map((id) => ({ id, ...ALL[id] }));

/** A section that does not exist for the protocol just picked: back to the first one. */
export const keepSection = (current: string, p: Protocol): SectionId =>
  BY_PROTOCOL[p].includes(current as SectionId) ? (current as SectionId) : 'ogolne';

/** Which defaults a protocol takes (SSH and Telnet share the terminals'). */
export const groupOf = (p: Protocol): Group => (p === 'rdp' ? 'rdp' : 'terminal');

/** Tabs of "Hosty: domyślnie": Terminal and SSH are saved together as the terminals' defaults. */
export type DefaultsView = 'terminal' | 'ssh' | 'rdp';
export const DEFAULT_TABS: { id: DefaultsView; label: string }[] = [
  { id: 'terminal', label: 'Terminal' },
  { id: 'ssh', label: 'SSH' },
  { id: 'rdp', label: 'RDP' },
];
