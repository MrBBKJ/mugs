<script lang="ts">
  import Icon from './Icon.svelte';
  import type { Opened } from './api';

  let { opened }: { opened: Opened | null } = $props();

  // Both can apply at once (Telnet behind a bastion that uses old SSH algorithms).
  const warning = $derived(
    [
      opened?.protocol === 'telnet' && 'Telnet: połączenie bez szyfrowania. Wszystko, co wpiszesz (także hasła), widać w sieci.',
      opened?.legacySsh && 'Włączone stare algorytmy SSH (SHA-1, CBC). Szyfrowanie jest słabsze niż zwykle.',
    ].filter(Boolean).join(' '),
  );
  // A narrow pane shows these instead of a cut-off sentence (container query below).
  const short = $derived(
    [
      opened?.protocol === 'telnet' && 'Telnet: bez szyfrowania, także hasła',
      opened?.legacySsh && 'Stare algorytmy SSH: słabsze szyfrowanie',
    ].filter(Boolean).join('. '),
  );
</script>

{#if warning || opened?.via.length}
  <div class="bar" class:warn={!!warning} role="status">
    {#if warning}<span class="chip"><Icon name="lockOpen" size={13} />{opened?.protocol === 'telnet' ? 'Bez szyfrowania' : 'Słabsze szyfrowanie'}</span><span class="text" title={warning}><span class="full">{warning}</span><span class="brief">{short}</span></span>{/if}
    {#if opened?.via.length}<span class="via" title={opened.via.join(' → ')}>Przez: {opened.via.join(' → ')}</span>{/if}
  </div>
{/if}

<style>
  .bar {
    flex: none; display: flex; align-items: center; gap: var(--space-3); padding: var(--space-1) var(--space-3); min-height: 28px;
    font-size: var(--text-sm); color: var(--fg-muted); background: var(--surface); border-bottom: 1px solid var(--line);
  }
  /* Always shown while the session lasts (security rule 4), but not a full yellow band. */
  .bar.warn { color: var(--warn-fg); background: var(--warn-bg); border-bottom-color: var(--warn); }
  .chip {
    display: flex; align-items: center; gap: 4px; padding: 1px var(--space-2); border: 1px solid var(--warn); border-radius: var(--radius-sm);
    font-weight: 600; white-space: nowrap;
  }
  /* One line: the label stays whole, the text gives way (full text in the title). */
  .chip { flex: none; }
  .text { flex: 1 1 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .brief { display: none; }
  /* The pane is the container (Main.svelte `.slot`): below this width the short text replaces the long one. */
  @container (max-width: 760px) {
    .full { display: none; }
    .brief { display: inline; }
  }
  .via { flex: 0 1 auto; margin-left: auto; min-width: 0; max-width: 45%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
