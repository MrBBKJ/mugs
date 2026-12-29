<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import type { IconName } from './icons';
  import { t } from './i18n';

  /** A message with what can be done about it: an error, a warning, a success or a note. */
  let { kind = 'info', icon, text, role, class: extra, action, onclose, closeLabel = t('main.dismiss') }: {
    kind?: 'info' | 'ok' | 'warn' | 'err';
    icon?: IconName;
    text: string;
    /** None inside a standing live region. */
    role?: 'alert' | 'status';
    class?: string;
    /** The button that repairs it. */
    action?: Snippet;
    onclose?: () => void;
    closeLabel?: string;
  } = $props();
</script>

<div class={['msg', kind, extra]} {role}>
  <span class="mark" aria-hidden="true">{#if !icon && (kind === 'err' || kind === 'warn')}!{:else}<Icon name={icon ?? (kind === 'ok' ? 'check' : 'bell')} size={13} />{/if}</span>
  <span class="text" title={text}>{text}</span>
  {#if action}<span class="act">{@render action()}</span>{/if}
  {#if onclose}<button type="button" class="icon dismiss" title={closeLabel} aria-label={closeLabel} onclick={onclose}><Icon name="x" size={14} /></button>{/if}
</div>

<style>
  /* Tints are mixed from the theme's own colours, so custom themes follow. */
  .msg {
    --c: var(--fg-muted);
    display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2) 10px; padding: 10px var(--space-3);
    background: var(--surface); color: var(--fg); border: 1px solid var(--line); border-radius: var(--radius-lg);
    font-size: var(--text-help); line-height: 1.4; animation: appear var(--dur-pop) var(--ease-move);
  }
  .ok { --c: var(--ok); }
  .err { --c: var(--danger); }
  .mark { flex: none; width: 22px; height: 22px; display: grid; place-items: center; border-radius: 50%; font-weight: 700; background: color-mix(in srgb, var(--c) 20%, transparent); color: var(--c); }
  .warn .mark { background: var(--warn-bg); color: var(--warn-fg); }
  .text { flex: 1 1 140px; min-width: 0; overflow-wrap: anywhere; }
  /* Beside the words; a narrow place puts it on a line of its own. */
  .act { flex: none; margin-left: auto; }
  .act :global(button) { height: 30px; padding: 0 var(--space-2); white-space: nowrap; }
  .dismiss { flex: none; width: 24px; height: 24px; min-height: 24px; margin: 0 -4px 0 0; padding: 0; color: var(--fg-muted); }
  /* Beside the tabs: one line each, cut short. */
  :global(.bar-msgs) .msg { flex: 0 1 auto; flex-wrap: nowrap; min-width: 72px; align-items: center; gap: var(--space-2); padding: 1px var(--space-1); }
  :global(.bar-msgs) .mark { width: 18px; height: 18px; }
  :global(.bar-msgs) .text { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  :global(.bar-msgs) .act { margin: 0; }
  :global(.bar-msgs) .act :global(button) { height: 28px; }
  :global(.bar-msgs) .dismiss { margin: 0; }
  /* The notice is the long one: it gives way first. */
  :global(.bar-msgs) .notice { flex-shrink: 4; min-width: 112px; }
  :global(.bar-msgs) .notice:has(.act) { min-width: 190px; }
  :global(.bar-msgs) .notice:has(.act) .mark { display: none; }
  /* The conflict's button says enough there; the sentence stays for the tooltip and screen readers. */
  :global(.bar-msgs) .conflict { flex: none; padding: 0; border: 0; background: none; }
  :global(.bar-msgs) .conflict .mark { display: none; }
  :global(.bar-msgs) .conflict .text { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  :global(.bar-msgs) .conflict :global(button) { border-color: var(--warn); background: var(--warn-bg); color: var(--warn-fg); font-weight: 600; }
</style>
