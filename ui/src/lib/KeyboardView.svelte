<script lang="ts" module>
  /** How a key looks: its current function under the label, and where that comes from. */
  export interface CapInfo { sub?: string; kind?: 'own' | 'template' | 'none'; title?: string }
</script>

<script lang="ts">
  import { extent, type Cap } from './keyboards';

  let { caps, label, u = 34, selected = null, pressed, onpick, drag = false, ondropkey, name }: {
    caps: Cap[];
    /** Function shown on a key. */
    label?: (c: Cap) => CapInfo;
    /** Pixels per key unit (a key too narrow for its label shows `short`). */
    u?: number;
    selected?: string | null;
    /** Keys drawn as held down (the modifier layer shown). */
    pressed?: Set<string>;
    onpick?: (id: string) => void;
    /** Keys can be dragged (the terminal keyboard). */
    drag?: boolean;
    /** A terminal key was dropped on key `id`. */
    ondropkey?: (id: string, vtKey: string) => void;
    name: string;
  } = $props();

  const MIME = 'application/x-vt-key';
  const size = $derived(extent(caps));
  let over = $state<string | null>(null);
</script>

<div class="kbd" role="group" aria-label={name} style:width="{size.w * u}px" style:height="{size.h * u}px" style:--u="{u}px">
  {#each caps as c (c.id)}
    {@const info = label?.(c) ?? {}}
    <button type="button" class="cap {info.kind ?? ''}" class:sel={selected === c.id} class:down={pressed?.has(c.id)}
      class:over={over === c.id}
      style:left="{c.x * u}px" style:top="{c.y * u}px" style:width="{c.w * u - 3}px" style:height="{c.h * u - 3}px"
      title={info.title ?? (info.sub ? `${c.label || c.id}: ${info.sub}` : c.label || c.id)}
      aria-label={info.sub ? `${c.label || c.id}: ${info.sub}` : c.label || c.id}
      aria-pressed={pressed ? pressed.has(c.id) : undefined}
      draggable={drag}
      ondragstart={(e) => { e.dataTransfer?.setData(MIME, c.id); e.dataTransfer && (e.dataTransfer.effectAllowed = 'copy'); }}
      ondragover={(e) => { if (ondropkey && e.dataTransfer?.types.includes(MIME)) { e.preventDefault(); over = c.id; } }}
      ondragleave={() => { if (over === c.id) over = null; }}
      ondrop={(e) => {
        over = null;
        const k = e.dataTransfer?.getData(MIME);
        if (k && ondropkey) { e.preventDefault(); ondropkey(c.id, k); }
      }}
      onclick={() => onpick?.(c.id)}>
      <span class="top">{c.short && c.w * u - 11 < c.label.length * 7.5 ? c.short : c.label}</span>
      {#if info.sub}<span class="sub">{info.sub}</span>{/if}
    </button>
  {/each}
</div>

<style>
  .kbd { position: relative; flex: none; }
  .cap {
    position: absolute; display: grid; grid-template-rows: auto 1fr; align-content: start; gap: 1px;
    padding: 2px 1px 2px 0; overflow: hidden; text-align: left; line-height: 1.1;
    font-size: max(12px, calc(var(--u) * 0.3)); border-radius: var(--radius-sm); border: 1px solid var(--border); background: var(--bg); color: var(--fg);
  }
  .cap:hover { border-color: var(--fg-muted); }
  .top {
    font-weight: 500; overflow: hidden; white-space: nowrap; letter-spacing: -0.02em;
  }
  .sub {
    align-self: end; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
    font-family: var(--font-mono); font-size: max(10px, calc(var(--u) * 0.27)); color: var(--fg-muted);
  }
  .template { background: var(--muted); }
  .own { background: var(--selection); border-color: var(--accent); }
  .own .sub { color: var(--fg); }
  .down { background: var(--accent); color: var(--surface); border-color: var(--accent); }
  .sel { outline: 2px solid var(--ring); outline-offset: 1px; z-index: 1; }
  .over { outline: 2px dashed var(--accent); outline-offset: 1px; z-index: 1; }
  .cap[draggable='true'] { cursor: grab; }
</style>
