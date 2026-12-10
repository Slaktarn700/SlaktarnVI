#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/../proton-compat.sh"

work=$(mktemp -d)
# Remove only the two known fixtures and optional DLL placeholders.
cleanup() {
    local resolved
    resolved=$(realpath -- "$work") || return
    [[ "$resolved" == "$work" && -n "${work##*/}" ]] || return
    rm -f -- "$work/user.reg" "$work/larp.log" "$work/amd_fidelityfx_loader_dx12.dll" \
        "$work/amd_fidelityfx_framegeneration_dx12.dll"
    rmdir -- "$work"
}
trap cleanup EXIT

expect_false() {
    if "$@"; then printf 'unexpected success: %s\n' "$*" >&2; exit 1; fi
}

cat > "$work/user.reg" <<'REG'
[Software\\Wine\\AppDefaults\\larp.exe] 123
"one"="x"
"two"="x"
"three"="x"
"four"="x"
"Version"="win11"
[Software\\Wine\\AppDefaults\\other.exe] 456
"Version"="win10"
REG
larp_has_win11_appdefault "$work/user.reg" LARP.EXE
expect_false larp_has_win11_appdefault "$work/user.reg" other.exe
expect_false larp_has_win11_appdefault "$work/user.reg" missing.exe

unset LARP_WIN11 LARP_WINE_WIN11
expect_false larp_wants_win11 "$work"
touch "$work/amd_fidelityfx_loader_dx12.dll"
expect_false larp_wants_win11 "$work"
touch "$work/amd_fidelityfx_framegeneration_dx12.dll"
larp_wants_win11 "$work"
LARP_WINE_WIN11=0 expect_false larp_wants_win11 "$work"
LARP_WIN11=0 LARP_WINE_WIN11=1 expect_false larp_wants_win11 "$work"
LARP_WINE_WIN11=1 larp_wants_win11 "$work/missing"

expect_false larp_log_no_first_frame "$work/larp.log"
printf '%s\n' 'stall: no frame begun for 30 s (frame 12)' > "$work/larp.log"
expect_false larp_log_no_first_frame "$work/larp.log"
printf '%s\r\n' 'stall: no frame begun for 30 s (frame 1)' >> "$work/larp.log"
larp_log_no_first_frame "$work/larp.log"
printf '%s\n' 'swap chain: presenting to a window' >> "$work/larp.log"
expect_false larp_log_no_first_frame "$work/larp.log"

printf 'Proton compatibility checks passed\n'
