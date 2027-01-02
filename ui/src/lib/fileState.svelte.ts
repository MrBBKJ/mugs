// Vault file events, shared between App (which receives them) and Main (which shows them).
class FileState {
  /** Bumped when a version conflict needs the user's choice. */
  conflict = $state(0);
  /** Bumped when a newer version from another device was loaded. */
  reloaded = $state(0);
  /** Bumped when a request from outside waits (`launch_next`). */
  launch = $state(0);
  #notice = $state('');
  /** The button that repairs what the notice says; set after `notice`, any new one drops it. */
  fix = $state<'lock' | 'update' | null>(null);

  /** One-line notice under the tree (column collapsed: beside the tabs). */
  get notice() { return this.#notice; }
  set notice(text: string) {
    this.#notice = text;
    this.fix = null;
  }
}
export const fileState = new FileState();
