import { mount } from 'svelte';
import '@fontsource-variable/inter';
import './app.css';
import './lib/language.svelte';
import App from './App.svelte';
import { loadTheme } from './lib/theme.svelte';

// Before the first paint, so the saved theme does not flash.
loadTheme();

export default mount(App, { target: document.getElementById('app')! });
