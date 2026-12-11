#!/usr/bin/env bash
# Builds every version on this Mac: macOS (this Mac's CPU), Windows x64 and Linux x86_64,
# into wydanie/<version>/{macos,windows,linux}/ with SHA256SUMS. A failed part does not stop
# the rest; the summary lists it.
# shellcheck source=scripts/build-env.sh
source "$(dirname "$0")/build-env.sh"
failed=()
for part in mac windows linux; do
  echo; echo "######## $part ########"
  bash scripts/build-$part.sh || failed+=("$part")
done

if [ -d "$out" ]; then
  sums=$(cd "$out" && find . -type f ! -name SHA256SUMS ! -name .DS_Store | sort | xargs shasum -a 256)
  printf '%s\n' "$sums" > "$out/SHA256SUMS"
fi
echo; echo "wydanie: $(cd "$out" && pwd)"
(cd "$out" && find . -type f ! -name .DS_Store | sort)
[ ${#failed[@]} -eq 0 ] || { echo "nie udało się: ${failed[*]}"; exit 1; }
