<script lang="ts">
  import { api } from './api';
  import { chrome } from './chrome.svelte';
  import Icon from './Icon.svelte';
  import { t } from './i18n';

  /** Minimize, maximize and close, where the program draws them (macOS keeps its own). */
  const buttons = $derived([
    { id: 'min', label: t('common.window.minimize'), icon: chrome.os === 'windows' ? 'minus' : 'chevronDown', run: api.minimizeWindow },
    { id: 'max', label: t(chrome.maximized ? 'common.window.restore' : 'common.window.maximize'),
      icon: chrome.maximized ? 'restore' : chrome.os === 'windows' ? 'square' : 'chevronUp', run: api.toggleMaximizeWindow },
    { id: 'close', label: t('common.window.close'), icon: 'x', run: api.closeWindow },
  ] as const);
</script>

{#if chrome.custom && chrome.os !== 'macos'}
  <div class={['window-buttons', chrome.os]}>
    {#each buttons as b (b.id)}
      <button type="button" class={b.id} aria-label={b.label} title={b.label} onclick={() => b.run().catch((e) => console.error(e))}>
        <span><Icon name={b.icon} size={14} /></span>
      </button>
    {/each}
  </div>
{/if}

<style>
  .window-buttons { flex: none; align-self: stretch; display: flex; align-items: center; }
  button { display: grid; place-items: center; padding: 0; border: 0; background: none; color: var(--fg); }
  button:active:not(:disabled) { transform: none; }
  button:focus-visible { outline-offset: -2px; }
  span { display: grid; place-items: center; }
  /* The system's own style: flat, the whole height of the bar, a red close. */
  .windows button { width: 46px; height: 100%; border-radius: 0; }
  .windows button:hover:not(:disabled) { background: color-mix(in srgb, var(--fg) 12%, transparent); }
  .windows button.close:hover:not(:disabled) { background: #c42b1c; color: #fff; }
  /* Linux: round ones. */
  .linux { gap: 2px; padding: 0 8px 0 4px; }
  .linux button { width: 30px; height: 32px; border-radius: 50%; }
  .linux button:hover:not(:disabled) { background: none; }
  .linux span { width: 22px; height: 22px; border-radius: 50%; background: color-mix(in srgb, var(--fg) 10%, transparent); }
  .linux button:hover span { background: color-mix(in srgb, var(--fg) 22%, transparent); }
</style>
