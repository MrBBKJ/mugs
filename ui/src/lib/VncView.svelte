<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import { api, type Opened, type RdpCombo, type VncInput } from './api';
  import { Acks } from './acks';
  import { MAC } from './combo';
  import { Connection, type TabStatus } from './connection.svelte';
  import { fileState } from './fileState.svelte';
  import { inOwnNotes, mayFocus } from './focus';
  import Icon from './Icon.svelte';
  import { t } from './i18n';
  import { pointerCursor, type Pointer } from './pointer';
  import RdpHandle from './RdpHandle.svelte';
  import SessionOverlay from './SessionOverlay.svelte';
  import { shortcuts } from './shortcuts.svelte';
  import { vncCombo } from './vncCombo';
  import WarningBar from './WarningBar.svelte';
  import { windowVisible } from './windowVisible.svelte';

  // The server's desktop keeps its own size; it is shown fitted into the tab.
  let { host, active, keyboard = active, locked = false, full = false, onfull, onstatus, onopened, ongiveup }: {
    host: string;
    /** Shown (alone or in a split pane). */
    active: boolean;
    /** Has the keyboard (in a split, only one of the shown panes). */
    keyboard?: boolean;
    /** The lock screen covers this. */
    locked?: boolean;
    /** The desktop fills the screen (Main does it). */
    full?: boolean;
    onfull: (on: boolean) => void;
    onstatus: (s: TabStatus) => void;
    onopened: (o: Opened) => void;
    ongiveup?: () => void;
  } = $props();

  let box: HTMLDivElement;
  let canvas: HTMLCanvasElement;
  let ctx: CanvasRenderingContext2D;
  let id: number | null = null;
  let opened = $state.raw<Opened | null>(null);
  // The session may have just ended: a refused ack is fine.
  const acks = new Acks((id, n) => api.ack(id, n).catch(() => {}));
  /** The server's desktop, in its pixels (also the canvas's). */
  let desk = $state({ w: 0, h: 0 });
  /** The tab's area in CSS pixels. */
  let area = $state({ w: 0, h: 0 });
  let painted = $state(false);
  let cursor = $state('default');
  let pointer = $state.raw<Pointer | null>(null);
  const shown = $derived(desk.w && area.w ? Math.min(area.w / desk.w, area.h / desk.h) : 1);
  $effect(() => {
    if (pointer) cursor = pointerCursor(pointer, shown);
  });

  const conn = new Connection((s) => onstatus(s), async () => {
    painted = false;
    opened = null;
    const o = await api.openSession(
      host,
      { trust: conn.trust, passwords: conn.passwords, passphrases: conn.passphrases, users: conn.users, approve: conn.approve, attempt: conn.attemptId, ask: conn.asker(),
        cols: box.offsetWidth, rows: box.offsetHeight, scale: 100 },
      draw,
      (reason) => {
        release();
        id = null;
        opened = null;
        acks.stop();
        conn.closed(reason);
      },
    );
    conn.passwordUsed = o.passwordUsed;
    if (conn.destroyed) {
      api.closeSession(o.id);
      return;
    }
    id = o.id;
    opened = o;
    seen = true;
    acks.start(id);
    sight();
    onopened(o);
    // Connecting does not take the focus from what is typed or asked elsewhere.
    const takes = mayFocus(box);
    await tick();
    if (active && keyboard && takes) canvas.focus();
  });

  /** A frame: 12-byte header (kind, x, y, w, h) + RGBA. */
  function draw(bytes: Uint8Array) {
    const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const [x, y, w, h] = [4, 6, 8, 10].map((o) => v.getUint16(o, true));
    const pixels = () => new Uint8ClampedArray(bytes.buffer as ArrayBuffer, bytes.byteOffset + 12, w * h * 4);
    const complete = w && h && bytes.byteLength >= 12 + w * h * 4;
    switch (bytes[0]) {
      case 0: if (complete) { ctx.putImageData(new ImageData(pixels(), w, h), x, y); painted = true; } break;
      // The size comes only this way: setting it again would wipe a picture that will not be resent.
      case 1: desk = { w, h }; canvas.width = w; canvas.height = h; break;
      case 2: if (complete) pointer = { rgba: pixels(), w, h, hx: x, hy: y }; break;
      case 3: pointer = null; cursor = 'default'; break;
      case 4: pointer = null; cursor = 'none'; break;
    }
    acks.add(bytes.length);
  }

  // As RdpView: batched for ~16 ms, mouse moves collapse, keys go at once.
  let pending: VncInput[] = [];
  let timer: ReturnType<typeof setTimeout> | undefined;
  function flush() {
    clearTimeout(timer);
    timer = undefined;
    const batch = pending;
    pending = [];
    if (id !== null && batch.length) api.vncInput(id, batch);
  }
  function queue(i: VncInput) {
    const last = pending.at(-1);
    if (typeof i === 'object' && 'MouseMove' in i && typeof last === 'object' && 'MouseMove' in last) pending[pending.length - 1] = i;
    else pending.push(i);
    if (typeof i === 'object' && 'Key' in i) flush();
    else timer ??= setTimeout(flush, 16);
  }

  /** What the server was last told: a desktop nobody sees is not sent nor drawn. */
  let seen = true;
  function sight() {
    const want = !locked && active && windowVisible();
    if (id === null || want === seen) return;
    seen = want;
    api.rdpVisible(id, want).catch(() => {});
  }
  $effect(() => {
    void active;
    void locked;
    void windowVisible();
    untrack(sight);
  });

  // Tracked here, not via `blur`: a canvas in a tab that gets hidden loses focus without one.
  let grabbing = false;
  let offerFailed = '';
  function focused() {
    if (id === null) return;
    api.rdpClipboardSync(id).then(() => (offerFailed = ''), (e) => {
      if (conn.stage === 'open' && String(e) !== offerFailed) fileState.notice = offerFailed = String(e);
    });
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
    flush();
    kept.clear();
    release();
  }

  function combo(c: RdpCombo) {
    if (id === null) return;
    flush();
    api.vncInput(id, vncCombo(c, MAC));
    canvas.focus();
  }

  function pos(e: MouseEvent) {
    const r = canvas.getBoundingClientRect();
    const at = (p: number, size: number, max: number) => Math.max(0, Math.min(max - 1, Math.floor((p * max) / size)));
    return { x: at(e.clientX - r.left, r.width, canvas.width), y: at(e.clientY - r.top, r.height, canvas.height) };
  }

  /** Keys kept from the server (shortcuts that work in a session too): their release is not sent. */
  const kept = new Set<string>();
  function key(e: KeyboardEvent, down: boolean) {
    if (down && shortcuts.everywhere(e)) { kept.add(e.code); return; }
    // A press that was not kept: the release kept for before never came (a Mac with Command).
    if (down) kept.delete(e.code);
    else if (kept.delete(e.code)) return;
    e.preventDefault();
    queue({ Key: { code: e.code, key: e.key, down } });
  }

  function wheel(e: WheelEvent) {
    e.preventDefault();
    // One notch = 120 units; positive = away from the user / to the right.
    if (e.deltaY) queue({ Wheel: { units: -Math.sign(e.deltaY) * 120, horizontal: false } });
    if (e.deltaX) queue({ Wheel: { units: Math.sign(e.deltaX) * 120, horizontal: true } });
  }

  onMount(() => {
    ctx = canvas.getContext('2d', { alpha: false, desynchronized: true })!;
    const observer = new ResizeObserver(() => (area = { w: box.offsetWidth, h: box.offsetHeight }));
    observer.observe(box);
    conn.connect();
    return () => observer.disconnect();
  });

  // As RdpView: full screen only while there is a desktop here with the keyboard.
  $effect(() => {
    if (full && !(conn.stage === 'open' && active && keyboard && !locked)) untrack(() => onfull(false));
  });
  // The button that switched it took the focus; the key grab follows the desktop's.
  let wasFull = false;
  $effect(() => {
    if (full === wasFull) return;
    wasFull = full;
    untrack(() => tick().then(() => { if (active && keyboard && !locked) canvas.focus(); }));
  });

  onDestroy(() => {
    if (full) onfull(false);
    acks.stop();
    // A focused canvas going away fires no blur.
    release();
    clearTimeout(timer);
    if (id !== null) api.closeSession(id);
    conn.wipe();
  });

  $effect(() => {
    if (!active && grabbing) blurred();
  });
  $effect(() => {
    if (active && keyboard && canvas && id !== null) {
      tick().then(() => {
        if (inOwnNotes(box)) return;
        canvas.focus();
        // An engine that kept the hidden canvas focused fires no focus event.
        if (document.hasFocus() && document.activeElement === canvas && !grabbing) focused();
      });
    }
  });
</script>

<div class={['session', { hidden: !active }]}>
  <WarningBar {opened} />
  <RdpHandle enabled={conn.stage === 'open' && active && !locked} {full} {onfull} oncombo={combo} onescape={() => canvas.focus()}>
    <div class="screen" bind:this={box}>
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <canvas
        bind:this={canvas}
        tabindex="0"
        aria-label={t('session.rdp.desktop')}
        style:width="{desk.w * shown}px"
        style:height="{desk.h * shown}px"
        style:cursor={cursor}
        onmousemove={(e) => queue({ MouseMove: pos(e) })}
        onpointerdown={(e) => canvas.setPointerCapture(e.pointerId)}
        onmousedown={(e) => { canvas.focus(); queue({ MouseMove: pos(e) }); queue({ MouseButton: { button: e.button, down: true } }); }}
        onmouseup={(e) => queue({ MouseButton: { button: e.button, down: false } })}
        oncontextmenu={(e) => e.preventDefault()}
        onwheel={wheel}
        onkeydown={(e) => key(e, true)}
        onkeyup={(e) => key(e, false)}
        onblur={blurred}
        onfocus={focused}
      ></canvas>
    </div>
  </RdpHandle>
  {#if conn.stage === 'open' && !painted}
    <div class="waiting" role="status">
      <span class="spin" aria-hidden="true"><Icon name="loader" size={20} /></span>
      <p><strong>{t('session.rdp.waiting')}</strong></p>
      {#if ongiveup}<button type="button" onclick={ongiveup}>{t('session.closeTab')}</button>{/if}
    </div>
  {/if}
  <SessionOverlay {conn} {ongiveup} keyboard={active && keyboard} />
</div>

<style>
  .session { position: absolute; inset: 0; display: flex; flex-direction: column; background: var(--term-bg); }
  .hidden { visibility: hidden; }
  .screen { flex: 1; min-height: 0; overflow: hidden; display: flex; }
  /* `margin: auto` centres, and unlike `justify-content` never pushes a larger picture out of reach. */
  canvas { display: block; flex: none; margin: auto; outline: none; }
  .waiting {
    position: absolute; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center;
    gap: var(--space-2); padding: var(--space-6); text-align: center; color: var(--fg); background: var(--term-bg);
    animation: fade-in var(--dur-pop) var(--ease) 250ms both;
  }
  .waiting p { margin: 0; }
  .waiting button { margin-top: var(--space-2); height: var(--control-h); padding: 0 14px; }
</style>
