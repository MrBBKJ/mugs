<script lang="ts">
  /** The program's mug (paths of the `logo` icon), filled up to `level` (0–1), with steam when ready.
   *  Own class names: app.css colours `.logo path:nth-child`. */
  let { level, steam = false }: { level: number; steam?: boolean } = $props();
  const id = $props.id();
  const body = 'M2.75 7h13.5v7.5a5.5 5.5 0 0 1-5.5 5.5h-2.5a5.5 5.5 0 0 1-5.5-5.5z';
</script>

<svg class="mug" viewBox="0 0 24 24" fill="none" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
  <clipPath {id}><path d={body} /></clipPath>
  <g clip-path="url(#{id})"><rect class="fill" x="2.75" y="7" width="13.5" height="13" style:transform="translateY({(1 - level) * 13}px)" /></g>
  <path class={["steam", { on: steam }]} d="M7.5 2.5c-.6.7.6 1.3 0 2M11 2.5c-.6.7.6 1.3 0 2" />
  <path class="line" d={body} />
  <path class="line" d="M16.25 9.5h1.25a2.75 2.75 0 0 1 0 5.5h-1.25" />
  <path class="prompt" d="m6.25 10.5 2.5 2.25-2.5 2.25M10.25 15.5h2.75" />
</svg>

<style>
  .mug { width: 150px; height: 150px; flex: none; }
  .fill { fill: var(--logo-mug, var(--accent)); opacity: 0.3; transition: transform var(--dur-enter) var(--ease-move); }
  .line { stroke: var(--logo-mug, var(--accent)); }
  .prompt { stroke: var(--logo-ink, var(--fg)); stroke-width: 1.1; }
  .steam { stroke: var(--logo-steam, var(--fg-muted)); stroke-width: 0.9; opacity: 0; transition: opacity var(--dur-enter) var(--ease); }
  .steam.on { opacity: 1; }
  @media (max-width: 620px) { .mug { width: 72px; height: 72px; } }
</style>
