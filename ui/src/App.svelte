<script lang="ts">
  import { api, when, type Status } from './lib/api';
  import { fileState } from './lib/fileState.svelte';
  import Unlock from './lib/Unlock.svelte';
  import Main from './lib/Main.svelte';
  import ConfirmDialog from './lib/ConfirmDialog.svelte';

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
  function switched() {
    shown = false;
    mainKey++;
    refresh();
  }
  let lockDialog = $state<HTMLDialogElement>();
  // A modal dialog: on top of everything (also the page's own dialogs), the rest inert.
  $effect(() => {
    if (!lockDialog) return;
    if (status && !status.unlocked && !lockDialog.open) lockDialog.showModal();
    else if (status?.unlocked && lockDialog.open) lockDialog.close();
  });

  async function refresh() {
    try {
      status = await api.status();
    } catch (e) {
      error = String(e);
    }
  }
  refresh();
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
        fileState.notice = `Wczytano zmiany z komputera „${e.savedBy}”${e.savedAt ? ` (${when(e.savedAt)})` : ''}.`;
        break;
      case 'foreign':
        fileState.notice = 'Plik z hostami w folderze ma teraz inne hasło (zmienione na innym komputerze albo plik podmieniono). Zmiany są wstrzymane: zablokuj plik i odblokuj go aktualnym hasłem.';
        break;
      case 'otherVersion':
        fileState.notice = 'Plik z hostami zapisała nowsza wersja programu. Zmiany są wstrzymane, a plik nie zostanie nadpisany: zaktualizuj program na tym komputerze.';
        break;
      case 'quitAsked':
        quitAsk = e.sessions;
        break;
      case 'unreadable':
        fileState.notice = 'Plik z hostami w folderze jest uszkodzony. Następna zmiana zapisze go od nowa (stary trafi do kopii zapasowych).';
        break;
    }
  }).catch(() => {});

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
<svelte:window ondragover={(e) => e.preventDefault()} ondrop={(e) => e.preventDefault()}
  onkeydowncapture={activity} onpointerdowncapture={activity} onwheelcapture={activity} />

{#if quitAsk !== null}
  <ConfirmDialog title="Zamknąć program?"
    text={`Otwarte sesje (${quitAsk}) zostaną rozłączone. Pytanie wyłączysz w Ustawienia → Program.`}
    ok="Zamknij program" onanswer={(yes) => { quitAsk = null; if (yes) api.appQuit(); }} />
{/if}

{#if error}
  <p class="error fatal" role="alert">{error}</p>
{:else if shown}
  <!-- Locked: the window under the lock screen is unreachable and unseen on its own, not only
       through the modal dialog (which an engine may let Esc close). -->
  <div class="main-wrap" class:veiled={!status?.unlocked} inert={!status?.unlocked}>
    {#key mainKey}<Main onlock={refresh} onswitched={switched} locked={!status?.unlocked} />{/key}
  </div>
  {#if status && !status.unlocked}
    <!-- The lock screen over the sessions, which keep running behind it. Closed by the engine
         (Chromium lets a second Esc close it despite preventDefault): opened again at once. -->
    <dialog class="lock-screen" bind:this={lockDialog} aria-label="Plik zablokowany" oncancel={(e) => e.preventDefault()}
      onclose={() => { if (status && !status.unlocked) lockDialog?.showModal(); }}>
      <Unlock {status} reason={lockReason} onunlocked={() => { lockReason = ''; lastPing = 0; refresh(); }} onswitched={(note) => { lockReason = note ?? ''; switched(); }} />
    </dialog>
  {/if}
{:else if status}
  <Unlock {status} reason={lockReason} onunlocked={() => { lockReason = ''; lastPing = 0; refresh(); }} onswitched={(note) => { lockReason = note ?? ''; switched(); }} />
{/if}

<style>
  .fatal { padding: var(--space-3); }
  .main-wrap { display: contents; }
  /* Kept laid out (terminals keep their size), only not shown. */
  .main-wrap.veiled { visibility: hidden; }
  .lock-screen {
    width: 100vw; height: 100vh; max-width: none; max-height: none; margin: 0; padding: 0; border: 0;
    background: var(--bg); color: var(--fg);
  }
  .lock-screen::backdrop { background: var(--bg); }
</style>
