<script lang="ts">
  import { onMount } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { api, TEMPLATES, type Action, type Binding, type KeyMapDef, type Keymaps, type Template } from './api';
  import { bytesPreview, formatSend, keyLabel as vtLabel, parseSend, VT_KEY_GROUPS, vtKeyGroup, vtKeyLabel } from './vt';
  import { comboOf, MAC } from './combo';
  import { actionLabel as shortcutLabel, EVERYWHERE, shortcuts } from './shortcuts.svelte';
  import { changeCount, effective, KIND_LABELS, noLayer, same, type Layer } from './keymapView';
  import Icon from './Icon.svelte';
  import { drawer } from './motion';
  import KeyboardView, { type CapInfo } from './KeyboardView.svelte';
  import { extent, MODIFIER_CAPS, PC, vtKeyboard, type Cap } from './keyboards';
  import { t } from './i18n';

  let { onchanged, dirty = $bindable(false) }: {
    /** A map was saved or deleted (hosts may use it). */
    onchanged: () => void;
    /** Unsaved changes in the map shown (the settings window asks before closing). */
    dirty?: boolean;
  } = $props();

  type Draft = Omit<KeyMapDef, 'id'> & { id: string | null; buttons: NonNullable<KeyMapDef['buttons']>; rdp: NonNullable<KeyMapDef['rdp']> };

  let data = $state<Keymaps | null>(null);
  let draft = $state<Draft | null>(null);
  let selected = $state<string | null>(null);
  let error = $state('');
  let busy = $state(false);
  let confirmDelete = $state(false);
  /**
   * What the user typed in a send field, by its action object: the field shows this, not
   * the text re-formatted, so typing `^` then `C` gives ^C (0x03) and not a literal caret.
   */
  const raw = new WeakMap<object, string>();
  /** Escape errors of send fields, by action object. */
  const sendErrors = new SvelteMap<object, string>();
  /** Waiting for a key press: for a new binding, to pick a key on the picture, or for an RDP remap side. */
  let capture = $state<null | { kind: 'binding' } | { kind: 'select' } | { kind: 'rdp'; index: number; side: 'from' | 'to' }>(null);
  /** The keyboard pictures open in their own window over Settings (Settings is too small for both). */
  let kbdDialog = $state<HTMLDialogElement>();
  /** Modifier layer shown on the PC keyboard. */
  let layer = $state<Layer>({ ctrl: false, alt: false, shift: false, meta: false });
  /** PC key picked on the picture. */
  let pcSel = $state<string | null>(null);
  /** The terminal keyboard shows the server-programmed (UDK) F6–F20. */
  let udkLayer = $state(false);
  const ACTIONS = KIND_LABELS;
  /** Editor tab of the map shown. */
  let tab = $state<'keys' | 'buttons' | 'rdp'>('keys');
  /** Bindings the map takes from its template: folded by default (about 60 rows). */
  let showInherited = $state(false);
  const TABS = [['keys', 'settings.km.tab.keys'], ['buttons', 'settings.km.tab.buttons'], ['rdp', 'settings.km.tab.rdp']] as const;
  // On a Mac the keys are Control, Option and Command (Meta), written as on its keyboard.
  const LAYERS = MAC
    ? ([['shift', '⇧ Shift'], ['ctrl', '⌃ Control'], ['alt', '⌥ Option'], ['meta', '⌘ Command']] as const)
    : ([['shift', 'Shift'], ['ctrl', 'Ctrl'], ['alt', 'Alt'], ['meta', 'Win']] as const);
  const keyLabel = (b: Pick<Binding, 'key' | 'ctrl' | 'alt' | 'shift' | 'meta'>) => vtLabel(b, MAC);
  const clearLayer = () => (layer = { ctrl: false, alt: false, shift: false, meta: false });

  let kbdWidth = $state(800);
  /** Height of the keyboard window's body, of its layer row and of the picked-key panel. */
  let bodyH = $state(600);
  let chipsH = $state(32);
  let pickedH = $state(56);
  let bodyW = $state(1200);
  /** A wide window: the picked-key panel stands at the right, so the keyboards get the full height. */
  const side = $derived(bodyW >= 1000);
  /** Both keyboards (terminal above, PC below) share one key unit, as large as fits the window
   *  (22–48 px); a smaller window scrolls the body (and the pictures sideways in their box), with
   *  the picked-key panel kept at its bottom (or at the right, see `side`). */
  const UNITS = Math.max(extent(PC).w, extent(vtKeyboard(false)).w);
  const HUNITS = extent(PC).h + extent(vtKeyboard(false)).h;
  // Around the pictures: box padding 2×16, legend ~26, the VT header, gaps and line ~53; the body
  // padding 2×16 and the gap under the layer row 16 (with the panel below: its height and two gaps more).
  const uHigh = $derived(Math.floor((bodyH - chipsH - (side ? 0 : pickedH + 32) - 32 - 26 - 53 - 32 - 16) / HUNITS));
  const u = $derived(Math.max(22, Math.min(48, Math.floor((kbdWidth - 36) / UNITS), uHigh)));


  onMount(load);

  async function load(select?: string | null) {
    try {
      data = await api.keymaps();
      const id = select !== undefined ? select : selected;
      const m = data.maps.find((m) => m.id === id) ?? data.maps[0];
      pick(m ?? null);
    } catch (e) {
      error = String(e);
    }
  }

  function pick(m: KeyMapDef | null) {
    selected = m?.id ?? null;
    draft = m ? $state.snapshot({ ...m, buttons: m.buttons ?? [], rdp: m.rdp ?? [] }) : null;
    dirty = false;
    confirmDelete = false;
    sendErrors.clear();
    error = '';
  }

  function select(m: KeyMapDef) {
    if (dirty) {
      error = t('settings.km.saveFirst');
      return;
    }
    tab = 'keys';
    pick(m);
  }

  function newMap(template: Template = 'vt220', from?: KeyMapDef) {
    if (dirty) {
      error = t('settings.km.saveFirst');
      return;
    }
    selected = null;
    tab = 'keys';
    draft = from
      ? { ...$state.snapshot(from), id: null, name: t('settings.km.copyName', { name: from.name }), buttons: from.buttons ?? [], rdp: from.rdp ?? [] }
      : { id: null, name: t('settings.km.newMap'), template, bindings: [], buttons: [], rdp: [] };
    dirty = true;
    sendErrors.clear();
    error = '';
  }

  const touch = () => (dirty = true);

  const templateRows = $derived(
    data && draft ? (data.templates.find((t) => t.template === draft!.template)?.bindings ?? []) : [],
  );
  /** Template bindings no own binding replaces. */
  const inherited = $derived(draft ? templateRows.filter((x) => !draft!.bindings.some((o) => same(o, x))) : []);

  function actionLabel(a: Action): string {
    if (a.kind === 'terminal') return vtKeyLabel(a.key);
    if (a.kind === 'send') return t('settings.km.sendText', { text: formatSend(a.text) });
    return ACTIONS[a.kind];
  }

  function override(b: Binding) {
    draft!.bindings.push($state.snapshot(b));
    touch();
  }

  // ---- keyboard picture ----

  /** The PC key `code` in the layer shown, as a binding to compare with. */
  const probe = (code: string): Binding => ({ key: code, ...layer, action: { kind: 'nothing' } });
  const ownFor = (code: string) => effective(draft?.bindings ?? [], [], code, layer).own;
  const templateFor = (code: string) => effective([], templateRows, code, layer).template;

  /** Short form of a function, for a key cap. */
  function shortAction(a: Action): string {
    if (a.kind === 'terminal') return vtKeyLabel(a.key).replace(/ \(.*\)$/, '');
    if (a.kind === 'send') return formatSend(a.text) || t('settings.km.empty');
    return a.kind === 'nothing' ? t('settings.km.off') : ACTIONS[a.kind];
  }

  function pcInfo(c: Cap): CapInfo {
    if (MODIFIER_CAPS[c.id]) return { title: t('settings.km.showLayer', { key: c.label }) };
    const own = ownFor(c.id);
    if (own) return { kind: 'own', sub: shortAction(own.action) };
    const tpl = templateFor(c.id);
    if (tpl) return { kind: 'template', sub: shortAction(tpl.action) };
    return { kind: 'none' };
  }

  const pressed = $derived(
    new Set(Object.entries(MODIFIER_CAPS).filter(([, m]) => layer[m]).map(([id]) => id)),
  );

  function pickPc(id: string) {
    const m = MODIFIER_CAPS[id];
    if (m) layer[m] = !layer[m];
    else pcSel = id;
  }

  /** The selected PC key's function, when it is a terminal key: lit on the terminal keyboard. */
  const litVt = $derived.by(() => {
    if (!pcSel) return null;
    const a = (ownFor(pcSel) ?? templateFor(pcSel))?.action;
    // F15 and F16 are drawn as Help and Do.
    return a?.kind === 'terminal' ? ({ f15: 'help', f16: 'do' }[a.key] ?? a.key) : null;
  });

  function vtInfo(c: Cap): CapInfo {
    return c.id === litVt ? { kind: 'own', title: t('settings.km.litVt', { key: c.label }) } : {};
  }

  /** Gives PC key `code` (in the layer shown) this function: changes its own binding or adds one. */
  function assign(code: string, action: Action) {
    if (!draft || MODIFIER_CAPS[code]) return;
    const own = ownFor(code);
    if (own) {
      sendErrors.delete(own.action);
      own.action = action;
    } else {
      const b: Binding = { key: code, action };
      for (const m of ['ctrl', 'alt', 'shift', 'meta'] as const) if (layer[m]) b[m] = true;
      draft.bindings.push(b);
    }
    pcSel = code;
    error = '';
    touch();
  }

  function pickVt(id: string) {
    if (!pcSel) {
      error = t('settings.km.pickPcFirst');
      return;
    }
    assign(pcSel, { kind: 'terminal', key: id });
  }

  function unbind(code: string) {
    const i = draft!.bindings.findIndex((b) => same(b, probe(code)));
    if (i >= 0) removeRow(draft!.bindings, i);
  }

  function setKind(a: { action: Action }, kind: Action['kind']) {
    sendErrors.delete(a.action);
    a.action = kind === 'terminal' ? { kind, key: 'pf1' } : kind === 'send' ? { kind, text: '' } : { kind };
    touch();
  }

  function setSend(a: { action: Action }, src: string) {
    raw.set(a.action, src);
    try {
      const text = parseSend(src);
      if (a.action.kind === 'send') a.action.text = text;
      sendErrors.delete(a.action);
    } catch (e) {
      sendErrors.set(a.action, String(e));
    }
    touch();
  }

  const sendSource = (a: Action) => raw.get(a) ?? (a.kind === 'send' ? formatSend(a.text) : '');

  function removeRow(list: { action: Action }[], i: number) {
    sendErrors.delete(list[i].action);
    list.splice(i, 1);
    touch();
  }

  function onCaptureKey(e: KeyboardEvent) {
    if (!capture || e.repeat) return;
    if (['Control', 'Alt', 'Shift', 'Meta', 'AltGraph'].includes(e.key) && capture.kind !== 'rdp') return;
    e.preventDefault();
    e.stopPropagation();
    if (e.code === 'Escape' && !e.ctrlKey && !e.altKey && !e.shiftKey && capture.kind !== 'rdp') {
      capture = null;
      return;
    }
    if (capture.kind === 'select') {
      layer = { ctrl: e.ctrlKey, alt: e.altKey, shift: e.shiftKey, meta: e.metaKey };
      pcSel = PC.some((c) => c.id === e.code) ? e.code : null;
      if (!pcSel) error = t('settings.km.notPictured', { code: e.code });
    } else if (capture.kind === 'binding') {
      const b: Binding = { key: e.code, action: { kind: 'send', text: '' } };
      if (e.ctrlKey) b.ctrl = true;
      if (e.altKey) b.alt = true;
      if (e.shiftKey) b.shift = true;
      if (e.metaKey) b.meta = true;
      const own = draft!.bindings.findIndex((o) => same(o, b));
      if (own >= 0) {
        error = t('settings.km.taken', { key: keyLabel(b) });
      } else {
        const tpl = templateRows.find((x) => same(x, b));
        draft!.bindings.push(tpl ? $state.snapshot(tpl) : b);
        touch();
        // "Find" and the shortcuts that work in a session too come before the key map.
        const first = shortcuts.usedBy(comboOf(e) ?? '');
        if (first && (first === 'find' || EVERYWHERE.has(first))) error = t('settings.km.shadowed', { key: keyLabel(b), action: shortcutLabel(first) });
      }
    } else {
      draft!.rdp[capture.index][capture.side] = e.code;
      touch();
    }
    capture = null;
  }

  /** Just saved: the save button pulses once (app.css). */
  let savedPulse = $state(false);
  async function save() {
    if (!draft) return;
    if (sendErrors.size) {
      error = t('settings.km.badSend');
      return;
    }
    busy = true;
    error = '';
    try {
      const id = await api.keymapSave(draft);
      onchanged();
      await load(id);
      savedPulse = true;
      setTimeout(() => (savedPulse = false), 800);
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function remove() {
    if (!draft?.id) return;
    if (!confirmDelete) {
      confirmDelete = true;
      return;
    }
    try {
      await api.keymapDelete(draft.id);
      onchanged();
      dirty = false;
      await load(null);
    } catch (e) {
      error = String(e);
    }
  }
</script>

<svelte:window onkeydowncapture={onCaptureKey} />

{#snippet actionEditor(h: { action: Action }, name: string)}
  <span class="action">
    <select aria-label={t('settings.km.kindFor', { name })} value={h.action.kind}
      onchange={(e) => setKind(h, e.currentTarget.value as Action['kind'])}>
      {#each Object.entries(ACTIONS) as [k, label] (k)}<option value={k}>{label}</option>{/each}
    </select>
    {#if h.action.kind === 'terminal'}
      <select aria-label={t('settings.km.vtKeyFor', { name })} class="vtkey" bind:value={h.action.key} onchange={touch}>
        <!-- 73 keys: in groups, short names (the group says what UDK is). -->
        {#each VT_KEY_GROUPS as g (g)}
          {const keys = $derived((data?.vtKeys ?? []).filter((k) => vtKeyGroup(k) === g))}
          {#if keys.length}
            <optgroup label={t(`settings.km.group.${g}`)}>
              {#each keys as k (k)}<option value={k}>{g === 'udk' ? vtKeyLabel(k).replace(/ \(.*\)$/, '') : vtKeyLabel(k)}</option>{/each}
            </optgroup>
          {/if}
        {/each}
      </select>
    {:else if h.action.kind === 'send'}
      <input class="send" aria-label={t('settings.km.textFor', { name })} spellcheck="false" value={sendSource(h.action)}
        placeholder={t('settings.km.sendPh')} oninput={(e) => setSend(h, e.currentTarget.value)} />
      <span class={['bytes', { bad: sendErrors.has(h.action) }]}>{sendErrors.get(h.action) ?? bytesPreview(h.action.text)}</span>
    {/if}
  </span>
{/snippet}

<div class="wrap">
  <nav class="maps" aria-label={t('settings.km.maps')}>
    <span class="group-label">{t('settings.km.own')}</span>
    {#each data?.maps ?? [] as m (m.id)}
      <button type="button" class="map own" aria-current={draft?.id === m.id ? 'page' : undefined} onclick={() => select(m)}>
        <span class="name">{m.name}</span><small>{TEMPLATES[m.template]}{m.bindings.length ? ` · ${changeCount(m.bindings.length)}` : ''}</small>
      </button>
    {/each}
    {#if draft && !draft.id}
      <button type="button" class="map own" aria-current="page"><span class="name">{draft.name}</span><small>{t('settings.km.isNew', { template: TEMPLATES[draft.template] })}</small></button>
    {/if}
    <button type="button" class="newmap" onclick={() => newMap()}><Icon name="plus" />{t('settings.km.newMap')}</button>
    <div class="builtin" role="group" aria-labelledby="km-from-template">
      <span class="group-label" id="km-from-template">{t('settings.km.fromTemplate')}</span>
      {#each Object.entries(TEMPLATES) as [tm, label] (tm)}
        <button type="button" class="map" title={t('settings.km.fromTemplateOf', { template: label })} onclick={() => newMap(tm as Template)}>
          <span class="name">{tm === 'xterm' ? t('settings.km.templateStandard') : label}</span>
        </button>
      {/each}
    </div>
  </nav>

  <section class="main">
    {#if draft}
      <div class="head">
        <label class="field grow"><span class="label-sm">{t('settings.name')}</span>
          <input id="km-name" class="title" placeholder={t('settings.km.namePh')} bind:value={draft.name} oninput={touch} maxlength="64" required /></label>
        <label class="field"><span class="label-sm">{t('settings.km.template')}</span>
          <select id="km-template" bind:value={draft.template} onchange={touch}>
            {#each Object.entries(TEMPLATES) as [tm, label] (tm)}<option value={tm}>{label}</option>{/each}
          </select></label>
      </div>

      <div class="tabs" role="tablist" aria-label={t('settings.km.editor')}>
        {#each TABS as [id, label] (id)}
          <button type="button" role="tab" id="km-tab-{id}" aria-selected={tab === id} aria-controls="km-panel-{id}" tabindex={tab === id ? 0 : -1}
            onclick={() => (tab = id)}
            onkeydown={(e) => {
              const d = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
              if (!d) return;
              e.preventDefault();
              tab = TABS[(TABS.findIndex(([x]) => x === id) + d + TABS.length) % TABS.length][0];
              document.getElementById(`km-tab-${tab}`)?.focus();
            }}>{t(label)}</button>
        {/each}
      </div>

      {#if tab === 'keys'}
        <div role="tabpanel" id="km-panel-keys" aria-labelledby="km-tab-keys" class="pane">
          <div class="group-head">
            <span class="group-label">{t('settings.km.ownCount', { n: draft.bindings.length })}</span>
            <span class="spacer"></span>
            <button type="button" class="withicon" aria-haspopup="dialog" onclick={() => kbdDialog?.showModal()}><Icon name="keyboard" />{t('settings.km.keyboard')}</button>
            <button type="button" class={['withicon', { primary: capture?.kind === 'binding' }]} onclick={() => (capture = { kind: 'binding' })}>
              <Icon name="plus" />{t(capture?.kind === 'binding' ? 'settings.km.pressCancel' : 'settings.km.addBinding')}
            </button>
          </div>
          <div class="table" role="table" aria-label={t('settings.km.ownBindings')}>
            {#each draft.bindings as b, i (i)}
              {const fromTemplate = $derived(templateRows.some((x) => same(x, b)))}
              <div class="row" role="row">
                <span class="key" role="cell">{keyLabel(b)}</span>
                {@render actionEditor(b, keyLabel(b))}
                <span class="src" role="cell">{fromTemplate ? t('settings.km.changed') : ''}</span>
                <button type="button" class="quiet" aria-label="{t(fromTemplate ? 'settings.km.restoreTemplate' : 'settings.delete')}: {keyLabel(b)}" onclick={() => removeRow(draft!.bindings, i)}
                  title={t(fromTemplate ? 'settings.km.restoreTemplate' : 'settings.delete')}>
                  {t(fromTemplate ? 'settings.km.restore' : 'settings.delete')}</button>
              </div>
            {/each}
          </div>
          <div class="group-head">
            <button type="button" class="fold group-label" aria-expanded={showInherited} aria-controls={showInherited ? 'km-inherited' : undefined} onclick={() => (showInherited = !showInherited)}>
              <Icon name="chevronDown" />{t('settings.km.templateCount', { n: inherited.length })}</button>
          </div>
          {#if showInherited}
          <div class="table" role="table" id="km-inherited" aria-label={t('settings.km.templateBindings')} transition:drawer>
            {#each inherited as b (keyLabel(b))}
              <div class="row inherited" role="row">
                <span class="key" role="cell">{keyLabel(b)}</span>
                <span class="action" role="cell">{actionLabel(b.action)}</span>
                <button type="button" class="quiet" aria-label={t('settings.km.changeOf', { key: keyLabel(b) })} onclick={() => override(b)}>{t('settings.shortcuts.change')}</button>
              </div>
            {/each}
          </div>
          {/if}

          <dialog class="kbd" bind:this={kbdDialog} aria-labelledby="km-kbd-title"
            onclose={() => { if (capture?.kind === 'select') capture = null; }}>
            <header>
              <h2 id="km-kbd-title">{t('settings.km.kbdTitle', { name: draft.name })}</h2>
              <span class="spacer"></span>
              <button type="button" class={['withicon', { primary: capture?.kind === 'select' }]} onclick={() => (capture = { kind: 'select' })}>
                <Icon name="keyboard" />{t('settings.km.press')}</button>
              <button type="button" class="x" aria-label={t('settings.km.closeKbd')} title={t('settings.closeEsc')} onclick={() => kbdDialog?.close()}>×</button>
            </header>
            <div class={['kbd-body', { side }]} bind:clientHeight={bodyH} bind:clientWidth={bodyW}>
              <div class="kbd-main">
              <div class="chips" role="group" aria-label={t('settings.km.layer')} bind:clientHeight={chipsH}>
                <span class="label-sm">{t('settings.km.layer')}</span>
                <button type="button" class="chip" aria-pressed={noLayer(layer)} aria-label={t('settings.km.noModifier')} onclick={clearLayer}>{t('settings.km.none')}</button>
                {#each LAYERS as [m, label] (m)}
                  <button type="button" class="chip" aria-pressed={layer[m]} onclick={() => (layer[m] = !layer[m])}>{label}</button>
                {/each}
              </div>
              <div class="keyboards" bind:clientWidth={kbdWidth}>
                <div id="km-vt" class="vtbox">
                  <div class="kbd-head">
                    <span class="label-sm">{t('settings.km.vtHead')}</span>
                    <button type="button" class="small" aria-pressed={udkLayer} onclick={() => (udkLayer = !udkLayer)}
                      title={t('settings.km.udkHelp')}>UDK</button>
                  </div>
                  <KeyboardView name={t('settings.km.vtName')} caps={vtKeyboard(udkLayer)} {u} drag label={vtInfo} onpick={pickVt} />
                </div>
                <div class="pcbox">
                  <KeyboardView name={t('settings.km.pcName')} caps={PC} {u} selected={pcSel} {pressed} label={pcInfo} onpick={pickPc}
                    ondropkey={(id, k) => { if (data?.vtKeys.includes(k)) assign(id, { kind: 'terminal', key: k }); }} />
                </div>
                <span class="legend"><i class="own"></i>{t('settings.km.legendOwn')} <i class="template"></i>{t('settings.km.legendTemplate')}</span>
              </div>

              {#if error}<p class="error" role="alert">{error}</p>{/if}
              </div>
              <div class="picked" aria-live="polite" bind:clientHeight={pickedH}>
                {#if pcSel}
                  {const own = $derived(ownFor(pcSel))}
                  {const tpl = $derived(templateFor(pcSel))}
                  <strong class="key">{keyLabel(probe(pcSel))}</strong>
                  <span class="arrow"><Icon name="chevron" /></span>
                  {#if own}
                    {@render actionEditor(own, keyLabel(own))}
                    <span class="acts">
                      {#if own.action.kind !== 'nothing'}<button type="button" class="quiet" onclick={() => assign(pcSel!, { kind: 'nothing' })}>{t('settings.km.disable')}</button>{/if}
                      <button type="button" class="quiet" onclick={() => unbind(pcSel!)}>{t(tpl ? 'settings.km.restore' : 'settings.km.unbind')}</button>
                    </span>
                  {:else if tpl}
                    <span class="action">{actionLabel(tpl.action)}</span>
                    <span class="acts">
                      <button type="button" onclick={() => override(tpl)}>{t('settings.shortcuts.change')}</button>
                      {#if tpl.action.kind !== 'nothing'}<button type="button" class="quiet" onclick={() => { override(tpl); assign(pcSel!, { kind: 'nothing' }); }}>{t('settings.km.disable')}</button>{/if}
                    </span>
                  {:else}
                    <span class="action">
                      <select aria-label={t('settings.km.kindFor', { name: keyLabel(probe(pcSel)) })} value=""
                        onchange={(e) => { const k = e.currentTarget.value as Action['kind']; assign(pcSel!, k === 'terminal' ? { kind: k, key: 'pf1' } : k === 'send' ? { kind: k, text: '' } : { kind: k }); }}>
                        <option value="" disabled>{t('settings.km.unassigned')}</option>
                        {#each Object.entries(ACTIONS) as [k, label] (k)}<option value={k}>{label}</option>{/each}
                      </select>
                    </span>
                  {/if}
                {:else}
                  <span class="muted">{t('settings.km.noKey')}</span>
                {/if}
              </div>
            </div>
          </dialog>
        </div>
      {:else if tab === 'buttons'}
        <div role="tabpanel" id="km-panel-buttons" aria-labelledby="km-tab-buttons" class="pane">
          {#each draft.buttons as p, i (i)}
            <div class="row">
              <input class="label" aria-label={t('settings.km.buttonLabel')} bind:value={p.label} oninput={touch} maxlength="24" placeholder={t('settings.km.labelPh')} />
              {@render actionEditor(p, t('settings.km.buttonName', { label: p.label || i + 1 }))}
              <button type="button" class="quiet" aria-label={t('settings.km.deleteButton', { label: p.label || i + 1 })} onclick={() => removeRow(draft!.buttons, i)}>{t('settings.delete')}</button>
            </div>
          {/each}
          <div class="row-actions">
            <button type="button" class="withicon" onclick={() => { draft!.buttons.push({ label: '', action: { kind: 'send', text: '' } }); touch(); }}>
              <Icon name="plus" />{t('settings.km.addButton')}</button>
          </div>
        </div>
      {:else}
        <div role="tabpanel" id="km-panel-rdp" aria-labelledby="km-tab-rdp" class="pane">
          {#each draft.rdp as r, i (i)}
            <div class="row">
              <button type="button" onclick={() => (capture = { kind: 'rdp', index: i, side: 'from' })}>
                {capture?.kind === 'rdp' && capture.index === i && capture.side === 'from' ? t('settings.km.pressShort') : t('settings.km.from', { key: r.from || '?' })}</button>
              <span class="arrow"><Icon name="chevron" /></span>
              <button type="button" onclick={() => (capture = { kind: 'rdp', index: i, side: 'to' })}>
                {capture?.kind === 'rdp' && capture.index === i && capture.side === 'to' ? t('settings.km.pressShort') : t('settings.km.to', { key: r.to || '?' })}</button>
              <button type="button" class="quiet" aria-label={t('settings.km.deleteRemap', { from: r.from || '?', to: r.to || '?' })} onclick={() => { draft!.rdp.splice(i, 1); touch(); }}>{t('settings.delete')}</button>
            </div>
          {/each}
          <div class="row-actions">
            <button type="button" class="withicon" onclick={() => { draft!.rdp.push({ from: 'CapsLock', to: 'ControlLeft' }); touch(); }}>
              <Icon name="plus" />{t('settings.km.addRemap')}</button>
          </div>
        </div>
      {/if}
    {:else}
      <div class="empty">
        {#if data?.maps.length}
          <p class="muted">{t('settings.km.noMap')}</p>
        {:else}
          <h3>{t('settings.km.noMaps')}</h3>
          <p class="muted">{t('settings.km.noMaps.hint')}</p>
          <button type="button" class="primary" onclick={() => newMap()}><Icon name="plus" />{t('settings.km.newMap')}</button>
        {/if}
      </div>
    {/if}
  </section>

  {#if draft || error}
  <footer>
    {#if draft?.id}
      <button type="button" class="danger quiet" onclick={remove}>{t(confirmDelete ? 'settings.km.deleteSure' : 'settings.km.deleteMap')}</button>
      <button type="button" class="quiet" onclick={() => newMap(draft!.template, draft as KeyMapDef)}>{t('settings.km.duplicate')}</button>
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <span class="spacer"></span>
    {#if dirty}<button type="button" onclick={() => (draft?.id ? pick(data!.maps.find((m) => m.id === draft!.id)!) : pick(data?.maps[0] ?? null))}>{t('settings.km.discard')}</button>{/if}
    {#if draft}<button type="button" class={['primary', { saved: savedPulse }]} disabled={!dirty || busy} onclick={save}>{t('settings.save')}</button>{/if}
  </footer>
  {/if}
</div>

<style>
  .wrap {
    display: grid; grid-template-columns: 220px minmax(0, 1fr); grid-template-rows: minmax(0, 1fr) auto;
    height: 100%; min-height: 0;
  }
  .wrap :is(button, input, select) { height: 32px; }
  .maps { padding: var(--space-3); border-right: 1px solid var(--line); display: flex; flex-direction: column; gap: 2px; overflow: auto; }
  .group-label { font-size: var(--text-sm); font-weight: 500; color: var(--fg-muted); padding: var(--space-1) var(--space-3); }
  .group-head { display: flex; align-items: center; gap: var(--space-2); }
  .group-head .group-label { padding: 0; }
  .fold { display: inline-flex; align-items: center; gap: var(--space-1); border: 0; background: none; height: 32px; }
  .fold :global(svg) { transition: transform var(--dur-pop) var(--ease-move); }
  .fold[aria-expanded='false'] :global(svg) { transform: rotate(-90deg); }
  .builtin { display: flex; flex-direction: column; gap: 2px; margin-top: var(--space-3); padding-top: var(--space-3); border-top: 1px solid var(--line); }
  .map {
    height: 36px !important; display: flex; align-items: center; gap: var(--space-2); padding: 0 var(--space-3); border-color: transparent;
    background: none; color: var(--fg-muted); text-align: left; width: 100%;
  }
  .map .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .map small { font-weight: 400; font-size: var(--text-sm); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 100%; }
  .map.own { flex-direction: column; align-items: flex-start; justify-content: center; gap: 0; height: 48px !important; }
  .map.own .name { max-width: 100%; }
  .map[aria-current='page'] { background: var(--muted); color: var(--fg); }
  .newmap { margin-top: var(--space-2); display: inline-flex; align-items: center; justify-content: center; gap: var(--space-2); }
  .withicon { display: inline-flex; align-items: center; gap: var(--space-2); }
  .main { overflow: auto; min-height: 0; padding: var(--space-5) var(--space-6); display: flex; flex-direction: column; gap: var(--space-4); }
  .head { display: flex; gap: var(--space-2); align-items: end; }
  .field { display: grid; gap: var(--space-1); }
  .field.grow { flex: 1; min-width: 0; }
  .head .title { font-size: var(--text-lg); font-weight: 600; }
  .head select { width: 160px; }
  .tabs { display: flex; gap: var(--space-1); border-bottom: 1px solid var(--line); }
  .tabs [role='tab'] { border: 0; border-bottom: 2px solid transparent; border-radius: var(--radius) var(--radius) 0 0; background: none; color: var(--fg-muted); }
  .tabs [role='tab'][aria-selected='true'] { color: var(--fg); border-bottom-color: var(--accent); }
  .pane { display: flex; flex-direction: column; gap: var(--space-4); flex: none; }
  .pane > * { flex: none; }
  .chips { display: flex; gap: var(--space-2); flex-wrap: wrap; align-items: center; }
  .chips .label-sm { color: var(--fg-muted); }
  .chip { border-radius: var(--radius-xl); padding: 0 var(--space-3); background: none; }
  button[aria-pressed='true'] { background: var(--muted); color: var(--fg); border-color: var(--fg-muted); }
  dialog.kbd {
    width: min(1400px, calc(100vw - 32px)); height: calc(100vh - 32px); padding: 0; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  dialog.kbd[open] { display: flex; flex-direction: column; }
  dialog.kbd header { display: flex; align-items: center; gap: var(--space-2); padding: 12px 16px 12px 24px; border-bottom: 1px solid var(--line); }
  dialog.kbd h2 { margin: 0; font-size: var(--text-lg); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .x { width: 32px; height: 32px; padding: 0; border: 0; background: none; font-size: 20px; color: var(--fg-muted); }
  .x:hover { color: var(--fg); background: var(--muted); }
  .kbd-body { flex: 1; min-height: 0; overflow: auto; padding: var(--space-4); display: flex; flex-direction: column; gap: var(--space-4); }
  .kbd-body > *, .kbd-main > * { flex: none; }
  .kbd-main { display: flex; flex-direction: column; gap: var(--space-4); min-width: 0; }
  /* Wide: keyboards on the left, what the picked key does on the right (it stays in view). */
  .kbd-body.side { flex-direction: row; align-items: flex-start; }
  .side .kbd-main { flex: 1; }
  .side .picked { width: 320px; top: 0; bottom: auto; flex-direction: column; align-items: stretch; }
  .keyboards { display: flex; flex-direction: column; gap: var(--space-2); overflow-x: auto; padding: var(--space-4); background: var(--bg); border-radius: var(--radius-lg); }
  .vtbox, .pcbox { display: grid; gap: var(--space-2); align-content: start; }
  .vtbox { padding-bottom: var(--space-3); border-bottom: 1px solid var(--line); }
  .kbd-head { display: flex; align-items: center; gap: var(--space-2); flex-wrap: wrap; }
  .label-sm { font-size: var(--text-sm); font-weight: 500; }
  .wrap .small { height: 24px; padding: 0 var(--space-2); font-size: var(--text-sm); }
  .legend { display: flex; gap: var(--space-2); align-items: center; font-size: var(--text-sm); color: var(--fg-muted); }
  .legend i { display: inline-block; width: 12px; height: 12px; border-radius: var(--radius-sm); border: 1px solid var(--border); }
  .legend i.own { background: var(--selection); border-color: var(--accent); }
  .legend i.template { background: var(--muted); }
  .picked {
    display: flex; align-items: center; gap: var(--space-2); flex-wrap: wrap; padding: var(--space-3) var(--space-4);
    border: 1px solid var(--line); border-radius: var(--radius-lg); min-height: 56px;
    /* In a low window the body scrolls: the edit panel stays in view. */
    position: sticky; bottom: 0; z-index: 2; background: var(--surface);
  }
  .arrow { color: var(--fg-muted); display: inline-flex; }
  .muted { color: var(--fg-muted); margin: 0; }
  /* Nothing to edit yet: what a map is and the one way in, in the middle of the empty pane. */
  .empty { display: grid; justify-items: center; align-content: center; gap: var(--space-3); min-height: 100%; text-align: center; }
  .empty h3 { margin: 0; font-size: var(--text-lg); font-weight: 500; }
  .empty .muted { max-width: 44ch; }
  .empty button { display: inline-flex; align-items: center; gap: var(--space-2); margin-top: var(--space-2); }
  .table { display: grid; gap: 2px; }
  .row { display: flex; align-items: center; gap: var(--space-2); flex-wrap: wrap; padding: 2px 0; }
  .row.inherited { color: var(--fg-muted); }
  .key { width: 130px; font-family: var(--font-mono); font-size: var(--text-sm); }
  .picked .key { width: auto; min-width: 40px; font-size: var(--text-md); font-family: var(--font-ui); font-weight: 500; }
  .action { flex: 1; display: flex; gap: var(--space-2); align-items: center; flex-wrap: wrap; min-width: 0; }
  .action select { max-width: 220px; }
  .picked .action { flex: 0 1 auto; flex-wrap: nowrap; }
  .picked .action > select:first-child { width: 170px; max-width: none; }
  .picked .action .vtkey { width: 130px; }
  .picked .action .send { min-width: 180px; }
  .picked .action .bytes { width: auto; }
  .acts { display: flex; gap: var(--space-2); margin-left: auto; }
  .action .vtkey { width: 160px; }
  .send { flex: 1; min-width: 140px; font-family: var(--font-mono); }
  .bytes { width: 100%; font-family: var(--font-mono); font-size: var(--text-sm); color: var(--fg-muted); }
  .bytes.bad { color: var(--danger); }
  .src { width: 70px; font-size: var(--text-sm); color: var(--fg-muted); }
  .label { width: 120px; }
  .row-actions { display: flex; gap: var(--space-3); align-items: center; }
  footer {
    grid-column: 1 / -1; display: flex; align-items: center; gap: var(--space-2); padding: var(--space-3) var(--space-6);
    border-top: 1px solid var(--line); flex-wrap: wrap;
  }
  footer .error { flex: 1 1 100%; order: -1; }
  /* In the column: the key as its title, then the fields one under another, full width
     (after the row rules above, which it overrides). */
  .side .picked .arrow { display: none; }
  .side .picked .key { font-size: var(--text-lg); }
  .side .picked .action { display: grid; gap: var(--space-2); }
  .side .picked .action :is(select, input) { width: 100%; max-width: none; min-width: 0; }
</style>
