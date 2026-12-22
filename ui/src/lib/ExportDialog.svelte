<script lang="ts">
  import { fromAction } from 'svelte/attachments';
  import { onMount, tick } from 'svelte';
  import { api, type ExportPick, type TreeNode } from './api';
  import Icon from './Icon.svelte';
  import PasswordWindow from './PasswordWindow.svelte';
  import { pickOnly, pickedIds, selectAll, state as pickState, toggleRow, treeRows } from './importSelect';
  import { t } from './i18n';
  import { collectPrefs } from './prefs';

  /** An export file: which hosts and which parts go into it, then the passwords.
   *  `only`: from the tree's menu, that host or folder and no settings unless ticked. */
  let { onclose, ondone, only }: { onclose: () => void; ondone: () => void; only?: string } = $props();

  /** `null` until the tree is read: an export before that would silently leave the hosts out. */
  let rows = $state.raw<ReturnType<typeof treeRows<TreeNode>> | null>(null);
  let loadError = $state('');
  let picked = $state.raw<Set<number>>(new Set());
  const PARTS = ['passwords', 'defaults', 'keymaps', 'snippets', 'program'] as const;
  let parts = $state({ passwords: true, defaults: true, keymaps: true, snippets: true, program: true });

  onMount(async () => {
    if (only) parts.defaults = parts.keymaps = parts.snippets = parts.program = false;
    try {
      const tree = treeRows(await api.tree());
      picked = only ? pickOnly(tree, only) : selectAll(tree);
      rows = tree;
      if (only) {
        await tick();
        document.querySelector('.tree label:not(.all) input:checked')?.scrollIntoView({ block: 'nearest' });
      }
    } catch (e) {
      loadError = String(e);
    }
  });

  // Passwords alone are nothing to export.
  const empty = $derived(!picked.size && !parts.defaults && !parts.keymaps && !parts.snippets && !parts.program);
  const all = $derived(rows ? pickState(rows, picked) : false);
  /** Half-picked folder: the box shows a dash. */
  function dash(node: HTMLInputElement, v: boolean | null) {
    node.indeterminate = v === null;
    return { update: (n: boolean | null) => { node.indeterminate = n === null; } };
  }

  async function run([current, password]: string[]) {
    const pick: ExportPick = { nodes: pickedIds(rows!, picked), ...parts };
    // Cancelled in the file picker: the window just closes.
    if (await api.exportSave(current, password, parts.program ? collectPrefs() : {}, pick)) ondone();
  }
</script>

{#if rows || loadError}
  <PasswordWindow title={t('settings.file.exportTitle')} ok={t('settings.file.export')} {run} newPassword newLabel={t('host.import.filePassword')} {onclose}
    blocked={!rows || empty} fields={[{ label: t('settings.file.password'), autocomplete: 'current-password' }]}>
    {#if loadError}<p class="error" role="alert">{loadError}</p>{/if}
    {#if rows?.length}
      <div class="tree" role="group" aria-label={t('settings.file.hosts')}>
        <label class="chk all"><input type="checkbox" {@attach fromAction(dash, () => all)} checked={all === true}
          onchange={(e) => (picked = e.currentTarget.checked ? selectAll(rows!) : new Set())} />{t('host.import.all')}</label>
        {#each rows as r, i (r.node.id)}
          {const st = $derived(pickState(rows, picked, i))}
          <label class="chk" style:padding-left="{12 + r.depth * 16}px">
            <input type="checkbox" {@attach fromAction(dash, () => st)} checked={st === true} onchange={() => (picked = toggleRow(rows!, picked, i))} />
            <Icon name={r.dir ? 'folder' : r.node.protocol === 'rdp' ? 'monitor' : 'terminal'} size={14} />
            <bdi>{r.node.name}</bdi>
          </label>
        {/each}
      </div>
    {/if}
    <div class="parts">
      {#each PARTS as p (p)}
        <label class="chk"><input type="checkbox" bind:checked={parts[p]} />{t(`settings.file.pick.${p}`)}</label>
      {/each}
    </div>
  </PasswordWindow>
{/if}

<style>
  .tree { max-height: min(240px, 32vh); min-height: 96px; overflow: auto; border: 1px solid var(--line); border-radius: var(--radius-lg); }
  .chk { display: flex; align-items: center; gap: var(--space-2); min-height: var(--control-h); padding: 0 var(--space-3); font-weight: 400; }
  .chk input { height: 16px; width: 16px; margin: 0; flex: none; accent-color: var(--accent); }
  .chk bdi { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .all { position: sticky; top: 0; background: var(--surface); border-bottom: 1px solid var(--line); font-weight: 500; }
  .parts { display: flex; flex-wrap: wrap; column-gap: var(--space-4); margin-bottom: var(--space-2); }
  .parts .chk { padding: 0; }
  p { margin: 0; }
</style>
