<script lang="ts">
  import { api, when, type BackupView } from './api';
  import { changeLine, hostName } from './conflictLines';
  import { oneSide } from './conflictPicks';
  import PasswordField from './PasswordField.svelte';
  import PasswordWindow from './PasswordWindow.svelte';
  import { t } from './i18n';

  /** The earlier versions of the hosts file, as a line back in time from the current one. */
  let { backups, disabled, reload, onrestored, onmoved }: {
    /** Newest first; `null` until read. */
    backups: BackupView[] | null;
    disabled: boolean;
    /** Reads the list again; `null`: it could not be read. */
    reload: () => Promise<BackupView[] | null>;
    onrestored: () => void;
    /** The hosts file or its copies are no longer what was shown: the tree is out of date. */
    onmoved: () => void;
  } = $props();

  let restoring = $state<BackupView | null>(null);
  let password = $state('');

  /** The copy asked about is no longer there: only Cancel is left. */
  let moved = $state(false);

  // `which` is a position, not a name: after any save it holds another copy. `seen` tells.
  async function changed(b: BackupView) {
    const fresh = await reload();
    return fresh !== null && !fresh.some((x) => x.which === b.which && x.seen === b.seen);
  }

  function ask(b: BackupView) {
    moved = false;
    restoring = b;
    reload();
  }

  async function restore() {
    const b = restoring!;
    try {
      if (!(await changed(b))) {
        try {
          return await api.restoreBackup(password, b.which, b.seen!);
        } catch (e) {
          // A wrong password and the like are shown as they are.
          if (!(await changed(b))) throw e;
        }
      }
      moved = true;
      onmoved();
      throw t('settings.backups.moved');
    } finally {
      password = '';
    }
  }

  const groups = (b: BackupView) => ([
    { kind: 'returns', count: 'settings.backups.returns', title: 'settings.backups.returnsTitle', names: b.returns },
    { kind: 'disappears', count: 'settings.backups.disappears', title: 'settings.backups.disappearsTitle', names: b.disappears },
    { kind: 'changes', count: 'settings.backups.changes', title: 'settings.backups.changesTitle', names: b.changes },
  ] as const).filter((g) => g.names.length);
</script>

<section class="set">
  <h3>{t('settings.backups.title')}</h3>
  {#if backups && !backups.length}
    <p class="none">{t('settings.backups.none')}</p>
  {:else if backups}
    <ol class="line">
      <li class="now">{t('settings.backups.current')}</li>
      {#each backups as b (b.which)}
        <li class={{ broken: b.hosts === null }}>
          <div class="text">
            <span class="date">{when(b.savedAt)}</span>
            {#if b.hosts === null}
              <span class="meta">{t('settings.backups.unreadable')}</span>
            {:else}
              <span class="meta"><bdi>{b.savedBy || t('vault.conflict.unknownPc')}</bdi><span>{t('vault.conflict.hosts', { n: b.hosts })}</span></span>
              {#if groups(b).length || b.rest.length}
                <details>
                  <summary>{#each groups(b) as g (g.kind)}<span class={g.kind}>{t(g.count, { n: g.names.length })}</span>{/each}{#if b.rest.length}<span>{t('vault.conflict.rest')}</span>{/if}</summary>
                  {#each groups(b) as g (g.kind)}
                    <h4>{t(g.title)}</h4>
                    <ul>{#each g.names as name, i (i)}<li><bdi>{name}</bdi></li>{/each}</ul>
                  {/each}
                  {#if b.rest.length}
                    <h4>{t('vault.conflict.rest')}</h4>
                    <p>{b.rest.join(', ')}</p>
                    <ul>{#each b.restChanges as c, i (i)}<li><bdi>{changeLine(c, null, ' ')}</bdi></li>{/each}</ul>
                    {#each b.folders as f (f.id)}
                      <h4><bdi>{hostName(f)}</bdi></h4>
                      <ul>{#each f.changes as c, i (i)}<li><bdi>{changeLine(c, oneSide(f), ' ')}</bdi></li>{/each}</ul>
                    {/each}
                    {#if b.more}<p>{t('vault.conflict.more')}</p>{/if}
                  {/if}
                </details>
              {/if}
            {/if}
          </div>
          {#if b.seen !== null}
            <button type="button" {disabled} aria-label={t('settings.backups.restoreFrom', { date: when(b.savedAt) })}
              onclick={() => ask(b)}>{t('settings.backups.restore')}</button>
          {/if}
        </li>
      {/each}
    </ol>
  {/if}
</section>

{#if restoring}
  <PasswordWindow title={t('settings.backups.ask', { date: when(restoring.savedAt) })} ok={t('settings.backups.restore')} fields={[]} run={restore} blocked={moved}
    onclose={(done) => { restoring = null; password = ''; if (done) onrestored(); }}>
    <PasswordField id="backup-pw" label={t('settings.file.password')} autocomplete="current-password" bind:value={password} />
  </PasswordWindow>
{/if}

<style>
  .none { margin: 0; padding: var(--space-3) var(--space-4); color: var(--fg-muted); }
  .line { list-style: none; margin: 0; padding: var(--space-2) var(--space-4); }
  /* The rail and its nodes: each entry draws its own piece, so the line ends at the oldest copy. */
  .line > li { position: relative; display: flex; flex-wrap: wrap; align-items: flex-start; gap: var(--space-2) var(--space-3); padding: var(--space-2) 0 var(--space-2) var(--space-5); }
  .line > li::before { content: ''; position: absolute; left: 4px; top: 0; bottom: 0; width: 2px; background: var(--line); }
  .line > li:first-child::before { top: 18px; }
  .line > li:last-child::before { bottom: auto; height: 18px; }
  .line > li::after { content: ''; position: absolute; left: 0; top: 13px; box-sizing: border-box; width: 10px; height: 10px; border: 2px solid var(--fg-muted); border-radius: 50%; background: var(--surface); }
  .line > li.now { color: var(--fg-muted); }
  .line > li.now::after { border-color: var(--accent); background: var(--accent); }
  .line > li.broken::after { border-style: dotted; }
  .text { flex: 1 1 220px; min-width: 0; display: grid; gap: 2px; }
  .date { font-size: var(--text-lg); font-weight: 600; font-variant-numeric: tabular-nums; }
  .broken .date { color: var(--fg-muted); }
  .meta { display: flex; flex-wrap: wrap; column-gap: var(--space-3); color: var(--fg-muted); font-size: var(--text-sm); overflow-wrap: anywhere; }
  details { font-size: var(--text-sm); }
  summary { display: flex; flex-wrap: wrap; align-items: center; column-gap: var(--space-3); min-height: 28px; width: fit-content; max-width: 100%; cursor: pointer; list-style: none; font-weight: 500; }
  summary::-webkit-details-marker { display: none; }
  summary::before { content: '›'; margin-right: calc(-1 * var(--space-1)); color: var(--fg-muted); transition: transform var(--dur-fast) var(--ease); }
  details[open] > summary::before { transform: rotate(90deg); }
  .disappears { color: var(--danger); }
  h4 { margin: var(--space-1) 0 0; font-size: var(--text-sm); font-weight: 500; color: var(--fg-muted); }
  details p { margin: 0; overflow-wrap: anywhere; }
  details ul { list-style: none; margin: 0; padding: 0; overflow-wrap: anywhere; }
</style>
