<script module lang="ts">
  // One for every handle: the panes of a split follow each other at once.
  const STORE = 'rdpHandle';
  function saved() {
    try {
      return localStorage.getItem(STORE) === 'pinned';
    } catch {
      return false;
    }
  }
  let pinned = $state(saved());
  function pin(on: boolean) {
    pinned = on;
    try {
      localStorage.setItem(STORE, on ? 'pinned' : '');
    } catch {
      // no storage: pinned until the window closes
    }
  }
</script>

<script lang="ts">
  import type { Snippet } from 'svelte';
  import { RDP_SCALINGS, SPEEDS, type RdpCombo, type RdpScaling, type RdpSpeed } from './api';
  import Icon from './Icon.svelte';
  import { inZone } from './rdpZone';
  import { t } from './i18n';

  /** The desktop's area with a panel over its top edge: hidden until the mouse rests there. */
  let { enabled, scaling, speed = null, slower = null, weakSeen = $bindable(), oncombo, onscaling, onspeed, onescape, full = false, shares, onfull, onback, onmonitors, spread = false, children }: {
    /** There is a desktop to act on; otherwise there is no handle at all. */
    enabled: boolean;
    /** Without it (VNC) there is no scaling row; without `speed`, no quality row. */
    scaling?: RdpScaling;
    speed?: RdpSpeed | null;
    /** The link is weak: the mode to offer. */
    slower?: RdpSpeed | null;
    /** The panel was opened since: the warning does not come out by itself again. */
    weakSeen?: boolean;
    oncombo: (c: RdpCombo) => void;
    onscaling?: (s: RdpScaling) => void;
    onspeed?: (s: RdpSpeed) => void;
    /** Closed with Esc: the desktop gets the keyboard back. */
    onescape: () => void;
    /** The desktop fills the screen. */
    full?: boolean;
    /** What the server has of this computer's disks: said here while the status bar is away. */
    shares?: 'drives' | 'folders';
    onfull: (on: boolean) => void;
    /** This is a desktop's own window: back to its tab. */
    onback?: () => void;
    /** Takes the desktop over every monitor. */
    onmonitors?: () => void;
    /** A monitor's window of such a desktop: full screen, at its own size. */
    spread?: boolean;
    children: Snippet;
  } = $props();

  const COMBOS: [RdpCombo, string][] = [['ctrlAltDel', 'Ctrl+Alt+Del'], ['win', 'Win'], ['altTab', 'Alt+Tab'], ['ctrlEsc', 'Ctrl+Esc'], ['printScreen', 'PrtSc']];

  let open = $state(false);
  /** The mouse rested at the top edge. */
  let peek = $state(false);
  /** Just gone full screen: the handle is the way out, so it shows itself once. */
  let intro = $state(false);
  $effect(() => {
    if (!full) return;
    intro = true;
    const timer = setTimeout(() => (intro = false), 4000);
    return () => { clearTimeout(timer); intro = false; };
  });
  const warned = $derived(full && shares ? t(shares === 'drives' ? 'session.rdp.drives' : 'session.rdp.folders') : '');
  const shown = $derived(open || peek || intro || (slower !== null && !weakSeen));
  const name = $derived(t(slower ? 'session.rdp.weak' : 'session.rdp.bar'));
  let dwell: ReturnType<typeof setTimeout> | undefined;
  function disarm() {
    clearTimeout(dwell);
    dwell = undefined;
  }
  function close() {
    open = false;
    peek = false;
    disarm();
  }
  $effect(() => {
    if (!enabled) close();
  });
  $effect(() => disarm);
  $effect(() => {
    if (open && slower) weakSeen = true;
  });

  // Watched from the area itself, with nothing laid over it: every event still reaches the desktop.
  function move(e: MouseEvent & { currentTarget: HTMLElement }) {
    if (!enabled) return;
    // A drag (a remote window pulled to the top) brings nothing out.
    if (e.buttons) return disarm();
    const r = e.currentTarget.getBoundingClientRect();
    const [x, y] = [e.clientX - r.left, e.clientY - r.top];
    if (peek) peek = inZone(x, y, r.width, 56);
    else if (!inZone(x, y, r.width, 20)) disarm();
    else dwell ??= setTimeout(() => { peek = true; dwell = undefined; }, 60);
  }
  function down(e: MouseEvent) {
    disarm();
    if (!(e.target as Element).closest('.float')) close();
  }

  /** The Esc that closed the panel: neither its repeats nor its release go to the server. */
  let ate = false;
  function keydown(e: KeyboardEvent) {
    // A release lost elsewhere (the window left while Esc was held) must not eat the next one.
    if (e.key === 'Escape' && !e.repeat) ate = false;
    if (e.key !== 'Escape' || !(open || (ate && e.repeat))) return;
    e.preventDefault();
    e.stopPropagation();
    if (!open) return;
    ate = true;
    close();
    onescape();
  }
  function keyup(e: KeyboardEvent) {
    if (e.key !== 'Escape' || !ate) return;
    ate = false;
    e.stopPropagation();
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="stage" onmousemove={move} onmouseleave={() => { disarm(); peek = false; }}
  onmousedowncapture={down} onkeydowncapture={keydown} onkeyupcapture={keyup}>
  <!-- Before the desktop: Tab is the server's once the canvas has the keyboard. -->
  {#if enabled}
    <div class="float">
      <!-- `mousedown` is stopped so that the desktop keeps the keyboard. -->
      <button type="button" class={['handle', { shown, pinned, weak: slower || warned }]} aria-expanded={open} aria-label={warned ? `${name}. ${warned}` : name}
        title={warned || (slower ? t('session.rdp.weakTo', { mode: SPEEDS[slower] }) : t('session.rdp.bar'))}
        onmousedown={(e) => e.preventDefault()} onclick={() => (open = !open)}>
        <Icon name={slower || warned ? 'alert' : 'keyboard'} />
      </button>
      {#if open}
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <div class="panel" role="group" aria-label={t('session.rdp.bar')} onmousedown={(e) => e.preventDefault()}>
          {#if warned}
            <div class="switch note" title={warned}><Icon name="alert" size={14} />{t(shares === 'drives' ? 'session.rdp.drivesShort' : 'session.rdp.foldersShort')}</div>
          {/if}
          {#if !spread}
            <button type="button" class="switch plain" onclick={() => { onfull(!full); close(); }}>
              <Icon name={full ? 'minimize' : 'maximize'} size={14} />{t(full ? 'session.rdp.unfull' : 'session.rdp.full')}</button>
          {/if}
          {#if onmonitors}
            <button type="button" class="switch plain" onclick={() => { close(); onmonitors(); }}>
              <Icon name="monitor" size={14} />{t('session.rdp.allMonitors')}</button>
          {/if}
          {#if onback}
            <button type="button" class="switch plain" onclick={() => { close(); onback(); }}>
              <Icon name="popIn" size={14} />{t('session.rdp.back')}</button>
          {/if}
          <button type="button" class="switch plain" onclick={() => pin(!pinned)}>
            <Icon name="pin" size={14} />{t(pinned ? 'session.rdp.unpin' : 'session.rdp.pin')}</button>
          {#if slower}
            <button type="button" class="switch" title={t('session.rdp.weakTo', { mode: SPEEDS[slower] })}
              onclick={() => { onspeed?.(slower); close(); }}><Icon name="alert" size={14} />{t('session.rdp.weak')}</button>
          {/if}
          <div class="combos">
            {#each COMBOS as [c, keys] (c)}
              <button type="button" title={t('session.rdp.send', { keys })} onclick={() => { oncombo(c); close(); }}>{keys}</button>
            {/each}
          </div>
          {#if !spread && scaling}
            <div class="row">
              <span class="what" title={t('session.rdp.scaling')}><Icon name="monitor" /></span>
              <div class="seg" role="group" aria-label={t('session.rdp.scaling')}>
                {#each Object.entries(RDP_SCALINGS) as [v, label] (v)}
                  <button type="button" aria-pressed={v === scaling} onclick={() => v !== scaling && onscaling?.(v as RdpScaling)}>{label}</button>
                {/each}
              </div>
            </div>
          {/if}
          {#if speed}
            <div class="row">
              <span class="what" title={t('session.rdp.quality')}><Icon name="gauge" /></span>
              <div class="seg" role="group" aria-label={t('session.rdp.quality')}>
                {#each Object.entries(SPEEDS) as [v, label] (v)}
                  <button type="button" aria-pressed={v === speed} onclick={() => { if (v !== speed) { onspeed?.(v as RdpSpeed); close(); } }}>{label}</button>
                {/each}
              </div>
            </div>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
  {@render children()}
</div>

<style>
  /* `isolation`: the panel stays under the session's overlays and questions. */
  .stage { position: relative; isolation: isolate; flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
  /* Pinned to the area, not to the scrolled desktop; only what is seen takes the mouse. */
  .float {
    position: absolute; z-index: 1; top: 0; left: 50%; translate: -50% 0; width: min(300px, 100% - 16px); max-height: 100%;
    display: flex; flex-direction: column; align-items: center; gap: var(--space-1); pointer-events: none;
  }
  /* `translate`, so that the pressed button's `transform` does not move it. */
  .handle {
    flex: none; width: 56px; height: 24px; padding: 0; display: grid; place-items: center;
    border-top: 0; border-radius: 0 0 var(--radius) var(--radius); box-shadow: var(--shadow-pop);
    opacity: 0; translate: 0 -100%; --rest: 0.45;
    transition: opacity var(--dur-fast) var(--ease), translate var(--dur-pop) var(--ease-move), background-color var(--dur-fast) var(--ease);
  }
  /* Pinned: stays, see-through until pointed at, focused or open. */
  .handle.pinned { opacity: var(--rest); translate: 0 0; pointer-events: auto; }
  .handle.shown, .handle.pinned:hover, .handle:focus-visible { opacity: 1; translate: 0 0; pointer-events: auto; }
  .handle.weak, .switch:not(.plain) { color: var(--warn-fg); background: var(--warn-bg); border-color: var(--warn); }
  /* The warning's colour has to stay readable. */
  .handle.weak { --rest: 0.85; }
  .handle.weak:hover:not(:disabled), .switch:not(.plain):hover:not(:disabled) { background: var(--warn-bg); filter: brightness(1.1); }
  .panel {
    width: 100%; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: var(--space-2);
    padding: var(--space-2); pointer-events: auto; font-size: var(--text-sm); color: var(--fg); background: var(--surface);
    border: 1px solid var(--border); border-radius: var(--radius-lg); box-shadow: var(--shadow-pop);
    animation: drop var(--dur-pop) var(--ease-move);
  }
  @keyframes drop { from { opacity: 0; transform: translateY(-8px); } }
  .panel button { flex: none; min-width: 0; height: 28px; padding: 0 var(--space-1); font-size: var(--text-sm); white-space: nowrap; }
  .switch { display: flex; align-items: center; justify-content: center; gap: var(--space-2); }
  .note { padding: var(--space-1); border: 1px solid; border-radius: var(--radius); text-align: center; }
  .combos { display: grid; grid-template-columns: repeat(3, 1fr); gap: var(--space-1); }
  .row { display: flex; align-items: center; gap: var(--space-2); }
  .what { display: grid; color: var(--fg-muted); }
  .seg { flex: 1; min-width: 0; display: flex; gap: 2px; padding: 2px; border: 1px solid var(--line); border-radius: var(--radius); }
  .panel .seg button {
    flex: 1; height: 26px; border: 0; border-radius: var(--radius-sm); background: transparent; color: var(--fg-muted);
    text-transform: capitalize;
  }
  .panel .seg button:hover { color: var(--fg); }
  .panel .seg button[aria-pressed='true'] { background: var(--muted); color: var(--fg); }
</style>
