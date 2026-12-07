#!/usr/bin/env bash
# Builds the Windows installer target/x86_64-pc-windows-msvc/release/bundle/msi/Mugs_<ver>_x64_pl-PL.msi
# on Linux: WiX 3.14 (candle, light) under Wine. Run from the project root after
#   scripts/windows-env.sh npm run package -- --target x86_64-pc-windows-msvc --no-bundle
# Needs: wine (with Mono in the prefix), ImageMagick (magick), the pl_PL.UTF-8 locale, and WIX
# pointing at the unpacked wix314-binaries.zip (https://github.com/wixtoolset/wix3/releases, wix3141rtm).
set -euo pipefail
[ -f Cargo.toml ] && [ -d crates/app ] || { echo "run from the Mugs project root (multiremotemanager/)"; exit 2; }
[ -n "${WIX:-}" ] && [ -f "$WIX/candle.exe" ] || { echo "set WIX to the folder with candle.exe and light.exe"; exit 2; }

ver=$(sed -n 's/^  "version": "\(.*\)",$/\1/p' crates/app/tauri.conf.json | head -1)
bin=target/x86_64-pc-windows-msvc/release
for f in mugs.exe mugs-rdp.exe; do [ -f "$bin/$f" ] || { echo "missing $bin/$f: build it first"; exit 1; }; done
out="$bin/bundle/msi"
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Installer pictures from the app icon. WiX draws its text in black: the dialog picture keeps
# the text area (right of 164 px) white, the banner keeps the left part white.
svg=crates/app/icons/app-icon.svg
magick -background none -density 384 "$svg" -resize 96x96 "$work/icon96.png"
magick -background none -density 384 "$svg" -resize 44x44 "$work/icon44.png"
magick -size 493x312 xc:white \( -size 164x312 xc:'#0f151c' \) -geometry +0+0 -composite \
  "$work/icon96.png" -geometry +34+82 -composite \
  -font DejaVu-Sans-Bold -pointsize 22 -fill '#e4e9ef' -annotate +50+214 'Mugs' \
  -type TrueColor BMP3:"$work/dialog.bmp"
magick -size 493x58 xc:white "$work/icon44.png" -geometry +442+7 -composite \
  -type TrueColor BMP3:"$work/banner.bmp"

w() { winepath -w "$1" 2>/dev/null; }
export WINEDEBUG=-all
# light writes the tables as cp1250 text and Wine's msi.dll reads them back with Wine's ANSI code
# page, which follows the locale: under en_US (cp1252) every Polish letter became '?' in the MSI.
# A Polish locale makes Wine's ANSI code page 1250, the one the tables are written in.
locale -a 2>/dev/null | grep -qix 'pl_PL.utf8' || { echo "missing locale pl_PL.UTF-8 (needed for Polish letters in the MSI)"; exit 2; }
export LC_ALL=pl_PL.UTF-8
args=(-arch x64 -ext WixUIExtension -ext WixUtilExtension
  -dVersion="$ver" -dBin="$(w "$(realpath "$bin")")" -dIcon="$(w "$(realpath crates/app/icons/icon.ico)")"
  -dBanner="$(w "$work/banner.bmp")" -dDialog="$(w "$work/dialog.bmp")")
src=$(w "$(realpath packaging/windows/mugs.wxs)")
(cd "$WIX" && wine candle.exe -nologo "${args[@]}" -out "$(w "$work")\\mugs.wixobj" "$src")
msi="$out/Mugs_${ver}_x64_pl-PL.msi"
# -sval: the ICE validation needs the Windows Installer service, which Wine does not provide fully.
(cd "$WIX" && wine light.exe -nologo -sval -cultures:pl-PL -ext WixUIExtension -ext WixUtilExtension \
  -out "$(w "$work")\\mugs.msi" "$(w "$work")\\mugs.wixobj")
# Self-check: the Polish text of the dialogs must survive (cp1250 "ż" is 0xBF, never "?").
grep -aq $'Czekaj, a\xbf' "$work/mugs.msi" && ! grep -aq 'Czekaj, a?' "$work/mugs.msi" \
  || { echo "Polish letters were lost in the MSI (Wine code page)"; exit 1; }
mv "$work/mugs.msi" "$msi"
echo "built: $msi"
