#!/usr/bin/env bash
# Compile-verify Even's Windows target from macOS/Linux, WITHOUT a Windows machine.
#
# Why: the release matrix builds Windows on paid runners, and a Windows-only
# compile error is not visible until ~25 minutes in, twice (x64 + arm64).
# v0.0.28-beta burned two of those on a single `#[cfg(unix)]` that was missing
# from a portable-pty call. This catches that class of bug in ~30 seconds.
#
# One-time setup:
#   rustup target add x86_64-pc-windows-msvc
#   brew install llvm                # clang-cl, llvm-lib, llvm-rc
#   cargo install xwin
#   xwin --accept-license splat --output "$HOME/.xwin-sdk"   # ~630 MB of CRT/SDK headers
#
# Then just:  bash scripts/check-windows.sh
set -euo pipefail

XWIN="${XWIN_SDK:-$HOME/.xwin-sdk}"
LLVM="${LLVM_BIN:-/opt/homebrew/opt/llvm/bin}"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

[ -d "$XWIN/crt/include" ] || { echo "missing Windows SDK at $XWIN — see the setup notes at the top of this script" >&2; exit 2; }
[ -x "$LLVM/clang-cl" ] || { echo "missing clang-cl at $LLVM — brew install llvm" >&2; exit 2; }

export PATH="$LLVM:$PATH"
export CC_x86_64_pc_windows_msvc=clang-cl
export CXX_x86_64_pc_windows_msvc=clang-cl
export AR_x86_64_pc_windows_msvc=llvm-lib
# cc-rs splits on spaces, so the include paths must be joined to /imsvc.
CFL="--target=x86_64-pc-windows-msvc /imsvc$XWIN/crt/include /imsvc$XWIN/sdk/include/ucrt /imsvc$XWIN/sdk/include/um /imsvc$XWIN/sdk/include/shared"
export CFLAGS_x86_64_pc_windows_msvc="$CFL"
export CXXFLAGS_x86_64_pc_windows_msvc="$CFL"

# rusqlite pulls `bundled-sqlcipher-vendored-openssl`, which builds OpenSSL from
# source through perl — and openssl-src rejects a unix perl when targeting
# Windows. The real runner has a Windows perl and builds it fine. This is a
# type-check only, nothing is ever linked, so point openssl-sys at the host's
# headers and stub the import libraries it merely checks for the presence of.
STUB="${TMPDIR:-/tmp}/even-win-openssl-stub"
mkdir -p "$STUB/lib" "$STUB/include"
for n in libssl.lib ssl.lib libcrypto.lib crypto.lib; do : > "$STUB/lib/$n"; done
HOST_SSL="${OPENSSL_HEADERS:-/opt/homebrew/opt/openssl@3/include}"
[ -d "$STUB/include/openssl" ] || cp -R "$HOST_SSL/openssl" "$STUB/include/"
export OPENSSL_NO_VENDOR=1
export X86_64_PC_WINDOWS_MSVC_OPENSSL_NO_VENDOR=1
export X86_64_PC_WINDOWS_MSVC_OPENSSL_LIB_DIR="$STUB/lib"
export X86_64_PC_WINDOWS_MSVC_OPENSSL_INCLUDE_DIR="$STUB/include"

# Its own target dir: Windows artifacts must not evict the host build cache.
# Do not MOVE this directory between runs — tauri-build bakes absolute paths into
# its generated permission files, so a relocated cache fails with a confusing
# "failed to read plugin permissions". Delete it and rebuild instead.
export CARGO_TARGET_DIR="${WIN_TARGET_DIR:-$REPO/src-tauri/target-windows}"

cd "$REPO/src-tauri"
echo "checking x86_64-pc-windows-msvc ..."
cargo check --locked --target x86_64-pc-windows-msvc "$@"
