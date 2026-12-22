<script lang="ts">
  import { contrast, customVars, resetCustom, saveTheme, theme, THEMES } from './theme.svelte';
  import HostForm from './HostForm.svelte';
  import { t } from './i18n';

  let { dirty = $bindable(false), onsaved }: { dirty?: boolean; onsaved?: () => void } = $props();

  const COLORS = [['bg', 'settings.color.bg'], ['surface', 'settings.color.surface'], ['fg', 'settings.color.fg'], ['accent', 'settings.color.accent']] as const;
  /** Same rule for every tile: window background, side panel, text, accent (from the theme's variables). */
  const customStyle = $derived(Object.entries(customVars(theme.custom)).map(([k, v]) => `${k}:${v}`).join(';'));
  const weak = $derived(theme.name === 'custom' && contrast(theme.custom.fg, theme.custom.bg) < 4.5);
</script>

{#snippet strip(id: string, style?: string)}
  <span class="strip" data-theme={id} {style}><i></i><i></i><i></i></span>
{/snippet}

<div class="look">
  <section class="set" aria-label={t('settings.theme')}>
    <h3>{t('settings.theme')}</h3>
    <div class="set-row note"><span class="hint">{t('settings.theme.now')}</span></div>
    <div class="set-row">
      <div class="themes" role="radiogroup" aria-label={t('settings.theme')}>
        {#each THEMES as th (th.id)}
          <label class={['theme', { on: theme.name === th.id }]}>
            <input type="radio" name="theme" value={th.id} bind:group={theme.name} onchange={saveTheme} />
            <span class="swatch" aria-hidden="true">
              {#if th.id === 'system'}
                {@render strip('light')}
                {@render strip('dark')}
              {:else}
                {@render strip(th.id, th.id === 'custom' ? customStyle : undefined)}
              {/if}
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

  <HostForm mode={{ kind: 'defaults' }} group="terminal" part="look" hosts={[]} stay heading={false} bind:dirty ondone={(c) => c && onsaved?.()} />
</div>

<style>
  /* As the panel of Hosty: domyślnie: the form's Zapisz bar sits flush at the bottom of the panel, outside the cards. */
  .look { padding: var(--space-4) var(--space-5) 0; }
  .hint { margin: 0; color: var(--fg-muted); font-size: var(--text-sm); }
  .note { min-height: 0; padding-top: 0; }
  .themes { container-type: inline-size; flex: 1; display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--space-2); }
  @container (max-width: 400px) { .themes { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
  .theme {
    position: relative; display: grid; gap: var(--space-2); padding: var(--space-2) var(--space-3); border: 1px solid var(--border);
    border-radius: var(--radius-sm); cursor: pointer; font-weight: 500;
    transition: background-color var(--dur-fast) var(--ease), border-color var(--dur-fast) var(--ease);
  }
  .theme:hover:not(.on) { background: var(--muted); }
  .theme.on { border-color: var(--accent); box-shadow: inset 0 0 0 1px var(--accent); background: var(--selection); }
  .theme input { position: absolute; opacity: 0; width: 1px; height: 1px; }
  .theme:has(input:focus-visible) { outline: 2px solid var(--ring); outline-offset: 1px; }
  /* One rule for every tile: background, side panel, accent (from the theme's own variables). "Jak w systemie" is a light and a dark strip. */
  .swatch { display: grid; height: 28px; border-radius: var(--radius-sm); overflow: hidden; border: 1px solid var(--border); }
  .strip { display: flex; }
  .strip i { flex: 1; }
  .strip i:nth-child(1) { background: var(--bg); }
  .strip i:nth-child(2) { background: var(--surface); }
  .strip i:nth-child(3) { background: var(--accent); }
  .colors { display: flex; flex-wrap: wrap; gap: var(--space-2) var(--space-6); }
  .color { display: flex; align-items: center; gap: var(--space-2); font-weight: normal; }
  .color input { width: 40px; height: 28px; padding: 0; }
  .warn { margin: 0; padding: var(--space-2) var(--space-3); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); font-size: var(--text-sm); }
</style>
