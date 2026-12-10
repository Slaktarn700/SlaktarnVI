#!/bin/bash
# Makes SlaktarnVI.AppImage from a build of this repository:
#   linux/setup-build.sh   (larp.exe and its shaders in target/)
#   linux/setup-dlls.sh    (AMD FidelityFX in linux/keep/fidelityfx, Microsoft's compilers beside larp.exe)
#   linux/appimage/build.sh <downloads folder> [output folder]
# The downloads folder holds the files below, from their own releases; each must have the SHA-256
# given here, or nothing is made. Nothing is fetched by this script.
set -euo pipefail

here="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
root="$(cd "$here/../.." && pwd)"
dl="${1:?usage: build.sh <downloads folder> [output folder]}"
out="${2:-$root/dist}"
fail() { echo "build.sh: $*" >&2; exit 1; }

# name  sha256  (where it is from)
inputs=(
  # https://github.com/astral-sh/python-build-standalone/releases/tag/20261201
  "cpython-3.12.16+20261201-x86_64-unknown-linux-gnu-install_only.tar.gz ed82eead6b80ced86c75b6c7ecaa204e2dc4cb5b780eea0475f68414595afe55"
  # https://pypi.org/project/PySide6-Essentials/6.12.0/ , PySide6-Addons, shiboken6
  "pyside6_essentials-6.12.0-cp310-abi3-manylinux_2_34_x86_64.whl -"
  "pyside6_addons-6.12.0-cp310-abi3-manylinux_2_34_x86_64.whl 4ab38c0017f0453671a9313d3a53ca1c0e378924f54b07e596bcea94a9642391"
  "shiboken6-6.12.0-cp310-abi3-manylinux_2_34_x86_64.whl -"
  # https://github.com/AppImage/appimagetool/releases/tag/continuous (2026-11-06)
  "appimagetool-x86_64.AppImage e8c1169c4af66c3184d7ee110713d4be04befe671fa358e2c1591ee840553b03"
  # https://github.com/AppImage/type2-runtime/releases/tag/continuous (2026-10-19)
  "runtime-x86_64 617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46"
  # AMD's license page, FidelityFX SDK v2.4.0 docs/license.md
  "FidelityFX-license.md -"
  # Qt's license (the wheels carry none): the SPDX texts, https://spdx.org/licenses/LGPL-3.0-only.html
  "LGPL-3.0-only.txt -"
  "GPL-3.0-only.txt -"
  "LGPL-2.1-or-later.txt -"
)
for line in "${inputs[@]}"; do
  read -r name sum <<<"$line"
  [[ -f "$dl/$name" ]] || fail "missing $dl/$name"
  [[ "$sum" == - ]] && sum="$(sed -n "s/^$name //p" "$here/SHA256SUMS")"
  [[ -n "$sum" ]] || fail "no SHA-256 for $name"
  echo "$sum  $dl/$name" | sha256sum -c --quiet - || fail "$name: SHA-256 is not $sum"
done

release="$root/target/x86_64-pc-windows-msvc/release"
for f in "$release/larp.exe" "$release/d3dcompiler_47.dll" "$release/dxil.dll" "$root/target/shader-replace" \
         "$root/linux/keep/fidelityfx/amd_fidelityfx_loader_dx12.dll" \
         "$root/linux/keep/fidelityfx/amd_fidelityfx_upscaler_dx12.dll" \
         "$root/linux/keep/fidelityfx/amd_fidelityfx_framegeneration_dx12.dll"; do
  [[ -e "$f" ]] || fail "missing $f (linux/setup-build.sh, then linux/setup-dlls.sh)"
done
version="$(sed -nE 's/.*None => "SLAKTARNVI ([^"]+)".*/\1/p' "$root/crates/larp-gpu/src/overlay/slaktarn.rs")"
[[ -n "$version" ]] || fail "no version in crates/larp-gpu/src/overlay/slaktarn.rs"

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
app="$work/SlaktarnVI.AppDir"
mkdir -p "$app/usr" "$app/app/linux/keep" "$app/app/target/x86_64-pc-windows-msvc/release" "$app/app/docs" "$app/licenses"

# Python, and PySide6 into its site-packages (wheels are zip files).
tar -xzf "$dl/cpython-3.12.16+20261201-x86_64-unknown-linux-gnu-install_only.tar.gz" -C "$app/usr"
site="$app/usr/python/lib/python3.12/site-packages"
for wheel in shiboken6 pyside6_essentials pyside6_addons; do
  python3 -I -c 'import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])' \
    "$dl/$wheel-6.12.0-cp310-abi3-manylinux_2_34_x86_64.whl" "$site"
done
# Qt's parts the launcher does not use (it uses Core, Gui, Widgets, Network, Multimedia, DBus and
# their plugins): left out, for size. The libraries kept are the wheels' own, unchanged.
for unused in WebEngine Pdf 3D Quick3D Charts DataVisualization Graphs Location Positioning Bluetooth Nfc \
              Sensors SerialPort SerialBus RemoteObjects Scxml TextToSpeech WebSockets HttpServer \
              WebChannel WebView SpatialAudio VirtualKeyboard Designer Help ShaderTools Quick Qml Lottie; do
  find "$site/PySide6" \( -name "*Qt6${unused}*" -o -name "Qt${unused}*" -o -name "*qt${unused,,}*" \) -prune \
    -exec rm -rf {} + 2>/dev/null || true
done
python3 -I - "$site" <<'EOF'
import sys
from pathlib import Path
site = Path(sys.argv[1])
for p in list(site.rglob("__pycache__")):
    __import__("shutil").rmtree(p, ignore_errors=True)
EOF

# SlaktarnVI: the launcher, the scripts, the program, its shaders and the DLLs.
cp -r "$root/linux/launcher" "$app/app/linux/launcher"
rm -rf "$app/app/linux/launcher/__pycache__" "$app/app/linux/launcher/test_valhalla.py"
for f in run.sh proton-run.sh proton-compat.sh hw-log.py valhalla.sh; do cp "$root/linux/$f" "$app/app/linux/$f"; done
cp -r "$root/linux/keep/fidelityfx" "$app/app/linux/keep/fidelityfx"
cp "$release/larp.exe" "$release/d3dcompiler_47.dll" "$release/dxil.dll" "$app/app/target/x86_64-pc-windows-msvc/release/"
cp -r "$root/target/shader-replace" "$app/app/target/shader-replace"
cp "$root/docs/controls.example.ini" "$app/app/docs/"
printf '%s\n' "$version" > "$app/app/VERSION"

# Licenses and the notice of what else is in it.
cp "$root/LICENSE" "$app/LICENSE"
cp "$here/THIRD-PARTY.md" "$app/THIRD-PARTY.md"
cp "$dl/FidelityFX-license.md" "$app/licenses/FidelityFX-license.md"
cp "$root/linux/keep/dxc/LICENSE-MS.txt" "$app/licenses/DXC-LICENSE-MS.txt"
cp "$root/linux/keep/dxc/LICENSE-LLVM.txt" "$app/licenses/DXC-LICENSE-LLVM.txt"
cp "$dl/LGPL-3.0-only.txt" "$app/licenses/Qt-LGPL-3.0.txt"
cp "$dl/GPL-3.0-only.txt" "$app/licenses/GPL-3.0.txt"
cp "$dl/LGPL-2.1-or-later.txt" "$app/licenses/FFmpeg-LGPL-2.1.txt"

# The AppImage's own parts.
cp "$here/AppRun" "$app/AppRun"
chmod +x "$app/AppRun" "$app/app/linux/"*.sh
cp "$here/slaktarnvi.desktop" "$app/slaktarnvi.desktop"
cp "$here/slaktarnvi.svg" "$app/slaktarnvi.svg"
ln -s slaktarnvi.svg "$app/.DirIcon"

mkdir -p "$out"
tool="$work/appimagetool"
cp "$dl/appimagetool-x86_64.AppImage" "$tool"
chmod +x "$tool"
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream --runtime-file "$dl/runtime-x86_64" \
  "$app" "$out/SlaktarnVI.AppImage" >"$work/appimagetool.log" 2>&1 || { cat "$work/appimagetool.log" >&2; fail "appimagetool failed"; }
echo "made $out/SlaktarnVI.AppImage (SlaktarnVI $version, $(du -h "$out/SlaktarnVI.AppImage" | cut -f1))"
