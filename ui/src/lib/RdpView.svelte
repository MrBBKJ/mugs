<script lang="ts" module>
  /** Said once in a run of the program, not for every session. */
  let pluginSaid = false;
</script>

<script lang="ts">
  import { typingElsewhere } from './focus';
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import { api, RDP_SCALINGS, SPEEDS, type KeyPrompt, type KeyReply, type Opened, type RdpCombo, type RdpInput, type RdpScaling, type RdpSpeed } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import { Connection, type TabStatus } from './connection.svelte';
  import { Acks } from './acks';
  import { SCANCODES } from './scancodes';
  import Icon from './Icon.svelte';
  import { RdpAudio } from './rdpAudio';
  import SessionOverlay from './SessionOverlay.svelte';
  import RdpFilesBar from './RdpFilesBar.svelte';
  import { fileState } from './fileState.svelte';
  import SecurityKeyPrompt from './SecurityKeyPrompt.svelte';
  import { DEFAULT_LIMITS, barSummary, type ClipFile } from './fmt';
  import { shortcuts } from './shortcuts.svelte';
  import { t } from './i18n';

  let { host, active, keyboard = active, muted = false, onsound, onstatus, onopened, ongiveup, onpeek, locked = false }: {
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
    /** A small picture of the desktop can be had (built-in client, connected), or no longer. */
    onpeek?: (peek: ((target: HTMLCanvasElement) => () => void) | undefined) => void;
    /** The lock screen covers this. */
    locked?: boolean;
  } = $props();

  let box: HTMLDivElement;
  let canvas: HTMLCanvasElement;
  let ctx: CanvasRenderingContext2D;
  let id: number | null = null;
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
  /** This computer's drives are visible on the server (Windows' own client): said all the time. */
  let drives = $state(false);
  let foldersOnly = $state(false);
  /** Windows' own client draws the desktop in a native window over this tab (its handle). */
  let embed = $state<number | null>(null);
  /** The server's sound (only when the host plays it here; otherwise none arrives). */
  const audio = new RdpAudio((on) => onsound?.(on));
  $effect(() => audio.mute(muted));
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

  const conn = new Connection((s) => onstatus(s), async () => {
    painted = false;
    const o = await api.openSession(
      host,
      { trust: conn.trust, passwords: conn.passwords, passphrases: conn.passphrases, users: conn.users, approve: conn.approve, attempt: conn.attemptId, cols: wanted().w, rows: wanted().h, scale: scale() },
      draw,
      (reason) => {
        release();
        audio.close();
        id = null;
        acks.stop();
        external = false;
        embed = null;
        keyPrompt = null;
        askSpeed = null;
        weak = false;
        conn.closed(reason);
      },
    );
    conn.passwordUsed = o.passwordUsed;
    if (conn.destroyed) {
      api.closeSession(o.id);
      return;
    }
    id = o.id;
    seen = true;
    drives = !!o.drives;
    // The built-in client shares only chosen folders, not the drives.
    foldersOnly = !o.external && o.embed === null;
    speed = o.rdpSpeed;
    weak = false;
    // The size was asked before the host's scaling was known (the first time).
    const late = zoomOf(o.rdpScaling) !== zoom();
    scaling = o.rdpScaling ?? 'fit';
    remap = new Map(o.keys.rdp.map((r) => [r.from, r.to]));
    if (o.external) {
      external = true;
      onopened(o);
      return;
    }
    // An automatic try does not take the focus from a field typed in elsewhere.
    const takes = () => !(conn.retries && typingElsewhere(document.activeElement, box));
    if (o.embed !== null) {
      embed = o.embed;
      onopened(o);
      placeEmbed(takes());
      return;
    }
    acks.start(id);
    // Connected again in a tab nobody looks at.
    sight();
    resizeCanvas(o.width ?? 800, o.height ?? 600);
    onopened(o);
    await tick();
    if (late) follow(true);
    if (active && keyboard && takes()) canvas.focus();
  });

  /** What the RDP process was last told: a desktop nobody sees is not sent nor drawn. */
  let seen = true;
  function sight() {
    const want = !locked && (active || peeking);
    if (id === null || external || embed !== null || want === seen) return;
    seen = want;
    // The session may have just ended.
    api.rdpVisible(id, want).catch(() => {});
  }

  /** A preview of this tab is open: the desktop is sent though the tab is hidden. */
  let peeking = false;
  /** A small copy of the desktop, redrawn now and then; returns how to end it. No input. */
  function peek(target: HTMLCanvasElement) {
    peeking = true;
    // Called from an attachment: what `sight` reads must not restart the preview.
    untrack(sight);
    const copy = () => {
      if (!canvas.width) return;
      target.width = 320;
      target.height = Math.max(1, Math.round((320 * canvas.height) / canvas.width));
      target.getContext('2d')!.drawImage(canvas, 0, 0, target.width, target.height);
    };
    copy();
    // The whole desktop comes again once it is seen: the second look is soon.
    const soon = setTimeout(copy, 300);
    const now = setInterval(copy, 1000);
    return () => {
      clearTimeout(soon);
      clearInterval(now);
      peeking = false;
      sight();
    };
  }
  $effect(() => {
    const can = conn.stage === 'open' && !external && embed === null && !locked;
    untrack(() => onpeek?.(can ? peek : undefined));
  });
  $effect(() => {
    void active;
    void locked;
    untrack(sight);
  });

  function resizeCanvas(width: number, height: number) {
    desk = { w: width, h: height };
    canvas.width = width;
    canvas.height = height;
  }

  /** The server's pointer image, drawn again when the picture's size changes. */
  let pointer = $state.raw<{ rgba: Uint8ClampedArray<ArrayBuffer>; w: number; h: number; hx: number; hy: number } | null>(null);
  /** CSS cursor from it (RGBA), as large as the picture's pixels. */
  function pointerCursor({ rgba, w, h, hx, hy }: NonNullable<typeof pointer>, k: number) {
    const img = document.createElement('canvas');
    [img.width, img.height] = [w, h];
    img.getContext('2d')!.putImageData(new ImageData(rgba, w, h), 0, 0);
    // Engines ignore cursors over 128 px.
    k = Math.min(k, 128 / Math.max(w, h));
    const out = document.createElement('canvas');
    [out.width, out.height] = [Math.max(1, Math.round(w * k)), Math.max(1, Math.round(h * k))];
    out.getContext('2d')!.drawImage(img, 0, 0, out.width, out.height);
    return `url(${out.toDataURL()}) ${Math.round(hx * k)} ${Math.round(hy * k)}, default`;
  }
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
  function keyReply(reply: KeyReply) {
    const turn = keyPrompt?.turn;
    // The session may have just ended: its question goes with it.
    if (id !== null && turn !== undefined) api.rdpSecurityKey(id, turn, reply).catch(() => (keyPrompt = null));
  }

  /** Message from the RDP process: 12-byte header (kind, x, y, w, h) + RGBA. */
  function draw(bytes: Uint8Array) {
    // Not from the server, so outside its flow control (no ack).
    if (bytes[0] === 8) {
      keyPrompt = JSON.parse(new TextDecoder().decode(bytes.subarray(12))) as KeyPrompt | null;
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
      case 5: {
        // The server copied files: their list (JSON). Nothing is saved until asked.
        try {
          const list = JSON.parse(new TextDecoder().decode(bytes.subarray(12))) as ClipFile[];
          remoteFiles = list.length ? list : null;
          filesNote = '';
          auto = false;
          clipPending = false;
          const n = ++announced;
          if (list.length) void api.fileSettings().then((c) => {
            limits = { fileGb: c.rdpMaxFileGb, totalGb: c.rdpMaxTotalGb };
            // Too big or too many: the bar says so and nothing is downloaded.
            const sum = barSummary(list, limits);
            if (c.rdpFilesClipboard && announced === n && !sum.tooBig && !sum.tooMany) {
              auto = true;
              clipPending = true;
            }
          }).catch(() => {});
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
  function focused() {
    // An mstsc tab has no desktop here: nothing to send keys or the clipboard to. Nor while a
    // security key is asked about: what is typed then is for the key.
    if (id === null || keyAsked || external || embed !== null) return;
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
    release();
  }

  function pos(e: MouseEvent) {
    const r = canvas.getBoundingClientRect();
    const x = Math.floor(((e.clientX - r.left) * canvas.width) / r.width);
    const y = Math.floor(((e.clientY - r.top) * canvas.height) / r.height);
    return { x: Math.max(0, Math.min(canvas.width - 1, x)), y: Math.max(0, Math.min(canvas.height - 1, y)) };
  }

  /** Keys kept from the server (shortcuts that work in a session too): their release is not sent. */
  const kept = new Set<string>();
  function key(e: KeyboardEvent, down: boolean) {
    if (down && shortcuts.everywhere(e)) { kept.add(e.code); return; }
    if (!down && kept.delete(e.code)) return;
    const scancode = SCANCODES[remap.get(e.code) ?? e.code];
    // A PIN typed to the security key never goes to the server.
    if (scancode === undefined || keyAsked) return;
    e.preventDefault();
    queue({ Key: { scancode, down } });
  }

  function wheel(e: WheelEvent) {
    e.preventDefault();
    // One notch = 120 units; positive = away from the user / to the right.
    if (e.deltaY) queue({ Wheel: { units: -Math.sign(e.deltaY) * 120, horizontal: false } });
    if (e.deltaX) queue({ Wheel: { units: Math.sign(e.deltaX) * 120, horizontal: true } });
  }

  // Follow the window size; the server resizes live (or the process reconnects).
  let resizeTimer: ReturnType<typeof setTimeout> | undefined;
  function follow(chosen = false) {
    const { w, h } = wanted();
    // A collapsed pane asks for nothing (`wanted` never goes under 200).
    const room = physical();
    if (embed !== null) placeEmbed(false, true);
    // "1:1" keeps the desktop as it is while the window changes.
    else if ((scaling !== '1:1' || chosen) && active && id !== null && room.w > 200 && room.h > 200 && (w !== canvas.width || h !== canvas.height)) {
      api.resize(id, w, h, scale());
    }
  }

  const COMBOS: [RdpCombo, string][] = [['ctrlAltDel', 'Ctrl+Alt+Del'], ['win', 'Win'], ['altTab', 'Alt+Tab'], ['ctrlEsc', 'Ctrl+Esc'], ['printScreen', 'PrtSc']];
  function combo(c: RdpCombo) {
    if (id === null) return;
    flush();
    api.rdpCombo(id, c).catch((e) => (fileState.notice = String(e)));
    canvas.focus();
  }

  function setScaling(mode: RdpScaling) {
    scaling = mode;
    api.rdpScaling(host, mode).catch((e) => (fileState.notice = String(e)));
    follow(true);
    canvas.focus();
  }

  /** The speed mode connected with (`null`: not the built-in client). */
  let speed = $state<RdpSpeed | null>(null);
  /** A mode picked, waiting for a yes: the session connects again. */
  let askSpeed = $state<RdpSpeed | null>(null);
  /** The server says the link is weak. */
  let weak = $state(false);
  const slower = $derived<RdpSpeed | null>(speed === 'lan' ? 'broadband' : speed === 'broadband' ? 'modem' : null);
  async function answerSpeed(yes: boolean) {
    const want = askSpeed;
    askSpeed = null;
    if (yes && want && id !== null) {
      try {
        await api.rdpQuality(id, want);
        speed = want;
        weak = false;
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
    const covered = document.querySelector('dialog[open], [role="menu"], [data-cover]') !== null;
    const rect = active && !covered && r.width > 0 && r.height > 0
      ? [Math.round(r.left * k), Math.round(r.top * k), Math.round(r.width * k), Math.round(r.height * k)]
      : null;
    const desktop = size && rect ? [rect[2], rect[3], scale()] : null;
    const key = JSON.stringify(rect);
    if (key === placed && !desktop && !focus) return;
    placed = key;
    api.rdpEmbedPlace(embed, rect, desktop, focus && keyboard).catch(() => {});
  }

  onDestroy(() => {
    acks.stop();
    onpeek?.(undefined);
    // A focused canvas going away fires no blur: stop capturing system keys explicitly.
    release();
    audio.close();
    clearTimeout(resizeTimer);
    clearTimeout(timer);
    if (id !== null) api.closeSession(id);
    conn.wipe();
  });

  $effect(() => {
    if (!active && grabbing) blurred();
  });

  $effect(() => {
    // Shown, hidden, or given the keyboard (split panes).
    void active;
    if (embed !== null) placeEmbed(keyboard);
  });

  $effect(() => {
    // The question about a security key keeps the keyboard; the desktop gets it back after.
    if (active && keyboard && !keyAsked && canvas && id !== null && !external && embed === null) {
      tick().then(() => {
        canvas.focus();
        // An engine that kept the hidden canvas focused fires no focus event: take the grab
        // (and offer the clipboard) ourselves. Not while the user is in another program: the
        // canvas gets its event when they come back.
        if (document.hasFocus() && document.activeElement === canvas && !grabbing) focused();
      });
    }
  });
</script>

<div class={['session', { hidden: !active }]}>
  {#if drives}
    <div class="drives" role="status">{t(foldersOnly ? 'session.rdp.folders' : 'session.rdp.drives')}</div>
  {/if}
  <!-- There before connecting, so that the desktop is asked in the size it will have. -->
  {#if !external && embed === null}
    {const open = $derived(conn.stage === 'open')}
    <div class="bar" role="group" aria-label={t('session.rdp.bar')}
      onwheel={(e) => (e.currentTarget.scrollLeft += e.deltaY)}>
      {#each COMBOS as [c, keys] (c)}
        <!-- `mousedown` is stopped so that the desktop keeps the keyboard. -->
        <button type="button" class="quiet" disabled={!open} title={t('session.rdp.send', { keys })}
          onmousedown={(e) => e.preventDefault()} onclick={() => combo(c)}>{keys}</button>
      {/each}
      <span class="spacer"></span>
      {#if weak && slower}
        <button type="button" class="weak" title={t('session.rdp.weakTo', { mode: SPEEDS[slower] })} onclick={() => (askSpeed = slower)}><Icon name="alert" size={14} />{t('session.rdp.weak')}</button>
      {/if}
      {#if speed}
        <label>{t('session.rdp.quality')}
          <select disabled={!open} value={speed} onchange={(e) => { const want = e.currentTarget.value as RdpSpeed; e.currentTarget.value = speed!; askSpeed = want; }}>
            {#each Object.entries(SPEEDS) as [v, label] (v)}<option value={v}>{label}</option>{/each}
          </select></label>
      {/if}
      <label>{t('session.rdp.scaling')}
        <select disabled={!open} value={scaling} onchange={(e) => setScaling(e.currentTarget.value as RdpScaling)}>
          {#each Object.entries(RDP_SCALINGS) as [v, label] (v)}<option value={v}>{label}</option>{/each}
        </select></label>
    </div>
  {/if}
  <div class="screen" bind:this={box}>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <canvas
      bind:this={canvas}
      tabindex={external || embed !== null ? -1 : 0}
      inert={keyAsked}
      aria-label={t('session.rdp.desktop')}
      class={{ pixels: zoom() > 1 }}
      style:width="{desk.w * shown}px"
      style:height="{desk.h * shown}px"
      style:cursor={cursor}
      onmousemove={(e) => queue({ MouseMove: pos(e) })}
      onpointerdown={(e) => canvas.setPointerCapture(e.pointerId)}
      onmousedown={(e) => { audio.wake(); canvas.focus(); queue({ MouseMove: pos(e) }); queue({ MouseButton: { button: e.button, down: true } }); }}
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
    {/if}
  </div>
  {#if remoteFiles || filesNote || offerNote}
    {#key remoteFiles}
      <RdpFilesBar files={remoteFiles} note={[filesNote, offerNote].filter(Boolean).join(' · ')} {saving} {limits} {auto} onsave={saveFiles}
        onhide={() => { remoteFiles = null; filesNote = ''; if (offerNote) offerHidden = offerNote; offerNote = ''; }} />
    {/key}
  {/if}
  {#if conn.stage === 'open' && !painted && !external && embed === null}
    <div class="waiting" role="status">
      <span class="spin" aria-hidden="true"><Icon name="loader" size={20} /></span>
      <p><strong>{t('session.rdp.waiting')}</strong></p>
      <p class="hint">{t('session.rdp.waitingHint')}</p>
      {#if ongiveup}<button type="button" onclick={ongiveup}>{t('session.closeTab')}</button>{/if}
    </div>
  {/if}
  {#if keyPrompt && conn.stage === 'open'}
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
  .screen { position: relative; flex: 1; min-height: 0; overflow: auto; }
  canvas { display: block; outline: none; cursor: default; }
  .pixels { image-rendering: pixelated; }
  /* One line, so that a narrow pane does not change the desktop's height. */
  .bar {
    flex: none; display: flex; align-items: center; gap: var(--space-1); padding: var(--space-1) var(--space-2);
    /* No scrollbar (it would take height from the desktop): the wheel and focus scroll it. */
    overflow-x: auto; white-space: nowrap; scrollbar-width: none;
    font-size: var(--text-sm); background: var(--surface); color: var(--fg); border-bottom: 1px solid var(--line);
  }
  .bar::-webkit-scrollbar { display: none; }
  .bar > * { flex: none; }
  .bar button, .bar select { height: 28px; font-size: var(--text-sm); }
  .spacer { flex: 1 0 var(--space-3); }
  .bar label { display: flex; align-items: center; gap: var(--space-2); margin-left: var(--space-2); color: var(--fg-muted); }
  .bar .weak { display: flex; align-items: center; gap: var(--space-2); color: var(--warn-fg); background: var(--warn-bg); border-color: var(--warn); }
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
  .drives {
    flex: none; padding: 5px 12px; font-size: var(--text-sm);
    color: var(--warn-fg); background: var(--warn-bg); border-bottom: 1px solid var(--warn);
  }
</style>
