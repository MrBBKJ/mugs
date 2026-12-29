<script lang="ts" module>
  /** Said once in a run of the program, not for every session. */
  let pluginSaid = false;
</script>

<script lang="ts">
  import { inOwnNotes, mayFocus, maySpread } from './focus';
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import { api, SPEEDS, type KeyPrompt, type KeyReply, type Opened, type RdpCombo, type RdpInput, type RdpScaling, type RdpSpeed, type RdpWindowInfo } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import { Connection, type TabStatus } from './connection.svelte';
  import { Acks } from './acks';
  import { SCANCODES } from './scancodes';
  import { MAC, WINDOWS } from './combo';
  import { LOCK_KEYS, lockState, macTap } from './rdpKeys';
  import Icon from './Icon.svelte';
  import { pointerCursor, type Pointer } from './pointer';
  import { RdpAudio } from './rdpAudio';
  import SessionOverlay from './SessionOverlay.svelte';
  import RdpFilesBar from './RdpFilesBar.svelte';
  import RdpHandle from './RdpHandle.svelte';
  import { fileState } from './fileState.svelte';
  import SecurityKeyPrompt from './SecurityKeyPrompt.svelte';
  import { DEFAULT_LIMITS, barSummary, type ClipFile } from './fmt';
  import { shortcuts } from './shortcuts.svelte';
  import { t } from './i18n';
  import type { Tab } from './tabsState.svelte';
  import { windowVisible } from './windowVisible.svelte';

  let { popped, onpopout, onmonitors, multimon = false, onmultimon, host, active, keyboard = active, muted = false, onsound, onstatus, onopened, ongiveup, locked = false, full = false, shares, onfull, place }: {
    /** The desktop's own window, of this session: it attaches instead of connecting, and never
     *  ends the session. */
    popped?: number;
    /** The tab: whether its desktop can have, or has, a window of its own. */
    onpopout?: (p: Tab['popout']) => void;
    /** The tab: whether its desktop can take, or takes, every monitor. */
    onmonitors?: (m: Tab['monitors']) => void;
    /** The tab's wish: its desktop takes every monitor. */
    multimon?: boolean;
    onmultimon?: (all: boolean) => void;
    host: string;
    /** Shown (alone or in a split pane). */
    active: boolean;
    /** Has the keyboard (in a split, only one of the shown panes). */
    keyboard?: boolean;
    /** The server's sound is not played. */
    muted?: boolean;
    /** The server's sound started or stopped being heard (also told while muted). */
    onsound?: (playing: boolean) => void;
    onstatus: (s: TabStatus) => void;
    /** Cancel in a connect question: the parent closes the tab. */
    ongiveup?: () => void;
    onopened: (o: Opened) => void;
    /** The lock screen covers this. */
    locked?: boolean;
    /** The desktop fills the screen (Main does it). */
    full?: boolean;
    shares?: 'drives' | 'folders';
    /** Where the pane lies: it can move without changing its size (two panes swapped). */
    place?: string;
    onfull: (on: boolean) => void;
  } = $props();

  let box: HTMLDivElement;
  let canvas: HTMLCanvasElement;
  let ctx: CanvasRenderingContext2D;
  let id: number | null = null;
  /** The session, when the built-in client runs it (only that can move to a window). */
  let popId = $state<number | null>(null);
  /** The picture is in a window of its own: this tab only says so and sends nothing. */
  let away = $state(false);
  /** The tab: it is over every monitor. In a window: this is one monitor's part of that. */
  let spread = $state(false);
  /** A monitor window's place in the whole desktop. */
  let monitor: RdpWindowInfo['monitor'];
  /** This computer has several monitors. */
  let many = $state(false);
  /** When every monitor's windows last closed without this tab asking. */
  let leftAt = 0;
  /** This tab asked for them to close. */
  let leaving = false;
  /** Still to be done for this connection, once there is a picture here. */
  let spreadSoon = $state(false);
  // The session may have just ended: a refused ack is fine.
  const acks = new Acks((id, n) => api.ack(id, n).catch(() => {}));
  /** The server's desktop, in its pixels (also the canvas's). */
  let desk = $state({ w: 0, h: 0 });
  /** The tab's area in CSS pixels. */
  let area = $state({ w: 0, h: 0 });
  /** How the desktop is shown: remembered for the host on this computer (`Opened.rdpScaling`). */
  let scaling = $state<RdpScaling>('fit');
  const zoomOf = (s: RdpScaling | null) => (s === '2x' ? 2 : s === '3x' ? 3 : 1);
  const zoom = () => zoomOf(scaling);
  let cursor = $state('default');
  /** mstsc runs the session in its own window; the tab only shows a note. */
  let external = $state(false);
  /** Windows' own client draws the desktop in a native window over this tab (its handle). */
  let embed = $state<number | null>(null);
  /** The server's sound (only when the host plays it here; otherwise none arrives). */
  const audio = new RdpAudio((on) => onsound?.(on));
  /** In a window: what the tab has muted. */
  let tabMuted = $state(false);
  $effect(() => audio.mute(popped === undefined ? muted : tabMuted));
  $effect(() => {
    if (popped === undefined && popId !== null) api.rdpMuted(popId, muted).catch(() => {});
  });
  /** In a window: the server sees this computer's folders (only the built-in client has one). */
  let windowShares = $state<'folders' | undefined>();
  /** The first picture of the desktop arrived; until then the tab says it is waiting for it. */
  let painted = $state(false);
  /** The host's key map: physical key `from` acts as key `to` (e.g. Caps Lock as Ctrl). */
  let remap = new Map<string, string>();
  /** State: the window may move to a screen with another scaling, at the same CSS size. */
  let ratio = $state(window.devicePixelRatio || 1);
  const dpr = () => ratio;
  $effect(() => {
    const query = window.matchMedia(`(resolution: ${ratio}dppx)`);
    const changed = () => (ratio = window.devicePixelRatio || 1);
    query.addEventListener('change', changed);
    // Also on resize: not every engine knows `resolution`.
    window.addEventListener('resize', changed);
    return () => {
      query.removeEventListener('change', changed);
      window.removeEventListener('resize', changed);
    };
  });
  /** With the scrollbars: they show only until the desktop has shrunk to the window, and without
      them it would be resized twice. */
  const physical = () => ({ w: Math.round(box.offsetWidth * dpr()), h: Math.round(box.offsetHeight * dpr()) });
  /** The desktop asked of the server: the window, or a half or third of it, shown magnified. */
  const wanted = () => {
    const { w, h } = physical();
    const n = zoom();
    return n === 1 ? { w, h } : { w: Math.max(200, Math.floor(w / n)), h: Math.max(200, Math.floor(h / n)) };
  };
  /** Windows scales its UI by this (100..500 %) instead of drawing tiny text. */
  const scale = () => Math.max(100, Math.min(500, Math.round((dpr() * 100) / zoom())));
  /** CSS pixels per pixel of the server's desktop. "Fit" shrinks or grows a desktop that did not
   *  follow the window; a pixel or two of rounding is not worth a blurred picture. */
  const shown = $derived.by(() => {
    const n = zoom();
    const r = dpr();
    if (scaling !== 'fit' || !desk.w || !area.w) return n / r;
    if (Math.abs(desk.w - area.w * r) <= 2 && Math.abs(desk.h - area.h * r) <= 2) return 1 / r;
    return Math.min(area.w / desk.w, area.h / desk.h);
  });

  /** An older session's late words are not this one's. */
  let turn = 0;
  /** The desktop had a window of its own when the connection dropped: it gets one again.
   *  (Every monitor is the tab's wish, and so comes back by itself.) */
  let popAgain = false;

  const conn: Connection = new Connection((s) => onstatus(s), async () => {
    const mine = ++turn;
    painted = false;
    unpop();
    if (popped !== undefined) return attach();
    const o = await api.openSession(
      host,
      { trust: conn.trust, passwords: conn.passwords, passphrases: conn.passphrases, users: conn.users, approve: conn.approve, attempt: conn.attemptId, ask: conn.asker(), cols: wanted().w, rows: wanted().h, scale: scale(), multimon },
      draw,
      (reason) => {
        if (mine !== turn) return;
        const own = away && !spread;
        // Its windows closed because the session dropped (the goodbye may take 5 s), not the user.
        if (Date.now() - leftAt < 6000) wish(true);
        leftAt = 0;
        release();
        audio.close();
        id = null;
        unpop();
        acks.stop();
        external = false;
        embed = null;
        keyPrompt = null;
        askSpeed = null;
        weak = false;
        conn.closed(reason);
        popAgain = own && conn.stage === 'retry';
      },
    );
    conn.passwordUsed = o.passwordUsed;
    // Also when it ended before this answer came: the countdown goes on.
    if (conn.destroyed || mine !== turn || conn.stage !== 'connecting') {
      api.closeSession(o.id);
      return;
    }
    conn.autoReconnect = !!o.autoReconnect;
    id = o.id;
    synced = false;
    seen = true;
    speed = o.rdpSpeed;
    weak = false;
    weakSeen = false;
    // The size was asked before the host's scaling was known (the first time).
    const late = zoomOf(o.rdpScaling) !== zoom();
    scaling = o.rdpScaling ?? 'fit';
    remap = new Map(o.keys.rdp.map((r) => [r.from, r.to]));
    if (o.external) {
      external = true;
      onopened(o);
      askMonitors();
      return;
    }
    // Connecting does not take the focus from what is typed or asked elsewhere.
    const takes = () => mayFocus(box);
    if (o.embed !== null) {
      embed = o.embed;
      onopened(o);
      placeEmbed(takes());
      return;
    }
    popId = id;
    acks.start(id);
    // Connected again in a tab nobody looks at.
    sight();
    resizeCanvas(o.width ?? 800, o.height ?? 600);
    onopened(o);
    askMonitors(takes());
    if (popAgain) api.rdpWindowOpen(o.id).catch((e) => (fileState.notice = String(e)));
    popAgain = false;
    await tick();
    if (late) follow(true);
    if (active && keyboard && takes()) canvas.focus();
  });

  /** Nothing of a window or of the monitors is left from the connection before. */
  function unpop() {
    popId = null;
    many = away = spread = spreadSoon = false;
  }

  function askMonitors(spreads = false) {
    const of = id;
    api.rdpMonitors().then((n) => {
      if (id !== of) return;
      many = n;
      spreadSoon = spreads && n && multimon;
    }, () => {});
  }

  function takeMonitors() {
    if (popId === null) return;
    const of = popId;
    spread = true;
    spreadSoon = false;
    api.rdpMonitorsOpen(of).catch((e) => {
      spread = false;
      fileState.notice = String(e);
    });
  }

  // Only what is looked at takes the screens. A moment first: the server's display control,
  // which resizes without connecting again, comes up a little after the picture.
  $effect(() => {
    if (!spreadSoon || !painted || !active || locked || away) return;
    // Asked when the timer fires: only then has the focus followed a tab just switched to. Refused,
    // it is not tried again; the button stays.
    const may = () => !keyAsked && maySpread(keyboard, box);
    const timer = setTimeout(() => (may() ? takeMonitors() : (spreadSoon = false)), 1000);
    return () => clearTimeout(timer);
  });

  /** A view replaced by Reconnect still hears its old session: the tab is the new view's. */
  function wish(all: boolean) {
    if (!conn.destroyed) onmultimon?.(all);
  }

  /** The desktop back in the tab, at its request. */
  function bringBack(of: number) {
    leaving = true;
    return api.rdpWindowClose(of);
  }

  function setMonitors(all: boolean) {
    wish(all);
    if (!all) spreadSoon = false;
  }

  $effect(() => {
    if (popped !== undefined) return;
    const all = multimon;
    const of = popId;
    const out = away;
    const on = spread;
    let m: Tab['monitors'];
    // Also offered back in the tab, so that it can be turned off there. Windows' own client only
    // notes the wish: it takes the monitors as it connects.
    if (many && (external || (of !== null && conn.stage === 'open' && (on || !out)))) {
      m = { on: all, toggle: () => {
        setMonitors(!all);
        if (!all) takeMonitors();
        else if (on && of !== null) bringBack(of).catch((e) => (fileState.notice = String(e)));
      } };
    }
    untrack(() => onmonitors?.(m));
  });

  let filesClipboard = false;
  /** The window's page: the session's picture and input come here. */
  async function attach() {
    // The replayed size and pointer may be drawn before this answers: the canvas is left alone.
    const o = await api.rdpWindowAttach(draw);
    id = o.id;
    speed = o.rdpSpeed;
    monitor = o.monitor;
    spread = monitor !== undefined;
    // A monitor's part has its monitor's size.
    scaling = spread ? 'fit' : (o.rdpScaling ?? 'fit');
    filesClipboard = o.filesClipboard;
    limits = { fileGb: o.maxFileGb, totalGb: o.maxTotalGb };
    windowShares = o.drives ? 'folders' : undefined;
    remap = new Map(o.rdp.map((r) => [r.from, r.to]));
    acks.start(id);
    await tick();
    // Minimized while attaching.
    sight();
    follow();
    canvas.focus();
  }

  /** The tab's side: the picture left for the window, or is back. */
  function moved(out: boolean, now?: Pick<Opened, 'rdpSpeed' | 'rdpScaling'>) {
    away = out;
    if (out) {
      clearTimeout(timer);
      timer = undefined;
      pending = [];
      kept.clear();
      // Rust took the keys back itself.
      grabbing = false;
      // Asked again in the window.
      keyPrompt = null;
      askSpeed = null;
      weak = false;
      remoteFiles = null;
      filesNote = offerNote = '';
      auto = clipPending = false;
      // A settings answer still on its way must not copy the list from here.
      announced++;
      audio.close();
    } else {
      // Back by the user's choice: this tab connects to one monitor again.
      if (spread) {
        if (!leaving) leftAt = Date.now();
        wish(false);
      }
      leaving = false;
      spread = false;
      // As the window left them, before the size is worked out.
      if (now) {
        speed = now.rdpSpeed;
        scaling = now.rdpScaling ?? 'fit';
      }
      // What the process was told, and the desktop's size, are the window's now.
      seen = undefined;
      sight();
      // A window closed by its keys (Alt+F4) never saw them let go.
      queue('ReleaseAll');
      owed = true;
      follow();
    }
  }

  $effect(() => {
    if (popped !== undefined) return;
    const of = popId;
    const out = away;
    const p = of === null || conn.stage !== 'open' ? undefined : {
      away: out,
      toggle: () => (out ? bringBack(of) : api.rdpWindowOpen(of)).catch((e) => (fileState.notice = String(e))),
    };
    untrack(() => onpopout?.(p));
  });

  /** What the RDP process was last told: a desktop nobody sees is not sent nor drawn. */
  let seen: boolean | undefined = true;
  function sight() {
    // shortcut: monitor windows share the session, so one minimized must not stop the others;
    // pausing when all are needs the backend to add them up.
    const want = !locked && !covered && active && (monitor !== undefined || windowVisible());
    if (away || id === null || external || embed !== null || want === seen) return;
    seen = want;
    // The session may have just ended.
    api.rdpVisible(id, want).catch(() => {});
  }

  $effect(() => {
    void active;
    void locked;
    void covered;
    void windowVisible();
    untrack(sight);
  });

  function resizeCanvas(width: number, height: number) {
    desk = { w: width, h: height };
    canvas.width = width;
    canvas.height = height;
  }

  /** The server's pointer image, drawn again when the picture's size changes. */
  let pointer = $state.raw<Pointer | null>(null);
  $effect(() => {
    if (pointer) cursor = pointerCursor(pointer, shown);
  });

  /** Files the server copied to its clipboard (names, sizes); shown in a bar until saved. */
  let remoteFiles = $state<ClipFile[] | null>(null);
  let filesNote = $state('');
  /** Why files copied here are not offered to the server; hidden with the bar, it stays so until an offer succeeds. */
  let offerNote = $state('');
  let offerHidden = '';
  let saving = $state(false);
  let limits = $state(DEFAULT_LIMITS);
  /** Mode "straight to the clipboard": waits for this tab to be the one in view, falls back to the button on an error. */
  let auto = $state(false);
  /** Counts announcements: a late settings answer must not act on an older list. */
  let announced = 0;
  let clipPending = $state(false);
  const mac = navigator.platform.startsWith('Mac');
  async function clipFiles() {
    if (id === null) return;
    clipPending = false;
    saving = true;
    filesNote = t('session.rdp.copying');
    const mine = announced;
    try {
      const n = await api.rdpClipFiles(id);
      if (mine === announced) filesNote = t(mac ? 'session.rdp.copiedMac' : 'session.rdp.copied', { n });
    } catch (e) {
      if (mine === announced) { filesNote = String(e); auto = false; }
    } finally {
      saving = false;
    }
  }
  $effect(() => {
    if (active && clipPending) void clipFiles();
  });
  async function saveFiles() {
    if (id === null) return;
    saving = true;
    filesNote = t('session.rdp.saving');
    // A new list from the server meanwhile has its own note: this result is not about it.
    const mine = announced;
    try {
      const r = await api.rdpSaveFiles(id);
      if (mine === announced) filesNote = r ? t('session.rdp.saved', { n: r.count, folder: r.folder }) : '';
    } catch (e) {
      if (mine === announced) filesNote = String(e);
    } finally {
      saving = false;
    }
  }

  /** A program on the server asks for a security key. */
  let keyPrompt = $state<KeyPrompt | null>(null);
  const keyAsked = $derived(keyPrompt !== null);
  /** A monitor window other than the first: asked about there, this one only holds its input. */
  let keyElsewhere = $state(false);
  /** In a window: the hosts file is locked. Hiding the window may fail, so the desktop is covered. */
  let covered = $state(false);
  function keyReply(reply: KeyReply) {
    const turn = keyPrompt?.turn;
    // The session may have just ended: its question goes with it.
    if (id !== null && turn !== undefined) api.rdpSecurityKey(id, turn, reply).catch(() => (keyPrompt = null));
  }

  /** Message from the RDP process: 12-byte header (kind, x, y, w, h) + RGBA. */
  function draw(bytes: Uint8Array) {
    // Also outside flow control.
    if (bytes[0] === 11) {
      moved(bytes[4] === 1, bytes.length > 12 ? JSON.parse(new TextDecoder().decode(bytes.subarray(12))) : undefined);
      return;
    }
    // Also from the program: the tab's mute, for the window.
    if (bytes[0] === 12) {
      tabMuted = bytes[4] === 1;
      return;
    }
    // Not from the server, so outside its flow control (no ack).
    if (bytes[0] === 8) {
      keyPrompt = JSON.parse(new TextDecoder().decode(bytes.subarray(12))) as KeyPrompt | null;
      keyElsewhere = bytes[4] === 1;
      return;
    }
    if (bytes[0] === 13) {
      covered = bytes[4] === 1;
      // The backend itself pauses and resumes the picture with this: tell it again.
      seen = undefined;
      return;
    }
    const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const [x, y, w, h] = [4, 6, 8, 10].map((o) => v.getUint16(o, true));
    const pixels = () => new Uint8ClampedArray(bytes.buffer as ArrayBuffer, bytes.byteOffset + 12, w * h * 4);
    const complete = w && h && bytes.byteLength >= 12 + w * h * 4;
    switch (bytes[0]) {
      case 0: if (complete) { ctx.putImageData(new ImageData(pixels(), w, h), x, y); painted = true; } break;
      case 1: resizeCanvas(w, h); break;
      case 2: if (complete) pointer = { rgba: pixels(), w, h, hx: x, hy: y }; break;
      case 3: pointer = null; cursor = 'default'; break;
      case 4: pointer = null; cursor = 'none'; break;
      // Sound: the rate in x (low) and y (high), channels in w.
      case 6: audio.play(x | (y << 16), w, bytes.subarray(12)); break;
      // Linux without the GStreamer plugin for the graphics card: the package that has it.
      case 7:
        if (!pluginSaid) fileState.notice = t('session.rdp.plugin', { package: new TextDecoder().decode(bytes.subarray(12)) });
        pluginSaid = true;
        break;
      // The link became weak (x = 1) or good again.
      case 9: weak = x === 1; break;
      // A page the server printed did not reach this computer's printer: why.
      case 10: fileState.notice = t('session.rdp.printFailed', { name: new TextDecoder().decode(bytes.subarray(12)) }); break;
      case 5: {
        // The server copied files: their list (JSON). Nothing is saved until asked.
        try {
          const list = JSON.parse(new TextDecoder().decode(bytes.subarray(12))) as ClipFile[];
          remoteFiles = list.length ? list : null;
          filesNote = '';
          auto = false;
          clipPending = false;
          const n = ++announced;
          // A window may not read the settings: it got them on attach. A list told again (x = 1)
          // is only shown: it was copied, or not, where it first came.
          if (list.length && popped === undefined) void api.fileSettings().then((c) => {
            limits = { fileGb: c.rdpMaxFileGb, totalGb: c.rdpMaxTotalGb };
            if (x !== 1) copyAtOnce(c.rdpFilesClipboard);
          }).catch(() => {});
          else if (list.length && x !== 1) copyAtOnce(filesClipboard);
          function copyAtOnce(on: boolean) {
            // Too big or too many: the bar says so and nothing is downloaded.
            const sum = barSummary(list, limits);
            if (on && announced === n && !sum.tooBig && !sum.tooMany) {
              auto = true;
              clipPending = true;
            }
          }
        } catch {
          remoteFiles = null;
        }
        break;
      }
    }
    // Ack once drawn: this is the flow control.
    acks.add(bytes.length);
  }

  // Input is batched for ~16 ms; consecutive mouse moves collapse into one. A timer, not
  // requestAnimationFrame: that one pauses in a hidden or occluded window and input would stall.
  // Keys go out at once: system keys captured on Windows (Win, Alt+Tab) take a direct path in
  // the backend, so an Alt waiting in the batch could otherwise arrive after its Tab.
  let pending: RdpInput[] = [];
  let timer: ReturnType<typeof setTimeout> | undefined;
  function flush() {
    clearTimeout(timer);
    timer = undefined;
    const batch = pending;
    pending = [];
    if (id !== null && batch.length) api.rdpInput(id, batch);
  }
  function queue(i: RdpInput) {
    // A late blur of the tab must not let go of what is held in the window.
    if (away) return;
    const last = pending.at(-1);
    if (typeof i === 'object' && 'MouseMove' in i && typeof last === 'object' && last && 'MouseMove' in last) {
      pending[pending.length - 1] = i;
    } else pending.push(i);
    if (typeof i === 'object' && 'Key' in i) flush();
    else timer ??= setTimeout(flush, 16);
  }

  // This view holds the Windows system-key grab. Tracked here, not via `blur`: a canvas in a
  // tab that gets hidden loses focus without a blur event.
  let grabbing = false;
  /** The server was told this computer's lock keys since the desktop got the keyboard. */
  let synced = false;
  /** Before the first key or click: the server takes every key as up with it. */
  function syncLocks(e: KeyboardEvent | MouseEvent) {
    // A lock key mapped to or from another one is the server's own matter.
    if (synced || [...remap].some((pair) => pair.some((code) => LOCK_KEYS.includes(code)))) return;
    synced = true;
    queue({ Locks: lockState(e, WINDOWS) });
  }
  function focused() {
    synced = false;
    // An mstsc tab has no desktop here: nothing to send keys or the clipboard to. Nor while a
    // security key is asked about: what is typed then is for the key.
    if (id === null || away || keyAsked || external || embed !== null) return;
    // Of several monitor windows only the one the system has in front takes the keys.
    if (monitor && !document.hasFocus()) return;
    // A folder copied here that cannot be offered: said in the bar, next to the server's files if any.
    api.rdpClipboardSync(id).then(() => {
      offerNote = offerHidden = '';
    }, (e) => { if (conn.stage === 'open' && String(e) !== offerHidden) offerNote = String(e); });
    // Refused behind the lock screen: nothing to do then.
    api.rdpKeygrab(id).catch(() => {});
    grabbing = true;
  }

  function release() {
    if (!grabbing) return;
    grabbing = false;
    api.rdpKeygrab(null);
  }

  function blurred() {
    queue('ReleaseAll');
    synced = false;
    // At once: after a click on another monitor's window it must not let go of that press.
    flush();
    // Their release goes elsewhere; a later release of the same key must reach the server.
    kept.clear();
    release();
  }

  // What is held is let go: nothing more is sent of it, and without a dialog nothing takes the focus.
  $effect(() => {
    if (keyAsked || covered) untrack(blurred);
  });

  function pos(e: MouseEvent) {
    const r = canvas.getBoundingClientRect();
    let x = Math.floor(((e.clientX - r.left) * canvas.width) / r.width);
    let y = Math.floor(((e.clientY - r.top) * canvas.height) / r.height);
    // In the whole desktop: a drag goes on to the next monitor.
    let [w, h] = [canvas.width, canvas.height];
    if (monitor) [x, y, w, h] = [x + monitor.x, y + monitor.y, monitor.deskWidth, monitor.deskHeight];
    return { x: Math.max(0, Math.min(w - 1, x)), y: Math.max(0, Math.min(h - 1, y)) };
  }

  /** Keys kept from the server (shortcuts that work in a session too): their release is not sent. */
  const kept = new Set<string>();
  function key(e: KeyboardEvent, down: boolean) {
    // A desktop's window has no tabs to move between: every key is the server's.
    if (down && popped === undefined && shortcuts.everywhere(e)) { kept.add(e.code); return; }
    // A press that was not kept: the release kept for before never came (a Mac with Command).
    if (down) kept.delete(e.code);
    else if (kept.delete(e.code)) return;
    const scancode = SCANCODES[remap.get(e.code) ?? e.code];
    // A PIN typed to the security key never goes to the server.
    if (scancode === undefined || keyAsked) return;
    e.preventDefault();
    // Not from a lock key itself: whether it shows the state before or after differs.
    if (down && !LOCK_KEYS.includes(e.code)) syncLocks(e);
    if (MAC && macTap(e, down)) {
      queue({ Key: { scancode, down: true } });
      queue({ Key: { scancode, down: false } });
    } else queue({ Key: { scancode, down } });
  }

  function wheel(e: WheelEvent) {
    e.preventDefault();
    // One notch = 120 units; positive = away from the user / to the right.
    if (e.deltaY) queue({ Wheel: { units: -Math.sign(e.deltaY) * 120, horizontal: false } });
    if (e.deltaX) queue({ Wheel: { units: Math.sign(e.deltaX) * 120, horizontal: true } });
  }

  // Follow the window size; the server resizes live (or the process reconnects).
  let resizeTimer: ReturnType<typeof setTimeout> | undefined;
  /** The picture just came back from its window: the server is told the tab's size, whatever
   *  the canvas and "1:1" say. */
  let owed = false;
  function follow(chosen = false) {
    // Over several monitors the size is theirs.
    if (away || monitor || (owed && locked)) return;
    const { w, h } = wanted();
    // A collapsed pane asks for nothing (`wanted` never goes under 200).
    const room = physical();
    if (embed !== null) placeEmbed(false, true);
    // "1:1" keeps the desktop as it is while the window changes.
    else if ((scaling !== '1:1' || chosen || owed) && active && id !== null && room.w > 200 && room.h > 200 && (owed || w !== canvas.width || h !== canvas.height)) {
      owed = false;
      api.resize(id, w, h, scale());
    }
  }

  function combo(c: RdpCombo) {
    if (id === null) return;
    flush();
    api.rdpCombo(id, c).catch((e) => (fileState.notice = String(e)));
    canvas.focus();
  }

  function setScaling(mode: RdpScaling) {
    scaling = mode;
    (popped === undefined ? api.rdpScaling(host, mode) : api.rdpWindowScaling(mode)).catch((e) => (fileState.notice = String(e)));
    follow(true);
    canvas.focus();
  }

  /** The speed mode connected with (`null`: not the built-in client). */
  let speed = $state<RdpSpeed | null>(null);
  /** A mode picked, waiting for a yes: the session connects again. */
  let askSpeed = $state<RdpSpeed | null>(null);
  /** The server says the link is weak. */
  let weak = $state(false);
  let weakSeen = $state(false);
  const slower = $derived<RdpSpeed | null>(speed === 'lan' ? 'broadband' : speed === 'broadband' ? 'modem' : null);
  async function answerSpeed(yes: boolean) {
    const want = askSpeed;
    askSpeed = null;
    if (yes && want && id !== null) {
      try {
        await api.rdpQuality(id, want);
        speed = want;
        weak = false;
        weakSeen = false;
      } catch (e) {
        fileState.notice = String(e);
      }
    }
    await tick();
    canvas.focus();
  }
  $effect(() => {
    if (locked) askSpeed = null;
  });
  // A window resized while this tab was hidden, or behind the lock screen: the server follows
  // once it is shown.
  $effect(() => {
    void ratio;
    if (active && !locked) untrack(() => { clearTimeout(resizeTimer); resizeTimer = setTimeout(follow, 400); });
  });
  onMount(() => {
    // The desktop is opaque; `desynchronized` skips a step to the screen where the engine can.
    ctx = canvas.getContext('2d', { alpha: false, desynchronized: true })!;
    const observer = new ResizeObserver(() => {
      area = { w: box.offsetWidth, h: box.offsetHeight };
      placeEmbed();
      clearTimeout(resizeTimer);
      resizeTimer = setTimeout(follow, 400);
    });
    observer.observe(box);
    // The native desktop covers the page: hide it while a menu or dialog is open (the
    // page cannot draw over it) and follow the window when it moves between screens.
    let frame = 0;
    const overlays = new MutationObserver(() => {
      if (embed !== null && !frame) frame = requestAnimationFrame(() => { frame = 0; placeEmbed(); });
    });
    overlays.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ['open', 'role'] });
    const moved = () => placeEmbed();
    window.addEventListener('resize', moved);
    conn.connect();
    return () => {
      observer.disconnect();
      overlays.disconnect();
      cancelAnimationFrame(frame);
      window.removeEventListener('resize', moved);
    };
  });

  /** Puts Windows' own client over the tab's area, or hides it (tab hidden, menu or dialog
   *  open). Sends a call only when something changed; `size` also asks the server for it. */
  let placed = '';
  function placeEmbed(focus = false, size = false) {
    if (embed === null) return;
    const r = box.getBoundingClientRect();
    const k = dpr();
    const covered = document.querySelector('dialog[open], [role="menu"]') !== null;
    const rect = active && !covered && r.width > 0 && r.height > 0
      ? [Math.round(r.left * k), Math.round(r.top * k), Math.round(r.width * k), Math.round(r.height * k)]
      : null;
    const desktop = size && rect ? [rect[2], rect[3], scale()] : null;
    const key = JSON.stringify(rect);
    if (key === placed && !desktop && !focus) return;
    placed = key;
    api.rdpEmbedPlace(embed, rect, desktop, focus && keyboard).catch(() => {});
  }

  // Full screen only while there is a desktop here with the keyboard and a handle to leave by.
  $effect(() => {
    if (full && !(conn.stage === 'open' && active && keyboard && !locked && !away && !keyAsked && !external && embed === null)) untrack(() => onfull(false));
  });
  // The button that switched it took the focus; the key grab follows the desktop's.
  let wasFull = false;
  $effect(() => {
    if (full === wasFull) return;
    wasFull = full;
    untrack(() => tick().then(() => { if (active && keyboard && !locked && !keyAsked) canvas.focus(); }));
  });

  onDestroy(() => {
    if (full) onfull(false);
    acks.stop();
    // A focused canvas going away fires no blur: stop capturing system keys explicitly.
    release();
    audio.close();
    clearTimeout(resizeTimer);
    clearTimeout(timer);
    if (id !== null && popped === undefined) api.closeSession(id);
    conn.wipe();
  });

  $effect(() => {
    if (!active && grabbing) blurred();
  });

  $effect(() => {
    // Shown, hidden, or given the keyboard (split panes).
    void active;
    if (embed !== null) placeEmbed(keyboard && !inOwnNotes(box));
  });

  $effect(() => {
    void place;
    untrack(() => placeEmbed());
  });

  $effect(() => {
    // The question about a security key keeps the keyboard; the desktop gets it back after.
    if (active && keyboard && !away && !keyAsked && !covered && canvas && id !== null && !external && embed === null) {
      tick().then(() => {
        if (inOwnNotes(box)) return;
        canvas.focus();
        // An engine that kept the hidden canvas focused fires no focus event: take the grab
        // (and offer the clipboard) ourselves. Not while the user is in another program: the
        // canvas gets its event when they come back.
        if (document.hasFocus() && document.activeElement === canvas && !grabbing) focused();
      });
    }
  });
</script>

<div class={['session', { hidden: !active || covered }]}>
  <RdpHandle enabled={conn.stage === 'open' && active && !locked && !away && !keyAsked && !external && embed === null}
    {scaling} {speed} slower={weak ? slower : null} bind:weakSeen oncombo={combo} onscaling={setScaling}
    onspeed={(s) => (askSpeed = s)} onescape={() => canvas.focus()} full={full || (popped !== undefined && spread)} shares={popped === undefined ? shares : windowShares} {onfull}
    spread={popped !== undefined && spread} onmonitors={popped === undefined && many && popId !== null ? () => { setMonitors(true); takeMonitors(); } : undefined}
    onback={popped === undefined ? undefined : () => api.rdpWindowClose(popped)}>
    <div class="screen" bind:this={box}>
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <canvas
        bind:this={canvas}
        tabindex={external || embed !== null ? -1 : 0}
        inert={keyAsked || away}
        aria-label={t('session.rdp.desktop')}
        class={{ pixels: zoom() > 1 }}
        style:width="{desk.w * shown}px"
        style:height="{desk.h * shown}px"
        style:cursor={cursor}
        onmousemove={(e) => queue({ MouseMove: pos(e) })}
        onpointerdown={(e) => canvas.setPointerCapture(e.pointerId)}
        onmousedown={(e) => { audio.wake(); canvas.focus(); syncLocks(e); queue({ MouseMove: pos(e) }); queue({ MouseButton: { button: e.button, down: true } }); }}
        onmouseup={(e) => queue({ MouseButton: { button: e.button, down: false } })}
        oncontextmenu={(e) => e.preventDefault()}
        onwheel={wheel}
        onkeydown={(e) => { audio.wake(); key(e, true); }}
        onkeyup={(e) => key(e, false)}
        onblur={blurred}
        onfocus={focused}
      ></canvas>
      {#if external}
        <div class="external" role="status">
          <p><strong>{t('session.rdp.external')}</strong> {t('session.rdp.externalOf')}</p>
          <p>{t('session.rdp.externalCert')}</p>
        </div>
      {:else if away && popId !== null}
        <div class="external" role="status">
          <p><strong>{t('session.rdp.external')}</strong></p>
          <button type="button" onclick={() => popId !== null && bringBack(popId).catch((e) => (fileState.notice = String(e)))}>{t('session.rdp.back')}</button>
        </div>
      {/if}
    </div>
  </RdpHandle>
  {#if remoteFiles || filesNote || offerNote}
    {#key remoteFiles}
      <RdpFilesBar files={remoteFiles} note={[filesNote, offerNote].filter(Boolean).join(' · ')} {saving} {limits} {auto} onsave={saveFiles}
        onhide={() => { remoteFiles = null; filesNote = ''; if (offerNote) offerHidden = offerNote; offerNote = ''; }} />
    {/key}
  {/if}
  <!-- Not over a monitor window: its handle is the way out. -->
  {#if conn.stage === 'open' && !painted && !away && !spread && !external && embed === null}
    <div class="waiting" role="status">
      <span class="spin" aria-hidden="true"><Icon name="loader" size={20} /></span>
      <p><strong>{t('session.rdp.waiting')}</strong></p>
      <p class="hint">{t('session.rdp.waitingHint')}</p>
      {#if ongiveup && popped === undefined}<button type="button" onclick={ongiveup}>{t('session.closeTab')}</button>{/if}
    </div>
  {/if}
  {#if keyPrompt && !keyElsewhere && conn.stage === 'open'}
    <SecurityKeyPrompt prompt={keyPrompt} visible={active} keyboard={active && keyboard} onreply={keyReply} />
  {/if}
  <SessionOverlay {conn} cert {ongiveup} keyboard={active && keyboard} />
  {#if askSpeed}
    <ConfirmDialog title={t('session.rdp.qualityAsk', { mode: SPEEDS[askSpeed] })} text={t('session.rdp.reconnects')} ok={t('session.rdp.switch')} onanswer={answerSpeed} />
  {/if}
</div>

<style>
  .session { position: absolute; inset: 0; display: flex; flex-direction: column; background: var(--term-bg); }
  .hidden { visibility: hidden; }
  .screen { position: relative; flex: 1; min-height: 0; overflow: auto; display: flex; }
  /* `margin: auto` centres, and unlike `justify-content` leaves a larger picture scrollable. */
  canvas { display: block; flex: none; margin: auto; outline: none; cursor: default; }
  .pixels { image-rendering: pixelated; }
  /* Before the first picture: a quiet note (it waits a moment, so a quick desktop shows no flash). */
  .waiting {
    position: absolute; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center;
    gap: var(--space-2); padding: var(--space-6); text-align: center; color: var(--fg); background: var(--term-bg);
    animation: fade-in var(--dur-pop) var(--ease) 250ms both;
  }
  .waiting p { margin: 0; max-width: 46ch; }
  .waiting .hint { color: var(--fg-muted); font-size: var(--text-help); }
  .waiting button { margin-top: var(--space-2); height: var(--control-h); padding: 0 14px; }
  .external { position: absolute; inset: 0; display: grid; place-content: center; gap: 4px; padding: 24px;
    background: var(--bg); color: var(--fg); text-align: center; }
  .external p { margin: 0; max-width: 46ch; }
  .external button { justify-self: center; margin-top: var(--space-2); height: var(--control-h); padding: 0 14px; }
</style>
