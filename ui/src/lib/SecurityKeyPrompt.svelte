<script lang="ts">
  import { tick } from 'svelte';
  import { fade } from './motion';
  import type { KeyPrompt, KeyReply } from './api';
  import Icon from './Icon.svelte';
  import PasswordField from './PasswordField.svelte';
  import { t } from './i18n';

  /** A program on the server asks for a security key: over the desktop, where the server cannot draw. */
  let { prompt, visible, keyboard, onreply }: {
    prompt: KeyPrompt;
    /** This tab is on screen. */
    visible: boolean;
    /** This tab has the keyboard. */
    keyboard: boolean;
    onreply: (reply: KeyReply) => void;
  } = $props();
  let card: HTMLDivElement | undefined = $state();
  let pinEl: HTMLInputElement | undefined = $state();
  let pin = $state('');
  /** Answered; the next step is on its way. */
  let sent = $state(false);
  /** When this question came on screen. The server draws the desktop under it and picks the
   *  moment: a click or Enter meant for the desktop must not become a yes. */
  let since = 0;
  const TOO_SOON_MS = 500;
  $effect(() => {
    void prompt.turn;
    if (visible) since = performance.now();
  });
  /** A shorter PIN is never right, and a wrong one costs a try. */
  const ready = $derived([...pin].length >= 4);

  $effect(() => {
    void prompt.turn;
    pin = '';
    sent = false;
  });
  $effect(() => {
    void prompt.turn;
    if (!keyboard) return;
    // Not the PIN field at first: what is being typed to the server must not become a wrong PIN.
    const again = prompt.step === 'pin' && prompt.wrong;
    tick().then(() => (again ? pinEl : card)?.focus());
  });

  function reply(r: KeyReply) {
    // Cancel works after an answer too (the next step may never come).
    if (r !== 'cancel' && (sent || performance.now() - since < TOO_SOON_MS)) return;
    sent = true;
    pin = '';
    onreply(r);
  }
  function submit(e: SubmitEvent) {
    e.preventDefault();
    // The form keys are agreed to compare (CTAP: UTF-8 in Unicode normal form C).
    if (prompt.step === 'pin' && ready) reply({ pin: pin.normalize('NFC') });
    else if (prompt.step === 'confirm') reply('confirm');
  }
  /** Back to the window (after another program): the click that brings it back is not a yes either. */
  const fresh = () => { if (visible) since = performance.now(); };
  const esc = (e: KeyboardEvent) => {
    if (e.key === 'Escape' && card?.contains(document.activeElement)) { e.stopPropagation(); reply('cancel'); }
  };
</script>

<svelte:window onkeydown={esc} onfocus={fresh} />
<svelte:document onvisibilitychange={fresh} />

<div class="overlay" transition:fade>
  <div class="card" role="dialog" tabindex="-1" aria-labelledby="sk-t" aria-describedby="sk-d" bind:this={card}>
  <form onsubmit={submit}>
    <div class="head">
      <span class="badge"><Icon name="key" size={16} /></span>
      <h3 id="sk-t">{t(prompt.register ? 'session.key.register' : 'session.key.signIn')}</h3>
    </div>
    <dl>
      <dt>{t('session.key.site')}</dt><dd class="site">{prompt.site}</dd>
      {#if prompt.account}<dt>{t('session.key.account')}</dt><dd><bdi>{prompt.account}</bdi></dd>{/if}
      <dt>{t('session.key.server')}</dt><dd><bdi>{prompt.server}</bdi></dd>
    </dl>
    <div class="step" role="status" id="sk-d">
      {#if prompt.step === 'insert'}<p>{t('session.key.insert')}</p>
      {:else if prompt.step === 'several'}<p>{t('session.key.several')}</p>
      {:else if prompt.step === 'touch'}<p>{t('session.key.touch')}</p>
      {:else if prompt.step === 'system'}<p>{t('session.key.system')}</p>
      {:else if prompt.step === 'account'}<p>{t('session.key.choose')}</p>
      {:else if prompt.step === 'failed'}<p class="error">{prompt.message}</p>
      {:else}
        <p>{t('session.key.only')}</p>
        {#if prompt.step === 'pin' && (prompt.wrong || (prompt.left !== null && prompt.left <= 3))}
          <p class="error">{#if prompt.wrong}{t('session.key.wrong')}{/if}{#if prompt.left !== null}{' '}{t('session.key.left', { n: prompt.left })}{/if}</p>
        {/if}
      {/if}
    </div>
    {#if prompt.step === 'pin'}
      <PasswordField id="sk-pin" label={t('session.key.pin')} autocomplete="off" maxlength={63} bind:value={pin} bind:input={pinEl} />
    {:else if prompt.step === 'account'}
      <ul>
        {#each prompt.names as name, i (i)}
          <li><button type="button" disabled={sent} onclick={() => reply({ account: i })}><bdi>{name || t('session.key.nameless', { n: i + 1 })}</bdi></button></li>
        {/each}
      </ul>
    {/if}
    <div class="row">
      <button type="button" onclick={() => reply('cancel')}>{t(prompt.step === 'failed' ? 'session.close' : 'session.cancel')}</button>
      {#if prompt.step === 'pin' || prompt.step === 'confirm'}
        <button class="primary" type="submit" disabled={sent || (prompt.step === 'pin' && !ready)}>{t('session.key.next')}</button>
      {/if}
    </div>
  </form>
  </div>
</div>

<style>
  /* As the questions of a connection (SessionOverlay). */
  .overlay {
    z-index: 3;
    position: absolute; inset: 0; display: grid; place-items: center; padding: var(--space-3);
    background: var(--scrim-strong); overflow: auto;
  }
  .card {
    width: min(420px, 100%); padding: var(--space-6); margin: auto;
    background: var(--surface); color: var(--fg); border: 1px solid var(--line); border-radius: var(--radius-xl);
    box-shadow: var(--shadow-pop); animation: rise-in var(--dur-enter) var(--ease-move);
  }
  .card:focus { outline: none; }
  form { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--space-4); }
  .head { display: flex; align-items: center; gap: var(--space-3); }
  .badge { width: 36px; height: 36px; flex: none; display: grid; place-items: center; border-radius: var(--radius); background: var(--muted); color: var(--accent); }
  h3 { margin: 0; font-size: var(--text-lg); font-weight: 600; }
  p { margin: 0; overflow-wrap: anywhere; }
  dl {
    display: grid; grid-template-columns: auto minmax(0, 1fr); gap: var(--space-1) var(--space-3); margin: 0; padding: var(--space-3) var(--space-4);
    background: var(--bg); border: 1px solid var(--line); border-radius: var(--radius);
  }
  dt { color: var(--fg-muted); }
  /* Whole, never cut: the site is what the user agrees to. */
  dd { margin: 0; overflow-wrap: anywhere; max-height: 120px; overflow: auto; }
  .site { font-weight: 600; }
  .step { display: grid; gap: var(--space-1); }
  ul { list-style: none; margin: 0; padding: 0; display: grid; gap: var(--space-1); max-height: min(240px, 40vh); overflow: auto; }
  li button { width: 100%; min-height: var(--control-h); padding: var(--space-1) 14px; text-align: left; overflow-wrap: anywhere; }
  .row { display: flex; flex-wrap: wrap; gap: var(--space-2); justify-content: flex-end; }
  .row button { height: var(--control-h); padding: 0 14px; }
</style>
