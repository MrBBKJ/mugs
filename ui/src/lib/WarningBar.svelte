<script lang="ts">
  import Icon from './Icon.svelte';
  import type { Opened } from './api';
  import { t } from './i18n';
  import { certWarning } from './cert';
  import { nowSec } from './clock';

  let { opened }: { opened: Opened | null } = $props();

  const cert = $derived(certWarning(opened?.certValidUntil, nowSec()));
  // Both can apply at once (Telnet behind a bastion that uses old SSH algorithms).
  const warning = $derived(
    [
      opened?.protocol === 'telnet' && t('main.warn.telnet'),
      opened?.protocol === 'vnc' && t('main.vncPlain'),
      opened?.legacySsh && t('main.warn.legacy'),
      opened?.oldOpenssh && t('main.warn.openssh', { version: opened.oldOpenssh }),
      cert && `${cert}.`,
    ].filter(Boolean).join(' '),
  );
  const plain = $derived(opened?.protocol === 'telnet' || opened?.protocol === 'vnc');
  // A narrow pane shows these instead of a cut-off sentence (container query below).
  const short = $derived(
    [
      opened?.protocol === 'telnet' && t('main.warn.telnetShort'),
      opened?.protocol === 'vnc' && t('main.vncPlain'),
      opened?.legacySsh && t('main.warn.legacyShort'),
      opened?.oldOpenssh && t('main.warn.opensshShort', { version: opened.oldOpenssh }),
      cert,
    ].filter(Boolean).join('. '),
  );
</script>

{#if warning || opened?.via.length}
  <div class={['bar', { warn: !!warning }]} role="status">
    {#if warning}<span class="chip"><Icon name={plain || opened?.legacySsh ? 'lockOpen' : 'alert'} size={13} />{t(plain ? 'main.unencrypted' : opened?.legacySsh ? 'main.weaker' : opened?.oldOpenssh ? 'main.outdated' : 'main.cert')}</span><span class="text" title={warning}><span class="full">{warning}</span><span class="brief">{short}</span></span>{/if}
    {#if opened?.via.length}<span class="via" title={opened.via.join(' → ')}>{t('main.warn.via', { hosts: opened.via.join(' → ') })}</span>{/if}
  </div>
{/if}

<style>
  .bar { animation: fade-in var(--dur-pop) var(--ease); transition: background-color var(--dur-pop) var(--ease), color var(--dur-pop) var(--ease); }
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
