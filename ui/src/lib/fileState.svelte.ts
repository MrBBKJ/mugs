// Vault file events, shared between App (which receives them) and Main (which shows them).
export const fileState = $state({
  /** Bumped when a version conflict needs the user's choice. */
  conflict: 0,
  /** Bumped when a newer version from another device was loaded. */
  reloaded: 0,
  /** One-line notice for the status bar. */
  notice: '',
});
