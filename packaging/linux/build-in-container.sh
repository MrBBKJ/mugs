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
  --exclude .claude --exclude ui/dist --exclude crates/app/binaries --exclude .cache /src/ /build/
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
# Tauri keeps linuxdeploy and its plugins here, in the volume, so they are fetched once.
export XDG_CACHE_HOME=/build/.cache

bundle="target/$triple/release/bundle"
npm run package -- --bundles deb --target "$triple" -- --locked
cp "$bundle"/deb/*_"${VERSION}"_*.deb /out/
# Separately, so a failed AppImage still leaves the .deb.
appimage() { npm run package -- --bundles appimage --target "$triple" -- --locked; }
if [ "$(dpkg --print-architecture)" != "$TARGET" ]; then
  # Cross-building, linuxdeploy and its plugin (AppImages) run under QEMU. An AppImage marks
  # itself with "AI\x02" at bytes 8-10 of its ELF header, where the QEMU binfmt handler wants
  # zeros, so the kernel refuses to run it ("Exec format error"; 0.5.1-rc.1 to 0.5.3). Clearing
  # the mark does not change how it runs. Tauri downloads them on the first try, so: clear what is
  # in the cache, try, and on a failure clear what that try fetched and try once more.
  unmark() {
    find "$XDG_CACHE_HOME/tauri" -name '*.AppImage' -type f 2>/dev/null | while read -r f; do
      if [ "$(od -An -c -j8 -N2 "$f" | tr -d ' ')" = AI ]; then
        printf '\0\0\0' | dd of="$f" bs=1 seek=8 count=3 conv=notrunc status=none
      fi
    done
  }
  unmark
  appimage || { unmark; appimage; }
else
  appimage
fi
cp "$bundle"/appimage/*_"${VERSION}"_*.AppImage /out/
