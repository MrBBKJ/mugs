<!-- SSH port forwarding as a list, like PuTTY's Tunnels page: the rules, then one row to add
     another (direction, where it listens, where it leads). The value stays the text the hosts
     file keeps, one `-L`/`-R` rule per line. -->
<script lang="ts">
  import Icon from './Icon.svelte';
  import { t } from './i18n';
  import { formatForwards, listenPort, MAX_FORWARDS, parseForwards, validDest, validSource } from './forwards';

  let { value = $bindable('') }: { value: string } = $props();

  const rules = $derived(parseForwards(value));
  let remote = $state(false);
  let src = $state('');
  let dest = $state('');
  let error = $state('');
  let srcEl: HTMLInputElement;
  let destEl: HTMLInputElement;
  const full = $derived(rules.length >= MAX_FORWARDS);

  function add() {
    const s = src.trim();
    const d = dest.trim();
    if (!validSource(s)) {
      error = t('host.forwards.badSource');
      srcEl.focus();
    } else if (!validDest(d)) {
      error = t('host.forwards.badDest');
      destEl.focus();
    } else if (rules.some((r) => !r.raw && r.remote === remote && listenPort(r.src) === listenPort(s))) {
      error = t('host.forwards.twin', { v: listenPort(s) });
      srcEl.focus();
    } else {
      value = formatForwards([...rules, { remote, src: s, dest: d }]);
      src = '';
      dest = '';
      error = '';
      srcEl.focus();
    }
  }

  /** Before the form saves: a rule typed but not added is added (`false`: it is not valid). */
  export function flush(): boolean {
    if (!src.trim() && !dest.trim()) return true;
    if (full) {
      // Not dropped without a word: the user typed it to have it.
      error = t('host.forwards.full', { n: MAX_FORWARDS });
      srcEl.focus();
      return false;
    }
    add();
    return !error;
  }

  function remove(i: number) {
    value = formatForwards(rules.filter((_, j) => j !== i));
  }

  // Enter adds the rule instead of saving the whole form.
  function enter(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      if (!full) add();
    }
  }

  const kind = (r: boolean) => t(r ? 'host.forwards.remote' : 'host.forwards.local');
</script>

<div class="fwd">
  <ul class="list" aria-label={t('host.forwards')}>
    {#each rules as r, i (i)}
      {#if r.raw}
        <li class="raw">
          <span class="kind" title={t('host.forwards.unknown')}>?</span>
          <span class="mono dest wide">{r.raw}</span>
          <button type="button" class="icon" onclick={() => remove(i)} aria-label={t('host.forwards.remove', { v: r.raw })}>
            <Icon name="x" size={16} />
          </button>
        </li>
        <li class="empty warn">{t('host.forwards.unknown')}</li>
      {:else}
      <li>
        <span class="kind" title={kind(r.remote)}>{r.remote ? 'R' : 'L'}<span class="sr">{kind(r.remote)}</span></span>
        <span class="mono">{r.src}</span>
        <Icon name="arrowRight" size={14} />
        <span class="mono dest">{r.dest}</span>
        <button type="button" class="icon" onclick={() => remove(i)} aria-label={t('host.forwards.remove', { v: `${r.src} → ${r.dest}` })}>
          <Icon name="x" size={16} />
        </button>
      </li>
      {/if}
    {:else}
      <li class="empty">{t('host.forwards.none')}</li>
    {/each}
  </ul>

  <div class="add">
    <div class="field">
      <span id="fwd-dir">{t('host.forwards.direction')}</span>
      <div class="seg" role="radiogroup" aria-labelledby="fwd-dir">
        <label class={{ on: !remote }}><input type="radio" name="fwd-dir" bind:group={remote} value={false} />{t('host.forwards.local')}</label>
        <label class={{ on: remote }}><input type="radio" name="fwd-dir" bind:group={remote} value={true} />{t('host.forwards.remote')}</label>
      </div>
    </div>
    <label class="field">
      <span>{t(remote ? 'host.forwards.srcRemote' : 'host.forwards.srcLocal')}</span>
      <input id="f-forwards" class="mono" bind:this={srcEl} bind:value={src} onkeydown={enter} placeholder="8080"
        spellcheck="false" autocomplete="off" maxlength="64" aria-invalid={error === t('host.forwards.badSource')} />
    </label>
    <label class="field">
      <span>{t(remote ? 'host.forwards.destRemote' : 'host.forwards.destLocal')}</span>
      <input class="mono" bind:this={destEl} bind:value={dest} onkeydown={enter} placeholder="localhost:80"
        spellcheck="false" autocomplete="off" maxlength="300" aria-invalid={error === t('host.forwards.badDest')} />
    </label>
    <button type="button" onclick={add} disabled={full}><Icon name="plus" size={16} />{t('host.forwards.add')}</button>
  </div>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <p class="hint">{t(full ? 'host.forwards.full' : remote ? 'host.forwards.hintRemote' : 'host.forwards.hintLocal', { n: MAX_FORWARDS })}</p>
</div>

<style>
  .fwd { display: grid; gap: var(--space-3); }
  .list { list-style: none; margin: 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius); }
  .list li {
    display: grid; grid-template-columns: 24px minmax(0, max-content) 14px minmax(0, 1fr) 30px; align-items: center;
    gap: var(--space-2); min-height: 36px; padding: 0 var(--space-1) 0 var(--space-3); color: var(--fg-muted);
  }
  .list li + li { border-top: 1px solid var(--border); }
  .list .mono { color: var(--fg); font-family: var(--font-mono); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .list li.empty { display: block; padding: var(--space-2) var(--space-3); }
  .list li.raw { grid-template-columns: 24px minmax(0, 1fr) 30px; }
  .list li.raw .kind { border-color: var(--warn); color: var(--warn-fg, var(--fg)); }
  .list li.warn { border-top: 0; padding-top: 0; color: var(--warn-fg, var(--fg-muted)); font-size: var(--text-sm); }
  .kind {
    display: grid; place-items: center; height: 20px; border: 1px solid var(--border); border-radius: 4px;
    font: 500 11px/1 var(--font-mono); color: var(--fg-muted);
  }
  .add { display: grid; grid-template-columns: auto minmax(5em, 10em) minmax(0, 1fr) auto; gap: var(--space-3); align-items: end; }
  .field { display: grid; gap: var(--space-1); min-width: 0; font-size: var(--text-sm); color: var(--fg-muted); }
  .field input { min-width: 0; font-family: var(--font-mono); }
  .add > button { display: inline-flex; align-items: center; gap: var(--space-2); }
  .seg { display: inline-flex; border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  .seg label {
    position: relative; display: grid; place-items: center; height: calc(var(--control-h) - 2px); padding: 0 var(--space-3);
    cursor: pointer; color: var(--fg-muted); transition: background-color var(--dur-fast) var(--ease), color var(--dur-fast) var(--ease);
  }
  .seg label + label { border-left: 1px solid var(--border); }
  .seg label:not(.on):hover { background: var(--muted); color: var(--fg); }
  .seg label.on { background: var(--selection); box-shadow: inset 0 -2px 0 var(--accent); color: var(--fg); font-weight: 500; }
  .seg input { position: absolute; opacity: 0; inset: 0; margin: 0; cursor: pointer; }
  .seg label:has(input:focus-visible) { outline: 2px solid var(--ring); outline-offset: -2px; }
  .hint { margin: 0; font-size: var(--text-sm); color: var(--fg-muted); }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  @media (max-width: 640px) {
    .add { grid-template-columns: 1fr 1fr; }
    .add > .field:first-child, .add > button { grid-column: 1 / -1; }
  }
</style>
