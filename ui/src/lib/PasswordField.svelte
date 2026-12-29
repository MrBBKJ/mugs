<script lang="ts">
  import Icon from './Icon.svelte';
  import { t } from './i18n';

  /** A 40 px password field with a lock and a "show" button (one-task screens). */
  let { value = $bindable(''), label, id, autocomplete, invalid = false, input = $bindable(), toggle = true, required = true, maxlength, titled = false }: {
    value: string;
    /** The visible placeholder and the accessible name. */
    label: string;
    id: string;
    autocomplete: 'current-password' | 'new-password' | 'off';
    invalid?: boolean;
    input?: HTMLInputElement;
    toggle?: boolean;
    required?: boolean;
    maxlength?: number;
    /** The label stands above the field instead of inside it. */
    titled?: boolean;
  } = $props();
  let shown = $state(false);
</script>

{#if titled}<label for={id}>{label}</label>{/if}
<div class={["pw", { titled }]}>
  <span class="lock"><Icon name="lock" /></span>
  <input {id} bind:this={input} bind:value type={shown ? 'text' : 'password'} placeholder={titled ? undefined : label} aria-label={label}
    {autocomplete} aria-invalid={invalid} spellcheck="false" autocapitalize="off" {required} {maxlength} />
  {#if toggle}
    <button type="button" class="icon" aria-label={t(shown ? 'vault.hidePassword' : 'vault.showPassword')} aria-pressed={shown} onclick={() => (shown = !shown)}>
      <Icon name={shown ? 'eyeOff' : 'eye'} />
    </button>
  {/if}
</div>

<style>
  .pw {
    display: flex; align-items: center; height: 40px; padding: 0 var(--space-1) 0 var(--space-3);
    border: 1px solid var(--border); border-radius: var(--radius); background: var(--surface);
  }
  label { margin-bottom: calc(var(--space-2) * -1); color: var(--fg-muted); }
  .pw.titled { height: 44px; flex: none; }
  .pw:focus-within { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .lock { display: grid; color: var(--fg-muted); }
  input { flex: 1; height: 100%; padding: 0 var(--space-2); border: 0; border-radius: 0; background: transparent; outline: none; font-size: var(--text-md); }
  button.icon { width: 32px; height: 32px; }
  button.icon:focus-visible { outline: 2px solid var(--ring); outline-offset: -2px; }
</style>
