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
  vnc: ['ogolne', 'zasoby', 'zaawansowane'],
};

/** The sections of a host's editor for its protocol (the fields of the others stay hidden, not erased). */
export const sectionsFor = (p: Protocol) => BY_PROTOCOL[p].map((id) => ({ id, ...ALL[id] }));

/** A section that does not exist for the protocol just picked: back to the first one. */
export const keepSection = (current: string, p: Protocol): SectionId =>
  BY_PROTOCOL[p].includes(current as SectionId) ? (current as SectionId) : 'ogolne';

/** Which defaults a protocol takes (SSH and Telnet share the terminals'). */
export const groupOf = (p: Protocol): Group => (p === 'rdp' ? 'rdp' : 'terminal');

/** Tabs of "Hosty: domyślnie": Terminal and SSH are saved together as the terminals' defaults. */
export type DefaultsView = 'terminal' | 'wyglad' | 'ssh' | 'rdp';
export const DEFAULT_TABS: { id: DefaultsView; label: string }[] = [
  { id: 'terminal', label: 'Terminal' },
  { id: 'wyglad', get label() { return t('common.section.wyglad'); } },
  { id: 'ssh', label: 'SSH' },
  { id: 'rdp', label: 'RDP' },
];

/** What the SSH tab of the terminals' defaults shows. */
const SSH_VIEW = ['sshKey', 'jump', 'sshCompression', 'userKnownHosts', 'legacySsh', 'loginCommands',
  'sshCert', 'kerberos', 'kerberosRealm', 'kerberosKdc', 'kerberosName', 'kerberosDelegate', 'kerberosFallback'];
/** The tabs of the terminals' defaults whose values differ (the form's values, as the backend takes them). */
export function changedViews(was: object, now: object): DefaultsView[] {
  const parts = (o: object) => {
    const { appearance = {}, ...rest } = o as { appearance?: Record<string, unknown> } & Record<string, unknown>;
    // Scrollback is kept with the look, but shown on the Terminal tab.
    const { scrollback, ...look } = appearance;
    const all = Object.entries(rest);
    return {
      terminal: JSON.stringify([all.filter(([k]) => !SSH_VIEW.includes(k)), scrollback]),
      wyglad: JSON.stringify(look),
      ssh: JSON.stringify(all.filter(([k]) => SSH_VIEW.includes(k))),
    };
  };
  const a = parts(was);
  const b = parts(now);
  return (['terminal', 'wyglad', 'ssh'] as const).filter((v) => a[v] !== b[v]);
}
