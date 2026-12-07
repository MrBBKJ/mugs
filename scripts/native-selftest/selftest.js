// Drives the real app window (WebKitGTK, real backend) like the mock tests; reports to Vite.
const log = (m) => { new Image().src = '/__log?m=' + encodeURIComponent(String(m)) + '&t=' + Date.now(); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitFor(what, fn, ms = 20000) {
  const end = Date.now() + ms;
  while (Date.now() < end) { try { const v = fn(); if (v) return v; } catch {} await sleep(200); }
  throw new Error('timeout: ' + what);
}
const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];
function setValue(el, v) {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, v);
  el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? 'change' : 'input', { bubbles: true }));
}
const button = (re, root = document) => [...root.querySelectorAll('button')].find((b) => re.test(b.textContent) || re.test(b.getAttribute('aria-label') ?? ''));
const shownSession = () => $$('.slot').find((s) => !s.classList.contains('off') && s.classList.contains('focus')) ?? $$('.slot').find((s) => !s.classList.contains('off'));
function typeTerm(text) {
  const ta = shownSession().querySelector('.xterm textarea');
  ta.focus();
  ta.dispatchEvent(new InputEvent('input', { data: text, inputType: 'insertText', bubbles: true }));
}
const tabLabels = () => $$('.tab-title').map((t) => t.getAttribute('aria-label'));

async function run() {
  log('start ' + navigator.userAgent);
  await waitFor('unlock form', () => $$('input[type=password]').length);
  for (const pw of $$('input[type=password]')) setValue(pw, 'Haslo-testowe-123!');
  $('input[type=password]').form.requestSubmit();
  await waitFor('main window', () => $('.tree'));
  log('vault created, main window shown');

  button(/Nowy host/).click();
  await waitFor('editor', () => $('dialog[open] #f-name'));
  setValue($('#f-name'), 'alpine');
  // The server and the account come from the environment (MRM_SELFTEST_HOST, _USER, _KEY; see
  // vite.config.mjs): no address, account or key path in the repository.
  setValue($('#f-address'), SELFTEST.host);
  setValue($('#f-user'), SELFTEST.user);
  $$('dialog[open] [role=tab]').find((t) => /Połączenie/.test(t.textContent)).click();
  await sleep(300);
  setValue($('#f-ssh-key'), SELFTEST.key);
  setValue($('#f-reconnect'), 'true');
  setValue($('#f-login-commands'), 'mkdir -p /tmp/mrm-native; echo login >> /tmp/mrm-native/login');
  $('dialog[open] form').requestSubmit();
  await waitFor('editor closed', () => !$('dialog[open]'));
  log('host saved: ' + $$('.tree [aria-label]').map((b) => b.getAttribute('aria-label')).join(' | '));

  $('.tree button.label').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
  await waitFor('trust card', () => button(/Zaufaj/));
  log('asked to trust: ' + ($('.overlay')?.innerText.replace(/\s+/g, ' ').slice(0, 160)));
  button(/Zaufaj/).click();
  await waitFor('connected', () => tabLabels()[0]?.includes('połączona'));
  log('connected: ' + tabLabels()[0]);
  log('SHOT connected');
  await sleep(2500); // login commands go once the prompt is quiet
  typeTerm('echo typed >> /tmp/mrm-native/typed\r');
  await sleep(800);

  const ta = shownSession().querySelector('.xterm textarea');
  ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'l', code: 'KeyL', ctrlKey: true, bubbles: true, cancelable: true }));
  await sleep(600);
  log('ctrl+l in terminal locked the file: ' + !!$('dialog.lock-screen[open]'));

  button(/Pliki na serwerze/).click();
  await waitFor('files listed', () => $$('.files .row').length);
  log('sftp: ' + $('.files .path')?.textContent + ' :: ' + $$('.files .row').map((r) => r.textContent.trim().replace(/\s+/g, ' ')).slice(0, 12).join(' | '));
  log('SHOT files');
  button(/Zamknij panel plików/).click();

  // Two panes, typing to both.
  $('.tab').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 300, clientY: 20 }));
  await sleep(300);
  $$('[role=menu] [role^=menuitem]').find((e) => /w podziale obok/.test(e.textContent)).click();
  await waitFor('second session', () => tabLabels().length === 2 && tabLabels().every((l) => l.includes('połączona')), 30000);
  await sleep(2500);
  button(/Pisz do wielu/).click();
  await sleep(300);
  log('broadcast: ' + $('.broadcast-on')?.getAttribute('aria-label'));
  typeTerm('echo b >> /tmp/mrm-native/bcast\r');
  await sleep(800);
  log('SHOT split');

  // A saved command, to both panes.
  $('.tree button.label').focus();
  $('.tree button.label').dispatchEvent(new KeyboardEvent('keydown', { key: ',', code: 'Comma', ctrlKey: true, bubbles: true, cancelable: true }));
  await waitFor('settings', () => $('dialog[open] [role=tab]'));
  $$('dialog[open] [role=tab]').find((t) => /Polecenia/.test(t.textContent)).click();
  button(/Nowe polecenie/, $('#settings-panel-polecenia')).click();
  await sleep(300);
  setValue($('#sn-name'), 'zapisz');
  setValue($('#sn-text'), 'echo s >> /tmp/mrm-native/snip');
  $('#settings-panel-polecenia form').requestSubmit();
  await waitFor('snippet saved', () => /Zapisano polecenie/.test($('#settings-panel-polecenia').innerText));
  button(/Zamknij ustawienia/).click();
  await waitFor('settings closed', () => !$('dialog[open]'));
  $$('.layout-button').find((b) => /Polecenia/.test(b.getAttribute('aria-label') ?? '')).click();
  await sleep(300);
  $$('[role=menu] [role^=menuitem]').find((e) => /zapisz/.test(e.textContent)).click();
  await sleep(800);
  $('.broadcast-on').click();
  log('snippet sent; broadcast off');

  // Lock: sessions stay behind the lock screen.
  button(/Zablokuj/).click();
  await waitFor('lock screen', () => $('dialog.lock-screen[open]'));
  log('locked; tabs behind: ' + $$('.tab').length + '; focus in: ' + document.activeElement?.tagName + '/' + document.activeElement?.type);
  log('SHOT locked');
  await sleep(3000);
  setValue($('dialog.lock-screen input[type=password]'), 'Haslo-testowe-123!');
  $('dialog.lock-screen input[type=password]').form.requestSubmit();
  await waitFor('unlocked', () => !$('dialog.lock-screen'));
  log('unlocked; tabs: ' + tabLabels().join(' | '));
  typeTerm('echo afterlock >> /tmp/mrm-native/lock\r');
  await sleep(800);

  // Dropped connection: the test kills the server side now; the tabs must come back by themselves.
  log('READY-FOR-DROP');
  await waitFor('reconnecting', () => $('.overlay') && /Ponowne łączenie/.test($('.overlay').innerText), 60000);
  log('retry shown: ' + $('.overlay').innerText.replace(/\s+/g, ' ').slice(0, 120));
  log('SHOT retry');
  await waitFor('reconnected', () => tabLabels().every((l) => l.includes('połączona')) && !$('.overlay'), 90000);
  log('reconnected: ' + tabLabels().join(' | '));
  await sleep(3000);
  log('DONE');
}
run().catch((e) => log('FAILED ' + e.message));
