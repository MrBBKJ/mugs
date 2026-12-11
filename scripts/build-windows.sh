#!/usr/bin/env bash
# Builds Mugs for Windows 10/11 (x64) on this Mac and puts into wydanie/<version>/windows/:
#   Mugs_<version>_x64-setup.exe     installer (NSIS)
#   Mugs-<version>-windows-x64.zip   portable: mugs.exe + mugs-rdp.exe
# Needs: the MSVC CRT and Windows SDK in ~/.xwin (xwin --accept-license splat --output ~/.xwin),
# brew install llvm makensis, and rustup target add x86_64-pc-windows-msvc.
# shellcheck source=scripts/build-env.sh
source "$(dirname "$0")/build-env.sh"
need npm "Node.js"
need makensis "brew install makensis"
export PATH="/opt/homebrew/opt/llvm/bin:$PATH"
need clang-cl "brew install llvm"
triple=x86_64-pc-windows-msvc
rustup target list --installed | grep -qx $triple || rustup target add $triple

deps
sh scripts/windows-env.sh npm run package -- --bundles nsis --target $triple -- --locked

rel="target/$triple/release"
mkdir -p "$out/windows"
cp "$rel"/bundle/nsis/*_"${ver}"_x64-setup.exe "$out/windows/"

dir="Mugs-${ver}-windows-x64"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/$dir"
# The RDP process must sit next to the program (rdp::exe looks there).
cp "$rel/mugs.exe" "$rel/mugs-rdp.exe" "$tmp/$dir/"
cat > "$tmp/$dir/CZYTAJ.txt" <<EOF
Mugs $ver dla Windows 10/11 (64-bit), wersja przenośna.

Uruchom mugs.exe. Oba pliki .exe muszą zostać w tym samym folderze
(mugs-rdp.exe obsługuje pulpit zdalny RDP).

Wymagany Microsoft Edge WebView2 (jest w Windows 10 i 11).

Program nie jest podpisany cyfrowo, więc Windows SmartScreen może ostrzec przy
pierwszym uruchomieniu: "Więcej informacji" -> "Uruchom mimo to".
EOF
rm -f "$out/windows/$dir.zip"
(cd "$tmp" && zip -qr "$dir.zip" "$dir")
mv "$tmp/$dir.zip" "$out/windows/"
done_msg windows
