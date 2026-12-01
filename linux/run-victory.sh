#!/usr/bin/env bash
# Runs a Windows exe (victory.exe by default) under GE-Proton's Wine, with
# vkd3d-proton (D3D12) and DXVK (DXGI) from the Proton build.
#
#   ./run-victory.sh config
#   ./run-victory.sh run "$PWD/game/<title>.exe" --execute
#   VICTORY_EXE=/path/to/other.exe ./run-victory.sh ...     (used as cargo runner)
#
# Linux paths in arguments are fine: Wine maps / to Z:\.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
# Where caches, saves and the Proton prefix go: beside these scripts, unless
# they lie in VIctory's source tree (a clone of the repository: the runtime
# refuses game-derived output inside it), then ~/.local/share/valhalla
# (VALHALLA_HOME sets another).
if [[ -e "$HERE/../.victory-root" ]]; then
    STORE="${VALHALLA_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/valhalla}"
else
    STORE="$HERE"
fi
mkdir -p "$STORE"
# Proton Experimental: its vkd3d-proton (dxil-spirv) builds every pipeline of
# the title; GE-Proton11-11's emits invalid SPIR-V for some, which crashes RADV.
fail() { printf 'VALHALLA: %s\n' "$*" >&2; exit 1; }
# PROTON names one; else the first Proton Experimental of Steam's libraries
# (its own folder, a Flatpak's or a Snap's, and those on other drives).
find_proton() {
    local steam lib
    for steam in "$HOME/.steam/steam" "$HOME/.steam/root" "$HOME/.local/share/Steam" \
                 "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam" \
                 "$HOME/.var/app/com.valvesoftware.Steam/data/Steam" "$HOME/snap/steam/common/.local/share/Steam"; do
        [[ -d "$steam/steamapps" ]] || continue
        while IFS= read -r lib; do
            if [[ -x "$lib/steamapps/common/Proton - Experimental/files/bin/wine" ]]; then
                printf '%s\n' "$lib/steamapps/common/Proton - Experimental"; return 0
            fi
        done < <(printf '%s\n' "$steam"; sed -n 's/^[[:space:]]*"path"[[:space:]]*"\(.*\)"$/\1/p' "$steam/steamapps/libraryfolders.vdf" 2>/dev/null)
    done
    return 1
}
PROTON="${PROTON:-$(find_proton || true)}"
[[ -n "$PROTON" ]] || fail "Proton Experimental was not found in Steam's libraries: install it in Steam (Library, Tools), or set PROTON to its folder"
[[ -x "$PROTON/files/bin/wine" ]] || fail "no files/bin/wine in the Proton folder: $PROTON"
PREFIX="${PREFIX:-$STORE/proton-prefix-exp}"

# First run: let Proton build the prefix (installs vkd3d-proton / DXVK DLLs).
if [[ ! -f "$PREFIX/pfx/system.reg" ]]; then
    mkdir -p "$PREFIX"
    echo "VALHALLA: first start: Proton makes its folder (a minute or so)" >&2
    STEAM_COMPAT_DATA_PATH="$PREFIX" \
    STEAM_COMPAT_CLIENT_INSTALL_PATH="${STEAM_COMPAT_CLIENT_INSTALL_PATH:-$HOME/.local/share/Steam}" \
    SteamAppId=0 SteamGameId=0 \
        python3 "$PROTON/proton" run cmd /c exit >"$PREFIX/first-start.log" 2>&1 || true
fi
# Without Proton's Direct3D 12 in it the program has nothing to draw with.
[[ -f "$PREFIX/pfx/system.reg" && -f "$PREFIX/pfx/drive_c/windows/system32/d3d12core.dll" ]] ||
    fail "Proton's folder is not complete (no system.reg or d3d12core.dll in it): move it away and start again: $PREFIX (what Proton said: first-start.log in it)"

export WINEPREFIX="$PREFIX/pfx"
export WINEDLLOVERRIDES="d3d12,d3d12core,dxgi,d3d11,d3d10core=n,b;${WINEDLLOVERRIDES:-}"
export WINEDEBUG="${WINEDEBUG:--all}"
export WINEFSYNC=1
# Keep vkd3d-proton's pipeline cache out of the working directory.
export VKD3D_SHADER_CACHE_PATH="${VKD3D_SHADER_CACHE_PATH:-$STORE/victory-data/vkd3d-cache}"
mkdir -p "$VKD3D_SHADER_CACHE_PATH"
# Where victory keeps saves / shader cache unless victory.toml says otherwise.
export VICTORY_DATA_DIR="${VICTORY_DATA_DIR:-$STORE/victory-data/data}"
export VICTORY_CACHE_DIR="${VICTORY_CACHE_DIR:-$STORE/victory-data/cache}"
mkdir -p "$VICTORY_DATA_DIR" "$VICTORY_CACHE_DIR"

# Microsoft's own shader compiler (keep/ms-d3d, from the Windows SDK package on
# nuget.org): Wine's lacks [RootSignature], ByteAddressBuffer methods and more,
# which the runtime's own shaders use. Copied next to the exe that runs.
MSD3D="${MSD3D:-$HERE/keep/ms-d3d}"
with_ms_d3d() {
    local dir; dir="$(dirname "$1")"
    for f in d3dcompiler_47.dll dxil.dll; do
        # (One put there since replaces an older copy beside the program.)
        if [[ -f "$MSD3D/$f" ]] && ! cmp -s "$MSD3D/$f" "$dir/$f"; then
            cp -f "$MSD3D/$f" "$dir/$f" || fail "could not copy $f beside the program: $dir"
        fi
    done
    # Only the title needs them: the rest of what is run here does not stop.
    [[ "$2" == run ]] || return 0
    [[ -f "$dir/d3dcompiler_47.dll" ]] ||
        fail "d3dcompiler_47.dll is missing: the world would be black. Put it in $MSD3D (README, step 2)"
    # The version resource's text, UTF-16: 6.3.9600 knows no shader model 5.1.
    if LC_ALL=C grep -qaP '6\x00\.\x003\x00\.\x009\x006\x000\x000' "$dir/d3dcompiler_47.dll"; then
        fail "the d3dcompiler_47.dll in $MSD3D is the old 6.3.9600 one many games ship: the world would be black. Use the one of a Windows 10 or 11 SDK (10.0.x; README, step 2)"
    fi
}
export WINEDLLOVERRIDES="d3dcompiler_47,dxil=n,b;${WINEDLLOVERRIDES:-}"
if [[ -n "${VICTORY_EXE:-}" ]]; then
    with_ms_d3d "$VICTORY_EXE" "${1:-}"
    exec "$PROTON/files/bin/wine" "$VICTORY_EXE" "$@"
elif [[ "${1:-}" == *.exe && -f "${1:-}" ]]; then
    with_ms_d3d "$1" test
    exec "$PROTON/files/bin/wine" "$@"          # cargo runner: first arg is the exe
else
    exec "$PROTON/files/bin/wine" "$HERE/VIctory/target/x86_64-pc-windows-msvc/release/victory.exe" "$@"
fi
