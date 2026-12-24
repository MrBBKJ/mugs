// The import preview's "old → new" lines, in the words the settings themselves use.
import {
  AUTO_LOCK_CHOICES, BELLS, CURSOR_STYLES, ENCODINGS, KEYMAPS, NO_JUMP, NRCS, PROTOCOLS, RDP_BACKENDS, RDP_COLORS, SOUNDS, SPEEDS, TERMINAL_TYPES, screenText,
  type ImportChange,
} from './api';
import { MAC } from './combo';
import { t, type Key } from './i18n';
import type { PrefChange } from './prefKeys';
import { actionLabel, shown, type ActionId } from './shortcuts.svelte';
import { THEMES } from './theme.svelte';
import { SCHEME_NAMES, TAB_COLORS } from './vt';

export interface Line { section?: ImportChange['section']; name: string; from: string; to: string }

/** Field → its label (a message key). A field not listed shows under its own name. */
const LABELS: Record<string, Key> = {
  // Only a hosts file conflict lists these: an import never changes a host.
  name: 'host.name', address: 'host.address', folder: 'host.folder', notes: 'host.notes', connection_notes: 'vault.conflict.connectionNotes',
  protocol: 'host.protocol', port: 'vault.conflict.port', username: 'host.user', ssh_forwards: 'host.forwards', 'appearance.tabColor': 'host.tabColor',
  proxmox_url: 'main.proxmox.url', proxmox_token: 'vault.conflict.proxmoxToken', proxmox_host: 'vault.conflict.proxmoxHost', proxmox_vm: 'vault.conflict.proxmoxVm',
  password: 'host.password', encoding: 'host.encoding', keymap: 'host.keymap', legacy_ssh: 'host.legacy',
  user_known_hosts: 'host.knownHosts', ssh_key: 'host.sshKey', ssh_cert: 'host.sshCert', kerberos: 'host.kerberos', kerberos_realm: 'host.krbRealm',
  kerberos_kdc: 'host.krbKdc', kerberos_name: 'host.krbName', kerberos_delegate: 'host.krbDelegate', kerberos_fallback: 'host.krbFallback', jump: 'host.jump', rdp_backend: 'host.rdpClient',
  rdp_clipboard: 'host.clipboard', keepalive: 'host.keepalive', auto_reconnect: 'host.reconnect',
  connect_timeout: 'host.connectTimeout', ssh_compression: 'host.compression', login_commands: 'host.loginCommands',
  bell: 'host.bell', copy_on_select: 'host.copySelect', right_click_paste: 'host.rightPaste', auto_log: 'host.autoLog',
  rdp_sound: 'host.sound', rdp_drives: 'host.drives', rdp_printers: 'host.printers', rdp_smart_cards: 'host.smartCards',
  rdp_security_keys: 'host.securityKeys', rdp_without_nla: 'host.withoutNla', rdp_colors: 'host.rdpColors', rdp_speed: 'host.rdpSpeed',
  terminal_type: 'host.term', screen: 'host.resize', column_switch: 'host.colSwitch', udk: 'host.udk', nrcs: 'host.nrcs',
  'appearance.fontFamily': 'host.font', 'appearance.fontSize': 'host.fontSize', 'appearance.colors': 'host.colors',
  'appearance.cursorStyle': 'host.cursor', 'appearance.cursorBlink': 'host.blink', 'appearance.scrollback': 'host.scrollback',
  'appearance.lineHeight': 'host.lineHeight', 'appearance.boldBright': 'host.bold',
  autoLockMinutes: 'settings.file.autoLock', confirmQuit: 'settings.quit', updateCheck: 'settings.update',
  rdpFilesClipboard: 'host.files', rdpMaxFileGb: 'host.files.maxFile', rdpMaxTotalGb: 'host.files.maxTotal',
  hostCheckMinutes: 'settings.hostStatus',
};

const own = <T>(table: Record<string, T>, k: string): T | undefined => (Object.hasOwn(table, k) ? table[k] : undefined);

/** Unset means "yes" for these (`model::effective`, `look::resolve`). */
const ON_BY_DEFAULT = new Set(['rdp_security_keys', 'column_switch', 'kerberos_fallback', 'appearance.cursorBlink', 'appearance.boldBright']);

function value(field: string, v: any): string {
  if (v === null || v === undefined) {
    return ON_BY_DEFAULT.has(field) ? `${t('host.import.default')} (${t('host.yes')})` : t('host.import.default');
  }
  // An own map keeps its name, also one called like a built-in.
  if (field === 'keymap' && typeof v === 'object') return v.custom;
  const tables: Record<string, Record<string, string>> = {
    keymap: KEYMAPS, rdp_backend: RDP_BACKENDS, bell: BELLS, rdp_sound: SOUNDS, rdp_speed: SPEEDS, rdp_colors: RDP_COLORS,
    nrcs: NRCS, 'appearance.cursorStyle': CURSOR_STYLES,
  };
  const table = own(tables, field);
  if (table) return own(table, String(v)) ?? String(v);
  switch (field) {
    case 'protocol': return own(PROTOCOLS as Record<string, { label: string }>, String(v))?.label ?? String(v);
    case 'appearance.tabColor': return own(TAB_COLORS as Record<string, { label: string }>, String(v))?.label ?? String(v);
    case 'encoding': return ENCODINGS.flatMap((g) => g.items).find(([e]) => e === v)?.[1] ?? String(v);
    case 'jump': return v === NO_JUMP ? t('host.jump.direct') : String(v);
    case 'terminal_type': return TERMINAL_TYPES.find(([id]) => id === v)?.[1] ?? String(v);
    case 'column_switch': return t(v ? 'host.colSwitch.true' : 'host.colSwitch.false');
    case 'screen': return screenText(v);
    case 'appearance.colors': return v.scheme === 'custom' ? t('settings.theme.custom') : own(SCHEME_NAMES as Record<string, string>, v.scheme) ?? v.scheme;
    case 'keepalive': return v ? `${v} s` : t('host.keepalive.off');
    case 'connect_timeout': return `${v} s`;
    case 'autoLockMinutes': return AUTO_LOCK_CHOICES.find(([m]) => m === v)?.[1] ?? `${v} min`;
    case 'confirmQuit': return t(v ? 'settings.quit.ask' : 'settings.quit.now');
    case 'updateCheck': return t(v ? 'settings.update.on' : 'settings.update.off');
    case 'rdpFilesClipboard': return v ? t('host.files.clip', { keys: MAC ? '⌘V' : 'Ctrl V' }) : t('host.files.ask');
    case 'hostCheckMinutes': return v ? `${v} min` : t('settings.hostStatus.off');
  }
  if (typeof v === 'boolean') return t(v ? 'host.yes' : 'host.no');
  return typeof v === 'object' ? JSON.stringify(v) : String(v);
}

export function fileLine(c: ImportChange): Line {
  const key = own(LABELS, c.field);
  const name = c.field === 'answerback' ? 'Answerback' : key ? t(key) : c.field;
  return { section: c.section, name, from: value(c.field, c.from), to: value(c.field, c.to) };
}

export function prefLine(c: PrefChange): Line {
  const on = (v: unknown) => t(v ? 'settings.notify.on' : 'settings.notify.off');
  switch (c.key) {
    case 'theme': {
      const label = (v: unknown) => THEMES.find((x) => x.id === v)?.label ?? String(v);
      return { name: t('settings.theme'), from: label(c.from), to: label(c.to) };
    }
    case 'shortcuts': {
      const keys = (v: unknown) => (v as string[]).map((k) => shown(k)).join(', ') || t('host.none');
      return { name: actionLabel(c.id as ActionId), from: keys(c.from), to: keys(c.to) };
    }
    case 'language': {
      const lang = (v: unknown) => (v === 'pl' ? 'Polski' : v === 'en' ? 'English' : t('settings.language.system'));
      return { name: t('settings.language'), from: lang(c.from), to: lang(c.to) };
    }
    case 'notify':
      return c.id === 'quietSecs'
        ? { name: t('settings.notify.after'), from: `${c.from} s`, to: `${c.to} s` }
        : { name: t(`settings.notify.${c.id as 'ended' | 'waiting' | 'bell' | 'quiet'}`), from: on(c.from), to: on(c.to) };
    case 'terminalPaste': {
      const paste = (v: unknown) => t(v === 'now' ? 'settings.paste.now' : 'settings.paste.ask');
      return { name: t('settings.paste'), from: paste(c.from), to: paste(c.to) };
    }
  }
}
