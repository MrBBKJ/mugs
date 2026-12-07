// Builds the RDP process (crates/rdp, its own workspace) and puts it where Tauri's
// `externalBin` expects it: crates/app/binaries/mugs-rdp-<target triple>[.exe].
// Usage: node scripts/sidecar.mjs [release|debug]   (run from the project root; Tauri runs it
// as beforeBuildCommand of crates/app/tauri.bundle.json). The target follows
// TAURI_ENV_TARGET_TRIPLE when Tauri cross-builds (e.g. --target x86_64-pc-windows-msvc).
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';

const profile = process.argv[2] === 'debug' ? 'debug' : 'release';
const host = execFileSync('rustc', ['-vV'], { encoding: 'utf8' }).match(/^host: (\S+)$/m)[1];
const triple = process.env.TAURI_ENV_TARGET_TRIPLE || host;
const args = ['build', '--locked', '--manifest-path', 'crates/rdp/Cargo.toml', '--target-dir', 'target'];
if (profile === 'release') args.push('--release');
if (triple !== host) args.push('--target', triple);
execFileSync('cargo', args, { stdio: 'inherit' });

const exe = triple.includes('windows') ? '.exe' : '';
const built = join('target', triple === host ? '' : triple, profile, `mugs-rdp${exe}`);
mkdirSync('crates/app/binaries', { recursive: true });
const dest = join('crates/app/binaries', `mugs-rdp-${triple}${exe}`);
copyFileSync(built, dest);
console.log(`sidecar: ${built} -> ${dest}`);
