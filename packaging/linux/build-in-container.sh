#!/usr/bin/env bash
# Runs inside the image from packaging/linux/Containerfile (started by scripts/build-linux.sh):
# copies the read-only source from /src to /build, builds .deb and .AppImage and copies them to /out.
set -euo pipefail
case "$TARGET" in
  amd64) triple=x86_64-unknown-linux-gnu gnu=x86_64-linux-gnu ;;
  arm64) triple=aarch64-unknown-linux-gnu gnu=aarch64-linux-gnu ;;
esac

# Own copy of the source, so node_modules and target are Linux ones and stay between runs.
rsync -a --delete --exclude .git --exclude target --exclude node_modules --exclude wydanie \
  --exclude .claude --exclude ui/dist --exclude crates/app/binaries /src/ /build/
cd /build
npm ci --no-audit --no-fund

if [ "$(dpkg --print-architecture)" != "$TARGET" ]; then
  t=${triple//-/_}
  T=$(echo "$t" | tr "[:lower:]" "[:upper:]")
  export "CC_$t=$gnu-gcc" "CXX_$t=$gnu-g++" "AR_$t=$gnu-ar" "CARGO_TARGET_${T}_LINKER=$gnu-gcc"
  export PKG_CONFIG_ALLOW_CROSS=1 "PKG_CONFIG_LIBDIR_$t=/usr/lib/$gnu/pkgconfig:/usr/share/pkgconfig"
fi
# linuxdeploy (AppImage) is itself an AppImage; FUSE is not available in the container.
export APPIMAGE_EXTRACT_AND_RUN=1

bundle="target/$triple/release/bundle"
npm run package -- --bundles deb --target "$triple" -- --locked
cp "$bundle"/deb/*_"${VERSION}"_*.deb /out/
# Separately, so a failed AppImage still leaves the .deb. linuxdeploy runs here under QEMU
# when cross-building, and has failed that way (0.5.1-rc.1, x64 from Apple silicon).
npm run package -- --bundles appimage --target "$triple" -- --locked
cp "$bundle"/appimage/*_"${VERSION}"_*.AppImage /out/
