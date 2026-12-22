import { mount } from 'svelte';
import '@fontsource-variable/inter';
import '@fontsource-variable/jetbrains-mono';
import '@fontsource-variable/jetbrains-mono/wght-italic.css';
import './app.css';
import './lib/language.svelte';
import App from './App.svelte';
import { api } from './lib/api';
import { useIconFont } from './lib/vt';
import { loadTheme } from './lib/theme.svelte';

// Before the first paint, so the saved theme does not flash.
loadTheme();
// Before a terminal opens: it measures its cells and draws its letters once, so a font that comes
// later would leave the stand-in's.
document.fonts.forEach((f) => { if (f.family.includes('JetBrains Mono')) f.load().catch(() => {}); });

api.systemFonts().then(useIconFont).catch(() => {});

export default mount(App, { target: document.getElementById('app')! });
