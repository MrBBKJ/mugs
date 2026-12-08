<script lang="ts" module>
  export type EditorMode =
    | { kind: 'edit'; id: string }
    | { kind: 'new'; folder: boolean; parent: string | null }
    | { kind: 'defaults' };
</script>

<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import {
    api, CURSOR_STYLES, MAX_NOTES, NO_JUMP, ENCODINGS, KEYMAPS, keymapFrom, keymapName, keymapValue, NRCS, PROTOCOLS,
    RDP_BACKENDS, RESIZE_MODES, SCREEN_LIMITS, screenText, type ResizeMode, TERMINAL_GROUPS, TERMINAL_TYPE_PATTERN, TERMINAL_TYPES, TERMINAL_UNSUPPORTED,
    type Appearance, type Colors, type CursorStyle, type EffectiveView, type Group, type Inherits, type KeyMapDef, type Nrcs, type Protocol,
    type Bell, type FileSettings, type RdpBackend, type RdpSound, type RdpSpeed, type Scheme, type Screen, type SettingsInput, type TabColor,
  } from './api';
  import { BASE_FONT, fontInstalled, fontStack, palette, SCHEME_NAMES, TAB_COLORS } from './vt';
  import { splitAddress } from './address';
  import { MAC } from './combo';
  import { groupOf, keepSection, sectionsFor, type DefaultsView } from './hostSections';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Tabs from './Tabs.svelte';
  import Icon from './Icon.svelte';
  import { keepaliveRule, maxBytes, validate } from './validate';

  let { mode, hosts, folders = [], at = null, ondone, stay = false, heading = true, dirty = $bindable(false), group = 'terminal', view = $bindable('terminal'), part = 'all' }: {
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
    /** Defaults only: whose defaults this form holds (SSH and Telnet share the terminals'). */
    group?: Group;
    /** Defaults only: the tab shown (Terminal and SSH are the same form). */
    view?: DefaultsView;
    /** Defaults only: `look` is the terminal's look alone (font, colours, cursor), shown in Settings → Wygląd. It saves just that. */
    part?: 'all' | 'look';
  } = $props();

  const defaults = $derived(mode.kind === 'defaults');

  let form: HTMLFormElement;
  let done = $state('');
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
    if (r.user) said.push(`użytkownik ${(username = r.user)}`);
    if (r.port) said.push(`port ${(port = r.port)}`);
    if (r.protocol) said.push(`protokół ${PROTOCOLS[(protocol = r.protocol)].label}`);
    if (said.length) split = `Rozdzielono adres: ${said.join(', ')}.`;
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
  /** The chosen (or inherited) font is not installed on this computer. */
  const missingFont = $derived(previewFont && !listed(previewFont) && !fontInstalled(previewFont) ? previewFont : '');
  /** Installed (the system lists it) but not seen by this window yet: installed after the start. */
  const fontNeedsRestart = $derived(!!previewFont && listed(previewFont) && !fontInstalled(previewFont));
  // The preview shows what the terminal will use: own choice, else inherited.
  const effCursor = $derived(cursorStyle || inherited?.look.cursorStyle.value || 'block');
  const effBlink = $derived(cursorBlink ? cursorBlink === 'true' : (inherited?.look.cursorBlink.value ?? true));
  const effSize = $derived(Math.min(32, Math.max(8, fontSize || inherited?.look.fontSize.value || BASE_FONT)));
  const effLine = $derived(Math.min(200, Math.max(100, lineHeight || inherited?.look.lineHeight.value || 100)));
  type Tri = '' | 'true' | 'false';
  let legacy = $state<Tri>('');
  /** SSH key file path; empty: inherit. */
  let sshKey = $state('');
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
  let rdpClipboard = $state<Tri>('');
  /** Seconds between keepalives; `null`: inherit, 0: off. */
  let keepalive = $state<number | null>(null);
  let autoReconnect = $state<Tri>('');
  let connectTimeout = $state<number | null>(null);
  let sshCompression = $state<Tri>('');
  let loginCommands = $state('');
  let bell = $state<'' | Bell>('');
  let copyOnSelect = $state<Tri>('');
  let rightClickPaste = $state<Tri>('');
  let autoLog = $state<Tri>('');
  let rdpSound = $state<'' | RdpSound>('');
  let rdpDrives = $state<Tri>('');
  let rdpPrinters = $state<Tri>('');
  let rdpColors = $state<'' | '16' | '24' | '32'>('');
  let rdpSpeed = $state<'' | RdpSpeed>('');
  const BELLS: Record<Bell, string> = { none: 'tylko znacznik na karcie', visual: 'błysk terminala', sound: 'krótki dźwięk' };
  const SOUNDS: Record<RdpSound, string> = { local: 'na tym komputerze', server: 'na serwerze', off: 'wyłączony' };
  const SPEEDS: Record<RdpSpeed, string> = {
    lan: 'sieć lokalna (wszystkie efekty)', broadband: 'szybkie łącze (bez tapety)',
    modem: 'wolne łącze (bez tapety, animacji i motywów)',
  };
  const COLORS: Record<string, string> = { '32': '32 bity', '24': '24 bity', '16': '16 bitów (mniej danych)' };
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

  const selfId = $derived(mode.kind === 'edit' ? mode.id : null);
  /** Editing the defaults: an inherited value is the program's own. It is shown plainly, and
   *  its explicit twin is left out of the list (both would mean the same: "SSH" twice). */
  const B = $derived(defaults);
  const cap = (text: string) => text[0].toUpperCase() + text.slice(1);
  /** The first entry of a list: the value used when none is chosen here. */
  const inh = (text: string) => (B ? cap(text) : `Domyślnie: ${text}`);
  /** An explicit choice equal to the program's own value, while editing the defaults. */
  const twin = (value: string, builtin: unknown) => B && value === String(builtin);
  const COLUMN_SWITCH: [string, string][] = [
    ['true', 'Tak: czcionka maleje przy 132 kolumnach, potem wraca'],
    ['false', 'Nie: rozmiar zostaje, szeroki tekst się zawija'],
  ];
  const effLegacy = $derived(legacy ? legacy === 'true' : !!inherited?.legacySsh.value);

  /** Defaults saved with a value equal to the program's own show it as that first entry (its
   *  twin is not in the list); saving then stores nothing, which means the same. */
  function plainBuiltins(i: EffectiveView) {
    const same = (v: string, b: unknown) => v === String(b);
    if (same(legacy, i.legacySsh.value)) legacy = '';
    if (same(userKnownHosts, i.userKnownHosts.value)) userKnownHosts = '';
    if (same(rdpBackend, i.rdpBackend.value)) rdpBackend = '';
    if (same(rdpClipboard, i.rdpClipboard.value)) rdpClipboard = '';
    if (same(autoReconnect, i.autoReconnect.value)) autoReconnect = '';
    if (same(sshCompression, i.sshCompression.value)) sshCompression = '';
    if (same(bell, i.bell.value)) bell = '';
    if (same(copyOnSelect, i.copyOnSelect.value)) copyOnSelect = '';
    if (same(rightClickPaste, i.rightClickPaste.value)) rightClickPaste = '';
    if (same(autoLog, i.autoLog.value)) autoLog = '';
    if (same(rdpSound, i.rdpSound.value)) rdpSound = '';
    if (same(rdpDrives, i.rdpDrives.value)) rdpDrives = '';
    if (same(rdpPrinters, i.rdpPrinters.value)) rdpPrinters = '';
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
    defaults ? 'Ustawienia domyślne'
    : mode.kind === 'new' ? (folder ? 'Nowy folder' : 'Nowy host')
    : folder ? 'Edycja folderu' : name.trim() || address.trim() || 'Edycja hosta',
  );
  const headSub = $derived(
    mode.kind === 'edit' && !folder && address.trim() ? `${username.trim() ? `${username.trim()}@` : ''}${address.trim()}` : '',
  );
  const termHint = $derived(
    inherited?.terminalType
      ? `${inherited.terminalType.value}`
      : `${protocol === 'telnet' ? 'XTERM' : 'xterm-256color'} (domyślny dla ${PROTOCOLS[protocol].label})`,
  );

  /** A host's sections: one shown at a time, picked from the list on the left. */
  const sidenav = $derived(!defaults && !folder);
  let sec = $state('ogolne');
  /** The section list is a scrolling row above the form (a narrow window). */
  let stacked = $state(false);
  const sections = $derived(sectionsFor(protocol));
  $effect(() => {
    sec = keepSection(sec, protocol);
  });
  /** Attributes of a section's panel: a tab panel in the side list. */
  const panel = (id: string) =>
    sidenav ? { role: 'tabpanel', id: `host-panel-${id}`, 'aria-labelledby': `host-tab-${id}`, hidden: sec !== id } : {};
  /** Defaults: a card of the tab `v`. */
  const card = (v: DefaultsView) => (defaults ? { 'data-view': v, hidden: view !== v } : {});
  /** Shows the section (or defaults tab) holding `el`. */
  function reveal(el: Element) {
    const p = el.closest('[id^="host-panel-"]');
    if (p) sec = p.id.slice('host-panel-'.length);
    const v = el.closest<HTMLElement>('[data-view]')?.dataset.view;
    if (v) view = v as DefaultsView;
  }
  /** The protocol's own default port is "no port": switching protocols must not carry it over. */
  let seen: Protocol = 'ssh';
  function protocolChosen() {
    if (port === PROTOCOLS[seen].port) port = null;
    seen = protocol;
  }

  /** Files copied in RDP: this computer's settings (config.json), not the hosts file: a synced, untrusted file must not switch on automatic download. Defaults form only. */
  let dev = $state<FileSettings | null>(null);
  let devError = $state('');
  /** Same words as the backend's, for what never reaches it. */
  const LIMITS_TEXT = 'Limity: najwyżej od 1 do 64 GB na plik i od 1 do 256 GB razem, a razem nie mniej niż na plik.';
  async function setFiles(patch: Partial<Pick<FileSettings, 'rdpFilesClipboard' | 'rdpMaxFileGb' | 'rdpMaxTotalGb'>>) {
    if (!dev) return false;
    devError = '';
    const next = { ...dev, ...patch };
    try {
      await api.setRdpFiles(next.rdpFilesClipboard, next.rdpMaxFileGb, next.rdpMaxTotalGb);
      dev = next;
      return true;
    } catch (e) {
      devError = String(e);
      return false;
    }
  }
  // Svelte does not set an input to the value it already holds, so a refused one is put back by hand.
  async function filesMode(el: HTMLSelectElement) {
    if (!(await setFiles({ rdpFilesClipboard: el.value === 'clip' }))) el.value = dev?.rdpFilesClipboard ? 'clip' : 'ask';
  }
  async function filesLimit(el: HTMLInputElement, key: 'rdpMaxFileGb' | 'rdpMaxTotalGb') {
    const v = el.valueAsNumber;
    const ok = Number.isInteger(v) ? await setFiles({ [key]: v }) : ((devError = LIMITS_TEXT), false);
    if (!ok && dev) el.value = String(dev[key]);
  }

  onMount(async () => {
    if (mode.kind === 'defaults') api.fileSettings().then((c) => (dev = c)).catch((e) => (devError = String(e)));
    api.keymaps().then((k) => (maps = k.maps)).catch(() => {});
    api.systemFonts().then((f) => (systemFonts = f)).catch(() => (systemFonts = []));
    try {
      if (mode.kind === 'new') {
        folder = mode.folder;
        inheritedBy = await api.inheritedForNew(mode.parent);
      } else {
        const d = mode.kind === 'edit' ? await api.details(mode.id) : await api.defaults(group);
        protocol = d.own.protocol ?? 'ssh';
        seen = protocol;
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
        legacy = tri(d.own.legacySsh);
        sshKey = d.own.sshKey ?? '';
        jump = d.own.jump ?? '';
        rdpBackend = d.own.rdpBackend ?? '';
        rdpClipboard = tri(d.own.rdpClipboard);
        keepalive = d.own.keepalive;
        autoReconnect = tri(d.own.autoReconnect);
        connectTimeout = d.own.connectTimeout;
        sshCompression = tri(d.own.sshCompression);
        loginCommands = d.own.loginCommands ?? '';
        bell = d.own.bell ?? '';
        copyOnSelect = tri(d.own.copyOnSelect);
        rightClickPaste = tri(d.own.rightClickPaste);
        autoLog = tri(d.own.autoLog);
        rdpSound = d.own.rdpSound ?? '';
        rdpDrives = tri(d.own.rdpDrives);
        rdpPrinters = tri(d.own.rdpPrinters);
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
      const invalid = form.querySelector<HTMLElement>(':invalid');
      if (invalid) reveal(invalid);
      await tick();
      form.reportValidity();
      return;
    }
    const connect = (e.submitter as HTMLButtonElement | null)?.value === 'connect';
    const settings = input();
    // An empty name is the address.
    const shown = name.trim() || (folder ? '' : address.trim());
    busy = true;
    try {
      let id = mode.kind === 'edit' ? mode.id : '';
      if (defaults) await api.saveDefaults(group, await withFreshLook(settings));
      else
        id = await api.save({
          id: mode.kind === 'edit' ? mode.id : null,
          parent: mode.kind === 'new' ? parent : null,
          folder,
          name: shown,
          address: folder ? null : address,
          notes,
          settings,
        });
      // An existing item goes to another folder only after its settings are saved.
      if (mode.kind === 'edit' && parent !== at) await api.move(mode.id, parent, null);
      if (newPassword || clearPassword) ownPassword = !!newPassword;
      newPassword = '';
      clearPassword = false;
      name = shown;
      baseline = snapshot();
      done = 'Zapisano.';
      ondone(true, `Zapisano ${folder ? 'folder' : 'host'} „${shown}”.`, connect && !folder ? id : undefined);
    } catch (err) {
      // A refused value comes with the id of its field (`SaveError`); other errors are text.
      const e = err as { message?: string; field?: string | null };
      error = typeof e === 'object' && e?.message ? e.message : String(err);
      if (typeof e === 'object' && e?.field) showField(e.field);
    } finally {
      busy = false;
    }
  }

  /** The look is edited in two forms (Settings → Wygląd and "Hosty: domyślnie"), each loaded at its own time: before saving, take what the other form owns from the file, so neither overwrites the other with a stale copy. */
  const LOOK_KEYS = ['fontFamily', 'fontSize', 'colors', 'cursorStyle', 'cursorBlink', 'scrollback', 'lineHeight', 'boldBright'] as const;
  async function withFreshLook(mine: SettingsInput): Promise<SettingsInput> {
    const { own } = await api.defaults(group);
    const { hasPassword: _, ...stored } = own as typeof own & { hasPassword?: boolean };
    const theirs = own.appearance ?? {};
    if (part === 'look') {
      // Only the look: the rest and the card colour stay as stored.
      const look = Object.fromEntries(LOOK_KEYS.map((k) => [k, mine.appearance[k] ?? null]));
      return { ...(stored as unknown as SettingsInput), password: { action: 'keep' }, appearance: { ...theirs, ...look } };
    }
    const keep = Object.fromEntries(LOOK_KEYS.map((k) => [k, theirs[k] ?? null]));
    return { ...mine, appearance: { ...mine.appearance, ...keep } };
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
      // RDP never goes through a bastion: saving clears one left from an older version.
      jump: grp === 'rdp' ? null : jump || null,
      rdpBackend: rdpBackend || null,
      rdpClipboard: fromTri(rdpClipboard),
      keepalive: num(keepalive),
      autoReconnect: fromTri(autoReconnect),
      connectTimeout: num(connectTimeout),
      sshCompression: fromTri(sshCompression),
      loginCommands: loginCommands.trim() ? loginCommands : null,
      bell: bell || null,
      copyOnSelect: fromTri(copyOnSelect),
      rightClickPaste: fromTri(rightClickPaste),
      autoLog: fromTri(autoLog),
      rdpSound: rdpSound || null,
      rdpDrives: fromTri(rdpDrives),
      rdpPrinters: fromTri(rdpPrinters),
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
        tabColor: tabColor || null,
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
  $effect(() => {
    dirty = changed;
  });

  /** Cancel, Esc: asks first when something typed would be lost. */
  export function close() {
    if (changed) askDiscard = true;
    else ondone(false);
  }

  /** The backend refused field `id`: show it (its section) and put the cursor in it. */
  function showField(id: string) {
    const el = form.querySelector<HTMLElement>(`#${id}`);
    if (!el) return;
    reveal(el);
    tick().then(() => el.focus());
  }

  async function remove(yes: boolean) {
    askDelete = false;
    if (!yes || mode.kind !== 'edit') return;
    try {
      await api.remove(mode.id);
      ondone(true, `Usunięto ${folder ? 'folder' : 'host'} „${name}”.`);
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
    {#each Object.entries(list) as [v, t] (v)}{#if !twin(v, builtin)}<option value={v}>{cap(t)}</option>{/if}{/each}
  </select>
{/snippet}

{#snippet connection()}
  <label for="f-connect-timeout">Czas na połączenie</label>
  <input id="f-connect-timeout" type="number" min="5" max="300" step="1" bind:value={connectTimeout}
    placeholder={inh(`${inherited!.connectTimeout.value} s`)} />
  {@render yn('f-reconnect', 'Po zerwaniu połączenia', () => autoReconnect, (v) => (autoReconnect = v), inherited!.autoReconnect.value,
    'łącz ponownie samo (do 5 prób)', 'nic nie rób')}
  <label for="f-keepalive">Podtrzymanie połączenia</label>
  <input id="f-keepalive" type="number" min="0" max="3600" step="1" bind:value={keepalive} use:validate={keepaliveRule}
    placeholder={inh(inherited!.keepalive.value ? `co ${inherited!.keepalive.value} s` : 'wyłączone')} />
{/snippet}

{#snippet jumpField()}
  <label for="f-jump">Przez bastion</label>
  <select id="f-jump" bind:value={jump}>
    <option value="">{inherited?.jump ? inh(inherited.jump.value.name) : B ? 'Bez bastionu' : 'Domyślnie: bez bastionu'}</option>
    {#if !defaults}<option value={NO_JUMP}>Bez bastionu (bezpośrednio, mimo ustawień domyślnych)</option>{/if}
    {#each hosts.filter((h) => h.id !== selfId) as h (h.id)}<option value={h.id}>{h.name}</option>{/each}
  </select>
{/snippet}

{#snippet sshKeyField()}
  <label for="f-ssh-key">Klucz SSH</label>
  <div class="row">
    <input id="f-ssh-key" class="grow" bind:value={sshKey} spellcheck="false" autocomplete="off" maxlength="1024"
      placeholder={inherited?.sshKey ? `${inherited.sshKey.value}` : 'Domyślnie: agent SSH, potem hasło'} />
    <button type="button" onclick={pickKey}>Wybierz…</button>
    {#if sshKey}<button type="button" onclick={() => (sshKey = '')}>Wyczyść</button>{/if}
  </div>
{/snippet}

{#snippet sshOptions()}
  {@render yn('f-compression', 'Kompresja', () => sshCompression, (v) => (sshCompression = v), inherited!.sshCompression.value, 'włączona', 'wyłączona')}
  {@render yn('f-user-kh', 'Klucze z ~/.ssh/known_hosts', () => userKnownHosts, (v) => (userKnownHosts = v), inherited!.userKnownHosts.value,
    'ufaj też kluczom z ~/.ssh/known_hosts', 'nie czytaj (tylko klucze zapamiętane w programie)')}
  {@render yn('f-legacy', 'Stare algorytmy SSH', () => legacy, (v) => (legacy = v), inherited!.legacySsh.value, 'tak (SHA-1, CBC, 3DES, DSA)', 'nie')}
  {#if effLegacy}
    <p class="warn wide" role="note"><span class="chip"><Icon name="lockOpen" size={13} />Słabsze szyfrowanie</span>Stare algorytmy SSH są słabsze kryptograficznie. Włączaj je tylko dla serwerów, które nie znają nowych.</p>
  {/if}
{/snippet}

{#snippet loginField()}
  <label for="f-login-commands">Polecenia po zalogowaniu</label>
  <textarea id="f-login-commands" bind:value={loginCommands} rows="3" maxlength="1024" use:validate={maxBytes(1024)} spellcheck="false" class="mono"
    placeholder={inherited!.loginCommands ? inh(inherited!.loginCommands.value.split('\n')[0]) : 'np. sudo -i'}></textarea>
{/snippet}

<!-- RDP: only own maps that have RDP key swaps (the built-in terminal maps have none). -->
{#snippet keymapField(rdp = false)}
  {@const own = rdp ? maps.filter((m) => m.rdp?.length) : maps}
  <label for="f-keymap">{rdp ? 'Zamiany klawiszy RDP' : 'Mapa klawiszy'}</label>
  <select id="f-keymap" bind:value={keymap}>
    <option value="">{rdp
      ? (typeof inherited!.keymap.value !== 'string' ? inh(keymapName(inherited!.keymap.value, maps)) : B ? 'Brak' : 'Domyślnie: brak')
      : inh(keymapName(inherited!.keymap.value, maps))}</option>
    {#if rdp}
      <!-- A value kept from before (a terminal map on an RDP host) stays visible until changed. -->
      {#if keymap && !own.some((m) => keymapValue({ custom: m.id }) === keymap)}<option value={keymap}>{keymapName(keymapFrom(keymap)!, maps)}</option>{/if}
    {:else}
      {#each Object.entries(KEYMAPS) as [value, label] (value)}{#if !twin(value, keymapValue(inherited!.keymap.value))}<option {value}>{label}</option>{/if}{/each}
    {/if}
    {#if own.length}
      <optgroup label="Własne mapy">
        {#each own as m (m.id)}<option value={keymapValue({ custom: m.id })}>{m.name}</option>{/each}
      </optgroup>
    {/if}
  </select>
{/snippet}

{#snippet terminalFields()}
  {@render keymapField()}
  <label for="f-encoding">Kodowanie</label>
  <select id="f-encoding" bind:value={encoding}>
    <option value="">{inh(inherited!.encoding.value)}</option>
    {#each ENCODINGS as g (g.group)}
      <optgroup label={g.group}>{#each g.items as [v, label] (v)}{#if !twin(v, inherited!.encoding.value)}<option value={v}>{label}</option>{/if}{/each}</optgroup>
    {/each}
  </select>

  <label for="f-term-choice">Typ terminala</label>
  <div class="row">
    <select id="f-term-choice" class="grow" bind:value={termChoice}
      onchange={() => { if (termChoice !== 'custom') terminalType = termChoice; }}>
      <option value="">{inh(defaults ? 'domyślny: SSH xterm-256color, Telnet XTERM' : termHint)}</option>
      {#each TERMINAL_GROUPS as g (g.group)}
        <optgroup label={g.group}>{#each g.items as [v, label] (v)}<option value={v}>{label}</option>{/each}</optgroup>
      {/each}
      <optgroup label="Inna nazwa">
        <option value="custom">Własna nazwa (TERM)…</option>
      </optgroup>
      <optgroup label="Niedostępne (inny sposób rysowania ekranu)">
        {#each TERMINAL_UNSUPPORTED as t (t)}<option disabled>{t}</option>{/each}
      </optgroup>
    </select>
    {#if termChoice === 'custom'}
      <input id="f-term-type" aria-label="Własna nazwa typu terminala" bind:value={terminalType} spellcheck="false"
        autocomplete="off" maxlength="32" pattern={TERMINAL_TYPE_PATTERN} required placeholder="np. vt510"
        title="Nazwa z terminfo: litery, cyfry i - + . _ (najwyżej 32 znaki)" />
    {/if}
  </div>

  <span class="label wide" id="resize-label">Gdy zmieniasz wielkość okna</span>
  <div class="modes" role="radiogroup" aria-labelledby="resize-label">
    {#if B}
      {@const [, title, about] = RESIZE_MODES.find(([m]) => m === inherited!.screen.value.mode)!}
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
    <label for="f-cols">Kolumny × wiersze</label>
    <div class="row">
      <input id="f-cols" type="number" bind:value={screenCols} required aria-label="Kolumny"
        min={SCREEN_LIMITS.cols[0]} max={SCREEN_LIMITS.cols[1]} />
      <span aria-hidden="true">×</span>
      <input id="f-rows" type="number" bind:value={screenRows} required aria-label="Wiersze"
        min={SCREEN_LIMITS.rows[0]} max={SCREEN_LIMITS.rows[1]} />
      {#each [[80, 24], [80, 25], [132, 24]] as [c, r] (`${c}x${r}`)}
        <button type="button" class="small" aria-pressed={screenCols === c && screenRows === r}
          onclick={() => { screenCols = c; screenRows = r; }}>{c} × {r}</button>
      {/each}
    </div>
  {/if}

  <label for="f-colswitch">Serwer zmienia szerokość (80 ↔ 132)</label>
  <select id="f-colswitch" bind:value={columnSwitch}>
    <option value="">{inh(inherited!.columnSwitch.value ? 'tak' : 'nie')}</option>
    {#each COLUMN_SWITCH as [v, t] (v)}
      {#if !twin(v, inherited!.columnSwitch.value)}<option value={v}>{t}</option>{/if}
    {/each}
  </select>

  {@render pick('f-bell', 'Dzwonek', () => bell, (v) => (bell = v as '' | Bell), BELLS, inherited!.bell.value)}
  {@render yn('f-copy-select', 'Zaznaczenie myszą', () => copyOnSelect, (v) => (copyOnSelect = v), inherited!.copyOnSelect.value,
    'od razu kopiuje', `tylko zaznacza (kopiuj: ${MAC ? '⌘C' : 'Ctrl Shift C'})`)}
  {@render yn('f-right-paste', 'Prawy przycisk myszy', () => rightClickPaste, (v) => (rightClickPaste = v), inherited!.rightClickPaste.value,
    'wkleja', 'nic nie robi w terminalu')}
  {@render yn('f-auto-log', 'Zapis sesji', () => autoLog, (v) => (autoLog = v), inherited!.autoLog.value,
    'zawsze, do folderu zapisów', 'tylko na żądanie (menu karty)')}
{/snippet}

{#snippet lookFields()}
  <label for="f-font">Czcionka</label>
  <!-- A select, not input + datalist: WKWebView (macOS) shows no datalist suggestions. -->
  <select id="f-font" bind:value={() => fontChoice, pickFont}>
    <option value="">{inherited?.look.fontFamily ? inh(`${inherited.look.fontFamily.value}`) : 'Czcionka programu'}</option>
    {#each systemFonts ?? [] as f (f)}<option value={f} style:font-family={fontStack(f, 'var(--font-mono)')}>{f}</option>{/each}
    <option value={OTHER_FONT}>Inna…</option>
  </select>
  {#if fontChoice === OTHER_FONT}
    <input id="f-font-custom" class="other" bind:this={fontInput} bind:value={fontFamily} maxlength="64" spellcheck="false"
      aria-label="Nazwa czcionki" pattern={FONT_PATTERN} title="Jedna nazwa czcionki: litery, cyfry, spacje i -" placeholder="nazwa zainstalowanej czcionki" />
  {/if}
  {#if missingFont}
    <p class="warn wide" role="status">
      Czcionki „{missingFont}” nie ma na tym komputerze, więc terminal użyje zastępczej (bez ikonek).
    </p>
  {:else if fontNeedsRestart}
    <p class="warn wide" role="status">
      Czcionka „{previewFont}” jest zainstalowana, ale program jej jeszcze nie widzi. Uruchom program ponownie.
    </p>
  {/if}

  <label for="f-font-size">Rozmiar czcionki</label>
  <input id="f-font-size" type="number" min="8" max="32" bind:value={fontSize} placeholder={`${inherited!.look.fontSize.value}`} />

  <label for="f-scheme">Kolory</label>
  <select id="f-scheme" bind:value={scheme}>
    <option value="">{inh(inherited!.look.colors.value.scheme === 'custom' ? 'własne' : B ? SCHEME_NAMES[inherited!.look.colors.value.scheme] : SCHEME_NAMES[inherited!.look.colors.value.scheme].toLowerCase())}</option>
    {#each Object.entries(SCHEME_NAMES) as [k, v] (k)}{#if !twin(k, inherited!.look.colors.value.scheme)}<option value={k}>{v}</option>{/if}{/each}
    <option value="custom">Własne…</option>
  </select>
  {#if scheme === 'custom'}
    <span class="label">Własne kolory</span>
    <div class="palette">
      {#each [['background', 'Tło'], ['foreground', 'Tekst'], ['cursor', 'Kursor'], ['selection', 'Zaznaczenie']] as [k, label] (k)}
        <label class="swatch">{label}<input type="color" bind:value={custom[k as 'background']} /></label>
      {/each}
      <span class="ansi" role="group" aria-label="16 kolorów ANSI">
        {#each custom.ansi as _, i (i)}
          <input type="color" aria-label="Kolor ANSI {i}" title="ANSI {i}" bind:value={custom.ansi[i]} />
        {/each}
      </span>
      <button type="button" class="small" onclick={() => (custom = customFrom($state.snapshot(inherited!.look.colors.value)))}>
        Zacznij od domyślnych</button>
    </div>
  {/if}

  <label for="f-cursor">Kursor</label>
  <div class="row">
    <select id="f-cursor" class="grow" bind:value={cursorStyle}>
      <option value="">{inh(CURSOR_STYLES[inherited!.look.cursorStyle.value])}</option>
      {#each Object.entries(CURSOR_STYLES) as [k, v] (k)}{#if !twin(k, inherited!.look.cursorStyle.value)}<option value={k}>{v}</option>{/if}{/each}
    </select>
    <select class="grow" aria-label="Miganie kursora" bind:value={cursorBlink}>
      <option value="">{B ? (inherited!.look.cursorBlink.value ? 'Miga' : 'Nie miga') : `Miganie: domyślnie (${inherited!.look.cursorBlink.value ? 'tak' : 'nie'})`}</option>
      {#if !twin('true', inherited!.look.cursorBlink.value)}<option value="true">Miga</option>{/if}
      {#if !twin('false', inherited!.look.cursorBlink.value)}<option value="false">Nie miga</option>{/if}
    </select>
  </div>

  <label for="f-scrollback">Historia (wiersze)</label>
  <input id="f-scrollback" type="number" min="0" max="100000" step="1000" bind:value={scrollback}
    placeholder={`${inherited!.look.scrollback.value}`} />

  <label for="f-line-height">Wysokość wiersza (%)</label>
  <input id="f-line-height" type="number" min="100" max="200" step="5" bind:value={lineHeight}
    placeholder={`${inherited!.look.lineHeight.value}`} />

  {@render yn('f-bold', 'Pogrubienie', () => boldBright, (v) => (boldBright = v), inherited!.look.boldBright.value, 'jasnymi kolorami', 'tylko grubsze')}

  <div class="preview wide" aria-label="Podgląd" style:background={p.background} style:color={p.foreground}
    style:font-size="{effSize}px" style:line-height={effLine / 100} style:--cursor={p.cursor}
    style:font-family={fontStack(previewFont || null, 'var(--font-mono)')}
    style:border-color={(tabColor ? TAB_COLORS[tabColor].css : inherited?.look.tabColor ? TAB_COLORS[inherited.look.tabColor.value].css : null) ?? 'var(--border)'}>
    <div>root@aix01:/home/root$ ls -l <b style:color={(boldBright ? boldBright === 'true' : inherited?.look.boldBright.value) ? p.ansi[15] : p.foreground}>pogrubione</b> <span style:background={p.selection}>zaznaczone</span><span class="cur {effCursor}" class:blink={effBlink}>&nbsp;</span></div>
    <div>ikonki: <span aria-label="przykładowe ikonki Nerd Font">{'     '}</span></div>
    <div class="colors">{#each p.ansi as c, i (i)}<span style:background={c} title="ANSI {i}"></span>{/each}</div>
  </div>
{/snippet}

{#snippet tabField()}
  <label for="f-tab-color">Kolor karty</label>
  <select id="f-tab-color" bind:value={tabColor}>
    <option value="">{inh(inherited?.look.tabColor ? TAB_COLORS[inherited.look.tabColor.value].label.toLowerCase() : 'brak')}</option>
    {#each Object.entries(TAB_COLORS) as [k, v] (k)}{#if !twin(k, inherited?.look.tabColor?.value ?? 'none')}<option value={k}>{v.label}</option>{/if}{/each}
  </select>
{/snippet}

{#snippet vtFields()}
  {@render yn('f-udk', 'Klawisze programowane (UDK)', () => udk, (v) => (udk = v), inherited!.udk.value, 'serwer może programować F6–F20', 'nie')}
  <label for="f-nrcs">Zestaw narodowy (NRCS)</label>
  <select id="f-nrcs" bind:value={nrcs}>
    <option value="">{inh(inherited?.nrcs ? NRCS[inherited.nrcs.value] : 'brak (ASCII)')}</option>
    {#each Object.entries(NRCS) as [k, v] (k)}<option value={k}>{v}</option>{/each}
  </select>
  <label for="f-answerback">Answerback</label>
  <input id="f-answerback" bind:value={answerback} maxlength="32" spellcheck="false" autocomplete="off"
    pattern="[ -~]*" title="Do 32 znaków ASCII, wysyłane, gdy serwer zapyta (ENQ)"
    placeholder={inherited?.answerback ? `${inherited.answerback.value}` : 'brak'} />
  {#if (udk ? udk === 'true' : inherited?.udk.value)}
    <p class="warn wide" role="note">Serwer może zaprogramować, co wysyłają klawisze UDK. Włączaj tylko dla zaufanych serwerów: naciśnięcie takiego klawisza wyśle to, co ustawił serwer.</p>
  {/if}
{/snippet}

{#snippet rdpClient()}
  <label for="f-rdp-backend">Klient RDP</label>
  <select id="f-rdp-backend" bind:value={rdpBackend}
    title="Klienty Windows same sprawdzają certyfikat. Systemowy (mstsc): hasło na chwilę trafia do Menedżera poświadczeń Windows.">
    <option value="">{inh(RDP_BACKENDS[inherited!.rdpBackend.value])}</option>
    {#each Object.entries(RDP_BACKENDS) as [value, label] (value)}{#if !twin(value, inherited!.rdpBackend.value)}<option {value}>{label}</option>{/if}{/each}
  </select>
{/snippet}

{#snippet desktopFields()}
  {@render pick('f-rdp-colors', 'Głębia kolorów', () => rdpColors, (v) => (rdpColors = v as '' | '16' | '24' | '32'), COLORS, String(inherited!.rdpColors.value))}
  {@render pick('f-rdp-speed', 'Łącze', () => rdpSpeed, (v) => (rdpSpeed = v as '' | RdpSpeed), SPEEDS, inherited!.rdpSpeed.value)}
{/snippet}

{#snippet resourceFields()}
  {@render yn('f-rdp-clipboard', 'Schowek', () => rdpClipboard, (v) => (rdpClipboard = v), inherited!.rdpClipboard.value,
    'wspólny z tym komputerem (tekst, pliki, obrazki)', 'wyłączony (serwer nie widzi schowka tego komputera)')}
  {#if defaults && (fromTri(rdpClipboard) ?? inherited!.rdpClipboard.value)}
    <label for="f-rdp-files">Pliki skopiowane na serwerze</label>
    <select id="f-rdp-files" disabled={!dev} value={dev?.rdpFilesClipboard ? 'clip' : 'ask'} onchange={(e) => filesMode(e.currentTarget)}>
      <option value="ask">Pytaj, gdzie zapisać</option>
      <option value="clip">Od razu do schowka tego komputera (wklejasz {MAC ? '⌘V' : 'Ctrl V'})</option>
    </select>
    <label for="f-rdp-max-file">Największy plik (GB)</label>
    <input id="f-rdp-max-file" type="number" required min="1" max="64" step="1" disabled={!dev} value={dev?.rdpMaxFileGb ?? 4}
      onchange={(e) => filesLimit(e.currentTarget, 'rdpMaxFileGb')} />
    <label for="f-rdp-max-total">Razem w jednym kopiowaniu (GB)</label>
    <input id="f-rdp-max-total" type="number" required min="1" max="256" step="1" disabled={!dev} value={dev?.rdpMaxTotalGb ?? 16}
      onchange={(e) => filesLimit(e.currentTarget, 'rdpMaxTotalGb')} />
    <p class="hint wide">Dotyczy tego komputera, nie zapisuje się w pliku hostów. Zmiany działają od razu. Od 1 do 64 GB na plik i od 1 do 256 GB razem; automatycznie tylko do 2 GB, większe przez „Zapisz…”.</p>
    {#if devError}<p class="error wide" role="alert">{devError}</p>{/if}
  {/if}
  {@render pick('f-rdp-sound', 'Dźwięk', () => rdpSound, (v) => (rdpSound = v as '' | RdpSound), SOUNDS, inherited!.rdpSound.value)}
  {@render yn('f-rdp-drives', 'Dyski tego komputera', () => rdpDrives, (v) => (rdpDrives = v), inherited!.rdpDrives.value, 'widoczne na serwerze', 'niewidoczne')}
  {@render yn('f-rdp-printers', 'Drukarki tego komputera', () => rdpPrinters, (v) => (rdpPrinters = v), inherited!.rdpPrinters.value, 'dostępne na serwerze', 'niedostępne')}
{/snippet}

<!-- The click comes from nowhere: sections and tabs are buttons. -->
<form bind:this={form} class:side={sidenav} class:folder class:defaults data-tabs-host novalidate onsubmit={save}>
  {#if heading}
    <header><h2 id="editor-title">{title}</h2>{#if headSub}<span class="hint">{headSub}</span>{/if}</header>
  {/if}

  {#if loaded && folder}
    <div class="grid">
      <label for="f-name">Nazwa</label>
      <input id="f-name" bind:this={nameInput} bind:value={name} required maxlength="200" />
      <label for="f-parent">Folder</label>
      <select id="f-parent" bind:value={parent}>
        <option value={null}>(główny poziom)</option>
        {#each folders as f (f.id)}<option value={f.id}>{f.label}</option>{/each}
      </select>
    </div>
  {:else if loaded && defaults && part === 'look'}
    <section class="card"><h3>Terminal</h3><p class="hint">Domyślny wygląd terminala. Hosty go dziedziczą, a każdy może mieć własny. Wymaga zapisu</p><div class="grid">{@render lookFields()}</div></section>
  {:else if loaded && defaults}
    <!-- The tabs (Terminal | SSH | RDP) are the dialog's; this form holds one group's cards. -->
    {#if group === 'terminal'}
      <section class="card" {...card('terminal')}><h3>Połączenie</h3><div class="grid">{@render connection()}</div></section>
      <section class="card" {...card('terminal')}><h3>Ekran i klawiatura</h3><div class="grid">{@render terminalFields()}</div></section>
      <section class="card" {...card('terminal')}><h3>Wygląd karty</h3><div class="grid">{@render tabField()}</div></section>
      <section class="card" {...card('terminal')}><h3>Zaawansowane VT</h3><div class="grid">{@render vtFields()}</div></section>
      <section class="card" {...card('ssh')}><h3>Logowanie</h3><div class="grid">{@render sshKeyField()}{@render jumpField()}</div></section>
      <section class="card" {...card('ssh')}><h3>Opcje SSH</h3><div class="grid">{@render sshOptions()}</div></section>
      <section class="card" {...card('ssh')}><h3>Po zalogowaniu</h3><div class="grid">{@render loginField()}</div></section>
    {:else}
      <section class="card" {...card('rdp')}><h3>Połączenie</h3><div class="grid">{@render connection()}{@render rdpClient()}</div></section>
      <section class="card" {...card('rdp')}><h3>Pulpit</h3><div class="grid">{@render desktopFields()}{@render keymapField(true)}{@render tabField()}</div></section>
      <section class="card" {...card('rdp')}><h3>Zasoby lokalne</h3><div class="grid">{@render resourceFields()}</div></section>
    {/if}
  {:else if loaded}
    <!-- Protocol: the fields of the others stay hidden, their values are kept. -->
    <div class="proto" role="radiogroup" aria-labelledby="proto-label">
      <span id="proto-label">Protokół</span>
      <div class="seg">
        {#each Object.entries(PROTOCOLS) as [v, pr] (v)}
          <label class:on={protocol === v}>
            <input type="radio" name="protocol" id={v === 'ssh' ? 'f-protocol' : undefined} bind:group={protocol} value={v} onchange={protocolChosen} />{pr.label}
          </label>
        {/each}
      </div>
    </div>

    <div class="panels" class:stacked>
      <nav class="secs"><Tabs tabs={sections} bind:active={sec} prefix="host" label="Sekcje właściwości" vertical below={640} bind:stacked /></nav>

      <div {...panel('ogolne')}>
        <div class="grid">
          <label for="f-name">Nazwa</label>
          <input id="f-name" bind:this={nameInput} bind:value={name} maxlength="200" placeholder="Taka jak adres" />
          <label for="f-address">Adres</label>
          <div class="row">
            <input id="f-address" class="grow" bind:value={address} required maxlength="255" spellcheck="false"
              placeholder="nazwa albo IP; można też root@host:2222" onchange={splitTyped} />
            <input id="f-port" class="port" type="number" min="1" max="65535" bind:value={port} aria-label="Port"
              placeholder={`${PROTOCOLS[protocol].port}`} />
          </div>
          {#if split}<p class="done wide" role="status">{split}</p>{/if}
          <label for="f-user">Użytkownik</label>
          <input id="f-user" bind:value={username} maxlength="256" spellcheck="false" autocomplete="off" placeholder="brak" />
          <label for="f-password">Hasło</label>
          <div class="row">
            <input id="f-password" class="grow" type="password" bind:value={newPassword} maxlength="1024" autocomplete="new-password"
              disabled={clearPassword}
              placeholder={clearPassword ? 'zostanie usunięte' : ownPassword ? 'zapisane; wpisz nowe, by zmienić' : 'brak: program zapyta przy łączeniu'} />
            {#if ownPassword}
              <button type="button" onclick={() => { clearPassword = !clearPassword; newPassword = ''; }}>
                {clearPassword ? 'Cofnij' : 'Wyczyść'}</button>
            {/if}
          </div>
          {#if protocol === 'ssh'}{@render sshKeyField()}{/if}
          {#if protocol === 'rdp'}{@render rdpClient()}{:else}{@render jumpField()}{/if}
          <label for="f-parent">Folder</label>
          <select id="f-parent" bind:value={parent}>
            <option value={null}>(główny poziom)</option>
            {#each folders as f (f.id)}<option value={f.id}>{f.label}</option>{/each}
          </select>
          <label for="f-notes">Notatki</label>
          <textarea id="f-notes" bind:value={notes} rows="4" maxlength={MAX_NOTES} use:validate={maxBytes(MAX_NOTES)} spellcheck="false"
            placeholder="Do czego służy, kogo pytać, na co uważać"></textarea>
        </div>
      </div>

      {#if protocol !== 'rdp'}
        <div {...panel('terminal')}>
          <div class="grid">
            {@render terminalFields()}
            {#if protocol === 'ssh'}{@render loginField()}{/if}
          </div>
        </div>
        <div {...panel('wyglad')}><div class="grid">{@render lookFields()}</div></div>
      {:else}
        <div {...panel('pulpit')}><div class="grid">{@render desktopFields()}</div></div>
        <div {...panel('zasoby')}><div class="grid">{@render resourceFields()}</div></div>
      {/if}

      <div {...panel('zaawansowane')}>
        <div class="stack">
          <section class="card"><h3>Połączenie</h3><div class="grid">{@render connection()}</div></section>
          {#if protocol === 'ssh'}
            <section class="card"><h3>SSH</h3><div class="grid">{@render sshOptions()}</div></section>
          {/if}
          {#if protocol === 'rdp'}
            <section class="card"><h3>Klawisze</h3><div class="grid">{@render keymapField(true)}</div></section>
          {:else}
            <section class="card"><h3>Terminal VT</h3><div class="grid">{@render vtFields()}</div></section>
          {/if}
          <section class="card"><h3>Wygląd karty</h3><div class="grid">{@render tabField()}</div></section>
        </div>
      </div>
    </div>
    <!-- Below the sections, so switching the protocol never moves what is above (the list, the fields). -->
    {#if protocol === 'telnet'}
      <p class="warn" role="note"><span class="chip"><Icon name="lockOpen" size={13} />Bez szyfrowania</span>Telnet przesyła wszystko, także hasła, bez szyfrowania. Używaj tylko w zaufanej sieci.</p>
    {/if}
    {#if protocol === 'ssh' && effLegacy}
      <p class="warn" role="note"><span class="chip"><Icon name="lockOpen" size={13} />Słabsze szyfrowanie</span>Stare algorytmy SSH są słabsze kryptograficznie. Włączaj je tylko dla serwerów, które nie znają nowych.</p>
    {/if}
  {/if}

  {#if error}<p class="error" role="alert">{error}</p>{/if}

  <div class="actions">
    {#if mode.kind === 'edit'}
      <button type="button" class="danger" onclick={() => (askDelete = true)}>{folder ? 'Usuń folder…' : 'Usuń host…'}</button>
    {/if}
    <span class="spacer"></span>
    {#if mode.kind !== 'new'}
      <span class="state" role="status">
        {#if changed}<span class="dot" aria-hidden="true"></span>Niezapisane zmiany{:else if done && stay}<span class="done">{done}</span>{/if}
      </span>
    {/if}
    {#if !stay}<button type="button" onclick={close}>Anuluj</button>{/if}
    {#if mode.kind === 'new'}
      <button type="submit" class={folder ? 'primary' : ''} disabled={!loaded || busy}>Dodaj</button>
      {#if !folder}<button type="submit" value="connect" class="primary" disabled={!loaded || busy}>Dodaj i połącz</button>{/if}
    {:else}
      <button type="submit" class="primary" disabled={!loaded || busy || !changed}>Zapisz</button>
    {/if}
  </div>
</form>

{#if askDelete}
  <ConfirmDialog title={folder ? 'Usunąć folder?' : 'Usunąć host?'} ok={folder ? 'Usuń folder' : 'Usuń host'} onanswer={remove}
    text={folder ? `Folder „${name}” zniknie razem z całą zawartością.\nOtwarte sesje działają dalej.`
      : `Host „${name}” zniknie z drzewa razem z zapisanym hasłem.\nOtwarte sesje działają dalej.`} />
{/if}
{#if askDiscard}
  <ConfirmDialog title="Odrzucić zmiany?" ok="Odrzuć zmiany"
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
  header .hint { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  h2 { margin: 0; font-size: var(--text-lg); font-weight: 600; }
  /* Controls are 32 px, on the 4 px grid. */
  form :is(input:not([type='radio'], [type='color']), select, button) { height: var(--control-h); }
  form textarea { min-height: var(--control-h); }
  .stack, .panels > div { display: grid; gap: var(--space-4); align-content: start; }
  /* The section's own width decides the layout, not the dialog's. */
  .panels > div { container-type: inline-size; }

  /* A host: the section list on the left (as in Settings), one section on the right. */
  /* Fixed height (the dialog sets it): only the section scrolls, the buttons stay at the bottom. */
  form.side { display: flex; flex-direction: column; height: 100%; max-height: none; overflow: hidden; }
  .panels {
    flex: 1; min-height: 0; overflow: auto; display: grid; grid-template-columns: 180px minmax(0, 1fr); align-items: start;
    align-content: start; gap: var(--space-4) var(--space-6); padding-right: var(--space-1);
  }
  .panels > .secs { grid-row: 1 / span 6; position: sticky; top: 0; }
  .panels [hidden], .card[hidden] { display: none; }
  .panels.stacked { grid-template-columns: minmax(0, 1fr); }
  .panels.stacked > .secs { grid-row: auto; background: var(--surface); z-index: 1; }
  .panels.stacked > .secs :global(.tabs) { flex-wrap: nowrap; overflow-x: auto; }

  /* Each group of settings in its own box, its title above the fields. */
  .card, form.folder .grid {
    margin: 0; padding: var(--space-4); border: 1px solid var(--line); border-radius: var(--radius); background: var(--group);
  }
  .card { display: grid; gap: var(--space-3); }
  .card h3 { margin: 0; font-size: var(--text-md); font-weight: 500; }
  .card > .hint { margin: calc(-1 * var(--space-2)) 0 0; font-size: var(--text-sm); }
  form.defaults { gap: var(--space-4); }

  /* Protocol switch. */
  .proto { display: flex; align-items: center; gap: var(--space-3); }
  .proto > span { font-weight: 500; }
  .seg { display: inline-flex; border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  .seg label {
    display: grid; place-items: center; height: calc(var(--control-h) - 2px); padding: 0 var(--space-4); cursor: pointer; font-weight: 400; position: relative;
    color: var(--fg-muted);
  }
  .seg label + label { border-left: 1px solid var(--border); }
  .seg label:hover { background: var(--muted); color: var(--fg); }
  .seg label.on { background: var(--selection); color: var(--fg); font-weight: 500; box-shadow: inset 0 -2px 0 var(--accent); }
  .seg input { position: absolute; opacity: 0; width: 100%; height: 100%; margin: 0; cursor: pointer; }
  .seg label:has(input:focus-visible) { outline: 2px solid var(--ring); outline-offset: -2px; }

  /* A value set for this element (not inherited): said in words next to the label, not only by colour.
     No :has() inside :has() (not allowed: the browser would drop the whole rule). */
  .grid > label:has(+ input:not([required], #f-name, #f-user):not(:placeholder-shown))::after,
  .grid > label:has(+ select:not(#f-parent) > option[value='']:not(:checked))::after,
  .grid > label:has(+ .row > select:first-child > option[value='']:not(:checked))::after,
  .grid > label:has(+ .row > input.grow:not([required], #f-password):not(:placeholder-shown))::after,
  .grid > label:has(+ textarea:not(#f-notes):not(:placeholder-shown))::after {
    content: 'własne'; margin-left: var(--space-2); padding: 0 6px; border-radius: var(--radius-sm); font-size: var(--text-sm); font-weight: 500;
    color: var(--fg-muted); border: 1px solid var(--border); vertical-align: 1px;
  }
  /* A value set for this element: a bar at the left of the field. */
  .grid > input:not([required], #f-name, #f-user):not(:placeholder-shown), .grid > select:not(#f-parent):has(> option[value='']:not(:checked)),
  .row > select:first-child:has(> option[value='']:not(:checked)), .row > input.grow:not([required], #f-password):not(:placeholder-shown),
  .grid > textarea:not(#f-notes):not(:placeholder-shown) {
    box-shadow: inset 3px 0 0 var(--accent);
  }
  /* Name of a setting on the left, the field on the right. */
  .grid { display: grid; grid-template-columns: minmax(140px, 200px) minmax(0, 1fr); gap: var(--space-3) var(--space-6); align-items: start; }
  .grid > label, .label { grid-column: 1; align-self: start; padding-top: 6px; line-height: 1.3; }
  @container (max-width: 560px) {
    .grid { grid-template-columns: minmax(0, 1fr); gap: var(--space-2); }
    .grid > label { padding-top: var(--space-2); }
  }
  .grid > select, .grid > input { min-width: 0; }
  .grid > input.other { grid-column: 2; }
  @container (max-width: 560px) { .grid > input.other { grid-column: 1; } }
  .row { display: flex; flex-wrap: wrap; gap: var(--space-2); align-items: center; min-width: 0; }
  .row select, .row input.grow { flex: 1; min-width: 0; }
  .row input:not(.grow, .port) { width: 5.5em; }
  .row input.port { width: 6em; flex: none; }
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
  form.side .actions { margin-bottom: calc(-1 * var(--space-5)); padding-bottom: var(--space-4); }
  form:not(.side, .defaults) .actions { margin-bottom: calc(-1 * var(--space-5)); padding-bottom: var(--space-4); }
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
  .mode input { flex: none; margin: 0; width: auto; height: auto; }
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
