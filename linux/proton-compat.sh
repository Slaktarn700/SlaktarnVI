# Sourced by the Linux launch scripts; no side effects on import.

# Read the entire AppDefaults section: Wine may put Version after other values.
larp_has_win11_appdefault() {
    [[ -r "$1" ]] || return 1
    LARP_WINE_EXE_NAME="$2" awk '
        BEGIN { key = "[software\\\\wine\\\\appdefaults\\\\" tolower(ENVIRON["LARP_WINE_EXE_NAME"]) "]" }
        /^\[/ { inside = (index(tolower($0), key) == 1); next }
        inside && tolower($0) ~ /^"version"="win11"[[:space:]]*$/ { found = 1 }
        END { exit !found }
    ' "$1"
}

# Slaktarn's Linux launcher targets AMD. Leave the prefix alone without an
# FSR runtime unless the caller explicitly requests the existing override.
larp_wants_win11() {
    [[ "${LARP_WIN11:-1}" != 0 ]] || return 1
    case "${LARP_WINE_WIN11:-}" in
        1) return 0 ;;
        0) return 1 ;;
    esac
    [[ -f "$1/amd_fidelityfx_loader_dx12.dll" && -f "$1/amd_fidelityfx_framegeneration_dx12.dll" ]]
}

# Match the startup watchdog, not a stall after a frame has been presented.
larp_log_no_first_frame() {
    [[ -r "$1" ]] && grep -aqE 'stall: no frame begun for [0-9]+ s \(frame 1\)' "$1" \
        && ! grep -aqF 'swap chain: presenting' "$1"
}
