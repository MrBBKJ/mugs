# shellcheck shell=bash
# Shared setup for scripts/build-*.sh (sourced, not run). Moves to the project root, reads the
# version and puts the rustup toolchain and the macOS SDK first on this Mac.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -f Cargo.toml ] && [ -d crates/app ] || { echo "nie znaleziono katalogu projektu Mugs" >&2; exit 2; }

ver=$(sed -n 's/^  "version": "\(.*\)",$/\1/p' crates/app/tauri.conf.json | head -1)
out="wydanie/$ver"

if [ "$(uname)" = Darwin ]; then
  # rustup's own toolchain (it has the extra targets), not a cargo that Homebrew put on PATH.
  export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/opt/homebrew/bin:$PATH"
  sdk=/Library/Developer/CommandLineTools/SDKs/MacOSX26.5.sdk
  [ -d "$sdk" ] || sdk=$(xcrun --show-sdk-path)
  export SDKROOT="${SDKROOT:-$sdk}"
fi

need() { command -v "$1" >/dev/null || { echo "brak programu: $1 ($2)" >&2; exit 2; }; }
deps() { [ -d node_modules ] || npm ci --no-audit --no-fund; }
done_msg() { echo; echo "gotowe: $(cd "$out" && pwd)/$1"; ls -lh "$out/$1"; }
