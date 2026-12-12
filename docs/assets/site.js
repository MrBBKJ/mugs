// A plain script, not a module: browsers refuse modules on pages opened straight from disk.
(() => {
// 1. Where the repository is. On <owner>.github.io/<repo>/ the links follow the address by
//    themselves; anywhere else (a custom domain, a local preview) the links in the HTML stay.
const owner = /^([\w-]+)\.github\.io$/i.exec(location.hostname)?.[1];
const repo = location.pathname.split('/')[1];
if (owner && repo && repo !== 'pl' && !repo.includes('.')) {
  const home = `https://github.com/${owner}/${repo}`;
  for (const a of document.querySelectorAll('a[data-repo]')) a.href = home + a.dataset.repo;
  for (const el of document.querySelectorAll('[data-repo-text]')) el.textContent = home;
}

// 2. What each key sends: [VT220 key, VT220 code, aixterm code, SCO code]. The same tables as
//    `template_bindings` in crates/model/src/keys.rs and `vtKeyBytes` in ui/src/lib/vt.ts.
const CODES = {
  F1: ['PF1', 'ESC O P', 'ESC [001q', 'ESC [M'],
  F2: ['PF2', 'ESC O Q', 'ESC [002q', 'ESC [N'],
  F3: ['PF3', 'ESC O R', 'ESC [003q', 'ESC [O'],
  F4: ['PF4', 'ESC O S', 'ESC [004q', 'ESC [P'],
  F5: ['F5', 'ESC [15~', 'ESC [005q', 'ESC [Q'],
  F6: ['F6', 'ESC [17~', 'ESC [006q', 'ESC [R'],
  F7: ['F7', 'ESC [18~', 'ESC [007q', 'ESC [S'],
  F8: ['F8', 'ESC [19~', 'ESC [008q', 'ESC [T'],
  F9: ['F9', 'ESC [20~', 'ESC [009q', 'ESC [U'],
  F10: ['F10', 'ESC [21~', 'ESC [010q', 'ESC [V'],
  F11: ['F11', 'ESC [23~', 'ESC [011q', 'ESC [W'],
  F12: ['F12', 'ESC [24~', 'ESC [012q', 'ESC [X'],
  Insert: ['Insert Here', 'ESC [2~', 'ESC [139q', 'ESC [L'],
  Home: ['Find', 'ESC [1~', 'ESC [H', 'ESC [H'],
  PageUp: ['Prev Screen', 'ESC [5~', 'ESC [150q', 'ESC [I'],
  Delete: ['Remove', 'ESC [3~', 'ESC [P', 'DEL'],
  End: ['Select', 'ESC [4~', 'ESC [146q', 'ESC [F'],
  PageDown: ['Next Screen', 'ESC [6~', 'ESC [154q', 'ESC [G'],
};

const board = document.querySelector('.board');
const keys = [...board.querySelectorAll('.key')];
const status = board.querySelector('[role="status"]');
const cells = [...board.querySelectorAll('tbody tr')].map((tr) => tr.querySelectorAll('td'));

function pick(code) {
  const key = keys.find((k) => k.dataset.key === code);
  const [vt, ...sends] = CODES[code];
  for (const k of keys) k.setAttribute('aria-pressed', String(k === key));
  board.querySelector('.picked').textContent = key.textContent;
  cells.forEach(([name, sent], i) => {
    name.textContent = i === 0 ? vt : key.textContent;
    sent.textContent = sends[i];
  });
  const said = { key: key.textContent, vt: sends[0], aix: sends[1], sco: sends[2] };
  status.textContent = status.dataset.say.replace(/\{(\w+)\}/g, (_, k) => said[k]);
}

for (const k of keys) k.addEventListener('click', () => pick(k.dataset.key));
// The visitor's own keyboard works too while the keys are on screen. Nothing is blocked:
// F5 still reloads the page and Page Down still scrolls it.
addEventListener('keydown', (e) => {
  const r = board.getBoundingClientRect();
  if (e.key in CODES && r.top < innerHeight && r.bottom > 0) pick(e.key);
});

// 3. The menu marks the section in view, and the language link opens the same section.
const links = [...document.querySelectorAll('.links a[href^="#"]')];
const sections = links.map((a) => document.querySelector(a.hash));
const lang = document.querySelector('.lang');
const langHref = lang.getAttribute('href');
function mark() {
  // The last section whose top passed the upper third; at the very end of the page, the last one.
  const end = innerHeight + scrollY >= document.documentElement.scrollHeight - 2;
  const at = end ? sections.length - 1 : sections.findLastIndex((s) => s.getBoundingClientRect().top < innerHeight / 3);
  links.forEach((a, i) => (i === at ? a.setAttribute('aria-current', 'location') : a.removeAttribute('aria-current')));
  lang.setAttribute('href', langHref + (at < 0 ? '' : links[at].hash));
}
let queued = false;
addEventListener('scroll', () => {
  if (queued) return;
  queued = true;
  requestAnimationFrame(() => { queued = false; mark(); });
}, { passive: true });
mark();
const menu = document.getElementById('menu');
menu.addEventListener('click', (e) => { if (e.target.closest('a') && menu.matches(':popover-open')) menu.hidePopover(); });

// 4. Download: points out the visitor's own system. Phones and tablets match none of them.
const ua = navigator.userAgent;
const os = /Android|iPhone|iPad/.test(ua) || (/Mac/.test(ua) && navigator.maxTouchPoints > 1) ? ''
  : /Windows/.test(ua) ? 'windows' : /Mac/.test(ua) ? 'mac' : /Linux/.test(ua) ? 'linux' : '';
document.querySelector(`[data-os="${os}"] .yours`)?.removeAttribute('hidden');

// 5. The copy button, only where the clipboard is available.
const copy = document.querySelector('.copy');
if (navigator.clipboard) {
  const label = copy.textContent;
  let timer;
  copy.hidden = false;
  copy.addEventListener('click', async () => {
    await navigator.clipboard.writeText(document.querySelector('.code code').textContent);
    copy.textContent = copy.dataset.done;
    clearTimeout(timer);
    timer = setTimeout(() => { copy.textContent = label; }, 2000);
  });
}
})();
