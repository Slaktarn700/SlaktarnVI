#!/usr/bin/env bash
# Runs a Windows exe (larp.exe) under Proton's Wine, with
# vkd3d-proton (D3D12) and DXVK (DXGI) from the Proton build.
#
#   ./run-victory.sh config
#   ./run-victory.sh run "$PWD/game/<title>.exe" --execute
#   VICTORY_EXE=/path/to/other.exe ./run-victory.sh ...     (used as cargo runner)
#
# Linux paths in arguments are fine: Wine maps / to Z:\.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
# Where caches, saves and the Proton prefix go: ~/.local/share/larp-linux
# (LARP_HOME sets another), never inside the source tree.
STORE="${LARP_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/larp-linux}"
mkdir -p "$STORE"
# Proton Experimental: its vkd3d-proton (dxil-spirv) builds every pipeline of
# the title; GE-Proton11-11's emits invalid SPIR-V for some, which crashes RADV.
fail() { printf 'larp-linux: %s\n' "$*" >&2; exit 1; }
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
# (A patched copy beside these scripts first, whatever asks: Play and Prepare
# must use the same Proton, as they share the folder it sets up. PATCHED=0: not.)
if [[ -z "${PROTON:-}" && "${PATCHED:-1}" == 1 && -x "$HERE/proton-patched/files/bin/wine" && -x "$HERE/proton-patched/files/bin/wineserver" ]]; then
    PROTON="$HERE/proton-patched"
fi
PROTON="${PROTON:-$(find_proton || true)}"
[[ -n "$PROTON" ]] || fail "Proton Experimental was not found in Steam's libraries: install it in Steam (Library, Tools), or set PROTON to its folder"
[[ -x "$PROTON/files/bin/wine" ]] || fail "no files/bin/wine in the Proton folder: $PROTON"
# A realtime limit of 0, inherited from what started this (programs built on
# Electron, such as VS Code, leave it so): the kernel kills the game without a
# word the first time one of its threads asks for a realtime turn.
if [[ "${1:-}" == run && "$(sed -n 's/^Max realtime timeout *[^ ]* *\([^ ]*\).*/\1/p' /proc/self/limits 2>/dev/null)" == 0 ]]; then
    echo "larp-linux: this was started with a realtime limit of 0 (from VS Code or another Electron program?): the kernel may end the game without a word. Start it from a terminal of its own or the desktop's menu." >&2
fi
PREFIX="${PREFIX:-$STORE/proton-prefix-exp}"

# First run, another Proton (or a new version of it), or links into one that
# is gone: let Proton set the prefix up (installs vkd3d-proton / DXVK DLLs).
stamp="$PROTON $(cat "$PROTON/version" 2>/dev/null || true)"
sys32="$PREFIX/pfx/drive_c/windows/system32"
why=""
if [[ ! -f "$PREFIX/pfx/system.reg" ]]; then
    why="first start: Proton makes its folder (a minute or so)"
elif [[ -f "$PREFIX/valhalla-proton" && "$(cat "$PREFIX/valhalla-proton")" != "$stamp" ]]; then
    why="another Proton than last time: it sets its folder up again"
elif [[ -n "$(find "$sys32" -maxdepth 1 -xtype l -name '*.dll' -print -quit 2>/dev/null)" ]]; then
    why="its folder has links into a Proton that is gone: it is set up again"
fi
if [[ -n "$why" && "${1:-}" != *.exe ]]; then
    mkdir -p "$PREFIX"
    echo "larp-linux: $why" >&2
    STEAM_COMPAT_DATA_PATH="$PREFIX" \
    STEAM_COMPAT_CLIENT_INSTALL_PATH="${STEAM_COMPAT_CLIENT_INSTALL_PATH:-$HOME/.local/share/Steam}" \
    SteamAppId=0 SteamGameId=0 \
        timeout 600 python3 "$PROTON/proton" run cmd /c exit >"$PREFIX/first-start.log" 2>&1 || true
fi
[[ -f "$PREFIX/pfx/system.reg" && "${1:-}" != *.exe ]] && printf '%s\n' "$stamp" > "$PREFIX/valhalla-proton"
# Without Proton's Direct3D 12 in it the program has nothing to draw with.
[[ -f "$PREFIX/pfx/system.reg" && -f "$PREFIX/pfx/drive_c/windows/system32/d3d12core.dll" ]] ||
    fail "Proton's folder is not complete (no system.reg or d3d12core.dll in it): move it away and start again: $PREFIX (what Proton said: first-start.log in it)"

export WINEPREFIX="$PREFIX/pfx"
# FidelityFX frame generation needs Windows 11. Change only the runtime's
# AppDefaults entry, not the whole prefix, and only on a game launch.
source "$HERE/proton-compat.sh"
if [[ "${1:-}" == run && -n "${VICTORY_EXE:-}" ]]; then
    printf 'larp-linux: Proton: %s\n' "$PROTON"
fi
if [[ "${1:-}" == run && -n "${VICTORY_EXE:-}" ]] && larp_wants_win11 "$HERE/keep/fidelityfx"; then
    exe_name="$(basename "$VICTORY_EXE")"
    if ! larp_has_win11_appdefault "$WINEPREFIX/user.reg" "$exe_name"; then
        WINEDEBUG=-all timeout 120 "$PROTON/files/bin/wine" reg add "HKCU\\Software\\Wine\\AppDefaults\\$exe_name" \
            /v Version /t REG_SZ /d win11 /f >/dev/null 2>&1 || echo "larp-linux: could not tell Wine that $exe_name runs on Windows 11 (FSR 4's frame generation then falls back)" >&2
        WINEDEBUG=-all timeout 60 "$PROTON/files/bin/wineserver" -w 2>/dev/null || true
    fi
fi
export WINEDLLOVERRIDES="d3d12,d3d12core,dxgi,d3d11,d3d10core=n,b;${WINEDLLOVERRIDES:-}"
export WINEDEBUG="${WINEDEBUG:--all}"
export WINEFSYNC=1
# Keep vkd3d-proton's pipeline cache out of the working directory.
export VKD3D_SHADER_CACHE_PATH="${VKD3D_SHADER_CACHE_PATH:-$STORE/victory-data/vkd3d-cache}"
mkdir -p "$VKD3D_SHADER_CACHE_PATH"
# Where victory keeps saves / shader cache unless victory.toml says otherwise.
export VICTORY_DATA_DIR="${VICTORY_DATA_DIR:-$STORE/victory-data/data}"
export VICTORY_CACHE_DIR="${VICTORY_CACHE_DIR:-$STORE/victory-data/cache}"
# (Not for a path as Windows writes it, Z:\...: a folder of that name would be made here.)
for dir in "$VICTORY_DATA_DIR" "$VICTORY_CACHE_DIR"; do [[ "$dir" == ?:* ]] || mkdir -p "$dir"; done

# Microsoft's own shader compiler (keep/ms-d3d, from the Windows SDK package on
# nuget.org): Wine's lacks [RootSignature], ByteAddressBuffer methods and more,
# which the runtime's own shaders use. Copied next to the exe that runs.
MSD3D="${MSD3D:-$HERE/keep/ms-d3d}"
# What is wrong with a DLL (nothing: a whole 64-bit x86 one). The NuGet packages
# have the same names for x86, x64 and arm64 side by side.
dll_fault() {
    python3 -I - "$1" <<'PY'
import struct, sys
d = open(sys.argv[1], "rb").read()
try:
    pe = struct.unpack_from("<I", d, 0x3C)[0]
    if d[:2] != b"MZ" or d[pe:pe + 4] != b"PE\0\0":
        raise ValueError
    machine, n = struct.unpack_from("<HH", d, pe + 4)
    table = pe + 24 + struct.unpack_from("<H", d, pe + 20)[0]
    end = max(sum(struct.unpack_from("<II", d, table + 40 * i + 16)) for i in range(n))
except (ValueError, struct.error):
    print("is damaged or no DLL")
else:
    if machine != 0x8664:
        print({0x14C: "is a 32-bit one", 0xAA64: "is an ARM64 one"}.get(machine, "is for another processor") + ": the x64 folder's is needed")
    elif len(d) < end:
        print("is not whole (a download or unpacking that stopped?)")
PY
}
with_ms_d3d() {
    local dir; dir="$(dirname "$1")"
    for f in d3dcompiler_47.dll dxil.dll; do
        # (One put there since replaces an older copy beside the program.)
        if [[ -f "$MSD3D/$f" ]] && ! cmp -s "$MSD3D/$f" "$dir/$f"; then
            cp -f "$MSD3D/$f" "$dir/$f" || fail "could not copy $f beside the program: $dir"
        fi
    done
    for f in d3dcompiler_47.dll dxil.dll; do
        local fault=""
        [[ -f "$dir/$f" ]] && fault="$(dll_fault "$dir/$f")"
        [[ -z "$fault" ]] || fail "$f $fault. Put the right one into $MSD3D (README, step 2), and delete $dir/$f"
    done
    # Only the title needs them: the rest of what is run here does not stop.
    [[ "$2" == run ]] || return 0
    [[ -f "$dir/d3dcompiler_47.dll" ]] ||
        fail "d3dcompiler_47.dll is missing: the world would be black. Run setup-dlls.sh beside this script, or put it in $MSD3D (README)"
    # The version resource's text, UTF-16: 6.3.9600 knows no shader model 5.1.
    if LC_ALL=C grep -qaP '6\x00\.\x003\x00\.\x009\x006\x000\x000' "$dir/d3dcompiler_47.dll"; then
        fail "the d3dcompiler_47.dll in $MSD3D is the old 6.3.9600 one many games ship: the world would be black. Use the one of a Windows 10 or 11 SDK (10.0.x): setup-dlls.sh replaces it"
    fi
}
export WINEDLLOVERRIDES="d3dcompiler_47,dxil=n,b;${WINEDLLOVERRIDES:-}"
# Wine ends with 53 when it cannot load the program: says what it was missing.
diagnose() {
    local said
    said="$(WINEDEBUG=err+module timeout 60 "$PROTON/files/bin/wine" "$VICTORY_EXE" --version 2>&1 | sed -nE 's/.*(Library|Loading library) ([^ ]+) \(which is needed by.*/\2/p' | sort -u | tr '\n' ' ')" || true
    if [[ -n "$said" ]]; then
        printf 'larp-linux: Wine could not start the program: it could not load %s(Proton: %s; its folder: %s). Move that folder away (it is made again at the next start; saves are not in it), or let Steam verify Proton Experimental.\n' "$said" "$PROTON" "$PREFIX" >&2
    else
        printf 'larp-linux: Wine could not start the program (code 53), and says not why. Proton: %s; its folder: %s\n' "$PROTON" "$PREFIX" >&2
    fi
}
# Windows programs (Wine too) cannot open a folder whose name ends with a dot or a space or has
# one of these characters: the files look missing (issue 34). Says which name.
folder_fault() {
    local part rest="$1"
    while [ -n "$rest" ]; do
        part="${rest%%/*}"; [ "$part" = "$rest" ] && rest="" || rest="${rest#*/}"
        case "$part" in ''|.|..) continue ;; esac
        case "$part" in
            *.|*' ') printf 'the folder name "%s" ends with a dot or a space, which Windows programs cannot open: rename it without' "$part"; return 0 ;;
            *[\?\*\\\<\>\|\"]*) printf 'the folder name "%s" has a character Windows programs cannot open (one of ? * \\ < > | "): rename it without' "$part"; return 0 ;;
        esac
    done
    return 1
}
if [[ -n "${VICTORY_EXE:-}" ]]; then
    [[ -f "$VICTORY_EXE" ]] || fail "larp is not built yet: no $VICTORY_EXE (README, step 1)"
    if [[ "${1:-}" == diagnose ]]; then diagnose; exit 0; fi
    if [[ "${1:-}" == shaders && -n "${2:-}" ]] && why="$(folder_fault "$2")"; then fail "$why ($2)"; fi
    with_ms_d3d "$VICTORY_EXE" "${1:-}"
    # (The title is this process, for what stops it; the tools are waited for.)
    [[ "${1:-}" == run ]] && exec "$PROTON/files/bin/wine" "$VICTORY_EXE" "$@"
    rc=0; "$PROTON/files/bin/wine" "$VICTORY_EXE" "$@" || rc=$?
    [[ $rc -ne 53 ]] || diagnose
    exit "$rc"
elif [[ "${1:-}" == *.exe && -f "${1:-}" ]]; then
    with_ms_d3d "$1" test
    exec "$PROTON/files/bin/wine" "$@"          # cargo runner: first arg is the exe
else
    exec "$PROTON/files/bin/wine" "$HERE/../target/x86_64-pc-windows-msvc/release/larp.exe" "$@"
fi
