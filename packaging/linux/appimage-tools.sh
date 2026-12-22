#!/usr/bin/env bash
# Puts the AppImage tools into Tauri's cache before Tauri can fetch them unchecked: pinned
# releases, SHA-256 checked (the "digest" field of the GitHub release API). Prints the path of the
# AppImage runtime, which the caller must export as LDAI_RUNTIME_FILE.
# Usage: appimage-tools.sh x86_64|aarch64
set -euo pipefail

arch=${1:?usage: appimage-tools.sh x86_64|aarch64}
case "$arch" in
  x86_64)
    apprun=f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f
    linuxdeploy=36a2d7e274d12e1050d0e9ecfe11d339ed54720b2bec464c286d53f8b07f5c62
    runtime=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
    ;;
  aarch64)
    apprun=072f17c0895a85c490282fe5395c5007e5fc75da727e553b3b8fb680feb11578
    linuxdeploy=556ab80baa98e600aa80f0dcedfb70bca0e1ce7e9f147fb345be3fcc3e91b2b1
    runtime=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
    ;;
  *) echo "appimage-tools: unsupported CPU $arch" >&2; exit 1 ;;
esac

# The file names below are those of the bundler inside this CLI version
# (tauri-bundler 2.11.1, linux/appimage/linuxdeploy.rs). Check them again on an update.
grep -q '"@tauri-apps/cli": "2\.13\.1"' "$(dirname "$0")/../../package.json" || {
  echo "appimage-tools: @tauri-apps/cli changed, update the pinned tools" >&2
  exit 1
}

dir=${XDG_CACHE_HOME:-$HOME/.cache}/tauri
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

fetch() { # url sha256 destination
  rm -f "$3"
  curl --proto '=https' -fsSL --retry 3 -o "$tmp" "$1"
  echo "$2  $tmp" | sha256sum -c --quiet - >&2
  install -D -m755 "$tmp" "$3"
}

tauri=https://github.com/tauri-apps/binary-releases/releases/download
fetch "$tauri/apprun-old/AppRun-$arch" "$apprun" "$dir/AppRun-$arch"
name=linuxdeploy-07333c6-$arch
fetch "$tauri/linuxdeploy-07333c6/linuxdeploy-$arch.AppImage" "$linuxdeploy" "$dir/$name/$name.AppImage"
# Otherwise appimagetool takes the runtime (the program at the start of every AppImage) from the
# moving "continuous" release. Not named *.AppImage: build-in-container.sh patches those.
fetch "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$arch" "$runtime" "$dir/type2-runtime-$arch"

# The output plugin only has a "continuous" release. An empty file that is not executable stops
# Tauri from downloading it, and linuxdeploy skips it for the plugin built into linuxdeploy itself.
plugin=$dir/linuxdeploy-plugin-appimage-$arch/linuxdeploy-plugin-appimage.AppImage
rm -f "$plugin"
install -D -m644 /dev/null "$plugin"

echo "$dir/type2-runtime-$arch"
