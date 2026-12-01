#!/bin/bash
# Run the game with the RX 7900 XTX fork (victory7900/, branch linux) under
# Proton, from your saves in victory-data/, with the settings of the fork's own
# scripts/play.ps1.
#   ./run-7900.sh               the fork's play settings   (log: 7900.log)
#   SAFE=1 ./run-7900.sh        without the newest, faster ways (play.ps1 -Safe)
#   RT=1 ./run-7900.sh          the title's ray-traced indirect light (about a third slower)
#   SECS=480 ./run-7900.sh      stop after 480 s (unattended tests)
#   LOG=x.log                   another log file
#   CONSOLE=series-s            run as that console (lighter settings, lower resolution)
#   WALK=150-300                walk (5 s forward, 5 s back, repeated) from 150 s to 300 s
#   HOLD="500-560:C 520-524:A"  keys held over those seconds (C: right trigger, Z: left)
#   VICTORY_PANEL=0             without the on-screen panel (fps and frame parts)
#   MESA_PREFIX=~/mesa-main/prefix   RADV from that prefix (a Mesa build of your own, Vulkan only)
# Proton: VICTORY_PIPELINE_WAIT_MS=30 (the fork waits up to 500 ms a frame for
# pipelines; under Proton a few are never made, and every frame waited all 500).
# VICTORY_PIPELINE_BOOK=1 writes down the pipelines the title creates, for
#   ./run-victory.sh warm --used  (builds them ahead, between runs).
# Unplug the controller for the first 40 s so the intro is skipped.
cd "$(dirname "$0")"
# No core dumps: a crash of the ~20 GB game process froze the PC while systemd-coredump wrote it (11-30).
ulimit -c 0
# Caches and saves: beside this script, or outside VIctory's source tree when
# it lies in one (as run-victory.sh decides).
if [ -e "$PWD/../.victory-root" ]; then
    STORE="${VALHALLA_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/valhalla}"
else
    STORE="$PWD"
fi
# The log of the run before is kept beside this one's. What stops a start is
# said in the log as well as on the terminal: the launcher shows the log.
LOG="${LOG:-7900.log}"
[ -f "$LOG" ] && mv -f -- "$LOG" "${LOG%.log}-previous.log"
fail() {
    printf 'VALHALLA: %s\n' "$*" | tee -a "$LOG" >&2
    echo "exit 1" >> "$LOG"
    exit 1
}
# SKIP_INTRO=0: no Enter presses in the first 40 s (they skip the intro).
keys=""
if [ "${SKIP_INTRO:-1}" = 1 ]; then
    keys=$(for t in $(seq 8 2 40) ${EXTRA_KEYS:-}; do printf '%s:Enter,' "$t"; done); keys=${keys%,}
fi
# WALK=<from>-<to>: walk 5 s forward (W), 5 s back (S), over and over, all
# that time: the character stays where it is (unattended tests while walking).
if [ -n "${WALK:-}" ]; then
    from=${WALK%-*}; to=${WALK#*-}
    for ((t = from; t < to; t += 10)); do keys+=",$t-$((t + 5)):W,$((t + 5))-$((t + 10)):S"; done
    keys=${keys#,}
fi
# HOLD="<from>-<to>:<key> ...": keys held over those seconds.
for h in ${HOLD:-}; do keys+=",$h"; done
keys=${keys#,}
# scripts/play.ps1's settings.
extra=(VICTORY_TEXTURE_NO_WAIT=1 VICTORY_RELAY=2 VICTORY_WIDE_BACK=1 VICTORY_CARD_REHASH_RUNS=1
       VICTORY_JOIN_COPIES=1 VICTORY_INDIRECT_WINDOW=1 VICTORY_RELAY_COPY=1 VICTORY_CARD_STEPS=2
       VICTORY_INDIRECT_BATCH=2 VICTORY_MAP_THREADS=1 VICTORY_TITLE_PRIORITIES=0 VICTORY_CARD_AWAKE="${VICTORY_CARD_AWAKE:-1}"
       VICTORY_SHOW_AFTER=1 VICTORY_AMBIENT="${VICTORY_AMBIENT:-0.8}" VICTORY_D3D12_DRED="${VICTORY_D3D12_DRED:-light}"
       VICTORY_PORT_DESCRIPTORS=1 VICTORY_PORT_CONSTANTS="${VICTORY_PORT_CONSTANTS:-1}" VICTORY_PORT_PRIVATE=1
       VICTORY_FRAME_INTERVAL_MS="${VICTORY_FRAME_INTERVAL_MS:-16.667}" VICTORY_PORT_CBV="${VICTORY_PORT_CBV:-1}"
       VICTORY_OUTPUT="${VICTORY_OUTPUT:-2560x1440}")
if [ "${SAFE:-0}" = 1 ]; then
    # (The learning stays: without it characters are stretched to a point, which no one wants of
    # a safe mode.)
    extra+=(VICTORY_UNDER_WIDE=0 VICTORY_LAND_ECHO=0 VICTORY_PORT_GUARD=0 VICTORY_CARD_STEPS_LEARN=1)
else
    # Renderer port 6 (the guards' lock shared by faults and refreshes) is on by default since
    # 2026-11-30: about -2 ms, 0 missed writes by the exact check (STATUS.md). VICTORY_PORT_GUARD=0: off.
    # avatarmanz#434 (card steps learn the places the title writes after sending, and
    # submissions reading them wait: against stretched characters): on. Off, a third of
    # the frames of the boat cutscene had a character's face, hair or clothes stretched to
    # a point (run ab2, 17 of 52 screen shots); on, none of 40 (run cs1). It costs about
    # 6 ms a frame there (19.5 against 22.2 fps): =0 for the speed without it.
    # Windows of title memory in card memory the CPU maps (resizable BAR), not in the PC's RAM,
    # which the card reads over the bus: 1536 MB, -4.5 ms a frame (four runs standing still,
    # 58.3 57.6 without, 53.8 53.1 with; 2048 the same, 3072 leaves textures no room). Only
    # while a fifth of the card is free. Run m3 showed black strips along shorelines (another
    # fix since): not seen again, a shore not looked at yet. =0: none.
    extra+=(VICTORY_THIN=1 VICTORY_JOIN_PARTS=8 VICTORY_UPLOAD_AHEAD=1 VICTORY_CARD_STEPS_LEARN="${VICTORY_CARD_STEPS_LEARN:-1}"
            VICTORY_WINDOWS_BAR_MB="${VICTORY_WINDOWS_BAR_MB:-1536}"
            # The title's render-target pool (2.2 GB) left to the GPU: no guards, copies or
            # landing for it. -4 ms (53.3 -> 49.1, 49.6); nothing on the CPU touched it in 2
            # minutes walking (STATUS.md, 2026-11-30). =0: copied back as before.
            VICTORY_GPU_ONLY="${VICTORY_GPU_ONLY:-1}")
fi
# RT=1: the title's ray-traced indirect light and reflections; rooms lit only by bounced
# light keep a band of the stand-in's light (VICTORY_AMBIENT_RT, upstream's -RayTracing).
[ "${RT:-0}" = 1 ] && extra+=(VICTORY_BVH_BUILDER=1 VICTORY_AMBIENT_RT="${VICTORY_AMBIENT_RT:-0.7,1.5}")
# PATCHED=1 (default): our copy of Proton Experimental whose wineserver finds
# views by address (keep/wineserver-view-tree.patch); PATCHED=0: Steam's own.
if [ "${PATCHED:-1}" = 1 ] && [ -x "$PWD/proton-patched/files/bin/wineserver" ]; then
    export PROTON="${PROTON:-$PWD/proton-patched}"
fi
# MESA_PREFIX=<prefix>: RADV from that prefix (a Mesa build of your own, Vulkan only) for
# this run only. (The ICD's name has the processor in it or not, by Mesa's version.)
if [ -n "${MESA_PREFIX:-}" ]; then
    export VK_DRIVER_FILES="$MESA_PREFIX/share/vulkan/icd.d/radeon_icd.x86_64.json"
    [ -f "$VK_DRIVER_FILES" ] || VK_DRIVER_FILES="$MESA_PREFIX/share/vulkan/icd.d/radeon_icd.json"
    [ -f "$VK_DRIVER_FILES" ] || fail "MESA_PREFIX: no radeon_icd.x86_64.json or radeon_icd.json in $MESA_PREFIX/share/vulkan/icd.d"
fi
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
# GAME_DIR: the game's folder (its own files; default game/ beside this script).
gamedir="${GAME_DIR:-$PWD/game}"
[ -d "$gamedir" ] || fail "the game's folder is not there: $gamedir (choose it in the launcher's settings, or GAME_DIR=)"
if why="$(folder_fault "$gamedir")"; then fail "$why ($gamedir)"; fi
# GAME_EXE: the executable's file name; without it, the folder's biggest one.
if [ -n "${GAME_EXE:-}" ]; then
    game="$gamedir/$GAME_EXE"
    [ -f "$game" ] || fail "no $GAME_EXE in the game's folder (GAME_EXE names it)"
else
    game="$(find "$gamedir" -maxdepth 1 -type f -iname '*.exe' -size +4096k -printf '%s\t%p\n' 2>/dev/null | sort -rn | head -1 | cut -f2-)"
    [ -n "$game" ] || fail "no executable in the game's folder (or set GAME_EXE to its name): $gamedir"
fi
run=(./run-victory.sh run "$game" --execute)
# CONSOLE=series-s: the title believes it runs on that console (its lighter settings).
[ -n "${CONSOLE:-}" ] && run+=(--console "$CONSOLE")
# The program: bin/valhalla.exe in a package, else this tree's build.
exe="$PWD/bin/valhalla.exe"
for built in "$PWD/target-7900/x86_64-pc-windows-msvc/diag" "$PWD/../target/x86_64-pc-windows-msvc/diag" \
             "$PWD/../target/x86_64-pc-windows-msvc/release" "$PWD/../target/diag" "$PWD/../target/release"; do
    [ -f "$exe" ] || exe="$built/valhalla.exe"
done
exe="${EXE:-$exe}"
[ -f "$exe" ] || fail "Valhalla is not built yet: no $exe (README, step 1)"
# GPU and CPU once a second beside the game's log: <log>-hw.tsv (hw-log.py,
# read-only; ends with the game).
# NO_HW_LOG=1: without it.
hwlog="$LOG"
[ "${NO_HW_LOG:-0}" = 1 ] || python3 -I "$PWD/hw-log.py" "${hwlog%.log}-hw.tsv" 180 >/dev/null 2>&1 &
[ -n "${SECS:-}" ] && run=(timeout "$SECS" "${run[@]}")
# A setting already in the environment (OVERRIDE, PLAY_EXTRA) wins over these defaults
# (before 2026-11-30 the defaults overwrote it: VICTORY_RELAY=0 and others never took).
kept=()
for kv in "${extra[@]}"; do k=${kv%%=*}; [ -n "${!k+x}" ] || kept+=("$kv"); done
extra=("${kept[@]}")
env "${extra[@]}" \
VICTORY_KEYS="$keys" \
VICTORY_PANEL="${VICTORY_PANEL:-1}" \
VICTORY_PIPELINE_WAIT_MS="${VICTORY_PIPELINE_WAIT_MS:-30}" \
VICTORY_PIPELINE_BOOK="${VICTORY_PIPELINE_BOOK:-1}" \
VICTORY_CACHE_DIR="${VICTORY_CACHE_DIR:-$STORE/victory-data/cache-7900}" \
VICTORY_EXE="$exe" \
VICTORY_GAME_DIR="Z:${gamedir//\//\\}" \
    "${run[@]}" 2>&1 | sed -u 's/\x1b\[[0-9;]*m//g' >> "$LOG"
rc=${PIPESTATUS[0]}
# 53: Wine could not load the program. What it was missing, into the log.
[ "$rc" = 53 ] && VICTORY_EXE="$exe" ./run-victory.sh diagnose >> "$LOG" 2>&1
# (What stopped it, if a script of ours did, also where it was started from.)
grep -a '^VALHALLA: ' "$LOG" >&2
echo "exit $rc" >> "$LOG"
exit "$rc"
