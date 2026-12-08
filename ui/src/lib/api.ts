import { Channel, invoke } from '@tauri-apps/api/core';

export type Protocol = 'ssh' | 'telnet' | 'rdp';
/** Which defaults a host takes: the terminals' (SSH, Telnet) or RDP's. */
export type Group = 'terminal' | 'rdp';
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
/** Terminal size: follow the window, or fixed columns and rows (font scales). */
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
  /** A password is inherited (never the password itself). */
  passwordInherited: boolean;
  encoding: Val<string>;
  keymap: Val<KeyMap>;
  legacySsh: Val<boolean>;
  /** Also trust `~/.ssh/known_hosts` (read only). */
  userKnownHosts: Val<boolean>;
  /** SSH key file path; `null`: none (agent, then password). */
  sshKey: Val<string> | null;
  jump: Val<{ id: string; name: string }> | null;
  rdpBackend: Val<RdpBackend>;
  rdpClipboard: Val<boolean>;
  keepalive: Val<number>;
  autoReconnect: Val<boolean>;
  connectTimeout: Val<number>;
  sshCompression: Val<boolean>;
  loginCommands: Val<string> | null;
  bell: Val<Bell>;
  copyOnSelect: Val<boolean>;
  rightClickPaste: Val<boolean>;
  autoLog: Val<boolean>;
  rdpSound: Val<RdpSound>;
  rdpDrives: Val<boolean>;
  rdpPrinters: Val<boolean>;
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
/** A YubiKey added for unlocking; `current`: made for the file's current password. */
/** A copy of the hosts file kept on this device. */
export interface CopyView { which: string; savedBy: string; savedAt: number; hosts: number }
/** A remembered server key; `fingerprint` null: the line cannot be read. */
export interface KnownKey {
  kind: 'ssh' | 'rdp'; line: number; host: string; fingerprint: string | null; name: string | null; revoked: boolean;
}
export interface YubiKeyView { serial: number; added: number; current: boolean }
export interface Status {
  path: string; exists: boolean; backups: boolean; unlocked: boolean; inAppFolder: boolean;
  /** Copying the previous version's data failed at this start. */
  migrationError: string | null;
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
  children: TreeNode[];
}
/** What empty fields fall back to, for each group (the editor follows the protocol picked).
 *  For the defaults themselves: the built-in values. */
export interface Inherits { inheritedTerminal: EffectiveView; inheritedRdp: EffectiveView }
export interface Details extends Inherits {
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
    jump: string | null;
    rdpBackend: RdpBackend | null;
    rdpClipboard: boolean | null;
    keepalive: number | null;
    autoReconnect: boolean | null;
    connectTimeout: number | null;
    sshCompression: boolean | null;
    loginCommands: string | null;
    bell: Bell | null;
    copyOnSelect: boolean | null;
    rightClickPaste: boolean | null;
    autoLog: boolean | null;
    rdpSound: RdpSound | null;
    rdpDrives: boolean | null;
    rdpPrinters: boolean | null;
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
  bell?: Bell | null;
  copyOnSelect?: boolean | null;
  rightClickPaste?: boolean | null;
  autoLog?: boolean | null;
  rdpSound?: RdpSound | null;
  rdpDrives?: boolean | null;
  rdpPrinters?: boolean | null;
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
  id: string | null;
  parent: string | null;
  folder: boolean;
  name: string;
  address: string | null;
  notes: string;
  settings: SettingsInput;
}

/** A saved command (library of commands). */
export interface Snippet {
  id: string;
  name: string;
  /** Sent as typed; each new line becomes Enter. */
  text: string;
  /** Enter after the text. */
  enter: boolean;
  /** Only for this host or the hosts in this folder; `null`: every host. */
  target: string | null;
}
export type ImportSource = 'ssh-config' | 'mremoteng';
/** What an import file holds (`import::Preview`); passwords never, only whether a host has one. */
export interface ImportPreview {
  hash: string;
  rows: { depth: number; name: string; folder: boolean; address: string | null; protocol: Protocol | null; port: number | null;
    user: string | null; hasPassword: boolean; hasNotes: boolean; via: string | null }[];
  more: boolean;
  hosts: number;
  folders: number;
  skipped: { name: string; why: string }[];
  passwords: 'none' | 'read' | 'needPassword' | 'wrongPassword' | 'unsupported';
}

/** A server folder in the file panel (`sftp::Listing`); `raw`/`path`: the server's bytes, base64. */
export interface SftpListing {
  path: string;
  shown: string;
  parent: string | null;
  entries: { raw: string; name: string; dir: boolean; link: boolean; size: number | null; modified: number | null }[];
  more: boolean;
}
export interface SftpProgress { file: string; index: number; count: number; done: number; total: number | null }

/** Limits checked by the backend too (`model::notes`). */
export const MAX_NOTES = 16 * 1024;
export const MAX_SNIPPET_TEXT = 4096;

/** `host` is the machine on the way (bastion or target) the problem is about. */
export type OpenError =
  /** Also the built-in RDP client's certificate (`keyType` "Certyfikat"). `keyType`: "ED25519", "RSA", "ECDSA"…;
   * `address`: `address:port` of this hop (IPv6 in brackets). */
  | { kind: 'unknownHostKey'; host: string; hostId: string; fingerprint: string; keyType: string; address: string }
  | { kind: 'hostKeyChanged'; host: string; fingerprint: string; line: number; userFile?: boolean }
  | { kind: 'authFailed'; host: string; hostId: string; triedPassword: boolean }
  | { kind: 'keyPassphrase'; host: string; hostId: string; wrong: boolean }
  | { kind: 'needUser'; host: string; hostId: string }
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
  /** Terminal: columns/rows. RDP: physical pixels. */
  cols: number;
  rows: number;
  /** RDP: desktop scale factor in percent (HiDPI). */
  scale?: number;
  /** Number of this connect, for `cancelOpen`. */
  attempt?: number;
}

export interface Opened {
  id: number;
  protocol: Protocol;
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
  /** RDP in Windows' own client with this computer's drives on the server. */
  drives?: boolean;
  /** Hosts whose server checked and accepted the password: only their typed password may be saved. */
  passwordUsed: string[];
}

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
  /** The window is closing with sessions open: ask, then `appQuit`. */
  | { kind: 'quitAsked'; sessions: number };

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
  onlyOurs: string[];
  onlyTheirs: string[];
  changed: string[];
  more: boolean;
}
export interface FileSettings {
  vaultPath: string; local: boolean; autoLockMinutes: number;
  /** This computer: session logs, files from servers, asking before closing. */
  logFolder: string | null; downloadFolder: string | null; confirmQuit: boolean;
  /** Files copied in RDP: straight to the clipboard (else asks where to save); size limits in whole GB. */
  rdpFilesClipboard: boolean; rdpMaxFileGb: number; rdpMaxTotalGb: number;
  /** The previous version's data folder, while it is there (still opens with its old password). */
  oldFolder: string | null;
}

/** RDP input, in the JSON shape of `rdp_proto::Input`. */
export type RdpInput =
  | { MouseMove: { x: number; y: number } }
  | { MouseButton: { button: number; down: boolean } }
  | { Wheel: { units: number; horizontal: boolean } }
  | { Key: { scancode: number; down: boolean } }
  | 'ReleaseAll';

const inTauri = '__TAURI_INTERNALS__' in window;

/** Raw channel messages arrive as ArrayBuffer (or a number array, depending on transport). */
function bytes(message: ArrayBuffer | number[]): Uint8Array {
  return message instanceof ArrayBuffer ? new Uint8Array(message) : Uint8Array.from(message);
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (inTauri) return invoke<T>(cmd, args);
  // Dev-only stand-in so the UI can be worked on in a plain browser.
  if (import.meta.env.DEV) return (await import('./mock')).mockInvoke(cmd, args) as T;
  throw new Error('Brak backendu Tauri.');
}

export const api = {
  version: () => call<string>('app_version'),
  status: () => call<Status>('vault_status'),
  create: (password: string) => call<void>('vault_create', { password }),
  /** `acceptOld`: open even a file sealed with a password this device knows was replaced. */
  unlock: (password: string, acceptOld = false) => call<void>('vault_unlock', { password, acceptOld }),
  /** After a failed unlock: copies on this device that open with this password (main file damaged). */
  vaultCopies: (password: string) => call<CopyView[]>('vault_copies', { password }),
  /** Makes that copy the main file again (the damaged one is kept aside) and unlocks. */
  restoreCopy: (password: string, which: string) => call<void>('vault_restore', { password, which }),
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
  unlockYubikey: () => call<void>('vault_unlock_yubikey'),
  lock: () => call<void>('vault_lock'),
  tree: () => call<TreeNode[]>('tree'),
  details: (id: string) => call<Details>('node_details', { id }),
  /** One group's defaults (`own`; never a protocol, port, user or password). */
  defaults: (group: Group) => call<Details>('defaults_get', { group }),
  inheritedForNew: (parent: string | null) => call<Inherits>('inherited_for_new', { parent }),
  save: (input: NodeInput) => call<string>('node_save', { input }),
  /** Refuses protocol, port, user name and password (`SaveError` at their field). */
  saveDefaults: (group: Group, settings: SettingsInput) => call<void>('defaults_save', { group, settings }),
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
  /** Opens the system's file dialog in ~/.ssh; `null`: cancelled. */
  pickSshKey: () => call<string | null>('pick_ssh_key'),

  /** Rejects with an {@link OpenError}. */
  openSession(host: string, o: OpenOptions, onData: (b: Uint8Array) => void, onClosed: (reason: string) => void) {
    // Outside Tauri (dev mock) a plain object stands in for a Channel.
    const channel = <T,>(f: (m: T) => void) => (inTauri ? new Channel<T>(f) : { onmessage: f });
    const output = channel<ArrayBuffer | number[]>((m) => onData(bytes(m)));
    const closed = channel<string>(onClosed);
    return call<Opened>('session_open', {
      host, ...o, passphrases: o.passphrases ?? {}, users: o.users ?? {}, scale: o.scale ?? null, attempt: o.attempt ?? null,
      output, closed,
    });
  },
  /** Abandons a connect in progress: its sockets close, `openSession` rejects with `cancelled`. */
  cancelOpen: (attempt: number) => call<void>('session_cancel', { attempt }),
  write: (id: number, data: string) => call<void>('session_write', { id, data }),
  /** The OS clipboard text (WKWebView does not let the page read it); rejects when there is none. */
  clipboardText: () => call<string>('clipboard_text'),
  /** Puts text on the OS clipboard (the page's own write is refused in WKWebView without a fresh gesture). */
  clipboardSet: (text: string) => call<void>('clipboard_set', { text }),
  /** Flashes the taskbar entry when the window is not in front (bell, quiet session). */
  attention: () => call<void>('window_attention'),
  resize: (id: number, cols: number, rows: number, scale?: number) =>
    call<void>('session_resize', { id, cols, rows, scale: scale ?? null }),
  ack: (id: number, bytes: number) => call<void>('session_ack', { id, bytes }),
  closeSession: (id: number) => call<void>('session_close', { id }),
  /** Start saving the output to a file the user picks (its path; `null`: cancelled) or stop. */
  /** `onStopped(why)`: logging stopped by itself (the 1 GiB limit, the file failed). */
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
   * Returns the folder's id (`parent` itself when given). */
  importApply: (a: { source: ImportSource; picked: boolean; password: string | null; hash: string; withPasswords: boolean;
    folder: string | null; parent: string | null; selected: number[] | null }) =>
    call<string>('import_apply', a),
  sftpList: (id: number, path: string | null, child: string | null = null) =>
    call<SftpListing>('sftp_list', { id, path, child }),
  sftpDownload: (id: number, dir: string, names: string[], onProgress: (p: SftpProgress) => void) => {
    const progress = inTauri ? new Channel<SftpProgress>(onProgress) : { onmessage: onProgress };
    return call<{ saved: number; folder: string; skipped: string[] } | null>('sftp_download', { id, dir, names, progress });
  },
  sftpPickUpload: (id: number) => call<{ name: string; size: number }[]>('sftp_pick_upload', { id }),
  sftpUpload: (id: number, dir: string, replace: boolean, onProgress: (p: SftpProgress) => void) => {
    const progress = inTauri ? new Channel<SftpProgress>(onProgress) : { onmessage: onProgress };
    return call<{ sent: number; exists: string[] }>('sftp_upload', { id, dir, replace, progress });
  },
  sftpCancel: (id: number) => call<void>('sftp_cancel', { id }),
  snippets: () => call<Snippet[]>('snippets_get'),
  snippetSave: (snippet: Omit<Snippet, 'id'> & { id: string | null }) => call<string>('snippet_save', { snippet }),
  snippetDelete: (id: string) => call<void>('snippet_delete', { id }),
  rdpInput: (id: number, input: RdpInput[]) => call<void>('rdp_input', { id, input }),
  /** Offer the local clipboard to the RDP server (on focus). */
  rdpClipboardSync: (id: number) => call<void>('rdp_clipboard_sync', { id }),
  /** Downloads the files the server copied and puts them on this computer's clipboard; returns how many. */
  rdpClipFiles: (id: number) => call<number>('rdp_clip_files', { id }),
  setRdpFiles: (clipboard: boolean, maxFileGb: number, maxTotalGb: number) => call<void>('settings_rdp_files', { clipboard, maxFileGb, maxTotalGb }),
  /** Saves the files the server copied into a folder the user picks; `null`: cancelled. */
  rdpSaveFiles: (id: number) => call<{ count: number; folder: string } | null>('rdp_save_files', { id }),
  /** The RDP session with keyboard focus gets Win, Alt+Tab etc. (Windows); `null` = none. */
  rdpKeygrab: (id: number | null) => call<void>('rdp_keygrab', { id }),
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
  resolve: (keep: 'ours' | 'theirs') => call<void>('vault_resolve', { keep }),
  fileSettings: () => call<FileSettings>('settings_get'),
  setAutoLock: (minutes: number) => call<void>('settings_auto_lock', { minutes }),
  /** Picks (or with `clear` forgets) a folder of this computer; returns what is set now. */
  settingsFolder: (kind: 'log' | 'download', clear: boolean) => call<string | null>('settings_folder', { kind, clear }),
  setConfirmQuit: (on: boolean) => call<void>('settings_confirm_quit', { on }),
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
  /** Resolves to a warning (some copies could not be re-encrypted) or null. */
  changePassword: (current: string, next: string) =>
    call<string | null>('vault_change_password', { current, new: next }),
  /** A new password without the old one: the user touches a YubiKey added for the current
   *  password. Added YubiKeys are dropped (add them again). Resolves to a warning or null. */
  changePasswordYubikey: (next: string) => call<string | null>('vault_change_password_yubikey', { new: next }),
};

/** Start of the backend's refusal to open a file sealed with a replaced password. */
export const OLD_PASSWORD_ERROR = 'Ten plik jest zaszyfrowany hasłem, które na tym komputerze zastąpiono';

export const AUTO_LOCK_CHOICES: [number, string][] = [
  [0, 'Wyłączona'], [5, 'Po 5 min'], [15, 'Po 15 min'], [30, 'Po 30 min'], [60, 'Po 60 min'],
];

export const when = (secs: number) =>
  secs ? new Date(secs * 1000).toLocaleString('pl-PL', { dateStyle: 'short', timeStyle: 'short' }) : 'nieznana data';

export const PROTOCOLS: Record<Protocol, { label: string; port: number }> = {
  ssh: { label: 'SSH', port: 22 },
  telnet: { label: 'Telnet', port: 23 },
  rdp: { label: 'RDP', port: 3389 },
};

export const KEYMAPS: Record<BuiltInKeyMap, string> = {
  standard: 'Standardowa (Backspace = DEL)',
  'backspace-ctrl-h': 'Standardowa, Backspace = Ctrl+H (AIX, starsze Unix)',
  vt100: 'VT100 (F1–F4 = PF1–PF4, klawiatura numeryczna VT)',
  vt220: 'VT220 (Find, Select, F6–F20, PF1–PF4)',
  vt320: 'VT320 (Find, Select, F6–F20, PF1–PF4)',
  aixterm: 'AIX (F1–F12 według aixterm)',
  sco: 'SCO ANSI',
};
export const TEMPLATES: Record<Template, string> = {
  xterm: 'Standardowa (bez zmian)', vt100: 'VT100', vt220: 'VT220', vt320: 'VT320', aixterm: 'aixterm (AIX)', sco: 'SCO ANSI',
};
/** `<select>` value of a key map and back. */
export const keymapValue = (k: KeyMap) => (typeof k === 'string' ? k : `custom:${k.custom}`);
export const keymapFrom = (v: string): KeyMap | null =>
  !v ? null : v.startsWith('custom:') ? { custom: v.slice(7) } : (v as BuiltInKeyMap);
export function keymapName(k: KeyMap, maps: KeyMapDef[]): string {
  return typeof k === 'string' ? KEYMAPS[k] : (maps.find((m) => m.id === k.custom)?.name ?? '(usunięta mapa)');
}
export const NRCS: Record<Nrcs, string> = {
  british: 'brytyjski', dutch: 'holenderski', finnish: 'fiński', french: 'francuski', 'french-canadian': 'francuski (Kanada)',
  german: 'niemiecki', italian: 'włoski', 'norwegian-danish': 'norweski/duński', spanish: 'hiszpański', swedish: 'szwedzki',
  swiss: 'szwajcarski',
};
export const CURSOR_STYLES: Record<CursorStyle, string> = { block: 'Blok', underline: 'Podkreślenie', bar: 'Pionowa kreska' };

/**
 * Terminal types (TERM sent to the server), in families. The terminal itself covers the DEC VT
 * and ANSI families; the type tells the server which sequences to send.
 */
export const TERMINAL_GROUPS: { group: string; items: [string, string][] }[] = [
  { group: 'Zalecany', items: [['xterm-256color', 'xterm-256color (nowe systemy: Linux, BSD, macOS, nowy AIX)']] },
  {
    group: 'Terminale VT (DEC)',
    items: [
      ['vt100', 'VT100'],
      ['vt102', 'VT102 (VT100 ze wstawianiem znaków; częsty na AIX)'],
      ['vt220', 'VT220 (klawisze F6–F20, Find, Select)'],
      ['vt320', 'VT320'],
      ['vt420', 'VT420'],
      ['vt520', 'VT520'],
      ['vt525', 'VT525 (VT520 w kolorze)'],
    ],
  },
  {
    group: 'ANSI',
    items: [
      ['aixterm', 'AIX Term (IBM AIX)'],
      ['scoansi', 'SCO-ANSI (SCO Unix, OpenServer)'],
      ['at386', 'AT386 (UnixWare, SVR4)'],
      ['ansi', 'BBS-ANSI / ANSI'],
      ['linux', 'Linux (konsola tekstowa)'],
    ],
  },
  {
    group: 'Inne',
    items: [
      ['xterm', 'xterm, 8 kolorów (starsze systemy)'],
      ['screen-256color', 'screen-256color (w programie screen)'],
      ['tmux-256color', 'tmux-256color (w programie tmux)'],
    ],
  },
];
export const TERMINAL_TYPES: [string, string][] = TERMINAL_GROUPS.flatMap((g) => g.items);
/**
 * Terminals this one cannot be: they draw the screen with their own codes (not DEC VT / ANSI),
 * and the IBM ones are block terminals (out of scope).
 */
export const TERMINAL_UNSUPPORTED = [
  'VT52', 'IBM 3270, IBM 5250 (terminale blokowe)', 'IBM 3151', 'Wyse 50, 50+, 60, 370',
  'Televideo TVI 910+, 920, 925, 950, 955', 'Data General D-412', 'ADDS VP A2', 'HZ 1500', 'Siemens 97801',
  'HP 700', 'Tandem 6530',
];
/** Same rule as `model::check_terminal_type`. */
export const TERMINAL_TYPE_PATTERN = '[A-Za-z0-9.+_\\-]{1,32}';
export const SCREEN_LIMITS = { cols: [20, 300], rows: [5, 200] } as const;

/** The choices for a window resize: title and one line about it. */
export const RESIZE_MODES: [ResizeMode, string, string][] = [
  ['fit', 'Dopasuj do okna', 'Większe okno mieści więcej kolumn i wierszy, czcionka bez zmian. Dla nowych systemów.'],
  ['fixed', 'Stała liczba kolumn, czcionka rośnie', 'Zawsze tyle kolumn i wierszy, ile ustawisz niżej; czcionka dopasowuje się do okna. Dla AIX i programów pod 80 × 24.'],
  ['maximised', 'Stała liczba kolumn tylko na pełnym ekranie', 'W zwykłym oknie jak „Dopasuj do okna”, zmaksymalizowane jak „Stała liczba kolumn”.'],
  ['locked', 'Stały rozmiar i czcionka', 'Zawsze tyle kolumn i wierszy i ta sama czcionka; za małe okno ucina tekst.'],
];
export const screenText = (s: Screen) => {
  const label = RESIZE_MODES.find(([m]) => m === s.mode)![1].toLowerCase();
  return s.mode === 'fit' ? label : `${label}, ${s.cols} × ${s.rows}`;
};

export const RDP_BACKENDS: Record<RdpBackend, string> = {
  builtin: 'Wbudowany (w karcie programu)',
  system: 'Systemowy klient Windows (osobne okno)',
  embedded: 'Klient Windows w karcie (tylko Windows)',
};

/**
 * Every encoding a terminal can use from the WHATWG set that `encoding_rs` implements (UTF-16
 * and "replacement" are not for terminals). Values are the canonical names the backend stores.
 * DOS/IBM code pages such as CP852, CP850 and CP437 are not in this set.
 */
export const ENCODINGS: { group: string; items: [string, string][] }[] = [
  { group: 'Unicode', items: [['UTF-8', 'UTF-8']] },
  { group: 'Europa Środkowa', items: [
    ['ISO-8859-2', 'ISO-8859-2 (Latin-2, polskie znaki na Unix/AIX)'],
    ['windows-1250', 'windows-1250 (Windows, Europa Środkowa)'],
    ['ISO-8859-16', 'ISO-8859-16 (Latin-10, Europa Płd.-Wsch.)'],
  ] },
  { group: 'Europa Zachodnia', items: [
    ['windows-1252', 'windows-1252 (także ISO-8859-1, Latin-1)'],
    ['ISO-8859-15', 'ISO-8859-15 (Latin-9, z €)'],
    ['ISO-8859-3', 'ISO-8859-3 (Latin-3)'],
    ['ISO-8859-14', 'ISO-8859-14 (celtyckie)'],
    ['macintosh', 'Mac Roman'],
  ] },
  { group: 'Europa Północna i Bałtyk', items: [
    ['ISO-8859-4', 'ISO-8859-4 (Latin-4)'],
    ['ISO-8859-10', 'ISO-8859-10 (nordyckie)'],
    ['ISO-8859-13', 'ISO-8859-13 (bałtyckie)'],
    ['windows-1257', 'windows-1257 (bałtyckie)'],
  ] },
  { group: 'Cyrylica', items: [
    ['KOI8-R', 'KOI8-R (rosyjski)'],
    ['KOI8-U', 'KOI8-U (ukraiński)'],
    ['windows-1251', 'windows-1251'],
    ['ISO-8859-5', 'ISO-8859-5'],
    ['IBM866', 'IBM866 (DOS)'],
    ['x-mac-cyrillic', 'Mac Cyrillic'],
  ] },
  { group: 'Grecki i turecki', items: [
    ['ISO-8859-7', 'ISO-8859-7 (grecki)'],
    ['windows-1253', 'windows-1253 (grecki)'],
    ['windows-1254', 'windows-1254 (turecki, także ISO-8859-9)'],
  ] },
  { group: 'Hebrajski i arabski', items: [
    ['ISO-8859-8', 'ISO-8859-8 (hebrajski, wizualny)'],
    ['ISO-8859-8-I', 'ISO-8859-8-I (hebrajski, logiczny)'],
    ['windows-1255', 'windows-1255 (hebrajski)'],
    ['ISO-8859-6', 'ISO-8859-6 (arabski)'],
    ['windows-1256', 'windows-1256 (arabski)'],
  ] },
  { group: 'Azja Płd.-Wsch.', items: [
    ['windows-874', 'windows-874 (tajski, także TIS-620)'],
    ['windows-1258', 'windows-1258 (wietnamski)'],
  ] },
  { group: 'DOS (strony kodowe OEM)', items: [
    ['IBM852', 'CP852: Europa Środkowa, polski'],
    ['IBM437', 'CP437: USA (ramki i grafika DOS)'],
    ['IBM850', 'CP850: Europa Zachodnia'],
    ['IBM858', 'CP858: Europa Zachodnia z €'],
    ['IBM775', 'CP775: bałtycki'],
    ['IBM855', 'CP855: cyrylica'],
    ['IBM1125', 'CP1125: ukraiński'],
    ['IBM737', 'CP737: grecki'],
    ['IBM869', 'CP869: grecki'],
    ['IBM857', 'CP857: turecki'],
    ['IBM860', 'CP860: portugalski'],
    ['IBM861', 'CP861: islandzki'],
    ['IBM862', 'CP862: hebrajski'],
    ['IBM863', 'CP863: kanadyjski francuski'],
    ['IBM865', 'CP865: nordycki'],
  ] },
  { group: 'Mac (dodatkowe)', items: [
    ['x-mac-ce', 'Mac: Europa Środkowa'],
    ['x-mac-croatian', 'Mac: chorwacki'],
    ['x-mac-romanian', 'Mac: rumuński'],
    ['x-mac-icelandic', 'Mac: islandzki'],
    ['x-mac-greek', 'Mac: grecki'],
    ['x-mac-turkish', 'Mac: turecki'],
  ] },
  { group: 'Inne', items: [
    ['hp-roman8', 'HP Roman-8 (HP-UX)'],
    ['KZ-1048', 'KZ-1048: kazachski'],
    ['PTCP154', 'PT154: cyrylica azjatycka'],
  ] },
  { group: 'Japoński', items: [['Shift_JIS', 'Shift_JIS'], ['EUC-JP', 'EUC-JP'], ['ISO-2022-JP', 'ISO-2022-JP']] },
  { group: 'Chiński', items: [['GBK', 'GBK (uproszczony)'], ['gb18030', 'GB18030 (uproszczony)'], ['Big5', 'Big5 (tradycyjny)']] },
  { group: 'Koreański', items: [['EUC-KR', 'EUC-KR']] },
];

