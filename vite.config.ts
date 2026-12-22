import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// Tauri expects a fixed dev port and serves ui/dist in release builds.
export default defineConfig({
  root: 'ui',
  // No svelte.config.js: said here, so the build does not report it missing.
  plugins: [svelte({ configFile: false })],
  clearScreen: false,
  // Dev only (release has no server): this computer only, never the network (no --host).
  server: { host: 'localhost', port: 1420, strictPort: true, watch: { ignored: ['**/crates/**', '**/target/**'] } },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    // The terminal library apart from our code: neither chunk passes Vite's 500 kB warning.
    rolldownOptions: { output: { codeSplitting: { groups: [{ name: 'xterm', test: /node_modules[\\/]@xterm[\\/]/ }] } } },
    // Small font files stay files: the CSP allows no fonts written into the CSS (data:).
    assetsInlineLimit: (file) => (file.endsWith('.woff2') ? false : undefined),
  },
});
