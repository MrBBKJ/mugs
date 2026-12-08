<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { ACTIONS, EVERYWHERE, FIXED, comboOf, shortcuts, shown, usable, type ActionId } from './shortcuts.svelte';
  import { api, type FileSettings } from './api';

  /** Settings of this computer only (config.json, never in the hosts file). */
  let settings = $state<FileSettings | null>(null);
  let error = $state('');
  let busy = $state(false);

  onMount(async () => {
    try {
      settings = await api.fileSettings();
    } catch (e) {
      error = String(e);
    }
  });

  async function folder(kind: 'log' | 'download', clear: boolean) {
    if (!settings) return;
    error = '';
    busy = true;
    try {
      const now = await api.settingsFolder(kind, clear);
      if (kind === 'log') settings.logFolder = now;
      else settings.downloadFolder = now;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function confirmQuit(on: boolean) {
    if (!settings) return;
    error = '';
    try {
      await api.setConfirmQuit(on);
      settings.confirmQuit = on;
    } catch (e) {
      error = String(e);
    }
  }


  /** The action waiting for its new keys (the next combination pressed). */
  let recording = $state<ActionId | null>(null);
  let note = $state('');
  const name = (id: ActionId) => ACTIONS.find((a) => a.id === id)!.label;

  function record(id: ActionId) {
    recording = id;
    note = 'Naciśnij nowy skrót (Esc: anuluj).';
  }

  // Before anything else in the window (the program's own shortcuts, the dialog's Esc).
  function capture(e: KeyboardEvent) {
    if (!recording) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (e.key === 'Escape' && !e.ctrlKey && !e.altKey) {
      recording = null;
      note = '';
      return;
    }
    const c = comboOf(e);
    if (!c) return;
    const bad = usable(c);
    if (bad) {
      note = `${shown(c)}: ${bad} Naciśnij inny albo Esc.`;
      return;
    }
    const id = recording;
    const other = shortcuts.usedBy(c);
    if (other && other !== id) {
      shortcuts.keys[other] = shortcuts.keys[other].filter((k) => k !== c);
      shortcuts.set(other, shortcuts.keys[other][0] ?? null);
    }
    shortcuts.set(id, c);
    recording = null;
    note = other && other !== id
      ? `„${name(id)}”: ${shown(c)}. Zabrano ten skrót akcji „${name(other)}”, która teraz go nie ma.`
      : `„${name(id)}”: ${shown(c)}.`;
  }
  window.addEventListener('keydown', capture, true);
  onDestroy(() => window.removeEventListener('keydown', capture, true));
</script>

<div class="cards">
  <section class="set">
    <h3>Ten komputer</h3>
    <div class="set-row">
      <label class="name" for="pp-quit">Zamykanie z otwartymi sesjami</label>
      <select id="pp-quit" disabled={!settings} value={settings?.confirmQuit ?? true ? 'ask' : 'now'}
        onchange={(e) => confirmQuit(e.currentTarget.value === 'ask')}>
        <option value="ask">Zapytaj</option>
        <option value="now">Zamknij od razu</option>
      </select>
    </div>
    <div class="set-row">
      <span class="name">Zapisy sesji<span class="sub">{settings?.logFolder ?? 'Nie ustawiony'}</span></span>
      {#if settings?.logFolder}<button type="button" disabled={busy} onclick={() => folder('log', true)}>Wyczyść</button>{/if}
      <button type="button" disabled={busy || !settings} onclick={() => folder('log', false)}>{settings?.logFolder ? 'Zmień…' : 'Wybierz…'}</button>
    </div>
    <div class="set-row">
      <span class="name">Pobrane pliki<span class="sub">{settings?.downloadFolder ?? 'Pytaj za każdym razem'}</span></span>
      {#if settings?.downloadFolder}<button type="button" disabled={busy} onclick={() => folder('download', true)}>Wyczyść</button>{/if}
      <button type="button" disabled={busy || !settings} onclick={() => folder('download', false)}>{settings?.downloadFolder ? 'Zmień…' : 'Wybierz…'}</button>
    </div>
  </section>
  {#if error}<p class="error" role="alert">{error}</p>{/if}

  <section class="set">
    <h3>Skróty</h3>
    <table>
      <thead><tr><th scope="col">Akcja</th><th scope="col">Skrót</th><th scope="col"><span class="sr-only">Zmiana</span></th></tr></thead>
      <tbody>
        {#each ACTIONS as a (a.id)}
          <tr class:recording={recording === a.id}>
            <th scope="row">{a.label}{#if EVERYWHERE.has(a.id)}<span class="also">działa też w sesji</span>{/if}</th>
            <td>
              {#if recording === a.id}<span class="wait">Naciśnij skrót…</span>
              {:else if shortcuts.keys[a.id].length}{#each shortcuts.keys[a.id] as c, i (c)}{#if i}<span class="or">albo</span>{/if}<kbd>{shown(c)}</kbd>{/each}
              {:else}<span class="none">brak</span>{/if}
            </td>
            <td class="actions"><div class="acts">
              <button type="button" class="quiet" onclick={() => record(a.id)} aria-label="Zmień skrót: {a.label}">Zmień</button>
              <button type="button" class="quiet" class:ghost={!shortcuts.keys[a.id].length} disabled={!shortcuts.keys[a.id].length} onclick={() => { shortcuts.set(a.id, null); note = `„${a.label}”: bez skrótu.`; }} aria-label="Usuń skrót: {a.label}">Usuń</button>
              <button type="button" class="quiet" class:ghost={shortcuts.isDefault(a.id)} disabled={shortcuts.isDefault(a.id)} onclick={() => { shortcuts.reset(a.id); note = `„${a.label}”: skrót domyślny.`; }} aria-label="Przywróć domyślny skrót: {a.label}">Domyślny</button>
            </div></td>
          </tr>
        {/each}
      </tbody>
    </table>
    <p class="status" role="status">{note}</p>
    <div class="foot"><button type="button" onclick={() => { shortcuts.reset(); note = 'Przywrócono wszystkie skróty domyślne.'; }}>Przywróć wszystkie domyślne</button></div>
  </section>

  {#each FIXED as g (g.where)}
    <section class="set">
      <h3>{g.where}</h3>
      <table>
        <tbody>
          {#each g.items as [keys, what] (keys)}
            <tr><th scope="row">{what}</th><td><kbd>{keys}</kbd></td></tr>
          {/each}
        </tbody>
      </table>
    </section>
  {/each}
</div>

<style>
  table { width: 100%; border-collapse: collapse; }
  th, td { padding: var(--space-2) var(--space-4); text-align: left; border-top: 1px solid var(--line); vertical-align: middle; }
  thead th { font-size: var(--text-sm); color: var(--fg-muted); font-weight: 500; border-top: 0; }
  tbody th { font-weight: 400; }
  tr.recording { background: var(--selection); }
  kbd { font: 500 12px var(--font-ui); border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 1px 8px; white-space: nowrap; }
  .or, .none, .wait { color: var(--fg-muted); font-size: var(--text-sm); margin: 0 var(--space-2); }
  .none, .wait { margin: 0; }
  .wait { color: var(--fg); font-weight: 600; }
  .acts { display: grid; grid-template-columns: repeat(3, auto); justify-content: end; gap: var(--space-1); }
  /* Same three slots in every row, so the buttons stay in their columns; an unused one is just not shown. */
  .ghost { visibility: hidden; }
  .actions button { padding: 0 var(--space-2); }
  .status { margin: 0; padding: 0 var(--space-4); min-height: 1.4em; font-size: var(--text-help); }
  .foot { padding: var(--space-2) var(--space-4) var(--space-4); }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  .also { display: block; color: var(--fg-muted); font-size: var(--text-sm); font-weight: 400; }
</style>
