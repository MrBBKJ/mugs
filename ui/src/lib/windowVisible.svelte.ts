// Whether anyone can see this window (each window has its own). Not every webview reports a
// minimized window as a hidden page, so the backend says that too.
import { api } from './api';

let hidden = $state(document.visibilityState === 'hidden');
let minimized = $state(false);

document.addEventListener('visibilitychange', () => (hidden = document.visibilityState === 'hidden'));
api.onMinimized((on) => (minimized = on));

export const windowVisible = () => !hidden && !minimized;
