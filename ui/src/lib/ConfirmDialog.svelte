<script lang="ts">
  import { onMount } from 'svelte';
  import { t } from './i18n';
  import type { Row } from './commandRows';

  /** Asks before something that cannot be undone. "Anuluj" has the focus, Esc cancels. */
  let { title, text = '', code = '', rows, remember = '', ok, onanswer }: {
    title: string;
    text?: string;
    /** The button that does it, e.g. "Usuń". */
    ok: string;
    /** Shown as it is, in the terminal's font (a preview). */
    code?: string;
    /** A command to be sent, as `commandRows` lists it. */
    rows?: Row[];
    /** The label of a box to tick ("do not ask again"); its state comes with the answer. */
    remember?: string;
    onanswer: (yes: boolean, remembered: boolean) => void;
  } = $props();

  let remembered = $state(false);
  let dialog: HTMLDialogElement;
  let cancel: HTMLButtonElement;
  onMount(() => {
    dialog.showModal();
    cancel.focus();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="confirm-title" aria-describedby={text || code || rows ? 'confirm-text' : undefined}
  oncancel={(e) => { e.preventDefault(); onanswer(false, false); }}>
  <h2 id="confirm-title">{title}</h2>
  <div id="confirm-text">
    {#if text}<p>{text}</p>{/if}
    {#if code}<pre>{code}</pre>{/if}
    {#if rows}
      <!-- svelte-ignore a11y_no_noninteractive_tabindex (scrolled with the keyboard) -->
      <div class="what" tabindex="0" role="region" aria-label={t('settings.snippets.text')}>
        <ol dir="ltr">
          {#each rows as r (r.from)}
            <li>
              <span class="n">{r.from}</span>
              {#if r.parts.length}<code>{#each r.parts as p, k (k)}<span class={p.kind}>{p.text}</span>{/each}</code>
              {:else}<span>{t('session.confirm.blank', { n: r.to - r.from + 1 })}</span>{/if}
            </li>
          {/each}
        </ol>
      </div>
    {/if}
  </div>
  {#if remember}<label class="remember"><input type="checkbox" bind:checked={remembered} />{remember}</label>{/if}
  <div class="row">
    <button type="button" bind:this={cancel} onclick={() => onanswer(false, false)}>{t('vault.cancel')}</button>
    <button type="button" class="danger" onclick={() => onanswer(true, remembered)}>{ok}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 32px)); padding: 20px; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  h2 { margin: 0 0 var(--space-3); font-size: var(--text-lg); }
  p { margin: 0 0 var(--space-3); white-space: pre-line; }
  pre {
    margin: 0 0 var(--space-3); padding: var(--space-2) var(--space-3); max-height: 40vh; overflow: auto;
    font: var(--text-sm) var(--font-mono); white-space: pre-wrap; overflow-wrap: anywhere;
    background: var(--term-bg); color: var(--term-fg); border: 1px solid var(--line); border-radius: var(--radius);
  }
  /* As the question about login commands (SessionOverlay). */
  .what { margin: 0 0 var(--space-3); padding: var(--space-2) var(--space-3); max-height: 40vh; overflow: auto; background: var(--bg); border: 1px solid var(--line); border-radius: var(--radius); }
  ol { list-style: none; margin: 0; padding: 0; display: grid; gap: var(--space-1); }
  li { display: flex; align-items: baseline; gap: var(--space-2); min-width: 0; font-size: var(--text-sm); color: var(--fg-muted); }
  code { min-width: 0; padding: 0; border: 0; background: none; font: var(--text-sm) var(--font-mono); color: var(--fg); font-variant-ligatures: none; white-space: pre-wrap; overflow-wrap: anywhere; }
  .n { flex: none; min-width: 2ch; text-align: right; font-variant-numeric: tabular-nums; }
  .odd { color: var(--warn); background: var(--muted); border-radius: 2px; }
  .gap { color: var(--fg-muted); background: var(--muted); border-radius: 2px; }
  .remember { display: flex; align-items: center; gap: var(--space-2); margin: 0 0 var(--space-3); min-height: var(--control-h); }
  .remember input { width: 16px; height: 16px; margin: 0; accent-color: var(--accent); }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
</style>
