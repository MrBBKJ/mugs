import type { Group, Protocol } from './api';
import { t } from './i18n.ts';

export type FoldId = 'klucz' | 'przez' | 'terminal' | 'pulpit' | 'zasoby' | 'polaczenie' | 'folder';

const BY_PROTOCOL: Record<Protocol, FoldId[]> = {
  ssh: ['klucz', 'przez', 'terminal', 'polaczenie', 'folder'],
  telnet: ['przez', 'terminal', 'polaczenie', 'folder'],
  rdp: ['pulpit', 'zasoby', 'polaczenie', 'folder'],
  vnc: ['przez', 'pulpit', 'zasoby', 'polaczenie', 'folder'],
};

/** The folded sections under a host's main fields (those of other protocols stay hidden, not erased). */
export const foldsFor = (p: Protocol): FoldId[] => BY_PROTOCOL[p];

export function foldLabel(id: FoldId, p: Protocol): string {
  if (id === 'klucz') return t('common.section.klucz');
  if (id === 'przez') return t(p === 'ssh' ? 'common.section.przez.ssh' : 'common.section.przez');
  if (id === 'terminal') return t('common.section.terminalWyglad');
  if (id === 'polaczenie') return t('common.section.polaczenie');
  if (id === 'folder') return t('common.section.folder');
  return t(`common.section.${id}`);
}

/** Whether the host sets anything of its own among the settings a section shows for this protocol
 * (the form's values, as the backend takes them: nothing set is `null`). */
export function hasOwn(id: 'terminal' | 'pulpit' | 'polaczenie', p: Protocol, input: object, builtin = true): boolean {
  const values = input as Record<string, unknown> & { appearance?: Record<string, unknown> };
  const look = values.appearance ?? {};
  const keys = {
    terminal: ['encoding', 'terminalType', 'screen', 'columnSwitch', 'bell', 'keymap', 'copyOnSelect', 'rightClickPaste',
      'autoLog', 'udk', 'nrcs', 'answerback'],
    pulpit: p === 'rdp' ? ['rdpBackend', 'rdpColors', 'rdpSpeed', 'keymap'] : [],
    polaczenie: ['connectTimeout', 'keepalive', ...(p === 'vnc' || p === 'rdp' && !builtin ? [] : ['autoReconnect']),
      ...(p === 'ssh' ? ['sshCompression', 'userKnownHosts', 'legacySsh', 'loginCommands'] : []),
      ...(p === 'rdp' && builtin ? ['kerberos', 'kerberosRealm', 'kerberosKdc', 'kerberosName', 'kerberosFallback'] : [])],
  }[id];
  const looks = id === 'terminal' ? Object.values(look) : id === 'pulpit' ? [look.tabColor] : [];
  return [...keys.map((k) => values[k]), ...looks].some((v) => v != null);
}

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
