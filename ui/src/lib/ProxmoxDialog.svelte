<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { api, type ProxmoxAction, type ProxmoxError, type ProxmoxSettings, type ProxmoxVm } from './api';
  import ContextMenu, { type MenuItem } from './ContextMenu.svelte';
  import type { HostPreset } from './HostForm.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Icon from './Icon.svelte';
  import { t } from './i18n';
  import { ACTIONS, answering, directTo, urlHint, type ConsoleTarget, type Direct, type ProxmoxQuestion } from './proxmox';
  import { connectItems, said } from './proxmoxMenu';

  /** A host's Proxmox: the machines of its server (or the one machine it is), and the settings. */
  let { host, name, address, servers, hosts, onconsole, onconnect, onnewhost, onsaved, onclose }: {
    host: string;
    name: string;
    address: string | null;
    /** The other hosts with a Proxmox address. */
    servers: { id: string; name: string }[];
    /** Hosts of the tree with this protocol. */
    hosts: (protocol: Direct) => string[];
    onconsole: (c: ConsoleTarget) => void;
    /** The saved host of a machine. */
    onconnect: (id: string) => void;
    /** A machine with no saved host yet (`server`: whose folder it goes into). */
    onnewhost: (server: string, preset: HostPreset) => void;
    onsaved: () => void;
    onclose: () => void;
  } = $props();

  const commands = (pve: 8 | 9) => `pveum user add mugs@pve
pveum role add Mugs --privs "VM.Audit VM.PowerMgmt VM.Console${pve === 9 ? ' VM.GuestAgent.Audit' : ''}"
pveum acl modify /vms --users mugs@pve --roles Mugs
pveum user token add mugs@pve mugs --privsep 0`;
  let dialog: HTMLDialogElement;
  let saved = $state<ProxmoxSettings | null>(null);
  /** The connection's fold: open when there is nothing to list yet. */
  let conn = $state(false);
  let fold = $state<HTMLElement>();
  let vms = $state<ProxmoxVm[] | null>(null);
  let busy = $state(false);
  let error = $state('');
  let done = $state('');
  let url = $state('');
  let token = $state('');
  let clearToken = $state(false);
  let server = $state('');
  let vm = $state<number | null>(null);
  let question = $state<{ q: ProxmoxQuestion; answer: (yes: boolean) => void } | null>(null);
  let closed = false;
  let pve = $state<8 | 9>(9);
  let menu = $state<{ x: number; y: number; items: MenuItem[]; label: string; back: HTMLElement } | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;

  /** What the list shows: the own server's machines, or the one this host is. */
  const target = $derived(saved?.url ? { host, vm: null } : saved?.proxmoxHost && saved.vm ? { host: saved.proxmoxHost, vm: saved.vm } : null);
  /** A server with an address but no token cannot be asked yet. */
  const ready = $derived(!!target && !!saved && (saved.hasToken || !saved.url));
  /** What the closed fold says it holds. */
  const where = $derived(saved?.url ?? (saved?.proxmoxHost
    ? [servers.find((s) => s.id === saved!.proxmoxHost)?.name ?? '?', saved.vm].filter(Boolean).join(' · ') : ''));

  const ask = (q: ProxmoxQuestion) => new Promise<boolean>((answer) => (question = { q, answer }));
  function answered(yes: boolean) {
    const open = question;
    question = null;
    open?.answer(yes);
  }

  async function read() {
    const s = await api.proxmoxSettings(host);
    saved = s;
    url = s.url ?? '';
    token = '';
    clearToken = false;
    server = s.proxmoxHost ?? '';
    vm = s.vm;
  }

  async function load() {
    const of = target;
    if (!of || busy || closed) return;
    busy = true;
    error = '';
    try {
      const all = await answering((a) => api.proxmoxVms(of.host, a), ask);
      if (all) vms = of.vm ? all.filter((v) => v.vm === of.vm) : all;
    } catch (e) {
      vms = null;
      error = said(e);
    }
    busy = false;
  }

  async function power(v: ProxmoxVm, action: ProxmoxAction) {
    const of = target;
    if (!of || busy) return;
    clearTimeout(timer);
    busy = true;
    error = done = '';
    let did = false;
    try {
      did = !!(await answering((a) => api.proxmoxPower(of.host, v.vm, action, a), ask));
    } catch (e) {
      error = said(e);
    }
    busy = false;
    if (!did || closed) return;
    await load();
    // Proxmox only starts a task: the state changes a moment later.
    if (!closed) timer = setTimeout(load, 4000);
  }

  function connectMenu(e: MouseEvent, v: ProxmoxVm) {
    const back = e.currentTarget as HTMLElement;
    const r = back.getBoundingClientRect();
    menu = {
      x: r.left, y: r.bottom + 4, back, label: t('main.proxmox.connectTo', { name: v.name || v.vm }),
      items: connectItems(v, () => openConsole(v), (p) => void direct(v, p)),
    };
  }

  function closeMenu() {
    const back = menu?.back;
    menu = null;
    if (back?.isConnected) back.focus();
  }

  function openConsole(v: ProxmoxVm) {
    if (target) onconsole({ host: target.host, vm: v.vm, type: v.type, name: v.name });
  }

  /** The machine's saved host, or else the form of a new one with what Proxmox knows of it. */
  async function direct(v: ProxmoxVm, protocol: Direct) {
    const of = target;
    if (!of || busy) return;
    busy = true;
    error = '';
    try {
      const found = await directTo(api, hosts(protocol), of.host, v, protocol, ask);
      if (closed) return;
      if (typeof found === 'string') return onconnect(found);
      if (found) return onnewhost(of.host, found);
    } catch (e) {
      error = said(e);
    }
    busy = false;
  }

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (!saved || busy) return;
    busy = true;
    error = done = '';
    try {
      await api.proxmoxSave({
        host,
        version: saved.version,
        url: url.trim() || null,
        token: token.trim() ? { action: 'set', value: token.trim() } : { action: clearToken ? 'clear' : 'keep' },
        proxmoxHost: server || null,
        vm: typeof vm === 'number' ? vm : null,
      });
      await read();
      onsaved();
      done = t('main.proxmox.saved');
      vms = null;
    } catch (err) {
      error = said(err);
      busy = false;
      return;
    }
    busy = false;
    clearTimeout(timer);
    conn = !ready;
    if (!ready) return;
    fold?.focus();
    void load();
  }

  function refresh() {
    done = '';
    void load();
  }

  async function copy() {
    error = done = '';
    try {
      await navigator.clipboard.writeText(commands(pve));
      done = t('main.proxmox.copied');
    } catch {
      error = t('main.proxmox.copyFailed');
    }
  }

  onMount(async () => {
    dialog.showModal();
    try {
      await read();
      conn = !ready;
      if (ready) void load();
    } catch (e) {
      error = said(e);
    }
  });
  onDestroy(() => {
    closed = true;
    clearTimeout(timer);
  });
</script>

<dialog bind:this={dialog} aria-label={t('main.proxmox.title', { name })} oncancel={(e) => { e.preventDefault(); if (menu) closeMenu(); else onclose(); }}>
  <header>
    <h2>{name}</h2>
    {#if target}
      <button type="button" class="icon" title={t('main.proxmox.refresh')} aria-label={t('main.proxmox.refresh')} onclick={refresh} disabled={busy}><Icon name="refresh" size={16} /></button>
    {/if}
  </header>

  <div class="body">
    {#if target}
      <div aria-busy={busy}>
        {#if vms?.length}
          <ul class="vms">
            <!-- Unkeyed: the server's numbers are not checked to be unique. -->
            {#each vms as v}
              <li>
                <span class={['dot', v.status]} aria-hidden="true"></span>
                <div class="who"><b>{v.name || v.vm}</b><small>{v.vm} · {t(`main.proxmox.status.${v.status}`).toLocaleLowerCase()} · {v.type === 'lxc' ? 'LXC' : 'VM'} · {v.node}</small></div>
                <div class="act" role="group" aria-label={v.name || String(v.vm)}>
                  <button type="button" aria-haspopup="menu" disabled={busy} onclick={(e) => connectMenu(e, v)}>{t('main.proxmox.connect')}<Icon name="chevronDown" size={14} /></button>
                  {#each ACTIONS[v.status] as a (a)}
                    <button type="button" disabled={busy} onclick={() => power(v, a)}>{t(`main.proxmox.${a}`)}</button>
                  {/each}
                </div>
              </li>
            {/each}
          </ul>
        {:else if vms}
          <p class="hint">{t('main.proxmox.empty')}</p>
        {/if}
      </div>
    {/if}
    {#if saved}
      <details class="conn" bind:open={conn}>
        <summary bind:this={fold}>{t('host.card.connection')}<small>{where}</small></summary>
      <form onsubmit={save}>
        <label for="f-pve-url">{t('main.proxmox.url')}</label>
        <input id="f-pve-url" bind:value={url} placeholder={urlHint(address)} spellcheck="false" autocomplete="off" autocapitalize="off" />
        <label for="f-pve-token">{t('main.proxmox.token')}</label>
        <input id="f-pve-token" type="password" bind:value={token} disabled={clearToken} autocomplete="off" spellcheck="false"
          placeholder={saved.hasToken ? t('main.proxmox.token.saved') : 'mugs@pve!mugs=…'} />
        {#if saved.hasToken}
          <label class="check"><input type="checkbox" bind:checked={clearToken} onchange={() => (token = '')} />{t('main.proxmox.token.clear')}</label>
        {/if}
        <label for="f-pve-server">{t('main.proxmox.server')}</label>
        <select id="f-pve-server" bind:value={server}>
          <option value="">{t('main.proxmox.server.none')}</option>
          {#each servers as s (s.id)}<option value={s.id}>{s.name}</option>{/each}
          <!-- A linked server that lost its address: kept, not silently dropped by a save. -->
          {#if saved.proxmoxHost && !servers.some((s) => s.id === saved!.proxmoxHost)}<option value={saved.proxmoxHost}>?</option>{/if}
        </select>
        <label for="f-pve-vm">{t('main.proxmox.vm')}</label>
        <input id="f-pve-vm" type="number" min="100" max="999999999" step="1" bind:value={vm} />
        <details>
          <summary>{t('main.proxmox.commands')}</summary>
          <div class="versions" role="group" aria-label={t('main.proxmox.version')}>
            {#each [9, 8] as const as n (n)}<button type="button" aria-pressed={pve === n} onclick={() => { pve = n; done = ''; }}>PVE {n}</button>{/each}
          </div>
          <pre>{commands(pve)}</pre>
          <button type="button" onclick={copy}><Icon name="copy" size={14} />{t('main.proxmox.copy')}</button>
        </details>
        <button type="submit" class="primary" disabled={busy}>{t('main.proxmox.save')}</button>
      </form>
      </details>
    {/if}
  </div>

  {#if busy && ready}<p class="hint" role="status">{t('main.proxmox.loading')}</p>{/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if done}<p class="done" role="status">{done}</p>{/if}
  <footer><button type="button" onclick={onclose}>{t('main.proxmox.close')}</button></footer>
  <!-- Inside the dialog: outside it the menu would lie under the modal layer. -->
  {#if menu}<ContextMenu x={menu.x} y={menu.y} items={menu.items} label={menu.label} onclose={closeMenu} />{/if}
</dialog>

{#if question}
  {const q = $derived(question!.q)}
  <ConfirmDialog
    title={q.kind === 'approve' ? t('main.proxmox.approve') : t('main.proxmox.cert', { server: q.server })}
    text={q.kind === 'approve' ? `${q.host}\n${q.url}\n${q.server}` : ''}
    code={q.kind === 'unknownCert' ? q.hex : ''}
    ok={t(q.kind === 'approve' ? 'main.proxmox.approve.ok' : 'main.proxmox.cert.ok')} onanswer={answered} />
{/if}

<style>
  dialog {
    width: min(560px, calc(100vw - 32px)); --max-h: 640px; max-height: min(var(--max-h), calc(100vh - 64px)); padding: 20px; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  dialog[open] { display: flex; flex-direction: column; }
  .body { flex: 1 1 auto; overflow: auto; min-height: 0; margin: 0 -4px; padding: 0 4px 4px; }
  header, footer, dialog > p { flex: none; }
  header { display: flex; align-items: center; gap: var(--space-2); margin-bottom: var(--space-3); }
  header .icon { width: var(--control-h); }
  h2 { flex: 1; min-width: 0; margin: 0; font-size: var(--text-lg); overflow-wrap: anywhere; }
  header button, footer button, details button, form > button { display: inline-flex; align-items: center; justify-content: center; gap: var(--space-2); height: var(--control-h); }
  form { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--space-1); }
  form label:not(.check) { margin-top: var(--space-2); color: var(--fg-muted); font-weight: 400; }
  form input:not([type='checkbox']), select { height: var(--control-h); min-width: 0; }
  .check { display: flex; align-items: center; gap: var(--space-2); min-height: var(--control-h); }
  .check input { width: 16px; height: 16px; margin: 0; accent-color: var(--accent); }
  summary { outline-offset: -2px; cursor: pointer; min-height: 40px; display: flex; align-items: center; gap: var(--space-2); list-style: none; }
  summary::-webkit-details-marker { display: none; }
  summary::before { content: '›'; content: '›' / ''; color: var(--fg-muted); transition: transform var(--dur-fast) var(--ease); }
  details[open] > summary::before { transform: rotate(90deg); }
  pre {
    margin: 0 0 var(--space-2); padding: var(--space-2) var(--space-3); overflow: auto; font: var(--text-sm) var(--font-mono); font-variant-ligatures: none;
    background: var(--term-bg); color: var(--term-fg); border: 1px solid var(--line); border-radius: var(--radius); user-select: text;
  }
  form > button { justify-self: end; margin-top: var(--space-2); }
  .vms { list-style: none; margin: 0; padding: 0; }
  .vms li { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2) var(--space-3); padding: var(--space-2) 0; border-bottom: 1px solid var(--line); }
  .dot { flex: none; width: 9px; height: 9px; border-radius: 50%; border: 1px solid var(--fg-muted); }
  .dot.running { background: var(--ok); border-color: var(--ok); }
  .who { flex: 1 1 160px; min-width: 0; overflow-wrap: anywhere; }
  .who b { display: block; font-weight: 600; }
  .who small { display: block; font-size: var(--text-sm); color: var(--fg-muted); font-variant-numeric: tabular-nums; }
  .act { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 6px; margin-left: auto; }
  .act button { display: inline-flex; align-items: center; gap: var(--space-1); height: var(--control-h); padding: 0 10px; font-size: var(--text-help); }
  .conn > summary { border-top: 1px solid var(--line); margin-top: -1px; }
  .conn > summary small { margin-left: auto; min-width: 0; max-width: 60%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--fg-muted); font-size: var(--text-sm); }
  footer { display: flex; justify-content: flex-end; margin-top: var(--space-4); }
  .versions { display: flex; gap: var(--space-2); margin-bottom: var(--space-2); }
  .versions [aria-pressed='true'] { border-color: var(--accent); }
  .hint { margin: var(--space-3) 0 0; }
  .error { margin-top: var(--space-3); white-space: pre-line; overflow-wrap: anywhere; }
  .done { margin: var(--space-3) 0 0; color: var(--accent); }
</style>
