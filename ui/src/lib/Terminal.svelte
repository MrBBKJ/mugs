<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import { coalesce } from './coalesce';
  import { Terminal } from '@xterm/xterm';
  import { FitAddon } from '@xterm/addon-fit';
  import { SearchAddon } from '@xterm/addon-search';
  import { WebLinksAddon } from '@xterm/addon-web-links';
  import '@xterm/xterm/css/xterm.css';
  import { api, type Action, type Addon, type Binding, type LookValues, type Opened } from './api';
  import { BASE_FONT,
    actionText, applyUdk, deviceAttributes, fits, fontFor, fontInstalled, fontStack, matches, MAX_FONT, MIN_FONT, NRCS_FINAL,
    palette, WIDE_COLS, xtermTheme, type Cell, type UdkState, osc7Path, localStamp, SESSION_END, endLine, clearsScreen, intoHistory, opensLink } from './vt';
  import { Connection, type TabStatus } from './connection.svelte';
  import { loadFont } from './fonts';
  import { drawWithGpu, gpu } from './gpu.svelte';
  import { blinkByClock } from './blink';
  import { Acks } from './acks';
  import { inOwnNotes, typingElsewhere } from './focus';
  import { settingsRevision } from './revision.svelte';
  import Icon from './Icon.svelte';
  import SessionOverlay from './SessionOverlay.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import { pasteCheck, pastePreview } from './paste';
  import { pasting as pasteSetting } from './pasting.svelte';
  import { MAC, comboOf, shortcuts } from './shortcuts.svelte';
  import TerminalSearch from './TerminalSearch.svelte';
  import WarningBar from './WarningBar.svelte';
  import FilesPanel, { type PanelMenu } from './FilesPanel.svelte';
  import AddonView from './AddonView.svelte';
  import { addonHost, isAddonHost, type AddonRun } from './addons';
  import { t } from './i18n';

  let { host, active, keyboard = active, onstatus, ongiveup, onopened, onlook, onlog, onwriter, onreconnect, peersAsSent, onbroadcast, onoutput, onbell, onfiles, onfilemenu, addons = [], onaddons, onrun, onsize, name = 'sesja', locked = false, trusted = false, ontrust }: {
    host: string;
    /** Shown (alone or in a split pane). */
    active: boolean;
    /** Has the keyboard (in a split, only one of the shown panes). */
    keyboard?: boolean;
    onstatus: (s: TabStatus) => void;
    /** Cancel in a connect question: the parent closes the tab. */
    ongiveup?: () => void;
    onopened: (o: Opened) => void;
    /** The appearance changed (tab colour). */
    onlook?: (l: LookValues) => void;
    /** Session logging, for the tab menu. */
    onlog?: (log: { on: boolean; toggle: () => void }) => void;
    /** Gives the parent a way to type into this session (writing to several panes at once). */
    onwriter?: (write: (data: string, how?: 'paste' | 'exact') => void, asSent: (text: string) => Promise<string | null>) => void;
    /** "Połącz ponownie" in the tab menu: the same terminal, its history kept. */
    onreconnect?: (again: () => void) => void;
    /** Set while this pane's typing should also go to the other panes. A paste goes as text, so
     *  each pane wraps it its own way (bracketed paste). */
    onbroadcast?: (data: string, how?: 'paste' | 'exact') => void;
    /** With `onbroadcast`: what each of those other panes' servers would read of a paste. */
    peersAsSent?: (text: string) => Promise<string | null>[];
    /** Output arrived / the server rang the bell (activity marks on the tab). */
    onoutput?: () => void;
    onbell?: () => void;
    /** SSH: the file panel (SFTP), for the tab bar and the tab menu. */
    onfiles?: (files: { open: boolean; toggle: () => void }) => void;
    /** The right-click menu of the file panel. */
    onfilemenu: (menu: PanelMenu) => void;
    /** Allowed addons (SSH), and their panel for the tab bar. */
    addons?: Addon[];
    onaddons?: (panel: { session: number; open: boolean; toggle: () => void }) => void;
    /** An add-on's action wants a terminal of its own: the host id of its tab. */
    onrun?: (host: string) => void;
    /** Columns × rows now (for the pane header). */
    onsize?: (cols: number, rows: number) => void;
    /** The host's name, for the automatic log file. */
    name?: string;
    /** The hosts file is locked: the session goes on, its log stops (the backend ends it). */
    locked?: boolean;
    /** Several lines are pasted without a question in this tab. */
    trusted?: boolean;
    ontrust?: () => void;
  } = $props();

  /** Beside the terminal (SSH only), one at a time: the server's files or an addon. */
  let side = $state<'files' | 'addons' | null>(null);
  // The last addon removed: the panel goes and does not come back by itself.
  $effect(() => { if (!addons.length && untrack(() => side) === 'addons') side = null; });

  /** An add-on's terminal: its command ran once, nothing connects it again. */
  const once = $derived(isAddonHost(host));
  const runTerminal = (run: Omit<AddonRun, 'address'>) => onrun?.(addonHost({ ...run, address: name }));

  let box: HTMLDivElement;
  let view: HTMLDivElement;
  let term: Terminal;
  const fit = new FitAddon();
  const search = new SearchAddon();
  let finding = $state(false);
  let id: number | null = null;
  // The session may have just ended: a refused ack is fine.
  const acks = new Acks((id, n) => api.ack(id, n).catch(() => {}));
  let opened = $state<Opened | null>(null);
  /** The host's size and what a window resize does; `null`: as many cells as fit. */
  let fixed: Opened['screen'] = null;
  /** 132 columns after the server's `ESC[?3h`; `ESC[?3l` goes back to the host's own size. */
  let wide = false;
  let columnSwitch = false;
  let terminalType: string | null = null;
  let bindings: Binding[] = [];
  /** Key whose keydown a binding took: its keypress and keyup must not reach xterm either. */
  let swallowed: string | null = null;
  let udkAllowed = false;
  let udk: UdkState = { keys: new Map(), locked: false };
  let answerback: string | null = null;
  const DEFAULT_LOOK: LookValues = {
    fontFamily: null, fontSize: BASE_FONT, colors: { scheme: 'app' }, cursorStyle: 'block', cursorBlink: true,
    scrollback: 10000, lineHeight: 100, boldBright: true, tabColor: null,
  };
  let look = $state<LookValues>(DEFAULT_LOOK);
  /** Ctrl+wheel / Ctrl+Shift+plus and minus, this tab only (a window-sized screen). */
  let zoom = 0;
  /** Where the output is being saved, if it is. */
  let logging = $state<string | null>(null);
  /** The shell's folder from OSC 7 (base64). */
  let reported = $state.raw<{ path: string } | null>(null);
  let toolbarError = $state('');

  /** The attempt whose session this view shows: output and the end of an older one are ignored. */
  let turn = 0;
  /** A session is open and its end not yet written into the terminal. */
  let up = false;
  /** A new session after an ended one, until the user types: its clearing of the screen must not
   *  erase what was left there. */
  let fresh = false;
  /** "Przejrzyj": the window over an ended session is put away, to read what was there. */
  let reviewing = $state(false);

  function ended() {
    id = null;
    acks.stop();
    logging = null;
    clearTimeout(loginTimer);
    pendingLogin = null;
    // A paste asked about in this session must not go to the next one.
    pasteAsk = null;
    if (!up) return;
    up = false;
    const line = t('session.endedAt', { when: localStamp(new Date()) });
    term.write(SESSION_END, () => {
      const b = term.buffer.active;
      let row = term.rows - 1;
      while (row > b.cursorY && !b.getLine(b.baseY + row)?.translateToString(true)) row--;
      term.write(endLine(row, line));
    });
    fresh = true;
  }

  function reconnectNow() {
    reviewing = false;
    if (conn.stage === 'retry') conn.retryNow();
    else conn.reconnect();
  }

  function again() {
    reviewing = false;
    turn++;
    if (id !== null) api.closeSession(id);
    ended();
    conn.restart();
  }

  const conn: Connection = new Connection((s) => onstatus(s), async () => {
    const mine = ++turn;
    wide = false;
    logging = null;
    // What the last session sent is parsed with its own rights; the new one starts without any.
    await new Promise<void>((done) => term.write('', done));
    if (conn.destroyed || mine !== turn) return;
    udk = { keys: new Map(), locked: false };
    udkAllowed = columnSwitch = false;
    terminalType = null;
    term.options.windowOptions = { ...term.options.windowOptions, setWinLines: false };
    const o = await api.openSession(
      host,
      { trust: conn.trust, passwords: conn.passwords, passphrases: conn.passphrases, users: conn.users, approve: conn.approve, attempt: conn.attemptId, ask: conn.asker(), cols: term.cols, rows: term.rows },
      (bytes) => {
        if (mine !== turn) return;
        // ENQ: the server asks for the answerback message.
        if (answerback && id !== null && bytes.includes(5)) api.write(id, answerback);
        // shortcut: a clearing sequence cut between two chunks is missed.
        if (fresh && clearsScreen(new TextDecoder().decode(bytes))) {
          term.write(intoHistory(term.rows, term.buffer.active.cursorY));
        }
        // Ack after xterm has parsed the chunk: this is the flow control.
        const gen = acks.gen;
        term.write(bytes, () => acks.add(bytes.length, gen));
        onoutput?.();
        if (pendingLogin) sendLoginSoon(500);
      },
      (reason) => {
        if (mine !== turn) return;
        ended();
        conn.closed(reason);
      },
    );
    if (conn.destroyed || mine !== turn) {
      api.closeSession(o.id);
      return;
    }
    conn.passwordUsed = o.passwordUsed;
    id = o.id;
    up = true;
    // The user may have been reading the history of the last session: show the new one.
    term.scrollToBottom();
    acks.start(id);
    bindings = o.keys.bindings;
    fixed = o.screen;
    // A locked size also refuses the server's 80/132 switch.
    columnSwitch = o.columnSwitch && o.screen?.mode !== 'locked';
    terminalType = o.terminalType;
    udkAllowed = o.udk;
    answerback = o.answerback;
    // xterm.js only honours DECCOLM with this option (it then resizes to 80/132 and resets).
    term.options.windowOptions = { ...term.options.windowOptions, setWinLines: columnSwitch };
    if (o.nrcs) term.write('\x1b(' + NRCS_FINAL[o.nrcs]);
    opened = o;
    reported = null;
    conn.autoReconnect = !!o.autoReconnect;
    pendingLogin = o.loginCommands ?? null;
    if (pendingLogin) sendLoginSoon(1500);
    if (o.autoLog) startAutoLog();
    onopened(o);
    onsize?.(term.cols, term.rows);
    applyLook(o.look);
    await tick();
    layout();
    // A pane without the keyboard never takes it: typing elsewhere would land on this server.
    // Nor does an automatic try take it from a field typed in outside this view.
    if (active && keyboard && !finding && !inOwnNotes(view) && !(conn.retries && typingElsewhere(document.activeElement, view))) term.focus();
  });

  const review = $derived(reviewing && ['closed', 'error', 'retry', 'connecting'].includes(conn.stage));
  $effect(() => { if (conn.stage === 'open') reviewing = false; });

  const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();

  onMount(() => {
    term = new Terminal({
      fontFamily: css('--font-mono'),
      fontSize: DEFAULT_LOOK.fontSize,
      cursorBlink: true,
      // The search addon's match highlighting (decorations) is proposed API.
      allowProposedApi: true,
      scrollback: DEFAULT_LOOK.scrollback,
      // Server-sent (OSC 8) links stay inert: a server must not be able to open URLs here.
      linkHandler: { activate: () => {} },
      theme: xtermTheme(DEFAULT_LOOK.colors),
    });
    term.loadAddon(fit);
    term.loadAddon(search);
    // Addresses written in the text (not OSC 8, see above).
    term.loadAddon(new WebLinksAddon((e, uri) => {
      if (opensLink(e, uri, MAC)) api.linkOpen(uri).catch((err) => (toolbarError = String(err)));
    }));
    term.open(box);
    term.attachCustomKeyEventHandler(keys);
    // DECCOLM: note the switch; xterm.js resizes the buffer, then `layout` fits the font.
    for (const final of ['h', 'l'] as const) {
      term.parser.registerCsiHandler({ prefix: '?', final }, (params) => {
        if (columnSwitch && params.includes(3)) {
          wide = final === 'h';
          relayout();
        }
        // At a new login xterm.js's switch would reset the terminal, history and all.
        // shortcut: other modes in the same sequence are lost with it.
        return fresh && params.includes(3);
      });
    }
    // Nor may the login wipe the history (ED 3) or reset the terminal (RIS).
    for (const id of [{ final: 'J' }, { prefix: '?', final: 'J' }]) term.parser.registerCsiHandler(id, (params) => fresh && params[0] === 3);
    term.parser.registerEscHandler({ final: 'c' }, () => fresh);
    // "Who are you" (primary DA): answer as the VT type the server was told about.
    term.parser.registerCsiHandler({ final: 'c' }, (params) => {
      const reply = deviceAttributes(terminalType);
      if (!reply || (params.length > 0 && params[0] !== 0)) return false;
      term.input(reply, false);
      return true;
    });
    // OSC 7: the shell reports its folder (the file panel follows it).
    term.parser.registerOscHandler(7, (data) => {
      const path = osc7Path(data);
      if (path !== null) reported = { path };
      return true;
    });
    // DECUDK: keys programmed by the server, only where the host allows it.
    term.parser.registerDcsHandler({ final: '|' }, (data, params) => {
      if (udkAllowed) udk = applyUdk(udk, params.map((p) => (typeof p === 'number' ? p : 0)), data);
      return true;
    });
    // Only what the user typed is shared (pastes: `pasteNow`), never the terminal's own replies
    // (DA, cursor reports, mouse, focus): xterm.js marks user input itself (its core service is
    // not public API; without it nothing typed is shared). Keys go as this pane encodes them
    // (application cursor mode, key map), so panes in other modes may get other bytes than
    // their own keyboard would send.
    let user = false;
    (term as any)._core?.coreService?.onUserInput?.(() => (user = true));
    // The mouse makes "user input" too: the wheel in less/vim becomes arrow keys, Alt+click
    // moves the cursor with arrows. Those belong to this pane: while a mouse event is being
    // handled nothing is shared (the flag ends in the next task, after xterm.js handled it).
    let pointer = false;
    for (const type of ['wheel', 'mousedown', 'mouseup'])
      box.addEventListener(type, () => { pointer = true; setTimeout(() => (pointer = false)); }, { capture: true, passive: true });
    term.onData((d) => {
      // Taken before the check: a key pressed while disconnected must not mark a later reply
      // of the terminal's as typed (it would go to the other panes).
      const typed = user;
      user = false;
      if (typed && id !== null) fresh = false;
      if (id === null) return;
      api.write(id, d);
      // Mouse reports count as user input in xterm.js, but a click belongs to this pane only.
      if (typed && !pasting && !pointer && !/^\x1b\[(M|<|\d+;\d+;\d+M)/.test(d)) onbroadcast?.(d);
    });
    term.onBell(() => {
      // A flood of BEL from the server: at most a few a second reach the tab mark and the OS.
      const now = Date.now();
      if (now - lastRing < 250) return;
      lastRing = now;
      onbell?.();
      ring();
    });
    // Copy on select (when the host asks): after the mouse settles, not on every move.
    let selecting: ReturnType<typeof setTimeout> | undefined;
    term.onSelectionChange(() => {
      if (!opened?.copyOnSelect) return;
      clearTimeout(selecting);
      selecting = setTimeout(() => {
        if (term.hasSelection()) api.clipboardSet(term.getSelection()).catch(() => {});
      }, 150);
    });
    // Right button pastes (when the host asks), through the same checks as every paste.
    box.addEventListener('contextmenu', (e) => {
      if (!opened?.rightClickPaste) return;
      e.preventDefault();
      api.clipboardText().then(paste, (err) => (toolbarError = String(err)));
    }, { capture: true });
    term.onResize(({ cols, rows }) => {
      onsize?.(cols, rows);
      resize();
    });
    const observer = new ResizeObserver(() => layout());
    observer.observe(box);
    window.addEventListener('mugs-relayout', layout);
    box.addEventListener('wheel', wheelZoom, { passive: false, capture: true });
    // The browser's own paste (menu of the window, middle button): before xterm.js sends it.
    box.addEventListener('paste', (e) => {
      e.preventDefault();
      e.stopImmediatePropagation();
      paste(e.clipboardData?.getData('text/plain') ?? '');
    }, { capture: true });
    layout();
    onreconnect?.(again);
    conn.connect();
    return () => {
      observer.disconnect();
      window.removeEventListener('mugs-relayout', layout);
      box.removeEventListener('wheel', wheelZoom, { capture: true });
    };
  });

  // A server can switch 80/132 columns without end: one layout and one resize wait at a time.
  const relayout = coalesce(() => layout());
  const resize = coalesce(() => { if (id !== null) api.resize(id, term.cols, term.rows); }, 50);

  onDestroy(() => {
    turn++;
    relayout.cancel();
    resize.cancel();
    clearTimeout(loginTimer);
    audio?.close().catch(() => {});
    acks.stop();
    if (id !== null) api.closeSession(id);
    term?.dispose();
    conn.wipe();
  });

  /** The card went away: tried again a moment later, a few times (panes must not keep evicting each other). */
  let redraw = $state(0);
  let losses = 0;
  let lostAt = 0;
  // The graphics card draws only the terminals on screen (a page gets few WebGL contexts).
  // Before the size below: the cells differ a little between the two ways of drawing.
  $effect(() => {
    void redraw;
    if (!active || !term) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // While xterm.js draws itself.
    let plain: (() => void) | undefined;
    const stop = gpu.on ? drawWithGpu(term, () => {
      plain = blinkByClock(term);
      layout();
      // Losses far apart (each after a sleep) do not count together.
      if (Date.now() - lostAt > 60_000) losses = 0;
      lostAt = Date.now();
      if (++losses <= 3) timer = setTimeout(() => redraw++, 1000);
    }) : null;
    if (!stop) return untrack(() => blinkByClock(term));
    untrack(layout);
    return () => { clearTimeout(timer); plain?.(); stop(); };
  });

  // A tab that becomes visible again needs its size recomputed.
  $effect(() => {
    // Read before the await, so taking the keyboard (a split pane picked in the tab bar) re-runs this.
    const takeKeys = keyboard;
    // A question over this pane keeps the keyboard (SessionOverlay takes it).
    if (active && term) tick().then(() => { layout(); if (takeKeys && !['trust', 'confirm', 'user', 'password', 'passphrase', 'key'].includes(conn.stage) && !inOwnNotes(view)) term.focus(); });
  });

  // Host settings changed: take the new appearance (key maps apply from the next connection).
  $effect(() => {
    if (settingsRevision.n && opened) {
      untrack(() => api.sessionLook(host).then(applyLook).catch(() => {}));
    }
  });

  // "Jak motyw programu": a theme change in Settings recolours the open terminal at once.
  $effect(() => {
    const t = xtermTheme(look.colors);
    if (term) term.options.theme = t;
  });

  function applyLook(l: LookValues) {
    look = l;
    // A font this window cannot see yet (macOS: one the user installed) is loaded from its files
    // first; until then the terminal uses the fallback, so the cells are measured only once.
    const family = l.fontFamily;
    term.options.fontFamily = fontStack(family && !fontInstalled(family) ? null : family, css('--font-mono'));
    if (family && !fontInstalled(family)) {
      loadFont(family).then((ok) => {
        if (!ok || !term || look.fontFamily !== family) return;
        term.options.fontFamily = fontStack(family, css('--font-mono'));
        layout();
      });
    }
    term.options.theme = xtermTheme(l.colors);
    term.options.cursorStyle = l.cursorStyle;
    term.options.cursorBlink = l.cursorBlink;
    term.options.scrollback = l.scrollback;
    term.options.lineHeight = l.lineHeight / 100;
    term.options.drawBoldTextInBrightColors = l.boldBright;
    onlook?.(l);
    layout();
  }

  const baseFont = () => Math.max(MIN_FONT, Math.min(MAX_FONT, look.fontSize + zoom));

  /** Cell size in CSS pixels (the same private field FitAddon reads). */
  function cell(): Cell | null {
    const c = (term as any)._core?._renderService?.dimensions?.css?.cell;
    return c?.width && c?.height ? { width: c.width, height: c.height } : null;
  }

  /**
   * Window-sized screen: the host's font size (plus zoom), as many cells as fit. Fixed
   * columns (the host's size or 132 after DECCOLM): the font scales so they fit, rows fixed
   * or as many as fit.
   */
  /** The app's window fills the screen (or is full screen): the "maximised" mode. */
  const maximised = () =>
    !!document.fullscreenElement
    || (window.outerWidth >= screen.availWidth - 8 && window.outerHeight >= screen.availHeight - 8);

  function layout() {
    // The side panel is sliding (Main): fit once when it stops ('mugs-relayout').
    if (!active || !term || 'sliding' in document.documentElement.dataset) return;
    // "maximised": the host's size only while the window is maximised, else as many as fit.
    const grid = fixed && (fixed.mode !== 'maximised' || maximised()) ? fixed : null;
    if (grid?.mode === 'locked') {
      // "Forbid resizing completely": the size and the font stay; the rest is cut off.
      if (term.options.fontSize !== baseFont()) term.options.fontSize = baseFont();
      if (term.cols !== grid.cols || term.rows !== grid.rows) term.resize(grid.cols, grid.rows);
      return;
    }
    const cols = wide ? WIDE_COLS : grid?.cols;
    if (!cols) {
      if (term.options.fontSize !== baseFont()) term.options.fontSize = baseFont();
      fit.fit();
      return;
    }
    const rows = grid?.rows ?? null;
    const scrollbar = term.options.scrollback ? 14 : 0;
    const width = box.clientWidth - scrollbar;
    const height = box.clientHeight;
    let c = cell();
    if (!c || width <= 0 || height <= 0) return;
    // A window-sized screen switched to 132 columns only shrinks the font, never grows it.
    let size = fontFor(width, height, cols, rows, c, term.options.fontSize ?? baseFont(), grid ? MAX_FONT : baseFont());
    term.options.fontSize = size;
    // Cells are rounded to device pixels: step down until the grid really fits.
    while (size > MIN_FONT && (c = cell()) && !fits(width, height, cols, rows, c)) {
      size -= 0.5;
      term.options.fontSize = size;
    }
    const r = rows ?? Math.max(5, Math.floor(height / (cell()?.height ?? height)));
    if (term.cols !== cols || term.rows !== r) term.resize(cols, r);
  }

  function setZoom(z: number) {
    zoom = Math.max(MIN_FONT - look.fontSize, Math.min(MAX_FONT - look.fontSize, z));
    layout();
  }

  function wheelZoom(e: WheelEvent) {
    // ⌘ on a Mac (the shortcut list says so); Ctrl too, which is also a trackpad pinch.
    if (!(e.ctrlKey || (MAC && e.metaKey)) || !e.deltaY) return;
    e.preventDefault();
    e.stopPropagation();
    setZoom(zoom - Math.sign(e.deltaY));
  }

  /** SSH login commands, typed once the server has been quiet a moment (its prompt is there). */
  let pendingLogin: string | null = null;
  let loginTimer: ReturnType<typeof setTimeout> | undefined;
  function sendLoginSoon(ms: number) {
    clearTimeout(loginTimer);
    loginTimer = setTimeout(() => {
      const text = pendingLogin;
      pendingLogin = null;
      if (!text || id === null) return;
      // Each line with Enter, as if typed.
      api.write(id, text.replace(/\s+$/, '').split('\n').map((l) => l + '\r').join(''));
    }, ms);
  }

  // "Zapis sesji: zawsze" starts again in a new file once the file is unlocked, unless the
  // user turned logging off in this tab.
  let wasLocked = false;
  let userOff = false;
  $effect(() => {
    if (locked) wasLocked = true;
    else if (wasLocked) {
      wasLocked = false;
      if (opened?.autoLog && !userOff && logging === null && id !== null) {
        toolbarError = '';
        startAutoLog();
      }
    }
  });

  /** "Zapis sesji: zawsze": into this computer's log folder, as <host>_<local time>.log. */
  async function startAutoLog() {
    if (id === null) return;
    const d = new Date();
    const p = (n: number) => String(n).padStart(2, '0');
    const stamp = `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}_${p(d.getHours())}-${p(d.getMinutes())}-${p(d.getSeconds())}`;
    try {
      logging = await api.sessionLogAuto(id, `${name}_${stamp}`, (why) => { logging = null; toolbarError = why; });
    } catch (e) {
      toolbarError = String(e);
    }
  }

  /** The bell as the host says: a flash or a short tone (at most a few a second). */
  let flashing = $state(false);
  let lastRing = 0;
  let audio: AudioContext | null = null;
  function ring() {
    if (opened?.bell === 'visual') {
      flashing = true;
      setTimeout(() => (flashing = false), 150);
    } else if (opened?.bell === 'sound') {
      try {
        audio ??= new AudioContext();
        const tone = audio.createOscillator();
        const gain = audio.createGain();
        tone.frequency.value = 880;
        gain.gain.value = 0.05;
        tone.connect(gain).connect(audio.destination);
        tone.start();
        tone.stop(audio.currentTime + 0.12);
      } catch {
        // no audio here
      }
    }
  }

  /** Text the user was shown: refused when this session's encoding would change it. */
  let refused = '';
  function sendShown(data: string) {
    if (id !== null) api.sendShown(id, data).then(
      () => { if (toolbarError === refused) toolbarError = ''; },
      (e) => (toolbarError = refused = String(e)),
    );
  }
  /** What this pane's server would read instead of `text` (its encoding), or null. */
  async function asSent(text: string) {
    return id === null ? null : api.asSent(id, text.replace(/\r?\n/g, '\r'));
  }
  /** A paste in progress (shared as text by `pasteNow`, not as the bytes xterm.js makes of it). */
  let pasting = false;
  /** Into this pane only (xterm.js wraps it for bracketed paste). */
  function pasteHere(text: string) {
    pasting = true;
    term.paste(text);
    pasting = false;
  }
  function pasteNow(text: string) {
    // Ctrl+Shift+V is a key press too: the paste must not go out twice.
    pasteHere(text);
    onbroadcast?.(text, 'paste');
  }

  /** A paste waiting for a yes (several lines, control characters, or changed by the encoding). */
  let pasteAsk = $state<{ text: string; question: string; preview: string; remember: boolean; shared: boolean } | null>(null);
  /** The encodings are being asked about a paste: another one must not overtake it. */
  let checking = false;
  /** Every paste goes through here: Ctrl+Shift+V, the key map's "Wklej", the browser's paste. */
  async function paste(text: string) {
    if (!text || id === null || checking) return;
    const at = id;
    const shared = !!onbroadcast;
    let read: string[];
    checking = true;
    try {
      const all = await Promise.all([asSent(text), ...(peersAsSent?.(text) ?? [])]);
      read = [...new Set(all.filter((s) => s != null))];
    } catch (e) {
      toolbarError = String(e);
      return;
    } finally {
      checking = false;
    }
    if (id !== at) return;
    // Typing to several panes was turned on meanwhile: those were not asked.
    if (onbroadcast && !shared) return paste(text);
    const changed = read.length > 0;
    const why = pasteCheck([text, ...read].join(''), { ask: pasteSetting.ask, trusted, shared, changed });
    if (!why) return pasteNow(text);
    const question = why === 'control' ? t('session.paste.text') : why === 'changed' ? t('session.paste.asSent')
      : t('session.paste.lines', { n: text.match(/\r\n|\r|\n/g)!.length });
    const preview = (changed ? read : [text]).map((s) => pastePreview(s, 200, 2000)).join('\n\n');
    // While typing to several panes the answer is always wanted: no box to stop asking.
    pasteAsk = { text, question, preview, remember: why === 'lines' && !shared, shared };
  }
  function pasteAnswer(yes: boolean, remember: boolean) {
    const { text, shared } = pasteAsk ?? {};
    pasteAsk = null;
    // Typing to several panes was turned on while the question was open: ask again.
    if (yes && text && onbroadcast && !shared) return paste(text);
    if (yes && remember) ontrust?.();
    if (yes && text && id !== null) pasteNow(text);
    // After the dialog is gone (closing it would take the focus away again).
    tick().then(() => term.focus());
  }

  function run(a: Action) {
    switch (a.kind) {
      case 'copy':
        if (term.hasSelection()) api.clipboardSet(term.getSelection()).catch((err) => (toolbarError = String(err)));
        return;
      case 'paste':
        api.clipboardText().then(paste, (err) => (toolbarError = String(err)));
        return;
      case 'nothing':
        return;
      default: {
        const modes = { appCursor: term.modes.applicationCursorKeysMode, appKeypad: term.modes.applicationKeypadMode };
        const text = actionText(a, modes, udk.keys);
        if (text && id !== null) {
          // A key map's own text is what the user approved; key sequences are the terminal's.
          const how = a.kind === 'send' ? 'exact' : undefined;
          if (how) sendShown(text);
          else api.write(id, text);
          // Keys this server programmed (DECUDK) stay with it: their text is the server's
          // choice, not the user's, so it is never typed into the other panes (audit run-2).
          if (!(a.kind === 'terminal' && a.key.startsWith('udk-'))) onbroadcast?.(text, how);
        }
      }
    }
  }

  /**
   * "Find" and the shortcuts that work in a session too come first (a key map binding on their
   * keys never fires), then the key map (a bound key never reaches xterm.js), then the app's own keys:
   * Ctrl+Shift+C / V and Ctrl+Insert / Shift+Insert copy and paste; Ctrl+plus / minus / 0 zoom (xterm.js sends nothing
   * for those, while Ctrl+Shift+minus is ^_ and stays with the server).
   */
  function keys(e: KeyboardEvent): boolean {
    if (e.type !== 'keydown') {
      if (swallowed !== e.code) return true;
      if (e.type === 'keyup') swallowed = null;
      return false;
    }
    // The find bar: before the key map, so a bound key cannot hide it.
    if (opened && shortcuts.keys.find.includes(comboOf(e) ?? '')) {
      e.preventDefault();
      finding = true;
      return false;
    }
    // A shortcut that works in a session too: not for the server, the window acts on it.
    if (shortcuts.everywhere(e)) return false;
    const b = bindings.find((b) => matches(b, e));
    if (b) {
      // Like xterm.js for its own keys: nothing else on the page may act on it.
      e.preventDefault();
      e.stopPropagation();
      swallowed = e.code;
      run(b.action);
      return false;
    }
    if (e.code === 'Insert' && !e.altKey && !e.metaKey && e.ctrlKey !== e.shiftKey) {
      if (e.shiftKey) run({ kind: 'paste' });
      else if (term.hasSelection()) run({ kind: 'copy' });
      else return true;
      e.preventDefault();
      return false;
    }
    // Plus with or without Shift (it is Shift+= on many layouts); minus and 0 without. On a Mac
    // with ⌘ (as in other Mac programs) or Control.
    const zoomKey = !e.altKey && (MAC ? e.ctrlKey !== e.metaKey : e.ctrlKey && !e.metaKey);
    const zoomBy: Record<string, number> = e.shiftKey
      ? { Equal: 1, NumpadAdd: 1 }
      : { Equal: 1, NumpadAdd: 1, Minus: -1, NumpadSubtract: -1, Digit0: 0, Numpad0: 0 };
    if (zoomKey && e.code in zoomBy) {
      e.preventDefault();
      setZoom(zoomBy[e.code] === 0 ? 0 : zoom + zoomBy[e.code]);
      return false;
    }
    if (!e.ctrlKey || e.altKey || e.metaKey) return true;
    if (!e.shiftKey) return true;
    if (e.code === 'KeyC' && term.hasSelection()) {
      e.preventDefault();
      run({ kind: 'copy' });
      return false;
    }
    if (e.code === 'KeyV') {
      // Else the web view pastes too (Chromium: Ctrl+Shift+V is "paste as plain text").
      e.preventDefault();
      run({ kind: 'paste' });
      return false;
    }
    // Everything else goes to the server: the program's shortcuts work only outside a session.
    return true;
  }

  async function toggleLog() {
    if (id === null) return;
    toolbarError = '';
    userOff = !!logging;
    try {
      // Logging stops by itself at 1 GiB or when the file cannot be written: show it.
      logging = await api.sessionLog(id, !logging, (why) => { logging = null; toolbarError = why; });
    } catch (e) {
      toolbarError = String(e);
    }
    term.focus();
  }

  $effect(() => { if (opened) onlog?.({ on: !!logging, toggle: toggleLog }); });
  $effect(() => { if (opened?.protocol === 'ssh') onfiles?.({ open: side === 'files', toggle: () => (side = side === 'files' ? null : 'files') }); });
  $effect(() => { if (opened?.protocol === 'ssh') onaddons?.({ session: opened.id, open: side === 'addons', toggle: () => (side = side === 'addons' ? null : 'addons') }); });
  // A paste shared from another pane was already confirmed there.
  $effect(() => {
    if (opened) onwriter?.((d, how) => {
      if (id === null) return;
      if (how === 'paste') pasteHere(d);
      else if (how === 'exact') sendShown(d);
      else api.write(id, d);
    }, asSent);
  });

</script>

<div bind:this={view} class={['session', { hidden: !active }]} style:background={palette(look.colors).background}>
  <WarningBar {opened} />
  <!-- Only when there is something to show: on-screen buttons, logging or its error (start logging: tab menu). -->
  {#if opened && (opened.keys.buttons.length || logging || toolbarError)}
    <div class="toolbar" role="toolbar" aria-label={t('session.toolbar')}>
      {#each opened.keys.buttons as b, i (i)}
        <button type="button" class="pad" title={b.label} onclick={() => { run(b.action); term.focus(); }}>{b.label}</button>
      {/each}
      <span class="spacer"></span>
      {#if toolbarError}<span class="err" role="alert">{toolbarError}</span>{/if}
      {#if logging}<span class="rec" title={t('session.log.file', { path: logging })}>{t('session.log.on', { name: logging.split(/[\\/]/).pop() ?? '' })}</span>{/if}
      {#if logging}
        <button type="button" class="icon on" aria-pressed="true" title={t('session.log.stop')}
          aria-label={t('session.log.stop')} onclick={toggleLog}>
          <Icon name="record" size={14} />
        </button>
      {/if}
    </div>
  {/if}
  <div class="main">
    <div class={['term', { flash: flashing }]} bind:this={box}></div>
    {#if finding}<TerminalSearch {search} onclose={() => { finding = false; term.focus(); }} />{/if}
    <!-- Not of a lost session; a new one reads its folder afresh. -->
    {#if side === 'files' && opened && conn.stage === 'open'}{#key opened.id}<FilesPanel id={opened.id} cwd={reported} {locked} onmenu={onfilemenu} onclose={() => { side = null; term.focus(); }} />{/key}{/if}
    {#if side === 'addons' && addons.length && opened && conn.stage === 'open'}{#key opened.id}<AddonView session={opened.id} {addons} {active} {locked} onterminal={runTerminal} onclose={() => { side = null; term.focus(); }} />{/key}{/if}
  </div>
  {#if review}
    <div class="review" role="status">
      <span class="why">{conn.stage === 'connecting' ? t('session.connecting') : conn.stage === 'retry' ? t('session.retry.text', { message: conn.message, s: conn.countdown, try: conn.retries }) : conn.message}</span>
      <button type="button" onclick={() => (reviewing = false)}>{t('session.review.back')}</button>
      {#if conn.stage === 'connecting'}<button type="button" onclick={() => conn.cancel()}>{t('session.stop')}</button>
      {:else if !once}<button type="button" onclick={reconnectNow}>{t(conn.stage === 'retry' ? 'session.retry.now' : 'session.reconnect')}</button>{/if}
    </div>
  {:else}
    <SessionOverlay {conn} {ongiveup} {once} keyboard={active && keyboard}
      onreview={opened ? () => { reviewing = true; term.focus(); } : undefined} />
  {/if}
  {#if pasteAsk}
    <ConfirmDialog title={t('session.paste.title')} text={pasteAsk.question} code={pasteAsk.preview}
      remember={pasteAsk.remember ? t('session.paste.remember') : ''} ok={t('session.paste.ok')} onanswer={pasteAnswer} />
  {/if}
</div>

<style>
  /* The cursor blinked by a timer (`blinkByClock`): xterm.js's own animation, held at one of its halves. */
  @media (prefers-reduced-motion: no-preference) {
    :global(.cursor-clock .xterm-cursor-blink) { animation-play-state: paused !important; }
    :global(.cursor-clock.cursor-off .xterm-cursor-blink) { animation-delay: -0.75s !important; }
  }
  .session { position: absolute; inset: 0; display: flex; flex-direction: column; background: var(--term-bg); }
  .hidden { visibility: hidden; }
  .main { position: relative; flex: 1; min-height: 0; display: flex; }
  /* Visual bell: a short brightening of the terminal. */
  .term.flash { filter: brightness(1.8); }
  /* isolate: the layers of the graphics-card drawing (z-index) stay under the questions and the search. */
  .term { position: relative; flex: 1; min-width: 0; min-height: 0; margin: 8px 0 0 8px; overflow: hidden; isolation: isolate; }
  .toolbar {
    flex: none; display: flex; align-items: center; gap: var(--space-1); padding: 2px var(--space-2);
    background: var(--surface); border-bottom: 1px solid var(--border); font-size: var(--text-sm);
  }
  .toolbar button { height: 24px; padding: 0 var(--space-2); font-size: var(--text-sm); }
  .toolbar .icon { width: 26px; min-height: 24px; padding: 0; display: grid; place-items: center; }
  .toolbar .on { color: var(--danger); border-color: var(--danger); }
  .rec { color: var(--danger); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 40%; }
  .err { color: var(--danger); }
  /* In the flow, below the terminal: it covers none of the last lines. */
  .review {
    flex: none; display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); padding: var(--space-1) var(--space-2);
    background: var(--surface); color: var(--fg); border-top: 1px solid var(--border); font-size: var(--text-help);
  }
  .why { flex: 1; min-width: 12ch; max-height: 40px; overflow: auto; overflow-wrap: anywhere; }
  .review button { height: var(--control-h); padding: 0 var(--space-3); }
</style>
