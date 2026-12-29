<script lang="ts">
  import { fromAction } from 'svelte/attachments';
  import { onMount, tick } from 'svelte';
  import { api, MAX_SNIPPET_TEXT, type Snippet } from './api';
  import { commandRows } from './commandRows';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import { maxBytes, validate } from './validate';
  import { t } from './i18n';

  /** The library of saved commands (Ustawienia → Polecenia). */
  let { targets, onchanged, dirty = $bindable(false) }: {
    /** Hosts and folders a command can be limited to, in tree order. */
    targets: { id: string; name: string; folder: boolean }[];
    onchanged: () => void;
    /** A command started and not saved (the settings window asks before closing). */
    dirty?: boolean;
  } = $props();

  let list = $state<Snippet[]>([]);
  /** The list was read (the examples are not offered before that, nor after a failed read). */
  let loaded = $state(false);
  let busy = $state(false);
  let newButton = $state<HTMLButtonElement>();
  let error = $state('');
  let done = $state('');
  /** The command being edited (`id: null` = a new one), or none. */
  let edit = $state<Parameters<typeof api.snippetSave>[0] | null>(null);
  let askDelete = $state<Snippet | null>(null);
  /** The saved command in the form, as it was opened. */
  let source = $state<Snippet | null>(null);
  /** Saving would approve text not yet approved here: it is shown whole first. */
  let askApprove = $state(false);
  /** The command as opened. */
  let opened = $state('');
  $effect(() => {
    dirty = !!edit && JSON.stringify(edit) !== opened;
  });
  let nameInput = $state<HTMLInputElement>();

  const load = async () => {
    try {
      list = await api.snippets();
      loaded = true;
    } catch (e) {
      error = String(e);
    }
  };
  onMount(load);

  const where = (s: Pick<Snippet, 'target'>) => {
    if (!s.target) return t('settings.snippets.all');
    const x = targets.find((x) => x.id === s.target);
    return x ? `${x.folder ? 'Folder' : 'Host'} ${x.name}` : t('settings.snippets.gone');
  };

  async function start(s: Snippet | null) {
    error = done = '';
    source = s;
    edit = s ? { id: s.id, name: s.name, text: s.text, enter: s.enter, target: s.target ?? null, version: s.version } : { id: null, name: '', text: '', enter: true, target: null };
    opened = JSON.stringify(edit);
    await Promise.resolve();
    nameInput?.focus();
  }

  /** Offered while the list is empty. */
  const EXAMPLES = [
    { name: 'settings.snippets.example.disk', text: 'df -h' },
    { name: 'settings.snippets.example.errors', text: 'journalctl -p err -n 50' },
    { name: 'settings.snippets.example.ports', text: 'ss -tlnp' },
  ] as const;

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (!edit) return;
    // As `snippet_save`: a change of the name alone approves nothing.
    if (source && !source.approved && (edit.text !== source.text || edit.enter !== source.enter || edit.target !== (source.target ?? null))) askApprove = true;
    else await finish();
  }

  async function finish() {
    if (edit && (await store(edit))) edit = null;
  }

  async function answerApprove(yes: boolean) {
    askApprove = false;
    if (yes) await finish();
  }

  async function store(s: NonNullable<typeof edit>) {
    error = done = '';
    busy = true;
    try {
      await api.snippetSave(s);
      done = t('settings.snippets.saved', { name: s.name.trim() });
      onchanged();
      await load();
      return true;
    } catch (err) {
      error = String(err);
      return false;
    } finally {
      busy = false;
    }
  }

  async function addExample(name: string, text: string) {
    if (!(await store({ id: null, name, text, enter: true, target: null }))) return;
    await tick();
    newButton?.focus(); // the pressed button is gone with the examples
  }

  async function remove(yes: boolean) {
    const s = askDelete;
    askDelete = null;
    if (!yes || !s) return;
    try {
      await api.snippetDelete(s.id);
      done = t('settings.snippets.deleted', { name: s.name });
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
      <label for="sn-name">{t('settings.name')}</label>
      <input id="sn-name" bind:this={nameInput} bind:value={edit.name} required maxlength="64" placeholder={t('settings.snippets.namePh')} />
      <label for="sn-text">{t('settings.snippets.text')}</label>
      <textarea id="sn-text" class="mono" bind:value={edit.text} required rows="3" maxlength={MAX_SNIPPET_TEXT} {@attach fromAction(validate, () => maxBytes(MAX_SNIPPET_TEXT))}
        spellcheck="false" placeholder={t('settings.snippets.textPh')}></textarea>
      <span></span>
      <label class="check"><input type="checkbox" bind:checked={edit.enter} /> {t('settings.snippets.enter')}</label>
      <label for="sn-target">{t('settings.snippets.for')}</label>
      <select id="sn-target" bind:value={edit.target}>
        <option value={null}>{t('settings.snippets.all')}</option>
        {#each targets as x (x.id)}<option value={x.id}>{x.folder ? 'Folder' : 'Host'}: {x.name}</option>{/each}
      </select>
      {#if source && !source.approved}<span></span><span class="unapproved">{t('settings.snippets.unapproved')}</span>{/if}
      <span></span>
      <div class="row">
        <button type="submit" class="primary" disabled={busy}>{t('settings.snippets.save')}</button>
        <button type="button" onclick={() => (edit = null)}>{t('settings.cancel')}</button>
      </div>
    </form>
  {:else}
    <div class={['top', { empty: loaded && !list.length }]}>
      {#if loaded && !list.length}<h3>{t('settings.tab.polecenia')}</h3>{/if}
      <button type="button" class="primary" bind:this={newButton} onclick={() => start(null)}>{t('settings.snippets.new')}</button>
    </div>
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
            <span class="hint">{where(s)}{#if !s.approved} · <span class="unapproved">{t('settings.snippets.unapproved')}</span>{/if}</span>
          </div>
          <button type="button" class="quiet" aria-label={t('settings.snippets.editOf', { name: s.name })} onclick={() => start(s)}>{t('settings.shortcuts.change')}</button>
          <button type="button" class="quiet danger" aria-label={t('settings.snippets.deleteOf', { name: s.name })} onclick={() => (askDelete = s)}>{t('settings.deleteAsk')}</button>
        </li>
      {/each}
    </ul>
  {:else if loaded && !edit}
    <ul class="examples">
      {#each EXAMPLES as x (x.text)}
        <li>
          <div class="what"><strong>{t(x.name)}</strong><code>{x.text}</code></div>
          <button type="button" disabled={busy} aria-label={t('settings.snippets.addOf', { name: t(x.name) })} onclick={() => addExample(t(x.name), x.text)}>{t('settings.snippets.add')}</button>
        </li>
      {/each}
    </ul>
  {/if}
</div>

{#if askApprove && edit}
  <ConfirmDialog title={t('settings.snippets.approveAsk', { name: edit.name })}
    text={[`${t('settings.snippets.for')}: ${where(edit)}`, t(edit.enter ? 'main.snippets.enterYes' : 'main.snippets.enterNo')].join('\n')}
    rows={commandRows(edit.text, true)} ok={t('settings.snippets.approveSave')} onanswer={answerApprove} />
{/if}

{#if askDelete}
  <ConfirmDialog title={t('settings.snippets.ask')} text={t('settings.snippets.askText', { name: askDelete.name })}
    ok={t('settings.delete')} onanswer={remove} />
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
  .list button, .top button, .examples button { height: var(--control-h); }
  .top.empty { display: flex; justify-content: space-between; align-items: center; gap: var(--space-3); }
  .top h3 { margin: 0; font-size: var(--text-lg); }
  .examples { list-style: none; margin: 0; padding: 0; }
  .examples li { display: flex; align-items: center; gap: var(--space-3); padding: 10px 0; border-top: 1px solid var(--line); }
  .examples li + li { margin-top: 10px; }
  .examples code { overflow-wrap: anywhere; white-space: normal; }
  .list { list-style: none; margin: 0; padding: 0; display: grid; gap: var(--space-2); }
  .list li {
    display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2) var(--space-3);
    border: 1px solid var(--line); border-radius: var(--radius);
  }
  .what { flex: 1; min-width: 0; display: grid; gap: 4px; }
  .what code { color: var(--fg-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; font-size: var(--text-sm); }
  .unapproved { color: var(--warn); }
  .done { margin: 0; color: var(--accent); }
</style>
