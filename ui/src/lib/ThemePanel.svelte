<script lang="ts">
  import { contrast, customVars, resetCustom, saveTheme, theme, THEMES } from './theme.svelte';
  import { t } from './i18n';

  const COLORS = [['bg', 'settings.color.bg'], ['surface', 'settings.color.surface'], ['fg', 'settings.color.fg'], ['accent', 'settings.color.accent']] as const;
  /** Colours of the own theme, for its tile (the others come from app.css through `data-theme`). */
  const customStyle = $derived(Object.entries(customVars(theme.custom)).map(([k, v]) => `${k}:${v}`).join(';'));
  const weak = $derived(theme.name === 'custom' && contrast(theme.custom.fg, theme.custom.bg) < 4.5);
</script>

{#snippet pane(cls: string, id: string)}
  <span class={cls} data-theme={id} style={id === 'custom' ? customStyle : undefined}><i></i><i></i><i></i></span>
{/snippet}

<div class="look">
  <section class="set" aria-label={t('settings.theme')}>
    <h3>{t('settings.theme')}</h3>
    <div class="set-row">
      <div class="themes" role="radiogroup" aria-label={t('settings.theme')}>
        {#each THEMES as th (th.id)}
          <label class={['theme', { on: theme.name === th.id }]}>
            <input type="radio" name="theme" value={th.id} bind:group={theme.name} onchange={saveTheme} />
            <span class="mini" aria-hidden="true">
              {@render pane('tree', th.id === 'system' ? 'light' : th.id)}
              {@render pane('term', th.id === 'system' ? 'dark' : th.id)}
            </span>
            {th.label}
          </label>
        {/each}
      </div>
    </div>
    {#if theme.name === 'custom'}
      <div class="set-row colors">
        {#each COLORS as [k, label] (k)}
          <label class="color"><input type="color" bind:value={theme.custom[k]} oninput={saveTheme} /> {t(label)}</label>
        {/each}
      </div>
      <div class="set-row">
        {#if weak}<p class="warn" role="status">{t('settings.theme.weak')}</p>{/if}
        <span class="spacer"></span>
        <button type="button" onclick={() => { resetCustom(); saveTheme(); }}>{t('settings.theme.reset')}</button>
      </div>
    {/if}
  </section>
</div>

<style>
  .look { padding: var(--space-4) var(--space-5) var(--space-6); }
  .themes { container-type: inline-size; flex: 1; display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--space-3); }
  @container (max-width: 400px) { .themes { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
  .theme {
    position: relative; display: grid; gap: var(--space-2); padding: var(--space-2); border: 1px solid var(--line);
    border-radius: var(--radius-lg); background: var(--surface); cursor: pointer; font-weight: 500;
    transition: background-color var(--dur-fast) var(--ease), border-color var(--dur-fast) var(--ease);
  }
  .theme:hover:not(.on) { background: var(--muted); }
  .theme.on { border-color: var(--accent); box-shadow: inset 0 0 0 1px var(--accent); }
  .theme input { position: absolute; opacity: 0; width: 1px; height: 1px; }
  .theme:has(input:focus-visible) { outline: 2px solid var(--ring); outline-offset: 1px; }
  /* A miniature window: host tree and terminal in the theme's own colours, the first line in its
     accent. "Jak w systemie" has a light tree and a dark terminal. */
  .mini { display: grid; grid-template-columns: 2fr 5fr; height: 76px; border-radius: var(--radius); overflow: hidden; border: 1px solid var(--line); }
  .mini > span { display: grid; align-content: start; gap: 6px; padding: var(--space-2); }
  .tree { background: var(--surface); }
  .term { background: var(--term-bg); }
  .mini i { display: block; height: 5px; border-radius: 3px; background: var(--fg-muted); }
  .mini i:first-child { background: var(--accent); }
  .term i:nth-child(1) { width: 40%; }
  .term i:nth-child(2) { width: 75%; }
  .term i:nth-child(3) { width: 55%; }
  .colors { display: flex; flex-wrap: wrap; gap: var(--space-2) var(--space-6); }
  .color { display: flex; align-items: center; gap: var(--space-2); font-weight: normal; }
  .color input { width: 40px; height: 28px; padding: 0; }
  .warn { margin: 0; padding: var(--space-2) var(--space-3); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); font-size: var(--text-sm); }
</style>
