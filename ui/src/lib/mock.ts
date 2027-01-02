// Dev-only in-memory backend for working on the UI in a browser (no Tauri IPC).
// Mirrors the JSON shapes of crates/app/src/store.rs; not used in Tauri or release builds.
import type { ClipFile } from './fmt';
import { fontInstalled } from './vt';
import { WINDOWS } from './combo';
import { PARAM } from './addons';
import { passwordOk } from './validate';
import { listenPort, MAX_FORWARDS, parseForwards, type Rule } from './forwards';
import { type ConnectionNote, MAX_NOTES, MAX_SNIPPET_TEXT, NO_JUMP, PROTOCOLS, type Tunnel } from './api';
import type {
  Addon, AddonAction, AddonFrom, AddonPreview, AddonViewDef, Label,
  ExportPick,
  Appearance, Bell, Binding, EffectiveView, Group, Inherits, KeyMap, KeyMapDef, LookValues, NodeInput, Nrcs, Protocol, RdpBackend, RdpSound, RdpSpeed, Resolved,
  Screen, SettingsInput, Snippet, TabColor, Template, TreeNode, ProxmoxVm } from './api';

interface S {
  protocol?: Protocol; port?: number; username?: string; password?: string;
  encoding?: string; keymap?: KeyMap; legacySsh?: boolean; userKnownHosts?: boolean; sshKey?: string; sshCert?: string; kerberos?: boolean; kerberosRealm?: string; kerberosKdc?: string; kerberosName?: string; kerberosDelegate?: boolean; kerberosFallback?: boolean; jump?: string; rdpBackend?: RdpBackend; rdpClipboard?: boolean; keepalive?: number;
  autoReconnect?: boolean; connectTimeout?: number; sshCompression?: boolean; loginCommands?: string; sshForwards?: string; bell?: Bell;
  copyOnSelect?: boolean; rightClickPaste?: boolean; autoLog?: boolean; rdpSound?: RdpSound; rdpDrives?: boolean;
  rdpPrinters?: boolean; rdpSmartCards?: boolean; rdpSecurityKeys?: boolean; rdpWithoutNla?: boolean; rdpColors?: number; rdpSpeed?: RdpSpeed;
  terminalType?: string; screen?: Screen; columnSwitch?: boolean;
  appearance?: Appearance; udk?: boolean; nrcs?: Nrcs; answerback?: string;
}

// Key maps: own maps, and the templates (same as `model::template_bindings`).
// The rule of `store::check_master_password` (the same as the UI's).
const strongEnough = passwordOk;
const WEAK_PASSWORD = 'Hasło główne musi mieć co najmniej 8 znaków, w tym wielką literę i znak specjalny (np. ! ? # % -).';
let maps: KeyMapDef[] = [];
type StoredSnippet = Omit<Snippet, 'approved' | 'digest' | 'version'>;
let snippets: StoredSnippet[] = [];
/** Saved commands agreed to on this computer: id to digest. */
const snippetApprovals = new Map<string, string>();
const snippetDigest = (s: StoredSnippet) => JSON.stringify([s.name, s.text, s.enter, s.target ?? null]);
const snippetApproved = (s: StoredSnippet) => snippetApprovals.get(s.id) === snippetDigest(s);
type FakeEntry = { name: string; dir?: boolean; size?: number };
const sftpFs: Record<string, FakeEntry[]> = {
  '/': [{ name: 'home', dir: true }, { name: 'etc', dir: true }, { name: 'wielki', dir: true }],
  // A folder too long to show whole (`sftp_list` cuts it at 10 000, as the backend does).
  '/wielki': Array.from({ length: 10_050 }, (_, i) => ({ name: i < 50 ? `katalog-${String(i).padStart(2, '0')}` : `plik-${String(i).padStart(5, '0')}.log`, dir: i < 50, size: i * 137 })),
  '/home': [{ name: 'admin', dir: true }],
  '/home/admin': [{ name: 'logi', dir: true }, { name: '.bashrc', size: 3771 }, { name: 'backup.tar.gz', size: 734003200 }, { name: 'notatki.txt', size: 1200 }],
  '/home/admin/logi': [{ name: 'app.log', size: 52428 }],
  '/etc': [{ name: 'hosts', size: 220 }],
};
/** This computer's own settings (config.json). */
const device = { logFolder: null as string | null, downloadFolder: null as string | null, confirmQuit: true, updateCheck: true, rdpFilesClipboard: false, rdpMaxFileGb: 4, rdpMaxTotalGb: 16, hostCheckMinutes: 0 };
/** Names and paths as the backend sends them: UTF-8 bytes in base64. */
const b64 = (s: string) => btoa(String.fromCharCode(...new TextEncoder().encode(s)));
const unb64 = (s: string) => new TextDecoder().decode(Uint8Array.from(atob(s), (c) => c.charCodeAt(0)));
/** Stops a slow download (`__sftpMs`). */
let stopDownload: (() => void) | null = null;
let sftpPicked: { name: string; size: number; dir?: boolean }[] = [];
let dropped: typeof sftpPicked = [];
let dropToken = 0;
/** Batches dragged into the page (`sftp_offer`), and the piece stream the upload waits for. */
const offers = new Map<number, typeof sftpPicked>();
let offerBatch = 100;
let feed: { batch: number; item: number; at: number; size: number; done: () => void; stop: (e: string) => void } | null = null;
const VT_KEYS = [
  ...Array.from({ length: 20 }, (_, i) => `f${i + 1}`), 'help', 'do',
  ...Array.from({ length: 15 }, (_, i) => `udk-f${i + 6}`),
  'find', 'insert-here', 'remove', 'select', 'prev', 'next', 'pf1', 'pf2', 'pf3', 'pf4',
  ...Array.from({ length: 10 }, (_, i) => `kp-${i}`), 'kp-minus', 'kp-comma', 'kp-period', 'kp-enter',
  'up', 'down', 'left', 'right', 'backspace', 'tab', 'return', 'escape',
];
const b = (key: string, mods: string, action: Binding['action']): Binding => ({
  key, ...(mods.includes('c') && { ctrl: true }), ...(mods.includes('a') && { alt: true }), ...(mods.includes('s') && { shift: true }), action,
});
const t = (key: string) => ({ kind: 'terminal' as const, key });
const send = (text: string) => ({ kind: 'send' as const, text });
function keypad(): Binding[] {
  return [
    ...([['NumLock', 'pf1'], ['NumpadDivide', 'pf2'], ['NumpadMultiply', 'pf3'], ['NumpadSubtract', 'pf4'],
      ['NumpadAdd', 'kp-comma'], ['NumpadDecimal', 'kp-period'], ['NumpadEnter', 'kp-enter']] as const).map(([k, v]) => b(k, '', t(v))),
    ...Array.from({ length: 10 }, (_, d) => b(`Numpad${d}`, '', t(`kp-${d}`))),
  ];
}
function template(tp: Template): Binding[] {
  const out: Binding[] = [];
  const fk = (n: number) => `F${n}`;
  switch (tp) {
    case 'vt100':
      for (let n = 1; n <= 4; n++) out.push(b(fk(n), '', t(`pf${n}`)));
      return [...out, ...keypad()];
    case 'vt220': case 'vt320':
      for (let n = 1; n <= 4; n++) out.push(b(fk(n), '', t(`pf${n}`)));
      for (let n = 6; n <= 12; n++) out.push(b(fk(n), '', t(`f${n}`)), b(fk(n), 'c', t(`udk-f${n}`)));
      for (let n = 1; n <= 10; n++) out.push(b(fk(n), 's', t(`f${n + 10}`)), b(fk(n), 'cs', t(`udk-f${n + 10}`)));
      for (const [k, v] of [['Insert', 'insert-here'], ['Delete', 'remove'], ['Home', 'find'], ['End', 'select'], ['PageUp', 'prev'], ['PageDown', 'next']]) out.push(b(k, '', t(v)));
      return [...out, ...keypad()];
    case 'aixterm':
      for (let n = 1; n <= 12; n++) out.push(b(fk(n), '', send(`\x1b[${String(n).padStart(3, '0')}q`)), b(fk(n), 's', send(`\x1b[${String(n + 12).padStart(3, '0')}q`)));
      for (const [k, v] of [['Backspace', '\x08'], ['Delete', '\x1b[P'], ['Insert', '\x1b[139q'], ['Home', '\x1b[H'], ['End', '\x1b[146q'], ['PageUp', '\x1b[150q'], ['PageDown', '\x1b[154q']]) out.push(b(k, '', send(v)));
      return out;
    case 'sco':
      [...'MNOPQRSTUVWX'].forEach((u, i) => out.push(b(fk(i + 1), '', send(`\x1b[${u}`)), b(fk(i + 1), 's', send(`\x1b[${'YZabcdefghij'[i]}`))));
      for (const [k, v] of [['Backspace', '\x08'], ['Delete', '\x7f'], ['Insert', '\x1b[L'], ['Home', '\x1b[H'], ['End', '\x1b[F'], ['PageUp', '\x1b[I'], ['PageDown', '\x1b[G']]) out.push(b(k, '', send(v)));
      return out;
    default:
      return out;
  }
}
const sameKey = (x: Binding, y: Binding) => x.key === y.key && !!x.ctrl === !!y.ctrl && !!x.alt === !!y.alt && !!x.shift === !!y.shift && !!x.meta === !!y.meta;
function resolve(k: KeyMap): Resolved {
  if (typeof k !== 'string') {
    const m = maps.find((m) => m.id === k.custom);
    if (!m) return { bindings: [], buttons: [], rdp: [] };
    const own = m.bindings;
    return { bindings: [...template(m.template).filter((x) => !own.some((o) => sameKey(o, x))), ...own], buttons: m.buttons ?? [], rdp: m.rdp ?? [] };
  }
  if (k === 'standard') return { bindings: [], buttons: [], rdp: [] };
  if (k === 'backspace-ctrl-h') return { bindings: [b('Backspace', '', send('\x08'))], buttons: [], rdp: [] };
  return { bindings: template(k), buttons: [], rdp: [] };
}
let logStopped: { onmessage: (why: string) => void } | null = null;
/** Dev: `__logStopped('…')` stops logging as the size limit or a disk error would. */
(window as any).__logStopped = (why: string) => { logStopped?.onmessage(why); logStopped = null; };
interface N { id: string; name: string; folder: boolean; address?: string; notes?: string; settings: S; children: N[]; color?: TabColor; connectionNotes?: ConnectionNote[] }

let unlocked = false;
// Vault file (M6): where it is, auto-lock, a simulated conflict and the event channel.
let vaultPath = '/mock/hosts.mrmv';
/** The previous version's data folder (Mugs copied it); removed from Settings. */
let oldFolder: string | null = '/home/ja/.local/share/dev.multiremotemanager.app';
let autoLock = 15;
let fileEvents: { onmessage: (e: unknown) => void } | null = null;
const now = () => Math.floor(Date.now() / 1000);
/** The mock backups keep their dates between reads, as files do. */
const backupsFrom = now();
function mockBackups() {
  const saved: number = (window as any).__saved ?? 0;
  const none = { returns: [] as string[], disappears: [] as string[], changes: [] as string[], rest: [] as string[], restChanges: [], folders: [], more: false };
  return [
    {
      ...none, which: 'bak1', savedAt: backupsFrom - 2 * 3600 + saved, savedBy: 'ten-laptop', hosts: 12, seen: `bak1-${saved}`,
      returns: ['DC/web-stary'], changes: ['DC/web', 'AIX/aix07'],
    },
    {
      ...none, which: 'bak2', savedAt: backupsFrom - 3 * 86400, savedBy: 'biuro-pc', hosts: 11, seen: 'bak2',
      returns: ['Lab/pi', 'Lab/nas'], disappears: ['DC/web-nowy'], changes: ['DC/baza'],
      rest: ['Ustawienia domyślne', 'Polecenia', 'Mapy klawiszy', 'Foldery', 'Kolejność'],
      restChanges: [{ section: 'terminal', field: 'keepalive', from: 60, to: 30 }, { section: 'rdp', field: 'rdp_clipboard', from: true, to: false }],
      folders: [{ id: 'f1', ours: 'DC', theirs: 'DC', changes: [{ section: 'terminal', field: 'username', from: 'admin', to: 'root' }] }],
    },
    { ...none, which: 'bak3', savedAt: backupsFrom - 9 * 86400, savedBy: null, hosts: null, seen: null },
  ];
}
/** Dev helpers: `__conflict()` simulates another computer's edit, `__fileEvent(e)` any event. */
(window as any).__fileEvent = (e: unknown) => fileEvents?.onmessage(e);
(window as any).__dropFiles = (x: number, y: number, items: typeof dropped = [{ name: 'zdjecia', size: 0, dir: true }, { name: 'notatki.txt', size: 120 }]) => {
  dropped = items;
  fileEvents?.onmessage({ kind: 'dropped', token: ++dropToken, x, y });
};
let conflict: unknown = null;
/** `__launch({ kind: 'name', text: 'web' })`: a request from outside, as `mugs web` or a link. */
const launches: unknown[] = [];
let launchWatcher: { onmessage: (m: null) => void } | undefined;
(window as any).__launch = (request: unknown) => {
  launches.push(request);
  launchWatcher?.onmessage(null);
};
// `__demo()`: a host tree and shells with believable output, for the README screenshots.
(window as any).__demo = (en = false, forwards = false) => {
  const host = (name: string, address: string, protocol: 'ssh' | 'telnet' | 'rdp', username?: string): N =>
    ({ id: crypto.randomUUID(), name, folder: false, address, settings: { protocol, username, password: 'demo' }, children: [] });
  const folder = (name: string, children: N[]): N => ({ id: crypto.randomUUID(), name, folder: true, settings: {}, children });
  roots.length = 0;
  roots.push(
    folder(en ? 'Production' : 'Produkcja', [host('web-01', '10.20.1.11', 'ssh', 'deploy'), host('web-02', '10.20.1.12', 'ssh', 'deploy'), host('db-01', '10.20.2.21', 'ssh', 'postgres')]),
    folder('AIX', [host('aix-erp-01', '10.30.0.5', 'ssh', 'root'), host('aix-erp-02', '10.30.0.6', 'ssh', 'root'), host('aix-old-41', '10.30.0.41', 'telnet', 'root')]),
    folder('Windows', [host('ts-01', '10.40.0.10', 'rdp', 'admin'), host('dc-01', '10.40.0.2', 'rdp', 'admin')]),
    folder(en ? 'Network' : 'Sieć', [host('core-sw-1', '10.0.0.2', 'ssh', 'netops')]),
    host('backup-nas', '10.50.0.8', 'ssh', 'admin'),
  );
  if (forwards) roots[0].children[2].settings.sshForwards = '-L 5432:localhost:5432\n-R 8080:localhost:3000\n-D 1080';
  defaults.appearance = { fontSize: 12 };
  (window as any).__demoShell = true;
  // The folder in the SFTP panel screenshot.
  sftpFs['/var/log'] = [...['apt', 'journal', 'nginx', 'postgresql'].map((name) => ({ name, dir: true })),
    ...([['auth.log', 48_000], ['cron.log', 9_000], ['dpkg.log', 210_000], ['kern.log', 129_000], ['syslog', 378_000], ['syslog.1', 1_100_000], ['syslog.2.gz', 97_000]] as const)
      .map(([name, size]) => ({ name, size }))];
};

/** Believable output for the demo shell (`__demo()`): Linux by default, AIX for `aix-*` hosts. */
function demoShell(name: string, user: string): { banner: string; prompt: string; commands: Record<string, string> } {
  const g = (t: string) => `\x1b[32m${t}\x1b[0m`, b = (t: string) => `\x1b[1;34m${t}\x1b[0m`, y = (t: string) => `\x1b[33m${t}\x1b[0m`;
  const lines = (...l: string[]) => l.join('\r\n') + '\r\n';
  if (name.startsWith('aix')) {
    return {
      banner: lines('AIX Version 7.3', 'Last login: Mon Dec  7 22:41:08 CET 2026 on ssh from 10.10.5.23', ''),
      prompt: `${user}@${name}:/ # `,
      commands: {
        'oslevel -s': lines('7300-02-01-2346'),
        lspv: lines(
          'hdisk0      00c8a1b2d4e5f601      rootvg      active',
          'hdisk1      00c8a1b2d4e60a17      datavg      active',
          'hdisk2      00c8a1b2d4e61b33      datavg      active',
        ),
        'df -g /erp/data /erp/logs': lines(
          'Filesystem    GB blocks      Free %Used Mounted on',
          '/dev/fslv00      512.00    140.37   73% /erp/data',
          '/dev/fslv01      128.00     91.20   29% /erp/logs',
        ),
        'errpt | head -4': lines(
          'IDENTIFIER TIMESTAMP  T C RESOURCE_NAME  DESCRIPTION',
          'A924A5FC   1207221526 P S SYSPROC        SOFTWARE PROGRAM ABN',
          'D1E21BA3   1206031226 T H ent0           ETHERNET RECOVERY',
          '4B436A3D   1205130026 T H fscsi1         LINK ERROR',
        ),
      },
    };
  }
  return {
    banner: lines('Debian GNU/Linux 12 (bookworm)', 'Last login: Tue Dec  8 08:12:44 2026 from 10.10.5.23', ''),
    prompt: `${g(`${user}@${name}`)}:${b('~')}$ `,
    commands: {
      uptime: lines(' 22:47:13 up 87 days,  4:12,  2 users,  load: 0.42, 0.37, 0.31'),
      'df -h': lines(
        'Filesystem      Size  Used Avail Use% Mounted on',
        '/dev/sda1        40G   17G   21G  45% /',
        '/dev/sdb1       200G  122G   69G  64% /srv',
        'tmpfs           3.9G     0  3.9G   0% /dev/shm',
      ),
      'systemctl status nginx': lines(
        `${g('●')} nginx.service - nginx web server`,
        '     Loaded: loaded (/lib/systemd/system/nginx.service)',
        `     Active: ${g('active (running)')} since Sat 2026-09-12; 2 months ago`,
        '   Main PID: 812 (nginx)',
        '     Memory: 21.4M',
        '     CGroup: /system.slice/nginx.service',
        '             ├─812 "nginx: master process"',
        '             ├─813 "nginx: worker process"',
        '             └─814 "nginx: worker process"',
      ),
      'tail -n 3 /var/log/syslog': lines(
        `Dec  8 22:46:51 ${name} CRON[40122]: (root) CMD (backup.sh)`,
        `Dec  8 22:47:02 ${name} systemd[1]: Started logrotate.service`,
        `Dec  8 22:47:09 ${name} kernel: ${y('eth0: link up, 1000 Mbps')}`,
      ),
    },
  };
}

(window as any).__conflict = (older = false) => {
  conflict = {
    older, olderDate: false, copy: null,
    ours: { savedBy: 'ten-laptop', savedAt: now() - 120, hosts: 3 },
    theirs: { savedBy: 'biuro-pc', savedAt: now() - 60, hosts: 4 },
    seen: 'mock',
    hosts: [
      { id: '1', ours: 'DC/web-nowy', theirs: null, changes: [] },
      { id: '2', ours: null, theirs: 'AIX/aix07', changes: [] },
      { id: '3', ours: 'DC/web', theirs: 'DC/web', changes: [
        { section: 'terminal', field: 'address', from: '10.0.0.5', to: '10.0.0.50' },
        { section: 'terminal', field: 'password', from: true, to: true },
      ] },
    ],
    rest: ['Polecenia'], restChanges: [], folders: [], more: false,
  };
  fileEvents?.onmessage({ kind: 'conflict' });
};
let exists = false;
/** The terminals' (SSH, Telnet) and RDP's defaults: never a protocol, port, user or password. */
const defaults: S = {};
const rdpDefaults: S = {};
const defaultsOf = (g: Group) => (g === 'rdp' ? rdpDefaults : defaults);
const groupOf = (p?: Protocol): Group => (p === 'rdp' ? 'rdp' : 'terminal');
const roots: N[] = [];
/** Hosts from the quick connect field, by id. */
const quick = new Map<string, any>();

function path(id: string, nodes = roots, acc: N[] = []): N[] | null {
  for (const n of nodes) {
    if (n.id === id) return [...acc, n];
    const p = path(id, n.children, [...acc, n]);
    if (p) return p;
  }
  return nodes === roots && !acc.length && quick.has(id) ? [quick.get(id)] : null;
}

/** A host: own, then its group's defaults. No host: that group's defaults (or, with
 *  `skipOwn`, the built-in values under them). */
/** As `model::folder_color`: the innermost folder on `nodes` with a colour. */
const folderColor = (nodes: N[]): TabColor | undefined =>
  [...nodes].reverse().find((n) => n.folder && n.color && n.color !== 'none')?.color;
/** As `Document::color_in`: what a host in `folder` takes from its folders. */
const colorIn = (folder: string | null) => (folder ? folderColor(path(folder) ?? []) : undefined);
/** The colour of the folders around a node, over what it inherits (as `store::inherits_in`). */
function withColor(i: Inherits, c: TabColor | undefined): Inherits {
  if (c) for (const v of [i.inheritedTerminal, i.inheritedRdp]) v.look.tabColor = { value: c };
  return i;
}

function effective(id: string | null, skipOwn: boolean, group: Group = 'terminal'): EffectiveView {
  const chain: [string, S][] = [];
  if (id) {
    // Folders only group hosts (no settings of their own).
    const own = path(id)!.at(-1)!.settings;
    if (!skipOwn) chain.push(['own', own]);
    group = groupOf(own.protocol);
    chain.push(['defaults', defaultsOf(group)]);
  } else if (!skipOwn) chain.push(['defaults', defaultsOf(group)]);
  const pick = <K extends keyof S>(k: K) => chain.find(([, s]) => s[k] !== undefined);
  const proto = pick('protocol');
  const protocol = { value: (proto?.[1].protocol ?? (group === 'rdp' ? 'rdp' : 'ssh')) as Protocol };
  const port = pick('port');
  const user = pick('username');
  const val = <K extends keyof S, D>(k: K, d: D) => {
    const p = pick(k);
    return { value: p ? (p[1][k] as NonNullable<S[K]>) : d };
  };
  // "No bastion" ends the search like a bastion would, then means none. RDP never goes
  // through a bastion (as `model::resolve`).
  const jump = group === 'rdp' || pick('jump')?.[1].jump === NO_JUMP ? undefined : pick('jump');
  return {
    encoding: val('encoding', 'UTF-8') as { value: string },
    keymap: val('keymap', 'standard') as { value: KeyMap },
    legacySsh: val('legacySsh', false) as { value: boolean },
    userKnownHosts: val('userKnownHosts', false) as { value: boolean },
    sshKey: pick('sshKey') ? val('sshKey', '') as { value: string } : null,
    sshCert: pick('sshCert') ? val('sshCert', '') as { value: string } : null,
    kerberos: val('kerberos', false) as { value: boolean },
    kerberosRealm: pick('kerberosRealm') ? val('kerberosRealm', '') as { value: string } : null,
    kerberosKdc: pick('kerberosKdc') ? val('kerberosKdc', '') as { value: string } : null,
    kerberosName: pick('kerberosName') ? val('kerberosName', '') as { value: string } : null,
    kerberosDelegate: val('kerberosDelegate', false) as { value: boolean },
    kerberosFallback: val('kerberosFallback', true) as { value: boolean },
    rdpBackend: val('rdpBackend', 'builtin') as { value: RdpBackend },
    rdpClipboard: val('rdpClipboard', protocol.value !== 'vnc') as { value: boolean },
    keepalive: val('keepalive', 30) as { value: number },
    autoReconnect: val('autoReconnect', false),
    connectTimeout: val('connectTimeout', 20),
    sshCompression: val('sshCompression', false),
    loginCommands: (val('loginCommands', '') as { value: string }).value ? val('loginCommands', '') : null,
    sshForwards: (val('sshForwards', '') as { value: string }).value ? val('sshForwards', '') : null,
    bell: val('bell', 'none'),
    copyOnSelect: val('copyOnSelect', false),
    rightClickPaste: val('rightClickPaste', false),
    autoLog: val('autoLog', false),
    rdpSound: val('rdpSound', 'local'),
    rdpDrives: val('rdpDrives', false),
    rdpPrinters: val('rdpPrinters', false),
    rdpSmartCards: val('rdpSmartCards', false),
    rdpSecurityKeys: val('rdpSecurityKeys', true),
    rdpWithoutNla: val('rdpWithoutNla', false),
    rdpColors: val('rdpColors', 32),
    rdpSpeed: val('rdpSpeed', 'lan'),
    terminalType: pick('terminalType') ? val('terminalType', '') as { value: string } : null,
    screen: val('screen', { mode: 'fit' }) as { value: Screen },
    columnSwitch: val('columnSwitch', true) as { value: boolean },
    udk: val('udk', false) as { value: boolean },
    nrcs: pick('nrcs') ? (val('nrcs', 'german') as { value: Nrcs }) : null,
    answerback: pick('answerback') ? (val('answerback', '') as { value: string }) : null,
    look: (() => {
      const l = lookView(chain);
      // The tab colour: the host's own, else the nearest folder's, else the defaults'.
      const p = id ? path(id) : null;
      const above = p ? folderColor(p.slice(0, -1)) : undefined;
      const own = id && !skipOwn ? p?.at(-1)?.settings.appearance?.tabColor : undefined;
      if (above && own == null) l.tabColor = { value: above };
      return l;
    })(),
    jump: jump ? { value: { id: jump[1].jump!, name: path(jump[1].jump!)?.at(-1)?.name ?? '?' } } : null,
    protocol,
    port: { value: port ? port[1].port! : PROTOCOLS[protocol.value].port },
    portBuiltin: !port,
    username: user ? { value: user[1].username! } : null,
  };
}

function lookView(chain: [string, S][]): EffectiveView['look'] {
  const get = <K extends keyof Appearance>(k: K, d: NonNullable<Appearance[K]>) => {
    const hit = chain.find(([, s]) => s.appearance?.[k] != null);
    return { value: hit ? (hit[1].appearance![k] as NonNullable<Appearance[K]>) : d };
  };
  const opt = <K extends keyof Appearance>(k: K) => {
    const hit = chain.find(([, s]) => s.appearance?.[k] != null);
    return hit ? { value: hit[1].appearance![k] as NonNullable<Appearance[K]> } : null;
  };
  return {
    fontFamily: opt('fontFamily'), fontSize: get('fontSize', 14), colors: get('colors', { scheme: 'app' }),
    cursorStyle: get('cursorStyle', 'block'), cursorBlink: get('cursorBlink', true), scrollback: get('scrollback', 10000),
    lineHeight: get('lineHeight', 100), boldBright: get('boldBright', true), tabColor: opt('tabColor'),
  };
}
const lookValues = (l: EffectiveView['look']): LookValues => ({
  fontFamily: l.fontFamily?.value ?? null, fontSize: l.fontSize.value, colors: l.colors.value, cursorStyle: l.cursorStyle.value,
  cursorBlink: l.cursorBlink.value, scrollback: l.scrollback.value, lineHeight: l.lineHeight.value, boldBright: l.boldBright.value,
  tabColor: l.tabColor && l.tabColor.value !== 'none' ? l.tabColor.value : null,
});

function apply(s: S, i: SettingsInput) {
  const ap = i.appearance ?? {};
  if (ap.fontSize != null && (ap.fontSize < 8 || ap.fontSize > 32)) throw 'Rozmiar czcionki: 8–32.';
  if (ap.fontFamily && !/^[\p{L}\p{N} -]{1,64}$/u.test(ap.fontFamily)) throw 'Nazwa czcionki: litery, cyfry, spacje i -, najwyżej 64 znaki.';
  if (i.answerback && !/^[ -~]{0,32}$/.test(i.answerback)) throw 'Answerback: najwyżej 32 znaków ASCII, bez znaków sterujących.';
  if (i.keymap && typeof i.keymap !== 'string' && !maps.some((m) => m.id === (i.keymap as { custom: string }).custom)) throw 'Wybrana mapa klawiszy już nie istnieje.';
  const clean = Object.fromEntries(Object.entries(ap).filter(([, v]) => v != null)) as Appearance;
  if (clean.fontFamily) clean.fontFamily = clean.fontFamily.trim();
  s.appearance = Object.keys(clean).length ? clean : undefined;
  s.udk = i.udk ?? undefined;
  s.nrcs = i.nrcs ?? undefined;
  s.answerback = i.answerback || undefined;
  s.protocol = i.protocol ?? undefined;
  s.port = i.port || undefined;
  s.username = i.username?.trim() || undefined;
  if (i.password.action === 'set') s.password = i.password.value;
  if (i.password.action === 'clear') s.password = undefined;
  s.encoding = i.encoding ?? undefined;
  s.keymap = i.keymap ?? undefined;
  s.legacySsh = i.legacySsh ?? undefined;
  s.userKnownHosts = i.userKnownHosts ?? undefined;
  s.sshKey = i.sshKey?.trim() || undefined;
  const bad = (v: string | null | undefined, re: RegExp) => !!v?.trim() && !re.test(v.trim());
  if (bad(i.sshCert, /^[^\x00-\x1f]{1,1024}$/)) throw { message: 'Ścieżka do certyfikatu SSH: najwyżej 1024 znaków, bez znaków sterujących.', field: 'f-ssh-cert' };
  if (bad(i.kerberosRealm, /^[A-Za-z0-9._-]{1,255}$/)) throw { message: 'Domena Kerberos: litery, cyfry i . - _, najwyżej 255 znaków.', field: 'f-krb-realm' };
  if (bad(i.kerberosKdc, /^(\[[0-9a-fA-F:]+\]|[^\s:/]+)(:[1-9]\d{0,4})?$/)) throw { message: 'Adres KDC: host albo host:port.', field: 'f-krb-kdc' };
  if (bad(i.kerberosName, /^[^\s/@]{1,255}$/)) throw { message: 'Nazwa serwera Kerberos: nazwa hosta albo adres.', field: 'f-krb-name' };
  s.sshCert = i.sshCert?.trim() || undefined;
  s.kerberos = i.kerberos ?? undefined;
  s.kerberosRealm = i.kerberosRealm?.trim() || undefined;
  s.kerberosKdc = i.kerberosKdc?.trim() || undefined;
  s.kerberosName = i.kerberosName?.trim() || undefined;
  s.kerberosDelegate = i.kerberosDelegate ?? undefined;
  s.kerberosFallback = i.kerberosFallback ?? undefined;
  s.jump = i.jump ?? undefined;
  s.rdpBackend = i.rdpBackend ?? undefined;
  s.rdpClipboard = i.rdpClipboard ?? undefined;
  if (i.keepalive != null && i.keepalive !== 0 && !(i.keepalive >= 5 && i.keepalive <= 3600)) {
    throw { message: 'Podtrzymanie połączenia: 0 (wyłączone) albo od 5 do 3600 sekund.', field: 'f-keepalive' };
  }
  s.keepalive = i.keepalive ?? undefined;
  s.autoReconnect = i.autoReconnect ?? undefined;
  s.connectTimeout = i.connectTimeout ?? undefined;
  s.sshCompression = i.sshCompression ?? undefined;
  if (i.loginCommands && (new TextEncoder().encode(i.loginCommands).length > 1024 || /[^\P{Cc}\n\t]/u.test(i.loginCommands))) {
    throw { message: 'Polecenia po zalogowaniu: najwyżej 1024 bajtów, bez znaków sterujących.', field: 'f-login-commands' };
  }
  if (i.sshForwards) {
    const rules = parseForwards(i.sshForwards);
    const key = (r: Rule) => `${r.remote}:${listenPort(r.src)}`;
    const bad = rules.findIndex((r, n) => r.raw || n >= MAX_FORWARDS || rules.slice(0, n).some((o) => key(o) === key(r)));
    if (bad >= 0) throw { message: `Przekierowanie portów, wiersz ${bad + 1}: zapisz jako -L [adres:]port:host:port, -R [adres:]port:host:port albo -D [adres:]port (-D tylko na tym komputerze; najwyżej 16 reguł).`, field: 'f-forwards' };
  }
  const key = i.sshKey?.trim();
  if (key && ([...key].length > 1024 || /\p{Cc}/u.test(key))) {
    throw { message: 'Ścieżka do klucza SSH: najwyżej 1024 znaków, bez znaków sterujących.', field: 'f-ssh-key' };
  }
  if (ap.scrollback != null && ap.scrollback > 100000) throw { message: 'Historia: najwyżej 100000 wierszy.', field: 'f-scrollback' };
  s.loginCommands = i.loginCommands?.trim() ? i.loginCommands : undefined;
  s.sshForwards = i.sshForwards?.trim() ? i.sshForwards : undefined;
  s.bell = i.bell ?? undefined;
  s.copyOnSelect = i.copyOnSelect ?? undefined;
  s.rightClickPaste = i.rightClickPaste ?? undefined;
  s.autoLog = i.autoLog ?? undefined;
  s.rdpSound = i.rdpSound ?? undefined;
  s.rdpDrives = i.rdpDrives ?? undefined;
  s.rdpPrinters = i.rdpPrinters ?? undefined;
  s.rdpSmartCards = i.rdpSmartCards ?? undefined;
  s.rdpSecurityKeys = i.rdpSecurityKeys ?? undefined;
  s.rdpWithoutNla = i.rdpWithoutNla ?? undefined;
  s.rdpColors = i.rdpColors ?? undefined;
  s.rdpSpeed = i.rdpSpeed ?? undefined;
  const t = i.terminalType?.trim().toLowerCase();
  if (t && !/^[a-z0-9.+_-]{1,32}$/.test(t)) throw 'Typ terminala może mieć najwyżej 32 znaków: litery a–z, cyfry i - + . _';
  const sc = i.screen;
  if (sc && sc.mode !== 'fit' && !(sc.cols >= 20 && sc.cols <= 300 && sc.rows >= 5 && sc.rows <= 200)) {
    throw 'Rozmiar ekranu: kolumny 20–300, wiersze 5–200.';
  }
  s.terminalType = t || undefined;
  s.screen = sc ?? undefined;
  s.columnSwitch = i.columnSwitch ?? undefined;
}

/** Proxmox settings by host, kept apart from the tree (`node_save` must not drop them).
 *  Switches for the preview: `__proxmoxError` = 'changedCert' | 'failed', `__proxmoxRefuse` (the
 *  system window answered with no), `__proxmoxSynced` (a saved address still asks, as one from sync). */
const proxmox = new Map<string, { url: string | null; token: boolean; proxmoxHost: string | null; vm: number | null; approved: boolean }>();
const proxmoxOf = (id: string) => proxmox.get(id) ?? { url: null, token: false, proxmoxHost: null, vm: null, approved: false };
const PVE_FINGERPRINT = 'SHA256:mockpve';
const machines: ProxmoxVm[] = [
  { vm: 100, name: 'web', type: 'qemu', node: 'pve', status: 'running' },
  { vm: 101, name: 'db', type: 'qemu', node: 'pve', status: 'stopped' },
  { vm: 200, name: '', type: 'lxc', node: 'pve2', status: 'unknown' },
];
/** The questions before the token goes out, as the backend asks them. */
function proxmoxConnect(a: any) {
  const s = proxmoxOf(a.host);
  const name = path(a.host)?.at(-1)?.name ?? '';
  if (!s.url) throw { kind: 'failed', message: 'Ten host nie ma adresu Proxmoxa.' };
  if (!s.token) throw { kind: 'failed', message: 'Ten host nie ma tokenu API.' };
  const server = s.url.replace('https://', '');
  if (!s.approved) {
    if (a.approve !== 'pve:' + s.url) throw { kind: 'approve', host: name, url: s.url, server, digest: 'pve:' + s.url };
    s.approved = true;
  }
  const what = (window as any).__proxmoxError;
  if (what === 'changedCert') throw { kind: 'changedCert', server, fingerprint: 'SHA256:other', hex: 'CD:EF:01' };
  if (what === 'failed') throw { kind: 'failed', message: 'Proxmox odrzucił token.' };
  if (!knownKeys.some((k) => k.kind === 'proxmox' && k.host === server)) {
    if (a.trust !== PVE_FINGERPRINT) throw { kind: 'unknownCert', server, fingerprint: PVE_FINGERPRINT, hex: 'AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89' };
    knownKeys.push({ kind: 'proxmox', host: server, fingerprint: PVE_FINGERPRINT, name, revoked: false });
  }
}

function view(nodes: N[], above?: TabColor): TreeNode[] {
  return nodes
    .map((n) => ({
      id: n.id, name: n.name, folder: n.folder, address: n.address ?? null,
      protocol: n.folder ? null : (n.settings.protocol ?? 'ssh'),
      tabColor: n.folder ? (n.color && n.color !== 'none' ? n.color : null)
        : ((c) => (c && c !== 'none' ? c : null))(n.settings.appearance?.tabColor ?? above),
      legacySsh: !n.folder && (n.settings.protocol ?? 'ssh') === 'ssh' && (n.settings.legacySsh ?? defaultsOf('terminal').legacySsh ?? false),
      hasNotes: !!n.notes,
      proxmox: !n.folder && !!proxmox.get(n.id)?.url,
      proxmoxLinked: !n.folder && !!proxmox.get(n.id)?.proxmoxHost && proxmox.get(n.id)?.vm != null,
      children: view(n.children, (n.color !== 'none' ? n.color : undefined) ?? above),
    }));
}
/** No network here: every second direct host answers; behind a bastion no entry (unknown). */
function hostStatus(tree: TreeNode[]) {
  const all = (nodes: TreeNode[]): TreeNode[] => nodes.flatMap((n) => (n.folder ? all(n.children) : [n]));
  return Object.fromEntries(all(tree)
    .filter((n) => (effective(n.id, false).jump?.value.id ?? n.id) === n.id)
    .map((n, i) => [n.id, i % 2 === 0]));
}
const inherits = (builtinOnly: boolean): Inherits => ({
  inheritedTerminal: effective(null, builtinOnly, 'terminal'), inheritedRdp: effective(null, builtinOnly, 'rdp'),
});
const ownView = (s: S) => ({
  protocol: s.protocol ?? null, port: s.port ?? null, username: s.username ?? null, hasPassword: !!s.password,
  encoding: s.encoding ?? null, keymap: s.keymap ?? null, legacySsh: s.legacySsh ?? null, userKnownHosts: s.userKnownHosts ?? null, sshKey: s.sshKey ?? null, sshCert: s.sshCert ?? null, kerberos: s.kerberos ?? null, kerberosRealm: s.kerberosRealm ?? null, kerberosKdc: s.kerberosKdc ?? null, kerberosName: s.kerberosName ?? null, kerberosDelegate: s.kerberosDelegate ?? null, kerberosFallback: s.kerberosFallback ?? null, jump: s.jump ?? null,
  rdpBackend: s.rdpBackend ?? null, rdpClipboard: s.rdpClipboard ?? null, keepalive: s.keepalive ?? null, autoReconnect: s.autoReconnect ?? null, connectTimeout: s.connectTimeout ?? null, sshCompression: s.sshCompression ?? null, loginCommands: s.loginCommands ?? null, sshForwards: s.sshForwards ?? null, bell: s.bell ?? null, copyOnSelect: s.copyOnSelect ?? null, rightClickPaste: s.rightClickPaste ?? null, autoLog: s.autoLog ?? null, rdpSound: s.rdpSound ?? null, rdpDrives: s.rdpDrives ?? null, rdpPrinters: s.rdpPrinters ?? null, rdpSmartCards: s.rdpSmartCards ?? null, rdpSecurityKeys: s.rdpSecurityKeys ?? null, rdpWithoutNla: s.rdpWithoutNla ?? null, rdpColors: s.rdpColors ?? null, rdpSpeed: s.rdpSpeed ?? null,
  terminalType: s.terminalType ?? null, screen: s.screen ?? null, columnSwitch: s.columnSwitch ?? null,
  appearance: s.appearance ?? {}, udk: s.udk ?? null, nrcs: s.nrcs ?? null, answerback: s.answerback ?? null,
});
const group = (g: unknown): Group => {
  if (g !== 'terminal' && g !== 'rdp') throw 'Nieznana grupa ustawień domyślnych.';
  return g;
};
/** As `store::check_login`: the limits of a host's user name and password. */
function checkLogin(username: string | null | undefined, password: string | undefined) {
  if (username && [...username].length > 256) throw { message: 'Nazwa użytkownika może mieć najwyżej 256 znaków.', field: 'f-user' };
  if (username && /\p{Cc}/u.test(username)) throw { message: 'Nazwa użytkownika nie może zawierać znaków sterujących.', field: 'f-user' };
  if (password && [...password].length > 1024) throw { message: 'Hasło może mieć najwyżej 1024 znaków.', field: 'f-password' };
}

function siblings(parent: string | null): N[] {
  return parent ? path(parent)!.at(-1)!.children : roots;
}

// Fake shell: the first connection to a host asks to trust its key, then echoes input.
const trusted = new Set<string>();
/** What hosts may do by themselves on "this computer", by host (the backend keeps a digest). */
const approvals = new Map<string, string>();
/** Folders shared per host (this computer's settings). `__pickFolder = null` cancels the next dialog. */
const rdpShares = new Map<string, { path: string; write: boolean }[]>();
let pickedFolders = 0;
const shareViews = (host: string) => (rdpShares.get(host) ?? []).map((f, i, all) => {
  const base = f.path.split('/').at(-1)!;
  const before = all.slice(0, i).filter((x) => x.path.split('/').at(-1)!.toLowerCase() === base.toLowerCase()).length;
  return { name: before ? `${base} ${before + 1}` : base, path: f.path, write: f.write };
});
function changeShares(host: string, edit: (list: { path: string; write: boolean }[]) => { path: string; write: boolean }[]) {
  const list = edit([...(rdpShares.get(host) ?? [])]);
  approvals.delete(host);
  rdpShares.set(host, list);
  return shareViews(host);
}
function addShare(host: string, write: boolean) {
  const next = (window as any).__pickFolder;
  (window as any).__pickFolder = undefined;
  if (next === null) return shareViews(host);
  const path: string = next ?? `/home/ja/Dokumenty/projekt-${++pickedFolders}`;
  return changeShares(host, (l) => {
    const rest = l.filter((f) => f.path !== path);
    if (rest.length >= 8) throw 'Najwyżej 8 folderów na host.';
    return [...rest, { path, write }];
  });
}
/** As the backend: what an own map types (not its template) is asked about before connecting. */
function sendsOf(k: KeyMap): { on: string; text: string }[] {
  const m = typeof k === 'object' ? maps.find((m) => m.id === k.custom) : undefined;
  if (!m) return [];
  const all = [...m.bindings.map((b) => ({ on: b.key, a: b.action })), ...(m.buttons ?? []).map((b) => ({ on: `[${b.label}]`, a: b.action }))];
  return all.flatMap(({ on, a }) => (a.kind === 'send' ? [{ on, text: JSON.stringify(a.text).slice(1, -1) }] : a.kind === 'paste' ? [{ on, text: 'wklej schowek' }] : []));
}
const withoutSends = (r: Resolved): Resolved => ({ ...r, bindings: r.bindings.filter((b) => !['send', 'paste'].includes(b.action.kind)), buttons: r.buttons.filter((b) => !['send', 'paste'].includes(b.action.kind)) });
const shells = new Map<number, (s: string) => void>();
let nextSession = 1;
const enc = new TextEncoder();

let ykKeys: { serial: number; added: number }[] = [];
let exported: { pick: ExportPick; ui: Record<string, string> } | null = null;
/** The file's master password; a change of it makes the old one stop working (as the app). */
let masterPassword = 'Haslo-testowe-123!';
const knownKeys = [
  { kind: 'ssh', host: '[10.0.0.7]:22', fingerprint: 'SHA256:mock10.0.0.7', name: 'aix01', revoked: false },
  { kind: 'ssh', host: 'web-1', fingerprint: null, name: null, revoked: false },
  { kind: 'rdp', host: 'win01:3389', fingerprint: 'SHA256:mockrdp', name: null, revoked: false },
];

/** Slow connects in progress, by attempt number: calling one cancels it. */
const pendingOpens = new Map<number, () => void>();

const addressPort = (h: string, p: number) => (h.includes(':') ? `[${h}]:${p}` : `${h}:${p}`);

interface ImportRow { depth: number; name: string; folder: boolean; address: string | null; protocol: Protocol | null; port: number | null;
  user: string | null; hasPassword: boolean; hasNotes: boolean; via: string | null }
/** The fixed sample files of the import (the parsers are tested in Rust), as preview rows in preorder. */
function importRows(source: string): ImportRow[] {
  const rows: Partial<ImportRow>[] = source === 'mremoteng'
    ? [{ depth: 0, name: 'Produkcja', folder: true }, { depth: 1, name: 'win01', address: 'win01.corp', protocol: 'rdp', user: 'CORP\\admin', hasPassword: true, hasNotes: true },
      { depth: 1, name: 'aix01', address: '10.0.0.7', protocol: 'telnet', user: 'root', hasPassword: true }]
    : source === 'putty'
    ? [{ depth: 0, name: 'router', address: '10.0.0.1', protocol: 'telnet', port: 23 },
      { depth: 0, name: 'web', address: '10.0.0.5', protocol: 'ssh', port: 22, user: 'deploy' }]
    : source === 'rdcman'
    ? [{ depth: 0, name: 'Serwery', folder: true }, { depth: 1, name: 'dc01', address: 'dc01.corp', protocol: 'rdp', port: 3389, user: 'CORP\\admin' }]
    : [{ depth: 0, name: 'bastion', address: 'bastion.example.com', protocol: 'ssh', port: 2222 },
      { depth: 0, name: 'web', address: '10.0.0.5', protocol: 'ssh', user: 'deploy', via: 'bastion' }];
  return rows.map((r) => ({ depth: 0, name: '', address: null, protocol: null, port: null, user: null, hasPassword: false, hasNotes: false, via: null, folder: false, ...r }));
}

/** This computer's shell or a serial port: echoes what is typed. */
function openLocal(a: Record<string, any>): unknown {
  const id = nextSession++;
  const serial = a.target.kind === 'serial';
  const out = (s: string) => a.output.onmessage(enc.encode(s).buffer);
  shells.set(id, (s) => out(s === '\r' ? '\r\nlocal$ ' : s));
  setTimeout(() => out(serial ? `${a.target.port} @ ${a.target.baud}\r\n` : 'local$ '));
  return {
    id, protocol: serial ? 'serial' : 'local', keys: { bindings: [], buttons: [], rdp: [] },
    look: { fontFamily: null, fontSize: 14, colors: { scheme: 'app' }, cursorStyle: 'block', cursorBlink: true, scrollback: 10000, lineHeight: 100, boldBright: true, tabColor: null },
    udk: false, nrcs: null, answerback: null, legacySsh: false, via: [], width: null, height: null, external: false, embed: null,
    terminalType: 'xterm-256color', screen: null, columnSwitch: false, autoReconnect: false, loginCommands: null,
    bell: 'none', copyOnSelect: false, rightClickPaste: false, autoLog: false, drives: false, passwordUsed: [],
    connectedAt: now(), certValidUntil: null,
  };
}

/** A machine's console: QEMU the fake desktop, a container the fake shell. */
function proxmoxConsole(a: Record<string, any>, type: 'qemu' | 'lxc'): unknown {
  const opened = openLocal({ ...a, target: { kind: 'shell' }, output: type === 'lxc' ? a.output : { onmessage: () => {} } }) as { id: number };
  if (type === 'lxc') return { ...opened, protocol: 'proxmox' };
  shells.delete(opened.id);
  const d: Desk = { out: (b) => a.output.onmessage(b.buffer), w: 800, h: 600, mouse: { x: 0, y: 0 } };
  desks.set(opened.id, d);
  setTimeout(() => { d.out(msg(1, 0, 0, d.w, d.h)); paint(d); }, 30);
  return { ...opened, protocol: 'vnc', terminalType: null, width: d.w, height: d.h };
}

/** What of Kerberos and certificates the hops of a connection use, for the consent question. */
function signIns(ids: string[]) {
  const certFiles: { server: string; path: string }[] = [];
  const kerberos: Record<string, unknown>[] = [];
  for (const id of ids) {
    const e = effective(id, false);
    const n = path(id)!.at(-1)!;
    const server = `${n.name} · ${e.username ? e.username.value + '@' : ''}${addressPort(n.address!, e.port.value)}`;
    if (e.protocol.value === 'ssh' && e.sshCert) certFiles.push({ server, path: e.sshCert.value });
    if (e.kerberos.value && (e.protocol.value === 'ssh' || e.rdpBackend.value === 'builtin')) {
      kerberos.push({ server, realm: e.kerberosRealm?.value ?? null, kdc: e.kerberosKdc?.value ?? null, name: e.kerberosName?.value ?? null,
        delegate: e.kerberosDelegate.value, fallback: e.kerberosFallback.value });
    }
  }
  return { certFiles, kerberos };
}
/** `window.__certUntil`: when the certificate ends; otherwise a month from now, or half an hour for a path with "short". */
const certUntil = (p: string): number => (window as any).__certUntil ?? now() + (p.includes('short') ? 1800 : 30 * 86400);

let defaultKey: string | null = null;
const sshKeys = (): string[] => (window as any).__sshKeys ?? [];

/** The forwarding of each open session. `window.__tunnelFail = 'text'`: switching one on fails. */
const tunnels = new Map<number, Omit<Tunnel, 'session' | 'rule'>[]>();
function tunnelsOf(host: string, rules: string[]) {
  const at = (s: string) => (s.includes(':') ? s : `127.0.0.1:${s}`);
  return parseForwards(rules.join('\n')).filter((r) => !r.raw).map((r) => ({
    host, kind: r.remote ? 'remote' as const : r.dest ? 'local' as const : 'dynamic' as const,
    listen: at(r.src), target: r.dest || null, state: 'on' as const, error: null,
  }));
}

function openSession(a: Record<string, any>): unknown {
  const host = path(a.host)?.at(-1);
  if (!host || host.folder) throw { kind: 'failed', message: 'Połączyć można się tylko z hostem.' };
  const e = effective(a.host, false);
  if (e.protocol.value === 'vnc') return openVnc(a, host, e);
  if (e.protocol.value === 'rdp') return openRdp(a, host, e);
  // As the backend: forwarding rules and login commands run once approved, asked before connecting.
  const rules = e.protocol.value === 'ssh' ? (host.settings.sshForwards ?? '').split('\n').map((l: string) => l.trim()).filter(Boolean) : [];
  const typed: string | null = e.protocol.value === 'ssh' ? (e.loginCommands?.value ?? null) : null;
  const sends = sendsOf(e.keymap.value);
  const sign = signIns([...(e.jump && e.jump.value.id !== a.host ? [e.jump.value.id] : []), a.host]);
  if ((rules.length || typed || sends.length || sign.certFiles.length || sign.kerberos.length) && a.approve !== 'skip') {
    const digest = JSON.stringify([addressPort(host.address!, e.port.value), rules, typed, sends, sign]);
    if (a.approve === digest) approvals.set(a.host, digest);
    else if (approvals.get(a.host) !== digest) {
      throw { kind: 'confirmRun', host: host.name, hostId: a.host, address: addressPort(host.address!, e.port.value), rules, commands: typed, keys: sends, resources: [], ...sign, digest };
    }
  }
  const hops = [...(e.jump && e.jump.value.id !== a.host ? [e.jump.value.id] : []), a.host];
  // As the backend: several keys in ~/.ssh and none chosen — asked for the first SSH hop without
  // a key file and password. Keys only with `__sshKeys` (a list of paths) set in the page.
  if (defaultKey === null && sshKeys().length > 1) {
    for (const id of hops) {
      const he = effective(id, false);
      const n = path(id)!.at(-1)!;
      if ((id !== a.host || he.protocol.value === 'ssh') && !he.sshKey && !n.settings.password && !a.passwords[id] && (he.username || a.users?.[id]?.trim())) {
        throw { kind: 'chooseKey', host: n.name, hostId: id, keys: sshKeys() };
      }
    }
  }
  // As the backend: only hosts whose server checked the password (a key file logs in without it).
  const passwordUsed: string[] = [];
  for (const id of hops) {
    const n = path(id)!.at(-1)!;
    const he = effective(id, false);
    const isTarget = id === a.host;
    if (!isTarget || he.protocol.value === 'ssh') {
      if (!he.username && !a.users?.[id]?.trim()) throw { kind: 'needUser', host: n.name, hostId: id };
      // Mock key files: a path with "enc" is encrypted, its passphrase is "haslo-klucza".
      const key = he.sshKey?.value;
      if (key?.includes('enc')) {
        const pp = a.passphrases?.[id];
        if (pp !== 'haslo-klucza') throw { kind: 'keyPassphrase', host: n.name, hostId: id, wrong: pp !== undefined };
      }
      const fp = 'SHA256:mock' + n.address;
      if (!trusted.has(fp)) {
        if (a.trust[id] !== fp) throw { kind: 'unknownHostKey', host: n.name, hostId: id, fingerprint: fp, keyType: 'ED25519', address: addressPort(n.address!, he.port.value), otherKey: !!(window as any).__otherKey };
        trusted.add(fp);
      }
      if (!n.settings.password && a.passwords[id] !== 'test') {
        throw { kind: 'authFailed', host: n.name, hostId: id, triedPassword: a.passwords[id] != null, note: null };
      }
      if (!key) passwordUsed.push(id);
    }
  }
  const id = nextSession++;
  const out = (s: string) => a.output.onmessage(enc.encode(s).buffer);
  const telnet = e.protocol.value === 'telnet';
  const terminalType = e.terminalType ? (telnet ? e.terminalType.value.toUpperCase() : e.terminalType.value) : telnet ? 'XTERM' : 'xterm-256color';
  const sc = e.screen.value;
  const [cols, rows] = sc.mode === 'fixed' || sc.mode === 'locked' ? [sc.cols, sc.rows] : [a.cols, a.rows];
  // Commands: `132` / `80` switch columns (DECCOLM), `da` asks "who are you", `ruler` prints column marks,
  // `udk` programs F6 (DECUDK), `enq` asks for the answerback, `colors` prints the 16 colours.
  const commands: Record<string, string> = {
    '132': '\x1b[?3h', '80': '\x1b[?3l', da: '\x1b[c', enq: '\x05',
    udk: '\x1bP1;1|17/6563686f2075646b0d\x1b\\',
    colors: Array.from({ length: 16 }, (_, i) => `\x1b[${i < 8 ? 30 + i : 90 + i - 8}m kolor ${i} `).join('') + '\x1b[0m \x1b[1mpogrubione\x1b[0m\r\n',
    ruler: Array.from({ length: 30 }, (_, i) => String((i + 1) % 10).padStart(10, '.')).join(''),
  };
  let line = '';
  const w = window as any;
  const demo = w.__demoShell ? demoShell(host.name, e.username?.value || 'admin') : null;
  w.__writes = [];
  if (a.approve !== 'skip') tunnels.set(id, tunnelsOf(host.name, rules));
  // `__drop(id)`: the connection breaks by itself (what the backend reports as dropped).
  (w.__dropped ??= new Map()).set(id, () => { shells.delete(id); tunnels.delete(id); a.closed.onmessage('Połączenie zostało zerwane.'); });
  w.__drop = (sid: number) => w.__dropped.get(sid)?.();
  // As the backend: a closed session still reports its end, a moment later.
  ends.set(id, () => setTimeout(() => a.closed.onmessage('Sesja zamknięta.'), 200));
  // `__out(id, text)`: the server sends this.
  (w.__outs ??= new Map()).set(id, out);
  w.__out = (sid: number, text: string) => w.__outs.get(sid)?.(text);
  shells.set(id, (s) => {
    w.__writes.push(s);
    if (s.startsWith('\x1b[?') || !/^[ -~\r\x7f\x08]*$/.test(s)) return; // replies and key sequences, not typing
    for (const ch of s) {
      if (ch === '\r') {
        if (demo) {
          const c = demo.commands[line.trim()];
          line = '';
          out('\r\n' + (c ?? '') + demo.prompt);
          continue;
        }
        // `cd`: reported with OSC 7, unless `__noOsc7` (then `sftp_cwd` has to say).
        const to = /^cd (\/\S*)$/.exec(line.trim())?.[1];
        if (to) {
          w.__sftpCwd = btoa(to);
          if (!w.__noOsc7) out(`\x1b]7;file://mock${to}\x07`);
        }
        const c = commands[line.trim()];
        line = '';
        out('\r\n' + (c ?? '') + (c && c.startsWith('\x1b') ? '' : '\r\n') + 'mock$ ');
      } else {
        line += ch;
        out(ch === '\x08' ? '^H' : ch === '\x7f' ? '^?' : ch);
      }
    }
  });
  const via = hops.slice(0, -1).map((h) => path(h)!.at(-1)!.name);
  if (demo) setTimeout(() => out(demo.banner + demo.prompt), 50);
  else setTimeout(() => out(`Połączono z ${host.address} (${e.protocol.value}${via.length ? ' przez ' + via.join(' → ') : ''}, ${e.encoding.value}, TERM=${terminalType}, ${cols}x${rows})\r\nPolecenia: 132, 80, da, ruler, udk, enq, colors\r\nmock$ `), 50);
  return {
    id, protocol: e.protocol.value, keys: a.approve === 'skip' ? withoutSends(resolve(e.keymap.value)) : resolve(e.keymap.value), look: lookValues(e.look), udk: e.udk.value,
    nrcs: e.nrcs?.value ?? null, answerback: e.answerback?.value ?? null,
    legacySsh: e.legacySsh.value && e.protocol.value === 'ssh', via,
    oldOpenssh: e.protocol.value === 'ssh' && host.address?.includes('stary') ? '7.4p1' : null,
    width: null, height: null, external: false, embed: null,
    terminalType, screen: sc.mode !== 'fit' ? { cols: sc.cols, rows: sc.rows, mode: sc.mode } : null, columnSwitch: e.columnSwitch.value,
    autoReconnect: e.autoReconnect.value, loginCommands: a.approve === 'skip' ? null : typed,
    bell: e.bell.value, copyOnSelect: e.copyOnSelect.value, rightClickPaste: e.rightClickPaste.value, autoLog: e.autoLog.value,
    passwordUsed, connectedAt: now(), certValidUntil: e.protocol.value === 'ssh' && e.sshCert && a.approve !== 'skip' ? certUntil(e.sshCert.value) : null,
  };
}

function rdpExtras(e: EffectiveView) {
  // Windows' own client logs in after the tab opens: no password counts as checked.
  return { keys: resolve(e.keymap.value), look: lookValues(e.look), udk: false, nrcs: null, answerback: null, passwordUsed: [] as string[], connectedAt: now(), certValidUntil: null };
}

// Fake RDP desktop: a gradient, and a red square where the mouse button goes down.
interface Desk { out: (b: Uint8Array) => void; w: number; h: number; mouse: { x: number; y: number };
  /** The tab's receiver while the picture is in a window of its own. */
  tab?: (b: Uint8Array) => void }
/** Scaling remembered per host; speed changes and key combinations asked for. */
const rdpScalings = new Map<string, string>();
(window as any).__combos = [] as unknown[];
(window as any).__qualities = [] as unknown[];
/** The server says the link is weak (kind 9), or good again with `false`. */
(window as any).__weak = (on = true) => { for (const d of desks.values()) d.out(msg(9, on ? 1 : 0, 0, 0, 0)); };
/** A print job of the server's that did not reach the printer (kind 10, the reason as text). */
(window as any).__printFailed = (why = 'Office') => { for (const d of desks.values()) d.out(msg(10, 0, 0, 0, 0, enc.encode(why))); };
(window as any).__leaveFullscreen = () => { (window as any).__fullscreen = false; window.dispatchEvent(new Event('resize')); };
/** `__rdpImport = null`: the file picker is cancelled. */
let rdpImports = 0;
function rdpImport(parent: string | null): unknown {
  if ((window as any).__rdpImport === null) return null;
  const id = `rdp-import-${++rdpImports}`;
  const list = parent ? path(parent)?.at(-1)?.children : roots;
  if (!list) throw 'Nie ma takiego folderu.';
  list.push({ id, name: `serwer-${rdpImports}`, folder: false, address: 'serwer.example.com', children: [], settings: { protocol: 'rdp', username: 'admin' } });
  return { added: [id], failed: [{ file: 'uszkodzony.rdp', reason: 'W pliku nie ma adresu serwera.' }] };
}
const desks = new Map<number, Desk>();
const ends = new Map<number, () => void>();
const externals = new Map<number, { onmessage: (r: string) => void }>();
(window as any).__keygrab = [] as unknown[];
(window as any).__mstscExit = (id: number) => externals.get(id)?.onmessage('Połączenie zakończone.');
/** The server copies files: every RDP tab gets their list (kind 5, JSON). */
let serverList: ClipFile[] = [];
/** Counts the server's lists; a download of an older one ends (as `set_remote` does). */
let serverGen = 0;
let listShown: ClipFile[] = [];
/** The server's list to a session (kind 5); `again` = 1: told a second time, to a new receiver. */
function tellFiles(d: Desk, again: 0 | 1) {
  if (!again || listShown.length) d.out(msg(5, again, 0, 0, 0, new TextEncoder().encode(JSON.stringify(listShown))));
}
let downloading = false;
/** A download of the server's files: one at a time, ends with an error if the server copies something new. */
function mockDownload<T>(result: T): Promise<T> {
  if (downloading) return Promise.reject('Zapisywanie plików już trwa.');
  downloading = true;
  const gen = serverGen;
  return new Promise((resolve, reject) =>
    setTimeout(() => {
      downloading = false;
      if (gen !== serverGen) reject('Serwer skopiował coś nowego albo sesja została zamknięta.');
      else if ((window as any).__clipFail) reject('Serwer nie przysłał danych na czas.');
      else resolve(result);
    }, 600));
}
(window as any).__serverFiles = (copied: Partial<ClipFile>[] = [{ name: 'raport.pdf', size: 2_400_000 }, { name: 'log.txt', size: 1200 }]) => {
  const files = copied.map((f) => ({ name: '', size: 0, folder: [], is_dir: false, ...f }));
  serverList = files;
  serverGen++;
  // Like the app: a hidden name from a server is not kept hidden (`incoming_name`).
  const top = (n: string) => n.replace(/^\./, '_');
  const shown = files.map((f) => ({ ...f, name: f.folder.length ? f.name : top(f.name), folder: f.folder.map((n, i) => (i ? n : top(n))) }));
  listShown = shown;
  for (const d of desks.values()) tellFiles(d, 0);
};
(window as any).__rdpInputs = [] as unknown[];
/** The server plays a tone (44.1 kHz mono, 0.1 s) in session `id`, or in all. */
(window as any).__sound = (id?: number) => {
  const pcm = new Int16Array(4410).map((_, i) => 8000 * Math.sin(i / 16));
  for (const [k, d] of desks) if (id === undefined || k === id) d.out(msg(6, 44100, 0, 1, 0, new Uint8Array(pcm.buffer)));
};
/** The question about a security key, e.g. `__key({ step: 'pin', left: 8, wrong: false })`; `null` takes it away. */
let keyTurn = 0;
(window as any).__key = (step: object | null = { step: 'insert' }) => {
  const prompt = step && { turn: ++keyTurn, register: false, site: 'login.example.com', server: 'srv-01', account: null, ...step };
  for (const d of desks.values()) d.out(msg(8, 0, 0, 0, 0, new TextEncoder().encode(JSON.stringify(prompt))));
};
(window as any).__keyReplies = [] as unknown[];

function msg(kind: number, x: number, y: number, w: number, h: number, rgba?: Uint8Array) {
  const b = new Uint8Array(12 + (rgba?.length ?? 0));
  b[0] = kind;
  const v = new DataView(b.buffer);
  [x, y, w, h].forEach((n, i) => v.setUint16(4 + i * 2, n, true));
  if (rgba) b.set(rgba, 12);
  return b;
}

function paint(d: Desk) {
  const px = new Uint8Array(d.w * d.h * 4);
  for (let y = 0; y < d.h; y++) for (let x = 0; x < d.w; x++) {
    const i = (y * d.w + x) * 4;
    px.set([30 + (x * 60) / d.w, 60 + (y * 80) / d.h, 120, 255], i);
  }
  d.out(msg(0, 0, 0, d.w, d.h, px));
}

function openRdp(a: Record<string, any>, host: N, e: EffectiveView): unknown {
  // As the backend: this computer's smart cards (with Windows' own client also its drives and
  // printers) go to the server only as approved, asked before connecting.
  const windows = e.rdpBackend.value !== 'builtin';
  const sign = signIns([a.host]);
  const resources = ([[e.rdpSmartCards.value, 'smart-cards'], [windows && e.rdpDrives.value, 'drives'], [(windows || !WINDOWS) && e.rdpPrinters.value, 'printers']] as const)
    .filter(([on]) => on).map(([, r]) => r);
  const folders = !windows && e.rdpDrives.value ? shareViews(a.host) : [];
  if ((resources.length || folders.length || sign.kerberos.length) && a.approve !== 'skip') {
    const address = addressPort(host.address!, e.port.value);
    const digest = JSON.stringify([address, resources, folders, sign]);
    if (a.approve === digest) approvals.set(a.host, digest);
    else if (approvals.get(a.host) !== digest) throw { kind: 'confirmRun', host: host.name, hostId: a.host, address, rules: [], commands: null, resources, folders, ...sign, digest };
  }
  if (e.rdpBackend.value === 'embedded') {
    // Pretend we are on Windows: the control draws itself; the tab only places it.
    const id = nextSession++;
    externals.set(id, a.closed);
    return { id, protocol: 'rdp', keymap: 'standard', legacySsh: false, via: [], width: null, height: null, external: false, embed: id, terminalType: null, screen: null, columnSwitch: false, ...rdpExtras(e), rdpSpeed: null, rdpScaling: rdpScalings.get(a.host) ?? null };
  }
  if (e.rdpBackend.value === 'system') {
    // Pretend we are on Windows: mstsc runs in its own window, the tab only shows a panel.
    const id = nextSession++;
    externals.set(id, a.closed);
    return { id, protocol: 'rdp', keymap: 'standard', legacySsh: false, via: [], width: null, height: null, external: true, embed: null, terminalType: null, screen: null, columnSwitch: false, ...rdpExtras(e), rdpSpeed: null, rdpScaling: rdpScalings.get(a.host) ?? null };
  }
  if (!e.username) throw { kind: 'failed', message: `Ustaw nazwę użytkownika dla „${host.name}”.` };
  // For trying the screens: `__rdpFail = 'message'` refuses the next connection, `__rdpPaintDelay`
  // (ms) holds the first picture back (the "waiting for the desktop" screen).
  const fail = (window as any).__rdpFail as string | undefined;
  if (fail) { (window as any).__rdpFail = undefined; throw { kind: 'failed', message: fail }; }
  const fp = 'SHA256:mockcert' + host.address;
  if (!trusted.has(fp)) {
    if (a.trust[a.host] !== fp) throw { kind: 'unknownHostKey', host: host.name, hostId: a.host, fingerprint: fp, keyType: 'Certyfikat', address: addressPort(host.address!, e.port.value), otherKey: false };
    trusted.add(fp);
  }
  if (!host.settings.password && a.passwords[a.host] !== 'test') {
    throw { kind: 'authFailed', host: host.name, hostId: a.host, triedPassword: a.passwords[a.host] != null, note: (window as any).__authNote ?? null };
  }
  const id = nextSession++;
  const d: Desk = { out: (b) => a.output.onmessage(b.buffer), w: Math.max(200, a.cols), h: Math.max(200, a.rows), mouse: { x: 0, y: 0 } };
  desks.set(id, d);
  // `__drop(id)`, as in a terminal.
  const w = window as any;
  (w.__dropped ??= new Map()).set(id, () => {
    // Its windows close first, as the backend's do.
    d.tab?.(msg(11, 0, 0, 0, 0));
    desks.delete(id);
    a.closed.onmessage('Połączenie zostało zerwane.');
  });
  w.__drop = (sid: number) => w.__dropped.get(sid)?.();
  setTimeout(() => {
    paint(d);
    // A 12x12 green pointer with its click point in the middle.
    const p = new Uint8Array(12 * 12 * 4).map((_, k) => [40, 200, 90, 255][k % 4]);
    d.out(msg(2, 6, 6, 12, 12, p));
    if (navigator.platform.startsWith('Linux')) d.out(msg(7, 0, 0, 0, 0, new TextEncoder().encode('gstreamer1.0-plugins-bad')));
  }, (window as any).__rdpPaintDelay ?? 30);
  return { id, protocol: 'rdp', keymap: 'standard', legacySsh: false, via: [], width: d.w, height: d.h, external: false, embed: null, terminalType: null, screen: null, columnSwitch: false, ...rdpExtras(e), passwordUsed: [a.host], autoReconnect: e.autoReconnect.value, drives: folders.length > 0 && a.approve !== 'skip', rdpSpeed: e.rdpSpeed.value, rdpScaling: rdpScalings.get(a.host) ?? null };
}

/** VNC: as RDP's fake desktop. A bastion logs in by itself. An address with "mac" wants a user
 *  name (Apple's login); a saved name is approved once unless inside SSH. */
function openVnc(a: Record<string, any>, host: N, e: EffectiveView): unknown {
  const address = addressPort(host.address!, e.port.value);
  const jump = e.jump && e.jump.value.id !== a.host ? e.jump.value.id : null;
  const user = e.username?.value ?? a.users?.[a.host]?.trim();
  if (!user && host.address!.includes('mac')) throw { kind: 'needUser', host: host.name, hostId: a.host, address };
  const resources = [e.username && !jump && 'vnc-account', host.settings.rdpClipboard && 'vnc-clipboard'].filter(Boolean);
  if (resources.length && a.approve !== 'skip') {
    const digest = JSON.stringify([address, resources]);
    if (a.approve === digest) approvals.set(a.host, digest);
    else if (approvals.get(a.host) !== digest) throw { kind: 'confirmRun', host: host.name, hostId: a.host, address, rules: [], commands: null, resources, digest };
  }
  if (!host.settings.password && a.passwords[a.host] !== 'test') {
    throw { kind: 'authFailed', host: host.name, hostId: a.host, triedPassword: a.passwords[a.host] != null, note: null };
  }
  const id = nextSession++;
  const d: Desk = { out: (b) => a.output.onmessage(b.buffer), w: 800, h: 600, mouse: { x: 0, y: 0 } };
  desks.set(id, d);
  // The size first, as the backend does.
  setTimeout(() => { d.out(msg(1, 0, 0, d.w, d.h)); paint(d); }, (window as any).__rdpPaintDelay ?? 30);
  return { id, protocol: 'vnc', legacySsh: false, via: jump ? [path(jump)!.at(-1)!.name] : [], width: d.w, height: d.h, external: false, embed: null,
    terminalType: null, screen: null, columnSwitch: false, ...rdpExtras(e), passwordUsed: [a.host], rdpSpeed: null, rdpScaling: null };
}
(window as any).__vncInputs = [] as unknown[];

function rdpInput(id: number, input: any[]) {
  const d = desks.get(id);
  if (!d) throw 'Sesja jest już zamknięta.';
  for (const i of input) {
    (window as any).__rdpInputs.push(i);
    if (i.MouseMove) d.mouse = i.MouseMove;
    if (i.MouseButton?.down) {
      const s = 10, x = Math.max(0, d.mouse.x - 5), y = Math.max(0, d.mouse.y - 5);
      d.out(msg(0, x, y, s, s, new Uint8Array(s * s * 4).map((_, k) => [230, 40, 40, 255][k % 4])));
    }
  }
}

/** Addons: the official two and repositories on a pretend GitHub. `window.__addonFail = 'text'`:
 *  fetching and reading fail; `window.__addonNewer = true`: `ktos/dysk` has a new commit;
 *  `__addonRequires = ['docker']` / `__addonDenied = true`: what a view answers;
 *  `__addonConfirm = true`: a terminal asks for consent first; `__addonSlow = ms`: a text comes late. `__addonTerminals` counts opened ones. */
const L = (pl: string, en: string) => ({ pl, en });
type AddonDef = Pick<Addon, 'name' | 'source' | 'verified' | 'version' | 'commit' | 'interval' | 'views'>;
const act = (id: string, label: Label, extra: Partial<AddonAction> = {}): AddonAction => ({ id, label, row: true, output: null, params: [], ...extra });
const addonDef = (from: AddonFrom): AddonDef => {
  const base = { verified: true, version: '2', commit: null };
  const view = (id: string, label: Label, extra: Partial<AddonViewDef> = {}): AddonViewDef => ({ id, label, meters: [], columns: [], actions: [], ...extra });
  const kind = from.kind === 'installed' ? addonList.find((a) => a.id === from.id)?.source : from.kind === 'builtin' ? from.name : from.repo;
  if (kind === 'monitor') return { ...base, source: kind, name: L('Monitor zasobów', 'Resource monitor'), interval: 5, views: [view('resources', L('Zasoby', 'Resources'), {
    meters: [{ id: 'cpu', label: L('Procesor', 'CPU') }, { id: 'ram', label: L('Pamięć', 'Memory') }, { id: 'disk', label: L('Dysk', 'Disk') }] })] };
  if (kind === 'docker') return { ...base, source: kind, name: L('Docker', 'Docker'), interval: 10, views: [
    view('containers', L('Kontenery', 'Containers'), { columns: [L('Nazwa', 'Name'), L('Obraz', 'Image'), L('Stan', 'Status')], actions: [
      act('start', L('Uruchom', 'Start')), act('stop', L('Zatrzymaj', 'Stop')),
      act('logs', L('Logi', 'Logs'), { output: 'text', params: [{ id: 'lines', label: L('Linie', 'Lines'), options: ['100', '1000'], default: null }, { id: 'since', label: L('Od', 'Since'), options: null, default: '1h' }] }),
      act('shell', L('Powłoka', 'Shell'), { output: 'terminal' }),
      act('prune', L('Sprzątnij', 'Prune'), { row: false }),
    ] }),
    view('images', L('Obrazy', 'Images'), { columns: [L('Obraz', 'Image')] }),
  ] };
  const repo = String(kind).replace(/^https:\/\/github\.com\//, '');
  if (!/^[\w-]+\/[\w.-]+$/.test(repo)) throw 'Podaj repozytorium jako właściciel/nazwa.';
  const newer = !!(window as any).__addonNewer;
  return { ...base, name: L('Miejsce na dysku', 'Disk space'), source: repo, verified: false, version: newer ? '2' : '1', commit: (newer ? 'b' : 'a').repeat(40), interval: 30,
    views: [view('main', L('Miejsce na dysku', 'Disk space'), { meters: [{ id: 'disk', label: L('Dysk /', 'Disk /') }] })] };
};
const oldPassword = 'Ten plik jest zaszyfrowany hasłem, które na tym komputerze zastąpiono już nowszym. Może to być przywrócona stara kopia (np. z historii wersji synchronizacji). Odblokuj aktualnym hasłem albo otwórz mimo to, jeśli to zamierzone.';

/** As the backend: what the page names must be in the approved add-on. */
function addonTarget(a: Record<string, any>, terminal: boolean) {
  const x = addonList.find((y) => y.id === a.id);
  if (!x || x.state !== 'ready') throw 'Dodatek czeka na zatwierdzenie.';
  const view = x.views.find((v) => v.id === (a.view ?? x.views[0].id));
  const action = view?.actions.find((y) => y.id === a.action);
  if (!action || !x.control || (action.output === 'terminal') !== terminal || action.row !== (a.row != null)) throw 'Tej akcji nie wolno wykonać.';
  const params: string[] = a.params ?? [];
  if (params.length !== action.params.length || !action.params.every((p, i) => new RegExp(`^(?:${PARAM})$`, 'v').test(params[i]) && (!p.options || p.options.includes(params[i])))) throw 'Nieprawidłowy parametr.';
  return action;
}
let addonList: Addon[] = [];
let addonAsked: { digest: string; def: AddonDef } | null = null;
const containers = [
  { id: '3f2a9c1b7d40', name: 'web', image: 'nginx:1.27', up: true },
  { id: '9be01d44a2c7', name: 'baza', image: 'postgres:17', up: true },
  { id: 'c07719ee5f13', name: 'kopia-nocna', image: 'alpine:3.21', up: false },
];

export function mockInvoke(cmd: string, a: Record<string, any> = {}, options?: { headers: Record<string, string> }): unknown {
  const need = () => { if (!unlocked) throw 'Plik z hostami jest zablokowany.'; };
  switch (cmd) {
    case 'diagnostics_report': return 'Mugs 0.0.0\n1 ssh.network\n';
    case 'app_version': return (window as any).__version ?? '0.8.0';
    // `window.__fullscreenFail = 'text'` refuses; `window.__leaveFullscreen()`: the system's own exit.
    case 'window_is_fullscreen': return !!(window as any).__fullscreen;
    case 'window_set_fullscreen':
      if ((window as any).__fullscreenFail) throw (window as any).__fullscreenFail;
      (window as any).__fullscreen = a.on;
      setTimeout(() => window.dispatchEvent(new Event('resize')));
      return;
    case 'window_attention': (window as any).__attention = ((window as any).__attention ?? 0) + 1; return null;
    case 'set_language': return;
    case 'launch_watch': launchWatcher = a.onRequest; return;
    case 'launch_next': need(); return launches.shift() ?? null;
    case 'vault_status': return { path: vaultPath, exists, backups: false, unlocked, inAppFolder: vaultPath.startsWith('/mock/'), migrationError: (window as any).__migrationError ?? null, sessionsEpoch: (window as any).__sessionsEpoch ?? 0 };
    case 'vault_create':
      if (!strongEnough(a.password)) throw WEAK_PASSWORD;
      masterPassword = a.password; exists = unlocked = true; return;
    // A simulated YubiKey (serial 12345678): `window.__noYubikey = true` unplugs it.
    case 'known_keys_list': need(); return knownKeys.map((k, i) => ({ ...k, line: i + 1 }));
    case 'known_keys_remove': {
      need();
      const i = a.line - 1;
      if (knownKeys[i]?.host !== a.host || knownKeys[i]?.fingerprint !== a.fingerprint) throw 'Plik kluczy zmienił się w międzyczasie. Odśwież listę i spróbuj ponownie.';
      knownKeys.splice(i, 1);
      return;
    }
    case 'yubikey_list': return ykKeys.map((k) => ({ ...k, current: true }));
    case 'yubikey_add': {
      need();
      // As the app: the master password first, before the key is asked.
      if (a.password !== masterPassword) throw 'Obecne hasło jest nieprawidłowe.';
      return new Promise((resolve, reject) => setTimeout(() => {
        if ((window as any).__noYubikey) return reject('YubiKey: nie znaleziono YubiKeya (podłącz klucz)');
        if (ykKeys.some((k) => k.serial === 12345678)) return reject('YubiKey 12345678 jest już dodany.');
        ykKeys.push({ serial: 12345678, added: Math.floor(Date.now() / 1000) });
        resolve(12345678);
      }, 800));
    }
    case 'yubikey_remove': ykKeys = ykKeys.filter((k) => k.serial !== a.serial); return;
    case 'vault_unlock_yubikey':
      return new Promise((resolve, reject) => setTimeout(() => {
        if ((window as any).__noYubikey) return reject('YubiKey: nie znaleziono YubiKeya (podłącz klucz)');
        if (!ykKeys.length) return reject('Do tego pliku nie dodano YubiKeya. Odblokuj hasłem.');
        if ((window as any).__oldCopy && !a.acceptOld) return reject(oldPassword);
        unlocked = true;
        resolve(undefined);
      }, 800));
    // `window.__damaged = true`: the main file does not open, a copy does (password as usual).
    case 'vault_copies':
      return (window as any).__damaged && a.password === masterPassword
        ? [{ which: 'last-seen', savedBy: 'pracownia', savedAt: Math.floor(Date.now() / 1000) - 3600, hosts: 12 }] : [];
    case 'vault_restore':
      if (a.password !== masterPassword) throw 'Ta kopia już się nie otwiera tym hasłem.';
      (window as any).__damaged = false; unlocked = true; return;
    // `window.__noBackups = true`: a file never saved twice.
    // `window.__saved = 1`: another save moved the copies along.
    case 'vault_backups': {
      need();
      if ((window as any).__noBackups) return [];
      return mockBackups();
    }
    case 'vault_restore_backup': {
      need();
      if (a.password !== masterPassword) throw 'Obecne hasło jest nieprawidłowe.';
      const copy = mockBackups().find((b) => b.which === a.which);
      if (!copy?.seen) throw 'Tej kopii nie da się otworzyć.';
      if (copy.seen !== a.seen) throw 'Plik z hostami lub kopie zmieniły się w międzyczasie. Wybierz jeszcze raz.';
      return;
    }
    case 'vault_unlock':
      if ((window as any).__damaged) throw 'Nieprawidłowe hasło albo uszkodzony plik.';
      if (a.password !== masterPassword) throw 'Nieprawidłowe hasło albo uszkodzony plik.';
      // `window.__oldCopy = true` simulates a copy sealed with a replaced password.
      if ((window as any).__oldCopy && !a.acceptOld) {
        throw oldPassword;
      }
      unlocked = true; return;
    case 'vault_lock':
      // Open sessions keep running behind the lock screen; their logs stop.
      unlocked = false;
      logStopped?.onmessage('Zapis sesji przerwany: plik z hostami został zablokowany.');
      logStopped = null;
      return;
    case 'session_open': {
      need();
      ((window as any).__multimon ??= []).push(a.multimon);
      // A host whose address has "wolny" takes 30 s to connect, unless cancelled.
      const n = path(a.host)?.at(-1);
      if (!n?.address?.includes('wolny')) return openSession(a);
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => { pendingOpens.delete(a.attempt); try { resolve(openSession(a)); } catch (e) { reject(e); } }, 30000);
        pendingOpens.set(a.attempt, () => { clearTimeout(timer); reject({ kind: 'cancelled' }); });
      });
    }
    case 'quick_host': {
      const id = `quick-${a.user ?? ''}@${a.address}:${a.port ?? ''}`;
      quick.set(id, { id, name: a.address, folder: false, address: a.address, children: [], settings: { protocol: a.protocol, port: a.port ?? (a.protocol === 'ssh' ? 22 : a.protocol === 'rdp' ? 3389 : 23), username: a.user } });
      return id;
    }
    case 'serial_ports': return ['/dev/ttyUSB0'];
    case 'session_open_local': return openLocal(a);
    case 'window_notify': ((window as any).__notes ??= []).push([a.title, a.body]); return;
    case 'window_notify_test': ((window as any).__notes ??= []).push(['Mugs', 'test']); return;
    case 'session_cancel': pendingOpens.get(a.attempt)?.(); pendingOpens.delete(a.attempt); return;
    case 'clipboard_text': return (window as any).__clip ?? navigator.clipboard.readText();
    case 'clipboard_set': (window as any).__clip = a.text; return;
    case 'session_write': need(); shells.get(a.id)?.(a.data); return;
    // `window.__notShown = true`: the session's encoding changes anything beyond ASCII.
    case 'session_as_sent':
      need();
      return (window as any).__notShown && /[^\x00-\x7f]/.test(a.text) ? a.text.replace(/[^\x00-\x7f]/g, '?') : null;
    case 'session_send_shown':
      need();
      if ((window as any).__notShown && /[^\x00-\x7f]/.test(a.text)) throw 'Kodowanie tej sesji zmieniłoby tekst przy wysyłaniu.';
      shells.get(a.id)?.(a.text);
      return;
    case 'session_resize': {
      ((window as any).__sizes ??= []).push([a.cols, a.rows]);
      const d = desks.get(a.id);
      // As the backend: the tab of a desktop in its own window does not size it.
      if (d && !d.tab) { d.w = a.cols; d.h = a.rows; d.out(msg(1, 0, 0, d.w, d.h)); paint(d); }
      return;
    }
    case 'session_ack': return;
    // Locked: only letting go of held keys, as the backend.
    case 'rdp_input': {
      const input = unlocked ? a.input : (a.input as unknown[]).filter((i) => i === 'ReleaseAll');
      if (!input.length) need();
      return rdpInput(a.id, input);
    }
    // Locked: only letting go, as the backend.
    case 'vnc_input': {
      const releases = (i: any) => i === 'ReleaseAll' || i.Key?.down === false || i.MouseButton?.down === false;
      const input = unlocked ? a.input : (a.input as unknown[]).filter(releases);
      if (!input.length) need();
      (window as any).__vncInputs.push(...input);
      return rdpInput(a.id, input);
    }
    case 'rdp_save_files':
      if (!serverList.length) throw 'Serwer nie ma teraz plików w schowku.';
      return mockDownload({ count: serverList.filter((f) => !f.is_dir).length, folder: '/home/test/Pobrane' });
    case 'rdp_clipboard_sync':
      (window as any).__clipboardSyncs = ((window as any).__clipboardSyncs ?? 0) + 1;
      // `window.__offerFail = 'text'`: files copied here cannot be offered.
      if ((window as any).__offerFail) throw (window as any).__offerFail;
      return;
    case 'rdp_security_key':
      need();
      if (a.turn !== keyTurn) return;
      (window as any).__keyReplies.push(a.reply);
      if (a.reply === 'cancel') (window as any).__key(null);
      // As a key with PIN 1234.
      else if (a.reply.pin) (window as any).__key(a.reply.pin === '1234' ? { step: 'touch' } : { step: 'pin', left: 7, wrong: true });
      else (window as any).__key({ step: 'touch' });
      return;
    case 'rdp_window_open': {
      need();
      const d = desks.get(a.id);
      if (!d) throw 'To działa tylko we wbudowanym kliencie pulpitu zdalnego.';
      if (!d.tab) {
        // No second window in a browser: the picture just leaves the tab (frame 11).
        const tab = (d.tab = d.out);
        d.out = () => {};
        tab(msg(11, 1, 0, 0, 0));
      }
      return;
    }
    case 'rdp_window_attach': {
      need();
      const [id, d] = [...desks].filter(([, x]) => x.tab).at(-1) ?? [];
      if (!d) throw 'To okno nie ma sesji.';
      d.out = (b) => a.output.onmessage(b.buffer);
      d.out(msg(1, 0, 0, d.w, d.h));
      paint(d);
      tellFiles(d, 1);
      return { id, title: 'ts-01', host: '', rdp: [], rdpSpeed: 'lan', rdpScaling: null, filesClipboard: device.rdpFilesClipboard,
        drives: false, maxFileGb: device.rdpMaxFileGb, maxTotalGb: device.rdpMaxTotalGb };
    }
    // `window.__monitors = true`: this computer has two monitors.
    case 'rdp_monitors': need(); return !!(window as any).__monitors;
    case 'rdp_monitors_open': {
      need();
      const d = desks.get(a.id);
      if (d && !d.tab) {
        const tab = (d.tab = d.out);
        d.out = () => {};
        tab(msg(11, 1, 0, 0, 0));
      }
      return;
    }
    // A browser has no second window: nothing to save for it, nor to mute in it.
    case 'rdp_window_scaling':
    case 'rdp_muted': need(); return;
    case 'rdp_window_close': {
      const d = desks.get(a.id);
      if (d?.tab) {
        d.out = d.tab;
        delete d.tab;
        d.out(msg(11, 0, 0, 0, 0));
        d.out(msg(1, 0, 0, d.w, d.h));
        paint(d);
        tellFiles(d, 1);
      }
      return;
    }
    case 'rdp_keygrab': (window as any).__keygrab.push(a.id); return;
    case 'rdp_visible': {
      ((window as any).__visible ??= []).push([a.id, a.visible]);
      const d = desks.get(a.id);
      // Seen again: the whole desktop comes.
      if (d && a.visible) paint(d);
      return;
    }
    case 'rdp_combo': need(); (window as any).__combos.push([a.id, a.combo]); return;
    case 'rdp_quality': {
      need();
      const d = desks.get(a.id);
      if (!d) throw 'Sesja jest już zamknięta.';
      (window as any).__qualities.push([a.id, a.speed]);
      // The process connects again: the desktop comes anew.
      setTimeout(() => { d.out(msg(1, 0, 0, d.w, d.h)); paint(d); }, 200);
      return;
    }
    case 'settings_rdp_scaling':
      need();
      if (a.mode === 'fit') rdpScalings.delete(a.host);
      else rdpScalings.set(a.host, a.mode);
      return;
    case 'rdp_import': need(); return rdpImport(a.parent);
    case 'rdp_folders': need(); return shareViews(a.host);
    case 'rdp_folder_add': need(); return addShare(a.host, a.write);
    case 'rdp_folder_set': need(); return changeShares(a.host, (l) => l.map((f, i) => (i === a.index ? { ...f, write: a.write } : f)));
    case 'rdp_folder_remove': need(); return changeShares(a.host, (l) => l.filter((_, i) => i !== a.index));
    case 'rdp_graphics_cards': return [
      { name: 'Intel', plugin: 'va', present: true, package: 'gst-plugin-va', command: 'sudo pacman -S gst-plugin-va' },
      { name: 'NVIDIA', plugin: 'nvcodec', present: false, package: 'gst-plugins-bad-libs', command: 'sudo pacman -S gst-plugins-bad-libs' },
    ];
    // Nothing is shown while the file is locked (as the backend).
    case 'rdp_embed_place': ((window as any).__embed ??= []).push([a.handle, unlocked ? a.rect : null, a.desktop, a.focus]); return;
    case 'vault_events': fileEvents = a.events; return;
    case 'vault_activity': (window as any).__activity = ((window as any).__activity ?? 0) + 1; return;
    case 'vault_conflict': need(); return conflict;
    case 'vault_resolve':
      need();
      if (!conflict) throw 'Nie ma konfliktu do rozstrzygnięcia.';
      conflict = null; return;
    case 'settings_get': return { vaultPath, local: vaultPath.startsWith('/mock/'), autoLockMinutes: autoLock, ...device, oldFolder };
    case 'old_data_remove': need(); oldFolder = null; return null;
    case 'settings_folder':
      if (a.kind === 'log') device.logFolder = a.clear ? null : '/home/ja/Zapisy';
      else device.downloadFolder = a.clear ? null : '/home/ja/Pobrane';
      return a.kind === 'log' ? device.logFolder : device.downloadFolder;
    case 'settings_rdp_files':
      if (![a.maxFileGb, a.maxTotalGb].every(Number.isInteger) || a.maxFileGb < 1 || a.maxFileGb > 64 || a.maxTotalGb < 1 || a.maxTotalGb > 256 || a.maxTotalGb < a.maxFileGb)
        throw 'Limity: najwyżej od 1 do 64 GB na plik i od 1 do 256 GB razem, a razem nie mniej niż na plik.';
      Object.assign(device, { rdpFilesClipboard: a.clipboard, rdpMaxFileGb: a.maxFileGb, rdpMaxTotalGb: a.maxTotalGb });
      return null;
    case 'rdp_clip_files':
      // Only the focused session; automatic only up to 2 GB (as the backend).
      if ((window as any).__keygrab.at(-1) !== a.id) throw 'Sesja nie ma fokusu, użyj Zapisz…';
      if (!serverList.length) throw 'Serwer nie ma teraz plików w schowku.';
      if (serverList.reduce((t, f) => t + f.size, 0) > 2 * 2 ** 30) throw 'Ponad 2 GB: użyj Zapisz…';
      return mockDownload(serverList.filter((f) => !f.is_dir).length);
    case 'settings_confirm_quit': device.confirmQuit = a.on; return null;
    case 'settings_update_check': device.updateCheck = a.on; return null;
    case 'settings_host_check':
      need();
      if (![0, 1, 5, 15].includes(a.minutes)) throw 'Niedozwolony czas sprawdzania hostów.';
      device.hostCheckMinutes = a.minutes; return null;
    case 'host_status': return unlocked && device.hostCheckMinutes ? hostStatus(view(roots)) : null;
    case 'update_check':
      if ((window as any).__offline) throw 'Nie udało się sprawdzić, czy jest nowa wersja.';
      return device.updateCheck ? ((window as any).__newVersion ?? null) : null;
    case 'update_open': (window as any).__releasePage = true; return null;
    case 'app_quit': (window as any).__quit = true; return null;
    // The preview's address picks the system: ?os=windows|macos|linux, &custom=0 (the system's bar).
    case 'window_chrome': {
      const q = new URLSearchParams(location.search);
      const system = sessionStorage.getItem('mock.systemTitlebar');
      return { os: q.get('os') ?? 'linux', custom: q.get('custom') !== '0', systemTitlebar: system ? system === '1' : q.get('custom') === '0' };
    }
    case 'set_system_titlebar': sessionStorage.setItem('mock.systemTitlebar', a.on ? '1' : '0'); return null;
    case 'window_minimize': (window as any).__minimized = true; return null;
    case 'window_toggle_maximize': {
      const w = window as any;
      w.__maximized = !w.__maximized;
      window.dispatchEvent(new Event('resize'));
      return null;
    }
    case 'window_is_maximized': return !!(window as any).__maximized;
    case 'window_close': {
      const sessions = shells.size + desks.size;
      if (sessions && device.confirmQuit !== false) fileEvents?.onmessage({ kind: 'quitAsked', sessions });
      else (window as any).__quit = true;
      return null;
    }
    case 'session_log_auto':
      if (!unlocked) throw 'Plik z hostami jest zablokowany: odblokuj go, aby to zrobić.';
      if (!shells.has(a.id)) throw 'Sesja jest już zamknięta.';
      if (!device.logFolder) throw 'Ustaw folder zapisów: Ustawienia → Program.';
      logStopped = a.stopped;
      return `${device.logFolder}/${a.name}.log`;
    case 'settings_auto_lock':
      if (![0, 5, 15, 30, 60].includes(a.minutes)) throw 'Niedozwolony czas automatycznej blokady.';
      autoLock = a.minutes; return;
    case 'vault_move': need(); vaultPath = a.local ? '/mock/hosts.mrmv' : '/home/ja/Sync/hosts.mrmv'; return true;
    case 'vault_open_other': unlocked = false; shells.clear(); vaultPath = '/home/ja/Sync/hosts.mrmv'; exists = true; return true;
    case 'vault_new_location':
      if (exists) throw 'Plik z hostami już istnieje.';
      vaultPath = a.local ? '/mock/hosts.mrmv' : '/home/ja/Sync/hosts.mrmv'; return true;
    case 'vault_start_over': {
      const old = vaultPath;
      unlocked = exists = false; shells.clear(); roots.length = 0; vaultPath = `/mock/hosts-${now()}-1.mrmv`;
      return old;
    }
    // `window.__staleDeleteFails = true`: the copies cannot be removed.
    case 'vault_delete_stale_backups':
      need();
      if ((window as any).__staleDeleteFails) throw 'Nie udało się usunąć kopii.';
      (window as any).__staleBackups = [];
      return null;
    case 'link_open':
      if (!/^https?:\/\//i.test(a.url)) throw 'Można otworzyć tylko adres http lub https.';
      (window as any).__link = a.url; return null;
    case 'vault_change_password':
      need();
      if (!strongEnough(a.new)) throw WEAK_PASSWORD;
      if (a.current !== masterPassword) throw 'Obecne hasło jest nieprawidłowe.';
      masterPassword = a.new;
      ykKeys = []; // they hold the old key (`change_key`)
      // `window.__staleBackups = ['hosts.mrmv.bak1']`: copies that could not be re-encrypted.
      return { warning: null, stale: (window as any).__staleBackups ?? [] };
    // The simulated YubiKey 12345678 stands in for the old password (touch: 0.8 s).
    case 'vault_change_password_yubikey':
      need();
      if (!strongEnough(a.new)) throw WEAK_PASSWORD;
      return new Promise((resolve, reject) => setTimeout(() => {
        if ((window as any).__noYubikey) return reject('YubiKey: nie znaleziono YubiKeya (podłącz klucz)');
        if (!ykKeys.some((k) => k.serial === 12345678)) return reject('YubiKey 12345678 nie jest dodany do tego pliku przy obecnym haśle.');
        masterPassword = a.new;
        ykKeys = [];
        resolve({ warning: null, stale: (window as any).__staleBackups ?? [] });
      }, 800));
    case 'keymaps_get':
      need();
      return {
        maps: JSON.parse(JSON.stringify(maps)), vtKeys: VT_KEYS,
        templates: (['xterm', 'vt100', 'vt220', 'vt320', 'aixterm', 'sco'] as Template[]).map((tp) => ({ template: tp, bindings: template(tp) })),
      };
    case 'keymap_save': {
      need();
      const m = a.map as KeyMapDef & { id: string | null };
      if (!m.name.trim() || m.name.trim().length > 64) throw 'Nazwa mapy jest pusta albo dłuższa niż 64 znaków.';
      for (const [i, x] of m.bindings.entries()) {
        if (x.action.kind === 'terminal' && !VT_KEYS.includes(x.action.key)) throw `Nieznany klawisz terminala: ${x.action.key}`;
        if (x.action.kind === 'send' && new TextEncoder().encode(x.action.text).length > 256) throw 'Ciąg może mieć najwyżej 256 bajtów.';
        if (m.bindings.slice(0, i).some((o) => sameKey(o, x))) throw `Klawisz ${x.key} (z tymi samymi modyfikatorami) jest przypisany dwa razy.`;
      }
      for (const p of m.buttons ?? []) if (!p.label.trim()) throw 'Etykieta przycisku jest pusta albo dłuższa niż 24 znaków.';
      const id = m.id ?? crypto.randomUUID();
      const def = { ...JSON.parse(JSON.stringify(m)), id, name: m.name.trim() };
      const i = maps.findIndex((x) => x.id === id);
      if (i >= 0) maps[i] = def; else maps.push(def);
      return id;
    }
    case 'keymap_delete': {
      need();
      if (!maps.some((m) => m.id === a.id)) throw 'Ta mapa klawiszy już nie istnieje.';
      maps = maps.filter((m) => m.id !== a.id);
      const clear = (s: S) => { if (typeof s.keymap === 'object' && s.keymap.custom === a.id) s.keymap = undefined; };
      clear(defaults);
      clear(rdpDefaults);
      const walk = (ns: N[]) => ns.forEach((n) => { clear(n.settings); walk(n.children); });
      walk(roots);
      return;
    }
    // Imports: a fixed sample (the parsers are tested in Rust); mRemoteNG asks for a password.
    case 'export_save': {
      need();
      if (a.current !== masterPassword) throw 'Obecne hasło jest nieprawidłowe.';
      if (!strongEnough(a.password)) throw WEAK_PASSWORD;
      for (const id of a.pick.nodes ?? []) if (!path(id)) throw 'Element nie istnieje.';
      exported = { pick: a.pick, ui: a.ui };
      return true;
    }
    case 'import_pick': if (a.source === 'mugs') return '/home/ja/mugs-export.mugs'; if (a.source === 'putty') return '/home/ja/putty.reg'; if (a.source === 'rdcman') return '/home/ja/serwery.rdg'; return a.source === 'mremoteng' ? 'C:\\Users\\ja\\AppData\\Roaming\\mRemoteNG\\confCons.xml' : '/home/ja/.ssh/config.d/praca';
    case 'import_preview': {
      need();
      if (a.source === 'mugs') {
        const base = { hash: 'h1', more: false, skipped: [], mugs: null };
        // As the backend: only what differs from here; the file's parts follow the last export made here.
        const changes = [
          ...((exported?.pick.defaults ?? true) ? [
            { section: 'terminal', field: 'password', from: null, to: null },
            { section: 'terminal', field: 'legacy_ssh', from: null, to: true },
            { section: 'terminal', field: 'screen', from: { mode: 'fit' }, to: { mode: 'fixed', cols: 132, rows: 40 } },
            { section: 'terminal', field: 'appearance.colors', from: { scheme: 'app' }, to: { scheme: 'dracula' } },
            { section: 'terminal', field: 'keymap', from: 'vt100', to: { custom: 'AIX (import)' } },
            { section: 'rdp', field: 'rdp_sound', from: 'local', to: 'off' },
            { section: 'rdp', field: 'new_field', from: 1, to: 2 },
          ] : []),
          ...((exported?.pick.program ?? true) ? [
            { section: 'program', field: 'rdpMaxFileGb', from: 4, to: 8 },
            { section: 'program', field: 'confirmQuit', from: false, to: true },
          ] : []),
        ];
        if (a.password !== 'Eksport1!') return { ...base, rows: [], hosts: 0, folders: 0, passwords: a.password ? 'wrongPassword' : 'needPassword' };
        const rows = importRows(a.source).map(({ depth, name, folder, address, protocol, port, user, hasPassword, hasNotes, via }, i) =>
          ({ depth, name, folder, address, protocol, port, user, hasPassword, hasNotes, via, exists: i === 1 }));
        return {
          ...base, rows, hosts: rows.filter((r) => !r.folder).length, folders: rows.filter((r) => r.folder).length, passwords: 'read',
          // The parts follow the last export made here.
          mugs: {
            keymaps: exported?.pick.keymaps === false ? [] : [{ name: 'AIX', exists: true }],
            snippets: exported?.pick.snippets === false ? [] : [{ name: 'df', exists: false, text: 'df -g\nerrpt -a', enter: true }],
            addons: (exported?.pick.program ?? true) ? [{ name: 'ktos/dysk', exists: addonList.some((x) => x.source === 'ktos/dysk') }] : [],
            changes, defaults: changes.some((c) => c.section !== 'program'), program: changes.some((c) => c.section === 'program'),
            ui: exported ? exported.ui : { language: 'en', terminalPaste: 'now', notify: '{"bell":true,"quietSecs":30}', shortcuts: '{"broadcast":["Ctrl+Shift+KeyB"]}', theme: '{"name":"dracula"}' },
          },
        };
      }
      if (a.source === 'mremoteng' && a.password !== 'mR3m-wlasne') {
        return { hash: 'h1', rows: [], more: false, hosts: 0, folders: 0, skipped: [], passwords: a.password ? 'wrongPassword' : 'needPassword' };
      }
      const rows = importRows(a.source);
      return {
        hash: 'h1', more: false, hosts: rows.filter((r) => !r.folder).length, folders: rows.filter((r) => r.folder).length,
        rows: rows.map(({ depth, name, folder, address, protocol, port, user, hasPassword, hasNotes, via }) =>
          ({ depth, name, folder, address, protocol, port, user, hasPassword, hasNotes, via, exists: false })),
        skipped: a.source === 'mremoteng' ? [{ name: 'vnc01', why: 'protokół VNC nie jest obsługiwany' }]
          : a.source === 'putty' ? [{ name: 'web', why: 'proxy pominięte (host łączy się bez niego)' }]
          : a.source === 'rdcman' ? [{ name: 'dc01', why: 'pominięta brama usług pulpitu zdalnego' }]
          : [{ name: 'Match', why: 'pominięte bloki Match: 1' }],
        passwords: a.source === 'mremoteng' ? 'read' : a.source === 'rdcman' ? 'unsupported' : 'none',
      };
    }
    case 'import_apply': {
      need();
      if ((a.folder == null) === (a.parent == null) && !(a.source === 'mugs' && a.folder == null)) throw 'Wybierz istniejący folder albo podaj nazwę nowego.';
      if (a.hash !== 'h1') throw 'Plik zmienił się od podglądu. Wczytaj go jeszcze raz.';
      const rows = importRows(a.source);
      const keep = a.selected == null ? null : new Set<number>(a.selected);
      if (keep && !keep.size && a.source !== 'mugs') throw 'Zaznacz co najmniej jeden host.';
      if (keep && [...keep].some((i) => !rows[i] || rows[i].folder)) throw 'Zaznaczenie nie pasuje do pliku. Wczytaj go jeszcze raz.';
      // Rows in preorder: a folder takes the rows below it with a greater depth.
      const ids = new Map<string, string>();
      const via = new Map<N, string>();
      const build = (from: number, depth: number): [N[], number] => {
        const out: N[] = [];
        let i = from;
        while (i < rows.length && rows[i].depth === depth) {
          const r = rows[i];
          if (r.folder) {
            const [children, next] = build(i + 1, depth + 1);
            if (children.length || !keep) out.push({ id: crypto.randomUUID(), name: r.name, folder: true, settings: {}, children });
            i = next;
          } else {
            if (!keep || keep.has(i)) {
              const n: N = { id: crypto.randomUUID(), name: r.name, folder: false, address: r.address!, settings: { protocol: r.protocol!, port: r.port ?? undefined, username: r.user ?? undefined }, children: [] };
              ids.set(r.name, n.id);
              if (r.via) via.set(n, r.via);
              out.push(n);
            }
            i++;
          }
        }
        return [out, i];
      };
      const [nodes] = build(0, 0);
      // Imported addons come without their text or any consent.
      if (a.source === 'mugs' && a.take?.program && !addonList.some((x) => x.source === 'ktos/dysk')) {
        addonList.push({ id: crypto.randomUUID(), name: null, source: 'ktos/dysk', verified: false, version: null, commit: 'a'.repeat(40), state: 'needsApproval', control: false, interval: 30, views: [] });
      }
      if (a.source === 'mugs' && a.take?.snippets) snippets.push({ id: crypto.randomUUID(), name: 'df', text: 'df -g\nerrpt -a', enter: true });
      // A bastion that was left out: no bastion set.
      for (const [n, name] of via) n.settings.jump = ids.get(name);
      if (a.parent != null) {
        const target = path(a.parent)?.at(-1);
        if (!target) throw 'Element nie istnieje.';
        if (!target.folder) throw 'Elementy można umieszczać tylko w folderach.';
        target.children.push(...nodes);
        return a.parent;
      }
      if (a.folder == null) {
        roots.push(...nodes);
        return null;
      }
      const name = String(a.folder).trim();
      if (!name || name.length > 200) throw 'Nazwa folderu jest pusta albo za długa.';
      const top: N = { id: crypto.randomUUID(), name, folder: true, settings: {}, children: nodes };
      roots.push(top);
      return top.id;
    }
    // SFTP: a small fake server folder tree; names are plain UTF-8 here (base64 like the real thing).
    case 'sftp_list': {
      if (!shells.has(a.id)) throw 'Sesja jest już zamknięta.';
      const path = (a.path ? unb64(a.path) : '/home/admin') + (a.child ? (a.path === btoa('/') ? '' : '/') + unb64(a.child) : '');
      const entries = sftpFs[path];
      if (!entries) throw 'Nie ma takiego pliku albo folderu.';
      const parent = path === '/' ? null : path.slice(0, path.lastIndexOf('/')) || '/';
      return {
        path: b64(path), shown: path, parent: parent && b64(parent), more: entries.length > 10_000,
        entries: entries.slice(0, 10_000).map((e) => ({ raw: b64(e.name), name: e.name, dir: !!e.dir, link: false, size: e.dir ? null : (e.size ?? 0), modified: 1764770000 })),
      };
    }
    case 'sftp_pick_download': return 1;
    case 'sftp_download': {
      // A slow one stays half way through its first file.
      const slow = !!(window as any).__sftpMs;
      for (let i = 0; i < (slow ? 1 : a.names.length); i++) a.progress.onmessage({ file: unb64(a.names[i]), index: i, count: a.names.length, ...(slow ? { done: 671088640, total: 1073741824 } : { done: 1, total: 1 }) });
      const result = { saved: a.names.length, folder: '/home/ja/Pobrane', skipped: [] };
      // `__sftpMs`: a slow transfer, to see the queue.
      const ms = (window as any).__sftpMs;
      return ms ? new Promise((done, stop) => {
        const timer = setTimeout(() => done(result), ms);
        stopDownload = () => { clearTimeout(timer); stopDownload = null; stop('Przerwano.'); };
      }) : result;
    }
    case 'sftp_pick_upload': sftpPicked = [{ name: 'raport.txt', size: 2048 }]; return { batch: 1, name: 'raport.txt', count: 1 };
    // `__dropFiles(x, y, items)`: what was dropped, taken by the panel under the point.
    case 'sftp_take_drop': {
      if (a.token !== dropToken || !dropped.length) throw 'Nie ma czego wysłać (dowiązania są pomijane).';
      sftpPicked = dropped;
      dropped = [];
      return { batch: 1, name: sftpPicked[0].name, count: sftpPicked.length };
    }
    case 'sftp_offer': {
      need();
      const items = (a.entries as { path: string; dir: boolean; size: number }[]).map((e) => ({ name: e.path, size: e.size, dir: e.dir }));
      if (!items.length) throw 'Nie ma czego wysłać.';
      offers.set(++offerBatch, items);
      const top = items.filter((i) => !i.name.includes('/'));
      return { batch: offerBatch, name: top[0].name, count: top.length };
    }
    case 'sftp_chunk': {
      const [batch, item, offset] = ['mugs-batch', 'mugs-item', 'mugs-offset'].map((h) => Number(options!.headers[h]));
      if (!feed || feed.batch !== batch || feed.item !== item) throw 'Przesyłanie tego pliku już nie trwa.';
      const n = (a as unknown as Uint8Array).length;
      if (offset !== feed.at || !n || n > 1 << 20 || offset + n > feed.size) throw 'Zła porcja pliku.';
      feed.at += n;
      if (feed.at === feed.size) feed.done();
      return null;
    }
    case 'sftp_forget': offers.delete(a.batch); return null;
    case 'sftp_upload': {
      const dir = unb64(a.dir);
      const list = sftpFs[dir] ?? [];
      const offered = offers.get(a.batch);
      const picked = offered?.filter((p) => !p.name.includes('/')) ?? sftpPicked;
      const exists = picked.filter((p) => list.some((e) => e.name === p.name)).map((p) => p.name);
      if (exists.length && !a.replace) return { sent: 0, exists: exists.slice(0, 5), total: exists.length };
      const finish = () => {
        for (const p of picked) if (!list.some((e) => e.name === p.name)) list.push({ name: p.name, size: p.size, dir: p.dir });
        const sent = (offered ?? picked).filter((p) => !p.dir).length;
        if (offered) offers.delete(a.batch);
        else sftpPicked = [];
        return { sent, exists: [], total: 0 };
      };
      if (!offered) return finish();
      return (async () => {
        const count = offered.filter((p) => !p.dir).length;
        let index = 0;
        try {
          for (const [item, p] of offered.entries()) {
            if (p.dir) continue;
            if (p.size) {
              await new Promise<void>((done, stop) => {
                feed = { batch: a.batch, item, at: 0, size: p.size, done, stop };
                a.progress.onmessage({ file: p.name, index, count, done: 0, total: p.size, want: item });
              });
            }
            index++;
          }
          return finish();
        } finally {
          feed = null;
          offers.delete(a.batch);
        }
      })();
    }
    case 'sftp_cancel': feed?.stop('Przerwano.'); stopDownload?.(); return null;
    case 'sftp_mkdir':
    case 'sftp_rename':
    case 'sftp_remove': {
      if (!shells.has(a.id)) throw 'Sesja jest już zamknięta.';
      const dir = unb64(a.dir);
      const list = sftpFs[dir];
      if (!list) throw 'Nie ma takiego pliku albo folderu.';
      const at = (name: string) => `${dir === '/' ? '' : dir}/${name}`;
      const made: string | null = cmd === 'sftp_mkdir' ? a.name : cmd === 'sftp_rename' ? a.to : null;
      if (made !== null && (!made || made === '.' || made === '..' || made.includes('/'))) throw 'Niedozwolona nazwa.';
      if (made !== null && list.some((e) => e.name === made)) throw 'Taka nazwa już istnieje.';
      if (cmd === 'sftp_mkdir') {
        list.push({ name: a.name, dir: true });
        sftpFs[at(a.name)] = [];
        return null;
      }
      const name = unb64(cmd === 'sftp_rename' ? a.from : a.name);
      const entry = list.find((e) => e.name === name);
      if (!entry) throw 'Nie ma takiego pliku albo folderu.';
      if (cmd === 'sftp_remove') {
        if (sftpFs[at(name)]?.length) throw 'Folder nie jest pusty.';
        list.splice(list.indexOf(entry), 1);
        delete sftpFs[at(name)];
        return null;
      }
      entry.name = a.to;
      for (const key of Object.keys(sftpFs)) {
        if (key !== at(name) && !key.startsWith(at(name) + '/')) continue;
        sftpFs[at(a.to) + key.slice(at(name).length)] = sftpFs[key];
        delete sftpFs[key];
      }
      return null;
    }
    case 'addons_list': need(); return {
      installed: structuredClone(addonList),
      builtin: (['monitor', 'docker'] as const).filter((n) => !addonList.some((x) => x.source === n)).map((name) => ({ name, label: addonDef({ kind: 'builtin', name }).name })),
    };
    case 'addon_preview': {
      need();
      if ((window as any).__addonFail) throw (window as any).__addonFail;
      const from = a.from as AddonFrom;
      const def = addonDef(from);
      const key = def.source;
      const old = addonList.find((x) => x.source === key);
      addonAsked = { digest: crypto.randomUUID(), def };
      const shown = (label: Label | null, lines: string[], extra: Partial<AddonPreview['commands'][number]> = {}) => ({ label, lines, requires: null, output: null, params: [], ...extra });
      return {
        digest: addonAsked.digest, name: def.name, owner: def.verified ? 'Mugs' : def.source.split('/')[0], source: def.source, verified: def.verified,
        version: def.version, commit: def.commit, sha256: (def.commit?.[0] ?? '7').repeat(64), unchanged: !!old && old.commit === def.commit,
        commands: def.views.flatMap((v) => [
          shown(v.label, key === 'docker' ? [`docker ps -a --format 'row\\t{{.ID}}\\t{{.Names}}'`] : ["df -kP / | awk 'NR==2{…}'"],
            { requires: key === 'docker' ? { Darwin: ['docker'], Linux: ['docker'] } : { Linux: ['awk', 'df'] } }),
          ...v.actions.map((x) => shown(x.label, [`docker ${x.id} "$1"`], { output: x.output, params: x.params })),
        ]),
        hasActions: def.views.some((v) => v.actions.length),
      };
    }
    case 'addon_install': {
      need();
      if (!addonAsked || addonAsked.digest !== a.digest) throw 'Ten podgląd jest już nieaktualny.';
      const { def } = addonAsked;
      addonAsked = null;
      const got: Addon = { ...def, id: addonList.find((x) => x.source === def.source)?.id ?? crypto.randomUUID(), state: 'ready', control: !!a.control && def.views.some((v) => v.actions.length) };
      addonList = [...addonList.filter((x) => x.source !== def.source), got];
      return structuredClone(got);
    }
    case 'addon_remove': need(); addonList = addonList.filter((x) => x.id !== a.id); return;
    case 'addon_view': case 'addon_action': {
      need();
      if (!shells.has(a.session)) throw 'Sesja jest już zamknięta.';
      const x = addonList.find((y) => y.id === a.id);
      if (!x || x.state !== 'ready') throw 'Dodatek czeka na zatwierdzenie.';
      const w = window as any;
      if (cmd === 'addon_action') {
        const action = addonTarget(a, false);
        (w.__addonActions ??= []).push({ view: a.view, action: a.action, row: a.row, params: a.params });
        if (action.output === 'text' && (w.__addonSlow ?? 0)) return new Promise((r) => setTimeout(() => r('slow'), w.__addonSlow));
        if (action.output === 'text') return `<b>${a.action}</b> ${a.params.join(' ')}\nGET /  200\n`;
        const c = containers.find((y) => y.id === a.row);
        if (c) c.up = a.action !== 'stop';
        return null;
      }
      (w.__addonReads ??= []).push(x.source);
      if (w.__addonFail) throw w.__addonFail;
      const view = x.views.find((v) => v.id === a.view);
      if (!view) throw 'Tej akcji nie wolno wykonać.';
      const none = { requires: null, denied: false, meters: [], rows: [], more: false };
      if (w.__addonRequires) return { ...none, requires: w.__addonRequires };
      if (w.__addonDenied) return { ...none, denied: true };
      const GB = 1024 ** 3;
      return {
        ...none,
        meters: view.meters.map((m) => m.id === 'cpu' ? { id: m.id, value: w.__cpu ?? 12 + (Date.now() / 1000 % 30 | 0), max: 100, unit: '%' }
          : m.id === 'ram' ? { id: m.id, value: 5.4 * GB, max: 16 * GB, unit: 'B' } : { id: m.id, value: 71 * GB, max: 98 * GB, unit: 'B' }),
        rows: !view.columns.length ? [] : view.id === 'images' ? containers.map((c) => ({ id: c.id, state: 'off', cells: [c.image] }))
          : containers.map((c, i) => ({ id: c.id, state: !c.up ? 'off' : i ? 'warn' : 'ok', cells: [c.name, c.image, c.up ? 'Up 3 hours' : 'Exited (0) 2 days ago'] })),
      };
    }
    case 'addon_terminal': {
      need();
      if (!shells.has(a.session)) throw { kind: 'failed', message: 'Sesja jest już zamknięta.' };
      try { addonTarget(a, true); } catch (e) { throw { kind: 'failed', message: String(e) }; }
      const w = window as any;
      if (w.__addonConfirm && !a.approve) {
        throw { kind: 'confirmRun', host: 'Terminal dodatku', hostId: '', address: '', rules: [], commands: null, keys: [{ on: 'F1', text: 'ls\r' }], resources: [], digest: 'addon-keys' };
      }
      w.__addonTerminals = (w.__addonTerminals ?? 0) + 1;
      // A shell like this computer's, told as the add-on's.
      const opened = openLocal({ target: { kind: 'shell' }, output: a.output }) as { id: number };
      ends.set(opened.id, () => setTimeout(() => a.closed.onmessage('Sesja zamknięta.'), 200));
      return { ...opened, protocol: 'addon' };
    }
    case 'sftp_cwd': return (window as any).__sftpCwd ?? null;
    case 'snippets_get': need(); return snippets.map((s) => ({ ...s, approved: snippetApproved(s), digest: snippetDigest(s), version: 1 }));
    case 'snippet_approve': {
      need();
      const s = snippets.find((y) => y.id === a.id);
      if (!s) throw 'To polecenie już nie istnieje.';
      if (snippetDigest(s) !== a.digest) throw 'Polecenie zmieniło się. Sprawdź je jeszcze raz.';
      snippetApprovals.set(s.id, a.digest);
      return;
    }
    case 'snippet_save': {
      need();
      const x = a.snippet;
      if (!x.name.trim() || x.name.trim().length > 64) throw 'Nazwa: 1–64 znaków, bez znaków niewidocznych.';
      if (!x.text || x.text.length > MAX_SNIPPET_TEXT || /[\x00-\x08\x0b-\x1f\x7f]/.test(x.text.replace(/\r\n/g, '\n'))) {
        throw 'Polecenie: 1–4096 bajtów, bez znaków sterujących (poza nową linią i tabulatorem).';
      }
      if (x.target && !path(x.target)) throw 'Wybrany host albo folder już nie istnieje.';
      const id = x.id ?? crypto.randomUUID();
      const def = { id, name: x.name.trim(), text: x.text.replace(/\r\n/g, '\n'), enter: x.enter, target: x.target };
      const i = snippets.findIndex((y) => y.id === id);
      // As the backend: a rename alone does not approve a command not agreed to, and a change
      // approves only from a form loaded from this version (the mock has one).
      const old = snippets[i];
      const changed = !!old && (old.text !== def.text || old.enter !== def.enter || (old.target ?? null) !== (def.target ?? null));
      const approve = !old || (changed ? x.version === 1 : snippetApproved(old));
      if (i >= 0) snippets[i] = def;
      else if (x.id) throw 'To polecenie już nie istnieje.';
      else snippets.push(def);
      if (approve) snippetApprovals.set(id, snippetDigest(def));
      return id;
    }
    case 'connection_notes_get':
      need();
      return [...(path(a.host)?.at(-1)?.connectionNotes ?? [])].reverse();
    case 'connection_note_add': {
      need();
      const n = path(a.host)?.at(-1);
      if (!n || n.folder) throw 'Najpierw zapisz hosta.';
      if (!a.text.trim()) throw 'Notatka jest pusta.';
      if (new TextEncoder().encode(a.text).length > 4096) throw 'Notatka jest za długa (najwyżej 4 KB).';
      if ((n.connectionNotes?.length ?? 0) >= 200) throw 'Host ma już 200 notatek: usuń którąś.';
      if (a.connectedAt > now()) throw 'Czas połączenia jest z przyszłości.';
      const id = crypto.randomUUID();
      (n.connectionNotes ??= []).push({ id, text: a.text, at: now(), connectedAt: a.connectedAt });
      return id;
    }
    case 'connection_note_delete': {
      need();
      const n = path(a.host)?.at(-1);
      const i = n?.connectionNotes?.findIndex((c) => c.id === a.id) ?? -1;
      if (i < 0) throw 'Ta notatka już nie istnieje.';
      n!.connectionNotes!.splice(i, 1);
      return;
    }
    // `window.__certState`: another state than "ok" for a host with a certificate path.
    case 'ssh_cert_status': {
      need();
      // `window.__certFound = path`: found beside the key, none set.
      const p = effective(a.host, false).sshCert?.value ?? (window as any).__certFound;
      const state = (window as any).__certState ?? 'ok';
      return p ? { path: p, validUntil: state === 'expired' ? now() - 3600 : certUntil(p), state } : null;
    }
    case 'pick_ssh_cert': return '/home/ja/.ssh/id_ed25519-cert.pub';
    case 'host_ca_add': {
      need();
      if (!/^[^\s]+$/.test(a.pattern)) throw 'Wzorzec serwerów: bez spacji.';
      if (!/^(ssh|ecdsa|sk)-\S+ [A-Za-z0-9+/=]+( .*)?$/.test(a.key)) throw 'To nie jest klucz publiczny SSH.';
      knownKeys.push({ kind: 'ca', host: a.pattern, fingerprint: 'SHA256:mockca' + a.pattern, name: null, revoked: false });
      return;
    }
    case 'snippet_delete':
      need();
      if (!snippets.some((y) => y.id === a.id)) throw 'To polecenie już nie istnieje.';
      snippets = snippets.filter((y) => y.id !== a.id);
      return;
    case 'session_look': need(); return lookValues(effective(a.host, false).look);
    case 'session_log':
      if (a.on && !unlocked) throw 'Plik z hostami jest zablokowany: odblokuj go, aby to zrobić.';
      if (!shells.has(a.id)) throw 'Sesja jest już zamknięta.';
      logStopped = a.on ? a.stopped : null;
      return a.on ? '/home/ja/sesja.log' : null;
    case 'tunnels_list': need(); return [...tunnels].flatMap(([session, list]) => list.map((t, rule) => ({ session, rule, ...t })));
    case 'tunnel_set': {
      need();
      const t = tunnels.get(a.session)?.[a.rule];
      if (!t) throw 'Sesja jest już zamknięta.';
      const fail: string | null = a.on ? ((window as any).__tunnelFail ?? null) : null;
      Object.assign(t, { state: fail ? 'error' : a.on ? 'on' : 'off', error: fail });
      return null;
    }
    case 'session_close':
      if (shells.delete(a.id)) ends.get(a.id)?.();
      ends.delete(a.id); tunnels.delete(a.id); desks.delete(a.id); externals.delete(a.id); return;
    case 'tree': need(); return view(roots);
    case 'proxmox_settings': {
      need();
      const s = proxmoxOf(a.host);
      return { version: 1, url: s.url, hasToken: s.token, proxmoxHost: s.proxmoxHost, vm: s.vm };
    }
    case 'proxmox_settings_save': {
      need();
      const url = a.url?.trim().replace(/\/+$/, '') || null;
      if (url && !/^https:\/\/(\[[0-9a-fA-F:]+\]|[^\s/:@?#]+)(:\d{1,5})?$/.test(url)) throw 'Adres Proxmoxa musi mieć postać https://host:port.';
      if (a.token.action === 'set' && !/^[^!\s]+@[^!\s]+![^=\s]+=\S+$/.test(a.token.value)) throw 'Token API musi mieć postać użytkownik@realm!nazwa=sekret.';
      if (a.vm != null && !(a.vm >= 100 && a.vm <= 999999999)) throw 'Numer maszyny to liczba od 100 do 999999999.';
      // Saved here: the address is approved on this computer.
      proxmox.set(a.host, { url, token: a.token.action === 'set' || (a.token.action === 'keep' && proxmoxOf(a.host).token), proxmoxHost: a.proxmoxHost, vm: a.vm, approved: !(window as any).__proxmoxSynced });
      return;
    }
    case 'proxmox_vms': need(); proxmoxConnect(a); return machines.map((v) => ({ ...v }));
    // `window.__proxmoxAddresses = { addresses, reason }` for another answer.
    case 'proxmox_addresses': {
      need();
      proxmoxConnect(a);
      if (machines.find((m) => m.vm === a.vm)?.status === 'stopped') return { addresses: [], reason: 'notRunning' };
      return (window as any).__proxmoxAddresses ?? { addresses: ['10.0.0.5', '192.168.1.5', 'fd00::5'], reason: null };
    }
    // `window.__proxmoxSlow`: the console takes 30 s, unless cancelled.
    case 'proxmox_console': {
      need();
      proxmoxConnect(a);
      const v = machines.find((m) => m.vm === a.vm);
      if (!v) throw { kind: 'failed', message: `Proxmox nie pokazuje maszyny nr ${a.vm}.` };
      if (v.status === 'stopped') throw { kind: 'failed', message: 'Maszyna jest wyłączona.' };
      if (!(window as any).__proxmoxSlow) return proxmoxConsole(a, v.type);
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => { pendingOpens.delete(a.attempt); resolve(proxmoxConsole(a, v.type)); }, 30000);
        pendingOpens.set(a.attempt, () => { clearTimeout(timer); reject({ kind: 'cancelled' }); });
      });
    }
    case 'proxmox_power': {
      need();
      proxmoxConnect(a);
      if ((window as any).__proxmoxRefuse) return false;
      const v = machines.find((m) => m.vm === a.vm);
      if (!v) throw { kind: 'failed', message: `Proxmox nie pokazuje maszyny nr ${a.vm}.` };
      v.status = a.action === 'start' ? 'running' : 'stopped';
      return true;
    }
    case 'node_details': {
      need();
      const n = path(a.id)?.at(-1);
      if (!n) throw 'Element nie istnieje.';
      const own = ownView(n.settings);
      if (n.folder) own.appearance.tabColor = n.color ?? null; // a folder's only setting
      return { name: n.name, folder: n.folder, address: n.address ?? null, notes: n.notes ?? '', own, ...withColor(inherits(false), folderColor(path(a.id)!.slice(0, -1))) };
    }
    case 'settings_ssh_default_key': need(); return { keys: sshKeys(), chosen: defaultKey };
    case 'settings_ssh_default_key_set':
      need();
      if ((window as any).__keyFails) { (window as any).__keyFails = false; throw 'Nie ma takiego klucza w ~/.ssh.'; }
      if (a.choice && !sshKeys().includes(a.choice)) throw 'Nie ma takiego klucza w ~/.ssh.';
      defaultKey = a.choice;
      return;
    case 'defaults_get':
      need();
      return { name: '', folder: true, address: null, notes: '', own: ownView(defaultsOf(group(a.group))), ...inherits(true) };
    case 'inherited_for_new': {
      need();
      // Folders carry no settings: a new node gets its group's defaults, wherever it goes.
      if (a.parent && !path(a.parent)) throw 'Folder nie istnieje.';
      return withColor(inherits(false), colorIn(a.parent ?? null));
    }
    case 'node_save': {
      need();
      const i: NodeInput = a.input;
      // As `store::SaveError`: the message and the form field it is about.
      if (!i.name.trim()) throw { message: 'Nazwa jest pusta albo za długa.', field: 'f-name' };
      if (!i.folder && !i.address?.trim()) throw { message: 'Adres jest pusty, za długi albo zawiera spacje.', field: 'f-address' };
      if (i.settings.answerback && !/^[ -~]{0,32}$/.test(i.settings.answerback)) {
        throw { message: 'Answerback: najwyżej 32 znaków ASCII, bez znaków sterujących.', field: 'f-answerback' };
      }
      let n = i.id ? path(i.id)!.at(-1)! : null;
      if (!n) {
        n = { id: crypto.randomUUID(), name: '', folder: i.folder, settings: {}, children: [] };
        siblings(i.parent).push(n);
      }
      if (new TextEncoder().encode(i.notes ?? '').length > MAX_NOTES) throw { message: 'Opis jest za długi (najwyżej 16 KB).', field: 'f-notes' };
      n.name = i.name.trim();
      n.notes = (i.notes ?? '').replace(/\r\n?/g, '\n');
      if (!i.folder) n.address = i.address!.trim();
      if (n.folder) {
        n.settings = {}; // folders only group hosts, with a colour
        n.color = i.settings.appearance?.tabColor && i.settings.appearance.tabColor !== 'none' ? i.settings.appearance.tabColor : undefined;
      }
      else {
        apply(n.settings, i.settings);
        n.settings.protocol ??= 'ssh'; // every host has its protocol
      }
      return n.id;
    }
    case 'defaults_save': {
      need();
      const g = group(a.group);
      const i: SettingsInput = a.settings;
      // As `store::check_defaults`: only a host has these.
      const field = i.protocol ? 'f-protocol' : i.port ? 'f-port' : i.username?.trim() ? 'f-user' : i.password?.action === 'set' ? 'f-password' : null;
      if (field) throw { message: 'Protokół, port, użytkownika i hasło ustawia się przy hoście, nie w ustawieniach domyślnych.', field };
      apply(defaultsOf(g), i);
      delete defaultsOf(g).appearance?.tabColor; // as `strip_host_only`: a host's or a folder's
      return;
    }
    case 'defaults_set_rdp_backend':
      need();
      if (!['builtin', 'system', 'embedded'].includes(a.backend)) throw `unknown variant \`${a.backend}\``;
      defaultsOf('rdp').rdpBackend = a.backend;
      return;
    // "Zapisz w hoście": the user name and/or password only, nothing comes back.
    case 'node_save_login': {
      need();
      const username = (a.username as string | null | undefined)?.trim() || undefined;
      const pw = a.password as { action: string; value?: string } | null | undefined;
      if (pw?.action === 'clear') throw { message: 'Tu hasło można tylko zapisać, nie usunąć.', field: 'f-password' };
      checkLogin(username, pw?.action === 'set' ? pw.value : undefined);
      const n = path(a.id)?.at(-1);
      if (!n) throw 'Element nie istnieje.';
      if (n.folder) throw 'Dane logowania zapisuje się tylko w hoście.';
      if (username) n.settings.username = username;
      if (pw?.action === 'set') n.settings.password = pw.value;
      return null;
    }
    case 'node_delete': {
      need();
      const p = path(a.id)!;
      const list = siblings(p.length > 1 ? p[p.length - 2].id : null);
      list.splice(list.indexOf(p.at(-1)!), 1); return;
    }
    case 'pick_ssh_key': return '/home/ja/.ssh/id_ed25519';
    case 'font_faces': return []; // the browser sees installed fonts itself
    case 'system_fonts':
      // The browser cannot list fonts: the usual ones that this computer has.
      return ['AtkynsonMono Nerd Font Mono', 'JetBrainsMono Nerd Font Mono', 'FiraCode Nerd Font Mono', 'DejaVu Sans Mono',
        'Liberation Mono', 'Hack', 'Fira Code', 'Cascadia Mono', 'Consolas', 'Courier New'].filter(fontInstalled);
    case 'node_duplicate': {
      need();
      const p = path(a.id);
      if (!p) throw 'Nie ma takiego elementu.';
      const renew = (n: N): N => ({ ...n, id: crypto.randomUUID(), connectionNotes: undefined, children: n.children.map(renew) });
      const copy = renew(JSON.parse(JSON.stringify(p.at(-1)!)));
      copy.name = `${copy.name.slice(0, 192)} (kopia)`;
      const list = siblings(p.length > 1 ? p[p.length - 2].id : null);
      list.splice(list.indexOf(p.at(-1)!) + 1, 0, copy);
      return copy.id;
    }
    case 'node_move': {
      need();
      if (a.parent && path(a.parent)!.some((n) => n.id === a.id)) throw 'Folderu nie można przenieść do niego samego.';
      if (a.before === a.id) return;
      const p = path(a.id)!;
      const from = siblings(p.length > 1 ? p[p.length - 2].id : null);
      from.splice(from.indexOf(p.at(-1)!), 1);
      const to = siblings(a.parent);
      const at = a.before ? to.findIndex((n) => n.id === a.before) : -1;
      to.splice(at < 0 ? to.length : at, 0, p.at(-1)!); return;
    }
    case 'node_sort': {
      need();
      const keyOf: Record<string, (n: N) => string> = {
        name: (n) => n.name.toLowerCase(), 'name-desc': (n) => n.name.toLowerCase(),
        address: (n) => (n.address ?? '').toLowerCase(), protocol: (n) => String(['ssh', 'telnet', 'rdp', 'vnc'].indexOf(effective(n.id, false).protocol.value)),
      };
      if (!keyOf[a.by]) throw 'Nieznany sposób sortowania.';
      // Numbers by value (srv2 < srv10), like `model::natural_cmp`.
      const cmp = (p: string, q: string) => p.localeCompare(q, undefined, { numeric: true });
      const sortList = (list: N[]) => {
        list.sort((x, y) => Number(!x.folder) - Number(!y.folder)
          || (x.folder || y.folder ? cmp(x.name, y.name) * (a.by === 'name-desc' ? -1 : 1)
            : cmp(keyOf[a.by](x), keyOf[a.by](y)) * (a.by === 'name-desc' ? -1 : 1) || cmp(x.name, y.name)));
        if (a.recursive) list.forEach((n) => n.folder && sortList(n.children));
      };
      sortList(siblings(a.parent));
      return;
    }
  }
  throw `mock: unknown command ${cmd}`;
}

/** Dev helper: the same backend the app uses, for scripted checks in the browser. */
(window as any).__mock = mockInvoke;
