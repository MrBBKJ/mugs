#!/bin/sh
# Builds/checks for x86_64-pc-windows-msvc from Linux, with the MSVC CRT and Windows SDK
# fetched by `xwin splat --output ~/.xwin` (Microsoft's licence applies).
# Needs clang, lld and llvm (clang-cl, lld-link, llvm-lib) and a rustup toolchain with the target.
# Usage: scripts/windows-env.sh cargo clippy --target x86_64-pc-windows-msvc ...
set -eu
XWIN="${XWIN:-$HOME/.xwin}"
[ -d "$XWIN/sdk/include/ucrt" ] || { echo "Brak $XWIN (uruchom: xwin --accept-license splat --output $XWIN)" >&2; exit 1; }
inc="/imsvc$XWIN/crt/include /imsvc$XWIN/sdk/include/ucrt /imsvc$XWIN/sdk/include/um /imsvc$XWIN/sdk/include/shared"
export CC_x86_64_pc_windows_msvc=clang-cl CXX_x86_64_pc_windows_msvc=clang-cl AR_x86_64_pc_windows_msvc=llvm-lib
export CFLAGS_x86_64_pc_windows_msvc="-Wno-unused-command-line-argument $inc"
export CXXFLAGS_x86_64_pc_windows_msvc="$CFLAGS_x86_64_pc_windows_msvc"
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-Lnative=$XWIN/crt/lib/x86_64 -Lnative=$XWIN/sdk/lib/um/x86_64 -Lnative=$XWIN/sdk/lib/ucrt/x86_64"
# The rustup toolchain (has the Windows target), not the distribution's cargo.
export PATH="$HOME/.cargo/bin:$PATH"
exec "$@"
