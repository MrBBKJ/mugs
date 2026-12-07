<script lang="ts">
  import { contrast, resetCustom, saveTheme, theme, THEMES } from './theme.svelte';

  const COLORS = [['bg', 'Tło'], ['surface', 'Panele i okna'], ['fg', 'Tekst'], ['accent', 'Akcent (przyciski, zaznaczenie)']] as const;
  const weak = $derived(theme.name === 'custom' && contrast(theme.custom.fg, theme.custom.bg) < 4.5);
</script>

<div class="cards">
  <div class="themes" role="radiogroup" aria-label="Motyw programu">
    {#each THEMES as t (t.id)}
      <label class="theme" class:on={theme.name === t.id}>
        <input type="radio" name="theme" value={t.id} bind:group={theme.name} onchange={saveTheme} />
        <span class="swatch" aria-hidden="true">
          {#each t.id === 'custom' ? [theme.custom.bg, theme.custom.surface, theme.custom.accent] : t.swatch as c, i (i)}<span style:background={c}></span>{/each}
        </span>
        {t.label}
      </label>
    {/each}
  </div>

  {#if theme.name === 'custom'}
    <fieldset>
      <legend>Kolory własnego motywu</legend>
      <div class="colors">
        {#each COLORS as [k, label] (k)}
          <label class="color"><input type="color" bind:value={theme.custom[k]} oninput={saveTheme} /> {label}</label>
        {/each}
      </div>
      {#if weak}<p class="warn" role="status">Tekst ma za mały kontrast z tłem i może być słabo czytelny. Rozjaśnij tekst albo przyciemnij tło (albo odwrotnie).</p>{/if}
      <button type="button" onclick={() => { resetCustom(); saveTheme(); }}>Przywróć kolory przykładowe</button>
    </fieldset>
  {/if}
</div>

<style>
  .themes { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: var(--space-2); }
  .theme {
    display: grid; gap: var(--space-2); padding: var(--space-2) var(--space-3); border: 1px solid var(--border);
    border-radius: var(--radius-sm); cursor: pointer; font-weight: 500;
  }
  .theme.on { border-color: var(--accent); box-shadow: inset 0 0 0 1px var(--accent); }
  .theme input { position: absolute; opacity: 0; width: 1px; height: 1px; }
  .theme:has(input:focus-visible) { outline: 2px solid var(--ring); outline-offset: 1px; }
  .swatch { display: flex; height: 28px; border-radius: var(--radius-sm); overflow: hidden; border: 1px solid var(--border); }
  .swatch span { flex: 1; }
  fieldset { display: grid; gap: var(--space-2); justify-items: start; border: 1px solid var(--border); border-radius: var(--radius-sm); }
  legend { font-weight: 500; padding: 0 4px; }
  .colors { display: grid; gap: var(--space-2); }
  .color { display: flex; align-items: center; gap: var(--space-2); font-weight: normal; }
  .color input { width: 40px; height: 28px; padding: 0; }
  .warn { margin: 0; padding: var(--space-2) var(--space-3); border-radius: var(--radius-sm); background: var(--warn-bg); color: var(--warn-fg); font-size: var(--text-sm); }
</style>
