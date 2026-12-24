// Lets the Node tests load `.svelte.ts` modules (runes): compiled by the Svelte compiler, with
// the browser build of Svelte, and imports without an extension resolved as Vite does.
// Import it first, then load the modules with `await import(...)`.
import { existsSync, readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { fileURLToPath } from 'node:url';
import { compileModule } from 'svelte/compiler';
import ts from 'typescript';

registerHooks({
  resolve(spec, context, next) {
    if (spec.startsWith('.') && context.parentURL) {
      const url = new URL(`${spec}.ts`, context.parentURL);
      if (existsSync(fileURLToPath(url))) return { url: url.href, shortCircuit: true };
    }
    return next(spec, { ...context, conditions: [...context.conditions, 'browser'] });
  },
  load(url, context, next) {
    if (!url.endsWith('.ts') || url.includes('/node_modules/')) return next(url, context);
    const filename = fileURLToPath(url);
    let source = ts.transpileModule(readFileSync(filename, 'utf8'), {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, verbatimModuleSyntax: true },
    }).outputText;
    if (url.endsWith('.svelte.ts')) source = compileModule(source, { filename, generate: 'client' }).js.code;
    return { format: 'module', source, shortCircuit: true };
  },
});

/** The calls to the backend: `answer` says what each returns (or throws). */
export const backend = { calls: [], answer: () => undefined };
/** The names of the commands called, in order. */
export const called = () => backend.calls.map((c) => c[0]);

const store = new Map();
globalThis.window = Object.assign(new EventTarget(), {
  __TAURI_INTERNALS__: {
    invoke: async (cmd, args) => {
      backend.calls.push([cmd, args]);
      return backend.answer(cmd, args);
    },
    transformCallback: () => 0,
    unregisterCallback: () => {},
  },
});
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  value: { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => void store.set(k, String(v)), removeItem: (k) => void store.delete(k) },
});

/** Lets what was started (promises, the backend's answers) finish. */
export const settle = async () => { for (let i = 0; i < 50; i++) await null; };
