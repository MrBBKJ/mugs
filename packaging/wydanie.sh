#!/usr/bin/env bash
# Collects the built packages into wydanie/<version>/ (outside git):
#   linux/    .deb and AppImage          (npm run package -- --bundles deb,appimage)
#   arch/     pacman package + PKGBUILD  (packaging/arch/build.sh)
#   windows/  portable zip: exe + RDP    (scripts/windows-env.sh npm run package -- --target x86_64-pc-windows-msvc --no-bundle)
#             MSI installer               (WIX=<wix314-binaries> packaging/windows/build-msi.sh)
# Run from the project root after the builds; missing parts are reported, not faked.
set -uo pipefail
[ -f Cargo.toml ] && [ -d crates/app ] || { echo "run from the Mugs project root (multiremotemanager/)"; exit 2; }

ver=$(sed -n 's/^  "version": "\(.*\)",$/\1/p' crates/app/tauri.conf.json | head -1)
out="wydanie/$ver"
rm -rf "$out"
mkdir -p "$out/linux" "$out/arch" "$out/windows"
bundle=target/release/bundle
missing=()

cp "$bundle"/deb/*_"${ver}"_amd64.deb "$out/linux/" 2>/dev/null || missing+=(deb)
cp "$bundle"/appimage/*_"${ver}"_amd64.AppImage "$out/linux/" 2>/dev/null || missing+=(AppImage)
cp "$bundle"/mugs-bin-"${ver}"-*-x86_64.pkg.tar.zst "$out/arch/" 2>/dev/null || missing+=(arch)
cp "$bundle/PKGBUILD.arch" "$out/arch/PKGBUILD" 2>/dev/null || true

win=target/x86_64-pc-windows-msvc/release
if [ -f "$win/mugs.exe" ] && [ -f "$win/mugs-rdp.exe" ]; then
  dir="Mugs-${ver}-windows-x64"
  tmp=$(mktemp -d)
  mkdir "$tmp/$dir"
  # The RDP process must sit next to the program (rdp::exe looks there).
  cp "$win/mugs.exe" "$win/mugs-rdp.exe" "$tmp/$dir/"
  cat > "$tmp/$dir/CZYTAJ.txt" <<EOF
Mugs (menedżer sesji) $ver dla Windows 10/11 (64-bit), wersja przenośna.

Uruchom mugs.exe. Oba pliki .exe muszą zostać w tym samym folderze
(mugs-rdp.exe obsługuje pulpit zdalny RDP).

Wymagany Microsoft Edge WebView2 (jest w Windows 10 i 11). Gdyby program się nie
otworzył: https://developer.microsoft.com/microsoft-edge/webview2/

Program nie jest podpisany cyfrowo, więc Windows SmartScreen może ostrzec przy
pierwszym uruchomieniu: "Więcej informacji" -> "Uruchom mimo to".

Plik z hostami: %APPDATA%\dev.mugs.app\hosts.mrmv (wcześniejsza wersja,
pod nazwą multiremotemanager, trzymała go w %APPDATA%\dev.multiremotemanager.app;
przy pierwszym uruchomieniu Mugs kopiuje ten folder do nowego).
EOF
  (cd "$tmp" && zip -qr "$dir.zip" "$dir") && mv "$tmp/$dir.zip" "$out/windows/"
  rm -rf "$tmp"
else
  missing+=(windows)
fi
cp "$win"/bundle/msi/Mugs_"${ver}"_x64_*.msi "$out/windows/" 2>/dev/null || missing+=(msi)

(cd "$out" && find . -type f ! -name SHA256SUMS -exec sha256sum {} + | sort -k2 > SHA256SUMS)
echo "wydanie: $(realpath "$out")"
find "$out" -type f -printf '  %P  (%s B)\n' | sort
[ ${#missing[@]} -eq 0 ] || { echo "brak: ${missing[*]}"; exit 1; }
