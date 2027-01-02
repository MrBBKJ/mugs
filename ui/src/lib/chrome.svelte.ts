import { api, type WindowChrome } from './api';

/** The window's frame: who draws the title bar (the program or the system), on which system. */
export const chrome = $state<WindowChrome & { maximized: boolean }>({ custom: false, os: 'linux', systemTitlebar: false, maximized: false });

/** Marks <html> for app.css (`--bar-h`, room for the macOS buttons) and follows the window's size. */
export async function loadChrome() {
  Object.assign(chrome, await api.windowChrome());
  const root = document.documentElement;
  root.dataset.os = chrome.os;
  root.toggleAttribute('data-custom', chrome.custom);
  if (!chrome.custom) return;
  // The page's own resize: Tauri's window events would need the permission to listen to all events.
  const sized = async () => {
    chrome.maximized = await api.isMaximized();
    // macOS hides its buttons in full screen.
    if (chrome.os === 'macos') root.toggleAttribute('data-lights', !(await api.isFullscreen()));
  };
  addEventListener('resize', () => sized().catch(() => {}));
  await sized();
}
