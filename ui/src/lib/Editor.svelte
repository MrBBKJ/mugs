<script lang="ts" module>
  export type { EditorMode } from './HostForm.svelte';
</script>

<script lang="ts">
  import { onMount } from 'svelte';
  import HostForm, { type EditorMode } from './HostForm.svelte';

  let { mode, hosts, folders = [], at = null, onclose, onproxmox }: {
    mode: EditorMode;
    /** Candidates for the bastion field. */
    hosts: { id: string; name: string }[];
    /** Folders the item can go into, and the one it is in (or goes into) now. */
    folders?: { id: string; label: string }[];
    at?: string | null;
    /** `connect`: the id of a host just added with "Dodaj i połącz". */
    onclose: (changed: boolean, message?: string, connect?: string) => void;
    onproxmox: (id: string) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let form: HostForm;
  onMount(() => dialog.showModal());
</script>

<!-- A host, a folder or a new one: the form (a host's with folded sections), in a dialog. -->
<dialog bind:this={dialog} aria-labelledby="editor-title"
  oncancel={(e) => { e.preventDefault(); form.close(); }}>
  <HostForm bind:this={form} {mode} {hosts} {folders} {at} ondone={onclose} {onproxmox} />
</dialog>

<style>
  /* Held near the top, not centred: opening a section then moves nothing above it. */
  dialog {
    width: min(560px, calc(100vw - 32px)); margin-block: max(var(--bar-h), min(8vh, 80px)) auto; padding: 0; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
</style>
