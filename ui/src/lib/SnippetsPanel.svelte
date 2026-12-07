<script lang="ts">
  import { onMount } from 'svelte';
  import { api, MAX_SNIPPET_TEXT, type Snippet } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import { maxBytes, validate } from './validate';

  /** The library of saved commands (Ustawienia → Polecenia). */
  let { targets, onchanged }: {
    /** Hosts and folders a command can be limited to, in tree order. */
    targets: { id: string; name: string; folder: boolean }[];
    onchanged: () => void;
  } = $props();

  let list = $state<Snippet[]>([]);
  let error = $state('');
  let done = $state('');
  /** The command being edited (`id: null` = a new one), or none. */
  let edit = $state<(Omit<Snippet, 'id'> & { id: string | null }) | null>(null);
  let askDelete = $state<Snippet | null>(null);
  let nameInput = $state<HTMLInputElement>();

  const load = async () => {
    try {
      list = await api.snippets();
    } catch (e) {
      error = String(e);
    }
  };
  onMount(load);

  const where = (s: Snippet) => {
    if (!s.target) return 'Wszystkie hosty';
    const t = targets.find((x) => x.id === s.target);
    return t ? `${t.folder ? 'Folder' : 'Host'} ${t.name}` : 'Host albo folder usunięty (nie pokazuje się)';
  };

  async function start(s: Snippet | null) {
    error = done = '';
    edit = s ? { ...s } : { id: null, name: '', text: '', enter: true, target: null };
    await Promise.resolve();
    nameInput?.focus();
  }

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (!edit) return;
    error = '';
    try {
      await api.snippetSave(edit);
      done = `Zapisano polecenie „${edit.name.trim()}”.`;
      edit = null;
      onchanged();
      await load();
    } catch (err) {
      error = String(err);
    }
  }

  async function remove(yes: boolean) {
    const s = askDelete;
    askDelete = null;
    if (!yes || !s) return;
    try {
      await api.snippetDelete(s.id);
      done = `Usunięto polecenie „${s.name}”.`;
      onchanged();
      await load();
    } catch (err) {
      error = String(err);
    }
  }
</script>

<div class="cards">
  {#if edit}
    <form class="edit" onsubmit={save}>
      <label for="sn-name">Nazwa</label>
      <input id="sn-name" bind:this={nameInput} bind:value={edit.name} required maxlength="64" placeholder="np. Błędy systemu" />
      <label for="sn-text">Polecenie</label>
      <textarea id="sn-text" class="mono" bind:value={edit.text} required rows="3" maxlength={MAX_SNIPPET_TEXT} use:validate={maxBytes(MAX_SNIPPET_TEXT)}
        spellcheck="false" placeholder="np. errpt | head -20"></textarea>
      <span></span>
      <label class="check"><input type="checkbox" bind:checked={edit.enter} /> Naciśnij Enter po poleceniu</label>
      <label for="sn-target">Dla</label>
      <select id="sn-target" bind:value={edit.target}>
        <option value={null}>Wszystkie hosty</option>
        {#each targets as t (t.id)}<option value={t.id}>{t.folder ? 'Folder' : 'Host'}: {t.name}</option>{/each}
      </select>
      <span></span>
      <div class="row">
        <button type="submit" class="primary">Zapisz polecenie</button>
        <button type="button" onclick={() => (edit = null)}>Anuluj</button>
      </div>
    </form>
  {:else}
    <div><button type="button" class="primary" onclick={() => start(null)}>Nowe polecenie</button></div>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if done}<p class="done" role="status">{done}</p>{/if}

  {#if list.length}
    <ul class="list">
      {#each list as s (s.id)}
        <li>
          <div class="what">
            <strong>{s.name}</strong>
            <code>{s.text}{s.enter ? ' ⏎' : ''}</code>
            <span class="hint">{where(s)}</span>
          </div>
          <button type="button" class="quiet" aria-label="Zmień polecenie: {s.name}" onclick={() => start(s)}>Zmień</button>
          <button type="button" class="quiet danger" aria-label="Usuń polecenie: {s.name}" onclick={() => (askDelete = s)}>Usuń…</button>
        </li>
      {/each}
    </ul>
  {:else if !edit}
    <p class="hint">Nie masz jeszcze zapisanych poleceń.</p>
  {/if}
</div>

{#if askDelete}
  <ConfirmDialog title="Usunąć polecenie?" text={`Polecenie „${askDelete.name}” zniknie na wszystkich komputerach, które używają tego pliku.`}
    ok="Usuń" onanswer={remove} />
{/if}

<style>
  .hint { margin: 0; }
  .edit {
    display: grid; grid-template-columns: 110px minmax(0, 1fr); gap: var(--space-3); align-items: center;
    padding: var(--space-4); border: 1px solid var(--line); border-radius: var(--radius);
  }
  .edit label[for='sn-text'] { align-self: start; padding-top: 8px; }
  .mono, code { font-family: var(--font-mono); }
  .check { display: flex; align-items: center; gap: 8px; font-weight: 400; }
  .check input { height: auto; }
  .row { display: flex; gap: var(--space-2); }
  .edit :is(input, select, button) { height: var(--control-h); }
  .list button, .cards > div > button { height: var(--control-h); }
  .list { list-style: none; margin: 0; padding: 0; display: grid; gap: var(--space-2); }
  .list li {
    display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2) var(--space-3);
    border: 1px solid var(--line); border-radius: var(--radius);
  }
  .what { flex: 1; min-width: 0; display: grid; gap: 4px; }
  .what code { color: var(--fg-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; font-size: var(--text-sm); }
  .done { margin: 0; color: var(--accent); }
</style>
