import type { Offered } from './drop';
import { localTarget } from './localHost';
import { consoleTarget } from './proxmox';
import { isAddonHost, openOnce } from './addons';
import { Channel, invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { labels, locale, rows, t } from './i18n';

export type Protocol = 'ssh' | 'telnet' | 'rdp' | 'vnc';
/** A remote desktop, not a terminal. */
export const isDesktop = (p: string | null | undefined) => p === 'rdp' || p === 'vnc';
/** Keyboard and mouse for a VNC session, in desktop pixels (`vnc::Input`). */
export type VncInput =
  | { MouseMove: { x: number; y: number } }
  | { MouseButton: { button: number; down: boolean } }
  | { Wheel: { units: number; horizontal: boolean } }
  | { Key: { code: string; key: string; down: boolean } }
  | 'ReleaseAll';
/** Which defaults a host takes: the terminals' (SSH, Telnet) or RDP's. */
export type Group = 'terminal' | 'rdp';
export interface PasswordChanged {
  warning: string | null;
  /** Copies that could not be re-encrypted: they may still open with the old password. */
  stale: string[];
}
/** Built-in key maps, or one of the file's own (`{ custom: id }`). */
export type BuiltInKeyMap = 'standard' | 'backspace-ctrl-h' | 'vt100' | 'vt220' | 'vt320' | 'aixterm' | 'sco';
export type KeyMap = BuiltInKeyMap | { custom: string };
/** Order for sorting a folder (folders always come first). */
export type SortBy = 'name' | 'name-desc' | 'address' | 'protocol';
export type Template = 'xterm' | 'vt100' | 'vt220' | 'vt320' | 'aixterm' | 'sco';
export type Action =
  | { kind: 'terminal'; key: string }
  | { kind: 'send'; text: string }
  | { kind: 'nothing' }
  | { kind: 'copy' }
  | { kind: 'paste' };
/** A PC key (`KeyboardEvent.code`) with modifiers. */
export interface Binding { key: string; ctrl?: boolean; alt?: boolean; shift?: boolean; meta?: boolean; action: Action }
export interface Button { label: string; action: Action }
export interface RdpRemap { from: string; to: string }
export interface KeyMapDef {
  id: string; name: string; template: Template; bindings: Binding[]; buttons?: Button[]; rdp?: RdpRemap[];
}
export interface Keymaps { maps: KeyMapDef[]; templates: { template: Template; bindings: Binding[] }[]; vtKeys: string[] }
/** A key map ready for a session (template and own bindings merged). */
export interface Resolved { bindings: Binding[]; buttons: Button[]; rdp: RdpRemap[] }
export type Scheme = 'app' | 'dark' | 'light' | 'dracula' | 'solarized-dark' | 'solarized-light' | 'green' | 'amber' | 'vt';
export type Colors =
  | { scheme: Scheme }
  | { scheme: 'custom'; background: string; foreground: string; cursor: string; selection: string; ansi: string[] };
export type CursorStyle = 'block' | 'underline' | 'bar';
/** `none`: no colour, also when the defaults set one. */
export type TabColor = 'none' | 'red' | 'orange' | 'yellow' | 'green' | 'blue' | 'purple';
/** A host's "no bastion" (directly, whatever the defaults say): the nil id. */
export const NO_JUMP = '00000000-0000-0000-0000-000000000000';
export type Nrcs =
  | 'british' | 'dutch' | 'finnish' | 'french' | 'french-canadian' | 'german' | 'italian'
  | 'norwegian-danish' | 'spanish' | 'swedish' | 'swiss';
/** Own appearance of a node; each unset field inherits. */
export interface Appearance {
  fontFamily?: string | null; fontSize?: number | null; colors?: Colors | null; cursorStyle?: CursorStyle | null;
  cursorBlink?: boolean | null; scrollback?: number | null; lineHeight?: number | null; boldBright?: boolean | null;
  tabColor?: TabColor | null;
}
/** Effective appearance of a session. */
export interface LookValues {
  fontFamily: string | null; fontSize: number; colors: Colors; cursorStyle: CursorStyle; cursorBlink: boolean;
  scrollback: number; lineHeight: number; boldBright: boolean; tabColor: TabColor | null;
}
export interface LookView {
  fontFamily: Val<string> | null; fontSize: Val<number>; colors: Val<Colors>; cursorStyle: Val<CursorStyle>;
  cursorBlink: Val<boolean>; scrollback: Val<number>; lineHeight: Val<number>; boldBright: Val<boolean>;
  tabColor: Val<TabColor> | null;
}
export type RdpBackend = 'builtin' | 'system' | 'embedded';
/** What a window resize does: more cells (fit), bigger font (fixed), bigger font only when maximised, nothing (locked). */
export type ResizeMode = 'fit' | 'fixed' | 'maximised' | 'locked';
export type Screen = { mode: 'fit' } | { mode: 'fixed' | 'maximised' | 'locked'; cols: number; rows: number };
/** An inherited value (where it comes from is not needed, except for the two flags below). */
export interface Val<T> { value: T }
export interface EffectiveView {
  protocol: Val<Protocol>;
  port: Val<number>;
  /** The protocol's own port (22, 23, 3389), set nowhere. */
  portBuiltin: boolean;
  username: Val<string> | null;
  encoding: Val<string>;
  keymap: Val<KeyMap>;
  legacySsh: Val<boolean>;
  /** Also trust `~/.ssh/known_hosts` (read only). */
  userKnownHosts: Val<boolean>;
  /** SSH key file path; `null`: none (agent, then password). */
  sshKey: Val<string> | null;
  /** SSH certificate file; `null`: the one beside the key. */
  sshCert: Val<string> | null;
  kerberos: Val<boolean>;
  kerberosRealm: Val<string> | null;
  kerberosKdc: Val<string> | null;
  kerberosName: Val<string> | null;
  kerberosDelegate: Val<boolean>;
  kerberosFallback: Val<boolean>;
  jump: Val<{ id: string; name: string }> | null;
  rdpBackend: Val<RdpBackend>;
  rdpClipboard: Val<boolean>;
  keepalive: Val<number>;
  autoReconnect: Val<boolean>;
  connectTimeout: Val<number>;
  sshCompression: Val<boolean>;
  loginCommands: Val<string> | null;
  sshForwards: Val<string> | null;
  bell: Val<Bell>;
  copyOnSelect: Val<boolean>;
  rightClickPaste: Val<boolean>;
  autoLog: Val<boolean>;
  rdpSound: Val<RdpSound>;
  rdpDrives: Val<boolean>;
  rdpPrinters: Val<boolean>;
  rdpSmartCards: Val<boolean>;
  rdpSecurityKeys: Val<boolean>;
  rdpWithoutNla: Val<boolean>;
  rdpColors: Val<number>;
  rdpSpeed: Val<RdpSpeed>;
  /** `null`: the protocol's default (SSH xterm-256color, Telnet XTERM). */
  terminalType: Val<string> | null;
  screen: Val<Screen>;
  columnSwitch: Val<boolean>;
  look: LookView;
  udk: Val<boolean>;
  nrcs: Val<Nrcs> | null;
  answerback: Val<string> | null;
}
/** A copy of the hosts file kept on this device. */
export interface CopyView { which: string; savedBy: string; savedAt: number; hosts: number }
/** An earlier version of the hosts file. `savedBy`, `hosts` null: it cannot be read.
 *  The names: what restoring it would bring back, remove and change; `rest` and on as in
 *  `ConflictView` (`from`, `ours`: now; `to`, `theirs`: the copy). */
export interface BackupView {
  which: 'bak1' | 'bak2' | 'bak3'; savedAt: number; savedBy: string | null; hosts: number | null;
  returns: string[]; disappears: string[]; changes: string[];
  rest: string[]; restChanges: ImportChange[]; folders: HostConflict[]; more: boolean;
  /** The two versions compared, handed back to restore; null: the copy cannot be opened. */
  seen: string | null;
}
/** A remembered server key; `fingerprint` null: the line cannot be read. */
export interface KnownKey {
  /** `ca`: a trusted certificate authority (`host`: its pattern). */
  kind: 'ssh' | 'rdp' | 'proxmox' | 'ca'; line: number; host: string; fingerprint: string | null; name: string | null; revoked: boolean;
}
/** A YubiKey added for unlocking; `current`: made for the file's current password. */
export interface YubiKeyView { serial: number; added: number; current: boolean }
export interface ProxmoxSettings {
  version: number;
  url: string | null;
  /** The token itself never comes to the page. */
  hasToken: boolean;
  /** The Proxmox entry whose machine this host is, and its number there. */
  proxmoxHost: string | null;
  vm: number | null;
}
export interface ProxmoxVm { vm: number; name: string; type: 'qemu' | 'lxc'; node: string; status: 'running' | 'stopped' | 'unknown' }
export type ProxmoxAction = 'start' | 'shutdown' | 'stop';
/** The user's yes to a question of the last call (`ProxmoxError`). */
export interface ProxmoxAnswers { trust?: string; approve?: string }
export type ProxmoxError =
  | { kind: 'approve'; host: string; url: string; server: string; digest: string }
  | { kind: 'unknownCert'; server: string; fingerprint: string; hex: string }
  | { kind: 'changedCert'; server: string; fingerprint: string; hex: string }
  | { kind: 'failed'; message: string }
  /** The console: `cancelOpen` came first. */
  | { kind: 'cancelled' };
/** `reason`: why the addresses could not be read. */
export interface ProxmoxAddresses { addresses: string[]; reason: 'noPermission' | 'noAgent' | 'notRunning' | null }
export interface Status {
  path: string; exists: boolean; backups: boolean; unlocked: boolean; inAppFolder: boolean;
  /** Copying the previous version's data failed at this start. */
  migrationError: string | null;
  /** Grows when an unlock ended the sessions (another vault than the locked one). */
  sessionsEpoch?: number;
}
export interface TreeNode {
  id: string;
  name: string;
  folder: boolean;
  address: string | null;
  protocol: Protocol | null;
  /** The host's colour (own, else the defaults'); `null`: none. */
  tabColor: TabColor | null;
  /** SSH host with old algorithms on (own, else the defaults'): the weak-crypto mark. */
  legacySsh: boolean;
  hasNotes: boolean;
  /** Has a Proxmox API address: its machines can be listed. */
  proxmox: boolean;
  /** Linked to a machine on a Proxmox server. */
  proxmoxLinked: boolean;
  children: TreeNode[];
}
/** What empty fields fall back to, for each group (the editor follows the protocol picked).
 *  For the defaults themselves: the built-in values. */
export interface Inherits { inheritedTerminal: EffectiveView; inheritedRdp: EffectiveView }
export interface Details extends Inherits {
  /** The document's version the form was loaded from: sent back by a save. */
  version?: number;
  name: string;
  folder: boolean;
  address: string | null;
  notes: string;
  own: {
    protocol: Protocol | null;
    port: number | null;
    username: string | null;
    hasPassword: boolean;
    encoding: string | null;
    keymap: KeyMap | null;
    legacySsh: boolean | null;
    userKnownHosts: boolean | null;
    sshKey: string | null;
    sshCert: string | null;
    kerberos: boolean | null;
    kerberosRealm: string | null;
    kerberosKdc: string | null;
    kerberosName: string | null;
    kerberosDelegate: boolean | null;
    kerberosFallback: boolean | null;
    jump: string | null;
    rdpBackend: RdpBackend | null;
    rdpClipboard: boolean | null;
    keepalive: number | null;
    autoReconnect: boolean | null;
    connectTimeout: number | null;
    sshCompression: boolean | null;
    loginCommands: string | null;
    sshForwards: string | null;
    bell: Bell | null;
    copyOnSelect: boolean | null;
    rightClickPaste: boolean | null;
    autoLog: boolean | null;
    rdpSound: RdpSound | null;
    rdpDrives: boolean | null;
    rdpPrinters: boolean | null;
    rdpSmartCards: boolean | null;
    rdpSecurityKeys: boolean | null;
    rdpWithoutNla: boolean | null;
    rdpColors: number | null;
    rdpSpeed: RdpSpeed | null;
    terminalType: string | null;
    screen: Screen | null;
    columnSwitch: boolean | null;
    appearance: Appearance;
    udk: boolean | null;
    nrcs: Nrcs | null;
    answerback: string | null;
  };
}
export type Bell = 'none' | 'visual' | 'sound';
export type RdpSound = 'local' | 'server' | 'off';
export type RdpSpeed = 'lan' | 'broadband' | 'modem';
export type PasswordChange = { action: 'keep' } | { action: 'set'; value: string } | { action: 'clear' };
export interface SettingsInput {
  protocol: Protocol | null;
  port: number | null;
  username: string | null;
  password: PasswordChange;
  encoding: string | null;
  keymap: KeyMap | null;
  legacySsh: boolean | null;
  userKnownHosts?: boolean | null;
  /** Key file path; `null` inherits. */
  sshKey: string | null;
  sshCert?: string | null;
  kerberos?: boolean | null;
  kerberosRealm?: string | null;
  /** `host[:port]`, RDP only. */
  kerberosKdc?: string | null;
  kerberosName?: string | null;
  /** SSH only. */
  kerberosDelegate?: boolean | null;
  kerberosFallback?: boolean | null;
  /** A host id, `NO_JUMP`, or `null` to inherit. */
  jump: string | null;
  rdpBackend: RdpBackend | null;
  rdpClipboard: boolean | null;
  /** Seconds between keepalives, 0: off; `null` inherits. */
  keepalive?: number | null;
  autoReconnect?: boolean | null;
  connectTimeout?: number | null;
  sshCompression?: boolean | null;
  loginCommands?: string | null;
  /** SSH port forwarding, one `-L`/`-R`/`-D` rule per line. */
  sshForwards?: string | null;
  bell?: Bell | null;
  copyOnSelect?: boolean | null;
  rightClickPaste?: boolean | null;
  autoLog?: boolean | null;
  rdpSound?: RdpSound | null;
  rdpDrives?: boolean | null;
  rdpPrinters?: boolean | null;
  rdpSmartCards?: boolean | null;
  rdpSecurityKeys?: boolean | null;
  rdpWithoutNla?: boolean | null;
  rdpColors?: number | null;
  rdpSpeed?: RdpSpeed | null;
  terminalType: string | null;
  screen: Screen | null;
  columnSwitch: boolean | null;
  appearance: Appearance;
  udk: boolean | null;
  nrcs: Nrcs | null;
  answerback: string | null;
}
export interface NodeInput {
  version?: number;
  id: string | null;
  parent: string | null;
  folder: boolean;
  name: string;
  address: string | null;
  notes: string;
  settings: SettingsInput;
}

/** One forwarding rule of an open SSH session (`tunnels_list`). */
export interface Tunnel {
  session: number;
  rule: number;
  host: string;
  kind: 'local' | 'remote' | 'dynamic';
  listen: string;
  target: string | null;
  state: 'on' | 'off' | 'error';
  error: string | null;
}
/** A saved command (library of commands). */
export interface Snippet {
  id: string;
  name: string;
  /** Sent as typed; each new line becomes Enter. */
  text: string;
  /** Enter after the text. */
  enter: boolean;
  /** Only for this host or the hosts in this folder; missing or `null`: every host. */
  target?: string | null;
  /** Read and agreed to on this computer (saving it here does that). */
  approved: boolean;
  /** Of this version; `snippetApprove` takes it back. */
  digest: string;
  /** Of the file it was read from; `snippetSave` takes it back. */
  version: number;
}
/** What goes into an export file. `nodes`: ids of the picked hosts and folders, `null` all, `[]` none. */
export interface ExportPick {
  nodes: string[] | null; passwords: boolean; defaults: boolean; keymaps: boolean; snippets: boolean; program: boolean;
}
export type ImportSource = 'ssh-config' | 'mremoteng' | 'mugs' | 'putty' | 'rdcman';
/** `field`: the serde name in `model::Settings` ("appearance.<field>") or of a program setting.
 *  `null`: not set; both `null`: only that it changes (the password).
 *  `keymap`: a built-in's id, or `{ custom: name }`. */
export interface ImportChange { section: 'terminal' | 'rdp' | 'program'; field: string; from: unknown; to: unknown }
/** What an import file holds (`import::Preview`); passwords never, only whether a host has one. */
export interface ImportPreview {
  hash: string;
  rows: { depth: number; name: string; folder: boolean; address: string | null; protocol: Protocol | null; port: number | null;
    user: string | null; hasPassword: boolean; hasNotes: boolean; via: string | null;
    /** A host or folder of this name is here already. */
    exists: boolean }[];
  more: boolean;
  hosts: number;
  folders: number;
  skipped: { name: string; why: string }[];
  passwords: 'none' | 'read' | 'needPassword' | 'wrongPassword' | 'unsupported';
  /** Only an export file of Mugs, read with its password. */
  mugs: {
    keymaps: { name: string; exists: boolean }[];
    snippets: { name: string; exists: boolean; text: string; enter: boolean }[];
    defaults: boolean;
    /** What taking the file's defaults and program settings would change here. */
    changes: ImportChange[];
    /** The page's own settings (`prefs.ts`). */
    ui: Record<string, string>;
    /** The file holds program settings. */
    program: boolean;
    /** Come with the program settings; each must be allowed here again. */
    addons: { name: string; exists: boolean }[];
  } | null;
}

/** An addon, asked for by where it comes from; the commands stay in the backend. */
export type AddonFrom = { kind: 'builtin'; name: string } | { kind: 'github'; repo: string } | { kind: 'installed'; id: string };
export type Label = { pl: string; en: string };
/** Picked from `options`, or typed into a field that starts with `default`. */
export interface AddonParam { id: string; label: Label; options: string[] | null; default: string | null }
export type AddonOutput = 'text' | 'terminal' | null;
/** `row`: run on a row of the table, else on the view. */
export interface AddonAction { id: string; label: Label; row: boolean; output: AddonOutput; params: AddonParam[] }
export interface AddonViewDef { id: string; label: Label; meters: { id: string; label: Label }[]; columns: Label[]; actions: AddonAction[] }
export interface Addon {
  id: string; name: Label | null; source: string; verified: boolean; version: string | null; commit: string | null;
  state: 'ready' | 'needsApproval'; control: boolean; interval: number; views: AddonViewDef[];
}
/** What the user is asked to allow (`addon_install` takes only this, by `digest`). */
export interface AddonPreview {
  digest: string; name: Label; owner: string; source: string; verified: boolean; version: string; commit: string | null;
  sha256: string; unchanged: boolean; hasActions: boolean;
  /** `requires`: of a view's command (system to programs); `output`, `params`: of an action's. */
  commands: { label: Label | null; lines: string[]; requires: Record<string, string[]> | null; output: AddonOutput; params: AddonParam[] }[];
}
export interface AddonData {
  /** What the server lacks: programs, or the systems the view works on. */
  requires: string[] | null;
  /** The user may not read it. */
  denied: boolean;
  meters: { id: string; value: number; max: number; unit: '%' | 'B' }[];
  rows: { id: string; state: 'ok' | 'warn' | 'bad' | 'off' | null; cells: string[] }[];
  more: boolean;
}
export interface Addons { installed: Addon[]; builtin: { name: string; label: Label }[] }

/** A server folder in the file panel (`sftp::Listing`); `raw`/`path`: the server's bytes, base64. */
export interface SftpListing {
  path: string;
  shown: string;
  parent: string | null;
  entries: { raw: string; name: string; dir: boolean; link: boolean; size: number | null; modified: number | null }[];
  more: boolean;
}
/** A batch waiting for upload: the first name and how many (0: cancelled). */
export interface SftpPick { batch: number; name: string; count: number }
export interface SftpProgress { file: string; index: number; count: number; done: number; total: number | null;
  /** Upload of dragged files: send this entry's bytes now (`sftpChunk`). */
  want?: number }

/** Limits checked by the backend too (`model::notes`). */
export const MAX_NOTES = 16 * 1024;
export const MAX_SNIPPET_TEXT = 4096;

/** Windows' own client and what of this computer an RDP server gets, approved like port forwarding. */
/** A graphics card and the GStreamer plugin it needs for video in RDP (Linux only). */
export interface GraphicsCard { name: string; plugin: string; present: boolean; package: string; command: string | null }
export type RdpResource = 'rdp-client' | 'smart-cards' | 'drives' | 'printers' | 'vnc-account' | 'vnc-clipboard' | 'rdp-without-nla';
/** A folder of this computer the built-in RDP client shows the server as a drive. */
export interface RdpFolder { name: string; path: string; write: boolean }

/** `host` is the machine on the way (bastion or target) the problem is about. */
export type OpenError =
  /** Also the built-in RDP client's certificate (`keyType` "Certyfikat"). `keyType`: "ED25519", "RSA", "ECDSA"…;
   * `address`: `address:port` of this hop (IPv6 in brackets). */
  | { kind: 'unknownHostKey'; host: string; hostId: string; fingerprint: string; keyType: string; address: string;
    /** SSH: another entry with this address and port has a different key pinned. */
    otherKey: boolean }
  | { kind: 'hostKeyChanged'; host: string; fingerprint: string; line: number; userFile?: boolean }
  | { kind: 'authFailed'; host: string; hostId: string; triedPassword: boolean; note?: string | null }
  | { kind: 'keyPassphrase'; host: string; hostId: string; wrong: boolean }
  /** `address` (`address:port`): a VNC server, so the login goes unencrypted to a server nobody checked. */
  | { kind: 'needUser'; host: string; hostId: string; address?: string | null }
  /** `~/.ssh` has several keys and none is chosen: ask, `sshDefaultKeySet`, open again. */
  | { kind: 'chooseKey'; host: string; hostId: string; keys: string[] }
  /** Something the hosts file makes this computer do is not approved here: show it, then open
   *  again with `approve` = `digest`, or `'skip'` (this connect without it). `address` is empty
   *  for a terminal on this computer. */
  | { kind: 'confirmRun'; host: string; hostId: string; address: string; user?: string | null; via?: string[]; rules: string[]; commands: string | null;
      /** What keys and buttons of the key map type (already safe to show). */
      keys?: { on: string; text: string }[];
      /** Servers reached with old SSH algorithms. */
      legacy?: string[];
      keyFiles?: { server: string; path: string }[];
      certFiles?: { server: string; path: string }[];
      kerberos?: { server: string; realm: string | null; kdc: string | null; name: string | null; delegate: boolean; fallback: boolean }[];
      resources: RdpResource[]; folders?: RdpFolder[]; digest: string }
  | { kind: 'failed'; message: string }
  /** The connect was abandoned (`cancelOpen`, or the file was locked meanwhile). */
  | { kind: 'cancelled' };

/** Accepted host key fingerprints and one-time passwords, both by host id, gathered over retries.
 * Per host on purpose: a key accepted for a bastion must not cover the host behind it. */
export interface OpenOptions {
  trust: Record<string, string>;
  passwords: Record<string, string>;
  /** Passphrases of encrypted SSH key files, per host (this connect only). */
  passphrases?: Record<string, string>;
  /** User names typed for hosts without one (this connect only). */
  users?: Record<string, string>;
  /** The answer to `confirmRun`: its digest, or `'skip'`. */
  approve?: string;
  /** Terminal: columns/rows. RDP: physical pixels. */
  cols: number;
  rows: number;
  /** RDP: desktop scale factor in percent (HiDPI). */
  scale?: number;
  /** RDP, Windows' own client: the desktop takes every monitor (this tab only). */
  multimon?: boolean;
  /** Number of this connect, for `cancelOpen`. */
  attempt?: number;
  /** SSH: the server asks something at login; answered with `answerLogin`. */
  ask?: (q: LoginQuestion) => void;
}

/** A server's keyboard-interactive round. All its texts but `host` and `address` are the
 * server's: untrusted, shown as plain text only. */
export interface LoginQuestion {
  turn: number;
  host: string;
  /** `user@address:port` */
  address: string;
  name: string;
  instructions: string;
  prompts: { text: string; echo: boolean }[];
}

export interface Opened {
  id: number;
  /** SSH: the server's OpenSSH version, when it is older than 8.0. */
  oldOpenssh?: string | null;
  /** `local` / `serial`: a terminal on this computer. */
  /** `proxmox`: the console of a container, a terminal. */
  protocol: Protocol | 'local' | 'serial' | 'proxmox' | 'addon';
  keys: Resolved;
  look: LookValues;
  /** The server may program keys (DECUDK). */
  udk: boolean;
  nrcs: Nrcs | null;
  /** Sent when the server asks with ENQ. */
  answerback: string | null;
  legacySsh: boolean;
  via: string[];
  /** RDP desktop size in pixels. */
  width: number | null;
  height: number | null;
  /** RDP in the system client's own window (mstsc): nothing is drawn in the tab. */
  external: boolean;
  /** Built-in RDP: the speed mode connected with. */
  rdpSpeed: RdpSpeed | null;
  /** RDP: the scaling remembered on this computer (`null`: fit the window). */
  rdpScaling: Exclude<RdpScaling, 'fit'> | null;
  /** Windows' own client drawn in the tab: its handle for `rdpEmbedPlace`. */
  embed: number | null;
  /** Terminal type the server was told (`null` for RDP). */
  terminalType: string | null;
  /** Fixed terminal size; `null`: follow the window. */
  screen: { cols: number; rows: number; mode: 'fixed' | 'maximised' | 'locked' } | null;
  /** The server may switch 80/132 columns (DECCOLM). */
  columnSwitch: boolean;
  /** Terminals: connect again after a dropped connection. */
  autoReconnect?: boolean;
  /** SSH: typed once the session is open. */
  loginCommands?: string | null;
  bell?: Bell;
  copyOnSelect?: boolean;
  rightClickPaste?: boolean;
  /** Save the output to the log folder from the start. */
  autoLog?: boolean;
  /** RDP with this computer's drives (Windows' own client) or shared folders (built-in) on the server. */
  drives?: boolean;
  /** Hosts whose server checked and accepted the password: only their typed password may be saved. */
  passwordUsed: string[];
  /** When the session started (Unix seconds), for notes about it. */
  connectedAt: number;
  /** SSH: until when the certificate the target accepted is valid (Unix seconds). */
  certValidUntil: number | null;
}

/** What a desktop's own window is told about its session. */
export interface RdpWindowInfo {
  id: number; title: string; host: string; rdp: RdpRemap[]; rdpSpeed: RdpSpeed | null;
  rdpScaling: Exclude<RdpScaling, 'fit'> | null; filesClipboard: boolean;
  /** The host's folders are shared with the server. */
  drives: boolean; maxFileGb: number; maxTotalGb: number;
  /** A monitor's window of a desktop over several: where its part begins, and the whole size. */
  monitor?: { x: number; y: number; deskWidth: number; deskHeight: number };
}

/** A note about a connection to a host (times in Unix seconds). */
export interface ConnectionNote { id: string; text: string; at: number; connectedAt: number | null }
export interface CertStatus { path: string; validUntil: number | null; state: 'ok' | 'expired' | 'notYet' | 'mismatch' | 'unreadable' }

/** Events about the vault file (from `crates/app/src/file.rs`). */
export type FileEvent =
  | { kind: 'reloaded'; savedBy: string; savedAt: number }
  | { kind: 'conflict' }
  | { kind: 'locked'; reason: string }
  | { kind: 'unreadable' }
  /** The file is now sealed with another password: changes paused until unlocked with it. */
  | { kind: 'foreign' }
  /** Another (newer) program version wrote the file: changes paused, nothing overwritten. */
  | { kind: 'otherVersion' }
  /** Copies on this computer are still sealed with a password replaced elsewhere. */
  | { kind: 'oldCopies'; count: number }
  /** The window is closing with sessions open: ask, then `appQuit`. */
  | { kind: 'quitAsked'; sessions: number }
  /** Files dropped on the window at `x`, `y` (CSS pixels). */
  | { kind: 'dropped'; token: number; x: number; y: number };

export interface VersionView { savedBy: string; savedAt: number; hosts: number }
/** Two versions of the file, neither continuing the other: the user keeps one. Names only. */
export interface ConflictView {
  /** The folder holds an older copy of this device's version (restored or rolled back). */
  older: boolean;
  /** The other version was saved earlier than this one. */
  olderDate: boolean;
  /** A sync client's conflict copy, by file name (otherwise: the file itself). */
  copy: string | null;
  ours: VersionView;
  theirs: VersionView;
  /** Both versions' ids, handed back with the pick. */
  seen: string;
  /** Every differing host, each picked on its own. */
  hosts: HostConflict[];
  /** What is not a host (picked as one), by name, and how the default settings differ. */
  rest: string[];
  restChanges: ImportChange[];
  /** The folders whose settings differ (part of the rest, picked with it). */
  folders: HostConflict[];
  more: boolean;
}
/** A host's path in each version (`null`: not there). Passwords: only whether one is set. */
export interface HostConflict { id: string; ours: string | null; theirs: string | null; changes: ImportChange[] }
export type Side = 'ours' | 'theirs';
export type Keep = Side | { each: { hosts: Record<string, Side>; rest: Side | null } };
export interface FileSettings {
  vaultPath: string; local: boolean; autoLockMinutes: number;
  /** This computer: session logs, files from servers, asking before closing. */
  logFolder: string | null; downloadFolder: string | null; confirmQuit: boolean;
  /** Asks GitHub once a day whether there is a newer version. */
  updateCheck: boolean;
  /** Files copied in RDP: straight to the clipboard (else asks where to save); size limits in whole GB. */
  rdpFilesClipboard: boolean; rdpMaxFileGb: number; rdpMaxTotalGb: number;
  /** The previous version's data folder, while it is there (still opens with its old password). */
  oldFolder: string | null;
  hostCheckMinutes: number;
}

/** What the tab asks about a security key wanted by a program on the RDP server. */
export type KeyPrompt = {
  /** Goes back with the answer. */
  turn: number;
  /** Registers the key; else signs in with it. */
  register: boolean;
  site: string;
  server: string;
  /** The account being registered. */
  account: string | null;
} & (
  | { step: 'insert' | 'several' | 'confirm' | 'touch' | 'system' }
  | { step: 'pin'; left: number | null; wrong: boolean }
  | { step: 'account'; names: string[] }
  | { step: 'failed'; message: string }
);
export type KeyReply = 'confirm' | 'cancel' | { pin: string } | { account: number };

export type RdpCombo = 'ctrlAltDel' | 'win' | 'altTab' | 'ctrlEsc' | 'printScreen';
export type RdpScaling = 'fit' | '1:1' | '2x' | '3x';
/** `.rdp` files imported as new hosts; `failed`: those that were not, and why. */
export interface RdpImported { added: string[]; failed: { file: string; reason: string }[] }

/** RDP input, in the JSON shape of `rdp_proto::Input`. */
export type RdpInput =
  | { MouseMove: { x: number; y: number } }
  | { MouseButton: { button: number; down: boolean } }
  | { Wheel: { units: number; horizontal: boolean } }
  | { Key: { scancode: number; down: boolean } }
  | { Locks: { caps: boolean; num: boolean; scroll: boolean } }
  | 'ReleaseAll';

const inTauri = '__TAURI_INTERNALS__' in window;
/** Linux: the backend takes files dragged from outside; elsewhere the page does. */
export const nativeDrop = inTauri && navigator.platform.startsWith('Linux');

/** Raw channel messages arrive as ArrayBuffer (or a number array, depending on transport). */
function bytes(message: ArrayBuffer | number[]): Uint8Array {
  return message instanceof ArrayBuffer ? new Uint8Array(message) : Uint8Array.from(message);
}

async function call<T>(cmd: string, args?: Record<string, unknown> | Uint8Array, options?: { headers: Record<string, string> }): Promise<T> {
  if (inTauri) return invoke<T>(cmd, args, options);
  // Dev-only stand-in so the UI can be worked on in a plain browser.
  if (import.meta.env.DEV) return (await import('./mock')).mockInvoke(cmd, args, options) as T;
  throw new Error('Brak backendu Tauri.');
}

export interface WindowChrome { custom: boolean; os: 'windows' | 'macos' | 'linux'; systemTitlebar: boolean }

/** What the program was started with (`mugs name`, `ssh://`, `rdp://`). */
export type LaunchRequest =
  | { kind: 'name'; text: string }
  | { kind: 'link'; protocol: 'ssh' | 'rdp'; user: string | null; host: string; port: number | null };

export const api = {
  version: () => call<string>('app_version'),
  /** The text for "Copy diagnostics": version, system and error codes only. */
  diagnostics: () => call<string>('diagnostics_report'),
  isFullscreen: () => (inTauri ? getCurrentWindow().isFullscreen() : call<boolean>('window_is_fullscreen')),
  setFullscreen: (on: boolean) => (inTauri ? getCurrentWindow().setFullscreen(on) : call<void>('window_set_fullscreen', { on })),
  /** Who draws the title bar; `systemTitlebar` is the saved choice (Linux, from the next start). */
  windowChrome: () => call<WindowChrome>('window_chrome'),
  setSystemTitlebar: (on: boolean) => call<void>('set_system_titlebar', { on }),
  minimizeWindow: () => (inTauri ? getCurrentWindow().minimize() : call<void>('window_minimize')),
  toggleMaximizeWindow: () => (inTauri ? getCurrentWindow().toggleMaximize() : call<void>('window_toggle_maximize')),
  /** As the system's X: the backend still asks about open sessions. */
  closeWindow: () => (inTauri ? getCurrentWindow().close() : call<void>('window_close')),
  isMaximized: () => (inTauri ? getCurrentWindow().isMaximized() : call<boolean>('window_is_maximized')),
  /** The backend says this window (no other) was minimized or restored. */
  onMinimized: (on: (minimized: boolean) => void) => {
    if (inTauri) invoke('minimized_events', { events: new Channel<boolean>(on) }).catch((e) => console.error(e));
  },
  status: () => call<Status>('vault_status'),
  create: (password: string) => call<void>('vault_create', { password }),
  /** `acceptOld`: open even a file sealed with a password this device knows was replaced. */
  unlock: (password: string, acceptOld = false) => call<void>('vault_unlock', { password, acceptOld }),
  /** After a failed unlock: copies on this device that open with this password (main file damaged). */
  vaultCopies: (password: string) => call<CopyView[]>('vault_copies', { password }),
  /** Makes that copy the main file again (the damaged one is kept aside) and unlocks. */
  restoreCopy: (password: string, which: string, acceptOld = false) => call<void>('vault_restore', { password, which, acceptOld }),
  /** Earlier versions of the open file, newest first (Ustawienia). */
  vaultBackups: () => call<BackupView[]>('vault_backups'),
  restoreBackup: (password: string, which: BackupView['which'], seen: string) => call<void>('vault_restore_backup', { password, which, seen }),
  /** Keys added for this vault file (also while locked). */
  yubikeyList: () => call<YubiKeyView[]>('yubikey_list'),
  /** Server keys this program remembers (needs the file unlocked). */
  knownKeys: () => call<KnownKey[]>('known_keys_list'),
  /** Removes one, if that line still shows `host` and `fingerprint`. */
  removeKnownKey: (k: KnownKey) =>
    call<void>('known_keys_remove', { kind: k.kind, line: k.line, host: k.host, fingerprint: k.fingerprint }),
  /** Adds the connected YubiKey (file unlocked, the master password checked before the user
   *  touches the key). Returns its serial. */
  yubikeyAdd: (password: string) => call<number>('yubikey_add', { password }),
  yubikeyRemove: (serial: number) => call<void>('yubikey_remove', { serial }),
  unlockYubikey: (acceptOld = false) => call<void>('vault_unlock_yubikey', { acceptOld }),
  lock: () => call<void>('vault_lock'),
  tree: () => call<TreeNode[]>('tree'),
  proxmoxSettings: (host: string) => call<ProxmoxSettings>('proxmox_settings', { host }),
  /** Every field at once. */
  proxmoxSave: (s: { host: string; version: number; url: string | null; token: PasswordChange; proxmoxHost: string | null; vm: number | null }) =>
    call<void>('proxmox_settings_save', s),
  proxmoxVms: (host: string, answers: ProxmoxAnswers) => call<ProxmoxVm[]>('proxmox_vms', { host, ...answers }),
  proxmoxAddresses: (host: string, vm: number, answers: ProxmoxAnswers) => call<ProxmoxAddresses>('proxmox_addresses', { host, vm, ...answers }),
  /** `false`: the system window was answered with no. */
  proxmoxPower: (host: string, vm: number, action: ProxmoxAction, answers: ProxmoxAnswers) =>
    call<boolean>('proxmox_power', { host, vm, action, ...answers }),
  details: (id: string) => call<Details>('node_details', { id }),
  /** One group's defaults (`own`; never a protocol, port, user or password). */
  defaults: (group: Group) => call<Details>('defaults_get', { group }),
  inheritedForNew: (parent: string | null) => call<Inherits>('inherited_for_new', { parent }),
  save: (input: NodeInput) => call<string>('node_save', { input }),
  /** Refuses protocol, port, user name and password (`SaveError` at their field). */
  saveDefaults: (group: Group, settings: SettingsInput, version?: number) => call<void>('defaults_save', { group, settings, version: version ?? null }),
  /** Only the RDP defaults' client (the first-start question on Windows). */
  setDefaultRdpBackend: (backend: RdpBackend) => call<void>('defaults_set_rdp_backend', { backend }),
  /** "Zapisz w hoście": only after the login worked, for the host that was asked (`hostId`).
   *  `null` leaves that field as it is (a password is never cleared here). */
  saveLogin: (id: string, username: string | null, password: string | null) =>
    call<void>('node_save_login', { id, username, password: password === null ? null : { action: 'set', value: password } }),
  remove: (id: string) => call<void>('node_delete', { id }),
  /** Into `parent` (`null` = top level), before the sibling `before` (`null` = at the end). */
  move: (id: string, parent: string | null, before: string | null = null) => call<void>('node_move', { id, parent, before }),
  /** Sorts a folder's contents (`null` = the top level), with subfolders when `recursive`. */
  sort: (parent: string | null, by: SortBy, recursive: boolean) => call<void>('node_sort', { parent, by, recursive }),
  /** Copies a host or folder (passwords stay in the backend); returns the copy's id. */
  duplicate: (id: string) => call<string>('node_duplicate', { id }),
  /** Monospace fonts installed on this computer (Nerd Fonts first). */
  systemFonts: () => call<string[]>('system_fonts'),
  /** The files of an installed font that `fontFaceData` hands over (for fonts the WebView cannot see). */
  fontFaces: (family: string) => call<{ n: number; weight: number; italic: boolean }[]>('font_faces', { family }),
  fontFaceData: (family: string, n: number) => call<ArrayBuffer>('font_face_data', { family, n }),
  /** Opens the system's file dialog in ~/.ssh; `null`: cancelled. */
  pickSshKey: () => call<string | null>('pick_ssh_key'),
  pickSshCert: () => call<string | null>('pick_ssh_cert'),
  /** `null`: nothing to show (none, or its path is not approved here). */
  sshCertStatus: (host: string) => call<CertStatus | null>('ssh_cert_status', { host }),
  hostCaAdd: (pattern: string, key: string) => call<void>('host_ca_add', { pattern, key }),
  /** Newest first. */
  connectionNotes: (host: string) => call<ConnectionNote[]>('connection_notes_get', { host }),
  connectionNoteAdd: (host: string, text: string, connectedAt: number | null) => call<string>('connection_note_add', { host, text, connectedAt }),
  connectionNoteDelete: (host: string, id: string) => call<void>('connection_note_delete', { host, id }),

  /** This computer's default key; `chosen` `null`: not chosen, `''`: none. */
  sshDefaultKey: () => call<{ keys: string[]; chosen: string | null }>('settings_ssh_default_key'),
  sshDefaultKeySet: (choice: string | null) => call<void>('settings_ssh_default_key_set', { choice }),

  /** Rejects with an {@link OpenError}. */
  openSession(host: string, o: OpenOptions, onData: (b: Uint8Array) => void, onClosed: (reason: string) => void) {
    // Outside Tauri (dev mock) a plain object stands in for a Channel.
    const channel = <T,>(f: (m: T) => void) => (inTauri ? new Channel<T>(f) : { onmessage: f });
    const output = channel<ArrayBuffer | number[]>((m) => onData(bytes(m)));
    const closed = channel<string>(onClosed);
    // A terminal of an add-on's action: run once, never again by itself.
    if (isAddonHost(host)) {
      return openOnce(host, (r) => call<Opened>('addon_terminal', {
        session: r.session, id: r.id, view: r.view, action: r.action, row: r.row, params: r.params,
        approve: o.approve ?? null, cols: o.cols, rows: o.rows, output, closed,
      }), t('addons.once'));
    }
    const console = consoleTarget(host);
    // No questions here: the Proxmox window listed the machines first, which approved the
    // address and pinned the certificate.
    if (console) {
      return call<Opened>('proxmox_console', {
        host: console.host, vm: console.vm, cols: o.cols, rows: o.rows, attempt: o.attempt ?? null, output, closed,
      // Over the pinned TLS of the server: said as `proxmox`, so no "unencrypted VNC" warning.
      }).then((s): Opened => ({ ...s, protocol: 'proxmox' }), (e: ProxmoxError) => {
        if (e?.kind === 'approve' || e?.kind === 'unknownCert') throw { kind: 'failed', message: t('main.proxmox.unconfirmed') };
        if (e?.kind === 'changedCert') throw { kind: 'failed', message: t('main.proxmox.changed', { server: e.server, hex: e.hex }) };
        throw e;
      });
    }
    const local = localTarget(host);
    if (local) return call<Opened>('session_open_local', { target: local, approve: o.approve ?? null, cols: o.cols, rows: o.rows, output, closed });
    return call<Opened>('session_open', {
      host, ...o, ask: channel<LoginQuestion>(o.ask ?? (() => {})), passphrases: o.passphrases ?? {}, users: o.users ?? {}, approve: o.approve ?? null, scale: o.scale ?? null, attempt: o.attempt ?? null,
      output, closed,
    });
  },
  serialPorts: () => call<string[]>('serial_ports'),
  /** The next request from outside (`mugs name`, a link), taken off the queue; `null`: none. */
  launchNext: () => call<LaunchRequest | null>('launch_next'),
  /** A signal that a new request waits. */
  launchWatch(onSignal: () => void) {
    const onRequest = inTauri ? new Channel<null>(onSignal) : { onmessage: onSignal };
    return call<void>('launch_watch', { onRequest });
  },
  /** A host typed into the quick connect field (kept in memory only): the id to connect to. */
  quickHost: (protocol: 'ssh' | 'telnet' | 'rdp', user: string | null, address: string, port: number | null) =>
    call<string>('quick_host', { protocol, user, address, port }),
  /** Abandons a connect in progress: its sockets close, `openSession` rejects with `cancelled`. */
  cancelOpen: (attempt: number) => call<void>('session_cancel', { attempt }),
  answerLogin: (turn: number, answers: string[]) => call<void>('session_answer', { turn, answers }),
  write: (id: number, data: string) => {
    // A line entered, however it was (typed, saved command, broadcast): the file panel
    // may have a new folder to follow.
    if (data.includes('\r')) window.dispatchEvent(new CustomEvent('mugs-entered', { detail: id }));
    // Refused (the session ended, the file is locked): the keys are dropped.
    return call<void>('session_write', { id, data }).catch(() => {});
  },
  /** What the server would read instead of `text` (the session's encoding), or null when as shown. */
  asSent: (id: number, text: string) => call<string | null>('session_as_sent', { id, text }),
  /** Text the user was shown (saved command, key map): written only if the session's
   *  encoding sends it exactly so, else rejects with the reason. */
  sendShown: (id: number, text: string) => {
    if (text.includes('\r')) window.dispatchEvent(new CustomEvent('mugs-entered', { detail: id }));
    return call<void>('session_send_shown', { id, text });
  },
  /** The OS clipboard text (WKWebView does not let the page read it); rejects when there is none. */
  clipboardText: () => call<string>('clipboard_text'),
  /** Puts text on the OS clipboard (the page's own write is refused in WKWebView without a fresh gesture). */
  clipboardSet: (text: string) => call<void>('clipboard_set', { text }),
  /** Flashes the taskbar entry when the window is not in front (bell, quiet session). */
  attention: () => call<void>('window_attention'),
  /** A system notification when the window is not in front. */
  notify: (title: string, body: string) => call<void>('window_notify', { title, body }),
  notifyTest: () => call<void>('window_notify_test'),
  resize: (id: number, cols: number, rows: number, scale?: number) =>
    call<void>('session_resize', { id, cols, rows, scale: scale ?? null }),
  ack: (id: number, bytes: number) => call<void>('session_ack', { id, bytes }),
  closeSession: (id: number) => call<void>('session_close', { id }),
  /** Start saving the output to a file the user picks (its path; `null`: cancelled) or stop.
   *  `onStopped(why)`: logging stopped by itself (the 1 GiB limit, the file failed). */
  sessionLog: (id: number, on: boolean, onStopped: (why: string) => void) =>
    call<string | null>('session_log', { id, on, stopped: inTauri ? new Channel<string>(onStopped) : { onmessage: onStopped } }),
  sessionLook: (host: string) => call<LookValues>('session_look', { host }),
  keymaps: () => call<Keymaps>('keymaps_get'),
  keymapSave: (map: Omit<KeyMapDef, 'id'> & { id: string | null }) => call<string>('keymap_save', { map }),
  keymapDelete: (id: string) => call<void>('keymap_delete', { id }),
  importPick: (source: ImportSource) => call<string | null>('import_pick', { source }),
  /** `picked`: the file chosen in `importPick` (the page never names a path); else ~/.ssh/config. */
  importPreview: (source: ImportSource, picked: boolean, password: string | null) =>
    call<ImportPreview>('import_preview', { source, picked, password }),
  /** Exactly one of `folder` (name of a new top-level folder) and `parent` (id of an existing folder).
   * `selected`: indices into the preview's `rows` of the hosts to import (folders follow their picked hosts;
   * a bastion left out leaves its hosts without one); `null` imports the whole file, rows past the preview too.
   * An export file may have neither (the top level). `take`: what of an export file replaces what is here.
   * Returns the folder's id (`parent` itself when given), `null` for the top level. */
  importApply: (a: { source: ImportSource; picked: boolean; password: string | null; hash: string; withPasswords: boolean;
    folder: string | null; parent: string | null; selected: number[] | null;
    take?: { defaults: boolean; program: boolean; snippets: boolean } }) =>
    call<string | null>('import_apply', a),
  /** Writes an export file where the user picks; `false`: cancelled. `current`: the master password. */
  exportSave: (current: string, password: string, ui: Record<string, string>, pick: ExportPick) =>
    call<boolean>('export_save', { current, password, ui, pick }),
  sftpList: (id: number, path: string | null, child: string | null = null) =>
    call<SftpListing>('sftp_list', { id, path, child }),
  /** Where a download goes, asked (if not set) when it is queued; `null`: cancelled. */
  /** The folder of the terminal's shell, read on the server (Linux); `null`: it cannot say. */
  sftpCwd: (id: number) => call<string | null>('sftp_cwd', { id }),
  /** `dir`, `from`, `name`: the server's bytes (base64); `name` of mkdir and `to`: as typed. */
  sftpMkdir: (id: number, dir: string, name: string) => call<null>('sftp_mkdir', { id, dir, name }),
  sftpRename: (id: number, dir: string, from: string, to: string) => call<null>('sftp_rename', { id, dir, from, to }),
  /** A folder only when empty. */
  sftpRemove: (id: number, dir: string, name: string) => call<null>('sftp_remove', { id, dir, name }),
  sftpPickDownload: (id: number) => call<number | null>('sftp_pick_download', { id }),
  sftpDownload: (id: number, batch: number, dir: string, names: string[], onProgress: (p: SftpProgress) => void) => {
    const progress = inTauri ? new Channel<SftpProgress>(onProgress) : { onmessage: onProgress };
    return call<{ saved: number; folder: string; skipped: string[] }>('sftp_download', { id, batch, dir, names, progress });
  },
  sftpPickUpload: (id: number) => call<SftpPick>('sftp_pick_upload', { id }),
  sftpTakeDrop: (id: number, token: number) => call<SftpPick>('sftp_take_drop', { id, token }),
  /** Files and folders dragged into the page, as an upload batch. */
  sftpOffer: (id: number, entries: Offered[]) => call<SftpPick>('sftp_offer', { id, entries }),
  sftpChunk: (id: number, batch: number, item: number, offset: number, data: Uint8Array) =>
    call<void>('sftp_chunk', data, { headers: { 'mugs-id': String(id), 'mugs-batch': String(batch), 'mugs-item': String(item), 'mugs-offset': String(offset) } }),
  sftpForget: (id: number, batch: number) => call<void>('sftp_forget', { id, batch }),
  sftpUpload: (id: number, dir: string, batch: number, replace: boolean, onProgress: (p: SftpProgress) => void) => {
    const progress = inTauri ? new Channel<SftpProgress>(onProgress) : { onmessage: onProgress };
    return call<{ sent: number; exists: string[]; total: number }>('sftp_upload', { id, dir, batch, replace, progress });
  },
  sftpCancel: (id: number) => call<void>('sftp_cancel', { id }),
  tunnelsList: () => call<Tunnel[]>('tunnels_list'),
  tunnelSet: (session: number, rule: number, on: boolean) => call<void>('tunnel_set', { session, rule, on }),
  addons: () => call<Addons>('addons_list'),
  addonPreview: (from: AddonFrom) => call<AddonPreview>('addon_preview', { from }),
  addonInstall: (digest: string, control: boolean) => call<Addon>('addon_install', { digest, control }),
  addonRemove: (id: string) => call<void>('addon_remove', { id }),
  addonView: (session: number, id: string, view: string) => call<AddonData>('addon_view', { session, id, view }),
  /** The action's text, if its output is text. */
  addonAction: (session: number, id: string, view: string, action: string, row: string | null, params: string[]) =>
    call<string | null>('addon_action', { session, id, view, action, row, params }),
  snippets: () => call<Snippet[]>('snippets_get'),
  snippetSave: (snippet: Omit<Snippet, 'id' | 'approved' | 'digest' | 'version'> & { id: string | null; version?: number }) => call<string>('snippet_save', { snippet }),
  snippetApprove: (id: string, digest: string) => call<void>('snippet_approve', { id, digest }),
  snippetDelete: (id: string) => call<void>('snippet_delete', { id }),
  rdpCombo: (id: number, combo: RdpCombo) => call<void>('rdp_combo', { id, combo }),
  /** The session connects again; the host's saved mode stays. */
  rdpQuality: (id: number, speed: RdpSpeed) => call<void>('rdp_quality', { id, speed }),
  // Kept in this computer's settings, saved at once; removing or narrowing one ends the sessions that have it.
  rdpFolders: (host: string) => call<RdpFolder[]>('rdp_folders', { host }),
  /** The system's folder dialog (opened by the backend); cancelled: the list as it was. */
  rdpFolderAdd: (host: string, write: boolean) => call<RdpFolder[]>('rdp_folder_add', { host, write }),
  rdpFolderSet: (host: string, index: number, write: boolean) => call<RdpFolder[]>('rdp_folder_set', { host, index, write }),
  rdpFolderRemove: (host: string, index: number) => call<RdpFolder[]>('rdp_folder_remove', { host, index }),
  rdpScaling: (host: string, mode: RdpScaling) => call<void>('settings_rdp_scaling', { host, mode }),
  /** `null`: no file was chosen. */
  rdpImport: (parent: string | null) => call<RdpImported | null>('rdp_import', { parent }),
  rdpInput: (id: number, input: RdpInput[]) => call<void>('rdp_input', { id, input }).catch(() => {}),
  vncInput: (id: number, input: VncInput[]) => call<void>('vnc_input', { id, input }).catch(() => {}),
  /** Offer the local clipboard to the RDP or VNC server (on focus). */
  rdpClipboardSync: (id: number) => call<void>('rdp_clipboard_sync', { id }),
  /** The user's answer to the question about a security key (`turn` of its prompt). */
  rdpSecurityKey: (id: number, turn: number, reply: KeyReply) => call<void>('rdp_security_key', { id, turn, reply }),
  /** Downloads the files the server copied and puts them on this computer's clipboard; returns how many. */
  rdpClipFiles: (id: number) => call<number>('rdp_clip_files', { id }),
  setRdpFiles: (clipboard: boolean, maxFileGb: number, maxTotalGb: number) => call<void>('settings_rdp_files', { clipboard, maxFileGb, maxTotalGb }),
  /** Saves the files the server copied into a folder the user picks; `null`: cancelled. */
  rdpSaveFiles: (id: number) => call<{ count: number; folder: string } | null>('rdp_save_files', { id }),
  /** The built-in client's desktop in a window of its own (brought to the front if it has one). */
  rdpWindowOpen: (id: number) => call<void>('rdp_window_open', { id }),
  rdpWindowClose: (id: number) => call<void>('rdp_window_close', { id }),
  /** Whether this computer has several monitors. */
  rdpMonitors: () => call<boolean>('rdp_monitors'),
  /** The desktop over every monitor, a full screen window on each (`rdpWindowClose` ends it). */
  rdpMonitorsOpen: (id: number) => call<void>('rdp_monitors_open', { id }),
  /** Called by that window: the session's picture comes to `onData` from now on. */
  rdpWindowAttach(onData: (b: Uint8Array) => void) {
    const receive = (m: ArrayBuffer | number[]) => onData(bytes(m));
    return call<RdpWindowInfo>('rdp_window_attach', { output: inTauri ? new Channel<ArrayBuffer | number[]>(receive) : { onmessage: receive } });
  },
  /** Called by that window: how its host's desktop is scaled, remembered on this computer. */
  rdpWindowScaling: (mode: RdpScaling) => call<void>('rdp_window_scaling', { mode }),
  /** The tab's mute, for its window. */
  rdpMuted: (id: number, muted: boolean) => call<void>('rdp_muted', { id, muted }),
  /** The RDP session with keyboard focus gets Win, Alt+Tab etc. (Windows); `null` = none. */
  rdpKeygrab: (id: number | null) => call<void>('rdp_keygrab', { id }),
  rdpVisible: (id: number, visible: boolean) => call<void>('rdp_visible', { id, visible }),
  rdpGraphicsCards: () => call<GraphicsCard[]>('rdp_graphics_cards'),
  /** Windows' own client in the tab: show it at `rect` (physical px [x, y, w, h]) or hide it
   *  (`null`); `desktop` = [width, height, scale %] asks the server for that size. */
  rdpEmbedPlace: (handle: number, rect: number[] | null, desktop: number[] | null, focus = false) =>
    call<void>('rdp_embed_place', { handle, rect, desktop, focus }),

  /** Subscribes to vault file events (once per webview; kept across lock and unlock). */
  fileEvents(onEvent: (e: FileEvent) => void) {
    const events = inTauri ? new Channel<FileEvent>(onEvent) : { onmessage: onEvent };
    return call<void>('vault_events', { events });
  },
  activity: () => call<void>('vault_activity'),
  conflict: () => call<ConflictView | null>('vault_conflict'),
  resolve: (keep: Keep, seen: string) => call<void>('vault_resolve', { keep, seen }),
  fileSettings: () => call<FileSettings>('settings_get'),
  setAutoLock: (minutes: number) => call<void>('settings_auto_lock', { minutes }),
  /** Picks (or with `clear` forgets) a folder of this computer; returns what is set now. */
  settingsFolder: (kind: 'log' | 'download', clear: boolean) => call<string | null>('settings_folder', { kind, clear }),
  setConfirmQuit: (on: boolean) => call<void>('settings_confirm_quit', { on }),
  setUpdateCheck: (on: boolean) => call<void>('settings_update_check', { on }),
  /** Minutes between host status checks (0 = off, 1, 5, 15). */
  setHostCheck: (minutes: number) => call<void>('settings_host_check', { minutes }),
  /** Reachable or not by host id (no entry: unknown); `null`: the checks are off or locked. */
  hostStatus: () => call<Record<string, boolean> | null>('host_status'),
  /** The newer version's number; `null`: none, no network, or the check is off. */
  updateCheck: () => call<string | null>('update_check'),
  /** The release page in the browser. */
  updateOpen: () => call<void>('update_open'),
  appQuit: () => call<void>('app_quit'),
  /** "Zapis sesji: zawsze": into the log folder as `<name>.log`; returns the file. */
  sessionLogAuto: (id: number, name: string, onStopped: (why: string) => void) =>
    call<string>('session_log_auto', { id, name, stopped: inTauri ? new Channel<string>(onStopped) : { onmessage: onStopped } }),
  /** Folder picker (or back to the app's own folder); false = cancelled. */
  moveVault: (local: boolean) => call<boolean>('vault_move', { local }),
  /** File picker; locks first. false = cancelled. */
  openOtherVault: () => call<boolean>('vault_open_other'),
  /** Forgotten password: switches to a new, empty file; returns where the old one stays. */
  startOver: () => call<string>('vault_start_over'),
  /** Before the file is made: where (`local`: the app's folder, else a folder picked). */
  newLocation: (local: boolean) => call<boolean>('vault_new_location', { local }),
  removeOldFolder: () => call<void>('old_data_remove'),
  changePassword: (current: string, next: string) =>
    call<PasswordChanged>('vault_change_password', { current, new: next }),
  /** A new password without the old one: the user touches a YubiKey added for the current
   *  password. Added YubiKeys are dropped (add them again). */
  changePasswordYubikey: (next: string) => call<PasswordChanged>('vault_change_password_yubikey', { new: next }),
  /** Removes the copies the last password change reported as `stale`. */
  deleteStaleBackups: () => call<void>('vault_delete_stale_backups'),
  /** A web address in the system's browser (http and https only). */
  linkOpen: (url: string) => call<void>('link_open', { url }),
  /** The language of the backend's messages (and of the RDP process started after this). */
  setLanguage: (lang: 'pl' | 'en') => call<void>('set_language', { lang }),
};

/** Starts of the backend's refusal to open a file sealed with a replaced password, in each language. */
const OLD_PASSWORD_ERRORS = [
  'Ten plik jest zaszyfrowany hasłem, które na tym komputerze zastąpiono',
  'This file is encrypted with a password that this computer has since replaced',
];
/** The backend refused a file sealed with a replaced password (whatever the language). */
export const isOldPassword = (error: string) => OLD_PASSWORD_ERRORS.some((p) => error.startsWith(p));

export const AUTO_LOCK_CHOICES = rows<number, [number, string]>([
  [0, 'common.autoLock.0'], [5, 'common.autoLock.5'], [15, 'common.autoLock.15'], [30, 'common.autoLock.30'], [60, 'common.autoLock.60'],
]);

export const when = (secs: number) =>
  secs ? new Date(secs * 1000).toLocaleString(locale(), { dateStyle: 'short', timeStyle: 'short' }) : t('common.unknownDate');

export const PROTOCOLS: Record<Protocol, { label: string; port: number }> = {
  ssh: { label: 'SSH', port: 22 },
  telnet: { label: 'Telnet', port: 23 },
  rdp: { label: 'RDP', port: 3389 },
  vnc: { label: 'VNC', port: 5900 },
};

export const KEYMAPS = labels<BuiltInKeyMap>({
  'standard': 'common.keymap.standard',
  'backspace-ctrl-h': 'common.keymap.backspace-ctrl-h',
  'vt100': 'common.keymap.vt100',
  'vt220': 'common.keymap.vt220',
  'vt320': 'common.keymap.vt320',
  'aixterm': 'common.keymap.aixterm',
  'sco': 'common.keymap.sco',
});
export const TEMPLATES = labels<Template>({
  xterm: 'common.template.xterm', vt100: 'common.template.vt100', vt220: 'common.template.vt220',
  vt320: 'common.template.vt320', aixterm: 'common.template.aixterm', sco: 'common.template.sco',
});
/** `<select>` value of a key map and back. */
export const keymapValue = (k: KeyMap) => (typeof k === 'string' ? k : `custom:${k.custom}`);
export const keymapFrom = (v: string): KeyMap | null =>
  !v ? null : v.startsWith('custom:') ? { custom: v.slice(7) } : (v as BuiltInKeyMap);
export function keymapName(k: KeyMap, maps: KeyMapDef[]): string {
  return typeof k === 'string' ? KEYMAPS[k] : (maps.find((m) => m.id === k.custom)?.name ?? t('common.deletedMap'));
}
export const NRCS = labels<Nrcs>({
  'british': 'common.nrcs.british',
  'dutch': 'common.nrcs.dutch',
  'finnish': 'common.nrcs.finnish',
  'french': 'common.nrcs.french',
  'french-canadian': 'common.nrcs.french-canadian',
  'german': 'common.nrcs.german',
  'italian': 'common.nrcs.italian',
  'norwegian-danish': 'common.nrcs.norwegian-danish',
  'spanish': 'common.nrcs.spanish',
  'swedish': 'common.nrcs.swedish',
  'swiss': 'common.nrcs.swiss',
});
export const CURSOR_STYLES = labels<CursorStyle>({ block: 'common.cursor.block', underline: 'common.cursor.underline', bar: 'common.cursor.bar' });

export const BELLS = labels<Bell>({ none: 'host.bell.none', visual: 'host.bell.visual', sound: 'host.bell.sound' });
export const SOUNDS = labels<RdpSound>({ local: 'host.sound.local', server: 'host.sound.server', off: 'host.sound.off' });
export const RDP_SCALINGS = labels<RdpScaling>({ fit: 'session.rdp.scaling.fit', '1:1': 'session.rdp.scaling.1:1', '2x': 'session.rdp.scaling.2x', '3x': 'session.rdp.scaling.3x' });
export const SPEEDS = labels<RdpSpeed>({ lan: 'host.rdpSpeed.lan', broadband: 'host.rdpSpeed.broadband', modem: 'host.rdpSpeed.modem' });
export const RDP_COLORS = labels<string>({ '32': 'host.rdpColors.32', '24': 'host.rdpColors.24', '16': 'host.rdpColors.16' });

/**
 * Terminal types (TERM sent to the server), in families. The terminal itself covers the DEC VT
 * and ANSI families; the type tells the server which sequences to send.
 */
export const TERMINAL_GROUPS: { group: string; items: [string, string][] }[] = [
  { get group() { return t('common.termGroup.recommended'); }, items: rows<string, [string, string]>([
    ['xterm-256color', 'common.term.xterm-256color'],
  ]) },
  { get group() { return t('common.termGroup.vt'); }, items: rows<string, [string, string]>([
    ['vt100', 'common.term.vt100'],
    ['vt102', 'common.term.vt102'],
    ['vt220', 'common.term.vt220'],
    ['vt320', 'common.term.vt320'],
    ['vt420', 'common.term.vt420'],
    ['vt520', 'common.term.vt520'],
    ['vt525', 'common.term.vt525'],
  ]) },
  { get group() { return t('common.termGroup.ansi'); }, items: rows<string, [string, string]>([
    ['aixterm', 'common.term.aixterm'],
    ['scoansi', 'common.term.scoansi'],
    ['at386', 'common.term.at386'],
    ['ansi', 'common.term.ansi'],
    ['linux', 'common.term.linux'],
  ]) },
  { get group() { return t('common.termGroup.other'); }, items: rows<string, [string, string]>([
    ['xterm', 'common.term.xterm'],
    ['screen-256color', 'common.term.screen-256color'],
    ['tmux-256color', 'common.term.tmux-256color'],
  ]) },
];
export const TERMINAL_TYPES: [string, string][] = TERMINAL_GROUPS.flatMap((g) => g.items);
/**
 * Terminals this one cannot be: they draw the screen with their own codes (not DEC VT / ANSI),
 * and the IBM ones are block terminals (out of scope).
 */
export const TERMINAL_UNSUPPORTED = [
  'VT52', 'IBM 3270, IBM 5250', 'IBM 3151', 'Wyse 50, 50+, 60, 370',
  'Televideo TVI 910+, 920, 925, 950, 955', 'Data General D-412', 'ADDS VP A2', 'HZ 1500', 'Siemens 97801',
  'HP 700', 'Tandem 6530',
];
/** Same rule as `model::check_terminal_type`. */
export const TERMINAL_TYPE_PATTERN = '[A-Za-z0-9.+_\\-]{1,32}';
export const SCREEN_LIMITS = { cols: [20, 300], rows: [5, 200] } as const;

/** The choices for a window resize: title and one line about it. */
export const RESIZE_MODES = rows<ResizeMode, [ResizeMode, string, string]>([
  ['fit', 'common.resize.fit', 'common.resize.fit.help'],
  ['fixed', 'common.resize.fixed', 'common.resize.fixed.help'],
  ['maximised', 'common.resize.maximised', 'common.resize.maximised.help'],
  ['locked', 'common.resize.locked', 'common.resize.locked.help'],
]);
export const screenText = (s: Screen) => {
  const label = RESIZE_MODES.find(([m]) => m === s.mode)![1].toLowerCase();
  return s.mode === 'fit' ? label : `${label}, ${s.cols} × ${s.rows}`;
};

export const RDP_BACKENDS = labels<RdpBackend>({
  builtin: 'common.rdpBackend.builtin',
  system: 'common.rdpBackend.system',
  embedded: 'common.rdpBackend.embedded',
});

/**
 * Every encoding a terminal can use from the WHATWG set that `encoding_rs` implements (UTF-16
 * and "replacement" are not for terminals). Values are the canonical names the backend stores.
 * DOS/IBM code pages such as CP852, CP850 and CP437 are not in this set.
 */
export const ENCODINGS: { group: string; items: [string, string][] }[] = [
  { get group() { return t('common.encGroup.1'); }, items: rows<string, [string, string]>([['UTF-8', 'common.enc.UTF-8']]) },
  { get group() { return t('common.encGroup.2'); }, items: rows<string, [string, string]>([
    ['ISO-8859-2', 'common.enc.ISO-8859-2'],
    ['windows-1250', 'common.enc.windows-1250'],
    ['ISO-8859-16', 'common.enc.ISO-8859-16'],
  ]) },
  { get group() { return t('common.encGroup.3'); }, items: rows<string, [string, string]>([
    ['windows-1252', 'common.enc.windows-1252'],
    ['ISO-8859-15', 'common.enc.ISO-8859-15'],
    ['ISO-8859-3', 'common.enc.ISO-8859-3'],
    ['ISO-8859-14', 'common.enc.ISO-8859-14'],
    ['macintosh', 'common.enc.macintosh'],
  ]) },
  { get group() { return t('common.encGroup.4'); }, items: rows<string, [string, string]>([
    ['ISO-8859-4', 'common.enc.ISO-8859-4'],
    ['ISO-8859-10', 'common.enc.ISO-8859-10'],
    ['ISO-8859-13', 'common.enc.ISO-8859-13'],
    ['windows-1257', 'common.enc.windows-1257'],
  ]) },
  { get group() { return t('common.encGroup.5'); }, items: rows<string, [string, string]>([
    ['KOI8-R', 'common.enc.KOI8-R'],
    ['KOI8-U', 'common.enc.KOI8-U'],
    ['windows-1251', 'common.enc.windows-1251'],
    ['ISO-8859-5', 'common.enc.ISO-8859-5'],
    ['IBM866', 'common.enc.IBM866'],
    ['x-mac-cyrillic', 'common.enc.x-mac-cyrillic'],
  ]) },
  { get group() { return t('common.encGroup.6'); }, items: rows<string, [string, string]>([
    ['ISO-8859-7', 'common.enc.ISO-8859-7'],
    ['windows-1253', 'common.enc.windows-1253'],
    ['windows-1254', 'common.enc.windows-1254'],
  ]) },
  { get group() { return t('common.encGroup.7'); }, items: rows<string, [string, string]>([
    ['ISO-8859-8', 'common.enc.ISO-8859-8'],
    ['ISO-8859-8-I', 'common.enc.ISO-8859-8-I'],
    ['windows-1255', 'common.enc.windows-1255'],
    ['ISO-8859-6', 'common.enc.ISO-8859-6'],
    ['windows-1256', 'common.enc.windows-1256'],
  ]) },
  { get group() { return t('common.encGroup.8'); }, items: rows<string, [string, string]>([
    ['windows-874', 'common.enc.windows-874'],
    ['windows-1258', 'common.enc.windows-1258'],
  ]) },
  { get group() { return t('common.encGroup.9'); }, items: rows<string, [string, string]>([
    ['IBM852', 'common.enc.IBM852'],
    ['IBM437', 'common.enc.IBM437'],
    ['IBM850', 'common.enc.IBM850'],
    ['IBM858', 'common.enc.IBM858'],
    ['IBM775', 'common.enc.IBM775'],
    ['IBM855', 'common.enc.IBM855'],
    ['IBM1125', 'common.enc.IBM1125'],
    ['IBM737', 'common.enc.IBM737'],
    ['IBM869', 'common.enc.IBM869'],
    ['IBM857', 'common.enc.IBM857'],
    ['IBM860', 'common.enc.IBM860'],
    ['IBM861', 'common.enc.IBM861'],
    ['IBM862', 'common.enc.IBM862'],
    ['IBM863', 'common.enc.IBM863'],
    ['IBM865', 'common.enc.IBM865'],
  ]) },
  { get group() { return t('common.encGroup.10'); }, items: rows<string, [string, string]>([
    ['x-mac-ce', 'common.enc.x-mac-ce'],
    ['x-mac-croatian', 'common.enc.x-mac-croatian'],
    ['x-mac-romanian', 'common.enc.x-mac-romanian'],
    ['x-mac-icelandic', 'common.enc.x-mac-icelandic'],
    ['x-mac-greek', 'common.enc.x-mac-greek'],
    ['x-mac-turkish', 'common.enc.x-mac-turkish'],
  ]) },
  { get group() { return t('common.encGroup.11'); }, items: rows<string, [string, string]>([
    ['hp-roman8', 'common.enc.hp-roman8'],
    ['KZ-1048', 'common.enc.KZ-1048'],
    ['PTCP154', 'common.enc.PTCP154'],
  ]) },
  { get group() { return t('common.encGroup.12'); }, items: rows<string, [string, string]>([['Shift_JIS', 'common.enc.Shift_JIS'], ['EUC-JP', 'common.enc.EUC-JP']]) },
  { get group() { return t('common.encGroup.13'); }, items: rows<string, [string, string]>([['GBK', 'common.enc.GBK'], ['gb18030', 'common.enc.gb18030'], ['Big5', 'common.enc.Big5']]) },
  { get group() { return t('common.encGroup.14'); }, items: rows<string, [string, string]>([['EUC-KR', 'common.enc.EUC-KR']]) },
];

