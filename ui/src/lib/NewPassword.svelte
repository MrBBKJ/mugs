<script lang="ts">
  import PasswordField from './PasswordField.svelte';
  import Icon from './Icon.svelte';
  import { passwordChecks, passwordOk } from './validate';

  /** A new master password: the field, the three requirements (as the backend counts them) and
   *  the repeat. `ok` is true when the password is strong enough and repeated the same. */
  let { password = $bindable(''), confirm = $bindable(''), ok = $bindable(false), first = $bindable(), idPrefix }: {
    password: string;
    confirm: string;
    ok?: boolean;
    first?: HTMLInputElement;
    idPrefix: string;
  } = $props();
  const checks = $derived(passwordChecks(password));
  const rules = $derived([
    { met: checks.length, text: '8 znaków' },
    { met: checks.upper, text: 'Wielka litera' },
    { met: checks.special, text: 'Znak specjalny' },
  ]);
  $effect(() => { ok = passwordOk(password) && password === confirm; });
  /** The repeat differs from what it should be so far (not while it is still being typed). */
  const mismatch = $derived(confirm !== '' && !password.startsWith(confirm) || confirm.length > password.length);
</script>

<PasswordField id={`${idPrefix}-pw`} label="Nowe hasło główne" autocomplete="new-password" bind:value={password} bind:input={first} />
<ul class="rules" aria-label="Wymagania hasła">
  {#each rules as r (r.text)}
    <li class:met={r.met}>
      {#if r.met}<Icon name="check" />{:else}<span class="dot"></span>{/if}
      {r.text}<span class="sr">{r.met ? ': spełnione' : ': niespełnione'}</span>
    </li>
  {/each}
</ul>
<PasswordField id={`${idPrefix}-pw2`} label="Powtórz hasło" autocomplete="new-password" toggle={false} invalid={mismatch} bind:value={confirm} />
{#if mismatch}<p class="mismatch" role="alert">Hasła nie są takie same.</p>{/if}

<style>
  .rules { display: flex; flex-wrap: wrap; gap: var(--space-1) var(--space-4); margin: 0; padding: 0 var(--space-1); list-style: none; }
  li { display: inline-flex; align-items: center; gap: 6px; font-size: var(--text-help); color: var(--fg-muted); }
  li.met { color: var(--accent); }
  .dot { width: 6px; height: 6px; margin: 5px; border-radius: 50%; background: currentColor; }
  .mismatch { margin: 0; padding: 0 var(--space-1); font-size: var(--text-help); color: var(--danger); }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
</style>
