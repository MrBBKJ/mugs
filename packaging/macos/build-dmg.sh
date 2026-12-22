#!/usr/bin/env bash
# Builds the macOS disk image from an already built Mugs.app:
#   packaging/macos/build-dmg.sh [target-triple]
# Without a triple it uses target/release (the host build); with one, target/<triple>/release.
# Needs dmgbuild (pip install --require-hashes --only-binary :all: -r packaging/macos/dmg-requirements.txt). Run from the project root after
#   npm run package -- --bundles app [--target <triple>]
# Output: target/[<triple>/]release/bundle/dmg/Mugs_<version>_<arch>.dmg
set -euo pipefail
[ -f Cargo.toml ] && [ -d crates/app ] || { echo "run from the Mugs project root"; exit 2; }

triple=${1:-}
rel=target/${triple:+$triple/}release/bundle
app="$rel/macos/Mugs.app"
[ -d "$app" ] || { echo "no $app: build it first (npm run package -- --bundles app ${triple:+--target $triple})"; exit 1; }

ver=$(sed -n 's/^  "version": "\(.*\)",$/\1/p' crates/app/tauri.conf.json | head -1)
case "${triple:-$(uname -m)}" in
  x86_64*) arch=x64 ;;
  aarch64* | arm64) arch=aarch64 ;;
  *) echo "unknown architecture: ${triple:-$(uname -m)}"; exit 2 ;;
esac

mkdir -p "$rel/dmg"
out="$rel/dmg/Mugs_${ver}_${arch}.dmg"
rm -f "$out"
dmgbuild -s packaging/macos/dmg-settings.py -D app="$app" Mugs "$out"
echo "dmg: $out"
