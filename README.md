# SlaktarnVI

**Valhalla, by Slaktarn**: a fork of [VIctory](Marvisak/VIctory), a
compatibility layer that runs an Xbox Series title natively on a PC from files you supply,
here tuned for **Linux under Proton on an AMD Radeon RX 9070 XT**.

**This repository contains no game files, code or assets, and no binaries built from them.**
You need your own legally obtained copy of the title. This project is not affiliated with or
endorsed by the title's developer or publisher, nor by Microsoft or AMD.

## Where it stands

Tested on one machine only (see below), with the launcher's **S70** preset:
2560x1440 output, FSR 4 Quality, frame generation on, the Series X profile.

Measured on 2026-11-29 **without ray tracing** (`RT=0`), three runs of six minutes from the
start of the title: the median frame in the world took 45 to 50 ms
of real rendering (20 to 22 fps, frame generation not counted). Scene cuts still drop to a few
fps for a second or more. The goal is a steady 30 real fps without ray tracing first, then with
it. The S70 preset turns ray tracing on, which costs a lot more: turn it off in the
launcher first, or run `OVERRIDE="RT=0" ./linux/s70.sh`.

Fixed since the first version: FSR black on cards without FSR 4 (the version asked for is made),
the old `d3dcompiler_47.dll` named in an error, a device removal on Windows (buffer views off 16
bytes), the frame recorder under vkd3d-proton, caches and saves outside the source folder, many
more shaders translated (translator 18), CPU work per frame lowered in many places, and an
optional dead zone for the sticks (`VICTORY_PAD_DEADZONE`, thanks to pmaho). Fixed before:
characters stretched to a point, textures picked by index left with old or empty bytes, a 3 fps
scene, trees and grass popping.

**Known problems**: coloured noise on some characters' faces or clothes, in some runs only;
vegetation on the water drawn black; squares low in the sky; a water glitch by the boat's
motors; textures that arrive late; the frame rate and the scene-cut hitch; ray tracing is slow
and has picture problems. Cards other than RDNA 4, NVIDIA, Intel and Windows are not tested
here: several fixes above come from their reporters.

The first run after a new build is slow for some seconds after loading: the driver builds
its pipeline cache for the changed executable. The second run is not.

## Tested system

| | |
|---|---|
| OS | CachyOS, kernel 7.3.5-2-cachyos |
| GPU | AMD Radeon RX 9070 XT (RDNA 4, gfx1201), 16 GB |
| GPU driver | **Mesa 26.3.1** (RADV, `vulkan-radeon 26.3.1-5`), Vulkan 1.4.363 |
| Firmware | `linux-firmware 20261019` |
| CPU | AMD Ryzen 7 9800X3D (8 cores) |
| RAM | 32 GB (30 GB usable); while it runs about 22 GB are in use in all |
| Proton | Proton Experimental `experimental-11.0-20261112`, with `linux/wineserver-view-tree.patch` |
| Rust | 1.98.1 (`rust-toolchain.toml`), target `x86_64-pc-windows-msvc`, `cargo-xwin 0.24.1` |
| Python | 3.14 with PySide6 6.12 (the launcher) |

Other AMD cards of RDNA 3 and 4 should work; FSR 4 needs RDNA 4. Nothing here was tested on
NVIDIA or Intel.

## What you need besides this repository

1. **Your own copy of the title** (its folder with the executable).
2. **Proton Experimental** from Steam. Recommended: rebuild its `wineserver` with
   `linux/wineserver-view-tree.patch` (finds memory views by address; without it streaming
   is much slower). Put that copy in `linux/proton-patched/` (it is used when it is there) or
   point `PROTON=` at it. Keep Steam's own copy untouched.
3. **Microsoft's shader compiler**, `d3dcompiler_47.dll` and `dxil.dll`, from the Windows
   SDK package on nuget.org (Wine's own compiler lacks what the runtime's shaders use), in
   `linux/keep/ms-d3d/`. The `d3dcompiler_47.dll` must be a Windows 10 or 11 SDK build
   (file version 10.0.x): the 6.3.9600 build many games ship knows no shader model 5.1, every
   shader of the runtime's own fails (`X3506: unrecognized compiler target 'cs_5_1'` in the
   log) and the world draws black under the interface.
4. **For FSR and frame generation**: `amd_fidelityfx_upscaler_dx12.dll` and
   `amd_fidelityfx_framegeneration_dx12.dll` from AMD's FidelityFX SDK 2.4
   (`Kits/FidelityFX/signedbin` in GPUOpen-LibrariesAndSDKs/FidelityFX-SDK), in
   `linux/keep/fidelityfx/`.
5. **Rust** with rustup (the toolchain file picks 1.98.1) and `cargo install cargo-xwin`
   (it downloads the Windows SDK headers and libraries on first use; set
   `XWIN_ACCEPT_LICENSE=1` once you have read Microsoft's license).

## Build

```bash
cargo xwin build --locked --release -p victory --bins --target x86_64-pc-windows-msvc
```

The build with the diagnostics the scripts below log (frame lines, A/B phases, captures):

```bash
cargo xwin build --locked --profile diag -p victory --features diagnostics --bins --target x86_64-pc-windows-msvc
```

On Linux the build is cross-built (`cargo xwin`); on Windows plain `cargo build` (see
Windows below). Tests on Linux run under Proton through `scripts/proton-run.sh` as the cargo
runner (see `docs/linux-wine.md`); one test, `switches::documented_switches_are_read`, fails
under Wine only.

## Run

Run everything from `linux/`. It finds the build by itself in `../target/` (diag first, then
release; `EXE=` names another). Caches, saves, the launcher's settings and the Proton prefix go
to `~/.local/share/valhalla/` (`VALHALLA_HOME=` for another place), never into the source
tree: the runtime refuses game-derived files there. Put the title anywhere outside the
repository and choose its folder in the launcher, or set `GAME_DIR=`, and set `GAME_EXE=` to
the file name of its executable. The launcher finds Proton in `linux/proton-patched/`, in
`PROTON=`, or Steam's Proton Experimental.

```bash
./linux/valhalla.sh
```

starts the launcher (presets Low, Medium, High, S70, Ultra; the S70 preset is what every
measurement above used). Without the launcher:

```bash
GAME_EXE=<the executable's name> ./linux/s70.sh
```

`linux/run-7900.sh` lists the switches it sets and the options for unattended runs (`SECS`,
`WALK`, `HOLD`, `LOG`). Every run writes a log and `<log>-hw.tsv` (GPU and CPU once a
second, `linux/hw-log.py`). `linux/ab-report.py` sums up an in-run A/B
(`VICTORY_AB=<seconds>,<switch>`).

Keyboard stand-in for the pad: W/A/S/D left stick, I/J/K/L right stick, Z and C the
triggers, Enter A, Backspace B, X and Y, Q and E the shoulders, Esc menu, Tab view; F3
shows or hides the info panel, F4 saves the next frame (with `VICTORY_CAPTURE`).
In the launcher's Performance page, **Stats overlay** controls its initial visibility
and **Overlay style** selects Full or Compact. Compact shows real (rendered) FPS and
frame time in milliseconds as outlined text without a background; Full is unchanged.
F3 toggles either style. Outside the launcher, use `VICTORY_PANEL=1` and optionally
`VICTORY_PANEL_STYLE=compact` (the default style is full).

## Windows

The program is a Windows program, and VIctory, which this is built on, runs natively on
Windows. **This fork was tuned and tested only on Linux under Proton**: nothing of it has
been tested on Windows, so treat the steps below as a starting point. The Linux-only pieces
(the wineserver patch, the Proton paths, `linux/*.sh`, the launcher) are not needed there.

You need Windows 10 or 11 (x64), a CPU with AVX2, a Direct3D 12 GPU with shader model 6.6
and mesh shaders, a current AMD Adrenalin driver, Rust through rustup (the toolchain file
picks 1.98.1), and the Visual Studio Build Tools with the "Desktop development with C++"
workload. Windows has its own `d3dcompiler_47.dll`; `dxil.dll` comes with the Windows SDK.

In PowerShell, in a normal window (not as administrator):

```powershell
git clone https://github.com/Slaktarn700/SlaktarnVI
cd SlaktarnVI
Copy-Item victory.example.toml victory.toml        # then set your paths in it, outside this folder
cargo build --locked --profile diag -p victory --features diagnostics --bins
```

Run with the settings this fork uses (characters stretch without them):

```powershell
.\scripts\play.ps1 -Exe "D:\Games\<your copy>\<the executable>"
```

The S70 preset of the Linux launcher (2560x1440, FSR at 0.6667 scale, frame generation,
the info panel) needs the two FidelityFX DLLs in a folder of their own:

```powershell
.\scripts\play.ps1 -Exe "D:\Games\<your copy>\<the executable>" -S70 -FidelityFX "D:\FidelityFX"
```

`-Safe` leaves out the newest, faster ways (try it first when something is wrong),
`-Build release` uses `target\release`, and `-More @{VICTORY_PANEL='1'}` passes any other
switch. If PowerShell refuses to run the script, allow it for this window only:

```powershell
Set-ExecutionPolicy -Scope Process -ExecutionPolicy Bypass
```

Ahead of the first run (both can be stopped and go on later):

```powershell
.\target\diag\valhalla.exe shaders "<the title's shader archives>"   # every shader translated, minutes
.\target\diag\valhalla.exe warm --used                                # pipelines earlier runs drew with
```

On Linux, Proton swaps the FidelityFX upscaler for FSR 4 (`PROTON_FSR4_UPGRADE`); on
Windows the upscaler is the one in the DLL you supply, and whether the driver upgrades it
is not tested.

## Credits and license

GPL-3.0-or-later, as VIctory (see `LICENSE`). This fork builds on VIctory by Marvisak and
takes changes from the forks of fxceless, DexNom, myokex, avatarmanz, Belobug, ivall and
others, each noted where it is used in the code.
