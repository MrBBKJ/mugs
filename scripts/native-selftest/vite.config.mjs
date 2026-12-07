// Test in the real app window (WebKitGTK + the real backend), without WebDriver: the debug
// build loads its page from this Vite server, which adds `selftest.js` to it and writes what
// the script reports (`/__log?m=…`, an image request: the CSP allows only same-origin images)
// to `$MRM_SELFTEST_DIR/log.txt`. Dev only, never in a release build.
//
//   MRM_SELFTEST_DIR=/tmp/x MRM_SELFTEST_HOST=<server> MRM_SELFTEST_USER=<account> MRM_SELFTEST_KEY=<key file> \
//     npx vite --config scripts/native-selftest/vite.config.mjs   (from the project root)
//   XDG_DATA_HOME=/tmp/x/data XDG_CONFIG_HOME=/tmp/x/cfg XDG_CACHE_HOME=/tmp/x/cache ./target/debug/mugs
import { appendFileSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

const out = process.env.MRM_SELFTEST_DIR;
const script = fileURLToPath(new URL('./selftest.js', import.meta.url));
if (!out) throw new Error('set MRM_SELFTEST_DIR');

export default defineConfig({
  root: 'ui',
  plugins: [svelte(), {
    name: 'selftest',
    apply: 'serve',
    transformIndexHtml: (html) => html.replace('</body>', '<script type="module" src="/__selftest.js"></script></body>'),
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        if (req.url.startsWith('/__selftest.js')) {
          res.setHeader('Content-Type', 'text/javascript');
          // The test server and account from the environment, never from the repository.
          const config = { host: process.env.MRM_SELFTEST_HOST ?? '', user: process.env.MRM_SELFTEST_USER ?? 'root', key: process.env.MRM_SELFTEST_KEY ?? '' };
          return res.end(`const SELFTEST = ${JSON.stringify(config)};\n` + readFileSync(script, 'utf8'));
        }
        if (req.url.startsWith('/__log')) {
          const m = new URL(req.url, 'http://x').searchParams.get('m');
          appendFileSync(out + '/log.txt', new Date().toISOString().slice(11, 19) + ' ' + m + '\n');
          res.setHeader('Content-Type', 'image/gif');
          return res.end(Buffer.from('R0lGODlhAQABAAAAACw=', 'base64'));
        }
        next();
      });
    },
  }],
  clearScreen: false,
  server: { host: 'localhost', port: 1420, strictPort: true, watch: { ignored: ['**/crates/**', '**/target/**'] } },
});
