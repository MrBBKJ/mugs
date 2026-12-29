<script module lang="ts">
  import { SvelteMap } from 'svelte/reactivity';

  /** Not yet added text, by host: it survives closing the panel and locking. */
  const drafts = new SvelteMap<string, string>();
  /** Raised after a change, so another panel of the same host reads the list again. */
  let changes = $state(0);
</script>

<script lang="ts">
  import { fromAction } from 'svelte/attachments';
  import { tick, untrack } from 'svelte';
  import { api, when, type ConnectionNote } from './api';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';
  import { fileState } from './fileState.svelte';
  import { slideIn } from './motion';
  import { filterNotes } from './notes';
  import { MAC } from './combo';
  import { maxBytes, validate } from './validate';
  import { t } from './i18n';

  /** A host's connection notes: beside a session, or alone in a window (`connectedAt: null`). */
  let { host, connectedAt = null, title, onclose }: {
    host: string;
    /** The session a new note is about (Unix seconds); `null`: none. */
    connectedAt?: number | null;
    title: string;
    onclose: () => void;
  } = $props();

  let field: HTMLTextAreaElement;
  let list = $state<ConnectionNote[]>([]);
  let loaded = $state(false);
  let query = $state('');
  let error = $state('');
  let busy = $state(false);
  let askDelete = $state<ConnectionNote | null>(null);
  const draft = $derived(drafts.get(host) ?? '');

  $effect(() => {
    void [changes, fileState.reloaded];
    const of = host;
    untrack(() => api.connectionNotes(of).then((l) => { list = l; loaded = true; }, (e) => (error = String(e))));
  });

  const about = (n: ConnectionNote) => (n.connectedAt === null ? '' : t('main.notes.connection', { when: when(n.connectedAt) }));
  const shown = $derived(filterNotes(list, query, (n) => `${when(n.at)} ${about(n)}`));

  async function add(e: SubmitEvent) {
    e.preventDefault();
    const text = draft;
    if (!text.trim() || busy) return;
    busy = true;
    error = '';
    try {
      await api.connectionNoteAdd(host, text, connectedAt);
      drafts.delete(host);
      query = '';
      changes++;
    } catch (err) {
      error = String(err);
    }
    busy = false;
    // The button pressed is off now: the cursor goes back to the field.
    await tick();
    field?.focus();
  }

  async function remove(yes: boolean) {
    const n = askDelete;
    askDelete = null;
    if (!yes || !n) return;
    error = '';
    try {
      await api.connectionNoteDelete(host, n.id);
      changes++;
    } catch (err) {
      error = String(err);
    }
  }

  function keys(e: KeyboardEvent) {
    if (e.key === 'Enter' && (MAC ? e.metaKey : e.ctrlKey)) {
      e.preventDefault();
      (e.currentTarget as HTMLTextAreaElement).form?.requestSubmit();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      onclose();
    }
  }
</script>

<aside class="notes" aria-label={title} transition:slideIn>
  <div class="bar">
    <strong {title}>{title}</strong>
    <button type="button" class="icon" title={t('main.notes.close')} aria-label={t('main.notes.close')} onclick={onclose}><Icon name="x" size={16} /></button>
  </div>
  <form onsubmit={add}>
    <textarea bind:this={field} rows="3" required maxlength="4096" aria-label={t('main.notes.new')} placeholder={t('main.notes.new')}
      value={draft} oninput={(e) => drafts.set(host, e.currentTarget.value)} onkeydown={keys}
      {@attach fromAction(validate, () => maxBytes(4096))}></textarea>
    <button type="submit" class="primary" disabled={busy || !draft.trim()} title={MAC ? '⌘↩' : 'Ctrl Enter'}>{t('main.notes.add')}</button>
  </form>
  {#if error}<p class="error msg" role="alert">{error}</p>{/if}
  {#if list.length}
    <input type="search" bind:value={query} aria-label={t('main.notes.search')} placeholder={t('main.notes.search')} maxlength="200" autocomplete="off" spellcheck="false" />
  {/if}
  <ul>
    {#each shown as n (n.id)}
      <li class={{ now: connectedAt !== null && n.connectedAt === connectedAt }}>
        <div class="head">
          <div>
            <time>{when(n.at)}</time>
            {#if n.connectedAt !== null}<span>{about(n)}</span>{/if}
          </div>
          <button type="button" class="icon" title={t('main.notes.delete')} aria-label="{t('main.notes.delete')}: {when(n.at)}"
            onclick={() => (askDelete = n)}><Icon name="trash" size={14} /></button>
        </div>
        <p>{n.text}</p>
      </li>
    {:else}
      {#if loaded}<li class="none">{t(list.length ? 'main.notes.nothing' : 'main.notes.none')}</li>{/if}
    {/each}
  </ul>
</aside>

{#if askDelete}
  <ConfirmDialog title={t('main.notes.delete.ask')} code={askDelete.text} ok={t('main.notes.delete.ok')} onanswer={remove} />
{/if}

<style>
  .notes {
    flex: none; width: 320px; max-width: 70%; display: flex; flex-direction: column; min-height: 0;
    background: var(--surface); color: var(--fg); border-left: 1px solid var(--line); font-size: var(--text-help);
  }
  /* A narrow pane: over the view, which keeps its width. Not over an embedded Windows client:
     that is a window of its own and would cover the notes; nor while not connected (the sign-in question) or under a warning bar. */
  @container (max-width: 700px) {
    :global(.pane-body.over) > .notes { position: absolute; inset: 0 0 0 auto; width: min(320px, 85%); max-width: 100%; z-index: 2; border-left-color: var(--border); box-shadow: var(--shadow-pop); }
  }
  .bar { display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2); border-bottom: 1px solid var(--line); }
  .bar strong { flex: 1; min-width: 0; padding-left: var(--space-1); font-weight: 500; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .icon { width: var(--control-h); height: var(--control-h); flex: none; }
  form { display: grid; gap: var(--space-2); padding: var(--space-2) var(--space-3); justify-items: end; }
  textarea { width: 100%; resize: vertical; max-height: 40vh; }
  form button { height: var(--control-h); padding: 0 var(--space-3); }
  input { flex: none; height: var(--control-h); margin: 0 var(--space-3) var(--space-1); }
  .msg { margin: 0; padding: 0 var(--space-3) var(--space-2); }
  ul { flex: 1; min-height: 0; overflow: auto; list-style: none; margin: 0; padding: var(--space-1) var(--space-3) var(--space-3); display: grid; align-content: start; gap: var(--space-2); }
  li { border: 1px solid var(--line); border-radius: var(--radius); padding: var(--space-1) var(--space-2) var(--space-2) var(--space-3); }
  li.now { border-color: var(--accent); }
  li.none { border: 0; padding: var(--space-1) 0; color: var(--fg-muted); }
  .head { display: flex; align-items: flex-start; gap: var(--space-2); color: var(--fg-muted); font-size: var(--text-sm); font-variant-numeric: tabular-nums; }
  .head div { flex: 1; min-width: 0; display: grid; padding-top: var(--space-1); }
  p { margin: 2px 0 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  .head button { width: 28px; height: 28px; margin-right: calc(-1 * var(--space-1)); }
</style>
