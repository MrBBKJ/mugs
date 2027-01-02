<script lang="ts">
  import { deliverDrop } from './lib/drop';
  import { api, when, type Status } from './lib/api';
  import { fileState } from './lib/fileState.svelte';
  import Unlock from './lib/Unlock.svelte';
  import ConfirmDialog from './lib/ConfirmDialog.svelte';
  import { t } from './lib/i18n';
  import { forgetTransfers } from './lib/transfers.svelte';
  import { loadChrome } from './lib/chrome.svelte';
  import WindowStrip from './lib/WindowStrip.svelte';

  // A chunk of its own: the unlock screen paints without the terminals' code.
  const mainView = import('./lib/Main.svelte');

  let status = $state<Status | null>(null);
  let error = $state('');
  /** Why the file was locked without the user asking (auto-lock, password changed elsewhere). */
  let lockReason = $state('');
  /** The window is closing with this many sessions open: asked first. */
  let quitAsk = $state<number | null>(null);
  /** The main window, once shown, stays mounted under the lock screen: its sessions keep
   *  running (decision of the user, 2026-12-04). A new key starts it afresh (other file). */
  let shown = $state(false);
  let mainKey = $state(0);
  $effect(() => { if (status?.unlocked) shown = true; });
  /** Drops the main window with everything of its sessions. */
  function forgetMain() {
    shown = false;
    mainKey++;
    forgetTransfers();
  }
  function switched() {
    forgetMain();
    refresh();
  }
  // Another file: a new lock screen, so no password, warning or copy of the previous one stays.
  const vaultKey = $derived(`${status?.exists} ${status?.path}`);
  let lockDialog = $state<HTMLDialogElement>();
  // A modal dialog: on top of everything (also the page's own dialogs), the rest inert.
  $effect(() => {
    if (!lockDialog) return;
    if (status && !status.unlocked && !lockDialog.open) lockDialog.showModal();
    else if (status?.unlocked && lockDialog.open) lockDialog.close();
  });

  async function refresh() {
    try {
      const next = await api.status();
      // Unlocked as another vault: the backend closed the sessions, their tabs go too.
      if (status && next.sessionsEpoch !== status.sessionsEpoch) forgetMain();
      status = next;
    } catch (e) {
      error = String(e);
    }
  }
  refresh();
  loadChrome().catch((e) => console.error(e));
  // A reloaded webview has no focused RDP view: make sure no system-key grab is left on.
  api.rdpKeygrab(null).catch(() => {});

  api.fileEvents((e) => {
    switch (e.kind) {
      case 'locked':
        lockReason = e.reason;
        refresh();
        break;
      case 'conflict':
        fileState.conflict++;
        break;
      case 'reloaded':
        fileState.reloaded++;
        fileState.notice = t('main.file.reloaded', { computer: e.savedBy, at: e.savedAt ? ` (${when(e.savedAt)})` : '' });
        break;
      case 'foreign':
        fileState.notice = t('main.file.foreign');
        fileState.fix = 'lock';
        break;
      case 'otherVersion':
        fileState.notice = t('main.file.otherVersion');
        fileState.fix = 'update';
        break;
      case 'oldCopies':
        fileState.notice = t('main.file.oldCopies', { count: e.count });
        break;
      case 'quitAsked':
        quitAsk = e.sessions;
        break;
      case 'dropped':
        deliverDrop(document, e);
        break;
      case 'unreadable':
        fileState.notice = t('main.file.unreadable');
        break;
    }
  }).catch(() => {});

  api.launchWatch(() => fileState.launch++).catch(() => {});

  // Any key, click or scroll in the app counts as activity for auto-lock (at most every 20 s).
  let lastPing = 0;
  function activity() {
    const now = Date.now();
    if (status?.unlocked && now - lastPing > 20_000) {
      lastPing = now;
      api.activity().catch(() => {});
    }
  }
</script>

<!-- Files dragged in from outside must never navigate the webview (the backend also blocks it). -->
<svelte:window ondragover={(e) => { e.preventDefault(); if (e.dataTransfer?.types.includes('Files')) e.dataTransfer.dropEffect = 'copy'; }} ondrop={(e) => e.preventDefault()}
  onkeydowncapture={activity} onpointerdowncapture={activity} onwheelcapture={activity} />

<WindowStrip bare={!shown || !!error} />

{#if quitAsk !== null}
  <ConfirmDialog title={t('main.quit.title')}
    text={t('main.quit.text', { n: quitAsk })}
    ok={t('main.quit.ok')} onanswer={(yes) => { quitAsk = null; if (yes) api.appQuit(); }} />
{/if}

{#if error}
  <p class="error fatal" role="alert">{error}</p>
{:else if shown}
  <!-- Locked: the window under the lock screen is unreachable and unseen on its own, not only
       through the modal dialog (which an engine may let Esc close). -->
  <div class={['main-wrap', { veiled: !status?.unlocked }]} inert={!status?.unlocked}>
    {#await mainView then { default: Main }}
      {#key mainKey}<Main onlock={refresh} onswitched={switched} locked={!status?.unlocked} />{/key}
    {:catch e}
      <p class="error fatal" role="alert">{String(e)}</p>
    {/await}
  </div>
  {#if status && !status.unlocked}
    <!-- The lock screen over the sessions, which keep running behind it. Closed by the engine
         (Chromium lets a second Esc close it despite preventDefault): opened again at once. -->
    <dialog class="lock-screen" bind:this={lockDialog} aria-label={t('main.locked')} oncancel={(e) => e.preventDefault()}
      onclose={() => { if (status && !status.unlocked) lockDialog?.showModal(); }}>
      {#key vaultKey}
        <Unlock {status} reason={lockReason} onunlocked={() => { lockReason = ''; lastPing = 0; refresh(); }} onswitched={(note) => { lockReason = note ?? ''; switched(); }} />
      {/key}
    </dialog>
  {/if}
{:else if status}
  {#key vaultKey}
    <Unlock {status} reason={lockReason} onunlocked={() => { lockReason = ''; lastPing = 0; refresh(); }} onswitched={(note) => { lockReason = note ?? ''; switched(); }} />
  {/key}
{/if}

<style>
  .fatal { padding: var(--space-3); }
  .main-wrap { display: contents; }
  /* Kept laid out (terminals keep their size), only not shown. Locking, the window sinks back
     and fades under the lock screen as that fades in, then it is hidden. */
  .main-wrap.veiled { visibility: hidden; }
  .main-wrap.veiled > :global(.shell) {
    visibility: hidden; opacity: 0; transform: scale(0.98);
    transition: opacity var(--dur-pop) var(--ease), transform var(--dur-pop) var(--ease-move), visibility 0s linear var(--dur-pop);
  }
  .lock-screen {
    width: 100vw; height: 100vh; max-width: none; max-height: none; margin: 0; padding: 0; border: 0;
    background: var(--bg); color: var(--fg);
  }
  .lock-screen::backdrop { background: var(--bg); }
  /* The lock screen fades in like a window but does not rise: it fills the whole window. */
  @starting-style { .lock-screen[open] { transform: none; } }
  /* Unlocked (at the start or after a lock): the window fades in and settles from a few pixels
     lower. Only opacity and a move, no scale: terminals keep their measured size. */
  .main-wrap:not(.veiled) > :global(.shell) { animation: unveil var(--dur-enter) var(--ease-move); }
  @keyframes unveil { from { opacity: 0; transform: translateY(10px); } }
  @media (prefers-reduced-motion: reduce) { .main-wrap > :global(.shell) { animation: none; } }
</style>
