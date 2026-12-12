<script lang="ts" module>
  export type { EditorMode } from './HostForm.svelte';
</script>

<script lang="ts">
  import { onMount } from 'svelte';
  import HostForm, { type EditorMode } from './HostForm.svelte';

  let { mode, hosts, folders = [], at = null, onclose }: {
    mode: EditorMode;
    /** Candidates for the bastion field. */
    hosts: { id: string; name: string }[];
    /** Folders the item can go into, and the one it is in (or goes into) now. */
    folders?: { id: string; label: string }[];
    at?: string | null;
    /** `connect`: the id of a host just added with "Dodaj i połącz". */
    onclose: (changed: boolean, message?: string, connect?: string) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let form: HostForm;
  onMount(() => dialog.showModal());
</script>

<!-- A host, a folder or a new one: the form (a host's with a section list), in a dialog. -->
<dialog bind:this={dialog} aria-labelledby="editor-title"
  oncancel={(e) => { e.preventDefault(); form.close(); }}>
  <HostForm bind:this={form} {mode} {hosts} {folders} {at} ondone={onclose} />
</dialog>

<style>
  dialog {
    width: min(960px, calc(100vw - 32px)); padding: 0; color: var(--fg);
    background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-xl); box-shadow: var(--shadow-modal);
  }
  /* A host (with the section list): one height for every section, as Settings. */
  dialog:has(:global(form.side)) { height: min(720px, calc(100vh - 32px)); }
  /* A folder: a name, a parent and a colour, a narrow window (wide enough for its buttons in one row
     when editing: delete, "unsaved changes", cancel, save). */
  dialog:has(:global(form.folder)) { width: min(560px, calc(100vw - 32px)); }
</style>
