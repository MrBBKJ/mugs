import type { Group, Protocol } from './api';
import type { IconName } from './icons';

export type SectionId = 'ogolne' | 'terminal' | 'wyglad' | 'pulpit' | 'zasoby' | 'zaawansowane';

const ALL: Record<SectionId, { label: string; icon: IconName }> = {
  ogolne: { label: 'Ogólne', icon: 'pencil' },
  terminal: { label: 'Terminal', icon: 'terminal' },
  wyglad: { label: 'Wygląd', icon: 'palette' },
  pulpit: { label: 'Pulpit', icon: 'monitor' },
  zasoby: { label: 'Zasoby lokalne', icon: 'plug' },
  zaawansowane: { label: 'Zaawansowane', icon: 'sliders' },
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
