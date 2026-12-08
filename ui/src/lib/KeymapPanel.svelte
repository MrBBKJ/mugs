<script lang="ts">
  import { onMount } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { api, TEMPLATES, type Action, type Binding, type KeyMapDef, type Keymaps, type Template } from './api';
  import { bytesPreview, formatSend, keyLabel as vtLabel, parseSend, vtKeyLabel } from './vt';
  import { MAC } from './combo';
  import { changeCount, effective, KIND_LABELS, noLayer, same, type Layer } from './keymapView';
  import Icon from './Icon.svelte';
  import KeyboardView, { type CapInfo } from './KeyboardView.svelte';
  import { extent, MODIFIER_CAPS, PC, vtKeyboard, type Cap } from './keyboards';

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
  const TABS = [['keys', 'Klawisze'], ['buttons', 'Przyciski'], ['rdp', 'RDP']] as const;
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
  /** Both keyboards (terminal above, PC below) share one key unit, as large as fits the window
   *  (22–40 px); a smaller window scrolls the body (and the pictures sideways in their box), with
   *  the picked-key panel kept at its bottom. */
  const UNITS = Math.max(extent(PC).w, extent(vtKeyboard(false)).w);
  const HUNITS = extent(PC).h + extent(vtKeyboard(false)).h;
  // Around the pictures: box padding 2×16, legend ~26, the VT header, gaps and line ~53; the body
  // padding 2×16 and its three gaps 3×16.
  const uHigh = $derived(Math.floor((bodyH - chipsH - pickedH - 32 - 26 - 53 - 32 - 48) / HUNITS));
  const u = $derived(Math.max(22, Math.min(40, Math.floor((kbdWidth - 36) / UNITS), uHigh)));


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
      error = 'Najpierw zapisz albo odrzuć zmiany w tej mapie.';
      return;
    }
    tab = 'keys';
    pick(m);
  }

  function newMap(template: Template = 'vt220', from?: KeyMapDef) {
    if (dirty) {
      error = 'Najpierw zapisz albo odrzuć zmiany w tej mapie.';
      return;
    }
    selected = null;
    tab = 'keys';
    draft = from
      ? { ...$state.snapshot(from), id: null, name: `${from.name} (kopia)`, buttons: from.buttons ?? [], rdp: from.rdp ?? [] }
      : { id: null, name: 'Nowa mapa', template, bindings: [], buttons: [], rdp: [] };
    dirty = true;
    sendErrors.clear();
    error = '';
  }

  const touch = () => (dirty = true);

  const templateRows = $derived(
    data && draft ? (data.templates.find((t) => t.template === draft!.template)?.bindings ?? []) : [],
  );
  /** Template bindings no own binding replaces. */
  const inherited = $derived(draft ? templateRows.filter((t) => !draft!.bindings.some((o) => same(o, t))) : []);

  function actionLabel(a: Action): string {
    if (a.kind === 'terminal') return vtKeyLabel(a.key);
    if (a.kind === 'send') return `Tekst: ${formatSend(a.text)}`;
    return ACTIONS[a.kind];
  }

  function override(t: Binding) {
    draft!.bindings.push($state.snapshot(t));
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
    if (a.kind === 'send') return formatSend(a.text) || '(pusty)';
    return { nothing: 'wyłączony', copy: 'Kopiuj', paste: 'Wklej' }[a.kind];
  }

  function pcInfo(c: Cap): CapInfo {
    if (MODIFIER_CAPS[c.id]) return { title: `${c.label}: pokaż warstwę z tym klawiszem` };
    const own = ownFor(c.id);
    if (own) return { kind: 'own', sub: shortAction(own.action) };
    const t = templateFor(c.id);
    if (t) return { kind: 'template', sub: shortAction(t.action) };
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
    return c.id === litVt ? { kind: 'own', title: `${c.label}: funkcja wybranego klawisza PC` } : {};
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
      error = 'Najpierw wybierz klawisz PC na dolnej klawiaturze (albo przeciągnij na niego klawisz terminala).';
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
      if (!pcSel) error = `Klawisza ${e.code} nie ma na obrazku; dodaj go na liście.`;
    } else if (capture.kind === 'binding') {
      const b: Binding = { key: e.code, action: { kind: 'send', text: '' } };
      if (e.ctrlKey) b.ctrl = true;
      if (e.altKey) b.alt = true;
      if (e.shiftKey) b.shift = true;
      if (e.metaKey) b.meta = true;
      const own = draft!.bindings.findIndex((o) => same(o, b));
      if (own >= 0) {
        error = `${keyLabel(b)} jest już przypisany niżej.`;
      } else {
        const t = templateRows.find((t) => same(t, b));
        draft!.bindings.push(t ? $state.snapshot(t) : b);
        touch();
      }
    } else {
      draft!.rdp[capture.index][capture.side] = e.code;
      touch();
    }
    capture = null;
  }

  async function save() {
    if (!draft) return;
    if (sendErrors.size) {
      error = 'Popraw błędne ciągi przed zapisem.';
      return;
    }
    busy = true;
    error = '';
    try {
      const id = await api.keymapSave(draft);
      onchanged();
      await load(id);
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
    <select aria-label="Rodzaj dla {name}" value={h.action.kind}
      onchange={(e) => setKind(h, e.currentTarget.value as Action['kind'])}>
      {#each Object.entries(ACTIONS) as [k, label] (k)}<option value={k}>{label}</option>{/each}
    </select>
    {#if h.action.kind === 'terminal'}
      <select aria-label="Klawisz terminala dla {name}" class="vtkey" bind:value={h.action.key} onchange={touch}>
        {#each data?.vtKeys ?? [] as k (k)}<option value={k}>{vtKeyLabel(k)}</option>{/each}
      </select>
    {:else if h.action.kind === 'send'}
      <input class="send" aria-label="Tekst dla {name}" spellcheck="false" value={sendSource(h.action)}
        placeholder="np. \e[001q albo ls -l\r" oninput={(e) => setSend(h, e.currentTarget.value)} />
      <span class="bytes" class:bad={sendErrors.has(h.action)}>{sendErrors.get(h.action) ?? bytesPreview(h.action.text)}</span>
    {/if}
  </span>
{/snippet}

<div class="wrap">
  <nav class="maps" aria-label="Mapy">
    <span class="group-label">Własne</span>
    {#each data?.maps ?? [] as m (m.id)}
      <button type="button" class="map own" aria-current={draft?.id === m.id ? 'page' : undefined} onclick={() => select(m)}>
        <span class="name">{m.name}</span><small>{TEMPLATES[m.template]}{m.bindings.length ? ` · ${changeCount(m.bindings.length)}` : ''}</small>
      </button>
    {/each}
    {#if draft && !draft.id}
      <button type="button" class="map own" aria-current="page"><span class="name">{draft.name}</span><small>{TEMPLATES[draft.template]} · nowa</small></button>
    {/if}
    <button type="button" class="newmap" onclick={() => newMap()}><Icon name="plus" />Nowa mapa</button>
    <div class="builtin" role="group" aria-labelledby="km-from-template">
      <span class="group-label" id="km-from-template">Nowa z szablonu</span>
      {#each Object.entries(TEMPLATES) as [t, label] (t)}
        <button type="button" class="map" title="Nowa mapa z szablonu: {label}" onclick={() => newMap(t as Template)}>
          <span class="name">{label}</span>
        </button>
      {/each}
    </div>
  </nav>

  <section class="main">
    {#if draft}
      <div class="head">
        <label class="field grow"><span class="label-sm">Nazwa</span>
          <input id="km-name" class="title" placeholder="Nazwa mapy" bind:value={draft.name} oninput={touch} maxlength="64" required /></label>
        <label class="field"><span class="label-sm">Szablon</span>
          <select id="km-template" bind:value={draft.template} onchange={touch}>
            {#each Object.entries(TEMPLATES) as [t, label] (t)}<option value={t}>{label}</option>{/each}
          </select></label>
      </div>

      <div class="tabs" role="tablist" aria-label="Edytor mapy">
        {#each TABS as [id, label] (id)}
          <button type="button" role="tab" id="km-tab-{id}" aria-selected={tab === id} aria-controls="km-panel-{id}" tabindex={tab === id ? 0 : -1}
            onclick={() => (tab = id)}
            onkeydown={(e) => {
              const d = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
              if (!d) return;
              e.preventDefault();
              tab = TABS[(TABS.findIndex(([x]) => x === id) + d + TABS.length) % TABS.length][0];
              document.getElementById(`km-tab-${tab}`)?.focus();
            }}>{label}</button>
        {/each}
      </div>

      {#if tab === 'keys'}
        <div role="tabpanel" id="km-panel-keys" aria-labelledby="km-tab-keys" class="pane">
          <div class="group-head">
            <span class="group-label">Własne ({draft.bindings.length})</span>
            <span class="spacer"></span>
            <button type="button" class="withicon" aria-haspopup="dialog" onclick={() => kbdDialog?.showModal()}><Icon name="keyboard" />Klawiatura…</button>
            <button type="button" class="withicon" onclick={() => (capture = { kind: 'binding' })} class:primary={capture?.kind === 'binding'}>
              <Icon name="plus" />{capture?.kind === 'binding' ? 'Naciśnij klawisz (Esc: anuluj)…' : 'Dodaj przypisanie…'}
            </button>
          </div>
          <div class="table" role="table" aria-label="Własne przypisania klawiszy">
            {#each draft.bindings as b, i (i)}
              {@const fromTemplate = templateRows.some((t) => same(t, b))}
              <div class="row" role="row">
                <span class="key" role="cell">{keyLabel(b)}</span>
                {@render actionEditor(b, keyLabel(b))}
                <span class="src" role="cell">{fromTemplate ? 'zmienione' : ''}</span>
                <button type="button" class="quiet" aria-label="{fromTemplate ? 'Przywróć z szablonu' : 'Usuń'}: {keyLabel(b)}" onclick={() => removeRow(draft!.bindings, i)}
                  title={fromTemplate ? 'Przywróć z szablonu' : 'Usuń'}>
                  {fromTemplate ? 'Przywróć' : 'Usuń'}</button>
              </div>
            {/each}
          </div>
          <div class="group-head">
            <button type="button" class="fold group-label" aria-expanded={showInherited} aria-controls="km-inherited" onclick={() => (showInherited = !showInherited)}>
              <Icon name="chevronDown" />Z szablonu ({inherited.length})</button>
          </div>
          <div class="table" role="table" id="km-inherited" aria-label="Przypisania z szablonu" hidden={!showInherited}>
            {#each inherited as t (keyLabel(t))}
              <div class="row inherited" role="row">
                <span class="key" role="cell">{keyLabel(t)}</span>
                <span class="action" role="cell">{actionLabel(t.action)}</span>
                <button type="button" class="quiet" aria-label="Zmień: {keyLabel(t)}" onclick={() => override(t)}>Zmień</button>
              </div>
            {/each}
          </div>

          <dialog class="kbd" bind:this={kbdDialog} aria-labelledby="km-kbd-title"
            onclose={() => { if (capture?.kind === 'select') capture = null; }}>
            <header>
              <h2 id="km-kbd-title">Klawiatura · {draft.name}</h2>
              <span class="spacer"></span>
              <button type="button" class="withicon" class:primary={capture?.kind === 'select'} onclick={() => (capture = { kind: 'select' })}>
                <Icon name="keyboard" />Naciśnij klawisz…</button>
              <button type="button" class="x" aria-label="Zamknij klawiaturę" title="Zamknij (Esc)" onclick={() => kbdDialog?.close()}>×</button>
            </header>
            <div class="kbd-body" bind:clientHeight={bodyH}>
              <div class="chips" role="group" aria-label="Warstwa" bind:clientHeight={chipsH}>
                <span class="label-sm">Warstwa</span>
                <button type="button" class="chip" aria-pressed={noLayer(layer)} aria-label="Bez modyfikatora" onclick={clearLayer}>Brak</button>
                {#each LAYERS as [m, label] (m)}
                  <button type="button" class="chip" aria-pressed={layer[m]} onclick={() => (layer[m] = !layer[m])}>{label}</button>
                {/each}
              </div>
              <div class="keyboards" bind:clientWidth={kbdWidth}>
                <div id="km-vt" class="vtbox">
                  <div class="kbd-head">
                    <span class="label-sm">Klawiatura terminala (VT220)</span>
                    <button type="button" class="small" aria-pressed={udkLayer} onclick={() => (udkLayer = !udkLayer)}
                      title="Górny rząd: klawisze programowane przez serwer (Shift+F6–F20 na VT220)">UDK</button>
                  </div>
                  <KeyboardView name="Klawiatura terminala VT220" caps={vtKeyboard(udkLayer)} {u} drag label={vtInfo} onpick={pickVt} />
                </div>
                <div class="pcbox">
                  <KeyboardView name="Klawiatura PC" caps={PC} {u} selected={pcSel} {pressed} label={pcInfo} onpick={pickPc}
                    ondropkey={(id, k) => { if (data?.vtKeys.includes(k)) assign(id, { kind: 'terminal', key: k }); }} />
                </div>
                <span class="legend"><i class="own"></i>własne <i class="template"></i>z szablonu</span>
              </div>

              {#if error}<p class="error" role="alert">{error}</p>{/if}
              <div class="picked" aria-live="polite" bind:clientHeight={pickedH}>
                {#if pcSel}
                  {@const own = ownFor(pcSel)}
                  {@const t = templateFor(pcSel)}
                  <strong class="key">{keyLabel(probe(pcSel))}</strong>
                  <span class="arrow"><Icon name="chevron" /></span>
                  {#if own}
                    {@render actionEditor(own, keyLabel(own))}
                    <span class="acts">
                      {#if own.action.kind !== 'nothing'}<button type="button" class="quiet" onclick={() => assign(pcSel!, { kind: 'nothing' })}>Wyłącz klawisz</button>{/if}
                      <button type="button" class="quiet" onclick={() => unbind(pcSel!)}>{t ? 'Przywróć' : 'Usuń przypisanie'}</button>
                    </span>
                  {:else if t}
                    <span class="action">{actionLabel(t.action)}</span>
                    <span class="acts">
                      <button type="button" onclick={() => override(t)}>Zmień</button>
                      {#if t.action.kind !== 'nothing'}<button type="button" class="quiet" onclick={() => { override(t); assign(pcSel!, { kind: 'nothing' }); }}>Wyłącz klawisz</button>{/if}
                    </span>
                  {:else}
                    <span class="action">
                      <select aria-label="Rodzaj dla {keyLabel(probe(pcSel))}" value=""
                        onchange={(e) => { const k = e.currentTarget.value as Action['kind']; assign(pcSel!, k === 'terminal' ? { kind: k, key: 'pf1' } : k === 'send' ? { kind: k, text: '' } : { kind: k }); }}>
                        <option value="" disabled>Bez przypisania</option>
                        {#each Object.entries(ACTIONS) as [k, label] (k)}<option value={k}>{label}</option>{/each}
                      </select>
                    </span>
                  {/if}
                {:else}
                  <span class="muted">Nie wybrano klawisza</span>
                {/if}
              </div>
            </div>
          </dialog>
        </div>
      {:else if tab === 'buttons'}
        <div role="tabpanel" id="km-panel-buttons" aria-labelledby="km-tab-buttons" class="pane">
          {#each draft.buttons as p, i (i)}
            <div class="row">
              <input class="label" aria-label="Etykieta przycisku" bind:value={p.label} oninput={touch} maxlength="24" placeholder="Etykieta" />
              {@render actionEditor(p, `przycisku ${p.label || i + 1}`)}
              <button type="button" class="quiet" aria-label="Usuń przycisk {p.label || i + 1}" onclick={() => removeRow(draft!.buttons, i)}>Usuń</button>
            </div>
          {/each}
          <div class="row-actions">
            <button type="button" class="withicon" onclick={() => { draft!.buttons.push({ label: '', action: { kind: 'send', text: '' } }); touch(); }}>
              <Icon name="plus" />Dodaj przycisk</button>
          </div>
        </div>
      {:else}
        <div role="tabpanel" id="km-panel-rdp" aria-labelledby="km-tab-rdp" class="pane">
          {#each draft.rdp as r, i (i)}
            <div class="row">
              <button type="button" onclick={() => (capture = { kind: 'rdp', index: i, side: 'from' })}>
                {capture?.kind === 'rdp' && capture.index === i && capture.side === 'from' ? 'Naciśnij…' : `Z: ${r.from || '?'}`}</button>
              <span class="arrow"><Icon name="chevron" /></span>
              <button type="button" onclick={() => (capture = { kind: 'rdp', index: i, side: 'to' })}>
                {capture?.kind === 'rdp' && capture.index === i && capture.side === 'to' ? 'Naciśnij…' : `Na: ${r.to || '?'}`}</button>
              <button type="button" class="quiet" aria-label="Usuń zamianę {r.from || '?'} na {r.to || '?'}" onclick={() => { draft!.rdp.splice(i, 1); touch(); }}>Usuń</button>
            </div>
          {/each}
          <div class="row-actions">
            <button type="button" class="withicon" onclick={() => { draft!.rdp.push({ from: 'CapsLock', to: 'ControlLeft' }); touch(); }}>
              <Icon name="plus" />Dodaj zamianę</button>
          </div>
        </div>
      {/if}
    {:else}
      <p class="muted">{data?.maps.length ? 'Nie wybrano mapy' : 'Brak własnych map'}</p>
    {/if}
  </section>

  <footer>
    {#if draft?.id}
      <button type="button" class="danger quiet" onclick={remove}>{confirmDelete ? 'Na pewno usunąć? Hosty wrócą do dziedziczenia' : 'Usuń mapę…'}</button>
      <button type="button" class="quiet" onclick={() => newMap(draft!.template, draft as KeyMapDef)}>Duplikuj</button>
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <span class="spacer"></span>
    {#if dirty}<button type="button" onclick={() => (draft?.id ? pick(data!.maps.find((m) => m.id === draft!.id)!) : pick(data?.maps[0] ?? null))}>Odrzuć zmiany</button>{/if}
    {#if draft}<button type="button" class="primary" disabled={!dirty || busy} onclick={save}>Zapisz</button>{/if}
  </footer>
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
  .fold[aria-expanded='false'] :global(svg) { transform: rotate(-90deg); }
  .table[hidden] { display: none; }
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
  .kbd-body > * { flex: none; }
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
</style>
