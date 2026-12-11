<p align="center">
  <img src="docs/assets/banner-2.svg" alt="SlaktarnVI: Valhalla, by Slaktarn. An Xbox Series compatibility layer for Linux and AMD Radeon." width="100%">
</p>

<p align="center">
  <a href="#install">Install</a> &nbsp;&middot;&nbsp;
  <a href="#features">Features</a> &nbsp;&middot;&nbsp;
  <a href="#performance">Performance</a> &nbsp;&middot;&nbsp;
  <a href="#presets">Presets</a> &nbsp;&middot;&nbsp;
  <a href="#keys">Keys</a> &nbsp;&middot;&nbsp;
  <a href="#help">Help</a> &nbsp;&middot;&nbsp;
  <a href="#credits-and-license">Credits</a>
</p>

<p align="center">
  <img src="docs/assets/glance-3.svg" alt="At a glance: runs on Linux with an AMD Radeon card; about 46 real frames a second, 93 shown, on an RX 9070 XT at 1440p; one command installs and updates it; no game files included, made for version 1.0.2.1." width="100%">
</p>

**SlaktarnVI** plays your own copy of an Xbox Series title on Linux with an AMD Radeon card. It runs the title
under Steam's Proton with the title's own ray tracing, AMD FSR and frame generation, and comes with the Valhalla
launcher: presets, setup, updates and logs in one window.

> [!IMPORTANT]
> No game files, code or assets are in this repository or its downloads. You need your own
> legally obtained copy of the title. This project is not affiliated with or endorsed by the title's developer
> or publisher, nor by Microsoft or AMD.

## Requirements

| Part | What you need |
|---|---|
| **System** | Linux: Arch or CachyOS, Fedora, Debian or Ubuntu |
| **Graphics** | AMD Radeon with resizable BAR on; tested on an RX 9070 XT (RDNA 4, 16 GB) |
| **Memory** | About 12 GB of RAM free when the game starts; tested with 32 GB |
| **Proton** | Proton Experimental, installed from Steam (Library, search "Proton Experimental"). On an RX 9000 card, also GE-Proton 11-16 or newer for FSR 4 frame generation (install it with ProtonUp-Qt) |
| **Game** | Your own copy, version 1.0.2.1 (the build it is made for): the folder with its executable and its `.rpf` files |

Windows and NVIDIA or Intel cards are not supported. Resizable BAR is in the BIOS as "Above 4G Decoding" and
"Re-Size BAR" (or "Smart Access Memory").

## Download

The easiest way: one file, nothing to build.

1. Download **`SlaktarnVI.AppImage`** from the [newest release](https://github.com/Slaktarn700/SlaktarnVI/releases/latest).
2. Make it runnable: right-click it, Properties, "Is executable" (or `chmod +x SlaktarnVI.AppImage`).
3. Double-click it. The launcher opens; on its first start it asks where your game is.

It holds the launcher, the program, its shaders, AMD FSR and Microsoft's shader compiler (what else is in it and
under which licenses: `THIRD-PARTY.md` in the file, and `linux/appimage/` here). Proton comes from Steam, as in
the requirements. Your settings, saves and caches are kept in `~/.local/share/larp-linux`, so a newer AppImage in
place of the old one keeps them; the launcher says when a newer one is out (**TOOLS, Update SlaktarnVI** opens the
download page).

If it does not start and says FUSE is missing, install your system's `fuse3` package, or start it with
`./SlaktarnVI.AppImage --appimage-extract-and-run`. It needs a system from 2021 or later (glibc 2.34).

## Install from source

Open a terminal and paste:

```bash
curl -fsSL https://raw.githubusercontent.com/Slaktarn700/SlaktarnVI/main/install.sh | bash
```

It checks your PC first and asks before it installs anything. Then it:

1. installs the build tools your system lacks: git, curl, clang, lld, llvm and Python
2. clones this repository into `~/SlaktarnVI`
3. installs Rust in your home folder and builds the program from source
4. fetches Microsoft's shader compiler and AMD FSR, each checked by its SHA-256
5. asks where your game is and adds SlaktarnVI to your applications menu

The first install builds the program, which
takes a while. Nothing is installed system-wide except the packages you agree to. The same command updates it later, as does
the launcher's **TOOLS, Update SlaktarnVI**.

<details>
<summary>Installer options</summary>

| Option | Does |
|---|---|
| `--game <folder>` | Your game's folder, without the question |
| `--dir <folder>` | Where the source goes (default `~/SlaktarnVI`) |
| `--yes` | Yes to every question |
| `--check` | Says what is there and what is missing, changes nothing |
| `--no-fsr` | Leaves AMD FSR out |
| `--no-menu`, `--no-launch` | No menu entry; do not start the launcher at the end |

</details>

## Play

Start **SlaktarnVI** from your applications menu, keep the **Smooth** preset and press **PLAY**.

The first start builds the game's pipelines before the menu. A box in the middle of the screen shows how far
it is. This happens once, and again after an update; later starts are quick.

## Features

| Feature | |
|---|---|
| **Ray tracing** | The title's own |
| **Upscaling** | AMD FSR 4 on RX 9000 cards, FSR 3.1 on others, or the title's own upscaler |
| **Frame generation** | AMD FSR: about twice the frames on screen |
| **Keyboard and mouse** | Built in, with your own key file |
| **Controller** | Xbox and PlayStation pads |
| **Launcher** | Presets, setup, updates, logs and a bug report in one window |
| **Settings menu** | In the game on F1, with the mouse or the keys; it saves to the same files as the launcher |
| **Ultrawide** | 3440x1440 and 5120x1440: the whole screen, the interface across its width, videos kept 16:9 |
| **Stats** | Three boxes: compact (frame rate and frame time), full, and detailed with the 1% and 0.1% lows, clocks, temperatures, power and fan |

## How it works

<p align="center">
  <img src="docs/assets/how-it-works-4.svg" alt="The Valhalla launcher sets up and starts the runtime. The runtime runs the title and translates its shaders. Proton Experimental runs it on Linux with vkd3d-proton for Direct3D 12. RADV, AMD's Linux driver, draws it." width="100%">
</p>

The program is built on your PC from source (Rust with `cargo-xwin`) and started under Proton Experimental by
`linux/run.sh`. The common settings (resolution, window mode, frame cap, upscaler, frame generation, input,
button icons, mouse) live in the game's own settings files, which the launcher and the in-game menu both read and
write.

## Performance

<p align="center">
  <img src="docs/assets/fps-2026-12-07c.svg" alt="Frames per second on the tested PC: Smooth preset 46.2 real and 93.4 shown; uncapped about 67 real; the previous release 43.1 real with ray tracing off." width="100%">
</p>

| Settings, 2560x1440, open world | Real frames a second | Shown |
|---|---|---|
| **Smooth**: FSR Quality, FSR frame generation 2x, cap 60 (2026-12-07) | median 46.2, slowest tenth 39.7 | median 93.4 |
| **Uncapped**: the title's own upscaler, no cap (2026-12-06) | median 66.8, slowest tenth 53.4 | the same |
| Previous release, ray tracing off (2026-12-02) | median 43.1 | the same |

Measured on one PC (see Tested system under [Help](#help)), with ray tracing on unless said.

## Presets

| Preset | Resolution | Upscaler | Frame generation | Cap | For |
|---|---|---|---|---|---|
| **Smooth** | 2560x1440 | AMD FSR Quality | FSR 2x | 60 fps | the tested settings, the default |
| **Uncapped** | 2560x1440 | the title's own | off | none | the most real frames |
| **Low** | 1920x1080 | AMD FSR Performance | off | 30 fps | weaker cards |
| **Medium** | 1920x1080 | AMD FSR Quality | FSR 2x | 60 fps | mid-range cards |
| **High** | 2560x1440 | AMD FSR Quality | off | 60 fps | strong cards |
| **Ultra** | 3840x2160 | AMD FSR Quality | FSR 2x | 60 fps | cards with 16 GB |

A change on the GRAPHICS page, or in the game's settings menu, makes it **Custom**; **Back to** returns to the
preset. FSR is FSR 4 on RX 9000 cards (the GRAPHICS page can choose FSR 3.1) and FSR 3.1 on older cards.

## Keys

| Key | Does |
|---|---|
| **F1** | The settings menu; F1 or Esc leaves it |
| **F2** | Holds or frees the mouse |
| **F3** | The stats box; F3 again hides it |
| **F4** | The detailed stats box; F4 again hides it |
| **F5** | The compact stats box; F5 again hides it |
| **Page Up**, **Page Down** | Mouse sensitivity, more or less |
| **Alt+Enter** | Windowed or borderless full screen |

F10 opens the settings menu too, F6 holds or frees the mouse, F9 steps through the stats box's sizes, and **[**
and **]** change the sensitivity. The game's controls are in
[docs/controls-and-input.md](docs/controls-and-input.md). The launcher's CONTROLS page picks the buttons the
game shows (Xbox, PlayStation or keys) and opens your own key file.

## The settings menu

F1 opens it in the game. It works with the mouse (the cursor shows only while the menu is open), the keys or a
pad, and has five tabs: **Graphics** (a preset of Default, Low or Medium, and the quality options), **Display**
(window mode, resolution, frame cap, picture, upscaling, frame generation), **Controls**, **Interface** and
**System**. Each option says what it does and when it applies. **Space** (Start on a pad) applies the changes;
leaving with changes asks to apply or discard them. What is applied is saved for the next game.

Graphics quality changes apply the next time the game starts (Restart game is on the System tab): changed while
playing, they left the lighting and textures wrong. High and Ultra are not offered for the same reason.

## The launcher

| Page | What is there |
|---|---|
| **PLAY** | The presets, the one suggested for your card, anything missing, and Play |
| **GRAPHICS** | Resolution, full screen, frame cap, upscaler and its quality, frame generation and its type |
| **PERFORMANCE** | The stats box and the hardware log |
| **SYSTEM** | The game's folder (with **Find it**), launcher music, and what was found on this PC |
| **TOOLS** | Get the DLLs, Update SlaktarnVI, Clear caches, the logs, and **Copy a report** |
| **CONTROLS** | Keyboard and mouse, button icons, mouse sensitivity, your own keys |

## What is new

**LarpCity v1.3.1 runtime update**

- Shader caches now track the translator code used by each shader. The first launch after upgrading needs to
  translate shaders again (the v1.3.1 translator fixes change the output); keep your existing cache. Later
  translator changes can invalidate only the affected shaders.
- Fixes black and flickering objects on NVIDIA (#2811), blocky tiled sun shadows on 32-lane hosts, and the
  FPS collapse on cards under 10 GB (residency fix, on by default). Includes the v1.3.0 archive-loading and
  submit-path improvements, draw and descriptor fixes, Classic PC aircraft throttle on W/S, recommended
  settings for your PC (asked once, in the F10 menu), keyboard-driving changes that apply at once, and an
  experimental weather fix (F10 → Weather fix, off by default).
- The Linux launcher reports Windows 11 to `larp.exe` when the bundled FidelityFX frame-generation runtime
  is present. `LARP_WIN11=0` skips the registry write; it does not revert an existing setting.
- Slaktarn's launcher, AppImage, settings, and save locations are unchanged.

**2026-12-08.4**

- The stats box is off until you turn it on (in the launcher, or F3, F4 and F5 in the game); presets no longer
  switch it on.
- The shader box shows only at the start and for big loads (the world's first batch of about 23,000 shaders),
  not in the middle of a scene for a few new ones.
- Launcher: the background appears as soon as the game folder is chosen on a first start; the settings pages'
  soft background is smooth in the AppImage too; "Your own keys" opens the full keys file with every key and its
  comments; the AppImage says only when a newer release is out.
- Tested here: the AppImage, 8 minutes in the game with FSR 4 frame generation, no errors.

**2026-12-08.3**

- **SlaktarnVI.AppImage:** download one file and run it; nothing to build. See Download above.
- **FSR 4 frame generation on RX 9000 cards, without the ghost:** with FSR 4 and FSR frame generation on, the
  launcher starts the game on GE-Proton 11-16 or newer (when installed) and tells Wine that the program runs on
  Windows 11, which AMD's machine-learning frame generation needs. The trail behind the car while driving is gone.
  Other cards, or without such a GE-Proton, keep FSR 3.1's frame generation. Tested here on an RX 9070 XT with
  GE-Proton 11-17.

**2026-12-08.2**

- Resolutions for every connected monitor: with several monitors, the launcher and the settings menu offer a
  resolution if one of them can show it, not only the primary one (a 1440p monitor beside 1080p ones had no
  2560x1440, issue 62).
- larp's newest Linux test build (v1.2.6-linux-rc.2): the game's samplers are made in a fixed order under Wine,
  so cached pipelines are found again on later starts; a queue fence kept alive while it is waited for; ray
  tracing's index buffers sized from every block; flight controls and IJKL apart from throttle and camera;
  spatial audio falls back to a working output.
- The first start after the update rebuilds the pipeline cache once (here: ready 23 seconds after start).
- Opt-in, Linux only: `LARP_TITLE_TEXTURES_IN_HEAPS=1` keeps the game's textures in long-lived memory, against
  GPU faults when the game reads a texture it already released. Off by default.

**2026-12-08**

- Fewer GPU faults: copies and sparse memory are ordered correctly, invalid barriers are corrected, a memory
  layout error and a race in reading results back are fixed, and the memory allocator no longer frees a block it
  still uses (from larp v1.2.5).
- Less work per frame: empty command lists are no longer sent to the card, repeated draw-state calls are
  skipped, and presenting a frame takes a shorter path.
- Mouse capture belongs to the window that took it, and Raw Input follows the window the game draws in. The F1
  menu, the hidden cursor and F2 work as before.
- A card without features the game needs is refused at the start with a message, instead of a crash later.
- Audio and loading fixes. The shader cache is kept: no rebuild after the update.
- Tested here for 13 minutes in the world on an RX 9070 XT at 3440x1440: no crash, the game's own frames 45 per
  second median (frame generation on).

**2026-12-07.5**

- larp's newest Linux release (v1.2.4-linux): a fix for flickering bands on glass with AMD's Linux driver,
  ray-traced lighting that no longer goes black without Microsoft's shader compiler, a fix for a shader crash on
  RX 9000 cards, shaders that older Protons can read, a faster first build, and fixes in loading, audio, input
  and the shader cache.
- The log's first line names SlaktarnVI and its version, so a log in an issue says which build it came from.
- Tested here for 15 minutes in the world on an RX 9070 XT at 3440x1440: no crash, the game's own frames 47 per
  second median (frame generation on).
- Added the same evening, by lyricalfrog3 (pull request 61): the launcher asks for FSR 4 on every card, not only
  the RX 9000 series. AMD's runtime runs FSR 4 where the card's driver takes it (an RX 6700 XT ran FSR 4.1.1 for
  an hour) and FSR 3.1 elsewhere. If FSR 4 costs your card too much, turn it off on the GRAPHICS page: that gives
  FSR 3.1 as before.

**2026-12-07.4**

- Ultrawide: 3440x1440 (21:9) and 5120x1440 (32:9) in the launcher and the settings menu, offered only on a
  monitor that can show them. The picture fills the screen, the game lays out its interface across the whole
  width, and full-screen videos keep their 16:9 shape with black at the sides (videos on screens in the world
  stay as they are). Normal resolutions are as before.
- The launcher and the settings menu offer only resolutions your monitor can show.
- Cards with 10 to 14 GB (RX 6700 XT and others with 12 GB) get a streaming budget of 3000 MB, so the game no
  longer runs out of the card's memory after a few minutes; the log warns when a card's use passes its budget.
- The settings menu's Console choice now counts; the previous run's hardware log is kept.
- Built-in graphics with memory shared with the PC (such as a Ryzen AI MAX) are no longer reported as missing
  memory (they are not tested here).

**2026-12-07.3**

- The latest larp runtime: faster shader translation and pipeline loading, a faster memory allocator, and many
  stability fixes (from larp's own changes).
- DualSense and DualShock 4: the touchpad, and the light bar, trigger strength and haptics on the Controls tab.
- A mouse freed with F2 stays free when the settings menu closes.
- A Russian translation, and the Polish one brought up to date.

**2026-12-07.2**

- The settings menu on F1, redone: mouse, tabs, presets, plain explanations, Apply and Discard.
- Resolution, window mode, frame cap, upscaler, frame generation, input, button icons and the mouse can be
  changed in the launcher or in the game, and are saved for the next game.
- Three stats boxes on F3, F4 and F5, in the menu's colours: full, detailed (with the lows and the PC's
  sensors) and compact.
- AMD FSR 4 on RX 9000 cards.
- Launcher improvements: the card's name, update notes, and its own music.

**2026-12-07**

- A new runtime, with the title's own ray tracing.
- A simpler setup: no driver or Proton to build.
- Settings start fresh in `~/.local/share/larp-linux`, so the game's folder is asked for once more.
- The keys as before: F1, F2, F3, Page Up and Page Down.
- The pipeline box in the middle of the screen, with "Be patient please." under it.
- A freeze when flipping a car is fixed.

**Known problems**

- Frame generation leaves a ghost behind fast-moving things, such as the car while driving. A fix is being
  looked at; frame generation can be turned off on the GRAPHICS page.
- Graphics quality changes wait for the next start, and High and Ultra are not offered (see
  [The settings menu](#the-settings-menu)).
- In testing, the game froze once about half a minute after the frame generator was switched while playing.
  If it happens to you, please report it with the log.
- In testing at 3440x1440, the game stopped once about 12 seconds into the world (the graphics card was lost),
  and not in the runs after it. If it happens to you, please report it with the log.
- The previous release's `VICTORY_*` switches no longer apply; the settings are now `LARP_*`
  ([docs/environment-variables.md](docs/environment-variables.md)).

## Help

| What you see | What to do |
|---|---|
| The installer stops at the tools | Install what it names, then run it again |
| `clang`, `lld-link` or `llvm-lib` missing | Install clang, lld and llvm, then run the installer again |
| "not enough free memory" | Close other programs: about 12 GB of RAM must be free |
| The first start waits at the menu | The pipelines are being built; the box in the middle shows how far |
| Something looks wrong after an update | TOOLS, **Clear caches** |
| A ghost behind the car | Frame generation; turn it off on the GRAPHICS page |
| It ends without a word | Started from VS Code or another Electron program it can inherit a realtime limit of 0: start it from its own terminal or the menu |
| The mouse is stuck | F2, F1 or Alt+Tab |

To report a problem, open an [issue](https://github.com/Slaktarn700/SlaktarnVI/issues) with what you did and
**Copy a report** from the launcher's TOOLS. Read it first; your folder names are left out. The logs are in
`~/.local/share/larp-linux/logs/`: `larp.log` for the game, `launcher.log` for the launcher. Please post no game
files, screenshots of the game, or links to them.

<details>
<summary><b>Tested system</b></summary>

| Part | Version |
|---|---|
| OS | CachyOS, kernel 7.3.5-2-cachyos |
| GPU | AMD Radeon RX 9070 XT (RDNA 4), 16 GB, resizable BAR on |
| GPU driver | Mesa 26.3.1 (RADV), the system's |
| CPU | AMD Ryzen 7 9800X3D, 8 cores |
| RAM | 32 GB |
| Proton | Proton Experimental `experimental-11.0-20261112` |
| Rust | 1.98.1, target `x86_64-pc-windows-msvc`, built with `cargo-xwin` |
| Python | 3.14 with PySide6 6.12, for the launcher |

</details>

<details>
<summary><b>For developers</b></summary>

```bash
./linux/setup-build.sh                                       # the program, release build
LARP_HOME=~/slaktarnvi-test GAME_DIR=<game folder> ./linux/run.sh   # start it without the launcher
```

Tests are Windows programs too (`cargo xwin test --no-run`) and run under Proton's Wine. Pull requests go
through the checks in `.github/workflows`; one that changes files able to run code at build time waits for the
owner's review.

</details>

## Credits and license

GPL-3.0-or-later ([LICENSE](LICENSE)).

- **Runtime:** [larp](https://github.com/larpcity/larp) by gamingwithhomie and its contributors (its
  [Linux v1.3.1 source](https://github.com/larpcity/larp/commit/616b4395f154fcd0c8fc456225a0d1020d921add)),
  on the original larp by CNF; its README is in [docs/README-larp.md](docs/README-larp.md).
  The car-flip freeze fix is its pull request 553 by dot-mike.
- **Contributors to SlaktarnVI:** [lyricalfrog3](https://github.com/lyricalfrog3): FSR 4 on every card (pull
  request 61), and the RX 6700 XT measurements behind the 12 GB stream budget (issue 12).
- **Earlier releases** were built on [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) by lobomfz and its
  contributors, on [VIctory](https://github.com/Marvisak/VIctory) by Marvisak and contributors, with the forks
  and authors credited in this repository's history.

Thank you to everyone who reports, measures and sends patches.
