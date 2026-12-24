import { untrack } from 'svelte';

/** Bumped after host settings change, so open sessions re-read their appearance. */
export const settingsRevision = $state({ n: 0 });

/** Bumped on lock and on every reload of the tree (host edited, another version loaded): open
 * tabs drop what the user typed or agreed to (`Connection.forget`). */
export const answersRevision = $state({ n: 0 });
export const forgetAnswers = () => untrack(() => answersRevision.n++);

/** Set by the main window while the hosts file is locked. */
export const appLock = { on: false };
