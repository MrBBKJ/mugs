#!/usr/bin/env bash
# Builds Mugs.app for macOS on a Mac and packs it into wydanie/<version>/macos/:
#   scripts/build-mac.sh          this Mac's CPU (Apple silicon: arm64)
#   scripts/build-mac.sh x64      Intel Macs
#   scripts/build-mac.sh all      both
# Each build is a zip of Mugs.app (signed ad hoc, so the first start needs right-click -> Open),
# plus a .dmg when dmgbuild is installed (pip install dmgbuild==1.6.7).
# shellcheck source=scripts/build-env.sh
source "$(dirname "$0")/build-env.sh"
need npm "Node.js"
need cargo "rustup"

case "${1:-host}" in
  host) [ "$(uname -m)" = arm64 ] && arches=(arm64) || arches=(x64) ;;
  arm64 | x64) arches=("$1") ;;
  all) arches=(arm64 x64) ;;
  *) echo "użycie: $0 [arm64|x64|all]" >&2; exit 2 ;;
esac

deps
mkdir -p "$out/macos"
for a in "${arches[@]}"; do
  [ "$a" = arm64 ] && triple=aarch64-apple-darwin || triple=x86_64-apple-darwin
  rustup target list --installed | grep -qx "$triple" || rustup target add "$triple"
  echo "== macOS $a =="
  npm run package -- --bundles app --target "$triple" -- --locked
  bundle="target/$triple/release/bundle"
  zip="$out/macos/Mugs_${ver}_macos_$a.zip"
  rm -f "$zip"
  ditto -c -k --sequesterRsrc --keepParent "$bundle/macos/Mugs.app" "$zip"
  if command -v dmgbuild >/dev/null; then
    packaging/macos/build-dmg.sh "$triple"
    cp "$bundle"/dmg/*.dmg "$out/macos/"
  fi
done
done_msg macos
