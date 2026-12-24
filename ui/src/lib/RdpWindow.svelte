<script lang="ts">
  import { untrack } from 'svelte';
  import { api } from './api';
  import RdpView from './RdpView.svelte';
  import { fileState } from './fileState.svelte';
  import { fullScreen } from './fullscreen';
  import { t } from './i18n';

  /** The page of a desktop's own window: that one session, nothing else of the program. */
  let { id }: { id: number } = $props();

  let full = $state(false);
  $effect(() => {
    if (full) return untrack(() => fullScreen(() => (full = false), (why) => (fileState.notice = why)));
  });

  // As in the main window: use of the desktop counts against the auto-lock.
  let lastPing = 0;
  function activity() {
    const now = Date.now();
    if (now - lastPing > 20_000) {
      lastPing = now;
      api.activity().catch(() => {});
    }
  }
</script>

<svelte:window ondragover={(e) => e.preventDefault()} ondrop={(e) => e.preventDefault()}
  onkeydowncapture={activity} onpointerdowncapture={activity} onwheelcapture={activity} />

<div class="window">
  <div class="desk">
    <RdpView popped={id} host="" active {full} onfull={(on) => (full = on)} onstatus={() => {}} onopened={() => {}}
      ongiveup={() => api.rdpWindowClose(id)} />
  </div>
  {#if fileState.notice}
    <div class="notice" role="status">
      <span title={fileState.notice}>{fileState.notice}</span>
      <button type="button" aria-label={t('main.dismiss')} onclick={() => (fileState.notice = '')}>×</button>
    </div>
  {/if}
</div>

<style>
  .window { position: fixed; inset: 0; display: flex; flex-direction: column; }
  .desk { position: relative; flex: 1; min-height: 0; }
  .notice {
    flex: none; display: flex; align-items: center; gap: var(--space-2); padding: var(--space-1) var(--space-3);
    font-size: var(--text-sm); color: var(--fg-muted); background: var(--surface); border-top: 1px solid var(--line);
  }
  .notice span { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .notice button { width: 24px; height: 24px; padding: 0; border: 0; background: none; color: inherit; }
</style>
