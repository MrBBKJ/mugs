<script lang="ts" module>
  import type { Protocol, ProxmoxAddresses } from './api';
  /** A new host for a Proxmox machine: what is known of it, and the link to save with it. */
  export type HostPreset = ProxmoxAddresses & { name: string; protocol: Protocol; proxmoxHost: string; vm: number };
  export type EditorMode =
    | { kind: 'edit'; id: string }
    | { kind: 'new'; folder: boolean; parent: string | null; preset?: HostPreset }
    | { kind: 'defaults' };
</script>

<script lang="ts">
  import { fromAction } from 'svelte/attachments';
  import { slideMark, still } from './motion';
  import { onMount, tick, untrack } from 'svelte';
  import { BELLS, RDP_COLORS as COLORS, SOUNDS, SPEEDS,
    api, CURSOR_STYLES, MAX_NOTES, NO_JUMP, ENCODINGS, KEYMAPS, keymapFrom, keymapName, keymapValue, NRCS, PROTOCOLS,
    RDP_BACKENDS, RESIZE_MODES, SCREEN_LIMITS, screenText, type ResizeMode, TERMINAL_GROUPS, TERMINAL_TYPE_PATTERN, TERMINAL_TYPES, TERMINAL_UNSUPPORTED,
    type Appearance, type Colors, type CursorStyle, type EffectiveView, type Group, type Inherits, type KeyMapDef, type Nrcs,
    type Bell, type CertStatus, type RdpBackend, when, type RdpSound, type RdpSpeed, type Scheme, type Screen, type SettingsInput, type TabColor,
  } from './api';
  import { BASE_FONT, fontInstalled, fontStack, palette, SCHEME_NAMES, TAB_COLORS } from './vt';
  import { loadFont } from './fonts';
  import { splitAddress } from './address';
  import { MAC, WINDOWS } from './combo';
  import { changedViews, foldLabel, foldsFor, groupOf, hasOwn, type DefaultsView, type FoldId } from './hostSections';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';
  import RdpFolders from './RdpFolders.svelte';
  import ForwardsEditor from './ForwardsEditor.svelte';
  import { keepaliveRule, maxBytes, validate } from './validate';
  import { rows, t } from './i18n';
  import { parseForwards } from './forwards';
  import { CERT_SOON, left } from './cert';
  import { nowSec } from './clock';

  let { mode, hosts, folders = [], at = null, ondone, stay = false, heading = true, dirty = $bindable(false), dirtyViews = $bindable([]), group = 'terminal', view = $bindable('terminal'), onproxmox }: {
    mode: EditorMode;
    /** Candidates for the bastion field. */
    hosts: { id: string; name: string }[];
    /** Folders a host or folder can go into, and the one it is in (or goes into) now. */
    folders?: { id: string; label: string }[];
    at?: string | null;
    /** Saved or deleted (`true`, with what to tell the user and, for "Dodaj i połącz", the new host's id), or cancelled (`false`). */
    ondone: (changed: boolean, message?: string, connect?: string) => void;
    /** Stay open after saving (a settings tab) instead of closing; no Cancel button. */
    stay?: boolean;
    heading?: boolean;
    /** Something typed that is not saved yet (for the window around the form). */
    dirty?: boolean;
    /** Defaults only: the tabs (Terminal, Wygląd, SSH) whose fields hold that unsaved input, for their marks. */
    dirtyViews?: DefaultsView[];
    /** Defaults only: whose defaults this form holds (SSH and Telnet share the terminals'). */
    group?: Group;
    /** Defaults only: the tab shown (Terminal, Wygląd and SSH are the same form). */
    view?: DefaultsView;
    /** An existing host: opens its Proxmox window in place of the form. */
    onproxmox?: (id: string) => void;
  } = $props();

  const defaults = $derived(mode.kind === 'defaults');

  let form: HTMLFormElement;
  let done = $state('');
  /** Just saved (a form that stays open): the save button pulses once. */
  let savedPulse = $state(false);
  /** Defaults: the rarely changed VT card starts folded, open when it holds own values. */
  let vtOpen = $state(false);
  let nameInput: HTMLInputElement | undefined = $state();
  let loaded = $state(false);
  let busy = $state(false);
  let error = $state('');
  let folder = $state(false);
  let name = $state('');
  let address = $state('');
  /** The user's own notes about the host (kept in the encrypted file). */
  let notes = $state('');

  /** What the address field split off (`root@host:22`), said once so nothing changes unseen. */
  let split = $state('');
  function splitTyped() {
    const r = splitAddress(address);
    split = '';
    if (!r) return;
    address = r.address;
    const said: string[] = [];
    if (r.user) said.push(t('host.split.user', { v: (username = r.user) }));
    // The protocol first, as if picked in its list (a port left at the old default goes), then
    // a port the address names.
    if (r.protocol) {
      protocol = r.protocol;
      protocolChosen();
      said.push(t('host.split.protocol', { v: PROTOCOLS[protocol].label }));
    }
    if (r.port) said.push(t('host.split.port', { v: (port = r.port) }));
    if (said.length) split = t('host.split', { parts: said.join(', ') });
  }
  /** A host always has its own protocol (a new one: SSH). */
  let protocol = $state<Protocol>('ssh');
  let port = $state<number | null>(null);
  let username = $state('');
  let ownPassword = $state(false);
  /** A new password typed in; empty: keep (or clear, with `clearPassword`). */
  let newPassword = $state('');
  let clearPassword = $state(false);
  let inheritedBy = $state<Inherits | null>(null);
  /** What empty fields fall back to: the defaults of the protocol's group (for the defaults: the built-in values). */
  const grp = $derived<Group>(defaults ? group : groupOf(protocol));
  const inherited = $derived(inheritedBy && (grp === 'rdp' ? inheritedBy.inheritedRdp : inheritedBy.inheritedTerminal));
  let askDelete = $state(false);
  let askDiscard = $state(false);
  let encoding = $state('');
  /** `<select>` value: '' (inherit), a built-in name or `custom:<id>`. */
  let keymap = $state('');
  let maps = $state<KeyMapDef[]>([]);
  // Appearance: '' = inherit.
  let fontFamily = $state('');
  let fontSize = $state<number | null>(null);
  let scheme = $state<Scheme | 'custom' | ''>('');
  /** Own colours starting from a scheme (only the colours, as the backend stores them). */
  const customFrom = (c: Colors): Extract<Colors, { scheme: 'custom' }> => {
    const p = palette(c);
    return { scheme: 'custom', background: p.background, foreground: p.foreground, cursor: p.cursor, selection: p.selection, ansi: [...p.ansi] };
  };
  let custom = $state(customFrom({ scheme: 'app' }));
  const SWATCHES = ['background', 'foreground', 'cursor', 'selection'] as const;
  let cursorStyle = $state<CursorStyle | ''>('');
  let cursorBlink = $state<'' | 'true' | 'false'>('');
  let scrollback = $state<number | null>(null);
  let lineHeight = $state<number | null>(null);
  let boldBright = $state<'' | 'true' | 'false'>('');
  let tabColor = $state<TabColor | ''>('');
  // VT (stage 5).
  let udk = $state<'' | 'true' | 'false'>('');
  let nrcs = $state<Nrcs | ''>('');
  let answerback = $state('');
  /** Monospace fonts installed on this computer (from the backend); `null` while loading. */
  let systemFonts = $state<string[] | null>(null);
  const tri = (v: boolean | null | undefined) => (v == null ? '' : v ? 'true' : 'false') as '' | 'true' | 'false';
  const fromTri = (v: '' | 'true' | 'false') => (v ? v === 'true' : null);
  /** Colours shown in the preview: own choice, else inherited. */
  const previewColors = $derived<Colors>(
    scheme === 'custom' ? custom : scheme ? { scheme } : (inherited?.look.colors.value ?? { scheme: 'app' }),
  );
  const FONT_PATTERN = '[\\p{L}\\p{N} \\-]+';
  const p = $derived(palette(previewColors));
  const previewFont = $derived(fontFamily.trim() || inherited?.look.fontFamily?.value || '');
  const listed = (f: string) => !!systemFonts?.some((s) => s.toLowerCase() === f.toLowerCase());
  const OTHER_FONT = '\u0000inna';
  let fontOther = $state(false);
  let fontInput: HTMLInputElement | undefined = $state();
  /** What the font select shows: the installed font in use, "Inna…" for a name typed by hand (or not in the list), else the default. */
  const fontChoice = $derived(fontOther || (fontFamily && !listed(fontFamily)) ? OTHER_FONT : fontFamily);
  function pickFont(v: string) {
    fontOther = v === OTHER_FONT;
    if (fontOther) tick().then(() => fontInput?.focus());
    else fontFamily = v;
  }
  /** The chosen (or inherited) font is not installed on this computer (JetBrains Mono comes with the program). */
  const missingFont = $derived(previewFont && previewFont.toLowerCase() !== 'jetbrains mono' && !listed(previewFont) && !fontInstalled(previewFont) ? previewFont : '');
  /** Installed (the system lists it) but this window cannot see it (macOS: installed by the user):
   * loaded from its files; `ok: false` when that failed. */
  let fontLoad = $state<{ font: string; ok: boolean }>({ font: '', ok: true });
  $effect(() => {
    const f = previewFont;
    if (!f || !listed(f) || fontInstalled(f)) return;
    loadFont(f).then((ok) => { if (previewFont === f) fontLoad = { font: f, ok }; });
  });
  const fontUnreadable = $derived(!!previewFont && fontLoad.font === previewFont && !fontLoad.ok);
  // The preview shows what the terminal will use: own choice, else inherited.
  const effCursor = $derived(cursorStyle || inherited?.look.cursorStyle.value || 'block');
  const effBlink = $derived(cursorBlink ? cursorBlink === 'true' : (inherited?.look.cursorBlink.value ?? true));
  const effSize = $derived(Math.min(32, Math.max(8, fontSize || inherited?.look.fontSize.value || BASE_FONT)));
  const effLine = $derived(Math.min(200, Math.max(100, lineHeight || inherited?.look.lineHeight.value || 100)));
  type Tri = '' | 'true' | 'false';
  let legacy = $state<Tri>('');
  /** SSH key file path; empty: inherit. */
  let sshKey = $state('');
  let sshCert = $state('');
  let kerberos = $state<Tri>('');
  let krbRealm = $state('');
  let krbKdc = $state('');
  let krbName = $state('');
  let krbDelegate = $state<Tri>('');
  let krbFallback = $state<Tri>('');
  /** The saved certificate's state, and the paths it was read with (edited since: not shown). */
  let cert = $state<(CertStatus & { key: string; own: string }) | null>(null);
  const certLine = $derived.by(() => {
    if (!cert || protocol !== 'ssh' || cert.key !== sshKey || cert.own !== sshCert) return null;
    const { state, validUntil: end } = cert;
    const now = nowSec();
    // Seen as valid when read, it may have run out since.
    if (state === 'expired' || (state === 'ok' && end !== null && end <= now)) return { warn: true, text: end === null ? t('main.cert.expired') : t('host.cert.expired', { date: when(end) }) };
    if (state !== 'ok') return { warn: true, text: t(`host.cert.${state}`) };
    return end === null ? { warn: false, text: t('host.cert.forever') }
      : { warn: end - now < CERT_SOON, text: t('host.cert.until', { date: when(end), when: left(end, now) }) };
  });
  async function pickCert() {
    try {
      const p = await api.pickSshCert();
      if (p) sshCert = p;
    } catch {
      // as `pickKey`
    }
  }
  async function pickKey() {
    try {
      const p = await api.pickSshKey();
      if (p) sshKey = p;
    } catch {
      // cancelled or no dialog (browser preview): the path can be typed in
    }
  }
  let jump = $state('');
  let rdpBackend = $state<RdpBackend | ''>('');
  /** This host connects through Windows' own client, here (only on Windows does it run). */
  const windowsClient = $derived(WINDOWS && (rdpBackend || inherited?.rdpBackend.value || 'builtin') !== 'builtin');
  const builtinClient = $derived((rdpBackend || inherited?.rdpBackend.value || 'builtin') === 'builtin');
  let rdpClipboard = $state<Tri>('');
  /** Seconds between keepalives; `null`: inherit, 0: off. */
  let keepalive = $state<number | null>(null);
  let autoReconnect = $state<Tri>('');
  let connectTimeout = $state<number | null>(null);
  let sshCompression = $state<Tri>('');
  let loginCommands = $state('');
  let sshForwards = $state('');
  let forwardsEditor = $state<ReturnType<typeof ForwardsEditor>>();
  let bell = $state<'' | Bell>('');
  let copyOnSelect = $state<Tri>('');
  let rightClickPaste = $state<Tri>('');
  let autoLog = $state<Tri>('');
  let rdpSound = $state<'' | RdpSound>('');
  let rdpDrives = $state<Tri>('');
  let rdpPrinters = $state<Tri>('');
  let rdpSmartCards = $state<Tri>('');
  let rdpSecurityKeys = $state<Tri>('');
  let rdpWithoutNla = $state<Tri>('');
  let rdpColors = $state<'' | '16' | '24' | '32'>('');
  let rdpSpeed = $state<'' | RdpSpeed>('');
  /** A number field: a number, or `null` to inherit. */
  const num = (v: number | null) => (typeof v === 'number' && !Number.isNaN(v) ? v : null);
  let userKnownHosts = $state<Tri>('');
  let terminalType = $state('');
  /** The list's choice: '' inherit, a listed type, or 'custom' (typed in). */
  let termChoice = $state('');
  const termFrom = (t: string) => (!t ? '' : TERMINAL_TYPES.some(([v]) => v === t) ? t : 'custom');
  /** What a window resize does to the terminal; '' inherits. */
  let resizeMode = $state<'' | ResizeMode>('');
  let screenCols = $state(80);
  let screenRows = $state(24);
  let columnSwitch = $state<Tri>('');

  const preset = untrack(() => (mode.kind === 'new' ? mode.preset : undefined));

  const selfId = $derived(mode.kind === 'edit' ? mode.id : null);
  /** Editing the defaults: an inherited value is the program's own. It is shown plainly, and
   *  its explicit twin is left out of the list (both would mean the same: "SSH" twice). */
  const B = $derived(defaults);
  const cap = (text: string) => text[0].toUpperCase() + text.slice(1);
  /** The first entry of a list: the value used when none is chosen here. */
  const inh = (text: string) => (B ? cap(text) : t('host.inherit', { v: text }));
  /** An explicit choice equal to the program's own value, while editing the defaults. */
  const twin = (value: string, builtin: unknown) => B && value === String(builtin);
  const COLUMN_SWITCH = rows<string, [string, string]>([['true', 'host.colSwitch.true'], ['false', 'host.colSwitch.false']]);
  const effLegacy = $derived(legacy ? legacy === 'true' : !!inherited?.legacySsh.value);

  /** Defaults saved with a value equal to the program's own show it as that first entry (its
   *  twin is not in the list); saving then stores nothing, which means the same. */
  function plainBuiltins(i: EffectiveView) {
    const same = (v: string, b: unknown) => v === String(b);
    if (same(legacy, i.legacySsh.value)) legacy = '';
    if (same(userKnownHosts, i.userKnownHosts.value)) userKnownHosts = '';
    if (same(rdpBackend, i.rdpBackend.value)) rdpBackend = '';
    // Terminal defaults keep an explicit choice: VNC hosts inherit it, and theirs is off otherwise.
    if (group === 'rdp' && same(rdpClipboard, i.rdpClipboard.value)) rdpClipboard = '';
    if (same(autoReconnect, i.autoReconnect.value)) autoReconnect = '';
    if (same(sshCompression, i.sshCompression.value)) sshCompression = '';
    if (same(bell, i.bell.value)) bell = '';
    if (same(copyOnSelect, i.copyOnSelect.value)) copyOnSelect = '';
    if (same(rightClickPaste, i.rightClickPaste.value)) rightClickPaste = '';
    if (same(autoLog, i.autoLog.value)) autoLog = '';
    if (same(rdpSound, i.rdpSound.value)) rdpSound = '';
    if (same(rdpDrives, i.rdpDrives.value)) rdpDrives = '';
    if (same(rdpPrinters, i.rdpPrinters.value)) rdpPrinters = '';
    if (same(rdpSmartCards, i.rdpSmartCards.value)) rdpSmartCards = '';
    if (same(rdpSecurityKeys, i.rdpSecurityKeys.value)) rdpSecurityKeys = '';
    if (same(rdpWithoutNla, i.rdpWithoutNla.value)) rdpWithoutNla = '';
    if (same(rdpColors, i.rdpColors.value)) rdpColors = '';
    if (same(rdpSpeed, i.rdpSpeed.value)) rdpSpeed = '';
    if (same(keymap, keymapValue(i.keymap.value))) keymap = '';
    if (same(encoding, i.encoding.value)) encoding = '';
    if (JSON.stringify(screenValue()) === JSON.stringify(i.screen.value)) resizeMode = '';
    if (same(columnSwitch, i.columnSwitch.value)) columnSwitch = '';
    if (same(scheme, i.look.colors.value.scheme) && scheme !== 'custom') scheme = '';
    if (same(cursorStyle, i.look.cursorStyle.value)) cursorStyle = '';
    if (same(cursorBlink, i.look.cursorBlink.value)) cursorBlink = '';
    if (same(boldBright, i.look.boldBright.value)) boldBright = '';
    if (same(tabColor, i.look.tabColor?.value ?? 'none')) tabColor = '';
    if (same(udk, i.udk.value)) udk = '';
    if (same(kerberos, i.kerberos.value)) kerberos = '';
    if (same(krbDelegate, i.kerberosDelegate.value)) krbDelegate = '';
    if (same(krbFallback, i.kerberosFallback.value)) krbFallback = '';
  }

  function screenFrom(s: Screen | null): typeof resizeMode {
    if (!s) return '';
    if (s.mode !== 'fit') {
      screenCols = s.cols;
      screenRows = s.rows;
    }
    return s.mode;
  }
  function screenValue(): Screen | null {
    if (!resizeMode) return null;
    if (resizeMode === 'fit') return { mode: 'fit' };
    return { mode: resizeMode, cols: screenCols, rows: screenRows };
  }
  /** Columns and rows matter for every choice but the first (and come inherited with ''). */
  const sizeOff = $derived(!resizeMode || resizeMode === 'fit');

  /** A host: its name and `user@address` as the header (a new one: "Nowy host"); live while typing. */
  const title = $derived(
    defaults ? t('host.title.defaults')
    : mode.kind === 'new' ? t(folder ? 'host.newFolder' : 'host.title.newHost')
    : folder ? t('host.title.editFolder') : name.trim() || address.trim() || t('host.title.editHost'),
  );
  const headSub = $derived(
    mode.kind === 'edit' && !folder && address.trim() ? `${username.trim() ? `${username.trim()}@` : ''}${address.trim()}` : '',
  );
  const termHint = $derived(
    inherited?.terminalType
      ? `${inherited.terminalType.value}`
      : t('host.term.defaultFor', { term: protocol === 'telnet' ? 'XTERM' : 'xterm-256color', proto: PROTOCOLS[protocol].label }),
  );

  /** Defaults: the panel of the tab `v`. */
  const viewPanel = (v: DefaultsView) =>
    ({ class: 'stack', role: 'tabpanel', id: `defaults-panel-${v}`, 'aria-labelledby': `defaults-tab-${v}`, 'data-view': v, hidden: view !== v });
  /** Both defaults forms have the connection fields and the key map: the RDP one's ids are its own. */
  const uid = (id: string) => (defaults && group === 'rdp' ? `${id}-rdp` : id);
  /** A folded card opened by hand: its fields slide into view (they open below the fold). */
  function shown(e: Event) {
    const d = e.currentTarget as HTMLDetailsElement;
    // Opened to show a field (`reveal`), which has the cursor: leave the scroll to it.
    if (!d.open || d.querySelector(':scope > :not(summary) :focus')) return;
    d.scrollIntoView({ block: 'nearest', behavior: still() ? 'auto' : 'smooth' });
  }
  /** Shows the defaults tab and opens the folded sections holding `el`. */
  function reveal(el: Element) {
    const v = el.closest<HTMLElement>('[data-view]')?.dataset.view;
    if (v) view = v as DefaultsView;
    for (let d = el.closest('details'); d; d = d.parentElement!.closest('details')) d.open = true;
  }
  /** The protocol's own default port is "no port": switching protocols must not carry it over. */
  let seen: Protocol = 'ssh';
  function protocolChosen() {
    if (port === PROTOCOLS[seen].port) port = null;
    seen = protocol;
  }

  /** This computer's default key: not part of the hosts file, saved as picked. */
  let myKey = $state<Awaited<ReturnType<typeof api.sshDefaultKey>> | null>(null);
  let myKeyError = $state('');
  const readMyKey = () => api.sshDefaultKey().then((k) => (myKey = k)).catch((e) => (myKeyError = String(e)));
  // Read when the tab is looked at: a connect may have asked meanwhile.
  $effect(() => {
    if (mode.kind === 'defaults' && group === 'terminal' && view === 'ssh' || mode.kind !== 'defaults' && protocol === 'ssh') readMyKey();
  });
  async function setMyKey(choice: string | null) {
    myKeyError = '';
    try {
      await api.sshDefaultKeySet(choice);
    } catch (e) {
      myKeyError = String(e);
    }
    await readMyKey();
  }

  let addressMissing = $state(false);

  /** The document version the fields were loaded from (`Details.version`). */
  let version: number | undefined;

  onMount(async () => {
    api.keymaps().then((k) => (maps = k.maps)).catch(() => {});
    api.systemFonts().then((f) => (systemFonts = f)).catch(() => (systemFonts = []));
    try {
      if (mode.kind === 'new') {
        folder = mode.folder;
        if (preset) {
          name = preset.name;
          protocol = seen = preset.protocol;
          address = preset.addresses[0] ?? '';
        }
        inheritedBy = await api.inheritedForNew(mode.parent);
      } else {
        const d = mode.kind === 'edit' ? await api.details(mode.id) : await api.defaults(group);
        protocol = d.own.protocol ?? 'ssh';
        seen = protocol;
        version = d.version;
        const inh = (defaults ? group === 'rdp' : protocol === 'rdp') ? d.inheritedRdp : d.inheritedTerminal;
        folder = mode.kind === 'edit' && d.folder;
        name = d.name;
        address = d.address ?? '';
        notes = d.notes;
        port = d.own.port;
        username = d.own.username ?? '';
        ownPassword = d.own.hasPassword;
        encoding = d.own.encoding ?? '';
        keymap = d.own.keymap ? keymapValue(d.own.keymap) : '';
        const a = d.own.appearance;
        fontFamily = a.fontFamily ?? '';
        fontSize = a.fontSize ?? null;
        if (a.colors?.scheme === 'custom') custom = structuredClone(a.colors);
        scheme = a.colors?.scheme ?? '';
        cursorStyle = a.cursorStyle ?? '';
        cursorBlink = tri(a.cursorBlink);
        scrollback = a.scrollback ?? null;
        lineHeight = a.lineHeight ?? null;
        boldBright = tri(a.boldBright);
        tabColor = a.tabColor ?? '';
        udk = tri(d.own.udk);
        nrcs = d.own.nrcs ?? '';
        answerback = d.own.answerback ?? '';
        vtOpen = !!(udk || nrcs || answerback);
        legacy = tri(d.own.legacySsh);
        sshKey = d.own.sshKey ?? '';
        sshCert = d.own.sshCert ?? '';
        kerberos = tri(d.own.kerberos);
        krbRealm = d.own.kerberosRealm ?? '';
        krbKdc = d.own.kerberosKdc ?? '';
        krbName = d.own.kerberosName ?? '';
        krbDelegate = tri(d.own.kerberosDelegate);
        krbFallback = tri(d.own.kerberosFallback);
        if (mode.kind === 'edit' && !folder && protocol === 'ssh') {
          const [key, own] = [sshKey, sshCert];
          // Beside the form: a failure to read the certificate does not stop the editor.
          api.sshCertStatus(mode.id).then((s) => (cert = s && { ...s, key, own })).catch(() => {});
        }
        jump = d.own.jump ?? '';
        rdpBackend = d.own.rdpBackend ?? '';
        rdpClipboard = tri(d.own.rdpClipboard);
        keepalive = d.own.keepalive;
        autoReconnect = tri(d.own.autoReconnect);
        connectTimeout = d.own.connectTimeout;
        sshCompression = tri(d.own.sshCompression);
        loginCommands = d.own.loginCommands ?? '';
        sshForwards = d.own.sshForwards ?? '';
        bell = d.own.bell ?? '';
        copyOnSelect = tri(d.own.copyOnSelect);
        rightClickPaste = tri(d.own.rightClickPaste);
        autoLog = tri(d.own.autoLog);
        rdpSound = d.own.rdpSound ?? '';
        rdpDrives = tri(d.own.rdpDrives);
        rdpPrinters = tri(d.own.rdpPrinters);
        rdpSmartCards = tri(d.own.rdpSmartCards);
        rdpSecurityKeys = tri(d.own.rdpSecurityKeys);
        rdpWithoutNla = tri(d.own.rdpWithoutNla);
        rdpColors = d.own.rdpColors ? (String(d.own.rdpColors) as '16' | '24' | '32') : '';
        rdpSpeed = d.own.rdpSpeed ?? '';
        userKnownHosts = tri(d.own.userKnownHosts);
        terminalType = d.own.terminalType ?? '';
        termChoice = termFrom(terminalType);
        resizeMode = screenFrom(d.own.screen);
        if (!d.own.screen && inh.screen.value.mode !== 'fit') {
          screenCols = inh.screen.value.cols;
          screenRows = inh.screen.value.rows;
        }
        columnSwitch = tri(d.own.columnSwitch);
        inheritedBy = d;
        if (defaults) plainBuiltins(inh);
      }
      loaded = true;
      baseline = snapshot();
      viewBaseline = JSON.stringify(input());
      await tick();
      nameInput?.focus();
    } catch (e) {
      error = String(e);
    }
  });

  async function save(e: SubmitEvent) {
    e.preventDefault();
    error = done = '';
    // A hidden section or tab hides its fields: show the one with an invalid field, then let it report.
    if (!form.checkValidity()) {
      const invalid = form.querySelector<HTMLElement>(':is(input, select, textarea):invalid');
      if (invalid) reveal(invalid);
      await tick();
      invalid?.scrollIntoView({ block: 'center' });
      // An empty address is said by the form itself, in the program's language.
      addressMissing = invalid?.id === 'f-address' && !address;
      if (addressMissing) invalid?.focus();
      else form.reportValidity();
      return;
    }
    // A rule typed but not added yet is added now, or saving stops at it.
    if (forwardsEditor && !forwardsEditor.flush()) {
      const field = document.getElementById('f-forwards');
      if (field) reveal(field);
      // The editor's own focus was lost: its section was still closed.
      await tick();
      (form.querySelector<HTMLElement>('[aria-invalid="true"]') ?? field)?.focus();
      return;
    }
    const connect = (e.submitter as HTMLButtonElement | null)?.value === 'connect';
    const settings = input();
    // An empty name is the address.
    const shown = name.trim() || (folder ? '' : address.trim());
    busy = true;
    try {
      let id = mode.kind === 'edit' ? mode.id : '';
      if (defaults) await api.saveDefaults(group, settings, version);
      else
        id = await api.save({
          id: mode.kind === 'edit' ? mode.id : null,
          parent: mode.kind === 'new' ? parent : null,
          folder,
          name: shown,
          address: folder ? null : address,
          notes,
          settings,
          version,
        });
      // The host is saved by now: a link that fails is said, the form must not add it twice.
      let unlinked = '';
      if (preset) {
        try {
          const { version } = await api.proxmoxSettings(id);
          await api.proxmoxSave({ host: id, version, url: null, token: { action: 'keep' }, proxmoxHost: preset.proxmoxHost, vm: preset.vm });
        } catch (err) {
          unlinked = t('host.proxmox.unlinked', { why: String((err as { message?: string })?.message ?? err) });
        }
      }
      // An existing item goes to another folder only after its settings are saved.
      if (mode.kind === 'edit' && parent !== at) await api.move(mode.id, parent, null);
      if (newPassword || clearPassword) ownPassword = !!newPassword;
      newPassword = '';
      clearPassword = false;
      name = shown;
      baseline = snapshot();
      viewBaseline = JSON.stringify(input());
      done = t('host.saved');
      if (stay) {
        savedPulse = true;
        setTimeout(() => (savedPulse = false), 800);
      }
      ondone(true, unlinked || t(folder ? 'host.saved.folder' : 'host.saved.host', { name: shown }), connect && !folder ? id : undefined);
    } catch (err) {
      // A refused value comes with the id of its field (`SaveError`); other errors are text.
      const e = err as { message?: string; field?: string | null };
      error = typeof e === 'object' && e?.message ? e.message : String(err);
      if (typeof e === 'object' && e?.field) showField(e.field);
    } finally {
      busy = false;
    }
  }

  /** What the form says now, as the backend takes it. The defaults have no protocol, port, user or password. */
  function input(): SettingsInput {
    return {
      protocol: defaults ? null : protocol,
      port: defaults ? null : port || null,
      username: defaults ? null : username.trim() || null,
      password: defaults ? { action: 'keep' }
        : newPassword ? { action: 'set', value: newPassword } : { action: clearPassword ? 'clear' : 'keep' },
      encoding: encoding || null,
      keymap: keymapFrom(keymap),
      legacySsh: fromTri(legacy),
      sshKey: sshKey.trim() || null,
      sshCert: sshCert.trim() || null,
      kerberos: fromTri(kerberos),
      kerberosRealm: krbRealm.trim() || null,
      kerberosKdc: krbKdc.trim() || null,
      kerberosName: krbName.trim() || null,
      kerberosDelegate: fromTri(krbDelegate),
      kerberosFallback: fromTri(krbFallback),
      // RDP never goes through a bastion: saving clears one left from an older version.
      jump: grp === 'rdp' ? null : jump || null,
      rdpBackend: rdpBackend || null,
      rdpClipboard: fromTri(rdpClipboard),
      keepalive: num(keepalive),
      autoReconnect: fromTri(autoReconnect),
      connectTimeout: num(connectTimeout),
      sshCompression: fromTri(sshCompression),
      loginCommands: loginCommands.trim() ? loginCommands : null,
      sshForwards: sshForwards.trim() ? sshForwards : null,
      bell: bell || null,
      copyOnSelect: fromTri(copyOnSelect),
      rightClickPaste: fromTri(rightClickPaste),
      autoLog: fromTri(autoLog),
      rdpSound: rdpSound || null,
      rdpDrives: fromTri(rdpDrives),
      rdpPrinters: fromTri(rdpPrinters),
      rdpSmartCards: fromTri(rdpSmartCards),
      rdpSecurityKeys: fromTri(rdpSecurityKeys),
      rdpWithoutNla: defaults ? null : fromTri(rdpWithoutNla),
      rdpColors: rdpColors ? Number(rdpColors) : null,
      rdpSpeed: rdpSpeed || null,
      userKnownHosts: fromTri(userKnownHosts),
      terminalType: terminalType.trim() || null,
      screen: screenValue(),
      columnSwitch: fromTri(columnSwitch),
      appearance: {
        fontFamily: fontFamily.trim() || null,
        fontSize: fontSize || null,
        colors: scheme === 'custom' ? custom : scheme ? { scheme } : null,
        cursorStyle: cursorStyle || null,
        cursorBlink: fromTri(cursorBlink),
        scrollback: scrollback ?? null,
        lineHeight: lineHeight || null,
        boldBright: fromTri(boldBright),
        // The defaults have no tab colour any more (only a host sets one); saving them drops an old one.
        tabColor: defaults ? null : tabColor || null,
      } satisfies Appearance,
      udk: fromTri(udk),
      nrcs: nrcs || null,
      answerback: answerback || null,
    };
  }

  /** The form as loaded (or last saved): anything else is unsaved. */
  let baseline = $state('');
  /** Where the item goes: picked in the form, starting where it is (or where "Nowy" was used). */
  let parent = $state<string | null>(untrack(() => at));
  const snapshot = () => JSON.stringify([name, address, notes, parent, input()]);
  const changed = $derived(loaded && snapshot() !== baseline);
  /** The same values, for the marks of the defaults tabs. */
  let viewBaseline = $state('');
  $effect(() => {
    dirty = changed;
    dirtyViews = loaded && viewBaseline ? changedViews(JSON.parse(viewBaseline), JSON.parse(JSON.stringify(input()))) : [];
  });

  /** Cancel, Esc: asks first when something typed would be lost. */
  export function close() {
    if (changed) askDiscard = true;
    else ondone(false);
  }

  /** The backend refused field `id`: show it (its section) and put the cursor in it. */
  function showField(id: string) {
    const el = form.querySelector<HTMLElement>(`#${uid(id)}, #${id}`);
    if (!el) return;
    reveal(el);
    tick().then(() => el.focus());
  }

  /** What a folded section holds, said beside its title: own values and inherited ones. */
  function caption(id: FoldId): { text: string; warn?: boolean } {
    const i = inherited!;
    const on = (own: Tri, from: { value: boolean }) => fromTri(own) ?? from.value;
    const list = (parts: (string | false | null | undefined)[], empty = t('host.none')) => ({ text: parts.filter(Boolean).join(', ') || empty });
    const ownOr = (fold: 'terminal' | 'pulpit' | 'polaczenie') => t(hasOwn(fold, protocol, input(), builtinClient) ? 'host.own' : 'common.section.domyslne');
    switch (id) {
      case 'klucz': {
        // As at connect: the host's key, the inherited one, else this computer's.
        const key = sshKey.trim() || i.sshKey?.value || myKey?.chosen;
        const own = sshCert.trim() || i.sshCert?.value;
        const found = cert && !cert.own && cert.key === sshKey;
        const said = list([
          key && key.split(/[\\/]/).pop(),
          certLine?.warn ? certLine.text : (own || found) && t('host.sshCert'),
          on(kerberos, i.kerberos) && 'Kerberos',
        ]);
        return { ...said, warn: certLine?.warn };
      }
      case 'przez': {
        const rules = protocol === 'ssh' ? parseForwards(sshForwards || i.sshForwards?.value || '').length : 0;
        const via = jump === NO_JUMP ? (i.jump ? t('host.jump.direct') : '') : jump ? hosts.find((h) => h.id === jump)?.name : i.jump?.value.name;
        return list([via, rules > 0 && `${t('host.forwards')}: ${rules}`]);
      }
      case 'zasoby': {
        // VNC is off unless the host itself turns the clipboard on.
        if (protocol === 'vnc') return list([rdpClipboard === 'true' && t('host.clipboard')]);
        return list([
          builtinClient && on(rdpWithoutNla, i.rdpWithoutNla) && t('host.withoutNla'),
          on(rdpClipboard, i.rdpClipboard) && t('host.clipboard'),
          (rdpSound || i.rdpSound.value) !== 'off' && t('host.sound'),
          (windowsClient || builtinClient) && on(rdpDrives, i.rdpDrives) && t(windowsClient ? 'host.drives' : 'host.share'),
          (windowsClient || builtinClient && !WINDOWS) && on(rdpPrinters, i.rdpPrinters) && t('host.printers'),
          on(rdpSmartCards, i.rdpSmartCards) && t('host.smartCards'),
          on(rdpSecurityKeys, i.rdpSecurityKeys) && t('host.securityKeys'),
        ]);
      }
      case 'polaczenie':
        return list([
          ownOr(id),
          protocol === 'ssh' && !!(loginCommands.trim() || i.loginCommands) && t('host.card.afterLogin'),
          protocol === 'rdp' && builtinClient && on(kerberos, i.kerberos) && 'Kerberos',
        ]);
      case 'folder':
        return list([folders.find((f) => f.id === parent)?.label ?? t('host.topLevel'), !!notes.trim() && t('host.notes')]);
      default:
        return { text: ownOr(id) };
    }
  }

  async function remove(yes: boolean) {
    askDelete = false;
    if (!yes || mode.kind !== 'edit') return;
    try {
      await api.remove(mode.id);
      ondone(true, t(folder ? 'host.removed.folder' : 'host.removed.host', { name }));
    } catch (err) {
      error = String(err);
    }
  }
</script>

<!-- A yes/no setting: the first entry is the inherited value. -->
{#snippet yn(id: string, label: string, get: () => Tri, set: (v: Tri) => void, builtin: boolean, on: string, off: string)}
  <label for={id}>{label}</label>
  <select {id} bind:value={get, set}>
    <option value="">{inh(builtin ? on : off)}</option>
    {#if !twin('true', builtin)}<option value="true">{cap(on)}</option>{/if}
    {#if !twin('false', builtin)}<option value="false">{cap(off)}</option>{/if}
  </select>
{/snippet}

<!-- A choice from a list of named values (`label` of the inherited one is the first entry). -->
{#snippet pick(id: string, label: string, get: () => string, set: (v: string) => void, list: Record<string, string>, builtin: string)}
  <label for={id}>{label}</label>
  <select {id} bind:value={get, set}>
    <option value="">{inh(list[builtin])}</option>
    {#each Object.entries(list) as [v, text] (v)}{#if !twin(v, builtin)}<option value={v}>{cap(text)}</option>{/if}{/each}
  </select>
{/snippet}

{#snippet connection()}
  <label for={uid('f-connect-timeout')}>{t('host.connectTimeout')}</label>
  <input id={uid('f-connect-timeout')} type="number" min="5" max="300" step="1" bind:value={connectTimeout}
    placeholder={inh(`${inherited!.connectTimeout.value} s`)} />
  <!-- VNC and Windows' own clients never reconnect by themselves. -->
  {#if defaults || protocol !== 'vnc' && (protocol !== 'rdp' || builtinClient)}
    {@render yn(uid('f-reconnect'), t('host.reconnect'), () => autoReconnect, (v) => (autoReconnect = v), inherited!.autoReconnect.value,
      t('host.reconnect.on'), t('host.reconnect.off'))}
  {/if}
  <label for={uid('f-keepalive')}>{t('host.keepalive')}</label>
  <input id={uid('f-keepalive')} type="number" min="0" max="3600" step="1" bind:value={keepalive} {@attach fromAction(validate, () => keepaliveRule)}
    placeholder={inh(inherited!.keepalive.value ? t('host.keepalive.every', { n: inherited!.keepalive.value }) : t('host.keepalive.off'))} />
{/snippet}

{#snippet parentField()}
  <label for="f-parent">{t('host.folder')}</label>
  <select id="f-parent" bind:value={parent}>
    <option value={null}>{t('host.topLevel')}</option>
    {#each folders as f (f.id)}<option value={f.id}>{f.label}</option>{/each}
  </select>
{/snippet}

{#snippet jumpField()}
  <label for="f-jump">{t('host.jump')}</label>
  <select id="f-jump" bind:value={jump}>
    <option value="">{inh(inherited?.jump ? inherited.jump.value.name : t('host.jump.none'))}</option>
    {#if !defaults}<option value={NO_JUMP}>{t('host.jump.direct')}</option>{/if}
    {#each hosts.filter((h) => h.id !== selfId) as h (h.id)}<option value={h.id}>{h.name}</option>{/each}
  </select>
{/snippet}

{#snippet myKeyField()}
  {#if myKey}
    <label for="f-my-key">{t('host.sshKey.mine')}</label>
    <select id="f-my-key" bind:value={() => myKey!.chosen, setMyKey}>
      <option value={null}>{t('host.sshKey.unchosen')}</option>
      <option value="">{t('host.sshKey.none')}</option>
      {#each myKey.chosen && !myKey.keys.includes(myKey.chosen) ? [...myKey.keys, myKey.chosen] : myKey.keys as k (k)}<option value={k}>{k}</option>{/each}
    </select>
  {/if}
  {#if myKeyError}<p class="error wide" role="alert">{myKeyError}</p>{/if}
{/snippet}

{#snippet sshKeyField()}
  <label for="f-ssh-key">{t('host.sshKey')}</label>
  <div class="row">
    <input id="f-ssh-key" class="grow" bind:value={sshKey} spellcheck="false" autocomplete="off" maxlength="1024"
      placeholder={inherited?.sshKey ? `${inherited.sshKey.value}` : t('host.sshKey.default')} />
    <button type="button" onclick={pickKey}>{t('host.choose')}</button>
    {#if sshKey}<button type="button" onclick={() => (sshKey = '')}>{t('host.clear')}</button>{/if}
  </div>
{/snippet}

{#snippet sshCertField()}
  <label for="f-ssh-cert">{t('host.sshCert')}</label>
  <div class="row">
    <input id="f-ssh-cert" class="grow" bind:value={sshCert} spellcheck="false" autocomplete="off" maxlength="1024"
      placeholder={inherited?.sshCert?.value ?? (cert && !cert.own && cert.key === sshKey ? cert.path : null) ?? t('host.sshCert.default')} />
    <button type="button" onclick={pickCert}>{t('host.choose')}</button>
    {#if sshCert}<button type="button" onclick={() => (sshCert = '')}>{t('host.clear')}</button>{/if}
  </div>
  {#if certLine}<p class={['hint', 'cert', { bad: certLine.warn }]} title={cert?.path}>{#if certLine.warn}<Icon name="alert" size={14} />{/if}{certLine.text}</p>{/if}
{/snippet}

<!-- Kerberos, where the client can use it (SSH and the built-in RDP client). A host shows the
     options while it is on; the defaults always, for hosts that turn it on themselves. -->
{#snippet kerberosCard(rdp: boolean)}
  <section class="card">
    <h3>Kerberos <span class="tag">{t('host.experimental')}</span></h3>
    <div class="grid">
      {@render yn(uid('f-krb'), t('host.krbUse'), () => kerberos, (v) => (kerberos = v), inherited!.kerberos.value, t('host.yes'), t('host.no'))}
      {#if defaults || (fromTri(kerberos) ?? inherited!.kerberos.value)}
        <label for={uid('f-krb-realm')}>{t('host.krbRealm')}</label>
        <input id={uid('f-krb-realm')} bind:value={krbRealm} maxlength="255" spellcheck="false" autocomplete="off"
          placeholder={inherited!.kerberosRealm?.value ?? t('host.krb.system')} />
        {#if rdp}
          <label for={uid('f-krb-kdc')}>{t('host.krbKdc')}</label>
          <input id={uid('f-krb-kdc')} bind:value={krbKdc} maxlength="261" spellcheck="false" autocomplete="off"
            placeholder={inherited!.kerberosKdc?.value ?? t('host.krb.system')} />
        {/if}
        <label for={uid('f-krb-name')}>{t('host.krbName')}</label>
        <input id={uid('f-krb-name')} bind:value={krbName} maxlength="255" spellcheck="false" autocomplete="off"
          placeholder={inherited!.kerberosName?.value ?? t('host.krb.address')} />
        {#if !rdp}
          {@render yn('f-krb-delegate', t('host.krbDelegate'), () => krbDelegate, (v) => (krbDelegate = v), inherited!.kerberosDelegate.value, t('host.yes'), t('host.no'))}
        {/if}
        {@render yn(uid('f-krb-fallback'), t('host.krbFallback'), () => krbFallback, (v) => (krbFallback = v), inherited!.kerberosFallback.value, t('host.yes'), t('host.no'))}
      {/if}
    </div>
  </section>
{/snippet}

{#snippet sshOptions()}
  {@render yn('f-compression', t('host.compression'), () => sshCompression, (v) => (sshCompression = v), inherited!.sshCompression.value, t('host.on'), t('host.off'))}
  {@render yn('f-user-kh', t('host.knownHosts'), () => userKnownHosts, (v) => (userKnownHosts = v), inherited!.userKnownHosts.value,
    t('host.knownHosts.on'), t('host.knownHosts.off'))}
  {@render yn('f-legacy', t('host.legacy'), () => legacy, (v) => (legacy = v), inherited!.legacySsh.value, t('host.legacy.on'), t('host.no'))}
  {#if effLegacy}
    <p class="warn wide" role="note"><span class="chip"><Icon name="lockOpen" size={13} />{t('host.legacy.chip')}</span>{t('host.legacy.warn')}</p>
  {/if}
{/snippet}

{#snippet loginField()}
  <label for="f-login-commands">{t('host.loginCommands')}</label>
  <textarea id="f-login-commands" bind:value={loginCommands} rows="3" maxlength="1024" {@attach fromAction(validate, () => maxBytes(1024))} spellcheck="false" class="mono"
    placeholder={inherited!.loginCommands ? inh(inherited!.loginCommands.value.split('\n')[0]) : t('host.loginCommands.placeholder')}></textarea>
{/snippet}

<!-- A host's own: the defaults would open the same tunnel on every server (refused there). -->
{#snippet forwardsCard()}
  <section class="card"><h3>{t('host.forwards')}</h3>
    <ForwardsEditor bind:this={forwardsEditor} bind:value={sshForwards} />
  </section>
{/snippet}

<!-- RDP: only own maps that have RDP key swaps (the built-in terminal maps have none). -->
{#snippet keymapField(rdp = false)}
  {const own = $derived(rdp ? maps.filter((m) => m.rdp?.length) : maps)}
  <label for={uid('f-keymap')}>{t(rdp ? 'host.keymap.rdp' : 'host.keymap')}</label>
  <select id={uid('f-keymap')} bind:value={keymap}>
    <option value="">{rdp
      ? (typeof inherited!.keymap.value !== 'string' ? inh(keymapName(inherited!.keymap.value, maps)) : inh(t('host.none')))
      : inh(keymapName(inherited!.keymap.value, maps))}</option>
    {#if rdp}
      <!-- A value kept from before (a terminal map on an RDP host) stays visible until changed. -->
      {#if keymap && !own.some((m) => keymapValue({ custom: m.id }) === keymap)}<option value={keymap}>{keymapName(keymapFrom(keymap)!, maps)}</option>{/if}
    {:else}
      {#each Object.entries(KEYMAPS) as [value, label] (value)}{#if !twin(value, keymapValue(inherited!.keymap.value))}<option {value}>{label}</option>{/if}{/each}
    {/if}
    {#if own.length}
      <optgroup label={t('host.keymap.own')}>
        {#each own as m (m.id)}<option value={keymapValue({ custom: m.id })}>{m.name}</option>{/each}
      </optgroup>
    {/if}
  </select>
{/snippet}

{#snippet screenFields()}
  <label for="f-encoding">{t('host.encoding')}</label>
  <select id="f-encoding" bind:value={encoding}>
    <option value="">{inh(inherited!.encoding.value)}</option>
    {#each ENCODINGS as g (g.group)}
      <optgroup label={g.group}>{#each g.items as [v, label] (v)}{#if !twin(v, inherited!.encoding.value)}<option value={v}>{label}</option>{/if}{/each}</optgroup>
    {/each}
  </select>

  <label for="f-term-choice">{t('host.term')}</label>
  <div class="row">
    <select id="f-term-choice" class="grow" bind:value={termChoice}
      onchange={() => { if (termChoice !== 'custom') terminalType = termChoice; }}>
      <option value="">{inh(defaults ? t('host.term.defaults') : termHint)}</option>
      {#each TERMINAL_GROUPS as g (g.group)}
        <optgroup label={g.group}>{#each g.items as [v, label] (v)}<option value={v}>{label}</option>{/each}</optgroup>
      {/each}
      <optgroup label={t('host.term.otherGroup')}>
        <option value="custom">{t('host.term.custom')}</option>
      </optgroup>
      <optgroup label={t('host.term.unsupported')}>
        {#each TERMINAL_UNSUPPORTED as u (u)}<option disabled>{u}</option>{/each}
      </optgroup>
    </select>
    {#if termChoice === 'custom'}
      <input id="f-term-type" aria-label={t('host.term.customName')} bind:value={terminalType} spellcheck="false"
        autocomplete="off" maxlength="32" pattern={TERMINAL_TYPE_PATTERN} required placeholder={t('host.term.placeholder')}
        title={t('host.term.title')} />
    {/if}
  </div>

  <span class="label wide" id="resize-label">{t('host.resize')}</span>
  <div class="modes" role="radiogroup" aria-labelledby="resize-label">
    {#if B}
      {const [, title, about] = $derived(RESIZE_MODES.find(([m]) => m === inherited!.screen.value.mode)!)}
      <label class="mode" title={about}><input type="radio" bind:group={resizeMode} value="" /><b>{title}</b></label>
    {:else}
      <label class="mode"><input type="radio" bind:group={resizeMode} value="" /><b>{inh(screenText(inherited!.screen.value))}</b></label>
    {/if}
    {#each RESIZE_MODES as [m, title, about] (m)}
      {#if !twin(m, inherited!.screen.value.mode)}
        <label class="mode" title={about}><input type="radio" bind:group={resizeMode} value={m} /><b>{title}</b></label>
      {/if}
    {/each}
  </div>

  {#if !sizeOff}
    <label for="f-cols">{t('host.size')}</label>
    <div class="row">
      <input id="f-cols" type="number" bind:value={screenCols} required aria-label={t('host.cols')}
        min={SCREEN_LIMITS.cols[0]} max={SCREEN_LIMITS.cols[1]} />
      <span aria-hidden="true">×</span>
      <input id="f-rows" type="number" bind:value={screenRows} required aria-label={t('host.rows')}
        min={SCREEN_LIMITS.rows[0]} max={SCREEN_LIMITS.rows[1]} />
      {#each [[80, 24], [80, 25], [132, 24]] as [c, r] (`${c}x${r}`)}
        <button type="button" class="small" aria-pressed={screenCols === c && screenRows === r}
          onclick={() => { screenCols = c; screenRows = r; }}>{c} × {r}</button>
      {/each}
    </div>
  {/if}

  <label for="f-colswitch">{t('host.colSwitch')}</label>
  <select id="f-colswitch" bind:value={columnSwitch}>
    <option value="">{inh(t(inherited!.columnSwitch.value ? 'host.yes' : 'host.no'))}</option>
    {#each COLUMN_SWITCH as [v, text] (v)}
      {#if !twin(v, inherited!.columnSwitch.value)}<option value={v}>{text}</option>{/if}
    {/each}
  </select>

  <label for="f-scrollback">{t('host.scrollback')}</label>
  <input id="f-scrollback" type="number" min="0" max="100000" step="1000" bind:value={scrollback}
    placeholder={`${inherited!.look.scrollback.value}`} />

  {@render pick('f-bell', t('host.bell'), () => bell, (v) => (bell = v as '' | Bell), BELLS, inherited!.bell.value)}
{/snippet}

{#snippet inputFields()}
  {@render keymapField()}
  {@render yn('f-copy-select', t('host.copySelect'), () => copyOnSelect, (v) => (copyOnSelect = v), inherited!.copyOnSelect.value,
    t('host.copySelect.on'), t('host.copySelect.off', { keys: MAC ? '⌘C' : 'Ctrl Shift C' }))}
  {@render yn('f-right-paste', t('host.rightPaste'), () => rightClickPaste, (v) => (rightClickPaste = v), inherited!.rightClickPaste.value,
    t('host.rightPaste.on'), t('host.rightPaste.off'))}
{/snippet}

{#snippet logFields()}
  {@render yn('f-auto-log', t('host.autoLog'), () => autoLog, (v) => (autoLog = v), inherited!.autoLog.value,
    t('host.autoLog.on'), t('host.autoLog.off'))}
{/snippet}

{#snippet lookFields()}
  <label for="f-font">{t('host.font')}</label>
  <!-- A select, not input + datalist: WKWebView (macOS) shows no datalist suggestions. -->
  <select id="f-font" bind:value={() => fontChoice, pickFont}>
    <option value="">{inherited?.look.fontFamily ? inh(`${inherited.look.fontFamily.value}`) : t('host.font.program')}</option>
    {#each systemFonts ?? [] as f (f)}<option value={f} style:font-family={fontStack(f, 'var(--font-mono)')}>{f}</option>{/each}
    <option value={OTHER_FONT}>{t('host.font.other')}</option>
  </select>
  {#if fontChoice === OTHER_FONT}
    <input id="f-font-custom" class="other" bind:this={fontInput} bind:value={fontFamily} maxlength="64" spellcheck="false"
      aria-label={t('host.font.name')} pattern={FONT_PATTERN} title={t('host.font.title')} placeholder={t('host.font.placeholder')} />
  {/if}
  {#if missingFont}
    <p class="warn wide" role="status">
      {t('host.font.missing', { font: missingFont })}
    </p>
  {:else if fontUnreadable}
    <p class="warn wide" role="status">
      {t('host.font.unreadable', { font: previewFont })}
    </p>
  {/if}

  <label for="f-font-size">{t('host.fontSize')}</label>
  <input id="f-font-size" type="number" min="8" max="32" bind:value={fontSize} placeholder={`${inherited!.look.fontSize.value}`} />

  <label for="f-scheme">{t('host.colors')}</label>
  <select id="f-scheme" bind:value={scheme}>
    <option value="">{inh(inherited!.look.colors.value.scheme === 'custom' ? t('host.colors.inheritedCustom') : B ? SCHEME_NAMES[inherited!.look.colors.value.scheme] : SCHEME_NAMES[inherited!.look.colors.value.scheme].toLowerCase())}</option>
    {#each Object.entries(SCHEME_NAMES) as [k, v] (k)}{#if !twin(k, inherited!.look.colors.value.scheme)}<option value={k}>{v}</option>{/if}{/each}
    <option value="custom">{t('host.colors.custom…')}</option>
  </select>
  {#if scheme === 'custom'}
    <span class="label">{t('host.colors.own')}</span>
    <div class="palette">
      {#each SWATCHES as k (k)}
        <label class="swatch">{t(`host.colors.${k}`)}<input type="color" bind:value={custom[k]} /></label>
      {/each}
      <span class="ansi" role="group" aria-label={t('host.colors.ansi')}>
        {#each custom.ansi as _, i (i)}
          <input type="color" aria-label={t('host.colors.ansiN', { i })} title="ANSI {i}" bind:value={custom.ansi[i]} />
        {/each}
      </span>
      <button type="button" class="small" onclick={() => (custom = customFrom($state.snapshot(inherited!.look.colors.value)))}>
        {t('host.colors.fromDefaults')}</button>
    </div>
  {/if}

  <label for="f-cursor">{t('host.cursor')}</label>
  <div class="row">
    <select id="f-cursor" class="grow" bind:value={cursorStyle}>
      <option value="">{inh(CURSOR_STYLES[inherited!.look.cursorStyle.value])}</option>
      {#each Object.entries(CURSOR_STYLES) as [k, v] (k)}{#if !twin(k, inherited!.look.cursorStyle.value)}<option value={k}>{v}</option>{/if}{/each}
    </select>
    <select class="grow" aria-label={t('host.blink')} bind:value={cursorBlink}>
      <option value="">{B ? t(inherited!.look.cursorBlink.value ? 'host.blink.on' : 'host.blink.off') : t('host.blink.inherit', { v: t(inherited!.look.cursorBlink.value ? 'host.yes' : 'host.no') })}</option>
      {#if !twin('true', inherited!.look.cursorBlink.value)}<option value="true">{t('host.blink.on')}</option>{/if}
      {#if !twin('false', inherited!.look.cursorBlink.value)}<option value="false">{t('host.blink.off')}</option>{/if}
    </select>
  </div>

  <label for="f-line-height">{t('host.lineHeight')}</label>
  <input id="f-line-height" type="number" min="100" max="200" step="5" bind:value={lineHeight}
    placeholder={`${inherited!.look.lineHeight.value}`} />

  {@render yn('f-bold', t('host.bold'), () => boldBright, (v) => (boldBright = v), inherited!.look.boldBright.value, t('host.bold.on'), t('host.bold.off'))}

  <div class="preview wide" aria-label={t('host.preview')} style:background={p.background} style:color={p.foreground}
    style:font-size="{effSize}px" style:line-height={effLine / 100} style:--cursor={p.cursor}
    style:font-family={fontStack(previewFont || null, 'var(--font-mono)')}>
    <div>root@aix01:/home/root$ ls -l <b style:color={(boldBright ? boldBright === 'true' : inherited?.look.boldBright.value) ? p.ansi[15] : p.foreground}>{t('host.preview.bold')}</b> <span style:background={p.selection}>{t('host.preview.selected')}</span><span class={['cur', effCursor, { blink: effBlink }]}>&nbsp;</span></div>
    <div>{t('host.preview.icons')} <span aria-label={t('host.preview.iconsLabel')}>{'     '}</span></div>
    <div class="colors">{#each p.ansi as c, i (i)}<span style:background={c} title="ANSI {i}"></span>{/each}</div>
  </div>
{/snippet}

{#snippet tabField()}
  <label for="f-tab-color">{t('host.tabColor')}</label>
  <select id="f-tab-color" bind:value={tabColor}>
    <option value="">{inh(inherited?.look.tabColor ? TAB_COLORS[inherited.look.tabColor.value].label.toLowerCase() : t('host.none'))}</option>
    {#each Object.entries(TAB_COLORS) as [k, v] (k)}{#if !twin(k, inherited?.look.tabColor?.value ?? 'none')}<option value={k}>{v.label}</option>{/if}{/each}
  </select>
{/snippet}

{#snippet vtFields()}
  {@render yn('f-udk', t('host.udk'), () => udk, (v) => (udk = v), inherited!.udk.value, t('host.udk.on'), t('host.no'))}
  <label for="f-nrcs">{t('host.nrcs')}</label>
  <select id="f-nrcs" bind:value={nrcs}>
    <option value="">{inh(inherited?.nrcs ? NRCS[inherited.nrcs.value] : t('host.nrcs.none'))}</option>
    {#each Object.entries(NRCS) as [k, v] (k)}<option value={k}>{v}</option>{/each}
  </select>
  <label for="f-answerback">Answerback</label>
  <input id="f-answerback" bind:value={answerback} maxlength="32" spellcheck="false" autocomplete="off"
    pattern="[ -~]*" title={t('host.answerback.title')}
    placeholder={inherited?.answerback ? `${inherited.answerback.value}` : t('host.none')} />
  {#if (udk ? udk === 'true' : inherited?.udk.value)}
    <p class="warn wide" role="note">{t('host.udk.warn')}</p>
  {/if}
{/snippet}

<!-- Windows' own clients exist only on Windows: elsewhere the choice is not shown, unless a host
     (or the defaults, e.g. from a file synced with Windows) asks for one; then it stays to switch
     back to the built-in client, which is the only other choice listed. -->
{#snippet rdpClient()}
  {#if WINDOWS || (rdpBackend && rdpBackend !== 'builtin') || inherited!.rdpBackend.value !== 'builtin'}
    <label for="f-rdp-backend">{t('host.rdpClient')}</label>
    <select id="f-rdp-backend" bind:value={rdpBackend} title={t('host.rdpClient.title')}>
      <option value="">{inh(RDP_BACKENDS[inherited!.rdpBackend.value])}</option>
      {#each Object.entries(RDP_BACKENDS) as [value, label] (value)}
        {#if !twin(value, inherited!.rdpBackend.value) && (WINDOWS || value === 'builtin' || value === rdpBackend)}<option {value}>{label}</option>{/if}
      {/each}
    </select>
    {#if !WINDOWS}<p class="hint">{t('host.rdpClient.notHere')}</p>{/if}
  {/if}
{/snippet}

{#snippet desktopFields()}
  {@render pick('f-rdp-colors', t('host.rdpColors'), () => rdpColors, (v) => (rdpColors = v as '' | '16' | '24' | '32'), COLORS, String(inherited!.rdpColors.value))}
  {@render pick('f-rdp-speed', t('host.rdpSpeed'), () => rdpSpeed, (v) => (rdpSpeed = v as '' | RdpSpeed), SPEEDS, inherited!.rdpSpeed.value)}
{/snippet}

{#snippet terminalCards()}
  <section class="card"><h3>{t('host.card.screen')}</h3><div class="grid">{@render screenFields()}</div></section>
  <section class="card"><h3>{t('host.card.input')}</h3><div class="grid">{@render inputFields()}</div></section>
  <section class="card"><h3>{t('host.card.log')}</h3><div class="grid">{@render logFields()}</div></section>
{/snippet}

{#snippet clipboardField(builtin: boolean)}
  {@render yn('f-rdp-clipboard', t('host.clipboard'), () => rdpClipboard, (v) => (rdpClipboard = v), builtin,
    t('host.clipboard.on'), t('host.clipboard.off'))}
{/snippet}

{#snippet resourceFields()}
  <!-- A host's own, never a default: the password goes to a server that proved only its certificate. -->
  {#if !defaults && builtinClient}
    {@render yn('f-rdp-without-nla', t('host.withoutNla'), () => rdpWithoutNla, (v) => (rdpWithoutNla = v), inherited!.rdpWithoutNla.value, t('host.withoutNla.on'), t('host.withoutNla.off'))}
  {/if}
  {@render clipboardField(inherited!.rdpClipboard.value)}
  <!-- Sound, smart cards and security keys in every client (the built-in one plays sound here or not at all); whole drives
       only through Windows' own client, chosen folders only through the built-in one; printers through
       Windows' own client, or outside Windows through the built-in one. -->
  {@render pick('f-rdp-sound', t('host.sound'), () => rdpSound, (v) => (rdpSound = v as '' | RdpSound), SOUNDS, inherited!.rdpSound.value)}
  {#if !windowsClient && (rdpSound || inherited!.rdpSound.value) === 'server'}<p class="hint">{t('host.sound.builtinHint')}</p>{/if}
  {#if windowsClient}
    {@render yn('f-rdp-drives', t('host.drives'), () => rdpDrives, (v) => (rdpDrives = v), inherited!.rdpDrives.value, t('host.drives.on'), t('host.drives.off'))}
    {@render yn('f-rdp-printers', t('host.printers'), () => rdpPrinters, (v) => (rdpPrinters = v), inherited!.rdpPrinters.value, t('host.printers.on'), t('host.printers.off'))}
  {:else if builtinClient}
    {@render yn('f-rdp-drives', t('host.share'), () => rdpDrives, (v) => (rdpDrives = v), inherited!.rdpDrives.value, t('host.share.on'), t('host.share.off'))}
    {#if !defaults && (fromTri(rdpDrives) ?? inherited!.rdpDrives.value)}
      <span class="label">{t('host.share.list')}</span>
      <RdpFolders host={selfId} label={t('host.share.list')} />
    {/if}
    {#if !WINDOWS}
      {@render yn('f-rdp-printers', t('host.printers'), () => rdpPrinters, (v) => (rdpPrinters = v), inherited!.rdpPrinters.value, t('host.printers.on'), t('host.printers.off'))}
    {/if}
  {/if}
  {@render yn('f-rdp-smart-cards', t('host.smartCards'), () => rdpSmartCards, (v) => (rdpSmartCards = v), inherited!.rdpSmartCards.value, t('host.smartCards.on'), t('host.smartCards.off'))}
  {#if fromTri(rdpSmartCards) ?? inherited!.rdpSmartCards.value}
    <p class="hint">{t('host.smartCards.hint')}{#if !MAC && !WINDOWS}{' '}{t('host.smartCards.linux')}{/if}</p>
  {/if}
  {@render yn('f-rdp-security-keys', t('host.securityKeys'), () => rdpSecurityKeys, (v) => (rdpSecurityKeys = v), inherited!.rdpSecurityKeys.value, t('host.smartCards.on'), t('host.smartCards.off'))}
  <!-- The system client in a tab has no switch for it: said whatever is chosen here. -->
  {#if windowsClient && (rdpBackend || inherited!.rdpBackend.value) === 'embedded'}
    <p class="hint">{t('host.securityKeys.embedded')}</p>
  {:else if fromTri(rdpSecurityKeys) ?? inherited!.rdpSecurityKeys.value}
    <p class="hint">{t(WINDOWS ? 'host.securityKeys.windows' : 'host.securityKeys.hint')}</p>
  {/if}
{/snippet}

<!-- One of the protocol's folded sections. Its fields stay in the page while closed: validation needs them. -->
{#snippet foldBody(id: FoldId)}
  {#if id === 'klucz'}
    <div class="grid">{@render sshKeyField()}{@render sshCertField()}</div>
    {@render kerberosCard(false)}
  {:else if id === 'przez'}
    <div class="grid">{@render jumpField()}</div>
    {#if protocol === 'ssh'}{@render forwardsCard()}{/if}
  {:else if id === 'terminal'}
    {@render terminalCards()}
    <section class="card"><h3>{t('common.section.wyglad')}</h3><div class="grid">{@render lookFields()}</div></section>
    <section class="card"><h3>{t('host.card.tab')}</h3><div class="grid">{@render tabField()}</div></section>
    <section class="card"><h3>{t('host.card.vtTerminal')}</h3><div class="grid">{@render vtFields()}</div></section>
  {:else if id === 'pulpit'}
    <div class="grid">
      {#if protocol === 'rdp'}{@render rdpClient()}{@render desktopFields()}{@render keymapField(true)}{/if}
      {@render tabField()}
    </div>
  {:else if id === 'zasoby'}
    <div class="grid">{#if protocol === 'vnc'}{@render clipboardField(false)}{:else}{@render resourceFields()}{/if}</div>
  {:else if id === 'polaczenie'}
    <div class="grid">{@render connection()}</div>
    {#if protocol === 'ssh'}
      <section class="card"><h3>SSH</h3><div class="grid">{@render sshOptions()}</div></section>
      <section class="card"><h3>{t('host.card.afterLogin')}</h3><div class="grid">{@render loginField()}</div></section>
    {:else if protocol === 'rdp' && builtinClient}
      {@render kerberosCard(true)}
    {/if}
  {:else}
    <div class="grid">
      {@render parentField()}
      <label for="f-notes">{t('host.notes')}</label>
      <textarea id="f-notes" bind:value={notes} rows="4" maxlength={MAX_NOTES} {@attach fromAction(validate, () => maxBytes(MAX_NOTES))} spellcheck="false"
        placeholder={t('host.notes.placeholder')}></textarea>
    </div>
  {/if}
{/snippet}

<!-- The click comes from nowhere: tabs are buttons. -->
<form bind:this={form} class={{ host: !defaults && !folder, folder, defaults }} data-tabs-host novalidate onsubmit={save} style:--own={JSON.stringify(t('host.own'))}>
  {#if heading}
    <header><h2 id="editor-title">{title}</h2>{#if headSub}<span class="hint">{headSub}</span>{/if}</header>
  {/if}

  {#if loaded && folder}
    <div class="grid">
      <label for="f-name">{t('host.name')}</label>
      <input id="f-name" bind:this={nameInput} bind:value={name} required maxlength="200" />
      {@render parentField()}
      <!-- The one thing a folder passes down: its hosts' tabs take the colour. -->
      <label for="f-tab-color">{t('host.folderColor')}</label>
      <div class="stack-tight">
        <div class="color-pick">
          <select id="f-tab-color" bind:value={tabColor} aria-describedby="f-tab-color-hint">
            <!-- No colour of its own: the folder passes on the one from above, if any. -->
            <option value="">{inherited?.look.tabColor ? inh(TAB_COLORS[inherited.look.tabColor.value].label.toLowerCase()) : cap(t('host.none'))}</option>
            {#each Object.entries(TAB_COLORS) as [k, v] (k)}{#if k !== 'none'}<option value={k}>{v.label}</option>{/if}{/each}
          </select>
          <span class="swatch" aria-hidden="true"
            style:background={TAB_COLORS[tabColor || inherited?.look.tabColor?.value || 'none'].css}></span>
        </div>
        <p class="hint" id="f-tab-color-hint">{t('host.folderColor.hint')}</p>
      </div>
    </div>
  {:else if loaded && defaults}
    <!-- The tabs (Terminal | Wygląd | SSH | RDP) are the dialog's; this form holds one group's panels. -->
    {#if group === 'terminal'}
      <div {...viewPanel('terminal')}>
        <section class="card"><h3>{t('host.card.connection')}</h3><div class="grid">{@render connection()}</div></section>
        {@render terminalCards()}
        <!-- Rarely changed: folded until asked for (open when it holds own values or a refused field). -->
        <details class="card more" bind:open={vtOpen} ontoggle={shown}>
          <summary><h3>{t('host.card.vt')}</h3><span class="hint">{t('host.card.vt.hint')}</span></summary>
          <div class="grid">{@render vtFields()}</div>
        </details>
      </div>
      <div {...viewPanel('wyglad')}>
        <section class="card"><h3>Terminal</h3><div class="grid">{@render lookFields()}</div></section>
      </div>
      <div {...viewPanel('ssh')}>
        <section class="card"><h3>{t('host.card.login')}</h3><div class="grid">{@render sshKeyField()}{@render myKeyField()}{@render sshCertField()}{@render jumpField()}</div></section>
        <section class="card"><h3>{t('host.card.ssh')}</h3><div class="grid">{@render sshOptions()}</div></section>
        {@render kerberosCard(false)}
        <section class="card"><h3>{t('host.card.afterLogin')}</h3><div class="grid">{@render loginField()}</div></section>
      </div>
    {:else}
      <div {...viewPanel('rdp')}>
        <section class="card"><h3>{t('host.card.connection')}</h3><div class="grid">{@render connection()}{@render rdpClient()}</div></section>
        <section class="card"><h3>{t('common.section.pulpit')}</h3><div class="grid">{@render desktopFields()}{@render keymapField(true)}</div></section>
        <section class="card"><h3>{t('common.section.zasoby')}</h3><div class="grid">{@render resourceFields()}</div></section>
        {#if builtinClient}{@render kerberosCard(true)}{/if}
      </div>
    {/if}
  {:else if loaded}
    <!-- Protocol: the fields of the others stay hidden, their values are kept. -->
    <div class="proto" role="radiogroup" aria-label={t('host.protocol')}>
      <!-- One highlight slides to the chosen protocol (`slideMark`). -->
      <div class="seg" {@attach fromAction(slideMark, () => ({ pick: 'label.on', deps: protocol }))}>
        {#each ['ssh', 'rdp', 'vnc', 'telnet'] as const as v (v)}
          <label class={{ on: protocol === v }}>
            <input type="radio" name="protocol" id={v === 'ssh' ? 'f-protocol' : undefined} bind:group={protocol} value={v} onchange={protocolChosen} />{PROTOCOLS[v].label}
          </label>
        {/each}
      </div>
    </div>

    <div class="scroll">
      <div class="top">
        <div class="field">
          <label for="f-name">{t('host.name')}</label>
          <input id="f-name" bind:this={nameInput} bind:value={name} maxlength="200" placeholder={t('host.name.placeholder')} />
        </div>
        <div class="line addr">
          <div class="field">
            <label for="f-address">{t('host.address')}</label>
            <div class="row">
              <input id="f-address" class="grow" bind:value={address} required maxlength="255" spellcheck="false"
                placeholder={preset && !preset.addresses.length ? t(`host.proxmox.${preset.reason ?? 'none'}`) : t('host.address.placeholder')} onchange={splitTyped}
                aria-invalid={addressMissing && !address} />
              {#if preset && preset.addresses.length > 1}
                <select class="found" aria-label={t('host.proxmox.addresses')} bind:value={address}>
                  {#each preset.addresses as a (a)}<option value={a}>{a}</option>{/each}
                </select>
              {/if}
            </div>
            {#if addressMissing && !address}<p class="error" role="alert">{t('host.address.required')}</p>{/if}
          </div>
          <div class="field">
            <label for="f-port">Port</label>
            <input id="f-port" type="number" min="1" max="65535" bind:value={port} placeholder={`${PROTOCOLS[protocol].port}`} />
          </div>
        </div>
        {#if split}<p class="done" role="status">{split}</p>{/if}
        <div class="line">
          <div class="field">
            <label for="f-user">{t('host.user')}</label>
            <input id="f-user" bind:value={username} maxlength="256" spellcheck="false" autocomplete="off" placeholder={t('host.none')} />
          </div>
          <div class="field">
            <label for="f-password">{t('host.password')}</label>
            <div class="row">
              <input id="f-password" class="grow" type="password" bind:value={newPassword} maxlength="1024" autocomplete="new-password"
                disabled={clearPassword}
                placeholder={t(clearPassword ? 'host.password.removed' : ownPassword ? 'host.password.saved' : 'host.password.none')} />
              {#if ownPassword}
                <button type="button" onclick={() => { clearPassword = !clearPassword; newPassword = ''; }}>
                  {t(clearPassword ? 'host.undo' : 'host.clear')}</button>
              {/if}
            </div>
          </div>
        </div>
      </div>

      <div>
        {#each foldsFor(protocol) as id (id)}
          {const said = $derived(caption(id))}
          <details class="fold" ontoggle={shown}>
            <summary><span>{foldLabel(id, protocol)}</span><small class={{ bad: said.warn }} title={said.text}>{said.text}</small></summary>
            <div class="body">{@render foldBody(id)}</div>
          </details>
        {/each}
      </div>
    </div>
    <!-- Below the sections, so switching the protocol never moves what is above (the list, the fields). -->
    {#if protocol === 'telnet'}
      <p class="warn" role="note"><span class="chip"><Icon name="lockOpen" size={13} />{t('host.telnet.chip')}</span>{t('host.telnet.warn')}</p>
    {/if}
    {#if protocol === 'vnc'}
      <p class="warn" role="note"><span class="chip"><Icon name="lockOpen" size={13} />{t('host.telnet.chip')}</span>{t('host.vnc.unchecked')}</p>
    {/if}
    {#if protocol === 'ssh' && effLegacy}
      <p class="warn" role="note"><span class="chip"><Icon name="lockOpen" size={13} />{t('host.legacy.chip')}</span>{t('host.legacy.warn')}</p>
    {/if}
  {/if}

  {#if error}<p class="error" role="alert">{error}</p>{/if}

  <div class="actions">
    {#if mode.kind === 'edit'}
      <button type="button" class="danger" onclick={() => (askDelete = true)}>{t(folder ? 'host.deleteFolder…' : 'host.deleteHost…')}</button>
      <!-- Off with unsaved input: opening the window would drop it. -->
      {#if loaded && !folder && onproxmox}
        <button type="button" disabled={busy || changed} onclick={() => onproxmox(mode.id)}>{t('main.proxmox.menu')}</button>
      {/if}
    {/if}
    <span class="spacer"></span>
    {#if mode.kind !== 'new'}
      <span class="state" role="status">
        {#if changed}<span class="dot" aria-hidden="true"></span>{t('host.unsaved')}{:else if done && stay}<span class="done">{done}</span>{/if}
      </span>
    {/if}
    {#if !stay}<button type="button" onclick={close}>{t('host.cancel')}</button>{/if}
    {#if mode.kind === 'new'}
      <button type="submit" class={folder ? 'primary' : ''} disabled={!loaded || busy}>{t('host.add')}</button>
      {#if !folder}<button type="submit" value="connect" class="primary" disabled={!loaded || busy}>{t('host.addConnect')}</button>{/if}
    {:else}
      <button type="submit" class={['primary', { saved: savedPulse }]} disabled={!loaded || busy || !changed}>{t('host.save')}</button>
    {/if}
  </div>
</form>

{#if askDelete}
  <ConfirmDialog title={t(folder ? 'host.deleteFolder.ask' : 'host.deleteHost.ask')} ok={t(folder ? 'host.deleteFolder' : 'host.deleteHost')} onanswer={remove}
    text={t(folder ? 'host.deleteFolder.text' : 'host.deleteHost.text', { name })} />
{/if}
{#if askDiscard}
  <ConfirmDialog title={t('host.discard.ask')} ok={t('host.discard')}
    onanswer={(yes) => { askDiscard = false; if (yes) ondone(false); }} />
{/if}

<style>
  form {
    /* A quieter line than field borders, for the boxes around groups of settings. */
    --line: color-mix(in srgb, var(--border) 45%, transparent);
    --group: color-mix(in srgb, var(--bg) 55%, var(--surface));
    container-type: inline-size;
    display: grid; gap: var(--space-4); padding: var(--space-5) var(--space-6); max-height: calc(100vh - 64px); overflow: auto;
  }
  form.defaults { max-height: none; padding: var(--space-4) 0; overflow: visible; }
  header { display: flex; align-items: baseline; gap: var(--space-3); min-width: 0; }
  header .hint { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  h2 { margin: 0; flex: none; min-width: 0; max-width: 70%; font-size: var(--text-lg); font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* Controls are 32 px, on the 4 px grid. */
  form :is(input:not([type='radio'], [type='color']), select, button) { height: var(--control-h); }
  form textarea { min-height: var(--control-h); }
  .stack, .body { display: grid; gap: var(--space-4); align-content: start; }
  .stack[hidden] { display: none; }
  /* The section's own width decides the layout, not the dialog's. */
  .body { container-type: inline-size; }

  /* A host: the header, protocol and buttons stay, what is between them scrolls. */
  form.host { display: flex; flex-direction: column; gap: 14px; padding: var(--space-5); max-height: calc(100vh - clamp(16px, 8vh, 80px) - 16px); overflow: hidden; }
  /* The padding keeps focus rings from being cut off. `relative`: hidden absolute texts (the forwards
     list) stay inside, else the dialog itself scrolls and the header slides out. */
  .scroll { position: relative; min-height: 0; overflow: auto; display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--space-4); align-content: start; margin: -2px; padding: 2px; }

  /* What is typed almost always: the name above its field. */
  .top, .field { display: grid; gap: var(--space-1); align-content: start; min-width: 0; }
  .top { --control-h: 36px; gap: var(--space-3); }
  .top label { font-weight: 400; font-size: var(--text-help); color: var(--fg-muted); }
  .top input { padding: 0 var(--space-3); background: var(--surface); }
  .field input { min-width: 0; }
  .line { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--space-3); }
  .line.addr { grid-template-columns: minmax(0, 1fr) 100px; }

  /* Everything else folded: title on the left, what it holds on the right. */
  .fold { border-top: 1px solid var(--line); }
  .fold > summary span { flex: none; font-weight: 400; }
  .fold > summary small {
    margin-left: auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--text-sm); color: var(--fg-muted);
  }
  .fold > summary small.bad { color: var(--warn); }
  .fold > .body { padding: var(--space-2) 0 var(--space-4); }

  /* Each group of settings in its own box, its title above the fields. */
  .stack-tight { display: grid; gap: var(--space-1); }
  .stack-tight .hint { margin: 0; }
  .color-pick { display: flex; align-items: center; gap: var(--space-2); }
  .color-pick select { flex: 1; min-width: 0; }
  .color-pick .swatch { flex: none; width: 16px; height: 16px; border-radius: 50%; border: 1px solid var(--border); }
  .card {
    margin: 0; padding: var(--space-4); border: 1px solid var(--line); border-radius: var(--radius); background: var(--group);
    display: grid; gap: var(--space-3);
  }
  .card h3 { margin: 0; font-size: var(--text-md); font-weight: 500; }
  /* A folded card or section: the whole title row opens it, with a chevron that turns. */
  details > summary { display: flex; align-items: baseline; gap: var(--space-2); cursor: pointer; list-style: none; border-radius: var(--radius); }
  details.more > summary { margin: calc(-1 * var(--space-1)); padding: var(--space-1); }
  .fold > summary { padding: 10px var(--space-1); }
  details > summary::-webkit-details-marker { display: none; }
  details > summary::before {
    content: ''; flex: none; align-self: center; width: 6px; height: 6px; margin: 0 2px;
    border-right: 1.5px solid var(--fg-muted); border-bottom: 1.5px solid var(--fg-muted);
    transform: rotate(-45deg); transition: transform var(--dur-pop) var(--ease-move);
  }
  details[open] > summary::before { transform: rotate(45deg); }
  details.more > summary:hover h3 { color: var(--fg); }
  .fold > summary:hover { background: var(--muted); }
  details.more > summary .hint { font-size: var(--text-sm); }
  details.more:not([open]) { gap: 0; }
  .card > .hint { margin: calc(-1 * var(--space-2)) 0 0; font-size: var(--text-sm); }

  /* Protocol switch: equal parts of one track. */
  .seg { display: flex; gap: 4px; padding: 4px; border-radius: var(--radius); background: var(--bg); position: relative; }
  /* The chosen protocol's plate, one piece that slides between them. */
  .seg:global([data-mark])::before {
    content: ''; position: absolute; inset: 4px auto 4px 0; width: var(--mw); transform: translateX(var(--mx));
    border-radius: var(--radius-sm); background: var(--plate); pointer-events: none;
  }
  .seg:global([data-mark='glide'])::before { transition: transform var(--dur-pop) var(--ease-move), width var(--dur-pop) var(--ease-move); }
  .seg label {
    flex: 1; display: grid; place-items: center; height: 30px; border-radius: var(--radius-sm); cursor: pointer; font-weight: 400; position: relative;
    color: var(--fg-muted);
  }
  .seg label:not(.on):hover { background: var(--muted); color: var(--fg); }
  .seg label.on { color: var(--plate-ink); }
  /* Until the plate is measured, the chosen one is marked by itself. */
  .seg:not([data-mark]) label.on { background: var(--plate); }
  .seg input { position: absolute; opacity: 0; width: 100%; height: 100%; margin: 0; cursor: pointer; }
  .seg label:has(input:focus-visible) { outline: 2px solid var(--ring); outline-offset: -2px; }

  /* A value set for this element (not inherited): said in words next to the label, not only by colour.
     No :has() inside :has() (not allowed: the browser would drop the whole rule). */
  .grid > label:has(+ input:not([required], #f-name, #f-user):not(:placeholder-shown))::after,
  .grid > label:has(+ select:not(#f-parent, #f-my-key) > option[value='']:not(:checked))::after,
  .grid > label:has(+ .row > select:first-child > option[value='']:not(:checked))::after,
  .grid > label:has(+ .row > input.grow:not([required], #f-password):not(:placeholder-shown))::after,
  .grid > label:has(+ textarea:not(#f-notes):not(:placeholder-shown))::after {
    content: var(--own); margin-left: var(--space-2); padding: 0 6px; border-radius: var(--radius-sm); font-size: var(--text-sm); font-weight: 500;
    color: var(--fg-muted); border: 1px solid var(--border); vertical-align: 1px;
  }
  /* A value set for this element: a bar at the left of the field. */
  .grid > input:not([required], #f-name, #f-user):not(:placeholder-shown), .grid > select:not(#f-parent, #f-my-key):has(> option[value='']:not(:checked)),
  .row > select:first-child:has(> option[value='']:not(:checked)), .row > input.grow:not([required], #f-password):not(:placeholder-shown),
  .grid > textarea:not(#f-notes):not(:placeholder-shown) {
    box-shadow: inset 3px 0 0 var(--accent);
  }
  /* Name of a setting on the left, the field on the right. */
  .grid { display: grid; grid-template-columns: minmax(140px, 200px) minmax(0, 1fr); gap: var(--space-3) var(--space-6); align-items: start; }
  span.label { font-weight: 500; }
  .grid > label, .label { grid-column: 1; align-self: start; padding-top: 6px; line-height: 1.3; min-width: 0; overflow-wrap: anywhere; }
  @container (max-width: 560px) {
    .grid { grid-template-columns: minmax(0, 1fr); gap: var(--space-2); }
    .grid > label { padding-top: var(--space-2); }
  }
  .grid > select, .grid > input { min-width: 0; }
  .grid > input.other, .grid > .hint { grid-column: 2; }
  /* A note belongs to the field above it. */
  .grid > .hint { margin: calc(-1 * var(--space-1)) 0 var(--space-1); }
  @container (max-width: 560px) { .grid > input.other, .grid > .hint { grid-column: 1; } }
  .row { display: flex; flex-wrap: wrap; gap: var(--space-2); align-items: center; min-width: 0; }
  .row select, .row input.grow { flex: 1; min-width: 0; }
  .row select.found { flex: 0 1 40%; }
  .row input:not(.grow) { width: 5.5em; }
  .palette { display: flex; flex-wrap: wrap; gap: var(--space-2); align-items: center; }
  .swatch { display: grid; justify-items: center; font-size: var(--text-sm); color: var(--fg-muted); }
  .palette input[type='color'] { width: 28px; height: 24px; padding: 0; border: 1px solid var(--border); }
  .ansi { display: grid; grid-template-columns: repeat(8, 28px); gap: 2px; }
  .small { height: var(--control-h) !important; padding: 0 var(--space-2); font-size: var(--text-sm); }
  .preview {
    padding: var(--space-2); border: 3px solid; border-radius: var(--radius-sm); font-size: var(--text-help);
    display: grid; gap: var(--space-2);
  }
  .preview .cur { display: inline-block; width: 0.6em; }
  .preview .cur.block { background: var(--cursor); }
  .preview .cur.underline { box-shadow: inset 0 -2px 0 var(--cursor); }
  .preview .cur.bar { box-shadow: inset 2px 0 0 var(--cursor); }
  .preview .cur.blink { animation: blink 1s step-end infinite; }
  @keyframes blink { 50% { opacity: 0; } }
  @media (prefers-reduced-motion: reduce) { .preview .cur.blink { animation: none; } }
  .preview .colors { display: flex; gap: 2px; }
  .preview .colors span { width: 16px; height: 12px; }
  .wide { grid-column: 1 / -1; }
  .mono { font-family: var(--font-mono); }
  /* The buttons stay at the bottom of whatever scrolls (the form, or the settings panel): content passes under them. */
  .actions {
    --bleed: var(--space-6);
    display: flex; gap: var(--space-2); flex-wrap: wrap; align-items: center;
    position: sticky; bottom: 0; z-index: 2; margin-inline: calc(-1 * var(--bleed)); padding: var(--space-3) var(--bleed);
    background: var(--surface); border-top: 1px solid var(--line);
  }
  form.defaults .actions { --bleed: var(--space-5); }
  /* Not sticky: the form itself never scrolls here, and sticking would lift the buttons off the edge. */
  form.host .actions { --bleed: var(--space-5); --control-h: 36px; position: static; margin-bottom: calc(-1 * var(--space-5)); padding-block: 0 var(--space-5); border: 0; }
  form.host .actions button { padding: 0 14px; }
  /* One row also with "Usuń host…" and "Proxmox…": the unsaved note breaks into two lines instead. */
  form.host .actions { flex-wrap: nowrap; }
  form.host .actions button { flex: none; }
  .actions .spacer:has(+ .state) { display: none; }
  .state { flex: 1 1 0; min-width: min-content; justify-content: flex-end; }
  /* Here the form itself scrolls, and sticking counts from inside its padding: without the matching
     `bottom` the buttons sat 20 px too high, over the fields, with an empty strip below them. */
  form:not(.host, .defaults) .actions { margin-bottom: calc(-1 * var(--space-5)); bottom: calc(-1 * var(--space-5)); padding-bottom: var(--space-4); }
  .tag { margin-left: var(--space-2); padding: 1px 6px; border: 1px solid var(--warn); border-radius: var(--radius-sm); font-size: var(--text-sm); color: var(--warn-fg); background: var(--warn-bg); vertical-align: 1px; }
  .cert { display: flex; align-items: center; gap: var(--space-1); }
  .cert.bad { color: var(--warn); }
  .state { display: inline-flex; align-items: center; gap: var(--space-2); font-size: var(--text-sm); color: var(--fg-muted); }
  .state .dot { width: 6px; height: 6px; border-radius: 50%; background: var(--accent); }
  .done { margin: 0; color: var(--accent); }
  /* What a window resize does: choices as cards, two per row (one in a narrow window). */
  .label.wide { padding-top: var(--space-1); font-weight: 500; }
  .modes { grid-column: 1 / -1; display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--space-2); }
  @container (max-width: 560px) { .modes { grid-template-columns: minmax(0, 1fr); } }
  .mode {
    display: flex; gap: var(--space-2); align-items: center; min-height: var(--control-h); padding: var(--space-1) var(--space-3); cursor: pointer;
    border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--surface); font-weight: normal;
  }
  .mode:hover { border-color: var(--fg-muted); }
  .mode:has(input:checked) { border-color: var(--accent); background: var(--selection); }
  .mode:has(input:focus-visible) { outline: 2px solid var(--ring); outline-offset: 1px; }
  .mode input { flex: none; margin: 0; width: auto; height: auto; accent-color: var(--accent); }
  .mode b { font-weight: 500; }
  .row .small[aria-pressed='true'] { border-color: var(--accent); color: var(--accent); }
  /* Same look as the bar over a session (WarningBar): tokens, a pill with the name. */
  .warn {
    margin: 0; padding: var(--space-2) var(--space-3); font-size: var(--text-sm);
    color: var(--warn-fg); background: var(--warn-bg); border: 1px solid var(--warn); border-radius: var(--radius);
  }
  .warn .chip {
    display: inline-flex; align-items: center; gap: 4px; margin-right: var(--space-2); padding: 1px 8px;
    border: 1px solid var(--warn); border-radius: var(--radius-sm); font-weight: 600; white-space: nowrap; vertical-align: 1px;
  }
</style>
