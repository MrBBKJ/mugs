#!/usr/bin/env bash
# Builds the Linux packages (.deb and .AppImage) in a Podman container (Ubuntu 24.04) and puts
# them into wydanie/<version>/linux/:
#   scripts/build-linux.sh          x86_64 (ordinary PCs), cross-compiled
#   scripts/build-linux.sh arm64    ARM (Raspberry Pi 5, Linux VMs on Apple silicon)
# The first run builds the image (packaging/linux/Containerfile) and compiles everything, so it
# takes a while; the Podman volumes mugs-linux-<arch> and mugs-cargo keep the build between runs.
# Works with docker too: CONTAINER=docker scripts/build-linux.sh
# shellcheck source=scripts/build-env.sh
source "$(dirname "$0")/build-env.sh"
engine="${CONTAINER:-podman}"
need "$engine" "Podman Desktop"

case "${1:-x64}" in
  x64 | amd64) arch=amd64 ;;
  arm64) arch=arm64 ;;
  *) echo "użycie: $0 [x64|arm64]" >&2; exit 2 ;;
esac

image="mugs-build-linux-$arch"
"$engine" build --build-arg TARGET=$arch -t "$image" -f packaging/linux/Containerfile packaging/linux

mkdir -p "$out/linux"
"$engine" run --rm \
  -v "$PWD:/src:ro" \
  -v "$PWD/$out/linux:/out" \
  -v "mugs-linux-$arch:/build" \
  -v mugs-cargo:/usr/local/cargo/registry \
  -e TARGET=$arch -e VERSION="$ver" \
  "$image" bash /src/packaging/linux/build-in-container.sh
done_msg linux
