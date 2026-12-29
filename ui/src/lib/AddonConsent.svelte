<script lang="ts">
  import { onMount } from 'svelte';
  import type { AddonPreview } from './api';
  import { commandRows } from './commandRows';
  import { language } from './language.svelte';
  import { t } from './i18n';

  /** Asks before an addon may run its commands on servers; shown with all of them. */
  let { preview, control: was = false, ok, onanswer }: {
    preview: AddonPreview;
    /** The level allowed so far (an update or an approval keeps it chosen). */
    control?: boolean;
    ok: string;
    /** `null`: cancelled; else whether it may also run the actions. */
    onanswer: (control: boolean | null) => void;
  } = $props();

  // svelte-ignore state_referenced_locally
  let control = $state(was && preview.hasActions);
  let dialog: HTMLDialogElement;
  let cancel: HTMLButtonElement;
  /** Every command was on the screen. */
  let read = $state(false);
  function whole(el: HTMLElement) {
    const look = () => { if (el.clientHeight && el.scrollHeight - el.scrollTop - el.clientHeight < 4) read = true; };
    el.addEventListener('scroll', look, { passive: true });
    const size = new ResizeObserver(look);
    size.observe(el);
    return () => { el.removeEventListener('scroll', look); size.disconnect(); };
  }
  onMount(() => {
    dialog.showModal();
    cancel.focus();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="addon-consent-title" oncancel={(e) => { e.preventDefault(); e.stopPropagation(); onanswer(null); }}>
  <h2 id="addon-consent-title">{t('addons.consent', { name: preview.name[language.lang] })}
    {#if preview.verified}<span class="badge">{t('addons.verified')}</span>{/if}</h2>
  <dl>
    <dt>{t('addons.author')}</dt><dd><bdi>{preview.owner}</bdi></dd>
    <dt>{t('addons.source')}</dt><dd><bdi>{preview.verified ? 'github.com/MrBBKJ/mugs' : preview.source}</bdi></dd>
    <dt>{t('addons.version')}</dt><dd><bdi>{preview.version}</bdi></dd>
    {#if preview.commit}<dt>{t('addons.commit')}</dt><dd class="mono">{preview.commit}</dd>{/if}
    <dt>SHA-256</dt><dd class="mono">{preview.sha256}</dd>
  </dl>
  <h3 id="addon-commands">{t('addons.commands')}</h3>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (scrolled with the keyboard) -->
  <div class="what" tabindex="0" role="region" aria-labelledby="addon-commands" {@attach whole}>
    {#each preview.commands as c, i (i)}
      {#if c.label}<h4>{c.label[language.lang]}</h4>{/if}
      {#if c.requires || c.output || c.params.length}
        <ul class="meta">
          {#if c.requires}<li>{t('addons.requires', { what: Object.entries(c.requires).map(([os, programs]) => programs.length ? `${os}: ${programs.join(', ')}` : os).join('; ') })}</li>{/if}
          {#if c.output}<li>{t('addons.output')}: {t(`addons.output.${c.output}`)}</li>{/if}
          {#each c.params as p (p.id)}
            <li>{t('addons.params')}: <bdi>{p.label[language.lang]}</bdi> = <bdi class="mono">{p.options ? p.options.join(' | ') : t('addons.default', { value: p.default ?? '' })}</bdi></li>
          {/each}
        </ul>
      {/if}
      <ol dir="ltr">
        {#each commandRows(c.lines.join('\n'), true) as r (r.from)}
          <li>
            <span class="n">{r.from}</span>
            {#if r.parts.length}<code>{#each r.parts as p, k (k)}<span class={p.kind}>{p.text}</span>{/each}</code>
            {:else}<span class="blank">{t('session.confirm.blank', { n: r.to - r.from + 1 })}</span>{/if}
          </li>
        {/each}
      </ol>
    {/each}
  </div>
  <p class={['hint scroll', { done: read }]} id="addon-scroll" aria-hidden={read}>{t('addons.scroll')}</p>
  {#if preview.hasActions}
    <fieldset>
      <legend>{t('addons.access')}</legend>
      <label><input type="radio" name="addon-access" checked={!control} onchange={() => (control = false)} />{t('addons.view')}</label>
      <label><input type="radio" name="addon-access" checked={control} onchange={() => (control = true)} />{t('addons.control')}</label>
    </fieldset>
  {/if}
  <div class="row">
    <button type="button" bind:this={cancel} onclick={() => onanswer(null)}>{t('addons.cancel')}</button>
    <button type="button" class="primary" disabled={!read} aria-describedby={read ? undefined : 'addon-scroll'} onclick={() => onanswer(control)}>{ok}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(640px, calc(100vw - 32px)); max-height: calc(100vh - 32px); padding: 20px; color: var(--fg); overflow: auto;
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  h2 { margin: 0 0 var(--space-3); font-size: var(--text-lg); display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); overflow-wrap: anywhere; }
  h3 { margin: 0 0 var(--space-2); font-size: var(--text-md); font-weight: 500; }
  h4 { margin: var(--space-2) 0 var(--space-1); font-size: var(--text-sm); font-weight: 500; }
  .badge { font-size: var(--text-sm); font-weight: 400; padding: 0 6px; border: 1px solid var(--accent); border-radius: var(--radius-sm); color: var(--accent); }
  dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: var(--space-1) var(--space-3); margin: 0 0 var(--space-3); }
  dt { color: var(--fg-muted); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .mono { font-family: var(--font-mono); font-size: var(--text-sm); }
  .what { max-height: min(260px, 36vh); overflow: auto; overscroll-behavior: contain; padding: var(--space-1) var(--space-3); background: var(--bg); border: 1px solid var(--line); border-radius: var(--radius); }
  /* As the question about login commands (SessionOverlay): odd characters and folded gaps are seen. */
  ol { list-style: none; margin: var(--space-1) 0; padding: 0; display: grid; gap: var(--space-1); }
  li { display: flex; align-items: baseline; gap: var(--space-2); min-width: 0; color: var(--fg-muted); }
  code { min-width: 0; padding: 0; border: 0; background: none; color: var(--fg); font-variant-ligatures: none; white-space: pre-wrap; overflow-wrap: anywhere; }
  .n { flex: none; min-width: 2ch; text-align: right; font-size: var(--text-sm); font-variant-numeric: tabular-nums; }
  .blank { font-size: var(--text-sm); }
  .meta { list-style: none; margin: 0; padding: 0; font-size: var(--text-sm); color: var(--fg-muted); overflow-wrap: anywhere; }
  .odd { color: var(--warn); background: var(--muted); border-radius: 2px; }
  .gap { color: var(--fg-muted); background: var(--muted); border-radius: 2px; }
  .scroll { margin: var(--space-1) 0 0; text-align: center; }
  .scroll.done { visibility: hidden; }
  fieldset { border: 0; padding: 0; margin: var(--space-2) 0 var(--space-3); display: flex; flex-wrap: wrap; gap: var(--space-4); }
  legend { padding: 0; margin-bottom: var(--space-1); font-weight: 500; }
  label { display: flex; align-items: center; gap: var(--space-2); min-height: var(--control-h); font-weight: 400; }
  input { width: 16px; height: 16px; margin: 0; accent-color: var(--accent); }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; margin-top: var(--space-2); }
  .row button { height: var(--control-h); }
</style>
