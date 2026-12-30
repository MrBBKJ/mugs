import { mount } from 'svelte';
import '@fontsource-variable/inter';
import '@fontsource-variable/jetbrains-mono';
import '@fontsource-variable/jetbrains-mono/wght-italic.css';
import './app.css';
import './lib/language.svelte';
import App from './App.svelte';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { loadTheme } from './lib/theme.svelte';

// Before the first paint, so the saved theme does not flash.
loadTheme();
// Before a terminal opens: it measures its cells and draws its letters once, so a font that comes
// later would leave the stand-in's.
document.fonts.forEach((f) => { if (f.family.includes('JetBrains Mono') || f.family.includes('Mugs Symbols')) f.load().catch(() => {}); });

// The webview's own menu has "Reload", which closes every session: only where it is the menu of
// a text field, the terminal or selected text. Last in line, so the app's own menus go first.
window.addEventListener('contextmenu', (e) => {
  if (e.target instanceof Element && e.target.closest('textarea, input:not([type=checkbox], [type=radio], [type=range], [type=button], [type=color]), [contenteditable], .xterm')) return;
  const selection = getSelection();
  if (selection && !selection.isCollapsed && [...selection.getRangeAt(0).getClientRects()].some((r) =>
    e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom)) return;
  e.preventDefault();
});

// A desktop's own window (`rdp-<session>`, made by the backend) shows only that desktop.
const label = '__TAURI_INTERNALS__' in window ? getCurrentWindow().label : '';
const target = document.getElementById('app')!;

// Loaded only there: the unlock screen paints without the desktops' code.
export default label.startsWith('rdp-')
  // `rdp-<session>`, another monitor's: `rdp-<session>-<monitor>`.
  ? import('./lib/RdpWindow.svelte').then((m) => mount(m.default, { target, props: { id: Number(label.split('-')[1]) } }))
  : mount(App, { target });

// Caps Lock in a password field: our own mark (app.css). The web view's own is barely visible or missing.
function capsMark(e: Event) {
  const field = e.target;
  if (field instanceof HTMLInputElement && field.type === 'password' && 'getModifierState' in e) {
    field.toggleAttribute('data-caps', (e as KeyboardEvent).getModifierState('CapsLock'));
  }
}
for (const type of ['keydown', 'keyup', 'pointerdown']) addEventListener(type, capsMark, true);
addEventListener('focusout', (e) => (e.target as Element).removeAttribute?.('data-caps'), true);
