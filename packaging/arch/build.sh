#!/usr/bin/env bash
# Builds the Arch Linux package (mugs-bin-<ver>-1-x86_64.pkg.tar.zst) from the
# .deb that `npm run package -- --bundles deb,appimage` produced. Run from the project root.
# Install the result with: sudo pacman -U <the .pkg.tar.zst>
set -euo pipefail
[ -f Cargo.toml ] && [ -d crates/app ] || { echo "run from the Mugs project root"; exit 2; }

ver=$(sed -n 's/^  "version": "\(.*\)",$/\1/p' crates/app/tauri.conf.json | head -1)
deb=
for d in target/release/bundle/deb "wydanie/$ver/linux"; do
  for f in "$d"/*_"${ver}"_amd64.deb; do [ -f "$f" ] && deb=$f; done
done
[ -n "$deb" ] || { echo "no .deb of $ver: build it first (npm run package -- --bundles deb,appimage)" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp packaging/arch/PKGBUILD "$work/"
cp "$deb" "$work/mugs_${ver}_amd64.deb"

# Dependencies: the Arch packages that own the libraries the binaries load.
bins=$(mktemp -d)
bsdtar -xOf "$deb" 'data.tar.*' | bsdtar -xf - -C "$bins"
# Only the libraries the binaries name themselves (NEEDED), not what those load in turn.
deps=$(readelf -d "$bins"/usr/bin/mugs "$bins"/usr/bin/mugs-rdp |
  sed -n 's/.*Shared library: \[\(.*\)\]/\1/p' | sort -u |
  while read -r lib; do ldconfig -p | awk -v l="$lib" '$1 == l && /x86-64/ {print $NF; exit}'; done |
  xargs pacman -Qqo 2>/dev/null | grep -vx 'glibc\|gcc-libs\|libgcc\|libstdc++' | sort -u |
  sed "s/.*/'&'/" | tr '\n' ' ') || true  # awk stops early: ldconfig gets SIGPIPE
rm -rf "$bins"
[ -n "$deps" ] || { echo "could not work out the dependencies"; exit 1; }
sum=$(sha256sum "$deb" | cut -d' ' -f1)
sed -i "s|DEPENDS_PLACEHOLDER|'glibc' 'gcc-libs' ${deps}|; s|SHA256_PLACEHOLDER|${sum}|; s|^pkgver=.*|pkgver=${ver}|" "$work/PKGBUILD"

(cd "$work" && makepkg -f --nodeps --noconfirm >/dev/null)
pkg=$(ls "$work"/*.pkg.tar.zst)
mkdir -p target/release/bundle
cp "$pkg" target/release/bundle/
cp "$work/PKGBUILD" target/release/bundle/PKGBUILD.arch
echo "built: target/release/bundle/$(basename "$pkg")"
echo "depends: glibc gcc-libs ${deps//\'/}"
