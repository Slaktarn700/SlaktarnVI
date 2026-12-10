#!/usr/bin/env bash
# Builds larp.exe on Linux: Rust (the version rust-toolchain.toml pins) through rustup, cargo-xwin
# (Microsoft's Windows SDK and C runtime for the cross build; it asks you to accept their license),
# and Microsoft's DirectX Shader Compiler for the replacement shaders, from its own GitHub release,
# checked against its SHA-256. Everything goes in your home folder (rustup, cargo) and in
# linux/keep/dxc; nothing is installed system-wide and no rights are asked for.
#
#   ./setup-build.sh          build (release)
#   ./setup-build.sh --check  say what there is, change nothing
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
fail() { printf 'larp-linux: %s\n' "$*" >&2; exit 1; }
CHECK=0
[[ "${1:-}" == --check ]] && CHECK=1

DXC_URL="https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.10.2611/linux_dxc_2026_11_25.x86_x64.tar.gz"
DXC_SHA="71ee050836a94a9086dd8dfae37c7aa82e7bec55743f4601c3c38d6fb648f005"
DXC_DIR="$HERE/keep/dxc"
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"

if (( CHECK )); then
    command -v rustup >/dev/null && echo "ok      rustup" || echo "missing rustup"
    command -v cargo-xwin >/dev/null && echo "ok      cargo-xwin" || echo "missing cargo-xwin"
    [[ -x "$DXC_DIR/bin/dxc" ]] && echo "ok      DXC" || echo "missing DXC"
    [[ -f "$ROOT/target/x86_64-pc-windows-msvc/release/larp.exe" ]] && echo "ok      larp.exe" || echo "missing larp.exe"
    exit 0
fi

# 1. Rust through rustup (its own installer, in your home folder).
if ! command -v rustup >/dev/null; then
    command -v curl >/dev/null || fail "curl is needed"
    echo "Installing Rust through rustup (https://rustup.rs) in your home folder"
    curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
fi
toolchain="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$ROOT/rust-toolchain.toml")"
[[ -n "$toolchain" ]] || fail "no channel in rust-toolchain.toml"
rustup toolchain install "$toolchain" --profile minimal --target x86_64-pc-windows-msvc

# 2. cargo-xwin, and the LLVM tools it uses (clang-cl, lld-link).
command -v cargo-xwin >/dev/null || cargo install --locked cargo-xwin
for tool in clang lld; do
    command -v "$tool" >/dev/null || command -v "ld.$tool" >/dev/null || echo "note: $tool not found; install your distribution's clang and lld if the build asks for them"
done

# 3. Microsoft's DirectX Shader Compiler (DXC), for the replacement shaders.
if [[ ! -x "$DXC_DIR/bin/dxc" ]]; then
    mkdir -p "$DXC_DIR"
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    echo "Fetching Microsoft's DXC: $DXC_URL"
    curl -fsSL -o "$tmp/dxc.tar.gz" "$DXC_URL"
    echo "$DXC_SHA  $tmp/dxc.tar.gz" | sha256sum -c --quiet - || fail "DXC's download does not match its SHA-256; nothing was kept"
    tar -xzf "$tmp/dxc.tar.gz" -C "$DXC_DIR"
fi
export DXC="$DXC_DIR/bin/dxc" LD_LIBRARY_PATH="$DXC_DIR/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
"$DXC" --version >/dev/null 2>&1 || fail "DXC does not start: $DXC"

# 4. The build. LARP_BUILD names the larp release this runtime is ported from; it is only
# printed (play.log's first line and SlaktarnVI's version line), never part of a cache key.
# Bump it with the next runtime port.
export LARP_BUILD="${LARP_BUILD:-v1.3.0-linux}"
cd "$ROOT"
cargo xwin build --locked --release -p larp --target x86_64-pc-windows-msvc
[[ -f "$ROOT/target/x86_64-pc-windows-msvc/release/larp.exe" ]] || fail "the build made no larp.exe"
[[ -d "$ROOT/target/shader-replace" ]] || fail "the build made no replacement shaders (target/shader-replace)"
echo "built: $ROOT/target/x86_64-pc-windows-msvc/release/larp.exe"
