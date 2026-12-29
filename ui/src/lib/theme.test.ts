// Run with `npm run test:ui`: contrast of every theme, read from app.css itself.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import './runesHooks.mjs';
const { contrast, customVars, onColor, theme } = await import('./theme.svelte.ts');
const { appScheme, PLAIN_ANSI, SCHEMES, TAB_COLORS } = await import('./vt.ts');

const css = readFileSync(new URL('../app.css', import.meta.url), 'utf8').replace(/\/\*[^]*?\*\//g, '');
/** The variables declared in the first block opened by `selector`. */
function vars(selector: string): Record<string, string> {
  const at = css.indexOf(`${selector} {`);
  assert.ok(at >= 0, selector);
  const body = css.slice(css.indexOf('{', at) + 1, css.indexOf('}', at));
  return Object.fromEntries([...body.matchAll(/(--[\w-]+|color-scheme):\s*([^;]+);/g)].map((m) => [m[1], m[2]]));
}
const THEMES = {
  light: vars(":root, [data-theme='light']"),
  dark: vars("[data-theme='dark']"),
  dracula: vars("[data-theme='dracula']"),
  graphite: vars("[data-theme='graphite']"),
  custom: customVars(theme.custom),
};
const [okLight, okDark] = /\[data-theme='system'\] \{ --ok: light-dark\((#\w+), (#\w+)\)/.exec(css)!.slice(1);

/** `rgb(r g b / a)` laid over `#rrggbb`. */
function over(colour: string, under: string): string {
  const m = /^rgb\((\d+) (\d+) (\d+) \/ ([\d.]+)\)$/.exec(colour);
  if (!m) return colour;
  return '#' + [0, 1, 2].map((i) => {
    const u = parseInt(under.slice(1 + 2 * i, 3 + 2 * i), 16);
    return Math.round(u + (Number(m[i + 1]) - u) * Number(m[4])).toString(16).padStart(2, '0');
  }).join('');
}
const enough = (a: string, b: string, min: number, what: string) =>
  assert.ok(contrast(a, b) >= min, `${what}: ${a} on ${b} is ${contrast(a, b).toFixed(2)}`);

test('text 4.5:1 and field borders 3:1 in every theme', () => {
  for (const [name, v] of Object.entries(THEMES)) {
    const main = name === 'light' || name === 'dark';
    const on = (fg: string, bg: string, min = 4.5) => enough(v[fg], v[bg], min, `${name} ${fg}/${bg}`);
    for (const bg of ['--bg', '--surface']) {
      for (const fg of ['--fg', '--fg-muted', '--danger', '--accent']) on(fg, bg);
      if (name !== 'custom') on('--border', bg, 3);
      enough(name === 'light' ? okLight : okDark, v[bg], 4.5, `${name} --ok/${bg}`);
      if (main) on('--warn', bg);
      enough(v['--fg'], over(v['--selection'], v[bg]), 4.5, `${name} --fg/--selection`);
    }
    on('--fg', '--muted');
    on('--on-accent', '--accent');
    on('--warn-fg', '--warn-bg');
    on('--term-fg', '--term-bg');
    if (main) for (const fg of ['--fg-muted', '--danger', '--warn']) on(fg, '--muted');
  }
});

test('dark and cream terminals: ANSI colours 4.5:1, the same colours as the page', () => {
  for (const name of ['dark', 'light'] as const) {
    const p = SCHEMES[name];
    assert.equal(p.background, THEMES[name]['--term-bg']);
    assert.equal(p.foreground, THEMES[name]['--term-fg']);
    // The dark scheme's black is what programs paint backgrounds with.
    p.ansi.forEach((c, i) => (name === 'dark' && i === 0) || enough(c, p.background, 4.5, `${name} ANSI ${i}`));
  }
});

test('the two dark blocks agree; own themes and Graphite inherit nothing from the dark one', () => {
  assert.deepEqual(vars(":root:not([data-theme]), :root[data-theme='system']"), THEMES.dark);
  // Every colour of the base theme is set by an own theme, so none of them shows through.
  for (const k of Object.keys(THEMES.light)) {
    if (!/^--(font|space|text|radius|ease|dur|scrim$)|^color-scheme/.test(k)) assert.ok(k in THEMES.custom, k);
  }
  for (const name of ['custom', 'graphite'] as const) {
    theme.name = name;
    assert.equal(appScheme.palette().ansi, PLAIN_ANSI.dark, name);
  }
  const bg = theme.custom.bg;
  Object.assign(theme, { name: 'custom' });
  theme.custom.bg = '#ffffff';
  assert.equal(appScheme.palette().ansi, PLAIN_ANSI.light);
  theme.custom.bg = bg;
});

test('the host bar reads in every theme, on every folder colour', () => {
  for (const [theme, v] of Object.entries(THEMES)) {
    const tint = v['color-scheme'] === 'dark' ? 0.24 : 0.14;
    for (const colour of [v['--plate'], ...Object.values(TAB_COLORS).flatMap((c) => (c.css ? [c.css] : []))]) {
      const name = contrast(colour === v['--plate'] ? v['--plate-ink'] : onColor(colour), colour);
      assert.ok(name >= 4.5, `${colour}: name ${name.toFixed(2)}`);
      const under = over(`rgb(${[1, 3, 5].map((i) => parseInt(colour.slice(i, i + 2), 16)).join(' ')} / ${tint})`, v['--surface']);
      const rest = contrast(v['--fg'], under);
      assert.ok(rest >= 4.5, `${theme}, ${colour}: text ${rest.toFixed(2)}`);
    }
  }
});
