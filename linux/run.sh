#!/usr/bin/env bash
# Starts the game with larp under Steam's Proton Experimental, on the system's AMD driver.
#
#   GAME_DIR=<your game's folder> ./run.sh
#
# Settings, each optional (the launcher sets them; see docs/environment-variables.md for all):
#   LARP_RESOLUTION=2560x1440      the output (default the title's)
#   LARP_FRAME_RATE=30|40|60|120|240 the frame cap (240: no limit in practice)
#   LARP_UPSCALER=off|fsr          off: the title's own; fsr: AMD FSR (4 on RDNA 4, else 3.1)
#   LARP_UPSCALER_SCALE=0.667      render size with FSR (native 1, quality 0.667, performance 0.5)
#   LARP_FRAME_GENERATION=off|2x   FSR frame generation (needs LARP_UPSCALER=fsr)
#   LARP_PERF_OVERLAY=1            the numbers in the top left (default off; F3 shows and hides it)
#   LARP_PANEL_STYLE=slaktarn|larp SlaktarnVI's box (default) or larp's own panel
#   LARP_DISPLAY_MODE=windowed|borderless|fullscreen
#   SECS=<seconds>                 stop after that long (tests)
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
fail() { printf 'larp-linux: %s\n' "$*" | tee -a "${LOG:-/dev/null}" >&2; exit 1; }
STORE="${LARP_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/larp-linux}"
mkdir -p "$STORE/cache" "$STORE/data" "$STORE/logs"
LOG="${LOG:-$STORE/logs/larp.log}"
[ -f "$LOG" ] && mv -f -- "$LOG" "${LOG%.log}-previous.log"

exe="${LARP_EXE:-$ROOT/target/x86_64-pc-windows-msvc/release/larp.exe}"
[ -f "$exe" ] || fail "larp is not built yet: run linux/setup-build.sh ($exe)"
replace="$ROOT/target/shader-replace"
[ -d "$replace" ] || fail "no replacement shaders: run linux/setup-build.sh ($replace)"
fsr="$HERE/keep/fidelityfx"

gamedir="${GAME_DIR:-}"
[ -n "$gamedir" ] && [ -d "$gamedir" ] || fail "the game's folder is not there: '${gamedir}' (GAME_DIR=)"
gamedir="$(cd "$gamedir" && pwd)"
game="$(find "$gamedir" -maxdepth 1 -type f -iname '*.exe' -size +4096k -printf '%s\t%p\n' 2>/dev/null | sort -rn | head -1 | cut -f2-)"
[ -n "$game" ] || fail "no game executable in its folder: $gamedir"

# Enough free memory, or the game is stopped, not the PC.
free_mb="$(awk '/^MemAvailable/{print int($2/1024)}' /proc/meminfo)"
cap="${MEM_MB:-$((free_mb - 4096))}"
(( cap >= 8000 )) || fail "not enough free memory: $free_mb MB (12 GB or more are needed)"

win() { printf 'Z:%s' "${1//\//\\}"; }
export LARP_CACHE_DIR="$(win "$STORE/cache")" LARP_DATA_DIR="$(win "$STORE/data")"
export LARP_SHADER_REPLACE="$(win "$replace")"
[ -d "$fsr" ] && export LARP_FSR_PATH="$(win "$fsr")"
# Proton's D3D12 is vkd3d-proton: no Agility SDK. The numbers shown.
# The window mode, the input and the button icons are the game's own files' (its settings menu and
# the launcher write them there), so they are not set here: a variable would fix them.
export LARP_AGILITY="${LARP_AGILITY:-0}"
export LARP_PERF_OVERLAY="${LARP_PERF_OVERLAY:-0}" LARP_NO_ADVISOR="${LARP_NO_ADVISOR:-1}"
# SlaktarnVI's numbers box in the top left (LARP_PANEL_STYLE=larp: larp's own panel).
export LARP_PANEL_STYLE="${LARP_PANEL_STYLE:-slaktarn}"
# A freeze the title's watchdog ends (no frame for 30 s) prints every thread's stack in the log:
# what it was stuck in. Costs nothing until then.
export LARP_STACKS_AT_KILL="${LARP_STACKS_AT_KILL:-1}"
# The user's own keys (the launcher's "Edit my keys"), when there are any.
if [ -f "$STORE/controls.ini" ]; then
    export LARP_CONTROLS_INI="${LARP_CONTROLS_INI:-$(win "$STORE/controls.ini")}"
fi
export VICTORY_EXE="$exe" PATCHED=0 PREFIX="${PREFIX:-$STORE/prefix}"
export MESA_SHADER_CACHE_DIR="${MESA_SHADER_CACHE_DIR:-$STORE/mesa-cache}" VKD3D_SHADER_CACHE_PATH="${VKD3D_SHADER_CACHE_PATH:-$STORE/vkd3d-cache}"
mkdir -p "$MESA_SHADER_CACHE_DIR" "$VKD3D_SHADER_CACHE_PATH"

# The console: CONSOLE when set, else the settings menu's choice (System tab), else Series X (larp's
# own default). Passed always, it fixed the menu's row (issue 12).
run=(bash "$HERE/proton-run.sh" run "$game" --execute ${CONSOLE:+--console "$CONSOLE"})
[ -n "${SECS:-}" ] && run=(timeout "$SECS" "${run[@]}")
if command -v systemd-run >/dev/null && systemctl --user is-active -q default.target 2>/dev/null; then
    run=(systemd-run --user --scope --collect -q -p "MemoryMax=${cap}M" -p MemorySwapMax=2G -- "${run[@]}")
fi
# The card and processor, once a second, beside the log.
[ "${NO_HW_LOG:-0}" = 1 ] || python3 -I "$HERE/hw-log.py" "${LOG%.log}-hw.tsv" 300 >/dev/null 2>&1 &
rc=0
"${run[@]}" 2>&1 | sed -u 's/\x1b\[[0-9;]*m//g' | tee -a "$LOG" || rc=$?

source "$HERE/proton-compat.sh"
if larp_log_no_first_frame "$LOG"; then
    {
        echo 'larp-linux: the runtime stalled before the first frame; see the Proton path above.'
        echo 'If this happened on Proton Experimental, try GE-Proton 11-16 or newer (set PROTON to its folder).'
    } | tee -a "$LOG" >&2 || true
fi
exit "$rc"
