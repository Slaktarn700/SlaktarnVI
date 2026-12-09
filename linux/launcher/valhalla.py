#!/usr/bin/env python3
"""Valhalla launcher, by Slaktarn.

Settings before the game starts (picture, AMD FSR upscaling and frame
generation, controls), a system check, tools and Play / Stop. It starts the
game through run.sh (larp under Proton) with the settings as larp's LARP_*
environment, so every run is the same as the tested ones.

    python3 launcher/valhalla.py            the window
    python3 launcher/valhalla.py --dry-run  print what Play would run
    python3 launcher/valhalla.py --selftest check the settings and presets
"""
from __future__ import annotations

import json
import math
import os
import re
import shutil
import struct
import signal
import subprocess
import sys
import time
from dataclasses import asdict, dataclass, fields
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = HERE.parent  # linux/: run.sh, proton-run.sh, keep/
# Caches, saves and settings: beside the scripts, or outside VIctory's source
# tree when they lie in one (the runtime refuses game-derived output inside
# it): ~/.local/share/larp-linux, or LARP_HOME.
STORE = Path(os.environ.get("LARP_HOME") or Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local" / "share") / "larp-linux")
SETTINGS_FILE = STORE / "launcher.json"
# The user's own keys (larp's controls.ini; run.sh hands it to larp when it is there).
CONTROLS_INI = STORE / "controls.ini"
LOG_DIR = STORE / "logs"
LOG_FILE = LOG_DIR / "larp.log"  # the game's (the run before: valhalla-previous.log)
LAUNCHER_LOG = LOG_DIR / "launcher.log"  # this program's, with what the start scripts say
# The program: this tree's build.
EXE = BASE.parent / "target" / "x86_64-pc-windows-msvc" / "release" / "larp.exe"
if os.environ.get("EXE"):
    EXE = Path(os.environ["EXE"])
FIDELITYFX = BASE / "keep" / "fidelityfx"


def game_exe(folder: Path) -> Path | None:
    """The game's executable in `folder`, as run.sh picks it: GAME_EXE names it, else the
    biggest one there."""
    if named := os.environ.get("GAME_EXE"):
        return folder / named if (folder / named).is_file() else None
    try:
        found = [p for p in folder.iterdir() if p.suffix.lower() == ".exe" and p.stat().st_size > 4096 << 10]
    except OSError:
        return None
    return max(found, key=lambda p: p.stat().st_size, default=None)


def private(text: str) -> str:
    """`text` without the user's folder, which holds their name."""
    home = str(Path.home())
    for form in (home, home.replace("/", "\\")):
        text = text.replace(form, "~")
    return text


def log(text: str) -> None:
    """A line of the launcher's log (never an error of its own)."""
    try:
        LOG_DIR.mkdir(parents=True, exist_ok=True)
        with open(LAUNCHER_LOG, "a", encoding="utf-8") as f:
            for line in private(text).rstrip().splitlines() or [""]:
                f.write(f"{time.strftime('%Y-%m-%d %H:%M:%S')}  {line}\n")
    except OSError:
        pass


def begin_log() -> None:
    """At the launcher's start: the log before is kept once, what is here is said, and an
    error of ours is written down before it ends the program."""
    try:
        if LAUNCHER_LOG.exists() and LAUNCHER_LOG.stat().st_size > 1 << 20:
            LAUNCHER_LOG.replace(LAUNCHER_LOG.with_name("launcher-previous.log"))
    except OSError:
        pass
    log("launcher started")
    for what, found, ok in system_info():
        log(f"  {'ok     ' if ok else 'MISSING'} {what}: {found}")

    def failed(kind, value, trace) -> None:
        import traceback
        log("the launcher failed:\n" + "".join(traceback.format_exception(kind, value, trace)))
        sys.__excepthook__(kind, value, trace)
    sys.excepthook = failed


def read_tail(path: Path, size: int = 200_000) -> str:
    try:
        with open(path, "rb") as f:
            f.seek(0, os.SEEK_END)
            f.seek(max(0, f.tell() - size))
            return f.read().decode(errors="replace")
    except OSError:
        return ""


def why_it_ended(tail: str) -> str:
    """What to tell the user of a game that ended by itself, from its log's end."""
    said = re.findall(r"^larp-linux: (.*)$", tail, re.M)
    if said:
        return said[-1]
    if m := re.findall(r"VIctory: (unhandled exception .*|host GPU failure.*|fatal.*)", tail):
        return "The game crashed: " + m[-1][:300]
    if m := re.findall(r"ends the program \(code 3\).*", tail):
        return "The Vulkan driver or Proton's Direct3D (vkd3d-proton) crashed, not the game: use Proton Experimental, update Mesa, and press Prepare in Tools."
    code = re.findall(r"^exit (\d+)$", tail, re.M)[-1:]
    said = {"3": "The Vulkan driver or Proton's Direct3D ended the game (code 3). Use Proton Experimental and update Mesa.",
            "53": "Wine could not load the program (code 53).",
            "137": "The system killed the game (code 137): no memory left, or a realtime limit (see README, Something is wrong).",
            "5": "The game crashed (code 5)."}.get(code[0] if code else "")
    lines = [line for line in tail.splitlines() if line.strip() and not re.match(r"(info|fixme|warn):", line)]
    if said:
        return said + " The last lines of its log:\n\n" + "\n".join(line[:200] for line in lines[-6:])
    return "The game ended by itself. The last lines of its log:\n\n" + "\n".join(line[:200] for line in lines[-6:])


def report(s: "Settings") -> str:
    """All a bug report needs, for the clipboard: the PC, the settings, and the logs' ends."""
    out = ["### PC"] + [f"{'ok     ' if ok else 'MISSING'} {what}: {found}" for what, found, ok in system_info()]
    out += ["", "### Settings"] + [f"{k}={v}" for k, v in sorted(asdict(s).items()) if k not in ("game_dir", "music_file")]
    out += ["", "### Launcher log (end)", read_tail(LAUNCHER_LOG, 6_000)]
    game = read_tail(LOG_FILE, 12_000)
    head = ""
    try:
        with open(LOG_FILE, "rb") as f:
            head = f.read(6_000).decode(errors="replace")
    except OSError:
        pass
    out += ["", "### Game log (start)", head, "", "### Game log (end)", game]
    return private("\n".join(out))


def fsr_there() -> bool:
    """AMD's upscaler and the loader larp opens it through are in keep/fidelityfx."""
    return all((FIDELITYFX / f).exists() for f in ("amd_fidelityfx_upscaler_dx12.dll", "amd_fidelityfx_loader_dx12.dll"))


def folder_fault(path: Path) -> str:
    """Why a folder of this name is not found by a Windows program (Wine too): empty when it is fine.
    Windows drops a dot or a space at the end of a name (a folder beside it without the dot is
    opened instead), and has no names with these characters; the files then look missing, and the
    game does not start (issue 34 of the public repository)."""
    for part in Path(path).parts:
        if part in ("/", ".", ".."):
            continue
        if part[-1] in ". ":
            end = "dot" if part[-1] == "." else "space"
            return f'the folder name "{part}" ends with a {end}, which Windows programs cannot open: rename it without'
        bad = [c for c in '?*\\<>|"' if c in part]
        if bad:
            return f'the folder name "{part}" has a {bad[0]} in it, which Windows programs cannot open: rename it without'
    return ""


def dll_fault(data: bytes) -> str:
    """What is wrong with a DLL ("": a whole 64-bit x86 one; proton-run.sh checks the same)."""
    try:
        pe = struct.unpack_from("<I", data, 0x3C)[0]
        if data[:2] != b"MZ" or data[pe:pe + 4] != b"PE\0\0":
            return "damaged or no DLL"
        machine, n = struct.unpack_from("<HH", data, pe + 4)
        table = pe + 24 + struct.unpack_from("<H", data, pe + 20)[0]
        end = max(sum(struct.unpack_from("<II", data, table + 40 * i + 16)) for i in range(n))
    except (ValueError, struct.error):
        return "damaged or no DLL"
    if machine != 0x8664:
        return "for another processor (the x64 folder's is needed)"
    return "not whole (a download or unpacking that stopped?)" if len(data) < end else ""


def shader_compiler() -> tuple[str, bool]:
    """Microsoft's shader compiler, without which the world is black: what is there, and whether it will do."""
    for folder in (BASE / "keep" / "ms-d3d", EXE.parent):
        try:
            data = (folder / "d3dcompiler_47.dll").read_bytes()
        except OSError:
            continue
        if fault := dll_fault(data):
            return f"d3dcompiler_47.dll is {fault}", False
        if "6.3.9600".encode("utf-16-le") in data:
            return "too old (6.3.9600): the world would be black; use a Windows 10 or 11 SDK's", False
        return "found", True
    return "missing: the world would be black (Tools, Get the DLLs; or put d3dcompiler_47.dll in keep/ms-d3d)", False


def resizable_bar(cards: str = "/sys/class/drm") -> tuple[str, bool]:
    """Whether the processor reaches all of the AMD card's memory: without it the game does not start."""
    card = (0, 0)
    for f in Path(cards).glob("card[0-9]*/device/mem_info_vram_total"):
        try:
            if int((f.parent / "vendor").read_text(), 16) != 0x1002:
                continue
            card = max(card, (int(f.read_text()), int((f.parent / "mem_info_vis_vram_total").read_text())))
        except (OSError, ValueError):
            pass
    total, seen = card
    if not total:
        return "no AMD Radeon was found: this build is for AMD cards only", False
    if seen < total:
        return f"off ({seen >> 20} of {total >> 20} MB): turn on Above 4G Decoding and Re-Size BAR in the BIOS", False
    return "on", True


ROOT = BASE.parent  # the clone: install.sh, crates/


def card_name() -> str:
    """The AMD card's name as lspci gives it, or ""."""
    if not shutil.which("lspci"):
        return ""
    try:
        out = subprocess.run(["lspci"], capture_output=True, text=True, timeout=5).stdout
    except (OSError, subprocess.SubprocessError):
        return ""
    for line in out.splitlines():
        if re.search(r"VGA|3D controller|Display controller", line) and re.search(r"AMD|ATI|Radeon", line):
            return line.split(": ", 1)[-1]
    return ""


def recommended_preset(memory_gb: float, name: str) -> tuple[str, str]:
    """The preset for a card of `memory_gb` GB named `name`, and why."""
    if memory_gb <= 0:
        return "Smooth", "the tested settings"
    if memory_gb < 9:
        return "Low", f"a card of {memory_gb:.0f} GB"
    if memory_gb < 12:
        return "Medium", f"a card of {memory_gb:.0f} GB"
    if memory_gb < 15:
        return "High", f"a card of {memory_gb:.0f} GB"
    return "Smooth", f"a card of {memory_gb:.0f} GB, as tested"


def find_game_dirs(roots: list[Path] | None = None, depth: int = 3, budget_s: float = 3.0) -> list[Path]:
    """Folders that look like a copy of the game (its shaders.rpf beside a large .exe), in the usual
    places (home, Games, Downloads, Steam's libraries, other drives), no more than `depth` deep."""
    if roots is None:
        home = Path.home()
        roots = [home / "Games", home / "games", home / "Downloads", home]
        for steam in (home / ".steam" / "steam", home / ".local" / "share" / "Steam"):
            roots.append(steam / "steamapps" / "common")
        user = os.environ.get("USER", "")
        for drives in (Path("/mnt"), Path("/media") / user, Path("/run/media") / user, Path("/media")):
            try:
                roots += sorted(p for p in drives.iterdir() if p.is_dir())
            except OSError:
                pass
    skip = {"node_modules", "proc", "sys", "dev", "snap", "target", "deps"}
    deadline = time.monotonic() + budget_s
    found: list[Path] = []
    seen: set[Path] = set()
    for root in roots:
        level = [root]
        for _ in range(depth + 1):
            nxt = []
            for d in level:
                if time.monotonic() > deadline or len(found) >= 5:
                    return found
                try:
                    real = d.resolve()
                except OSError:
                    continue
                if real in seen:
                    continue
                seen.add(real)
                if (d / "shaders.rpf").is_file() and game_exe(d) is not None:
                    found.append(d)
                    continue
                try:
                    nxt += [c for c in d.iterdir() if c.is_dir() and not c.name.startswith(".") and c.name not in skip]
                except OSError:
                    pass
            level = nxt
    return found


def caches() -> list[Path]:
    """What "Clear caches" deletes: larp's caches (its pipelines and the game's streamed files),
    vkd3d's and the driver's. Never the saves (data) or the settings."""
    return [STORE / "cache", STORE / "vkd3d-cache", STORE / "mesa-cache"]


def folder_bytes(path: Path) -> int:
    total = 0
    for root, _, files in os.walk(path):
        for f in files:
            try:
                total += (Path(root) / f).stat().st_size
            except OSError:
                pass
    return total


def last_session(log_path: Path) -> str | None:
    """The last game session in its log, in short: how long, and the median real frame rate."""
    first = last = None
    rates: list[float] = []
    stamp = re.compile(r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)")
    fps = re.compile(r"stats: frame fps=([\d.]+)")
    try:
        with open(log_path, errors="replace") as f:
            for line in f:
                if m := stamp.match(line):
                    last = m.group(1)
                    first = first or last
                if m := fps.search(line):
                    rates.append(float(m.group(1)))
    except OSError:
        return None
    if not rates or not first:
        return None
    from datetime import datetime
    secs = int((datetime.fromisoformat(last) - datetime.fromisoformat(first)).total_seconds())
    rates.sort()
    played = f"{secs // 3600}:{secs % 3600 // 60:02d}:{secs % 60:02d}" if secs >= 3600 else f"{secs // 60}:{secs % 60:02d}"
    return f"Last time: {played} played, median {rates[len(rates) // 2]:.0f} fps real"
# Launcher music: a file of the user's own, played while the launcher is open and the game is not. None
# comes with Valhalla and nothing is downloaded.
MUSIC_TYPES = (".mp3", ".ogg", ".opus", ".flac", ".wav", ".m4a", ".aac")


# The built-in track, composed for SlaktarnVI by music/compose.py (sine and noise, nobody else's music).
BUILTIN_MUSIC = HERE / "music" / "valhalla-nights.ogg"


def music_source(s: "Settings") -> Path | None:
    """The file to play: on, and the chosen file (there and of a kind Qt plays) or, with none
    chosen, the built-in track; else None."""
    if not s.music:
        return None
    if not s.music_file:
        return BUILTIN_MUSIC if BUILTIN_MUSIC.is_file() else None
    p = Path(s.music_file).expanduser()
    return p if p.suffix.lower() in MUSIC_TYPES and p.is_file() else None


def music_start_s(s: "Settings") -> int:
    """Where the music starts: the chosen second in a file of your own, the beginning of the built-in."""
    return s.music_start if s.music_file else 0


def music_start_ms(start_s: int, duration_ms: int) -> int:
    """Where to start, in ms: the chosen second, or the beginning when the file is shorter."""
    ms = max(0, int(start_s)) * 1000
    return 0 if duration_ms > 0 and ms >= duration_ms else ms


def music_gain(volume: int) -> float:
    """The volume slider (0 to 100) as the player's gain: squared, so each step sounds about as big."""
    v = min(100, max(0, int(volume))) / 100
    return v * v


def music_wanted(s: "Settings", game_running: bool) -> bool:
    """Whether the music plays now: there is a file, it is not muted, and the game is not running."""
    return music_source(s) is not None and not s.music_muted and not game_running


def clock(secs: int) -> str:
    return f"{secs // 60}:{secs % 60:02d}"


# The title's own key art and logo, read from its folder when the window opens.
def key_art(game_dir: Path) -> list[Path]:
    return [game_dir / "xbs_splash.png", game_dir / "xbs_logo_480.png"]

# 3440x1440 (21:9) and 5120x1440 (32:9): larp's native ultrawide output (game build 1.0.2.1), the
# picture as wide as the screen, the interface across its width and the movies kept 16:9 (`larp run`).
RESOLUTIONS = ["1280x720", "1664x936", "1920x1080", "2560x1440", "3440x1440", "5120x1440", "3840x2160"]
ULTRAWIDE = ("3440x1440", "5120x1440")


def monitor_sizes() -> list[tuple[int, int]]:
    """Every connected monitor's size in pixels: Qt's screens once the window's app is up, else
    xrandr's connected outputs; empty where neither answers. (Not the primary one alone: a PC with
    a 1440p monitor beside 1080p ones may have a 1080p one as primary, issue #62.)"""
    try:
        from PySide6.QtGui import QGuiApplication
        if QGuiApplication.instance():
            sizes = []
            for screen in QGuiApplication.screens():
                ratio, size = screen.devicePixelRatio(), screen.size()
                if size.width() > 0 and size.height() > 0:
                    sizes.append((round(size.width() * ratio), round(size.height() * ratio)))
            if sizes:
                return sizes
    except Exception:
        pass
    try:
        out = subprocess.run(["xrandr", "--current"], capture_output=True, text=True, timeout=3).stdout
    except (OSError, subprocess.SubprocessError):
        return []
    return xrandr_sizes(out)


def xrandr_sizes(out: str) -> list[tuple[int, int]]:
    """The sizes of the connected outputs in `xrandr --current`'s text."""
    return [(int(w), int(h)) for w, h in re.findall(r" connected (?:primary )?(\d+)x(\d+)\+", out)]


def resolution_fits(res: str, monitor: tuple[int, int] | None) -> bool:
    """Whether a resolution can be shown on the monitor: not wider or taller than it, an ultrawide one
    only on a monitor at least as wide in shape (a 16:9 one shows on an ultrawide with bars). With the
    monitor unknown: every 16:9 one, no ultrawide one. The game's menu has the same rule."""
    w, h = (int(n) for n in res.split("x"))
    wide = w / h > 16 / 9 + 0.05
    if monitor is None:
        return not wide
    mw, mh = monitor
    return w <= mw and h <= mh and (not wide or mw / mh >= w / h - 0.05)


def fits_a_monitor(res: str, monitors: list[tuple[int, int]]) -> bool:
    """Whether one of the monitors can show the resolution (with none known: as for an unknown one)."""
    return any(resolution_fits(res, m) for m in monitors) if monitors else resolution_fits(res, None)


def available_resolutions(monitors: list[tuple[int, int]]) -> list[str]:
    """The resolutions the launcher offers on these monitors (at least the smallest)."""
    return [r for r in RESOLUTIONS if fits_a_monitor(r, monitors)] or [RESOLUTIONS[0]]


def fitted_resolution(res: str, monitors: list[tuple[int, int]]) -> str:
    """`res` if a monitor can show it, else the largest 16:9 one one can (a preset's 4K on a 1440p
    monitor is 1440p there)."""
    if res in RESOLUTIONS and fits_a_monitor(res, monitors):
        return res
    fits = [r for r in available_resolutions(monitors) if r not in ULTRAWIDE]
    return fits[-1] if fits else RESOLUTIONS[0]
# Name, render scale (of the output) for AMD FSR.
FSR_QUALITY = [
    ("Native AA", 1.0),
    ("Quality", 0.6667),
    ("Balanced", 0.5882),
    ("Performance", 0.5),
    # (No Ultra Performance: the program takes 0.5 to 1.0, and 0.3333 was refused, so the game
    # rendered at its own full size: issue #48 of the public repository.)
]
# Name, frame interval the title is paced at (ms): whole vblanks of 60 Hz, as
# on the console. (16 ms ticks put 30 fps video on a 2-2-2-3 tick cadence:
# Bink's logo video juddered, 2026-11-26.)
# "No limit": larp's highest cap (240), above what the game reaches; no vsync holds it back (the
# title's sync interval counts only at a cap of 0).
FRAME_CAPS = [("30 fps", "30"), ("40 fps", "40"), ("60 fps", "60"), ("120 fps", "120"), ("No limit", "240")]
# Name, larp's generator (LARP_FRAME_GENERATOR) and count (LARP_FRAME_GENERATION): AMD FSR's
# (one generated to each real frame), or larp's own MVFG (two or three); the cap above is the game's
# own frames, the shown ones are that times the count.
FG_KINDS = [("FSR 2x", "fsr", "2x"), ("MVFG 3x", "mvfg", "3x"), ("MVFG 4x", "mvfg", "4x")]


# Name, LARP_PANEL_STYLE, LARP_PERF_OVERLAY, LARP_PANEL_DETAIL: the stats box's size, all in
# SlaktarnVI's look: full, compact (F9's small size) or full with the frame-time graph.
STATS_STYLES = [("SlaktarnVI", "slaktarn", "1", "0"), ("Compact", "slaktarn", "small", "0"),
                ("Detailed", "slaktarn", "1", "1")]


# Name, LARP_PROMPTS: the buttons the game shows in its hints, whatever you play with.
BUTTON_ICONS = [("Xbox", "xbox"), ("Keyboard keys", "keys"), ("PlayStation", "playstation"),
                ("Automatic (by what is connected)", "auto")]

# The keys in short (larp's docs/controls-and-input.md has all of them; controls.ini changes them).
KEY_LIST = [
    ("Mouse", "Click into the game's window to hold the mouse. F2 holds or frees it; F1, F10 and Alt+Tab free it."),
    ("Keys", "F1 the settings menu (mouse or keys; Space applies, F1 or Esc leaves) · F2 holds or frees the mouse · "
             "F3 the stats box, F4 the detailed one, F5 the compact one (each key again hides it) · "
             "Page Up and Down mouse sensitivity · Alt+Enter full screen"),
    ("Also", "F10 the settings menu · F6 the mouse · F9 steps through the box's sizes · [ and ] mouse sensitivity"),
]


@dataclass
class Settings:
    preset: str = "Smooth"
    base_preset: str = "Smooth"  # the preset a Custom set-up came from ("Back to" it)
    resolution: str = "2560x1440"
    fullscreen: bool = False
    upscaler: str = "fsr"  # "game": the title's own; "fsr": AMD FSR on the host
    fsr_quality: str = "Quality"
    fsr4: bool = True  # FSR 4 where the card's runtime takes it (else FSR 3.1 by itself); LARP_FSR_VERSION=3 when off
    frame_generation: bool = True
    fg_kind: str = FG_KINDS[0][0]
    frame_cap: str = "60 fps"
    stats_overlay: bool = False  # the stats box: off until the player turns it on (F3 in the game too)
    stats_style: str = STATS_STYLES[0][0]  # the box's look (STATS_STYLES)
    hw_log: bool = True
    keyboard_mouse: bool = True  # keyboard and mouse as the game's pad
    button_icons: str = BUTTON_ICONS[0][0]  # the buttons in the game's hints (BUTTON_ICONS)
    mouse_sens: float = 1.0
    mouse_invert_y: bool = False
    game_dir: str = ""  # the game's folder (its own files); empty: game/ beside Valhalla
    music: bool = True  # launcher music (music_source): the built-in track until a file is chosen
    music_file: str = ""  # the user's own file
    music_start: int = 20  # seconds into it
    music_volume: int = 45  # 0 to 100 (music_gain)
    music_muted: bool = False  # the top bar's Mute

    def game_path(self) -> Path:
        return Path(self.game_dir).expanduser() if self.game_dir else BASE / "game"

    @staticmethod
    def load() -> "Settings":
        try:
            data = json.loads(SETTINGS_FILE.read_text())
        except (OSError, ValueError):
            s = apply_preset(Settings(), recommended_preset(card_memory_gb(), card_name())[0])
            from_game(s)
            return s
        known = {f.name for f in fields(Settings)}
        s = Settings(**{k: v for k, v in data.items() if k in known})
        # Choices that are no more (a frame cap that was taken out) are the usual ones again, and a
        # preset is what it is now, not what it was when it was chosen.
        for name, choices in (("frame_cap", FRAME_CAPS), ("fsr_quality", FSR_QUALITY),
                              ("fg_kind", [(k[0], k) for k in FG_KINDS]),
                              ("button_icons", BUTTON_ICONS)):
            if getattr(s, name) not in dict(choices):
                setattr(s, name, getattr(Settings(), name))
        if s.resolution not in RESOLUTIONS:
            s.resolution = Settings().resolution
        s = apply_preset(s, s.preset)
        # What the game's own menu changed since: the game's files go first.
        from_game(s)
        return s

    def save_launcher(self) -> None:
        SETTINGS_FILE.parent.mkdir(parents=True, exist_ok=True)
        SETTINGS_FILE.write_text(json.dumps(asdict(self), indent=2))

    def save(self) -> None:
        self.save_launcher()
        to_game(self)


# (The stats box is not a preset's: the player's own choice, kept when the preset changes.)
PRESETS: dict[str, dict] = {
    # larp lights the game with its ray tracing in every preset (it has no switch for it).
    # Smooth, the default: 1440p, AMD FSR Quality and FSR's frame generation, the game capped at 60.
    # Measured on an RX 9070 XT (2026-12-06): about 51 real frames a second, 103 shown.
    "Smooth": dict(resolution="2560x1440", upscaler="fsr", fsr_quality="Quality", fsr4=True,
                   frame_generation=True, fg_kind="FSR 2x", frame_cap="60 fps",
                   fullscreen=True),
    # Uncapped: 1440p, the game's own upscaler, no frame generation and no cap: every frame real.
    # Measured on the same card: about 67 a second (53 to 73), the card 95 % busy.
    "Uncapped": dict(resolution="2560x1440", upscaler="game", fsr_quality="Quality", fsr4=True,
                     frame_generation=False, fg_kind="FSR 2x", frame_cap="No limit",
                     fullscreen=True),
    # Low, Medium, High and Ultra: by the card's memory (recommended_preset). Low: 1080p, FSR
    # Performance, 30 fps, for weaker cards; Ultra: 4K output rendered at 1440p.
    "Low": dict(resolution="1920x1080", upscaler="fsr", fsr_quality="Performance", fsr4=True,
                frame_generation=False, fg_kind="FSR 2x", frame_cap="30 fps",
                fullscreen=True),
    "Medium": dict(resolution="1920x1080", upscaler="fsr", fsr_quality="Quality", fsr4=True,
                   frame_generation=True, fg_kind="FSR 2x", frame_cap="60 fps",
                   fullscreen=True),
    "High": dict(resolution="2560x1440", upscaler="fsr", fsr_quality="Quality", fsr4=True,
                 frame_generation=False, fg_kind="FSR 2x", frame_cap="60 fps",
                 fullscreen=True),
    "Ultra": dict(resolution="3840x2160", upscaler="fsr", fsr_quality="Quality", fsr4=True,
                  frame_generation=True, fg_kind="FSR 2x", frame_cap="60 fps",
                  fullscreen=True),
}


def card_memory_gb(cards: str = "/sys/class/drm") -> float:
    """The memory of the biggest AMD card here; 0: not known."""
    most = 0
    for f in Path(cards).glob("card[0-9]*/device/mem_info_vram_total"):
        try:
            most = max(most, int(f.read_text()))
        except (OSError, ValueError):
            pass
    return most / 1024**3


def shared_card_memory_gb(cards: str = "/sys/class/drm") -> float:
    """Built-in graphics (an APU such as a Ryzen AI MAX's Radeon 8060S): the memory the card shares
    with the PC (GTT), when the card with the most memory of its own has under 8 GB of it; 0 for a
    card with its own memory, or not known."""
    best: tuple[int, int] | None = None
    for dev in Path(cards).glob("card[0-9]*/device"):
        if "-" in dev.parent.name:
            continue
        try:
            own = int((dev / "mem_info_vram_total").read_text())
            shared = int((dev / "mem_info_gtt_total").read_text())
        except (OSError, ValueError):
            continue
        if best is None or own > best[0]:
            best = (own, shared)
    if best is None or best[0] >= 8 * 1024**3:
        return 0.0
    return best[1] / 1024**3


def preset_values(name: str) -> dict:
    """A preset as it is on this PC: on cards of 8 GB and less the picture is 1080p (1440p's and
    4K's render targets leave the world's textures no room there), and 4K is for cards of 16 GB:
    others, and one whose memory is not known, get 1440p."""
    values = dict(PRESETS.get(name, {}))
    memory = card_memory_gb()
    if values and 0 < memory < 9:
        values["resolution"] = "1920x1080"
    elif values.get("resolution") == "3840x2160" and memory < 15:
        values["resolution"] = "2560x1440"
    return values


def apply_preset(s: Settings, name: str) -> Settings:
    values = preset_values(name)
    if not values:
        s.preset = "Custom"
        return s
    for k, v in values.items():
        setattr(s, k, v)
    s.preset = name
    s.base_preset = name
    return s


def can_fsr4(cards: str = "/sys/class/drm") -> bool:
    """Whether a card here runs FSR 4: an AMD one of the RX 9000 series (as AMD's runtime knows
    them, 0x7550 to 0x75ff). With no card to be read, the setting stands. (FSR 4 on an older card
    left the world black under the interface.)"""
    found = False
    for card in sorted(Path(cards).glob("card[0-9]*")):
        if "-" in card.name:
            continue  # a connector
        try:
            vendor, device = (int((card / "device" / n).read_text(), 16) for n in ("vendor", "device"))
        except (OSError, ValueError):
            continue
        found = True
        if vendor == 0x1002 and 0x7550 <= device <= 0x75FF:
            return True
    return not found


# Linux's own list of AMD cards' names by device and revision (libdrm).
AMDGPU_IDS = Path("/usr/share/libdrm/amdgpu.ids")


def amd_card_ids(cards: str = "/sys/class/drm") -> tuple[int, int] | None:
    """The device id and revision of the AMD card with the most video memory (not a processor's
    built-in graphics beside it), or None."""
    best: tuple[int, int, int] | None = None
    for card in sorted(Path(cards).glob("card[0-9]*")):
        if "-" in card.name:
            continue
        try:
            d = card / "device"
            if int((d / "vendor").read_text(), 16) != 0x1002:
                continue
            ids = int((d / "device").read_text(), 16), int((d / "revision").read_text(), 16)
        except (OSError, ValueError):
            continue
        try:
            vram = int((d / "mem_info_vram_total").read_text())
        except (OSError, ValueError):
            vram = 0
        if best is None or vram > best[0]:
            best = (vram, *ids)
    return None if best is None else (best[1], best[2])


def marketing_name(ids_text: str, device: int, revision: int) -> str | None:
    """The card's name in libdrm's amdgpu.ids (lines `device, revision, name`), or None."""
    for line in ids_text.splitlines():
        parts = [p.strip() for p in line.split(",", 2)]
        if len(parts) == 3 and not line.startswith("#"):
            try:
                if int(parts[0], 16) == device and int(parts[1], 16) == revision:
                    return parts[2]
            except ValueError:
                continue
    return None


def card_display_name() -> str | None:
    """The AMD card's name as its maker sells it (AMD Radeon RX 9070 XT), or None."""
    ids = amd_card_ids()
    if ids is None:
        return None
    try:
        return marketing_name(AMDGPU_IDS.read_text(errors="replace"), *ids)
    except OSError:
        return None


# Started from SlaktarnVI.AppImage (its runtime names the file): read-only, with the DLLs inside, and
# updated by downloading the new file, not by git. VERSION in it says which release it is.
APPIMAGE = os.environ.get("APPIMAGE") or None
RELEASES_URL = "https://github.com/Slaktarn700/SlaktarnVI/releases/latest"
LATEST_API = "https://api.github.com/repos/Slaktarn700/SlaktarnVI/releases/latest"


def bundled_version() -> str:
    """The release this AppImage is ("" outside one, or without its VERSION file)."""
    try:
        return (ROOT / "VERSION").read_text().strip()
    except OSError:
        return ""


def release_order(tag: str) -> tuple[int, ...] | None:
    """A release's place in time: "2026-12-08.3" is (2026, 12, 8, 3), "2026-12-08" (2026, 12, 8, 0)."""
    m = re.fullmatch(r"(\d{4})-(\d{2})-(\d{2})(?:\.(\d+))?", tag.strip())
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)), int(m.group(4) or 0)) if m else None


def release_note(latest: str, have: str) -> str:
    """What the PLAY page says when GitHub's newest release is `latest` and this AppImage is `have`:
    something only when `latest` is newer (not for an older one marked latest)."""
    new, old = release_order(latest), release_order(have)
    if new is None or old is None or new <= old:
        return ""
    return f"SlaktarnVI {latest} is out (this is {have}). Download the new SlaktarnVI.AppImage from here or from TOOLS."


def update_note(count_text: str) -> str:
    """What the PLAY page says when `git rev-list --count HEAD..@{u}` gave `count_text`."""
    try:
        n = int(count_text.strip())
    except ValueError:
        return ""
    if n <= 0:
        return ""
    return f"A new version is out ({n} change{'s' if n != 1 else ''}). Update from here or from TOOLS."


def mouse_range(v: float) -> float:
    """A mouse sensitivity within the sliders' range."""
    return min(5.0, max(0.2, v))


def stats_style(s: Settings) -> tuple[str, str, str, str]:
    """The chosen look of STATS_STYLES, the first if the name is no more."""
    return next((t for t in STATS_STYLES if t[0] == s.stats_style), STATS_STYLES[0])


# The settings the game's own menu (F1) changes too, kept in the game's files: the launcher writes
# them there when one changes here, and reads them back when it opens and when the game ends, so a
# change made in either place is the one the next game starts with.
GAME_DATA = STORE / "data" / "7952987A"
GAME_SETTINGS = GAME_DATA / "settings.ini"
MENU_FILE = GAME_DATA / "menu_style.ini"
# The menu file's mark that the launcher wrote it: a setting at the menu's default (which the menu
# writes by taking its line out) then reads as that default, not as never set.
SYNCED = "launcher_synced"
# The launcher's FSR quality names as the game's file has them.
FSR_MODES = {"Native AA": "native", "Quality": "quality", "Balanced": "balanced", "Performance": "performance"}


def ini_text(path: Path) -> str:
    """A settings file's text ("" when not there); controls.ini may be UTF-16, as the game reads it."""
    try:
        raw = path.read_bytes()
    except OSError:
        return ""
    if raw[:2] in (b"\xff\xfe", b"\xfe\xff"):
        return raw.decode("utf-16", errors="replace")
    return raw.decode("utf-8-sig", errors="replace")


# The picture settings read before launch, with the numbers accepted by settings::parse.
PICTURE_MODES = {
    "upscaler": {"off": 0, "dlss": 1, "fsr": 2, "dittosr": 3},
    "frame_generator": {"dlss": 1, "fsr": 2, "mvfg": 3, "ditto": 4},
    "frame_generation": {"off": 0, "2x": 1, "3x": 2, "4x": 3, "5x": 4, "6x": 5},
    "resolution": {f"{w}x{h}": int(w) * 65536 + int(h) for w, h in (r.split("x") for r in RESOLUTIONS)},
}
RESOLUTION_ALIASES = {"4k": "3840x2160", "2160p": "3840x2160", "1440p": "2560x1440",
                      "1080p": "1920x1080", "936p": "1664x936", "720p": "1280x720"}


def ini_values(path: Path, *, resolve_modes: bool = False) -> dict[str, str]:
    """`key = value` lines of a settings file (comments and sections left out), the last line of a key."""
    out: dict[str, str] = {}
    for line in ini_text(path).splitlines():
        line = line.split(";")[0].split("#")[0].strip()
        if "=" in line and not line.startswith("["):
            k, v = line.split("=", 1)
            key, value = k.strip().lower(), v.strip()
            if not key or not value:
                continue
            if resolve_modes and key in PICTURE_MODES:
                choices = PICTURE_MODES[key]
                value = value.lower()
                if key == "resolution":
                    value = RESOLUTION_ALIASES.get(value, value)
                if value != "default" and value not in choices:
                    try:
                        number = float(value)
                    except ValueError:
                        number = math.nan
                    # As in settings::load, an invalid duplicate leaves the previous valid pick in effect.
                    value = next((word for word, n in choices.items() if abs(n - number) < 1e-4),
                                 out.get(key, "default"))
            out[key] = value
    return out


def set_ini_values(path: Path, values: dict[str, str], section: str | None = None) -> bool:
    """Each `key = value` written into a settings file, its other lines kept: in place of the key's
    line, else after `[section]` (or at the end). False, and nothing written, if the file is there
    but cannot be read or written."""
    text = ini_text(path)
    if path.exists() and not text and path.stat().st_size:
        return False
    lines = text.splitlines()
    left = dict(values)
    for i, line in enumerate(lines):
        key = line.split(";")[0].split("#")[0].split("=", 1)[0].strip().lower()
        if "=" in line.split(";")[0].split("#")[0] and key in left:
            lines[i] = f"{key} = {left.pop(key)}"
    if left:
        new = [f"{k} = {v}" for k, v in left.items()]
        at = next((i + 1 for i, line in enumerate(lines) if section and line.strip().lower() == f"[{section}]"), None)
        if at is None:
            lines += ([f"[{section}]"] if section else []) + new
        else:
            lines[at:at] = new
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(lines) + "\n")
    except OSError:
        return False
    return True


def game_values(s: Settings) -> list[tuple[Path, dict[str, str], str | None]]:
    """The launcher's shared settings as the game's files keep them: (file, values, section)."""
    kind = next((k for k in FG_KINDS if k[0] == s.fg_kind), FG_KINDS[0])
    settings = {
        "resolution": s.resolution,
        "frame_rate": dict(FRAME_CAPS).get(s.frame_cap, "60"),
        "upscaler": "fsr" if s.upscaler == "fsr" else "off",
        "upscaler_mode": FSR_MODES.get(s.fsr_quality, "quality"),
        "frame_generation": kind[2] if s.frame_generation else "off",
        "frame_generator": kind[1],
    }
    menu = {
        "display_mode": "borderless" if s.fullscreen else "windowed",
        "controls": "mnk" if s.keyboard_mouse else "pad",
        "prompts": dict(BUTTON_ICONS).get(s.button_icons, "xbox"),
        SYNCED: "1",
    }
    controls = {"sensitivity": f"{mouse_range(s.mouse_sens):g}", "invert_y": "1" if s.mouse_invert_y else "0"}
    return [(GAME_SETTINGS, settings, "picture"), (MENU_FILE, menu, None), (CONTROLS_INI, controls, None)]


# The keys file's values the launcher sets itself (its mouse rows): a file with these alone is not
# the player's own layout.
LAUNCHER_KEYS = {"sensitivity", "invert_y"}


def keys_file_from_example(example: Path | None = None) -> bool:
    """Makes the keys file (CONTROLS_INI) from the built-in example, with every key and its comments,
    when it is missing, or when it holds only the launcher's own mouse values (as earlier launchers
    left it on a first start): those values kept in it. A player's own layout is left alone.
    Whether the file now has the full layout."""
    example = example or ROOT / "docs" / "controls.example.ini"
    have = ini_values(CONTROLS_INI) if CONTROLS_INI.exists() else {}
    if CONTROLS_INI.exists() and set(have) - LAUNCHER_KEYS:
        return True
    try:
        text = example.read_text()
        CONTROLS_INI.parent.mkdir(parents=True, exist_ok=True)
        CONTROLS_INI.write_text(text)
    except OSError:
        return False
    if have:
        set_ini_values(CONTROLS_INI, have)
    return True


def to_game(s: Settings, previous: dict[Path, dict[str, str]] | None = None, *,
            preset: bool = False, missing_only: bool = False) -> None:
    """Write a shared edit, the named picture preset, or the defaults missing on Play."""
    for path, all_values, section in game_values(s):
        values = all_values
        if preset and path == CONTROLS_INI:
            continue
        if preset and path == MENU_FILE:
            values = {"display_mode": values["display_mode"], SYNCED: "1"}
        if previous is not None:
            changed = {k: v for k, v in values.items() if v != previous[path][k]}
            if path == GAME_SETTINGS and s.frame_generation and changed.keys() & {"frame_generation", "frame_generator"}:
                changed.update(frame_generation=values["frame_generation"], frame_generator=values["frame_generator"])
            if path == MENU_FILE and changed:
                changed[SYNCED] = "1"
            values = changed
        if missing_only:
            saved = ini_values(path)
            if path == MENU_FILE and SYNCED in saved:
                continue  # F1 removes menu keys when the player chooses their defaults.
            values = {k: v for k, v in values.items() if k not in saved}
            if path == GAME_SETTINGS and ("frame_generation" in saved or "frame_generator" in saved):
                values.pop("frame_generation", None)
                values.pop("frame_generator", None)
        elif path == MENU_FILE and values and (preset or previous is not None):
            saved = ini_values(path)
            if SYNCED not in saved:
                # Install the mark only once the menu's other defaults are known.
                values = {**{k: v for k, v in all_values.items() if k not in saved}, **values}
        if path == CONTROLS_INI and (values or missing_only):
            saved = ini_values(path)
            if previous is not None and not (set(saved) - LAUNCHER_KEYS):
                values = {**{k: v for k, v in all_values.items() if k not in saved}, **values}
            keys_file_from_example()
        if values:
            set_ini_values(path, values, section)


def from_game(s: Settings) -> bool:
    """The shared settings read back from the game's files, where the game's menu may have changed
    them; values the launcher does not offer are left as they are. Whether any changed: then a
    preset they no longer match is Custom."""
    was = asdict(s)
    g = ini_values(GAME_SETTINGS, resolve_modes=True)
    if g.get("resolution") in RESOLUTIONS:
        s.resolution = g["resolution"]
    cap = {v: k for k, v in FRAME_CAPS}.get(g.get("frame_rate", ""))
    if cap:
        s.frame_cap = cap
    if g.get("upscaler") in ("fsr", "off"):
        s.upscaler = "fsr" if g["upscaler"] == "fsr" else "game"
    elif g.get("upscaler") == "default" and fsr_there() and amd_card_ids() is not None:
        s.upscaler = "fsr"
    mode = {v: k for k, v in FSR_MODES.items()}.get(g.get("upscaler_mode", ""))
    if mode:
        s.fsr_quality = mode
    if "frame_generation" in g or "frame_generator" in g:
        count = g.get("frame_generation", "default")
        s.frame_generation = count not in ("off", "default")
        generator = g.get("frame_generator", "default")
        if generator == "default" and count == "2x" and fsr_there() and amd_card_ids() is not None:
            generator = "fsr"
        if kind := next((k for k in FG_KINDS if (k[1], k[2]) == (generator, count)), None):
            s.fg_kind = kind[0]
    m = ini_values(MENU_FILE)
    if SYNCED in m:
        # The menu takes a setting's line out at its default: windowed, both inputs, automatic icons.
        s.fullscreen = m.get("display_mode", "windowed") == "borderless"
        s.keyboard_mouse = m.get("controls", "auto") != "pad"
        icons = {v: k for k, v in BUTTON_ICONS}.get(m.get("prompts", "auto"))
        if icons:
            s.button_icons = icons
    c = ini_values(CONTROLS_INI)
    try:
        if "sensitivity" in c:
            s.mouse_sens = mouse_range(float(c["sensitivity"]))
    except ValueError:
        pass
    if c.get("invert_y") in ("0", "1"):
        s.mouse_invert_y = c["invert_y"] == "1"
    changed = asdict(s) != was
    values = preset_values(s.preset)
    if changed and values and any(getattr(s, k) != v for k, v in values.items()):
        s.preset = "Custom"
    return changed


def launch_env(s: Settings, game: dict[str, str] | None = None) -> dict[str, str]:
    """The settings as run.sh's environment (larp's own LARP_* switches)."""
    env: dict[str, str] = {
        "LOG": str(LOG_FILE),
        "LARP_EXE": str(EXE),
        "GAME_DIR": str(s.game_path()),
        "LARP_HOME": str(STORE),
        # Resolution, window mode, frame cap, input, button icons, mouse, upscaler and frame
        # generation: the game's files (`to_game`), which its own menu changes too.
        # The numbers in the top left (F3 shows and hides them), in the chosen look.
        "LARP_PERF_OVERLAY": stats_style(s)[2] if s.stats_overlay else "0",
        "LARP_PANEL_STYLE": stats_style(s)[1],
        "LARP_PANEL_DETAIL": stats_style(s)[3],
    }
    # AMD FSR (4 where the card's runtime takes it, else 3.1 by itself) and its frame generation;
    # without AMD's DLLs the title's own upscaler.
    # (Asked whatever the upscaler now: the game's menu can turn FSR on for the next start.)
    if fsr_there():
        # Proton's amdxc64.dll offers AMD's FSR 4 (its amdxcffx64.dll in the prefix) only when
        # asked; the runtime then takes the newest the card runs: 4.1.x where it does, 3.1.6
        # where it does not (a card the driver's DLL refuses is answered with 3.1, as before).
        # Asked on every card: AMD's SDK 2.4 has FSR 4 for RX 7000, RX 6000 and Ryzen AI too,
        # and an RX 6700 XT ran FSR 4.1.1 for an hour (SlaktarnVI issue 12, 2026-12-07).
        if s.fsr4:
            env["FSR4_UPGRADE"] = "1"
            # FSR 4's frame generation (no ghost behind moving things, unlike FSR 3.1's) on an RX 9000
            # card, where a GE-Proton that hands it out is installed and no Proton is named by hand:
            # that Proton, in a folder of its own (one folder switched between two Protons is set up
            # again each time), and larp.exe told it runs on Windows 11 (proton-run.sh).
            ge = None if os.environ.get("PROTON") else ml_fg_proton()
            if ge and ml_frame_generation(s, game=game):
                env["PROTON"] = str(ge)
                env["PREFIX"] = str(STORE / "prefix-ge")
                env["LARP_WINE_WIN11"] = "1"
                env["LARP_FSR_FG_VERSION"] = "4.0"
        else:
            # FSR 3.1, by the player's choice: no upgrade asked of Proton.
            env["LARP_FSR_VERSION"] = "3"
    else:
        # No AMD FSR here: the game's own upscaler, whatever the files say.
        env["LARP_UPSCALER"] = "off"
        env["LARP_FRAME_GENERATION"] = "off"
    return env


def game_pids() -> list[int]:
    """The game's process: comm `main`, args with `larp.exe run`."""
    out = []
    for proc in Path("/proc").iterdir():
        if not proc.name.isdigit():
            continue
        try:
            comm = (proc / "comm").read_text().strip()
            args = (proc / "cmdline").read_bytes().replace(b"\0", b" ")
        except OSError:
            continue
        if comm == "main" and b"larp.exe" in args and b" run" in args:
            out.append(int(proc.name))
    return out


def last_fps() -> str | None:
    """The newest frame-rate line of the game's log, in short."""
    return last_fps_of(read_tail(LOG_FILE))


def last_fps_of(tail: str) -> str | None:
    lines = re.findall(r"host: ([\d.]+) fps, ([\d.]+) ms/frame .*?, (\d+) draws/frame", tail)
    if not lines:
        return None
    fps, ms, draws = lines[-1]
    return f"{float(fps):.1f} fps real · {float(ms):.1f} ms a frame · {float(draws):.0f} draws"


STEAM_ROOTS = (".steam/steam", ".steam/root", ".local/share/Steam", ".var/app/com.valvesoftware.Steam/.local/share/Steam",
               ".var/app/com.valvesoftware.Steam/data/Steam", "snap/steam/common/.local/share/Steam")


def proton_dir() -> Path | None:
    """The Proton the scripts run: our patched copy, PROTON, or Steam's Proton Experimental."""
    if os.environ.get("PROTON"):
        own = Path(os.environ["PROTON"])
        return own if (own / "files" / "bin" / "wine").exists() else None
    if os.environ.get("PATCHED", "1") == "1" and (BASE / "proton-patched" / "files" / "bin" / "wineserver").exists():
        return BASE / "proton-patched"
    home = Path.home()
    for steam in (home / root for root in STEAM_ROOTS):
        libraries = [steam]
        try:
            text = (steam / "steamapps" / "libraryfolders.vdf").read_text(errors="replace")
            libraries += [Path(p) for p in re.findall(r'"path"\s+"(.*?)"', text)]
        except OSError:
            pass
        for library in libraries:
            p = library / "steamapps" / "common" / "Proton - Experimental"
            if (p / "files" / "bin" / "wine").exists():
                return p
    return None


# The Proton Experimental the runs were tested with.
TESTED_PROTON = 20261112


# FSR 4's frame generation (AMD's machine-learning one, 4.0.2): it needs a Proton whose amdxc64.dll
# hands it out (`UpdateFfxApiProviderEx`: GE-Proton's, not Valve's Proton Experimental's), and the
# program told it runs on Windows 11 (AMD's requirement; Wine's per-program version for larp.exe).
# GE-Proton 11-11 ended the game 2 to 4 s in, with or without Windows 11; 11-17 ran 4.0.2 for 7 minutes
# with the ghost behind the car gone (2026-12-08, RX 9070 XT); larp's testers name 11-16 and 11-17.
ML_FG_PROTON = (11, 16)


def ge_version(name: str) -> tuple[int, int] | None:
    """GE-Proton's version from its folder name or version file ("GE-Proton11-17"), else None."""
    m = re.search(r"GE-Proton(\d+)-(\d+)", name)
    return (int(m.group(1)), int(m.group(2))) if m else None


def hands_out_ml_fg(proton: Path) -> bool:
    """Whether a Proton's amdxc64.dll can hand out FSR 4's frame generation."""
    dll = proton / "files" / "lib" / "wine" / "x86_64-windows" / "amdxc64.dll"
    try:
        return b"UpdateFfxApiProviderEx" in dll.read_bytes()
    except OSError:
        return False


def ml_fg_proton(roots: list[Path] | None = None) -> Path | None:
    """The newest GE-Proton at least [`ML_FG_PROTON`] in Steam's compatibility tools that hands out
    FSR 4's frame generation, else None."""
    if roots is None:
        roots = [Path.home() / root / "compatibilitytools.d" for root in STEAM_ROOTS]
    found: dict[Path, tuple[int, int]] = {}
    for root in roots:
        try:
            tools = list(root.iterdir())
        except OSError:
            continue
        for tool in tools:
            version = ge_version(tool.name)
            if (version and version >= ML_FG_PROTON and (tool / "files" / "bin" / "wine").exists()
                    and hands_out_ml_fg(tool)):
                found.setdefault(tool.resolve(), version)
    return max(found, key=lambda p: found[p]) if found else None


def ml_frame_generation(s: "Settings", card_has_it: bool | None = None, game: dict[str, str] | None = None) -> bool:
    """Whether this start asks for FSR 4's frame generation: AMD FSR as the upscaler with FSR 4 on, FSR's
    frame generation, and an RX 9000 card (FSR 4's frame generation runs on those only)."""
    values = game_values(s)[0][1]
    if game is not None:
        if "frame_generation" in game or "frame_generator" in game:
            values.update(frame_generation="default", frame_generator="default")
        values.update(game)
    if not (s.fsr4 and values["upscaler"] in ("fsr", "default")
            and values["frame_generator"] in ("fsr", "default")
            and values["frame_generation"] in ("2x", "3x", "4x", "5x", "6x")):
        return False
    return can_fsr4() if card_has_it is None else card_has_it


def proton_note(proton: Path) -> str:
    """What is to be said of a Proton ("": nothing)."""
    try:
        version = (proton / "version").read_text(errors="replace").strip()
    except OSError:
        return "no version file: is this a Proton folder?"
    if (ge := ge_version(version)) and ge >= ML_FG_PROTON and hands_out_ml_fg(proton):
        return ""
    if "GE-Proton" in version or "cachyos" in version.lower():
        return "not the Proton that was tested: the driver's side of some builds crashes on the game's shaders; Proton Experimental is"
    if m := re.search(r"experimental.*-(20\d{6})", version):
        return "older than the one tested: update Proton Experimental in Steam" if int(m.group(1)) < TESTED_PROTON else ""
    return "not Proton Experimental, which is what was tested"


def system_info(game_dir: Path | None = None) -> list[tuple[str, str, bool]]:
    """(what, found, all right) for the system check."""
    rows = []
    cpu = "?"
    try:
        for line in open("/proc/cpuinfo"):
            if line.startswith("model name"):
                cpu = line.split(":", 1)[1].strip()
                break
    except OSError:
        pass
    rows.append(("Processor", cpu, cpu != "?"))
    ram_gb = 0.0
    try:
        for line in open("/proc/meminfo"):
            if line.startswith("MemTotal"):
                ram_gb = int(line.split()[1]) / 1024 / 1024
    except OSError:
        pass
    rows.append(("Memory", f"{ram_gb:.0f} GB" + ("" if ram_gb >= 30 else " (the game wants about 30: under it the PC swaps and stutters)"), ram_gb >= 15))
    gpu = "?"
    if shutil.which("lspci"):
        try:
            out = subprocess.run(["lspci"], capture_output=True, text=True, timeout=5).stdout
            for line in out.splitlines():
                if re.search(r"VGA|3D controller|Display controller", line):
                    gpu = line.split(": ", 1)[-1]
                    if "AMD" in gpu or "ATI" in gpu:
                        break
        except (OSError, subprocess.SubprocessError):
            pass
    if "AMD" in gpu or "ATI" in gpu:
        gpu = card_display_name() or gpu
    memory = card_memory_gb()
    # Built-in graphics with the PC's memory to share (issues 58, 59: a Ryzen AI MAX with 121 GB was
    # told 4 GB was missing): both figures, not "missing", but untested here.
    shared = shared_card_memory_gb()
    if 0 < memory < 7 and shared >= 16:
        rows.append(("Graphics card", gpu + f", {memory:.0f} GB of its own and {shared:.0f} GB shared with the PC's "
                     "memory (built-in graphics: not tested here)", gpu != "?"))
    else:
        rows.append(("Graphics card", gpu + (f", {memory:.0f} GB" if memory else "")
                     + (" (8 GB is the least: the picture is black for the most part with less)" if 0 < memory < 7 else ""),
                     gpu != "?" and not 0 < memory < 7))
    proton = proton_dir()
    rows.append(("Proton", str(proton) if proton else "missing (Proton Experimental from Steam, or PROTON=)", proton is not None))
    if proton:
        note = proton_note(proton)
        rows.append(("Proton's version", note or "as tested", not note))
    # FSR 4's frame generation, on the cards that run it (not needed to play: FSR 3.1's is used without).
    if can_fsr4():
        ge = ml_fg_proton()
        rows.append(("FSR 4 frame generation",
                     f"{ge.name}, used when FSR 4 and FSR frame generation are on (no ghost behind moving things)" if ge
                     else "install GE-Proton 11-16 or newer (for example with ProtonUp-Qt) for it; until then FSR 3.1's "
                          "frame generation is used, which leaves a ghost behind fast-moving things", ge is not None))
    folder = game_dir or Settings.load().game_path()
    game = game_exe(folder)
    fault = folder_fault(folder)
    rows.append(("Game files", fault or (str(folder) if game else f"no executable in {folder}"), game is not None and not fault))
    bar, ok = resizable_bar()
    rows.append(("Resizable BAR", bar, ok))
    rows.append(("The program", "found" if EXE.exists() else "missing (linux/setup-build.sh)", EXE.exists()))
    compiler, ok = shader_compiler()
    rows.append(("Microsoft's shader compiler", compiler, ok))
    fsr = fsr_there()
    rows.append(("AMD FidelityFX", "found" if fsr else "missing: the game's own upscaler is used", fsr))
    rows.append(("Launch script", "found" if (BASE / "run.sh").exists() else "missing", (BASE / "run.sh").exists()))
    return rows


# ---------------------------------------------------------------- the window

ACCENT = "#ff5c8a"
ACCENT2 = "#ffa14d"

STYLE = """
* { font-family: "Inter", "Noto Sans", sans-serif; font-size: 10pt; color: #eef0f3; }
QLabel#wordmark { font-size: 15pt; font-weight: 700; letter-spacing: 3px; color: #ffffff; }
QLabel#credit { font-size: 9pt; color: rgba(255,255,255,0.62); }
QPushButton#nav { background: transparent; border: none; border-bottom: 2px solid transparent; padding: 8px 2px;
    margin: 0 12px; color: rgba(255,255,255,0.66); font-size: 10pt; font-weight: 600; letter-spacing: 1px; }
QPushButton#nav:hover { color: #ffffff; }
QPushButton#nav:checked { color: #ffffff; border-bottom: 2px solid """ + ACCENT + """; }
QLabel#herotitle { font-size: 30pt; font-weight: 800; color: #ffffff; }
QLabel#herosub { font-size: 11pt; color: rgba(255,255,255,0.78); }
QLabel#pagetitle { font-size: 20pt; font-weight: 700; color: #ffffff; }
QLabel#pagesub { color: rgba(255,255,255,0.65); }
QLabel#group { font-size: 8.5pt; font-weight: 700; color: rgba(255,255,255,0.55); letter-spacing: 2px; }
QLabel#rowtitle { font-size: 10.5pt; color: #f1f2f4; font-weight: 500; }
QLabel#rowdesc { font-size: 9pt; color: rgba(255,255,255,0.55); }
QFrame#rows { background: rgba(14,15,20,0.80); border: 1px solid rgba(255,255,255,0.08); border-radius: 4px; }
QFrame#divider { background: rgba(255,255,255,0.07); max-height: 1px; min-height: 1px; border: none; }
QComboBox, QSpinBox { background: rgba(255,255,255,0.06); border: 1px solid rgba(255,255,255,0.14); border-radius: 3px;
    padding: 5px 10px; min-height: 22px; min-width: 180px; }
QComboBox:hover, QSpinBox:hover { border-color: rgba(255,255,255,0.32); }
QComboBox:focus, QSpinBox:focus { border-color: """ + ACCENT + """; }
QComboBox::drop-down { border: none; width: 22px; }
QComboBox QAbstractItemView { background: #17181e; border: 1px solid #2c2e37; selection-background-color: #3a2230;
    outline: none; padding: 4px; }
QRadioButton { spacing: 10px; }
QRadioButton::indicator { width: 14px; height: 14px; border-radius: 8px; border: 2px solid rgba(255,255,255,0.4); background: transparent; }
QRadioButton::indicator:checked { border: 5px solid """ + ACCENT + """; background: #ffffff; }
QPushButton#seg, QPushButton#segfirst, QPushButton#seglast { background: rgba(10,10,14,0.55); border: 1px solid rgba(255,255,255,0.16);
    padding: 7px 18px; color: rgba(255,255,255,0.8); font-weight: 600; border-radius: 0; }
QPushButton#segfirst { border-top-left-radius: 3px; border-bottom-left-radius: 3px; }
QPushButton#seglast { border-top-right-radius: 3px; border-bottom-right-radius: 3px; }
QPushButton#seg:checked, QPushButton#segfirst:checked, QPushButton#seglast:checked {
    background: rgba(255,92,138,0.22); border-color: """ + ACCENT + """; color: #ffffff; }
QPushButton#ghost { background: rgba(10,10,14,0.55); border: 1px solid rgba(255,255,255,0.22); border-radius: 3px;
    padding: 9px 20px; color: #eef0f3; font-weight: 600; }
QPushButton#ghost:hover { border-color: rgba(255,255,255,0.5); }
QPushButton#ghost:disabled { color: rgba(255,255,255,0.3); border-color: rgba(255,255,255,0.1); }
QPushButton#play { background: qlineargradient(x1:0,y1:0,x2:1,y2:0, stop:0 """ + ACCENT + """, stop:1 """ + ACCENT2 + """);
    color: #1a0a10; border: none; border-radius: 3px; font-size: 15pt; font-weight: 800; letter-spacing: 4px; padding: 14px 64px; }
QPushButton#play:hover { background: qlineargradient(x1:0,y1:0,x2:1,y2:0, stop:0 #ff7aa0, stop:1 #ffb56e); }
QPushButton#play:disabled { background: rgba(255,255,255,0.12); color: rgba(255,255,255,0.4); }
QLabel#status { color: rgba(255,255,255,0.72); }
QLabel#chip { background: rgba(10,10,14,0.6); border: 1px solid rgba(255,255,255,0.16); border-radius: 3px;
    padding: 4px 10px; color: #f1f2f4; font-size: 9pt; font-weight: 600; }
QLabel#ok { color: #6fdc9b; } QLabel#bad { color: #ff7d6e; }
QPlainTextEdit { background: rgba(8,8,11,0.85); border: 1px solid rgba(255,255,255,0.08); border-radius: 4px;
    font-family: "JetBrains Mono", "Noto Sans Mono", monospace; font-size: 9pt; color: #c8ccd2; padding: 6px; }
QSlider::groove:horizontal { height: 4px; background: rgba(255,255,255,0.18); border-radius: 2px; }
QSlider::sub-page:horizontal { background: """ + ACCENT + """; border-radius: 2px; }
QSlider::handle:horizontal { background: #ffffff; width: 14px; margin: -6px 0; border-radius: 7px; }
QScrollArea, QScrollArea > QWidget > QWidget { border: none; background: transparent; }
QScrollBar:vertical { background: transparent; width: 8px; }
QScrollBar::handle:vertical { background: rgba(255,255,255,0.2); border-radius: 4px; min-height: 30px; }
QScrollBar::add-line, QScrollBar::sub-line { height: 0; }
QStackedWidget, QWidget#page { background: transparent; }
"""


def run_window() -> int:
    from PySide6.QtCore import QProcess, QProcessEnvironment, QRectF, QSize, Qt, QTimer
    from PySide6.QtGui import QColor, QLinearGradient, QPainter, QPixmap
    from PySide6.QtWidgets import (
        QAbstractButton, QApplication, QButtonGroup, QComboBox, QFrame, QHBoxLayout, QLabel,
        QMainWindow, QMessageBox, QPlainTextEdit, QPushButton, QScrollArea, QSlider,
        QStackedWidget, QVBoxLayout, QWidget,
    )

    app = QApplication(sys.argv)
    app.setApplicationName("Valhalla")
    app.setStyleSheet(STYLE)
    begin_log()

    class Backdrop(QWidget):
        """The title's key art over the whole window in two layers: a soft,
        blurred one deep behind and the sharp art in front. Both follow the
        mouse a little (the front one more: parallax) and drift slowly. The
        Play page shows the art; the settings pages the soft layer, darker."""

        DEPTH_FRONT = 22.0  # pixels the front layer moves, at the window's edge
        DEPTH_BACK = 9.0

        def __init__(self) -> None:
            super().__init__()
            self.art = QPixmap()
            self.load_art(Settings.load().game_path())
            self.dim = 0.0
            self.front = QPixmap()
            self.back = QPixmap()
            self.size_cached = (0, 0)
            self.offset = [0.0, 0.0]
            self.started = time.time()
            self.timer = QTimer(self)
            self.timer.timeout.connect(self.step)
            self.timer.start(16)

        def load_art(self, game_dir: Path) -> None:
            """The key art of the game in `game_dir`; again when the folder is chosen (the first start
            has none until then), the layers made anew for it."""
            self.art = next((QPixmap(str(p)) for p in key_art(game_dir) if p.exists()), QPixmap())
            self._soft = None
            self.size_cached = (0, 0)
            self.update()

        def layers(self) -> None:
            w, h = self.width(), self.height()
            if self.art.isNull() or self.size_cached == (w, h):
                return
            self.size_cached = (w, h)
            # Room for the layers to move: a little larger than the window.
            margin = 1.0 + 2.6 * self.DEPTH_FRONT / max(1, min(w, h))
            cw, ch = int(w * margin), int(h * margin)
            self.front = self.art.scaled(cw, ch, Qt.KeepAspectRatioByExpanding, Qt.SmoothTransformation)
            self.back = self.soft().scaled(int(cw * 1.04), int(ch * 1.04), Qt.KeepAspectRatioByExpanding,
                                           Qt.SmoothTransformation)

        def soft(self) -> "QPixmap":
            """The art blurred (Gaussian, once), for the deep layer: with Qt's own blur, so it needs no
            other library (without Pillow, as in the AppImage, the old way fell back to a blocky picture).
            Blurred with its edges' colours carried outwards first, so it does not fade at its edges."""
            if getattr(self, "_soft", None) is not None:
                return self._soft
            from PySide6.QtGui import QImage
            from PySide6.QtWidgets import QGraphicsBlurEffect, QGraphicsPixmapItem, QGraphicsScene
            pix = self.art.scaled(640, 360, Qt.KeepAspectRatioByExpanding, Qt.SmoothTransformation)
            radius = 28  # like the Gaussian of radius 14 at this size it replaces
            pad, w, h = radius * 2, pix.width(), pix.height()
            big = QImage(w + 2 * pad, h + 2 * pad, QImage.Format_ARGB32_Premultiplied)
            painter = QPainter(big)
            painter.drawPixmap(QRectF(0, 0, big.width(), big.height()), pix, QRectF(0, 0, w, h))
            painter.drawPixmap(pad, pad, pix)
            painter.end()
            scene = QGraphicsScene()
            item = QGraphicsPixmapItem(QPixmap.fromImage(big))
            effect = QGraphicsBlurEffect()
            effect.setBlurRadius(radius)
            effect.setBlurHints(QGraphicsBlurEffect.QualityHint)
            item.setGraphicsEffect(effect)
            scene.addItem(item)
            done = QImage(big.size(), QImage.Format_ARGB32_Premultiplied)
            done.fill(0)
            painter = QPainter(done)
            scene.render(painter, QRectF(0, 0, big.width(), big.height()), QRectF(0, 0, big.width(), big.height()))
            painter.end()
            self._soft = QPixmap.fromImage(done.copy(pad, pad, w, h))
            return self._soft

        def step(self) -> None:
            if not self.isVisible():
                return
            from PySide6.QtGui import QCursor
            pos = self.mapFromGlobal(QCursor.pos())
            w, h = max(1, self.width()), max(1, self.height())
            target = [max(-1.0, min(1.0, (pos.x() - w / 2) / (w / 2))),
                      max(-1.0, min(1.0, (pos.y() - h / 2) / (h / 2)))]
            t = time.time() - self.started
            target[0] += 0.18 * math.sin(t * 0.11)
            target[1] += 0.12 * math.cos(t * 0.08)
            moved = False
            for i in range(2):
                new = self.offset[i] + (target[i] - self.offset[i]) * 0.06
                moved |= abs(new - self.offset[i]) > 0.002
                self.offset[i] = new
            if moved:
                self.update()

        def draw(self, p: "QPainter", pix: "QPixmap", depth: float) -> None:
            w, h = self.width(), self.height()
            x = (w - pix.width()) / 2 - self.offset[0] * depth
            y = (h - pix.height()) / 2 - self.offset[1] * depth
            p.drawPixmap(int(x), int(y), pix)

        def paintEvent(self, _event: object) -> None:
            self.layers()
            p = QPainter(self)
            p.setRenderHint(QPainter.SmoothPixmapTransform)
            w, h = self.width(), self.height()
            p.fillRect(self.rect(), QColor("#0b0b10"))
            if not self.back.isNull():
                self.draw(p, self.back, self.DEPTH_BACK)
            if not self.front.isNull() and self.dim < 0.3:
                p.setOpacity(1.0 - self.dim / 0.3)
                self.draw(p, self.front, self.DEPTH_FRONT)
                p.setOpacity(1.0)
            top = QLinearGradient(0, 0, 0, 130)
            top.setColorAt(0, QColor(6, 6, 10, 220))
            top.setColorAt(1, QColor(6, 6, 10, 0))
            p.fillRect(0, 0, w, 130, top)
            bottom = QLinearGradient(0, h * 0.42, 0, h)
            bottom.setColorAt(0, QColor(6, 6, 10, 0))
            bottom.setColorAt(1, QColor(6, 6, 10, 240))
            p.fillRect(0, int(h * 0.42), w, h - int(h * 0.42), bottom)
            left = QLinearGradient(0, 0, w * 0.6, 0)
            left.setColorAt(0, QColor(6, 6, 10, 180))
            left.setColorAt(1, QColor(6, 6, 10, 0))
            p.fillRect(0, 0, int(w * 0.6), h, left)
            if self.dim:
                p.fillRect(self.rect(), QColor(8, 8, 12, int(255 * self.dim)))

    class Toggle(QAbstractButton):
        """A switch."""

        def __init__(self) -> None:
            super().__init__()
            self.setCheckable(True)
            self.setCursor(Qt.PointingHandCursor)

        def sizeHint(self) -> QSize:
            return QSize(40, 22)

        def paintEvent(self, _event: object) -> None:
            p = QPainter(self)
            p.setRenderHint(QPainter.Antialiasing)
            on = self.isChecked()
            track = QColor(ACCENT) if on else QColor("#3a3f47")
            if not self.isEnabled():
                track = QColor("#2a2e34")
            p.setPen(Qt.NoPen)
            p.setBrush(track)
            p.drawRoundedRect(QRectF(0, 2, 40, 18), 9, 9)
            p.setBrush(QColor("#ffffff" if self.isEnabled() else "#6b7079"))
            x = 22 if on else 2
            p.drawEllipse(QRectF(x, 4, 14, 14))

    def label(text: str, name: str, wrap: bool = False) -> QLabel:
        l = QLabel(text)
        l.setObjectName(name)
        l.setWordWrap(wrap)
        return l

    class Rows(QFrame):
        """A group of settings rows: title and description left, control right."""

        def __init__(self) -> None:
            super().__init__()
            self.setObjectName("rows")
            self.box = QVBoxLayout(self)
            self.box.setContentsMargins(0, 0, 0, 0)
            self.box.setSpacing(0)
            self.count = 0

        def add(self, title: str, desc: str, control: QWidget) -> QWidget:
            if self.count:
                d = QFrame()
                d.setObjectName("divider")
                self.box.addWidget(d)
            row = QWidget()
            h = QHBoxLayout(row)
            h.setContentsMargins(18, 12, 18, 12)
            text = QVBoxLayout()
            text.setSpacing(2)
            text.addWidget(label(title, "rowtitle"))
            if desc:
                text.addWidget(label(desc, "rowdesc", True))
            h.addLayout(text, 1)
            h.addSpacing(24)
            h.addWidget(control, 0, Qt.AlignRight | Qt.AlignVCenter)
            self.box.addWidget(row)
            self.count += 1
            return row

    def page(title: str, subtitle: str) -> tuple[QScrollArea, QVBoxLayout]:
        inner = QWidget()
        inner.setObjectName("page")
        inner.setMaximumWidth(900)
        v = QVBoxLayout(inner)
        v.setContentsMargins(48, 26, 48, 30)
        v.setSpacing(8)
        v.addWidget(label(title, "pagetitle"))
        v.addWidget(label(subtitle, "pagesub", True))
        v.addSpacing(14)
        area = QScrollArea()
        area.setWidgetResizable(True)
        area.setWidget(inner)
        return area, v

    def group(v: QVBoxLayout, name: str) -> Rows:
        v.addSpacing(8)
        v.addWidget(label(name.upper(), "group"))
        v.addSpacing(2)
        rows = Rows()
        v.addWidget(rows)
        return rows

    class Window(QMainWindow):
        def __init__(self) -> None:
            super().__init__()
            self.s = Settings.load()
            self.loading = True
            self.started_at = 0.0
            self.game: subprocess.Popen | None = None
            self.stopping = False
            self.tool: QProcess | None = None
            self.closing = False
            self.setWindowTitle("Valhalla")
            self.resize(1120, 740)
            self.setMinimumSize(980, 640)
            self.backdrop = Backdrop()
            self.setCentralWidget(self.backdrop)
            v = QVBoxLayout(self.backdrop)
            v.setContentsMargins(0, 0, 0, 0)
            v.setSpacing(0)

            # The top bar.
            bar = QHBoxLayout()
            bar.setContentsMargins(40, 18, 40, 0)
            bar.addWidget(label("VALHALLA", "wordmark"))
            bar.addSpacing(34)
            self.stack = QStackedWidget()
            self.nav = QButtonGroup(self)
            for i, name in enumerate(["PLAY", "GRAPHICS", "PERFORMANCE", "SYSTEM", "TOOLS", "CONTROLS"]):
                b = QPushButton(name)
                b.setObjectName("nav")
                b.setCheckable(True)
                b.setCursor(Qt.PointingHandCursor)
                b.clicked.connect(lambda _=False, i=i: self.go(i))
                self.nav.addButton(b, i)
                bar.addWidget(b)
            bar.addStretch(1)
            self.music_button = QPushButton("MUTE MUSIC")
            self.music_button.setObjectName("nav")
            self.music_button.setCursor(Qt.PointingHandCursor)
            self.music_button.clicked.connect(self.mute_music)
            bar.addWidget(self.music_button)
            bar.addSpacing(18)
            self.side_status = label("", "credit")
            bar.addWidget(self.side_status)
            bar.addSpacing(18)
            bar.addWidget(label("by Slaktarn", "credit"))
            v.addLayout(bar)
            v.addWidget(self.stack, 1)

            # Launcher music (QtMultimedia; without it the setting says so and stays off).
            self.music_loaded: Path | None = None
            self.music_seek = False
            self.game_running = False
            try:
                from PySide6.QtMultimedia import QAudioOutput, QMediaPlayer
                self.player = QMediaPlayer(self)
                self.audio = QAudioOutput(self)
                self.player.setAudioOutput(self.audio)
                self.player.mediaStatusChanged.connect(self.music_status)
            except ImportError:
                self.player = None

            self.build_play()
            self.build_graphics()
            self.build_performance()
            self.build_system()
            self.build_tools()
            self.build_controls()

            self.nav.button(0).setChecked(True)
            self.show_settings()
            self.connect_changes()
            self.loading = False
            self.timer = QTimer(self)
            self.timer.timeout.connect(self.tick)
            self.timer.start(2000)
            self.tick()
            self.check_for_update()

        # Pages.
        def go(self, i: int) -> None:
            self.stack.setCurrentIndex(i)
            self.backdrop.dim = 0.0 if i == 0 else 0.5
            self.backdrop.update()

        def build_play(self) -> None:
            hero = QWidget()
            hero.setObjectName("page")
            v = QVBoxLayout(hero)
            v.setContentsMargins(48, 20, 48, 40)
            v.setSpacing(10)
            v.addStretch(1)
            presets = QHBoxLayout()
            presets.setSpacing(0)
            self.preset_buttons = QButtonGroup(self)
            names = [*PRESETS, "Custom"]
            for i, name in enumerate(names):
                b = QPushButton(name.upper())
                b.setObjectName("segfirst" if i == 0 else "seglast" if i == len(names) - 1 else "seg")
                b.setCheckable(True)
                b.setCursor(Qt.PointingHandCursor)
                b.setProperty("preset", name)
                b.clicked.connect(lambda _=False, n=name: self.choose_preset(n))
                self.preset_buttons.addButton(b)
                presets.addWidget(b)
            presets.addSpacing(12)
            # A Custom set-up goes back to the preset it came from.
            self.back_button = QPushButton("BACK TO SMOOTH")
            self.back_button.setObjectName("ghost")
            self.back_button.setCursor(Qt.PointingHandCursor)
            self.back_button.clicked.connect(lambda: self.choose_preset(self.s.base_preset))
            presets.addWidget(self.back_button)
            presets.addStretch(1)
            v.addWidget(label("PRESET", "group"))
            v.addLayout(presets)
            self.suggest_line = label("", "rowdesc")
            v.addWidget(self.suggest_line)
            v.addSpacing(6)
            self.chips = QHBoxLayout()
            self.chips.setSpacing(8)
            self.chip_labels = [label("", "chip") for _ in range(5)]
            for c in self.chip_labels:
                self.chips.addWidget(c)
            self.chips.addStretch(1)
            v.addLayout(self.chips)
            v.addSpacing(14)
            row = QHBoxLayout()
            row.setSpacing(12)
            self.play_button = QPushButton("PLAY")
            self.play_button.setObjectName("play")
            self.play_button.setCursor(Qt.PointingHandCursor)
            self.play_button.clicked.connect(self.play)
            row.addWidget(self.play_button)
            self.stop_button = QPushButton("STOP")
            self.stop_button.setObjectName("ghost")
            self.stop_button.clicked.connect(self.stop)
            row.addWidget(self.stop_button)
            row.addSpacing(10)
            self.status = label("", "status")
            row.addWidget(self.status, 1)
            v.addLayout(row)
            self.checks_line = label("", "rowdesc", True)
            v.addWidget(self.checks_line)
            upd = QHBoxLayout()
            self.update_line = label("", "rowdesc", True)
            upd.addWidget(self.update_line)
            self.update_here = QPushButton("Update now")
            self.update_here.setObjectName("ghost")
            self.update_here.clicked.connect(self.update_now)
            upd.addWidget(self.update_here)
            upd.addStretch(1)
            v.addLayout(upd)
            self.update_line.hide()
            self.update_here.hide()
            self.summary_labels = {}
            self.stack.addWidget(hero)

        def build_graphics(self) -> None:
            area, v = page("Graphics", "Picture and AMD FidelityFX. Changes apply the next time the game starts.")
            rows = group(v, "Display")
            self.resolution = QComboBox()
            self.monitor = monitor_sizes()
            self.resolution.addItems(available_resolutions(self.monitor))
            rows.add("Output resolution", "The size the game renders its frame for.", self.resolution)
            self.fullscreen = Toggle()
            rows.add("Fullscreen", "Borderless fullscreen on the primary display; applies on the next launch. "
                     "On an ultrawide screen, 3440x1440 or 5120x1440 fill it: the interface across the whole "
                     "width and the movies kept 16:9.",
                     self.fullscreen)
            self.frame_cap = QComboBox()
            self.frame_cap.addItems([n for n, _ in FRAME_CAPS])
            rows.add("Frame rate cap", "The pace the game runs its frames at.", self.frame_cap)
            rows = group(v, "AMD FidelityFX")
            self.upscaler = QComboBox()
            self.upscaler.addItem("AMD FSR", "fsr")
            self.upscaler.addItem("The game's own", "game")
            rows.add("Upscaler", "AMD FSR on the PC, or the game's own upscaling.", self.upscaler)
            self.fsr_quality = QComboBox()
            for name, scale in FSR_QUALITY:
                self.fsr_quality.addItem(f"{name} ({scale * 100:.0f}%)", name)
            rows.add("FSR quality", "The share of the output the game renders before upscaling: Quality 67%, Balanced 59%, Performance 50%, Native AA 100%.", self.fsr_quality)
            self.fsr4 = Toggle()
            rows.add("FSR 4", "AMD's machine-learning upscaling, where the card's driver runs it (RX 9000, RX 7000, RX 6000 and Ryzen AI); FSR 3.1 elsewhere. Off: FSR 3.1.", self.fsr4)
            self.frame_generation = Toggle()
            rows.add("Frame generation", "Generated frames between the real ones (needs AMD FSR as the upscaler). "
                     "Fast-moving things can leave a ghost behind them; turn it off if that bothers you.",
                     self.frame_generation)
            self.fg_kind = QComboBox()
            for name, _, _ in FG_KINDS:
                self.fg_kind.addItem(name, name)
            rows.add("Frame generation type", "FSR 2x: AMD's, one generated to each real frame. MVFG 3x and 4x: built in, two or three.",
                     self.fg_kind)
            # (larp lights the game with its ray tracing: no stand-in light, no switch.)
            v.addStretch(1)
            self.stack.addWidget(area)

        def build_performance(self) -> None:
            area, v = page("Performance", "What is shown and written while playing.")
            rows = group(v, "While playing")
            self.stats_overlay = Toggle()
            rows.add("Stats overlay", "The box in the top left: the real and the shown frame rate, the frame's "
                     "times, the CPU, the GPU and memory. Off until you turn it on here; F3, F4 and F5 show and hide it "
                     "while playing.",
                     self.stats_overlay)
            self.stats_style = QComboBox()
            for name, *_ in STATS_STYLES:
                self.stats_style.addItem(name, name)
            rows.add("Stats box style", "SlaktarnVI: the full box. Compact: the rates, frame time, 30 seconds' average, "
                     "CPU and GPU. Detailed: the full box with a graph of the last frames' times. While playing "
                     "F3, F4 and F5 show, switch or hide them.",
                     self.stats_style)
            self.hw_log = Toggle()
            rows.add("Hardware log", "GPU and CPU once a second, beside the game's log.", self.hw_log)
            v.addStretch(1)
            self.stack.addWidget(area)

        def build_system(self) -> None:
            area, v = page("System", "What Valhalla found on this PC.")
            rows = group(v, "The game")
            self.game_label = label(str(self.s.game_path()), "rowdesc")
            cell = QWidget()
            ch = QHBoxLayout(cell)
            ch.setContentsMargins(0, 0, 0, 0)
            ch.addWidget(self.game_label)
            change = QPushButton("Change…")
            change.setObjectName("ghost")
            change.clicked.connect(self.choose_game_dir)
            ch.addWidget(change)
            find = QPushButton("Find it")
            find.setObjectName("ghost")
            find.clicked.connect(lambda: self.find_game(ask_first=False))
            ch.addWidget(find)
            rows.add("Game folder", "Your own copy of the game (the folder with its executable). "
                     "Valhalla ships without any game files.", cell)
            rows = group(v, "Launcher music")
            self.music = Toggle()
            rows.add("Launcher music", "Plays while this window is open: the built-in track, Valhalla nights, or a "
                     "file of your own. It stops while the game runs and goes on when it ends." if self.player is not None else
                     "Needs Qt Multimedia, which this PySide6 does not have.", self.music)
            self.music_file_label = label("", "rowdesc")
            cell = QWidget()
            ch = QHBoxLayout(cell)
            ch.setContentsMargins(0, 0, 0, 0)
            ch.addWidget(self.music_file_label)
            self.music_choose = QPushButton("Choose…")
            self.music_choose.setObjectName("ghost")
            self.music_choose.clicked.connect(self.choose_music)
            ch.addWidget(self.music_choose)
            self.music_builtin = QPushButton("Built-in")
            self.music_builtin.setObjectName("ghost")
            self.music_builtin.clicked.connect(self.builtin_music)
            ch.addWidget(self.music_builtin)
            rows.add("Music file", "The built-in track, or MP3, OGG, Opus, FLAC, WAV or M4A of your own on this PC.", cell)

            def bar(low: int, high: int) -> tuple[QWidget, QSlider, QLabel]:
                cell = QWidget()
                h = QHBoxLayout(cell)
                h.setContentsMargins(0, 0, 0, 0)
                b = QSlider(Qt.Horizontal)
                b.setRange(low, high)
                b.setFixedWidth(150)
                value = label("", "rowdesc")
                value.setFixedWidth(40)
                h.addWidget(b)
                h.addWidget(value)
                return cell, b, value

            cell, self.music_start, self.music_start_label = bar(0, 600)
            self.music_start.sliderReleased.connect(self.seek_music)
            rows.add("Start at", "Where it begins, and begins again when it ends.", cell)
            cell, self.music_volume, self.music_volume_label = bar(0, 100)
            rows.add("Volume", "How loud. MUTE MUSIC in the top bar silences it at once.", cell)
            rows = group(v, "This PC")
            for what, found, ok in system_info():
                value = label(found, "rowdesc")
                value.setAlignment(Qt.AlignRight | Qt.AlignVCenter)
                cell = QWidget()
                ch = QHBoxLayout(cell)
                ch.setContentsMargins(0, 0, 0, 0)
                ch.addWidget(value)
                ch.addWidget(label("●", "ok" if ok else "bad"))
                rows.add(what, "", cell)
            v.addStretch(1)
            self.stack.addWidget(area)

        def build_tools(self) -> None:
            area, v = page("Tools", "Preparation and files.")
            rows = group(v, "Preparation")
            self.dlls_button = QPushButton("Get the DLLs")
            self.dlls_button.setObjectName("ghost")
            self.dlls_button.clicked.connect(self.setup_dlls)
            rows.add("Microsoft's shader compiler and AMD FSR", "Needed: d3dcompiler_47.dll and dxil.dll, without which the "
                     "world is black; and FSR's two DLLs. From Microsoft's and AMD's own releases, each checked by its "
                     "SHA-256; DLLs already there are kept. Downloads about 125 MB.", self.dlls_button)
            if APPIMAGE:
                # The DLLs are inside the AppImage.
                self.dlls_button.setText("Included")
                self.dlls_button.setEnabled(False)
            self.update_button = QPushButton("Download" if APPIMAGE else "Update")
            self.update_button.setObjectName("ghost")
            self.update_button.clicked.connect(self.update_now)
            self.update_button.setEnabled(bool(APPIMAGE) or ((ROOT / ".git").is_dir() and (ROOT / "install.sh").is_file()))
            rows.add("Update SlaktarnVI",
                     f"This is SlaktarnVI {bundled_version() or '(unknown version)'}. Opens the download page of the newest "
                     "SlaktarnVI.AppImage: put it in place of this file. Your settings, saves and caches are kept."
                     if APPIMAGE else
                     "Brings it up to date (git pull) and builds again what changed: the program, its "
                     "shaders and the DLLs. Restart the launcher afterwards. The same as running install.sh again.",
                     self.update_button)
            self.clear_button = QPushButton("Clear caches")
            self.clear_button.setObjectName("ghost")
            self.clear_button.clicked.connect(self.clear_caches)
            rows.add("Clear caches", "For when something looks wrong after an update: deletes the game's pipelines and "
                     "streamed files and the driver's caches (asks first). Your saves and settings are kept. The next "
                     "start makes the pipelines again at the menu (some minutes).", self.clear_button)
            rows = group(v, "Files")
            b = QPushButton("Open")
            b.setObjectName("ghost")
            b.clicked.connect(lambda: self.open_path(LOG_FILE))
            rows.add("The game's log", str(LOG_FILE), b)
            b = QPushButton("Open")
            b.setObjectName("ghost")
            b.clicked.connect(lambda: self.open_path(LAUNCHER_LOG))
            rows.add("The launcher's log", str(LAUNCHER_LOG), b)
            b = QPushButton("Copy a report")
            b.setObjectName("ghost")
            b.clicked.connect(self.copy_report)
            rows.add("For a bug report", "This PC, the settings and the ends of both logs, on the clipboard. "
                     "Your folder's name is left out; read it before you post it.", b)
            v.addSpacing(10)
            v.addWidget(label("OUTPUT", "group"))
            self.console_out = QPlainTextEdit()
            self.console_out.setReadOnly(True)
            self.console_out.setMinimumHeight(220)
            v.addWidget(self.console_out, 1)
            self.stack.addWidget(area)

        def build_controls(self) -> None:
            area, v = page("Controls", "A connected controller works as before. "
                           "Changes apply the next time the game starts.")
            rows = group(v, "Keyboard and mouse")
            self.keyboard_mouse = Toggle()
            rows.add("Play with keyboard and mouse", "The game sees them as a controller.", self.keyboard_mouse)
            self.button_icons = QComboBox()
            for name, _ in BUTTON_ICONS:
                self.button_icons.addItem(name, name)
            rows.add("Button icons", "The buttons the game shows in its hints: Xbox's, the keyboard's keys or PlayStation's, whatever you play with.",
                     self.button_icons)

            def slider() -> tuple[QWidget, QSlider, QLabel]:
                cell = QWidget()
                h = QHBoxLayout(cell)
                h.setContentsMargins(0, 0, 0, 0)
                bar = QSlider(Qt.Horizontal)
                bar.setRange(20, 500)
                bar.setFixedWidth(150)
                value = label("", "rowdesc")
                value.setFixedWidth(34)
                h.addWidget(bar)
                h.addWidget(value)
                return cell, bar, value

            cell, self.mouse_sens, self.mouse_sens_label = slider()
            rows.add("Mouse sensitivity", "How far the view turns. Lower for mice with a high DPI.", cell)
            self.mouse_invert_y = Toggle()
            rows.add("Invert up and down", "Mouse up looks down.", self.mouse_invert_y)
            rows = group(v, "Keys")
            for what, keys in KEY_LIST:
                rows.add(what, keys, QWidget())
            keys = QPushButton("Edit my keys")
            keys.setObjectName("ghost")
            keys.clicked.connect(self.edit_keys)
            rows.add("Your own keys", f"Every key and mouse button, in {private(str(CONTROLS_INI))} (made from the built-in "
                     "example the first time). Read at the next start.", keys)
            v.addStretch(1)
            self.stack.addWidget(area)

        # Settings <-> widgets.
        def toggles(self) -> list:
            return [self.fullscreen, self.fsr4, self.frame_generation,
                    self.stats_overlay, self.hw_log,
                    self.keyboard_mouse, self.mouse_invert_y, self.music]

        def connect_changes(self) -> None:
            for w in (self.resolution, self.frame_cap, self.upscaler, self.fsr_quality, self.fg_kind, self.button_icons,
                      self.stats_style):
                w.currentIndexChanged.connect(self.changed)
            for w in self.toggles():
                w.toggled.connect(self.changed)
            for w in (self.mouse_sens, self.music_start, self.music_volume):
                w.valueChanged.connect(self.changed)

        def show_settings(self) -> None:
            s = self.s
            self.loading = True
            s.resolution = fitted_resolution(s.resolution, self.monitor)
            self.resolution.setCurrentText(s.resolution)
            self.fullscreen.setChecked(s.fullscreen)
            self.frame_cap.setCurrentText(s.frame_cap)
            self.upscaler.setCurrentIndex(max(0, self.upscaler.findData(s.upscaler)))
            self.fsr_quality.setCurrentIndex(max(0, self.fsr_quality.findData(s.fsr_quality)))
            self.fsr4.setChecked(s.fsr4)
            self.frame_generation.setChecked(s.frame_generation)
            self.fg_kind.setCurrentIndex(max(0, self.fg_kind.findData(s.fg_kind)))
            self.stats_overlay.setChecked(s.stats_overlay)
            self.stats_style.setCurrentIndex(max(0, self.stats_style.findData(stats_style(s)[0])))
            self.hw_log.setChecked(s.hw_log)
            self.keyboard_mouse.setChecked(s.keyboard_mouse)
            self.button_icons.setCurrentIndex(max(0, self.button_icons.findData(s.button_icons)))
            self.mouse_sens.setValue(int(round(s.mouse_sens * 100)))
            self.mouse_invert_y.setChecked(s.mouse_invert_y)
            self.music.setChecked(s.music and self.player is not None)
            self.music_start.setValue(s.music_start)
            self.music_volume.setValue(s.music_volume)
            for b in self.preset_buttons.buttons():
                b.setChecked(b.property("preset") == s.preset)
            self.refresh()
            self.loading = False

        def read_settings(self) -> None:
            s = self.s
            s.resolution = self.resolution.currentText()
            s.fullscreen = self.fullscreen.isChecked()
            s.frame_cap = self.frame_cap.currentText()
            s.upscaler = self.upscaler.currentData()
            s.fsr_quality = self.fsr_quality.currentData()
            s.fsr4 = self.fsr4.isChecked()
            s.frame_generation = self.frame_generation.isChecked()
            s.fg_kind = self.fg_kind.currentData()
            s.stats_overlay = self.stats_overlay.isChecked()
            s.stats_style = self.stats_style.currentData()
            s.hw_log = self.hw_log.isChecked()
            s.keyboard_mouse = self.keyboard_mouse.isChecked()
            s.button_icons = self.button_icons.currentData()
            s.mouse_sens = self.mouse_sens.value() / 100
            s.mouse_invert_y = self.mouse_invert_y.isChecked()
            s.music = self.music.isChecked()
            s.music_start = self.music_start.value()
            s.music_volume = self.music_volume.value()

        def refresh(self) -> None:
            s = self.s
            fsr = self.upscaler.currentData() == "fsr" and fsr_there()
            for w in (self.fsr_quality, self.fsr4, self.frame_generation, self.fg_kind):
                w.setEnabled(fsr)
            # (FSR 4 is asked on every card: the runtime takes 3.1 itself where the card's driver
            # does not run 4.)
            self.stats_style.setEnabled(self.stats_overlay.isChecked())
            self.mouse_sens_label.setText(f"{self.mouse_sens.value() / 100:.2f}")
            for w in (self.mouse_sens, self.mouse_invert_y):
                w.setEnabled(self.keyboard_mouse.isChecked())
            self.music.setEnabled(self.player is not None)
            for w in (self.music_choose, self.music_start, self.music_volume):
                w.setEnabled(self.player is not None and self.music.isChecked())
            self.music_start.setEnabled(self.music_start.isEnabled() and bool(s.music_file))  # (the built-in starts at 0)
            self.music_file_label.setText(Path(s.music_file).name if s.music_file else "Valhalla nights (built-in)")
            self.music_builtin.setEnabled(self.player is not None and self.music.isChecked() and bool(s.music_file))
            self.music_start_label.setText(clock(self.music_start.value()))
            self.music_volume_label.setText(f"{self.music_volume.value()}%")
            # (Which FSR runs is AMD's DLL's to say: the version is in the game's log and the stats box.)
            up = f"FSR {s.fsr_quality}" if s.upscaler == "fsr" else "GAME UPSCALER"
            chips = [s.resolution, up.upper(),
                     "FRAME GENERATION" if s.upscaler == "fsr" and s.frame_generation else "NO FRAME GENERATION",
                     "SERIES X", s.frame_cap.upper()]
            for c, text in zip(self.chip_labels, chips):
                c.setText(text)
            custom = s.preset == "Custom" and s.base_preset in PRESETS
            self.back_button.setVisible(custom)
            self.back_button.setText(f"BACK TO {s.base_preset.upper()}")
            if not hasattr(self, "suggested"):
                self.suggested = recommended_preset(card_memory_gb(), card_name())
            name, why = self.suggested
            self.suggest_line.setText(f"Suggested for this PC: {name} ({why})." + ("" if s.preset == name else
                                      f"  You have {s.preset}."))
            bad = [what for what, _, ok in system_info() if not ok]
            self.checks_line.setText("Everything Valhalla needs is in place." if not bad
                                     else "Missing: " + ", ".join(bad) + "  (see System)")
            for w in self.toggles():
                w.update()

        def changed(self, *_: object) -> None:
            if self.loading:
                return
            previous = {path: values for path, values, _ in game_values(self.s)}
            self.read_settings()
            if self.s.preset != "Custom" and any(
                getattr(self.s, k) != v for k, v in preset_values(self.s.preset).items()
            ):
                self.s.preset = "Custom"
                for b in self.preset_buttons.buttons():
                    b.setChecked(b.property("preset") == "Custom")
            self.refresh()
            self.s.save_launcher()
            to_game(self.s, previous)
            self.tick()

        def choose_preset(self, name: str) -> None:
            apply_preset(self.s, name)
            self.show_settings()
            self.s.save_launcher()
            if name in PRESETS:
                to_game(self.s, preset=True)
            self.tick()

        # Play, stop and the status.
        def play(self) -> None:
            if game_pids():
                QMessageBox.information(self, "Valhalla", "The game is running already.")
                return
            missing = [f"{what}: {found}" for what, found, ok in system_info() if not ok and what in
                       ("Proton", "Game files", "The program", "Launch script", "Resizable BAR",
                        "Microsoft's shader compiler")]
            if any(m.startswith("Game files") for m in missing) and self.find_game(ask_first=True):
                missing = [m for m in missing if not m.startswith("Game files")]
            if missing:
                log("Play: not started, " + "; ".join(missing))
                QMessageBox.warning(self, "Valhalla", "The game cannot start yet.\n\n" + "\n".join(missing))
                return
            self.read_settings()
            from_game(self.s)
            requested = self.s.resolution
            self.show_settings()
            if self.s.resolution != requested and ini_values(GAME_SETTINGS, resolve_modes=True).get("resolution") == requested:
                set_ini_values(GAME_SETTINGS, {"resolution": self.s.resolution}, "picture")
            to_game(self.s, missing_only=True)
            self.s.save_launcher()
            env = dict(os.environ)
            own = launch_env(self.s, ini_values(GAME_SETTINGS, resolve_modes=True))
            env.update(own)
            if not self.s.hw_log:
                env["NO_HW_LOG"] = "1"
            log("Play: preset " + self.s.preset + "\n" + "\n".join(f"  {k}={v}" for k, v in sorted(own.items())))
            # What the script and Proton say goes to the launcher's log, the game's own to its log.
            try:
                LOG_DIR.mkdir(parents=True, exist_ok=True)
                said = open(LAUNCHER_LOG, "ab")
            except OSError:
                said = subprocess.DEVNULL
            try:
                self.game = subprocess.Popen(["bash", str(BASE / "run.sh")], cwd=BASE, env=env,
                                             stdout=said, stderr=subprocess.STDOUT, start_new_session=True)
            except OSError as e:
                log(f"the start script did not start: {e}")
                QMessageBox.warning(self, "Valhalla", f"The start script did not start: {e}")
                return
            finally:
                if said is not subprocess.DEVNULL:
                    said.close()
            self.started_at = time.time()
            self.stopping = False
            self.tick()

        def ended(self, code: int) -> None:
            """The game's script ended: said in the log, and to the user when nobody asked for it."""
            secs = int(time.time() - self.started_at)
            log(f"the game ended after {secs} s, code {code}" + (" (stopped here)" if self.stopping else ""))
            # What was changed in the game's own menu shows here too, and is the next game's.
            if from_game(self.s):
                self.s.save_launcher()
                self.show_settings()
                self.refresh()
                log("  settings changed in the game's menu: shown here")
            if code == 0 or self.stopping:
                self.last_session_text = None
                return
            tail = read_tail(LOG_FILE) if LOG_FILE.exists() and LOG_FILE.stat().st_mtime >= self.started_at - 1 else ""
            why = why_it_ended(tail + read_tail(LAUNCHER_LOG, 2_000) if "larp-linux:" not in tail else tail)
            log("  " + why)
            self.last_session_text = None
            box = QMessageBox(self)
            box.setIcon(QMessageBox.Warning)
            box.setWindowTitle("Valhalla")
            box.setText(f"The game stopped by itself after {secs // 60}:{secs % 60:02d}.\n\n" + private(why))
            copy = box.addButton("Copy a report", QMessageBox.ActionRole)
            logs = box.addButton("Open the logs", QMessageBox.ActionRole)
            box.addButton("Close", QMessageBox.RejectRole)
            box.exec()
            if box.clickedButton() is copy:
                self.copy_report()
                QMessageBox.information(self, "Valhalla", "The report is on the clipboard: paste it into an issue on GitHub. "
                                        "Read it first; your folder's name is left out.")
            elif box.clickedButton() is logs:
                self.open_path(LOG_DIR)

        def copy_report(self) -> None:
            QApplication.clipboard().setText(report(self.s))
            self.console_out.appendPlainText("The report is on the clipboard. Read it before you post it.")

        def stop(self) -> None:
            self.stopping = True
            for pid in game_pids():
                try:
                    os.kill(pid, signal.SIGTERM)
                except OSError:
                    pass
            self.tick()

        def tick(self) -> None:
            if self.game is not None and (code := self.game.poll()) is not None:
                self.game = None
                self.ended(code)
            running = bool(game_pids()) or (self.game is not None and self.game.poll() is None)
            self.play_button.setEnabled(not running)
            self.stop_button.setEnabled(running)
            self.game_running = running
            self.update_music()
            if running:
                secs = int(time.time() - self.started_at) if self.started_at else 0
                fps = last_fps() if secs > 5 or not self.started_at else None
                text = "Running" + (f"  ·  {secs // 60}:{secs % 60:02d}" if self.started_at else "")
                if fps:
                    text += f"  ·  {fps}"
                self.status.setText(text)
                self.side_status.setText("●  GAME RUNNING")
            else:
                s = self.s
                parts = [s.resolution,
                         (f"FSR {s.fsr_quality}" if s.upscaler == "fsr" else "Game upscaler"),
                         ("Frame generation" if s.upscaler == "fsr" and s.frame_generation else None),
                         "Series X", s.frame_cap]
                if getattr(self, "last_session_text", None) is None:
                    self.last_session_text = last_session(LOG_FILE) or ""
                self.status.setText("Ready" + (f"  ·  {self.last_session_text}" if self.last_session_text else ""))
                self.side_status.setText("")

        # Tools.
        def setup_dlls(self) -> None:
            if self.tool is not None:
                return
            self.console_out.clear()
            self.dlls_button.setEnabled(False)
            self.dlls_button.setText("Fetching…")
            self.go(4)
            self.nav.button(4).setChecked(True)
            self.run_steps([["bash", str(BASE / "setup-dlls.sh")]], dict(os.environ))

        def tools_idle(self) -> None:
            """The Tools buttons back, once no step runs."""
            self.tool = None
            self.dlls_button.setEnabled(not APPIMAGE)
            self.dlls_button.setText("Included" if APPIMAGE else "Get the DLLs")
            self.update_button.setText("Download" if APPIMAGE else "Update")
            self.update_button.setEnabled(bool(APPIMAGE) or ((ROOT / ".git").is_dir() and (ROOT / "install.sh").is_file()))

        def steps_failed(self, reason: str) -> None:
            """A step failed: the steps after it are not run, nothing is called done and Play does not follow
            (PR #45 by BottyIvan)."""
            log(f"failed: {reason}")
            self.tools_idle()
            updating, self.updating = getattr(self, "updating", None), None
            self.refresh()
            self.tick()
            self.console_out.appendPlainText(f"\nFailed: {reason}")
            if updating is not None:
                QMessageBox.warning(self, "Valhalla", f"The update failed: {reason}.\n\nIts output is in TOOLS.")

        def run_steps(self, steps: list[list[str]], env: dict[str, str]) -> None:
            if not steps:
                self.tools_idle()
                if getattr(self, "updating", None) is not None:
                    before, self.updating = self.updating, None
                    after = Path(__file__).stat().st_mtime if Path(__file__).exists() else 0
                    QMessageBox.information(self, "Valhalla", "The update is done." + (
                        "\n\nThe launcher itself was updated: close it and start it again." if after != before else
                        "") + "\n\nIts output is in TOOLS.")
                self.refresh()
                self.tick()
                self.console_out.appendPlainText("\nDone.")
                return
            proc = QProcess(self)
            proc.setWorkingDirectory(str(BASE))
            penv = QProcessEnvironment()
            for k, v in env.items():
                penv.insert(k, v)
            proc.setProcessEnvironment(penv)
            proc.setProcessChannelMode(QProcess.MergedChannels)

            def said() -> None:
                text = re.sub(r"\x1b\[[0-9;]*m", "", bytes(proc.readAllStandardOutput()).decode(errors="replace")).rstrip()
                self.console_out.appendPlainText(text)
                log(text)
            proc.readyReadStandardOutput.connect(said)

            def done(code: int, status: QProcess.ExitStatus) -> None:
                log(f"ended, code {code}: {' '.join(steps[0][1:])}")
                if self.tool is not proc or self.closing:  # (a window being closed has no buttons left to set)
                    return
                name = next((Path(a).name for a in steps[0] if a.endswith(".sh")), Path(steps[0][0]).name)
                if status != QProcess.ExitStatus.NormalExit:
                    self.steps_failed(f"{name} crashed (code {code})")
                elif code != 0:
                    self.steps_failed(f"{name} ended with code {code}")
                else:
                    self.run_steps(steps[1:], env)
            proc.finished.connect(done)

            def not_started(error: QProcess.ProcessError) -> None:
                if error == QProcess.ProcessError.FailedToStart and self.tool is proc and not self.closing:
                    self.steps_failed(f"could not start {steps[0][0]}: {proc.errorString()}")
            proc.errorOccurred.connect(not_started)
            log("$ " + " ".join(steps[0][1:]))
            self.console_out.appendPlainText("$ " + " ".join(steps[0][1:]))
            self.tool = proc
            proc.start(steps[0][0], steps[0][1:])

        def find_game(self, ask_first: bool) -> bool:
            """Looks for the game in the usual places and offers what it found; whether one was taken."""
            if ask_first and QMessageBox.question(self, "Valhalla", "The game's folder is not set. Look for it in the "
                                                  "usual places (home, Games, Steam's libraries, other drives)?") != QMessageBox.Yes:
                return False
            QApplication.setOverrideCursor(Qt.WaitCursor)
            try:
                found = find_game_dirs()
            finally:
                QApplication.restoreOverrideCursor()
            if not found:
                QMessageBox.information(self, "Valhalla", "No copy of the game was found in the usual places. Choose its "
                                        "folder with SYSTEM, Game folder, Change.")
                return False
            if len(found) == 1:
                chosen = str(found[0])
                if QMessageBox.question(self, "Valhalla", f"Found:\n\n{private(chosen)}\n\nUse this folder?") != QMessageBox.Yes:
                    return False
            else:
                from PySide6.QtWidgets import QInputDialog
                chosen, ok = QInputDialog.getItem(self, "Valhalla", "Copies of the game found; which one?",
                                                  [str(p) for p in found], 0, False)
                if not ok:
                    return False
            self.s.game_dir = chosen
            self.s.save_launcher()
            self.game_label.setText(chosen)
            self.backdrop.load_art(self.s.game_path())
            self.refresh()
            return True

        def check_for_update(self) -> None:
            """Asks GitHub, once a start and in the background, whether a newer version is out."""
            if APPIMAGE:
                self.check_for_release()
                return
            if not (ROOT / ".git").is_dir() or not shutil.which("git"):
                return
            proc = QProcess(self)
            penv = QProcessEnvironment.systemEnvironment()
            penv.insert("GIT_TERMINAL_PROMPT", "0")
            proc.setProcessEnvironment(penv)

            def fetched(code: int, *_: object) -> None:
                if code != 0 or self.closing:
                    return
                try:
                    out = subprocess.run(["git", "-C", str(ROOT), "rev-list", "--count", "HEAD..@{u}"],
                                         capture_output=True, text=True, timeout=10).stdout
                except (OSError, subprocess.SubprocessError):
                    return
                note = update_note(out)
                if note:
                    log("update: " + note)
                    self.update_line.setText(note)
                    self.update_line.show()
                    self.update_here.show()
            proc.finished.connect(fetched)
            proc.start("git", ["-C", str(ROOT), "fetch", "--quiet", "origin"])
            QTimer.singleShot(30_000, lambda: proc.state() != QProcess.NotRunning and proc.kill())
            self.update_check = proc

        def check_for_release(self) -> None:
            """The AppImage's check: GitHub's newest release against VERSION, in the background."""
            from PySide6.QtCore import QUrl
            from PySide6.QtNetwork import QNetworkAccessManager, QNetworkReply, QNetworkRequest

            have = bundled_version()
            if not have:
                return
            self.net = QNetworkAccessManager(self)
            request = QNetworkRequest(QUrl(LATEST_API))
            request.setRawHeader(b"Accept", b"application/vnd.github+json")
            request.setTransferTimeout(15_000)
            reply = self.net.get(request)

            def answered() -> None:
                reply.deleteLater()
                if self.closing or reply.error() != QNetworkReply.NetworkError.NoError:
                    return
                try:
                    latest = str(json.loads(bytes(reply.readAll().data()).decode()).get("tag_name", ""))
                except (ValueError, AttributeError):
                    return
                note = release_note(latest, have)
                if note:
                    log("update: " + note)
                    self.update_line.setText(note)
                    self.update_line.show()
                    self.update_here.show()
            reply.finished.connect(answered)

        def update_now(self) -> None:
            if APPIMAGE:
                # A new AppImage replaces this one: its download page.
                from PySide6.QtCore import QUrl
                from PySide6.QtGui import QDesktopServices
                QDesktopServices.openUrl(QUrl(RELEASES_URL))
                return
            if self.tool is not None:
                return
            if game_pids():
                QMessageBox.information(self, "Valhalla", "Close the game first.")
                return
            self.console_out.clear()
            self.update_button.setEnabled(False)
            self.update_button.setText("Updating…")
            self.updating = Path(__file__).stat().st_mtime
            self.go(4)
            self.nav.button(4).setChecked(True)
            self.run_steps([["bash", str(ROOT / "install.sh"), "--no-launch", "--no-menu"]], dict(os.environ))

        def edit_keys(self) -> None:
            """Opens the user's controls.ini, made from larp's example the first time (with the mouse
            values the launcher set kept)."""
            if not keys_file_from_example():
                QMessageBox.warning(self, "Valhalla", f"The keys file could not be made from the example in "
                                    f"{ROOT / 'docs'}.")
                return
            self.open_path(CONTROLS_INI)

        def clear_caches(self) -> None:
            if self.tool is not None:
                return
            if game_pids():
                QMessageBox.information(self, "Valhalla", "Close the game first.")
                return
            there = [p for p in caches() if p.exists()]
            if not there:
                QMessageBox.information(self, "Valhalla", "There are no caches to clear.")
                return
            gb = sum(folder_bytes(p) for p in there) / (1 << 30)
            if QMessageBox.question(self, "Valhalla", f"Delete {gb:.1f} GB of caches?\n\n" + "\n".join(private(str(p)) for p in there)
                                    + "\n\nYour saves and settings are kept. The next start makes the pipelines again "
                                    "at the menu (some minutes). This cannot be undone.") != QMessageBox.Yes:
                return
            for p in there:
                shutil.rmtree(p, ignore_errors=True)
            log("caches cleared: " + ", ".join(str(p) for p in there))
            self.refresh()
            QMessageBox.information(self, "Valhalla", "The caches are cleared.")

        def closeEvent(self, event: object) -> None:
            """Closing stops a Tools job that is still running: said first, and the job's end is not acted on."""
            if self.tool is not None and self.tool.state() != QProcess.NotRunning:
                if QMessageBox.question(self, "Valhalla", "A job in Tools is still running. Closing the launcher "
                                        "stops it, and it starts over the next time.\n\nClose anyway?") != QMessageBox.Yes:
                    event.ignore()
                    return
                log("closed while a job ran: it was stopped")
            self.closing = True
            if self.tool is not None:
                self.tool.kill()
                self.tool.waitForFinished(3000)
            if self.player is not None:
                self.player.stop()
            event.accept()

        # Launcher music.
        def update_music(self) -> None:
            """Plays, pauses or stops the music as the settings and the game say."""
            if self.player is None:
                return
            from PySide6.QtCore import QUrl
            from PySide6.QtMultimedia import QMediaPlayer
            src = music_source(self.s)
            self.audio.setVolume(music_gain(self.s.music_volume))
            self.music_button.setVisible(src is not None)
            self.music_button.setText("MUSIC ON" if self.s.music_muted else "MUTE MUSIC")
            if src is None:
                if self.music_loaded is not None:
                    self.player.stop()
                    self.player.setSource(QUrl())
                    self.music_loaded = None
                return
            if src != self.music_loaded:
                self.music_loaded = src
                self.music_seek = True  # music_status seeks and starts it once it is loaded
                self.player.setSource(QUrl.fromLocalFile(str(src)))
                return
            if self.music_seek:
                return
            playing = self.player.playbackState() == QMediaPlayer.PlayingState
            if music_wanted(self.s, self.game_running):
                if not playing:
                    self.player.play()
            elif playing:
                self.player.pause()

        def music_status(self, status: object) -> None:
            from PySide6.QtMultimedia import QMediaPlayer
            if status in (QMediaPlayer.LoadedMedia, QMediaPlayer.BufferedMedia) and self.music_seek:
                self.music_seek = False
                self.player.setPosition(music_start_ms(music_start_s(self.s), self.player.duration()))
                self.update_music()
            elif status == QMediaPlayer.EndOfMedia:
                self.player.setPosition(music_start_ms(music_start_s(self.s), self.player.duration()))
                self.update_music()
            elif status == QMediaPlayer.InvalidMedia:
                log(f"launcher music: cannot play {self.s.music_file}: {self.player.errorString()}")
                self.music_seek = False

        def seek_music(self) -> None:
            if self.player is not None and self.music_loaded is not None and not self.music_seek:
                self.player.setPosition(music_start_ms(self.music_start.value() if self.s.music_file else 0,
                                                       self.player.duration()))

        def mute_music(self) -> None:
            self.s.music_muted = not self.s.music_muted
            self.s.save_launcher()
            self.update_music()

        def choose_music(self) -> None:
            from PySide6.QtWidgets import QFileDialog
            start = str(Path(self.s.music_file).parent) if self.s.music_file else str(Path.home() / "Music")
            chosen, _ = QFileDialog.getOpenFileName(self, "Launcher music", start,
                                                    "Music (" + " ".join("*" + t for t in MUSIC_TYPES) + ")")
            if not chosen:
                return
            self.s.music_file = chosen
            self.s.music_muted = False
            self.s.save_launcher()
            self.refresh()
            self.update_music()

        def builtin_music(self) -> None:
            """Back to the built-in track."""
            self.s.music_file = ""
            self.s.music_muted = False
            self.s.save_launcher()
            self.refresh()
            self.update_music()

        def choose_game_dir(self) -> None:
            from PySide6.QtWidgets import QFileDialog
            chosen = QFileDialog.getExistingDirectory(self, "The game's folder", str(self.s.game_path()))
            if not chosen:
                return
            if game_exe(Path(chosen)) is None:
                QMessageBox.warning(self, "Valhalla", "There is no game executable in that folder"
                                    + (f" ({os.environ['GAME_EXE']}, named by GAME_EXE)." if os.environ.get("GAME_EXE") else "."))
                return
            fault = folder_fault(Path(chosen))
            if fault:
                QMessageBox.warning(self, "Valhalla", f"That folder cannot be used: {fault}.")
                return
            self.s.game_dir = chosen
            self.s.save_launcher()
            self.game_label.setText(chosen)
            self.backdrop.load_art(self.s.game_path())
            self.refresh()

        def open_path(self, path: Path) -> None:
            if not path.exists():
                QMessageBox.information(self, "Valhalla", f"{path} does not exist yet.")
                return
            subprocess.Popen(["xdg-open", str(path)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                             start_new_session=True)

    w = Window()
    w.show()
    return app.exec()


def selftest() -> int:
    """Checks the launcher without a window and without the game: python3 launcher/valhalla.py --selftest."""
    global can_fsr4, ml_fg_proton, GAME_SETTINGS, MENU_FILE, CONTROLS_INI
    # (The AppImage has the DLLs and the program inside: no setup scripts.)
    for script in ("run.sh", "proton-run.sh", "hw-log.py") + (() if APPIMAGE else ("setup-build.sh", "setup-dlls.sh")):
        assert (BASE / script).exists(), f"{script} in linux/"
    s = apply_preset(Settings(), "Smooth")
    env = launch_env(s)
    # The shared settings are the game's files', not pinned by the environment (but no FSR here).
    for pinned in ("LARP_RESOLUTION", "LARP_FRAME_RATE", "LARP_DISPLAY_MODE", "LARP_CONTROLS", "LARP_PROMPTS",
                   "LARP_MOUSE_SENS", "LARP_MOUSE_INVERT_Y", "LARP_UPSCALER_SCALE", "LARP_FRAME_GENERATOR"):
        assert pinned not in env, pinned
    assert env["LARP_PERF_OVERLAY"] == ("1" if s.stats_overlay else "0")
    if fsr_there():
        assert "LARP_UPSCALER" not in env and "LARP_FRAME_GENERATION" not in env
    else:
        assert env["LARP_UPSCALER"] == "off" and env["LARP_FRAME_GENERATION"] == "off"
    shared = lambda s: {k: v for _, values, _ in game_values(s) for k, v in values.items()}
    assert shared(s)["resolution"] == s.resolution and shared(s)["frame_rate"] in dict(FRAME_CAPS).values()
    assert env["LARP_EXE"].endswith("larp.exe") and env["LARP_HOME"] == str(STORE)
    s.upscaler, s.frame_generation = "fsr", True
    for name, generator, count in FG_KINDS:
        s.fg_kind = name
        assert (shared(s)["frame_generator"], shared(s)["frame_generation"]) == (generator, count)
    assert apply_preset(Settings(), "Smooth").frame_generation and Settings().preset == "Smooth"
    for name, prompts in BUTTON_ICONS:
        s.button_icons = name
        assert shared(s)["prompts"] == prompts
    s.keyboard_mouse, s.button_icons = True, Settings().button_icons
    assert shared(s)["prompts"] == "xbox" and shared(s)["controls"] == "mnk"
    # Every preset names only settings there are, with choices there are.
    known = {f.name for f in fields(Settings)}
    for name, values in PRESETS.items():
        assert set(values) <= known, (name, set(values) - known)
        assert values["frame_cap"] in dict(FRAME_CAPS) and values["fsr_quality"] in dict(FSR_QUALITY), name
        assert values["fg_kind"] in [k[0] for k in FG_KINDS] and values["resolution"] in RESOLUTIONS, name
    assert apply_preset(Settings(), "Uncapped").frame_cap == "No limit"
    s.fsr4 = False
    if fsr_there():
        assert launch_env(s)["LARP_FSR_VERSION"] == "3"
    s.fsr4 = True
    assert "LARP_FSR_VERSION" not in launch_env(s)
    s.fg_kind = FG_KINDS[0][0]
    assert (shared(s)["upscaler"], shared(s)["frame_generation"], shared(s)["frame_generator"]) == ("fsr", "2x", "fsr")
    assert all(name in FSR_MODES for name, _ in FSR_QUALITY), "every FSR quality has the game's name"
    for cap, rate in FRAME_CAPS:
        s.frame_cap = cap
        assert shared(s)["frame_rate"] == rate
    # Only resolutions the monitor can show: ultrawide on an ultrawide monitor, 16:9 there with bars.
    assert resolution_fits("3440x1440", (3440, 1440)) and resolution_fits("2560x1440", (3440, 1440))
    assert not resolution_fits("5120x1440", (3440, 1440)) and not resolution_fits("3440x1440", (2560, 1440))
    assert not resolution_fits("3840x2160", (2560, 1440)) and not resolution_fits("3440x1440", None)
    assert "3440x1440" not in available_resolutions([(2560, 1440)]) and "3440x1440" in available_resolutions([(3440, 1440)])
    assert fitted_resolution("3840x2160", [(2560, 1440)]) == "2560x1440" and fitted_resolution("3440x1440", [(1920, 1080)]) == "1920x1080"
    assert fitted_resolution("3440x1440", [(3440, 1440)]) == "3440x1440"
    # A 1440p monitor beside two 1080p ones, a 1080p one primary (issue #62): 1440p is offered and kept.
    three = [(1920, 1080), (2560, 1440), (1920, 1080)]
    assert "2560x1440" in available_resolutions(three) and "3840x2160" not in available_resolutions(three)
    assert fitted_resolution("2560x1440", three) == "2560x1440"
    assert "1280x720" in available_resolutions([]) and "3440x1440" not in available_resolutions([])
    assert xrandr_sizes("DP-1 connected primary 1920x1080+0+0 (normal) 527mm\nDP-2 connected 2560x1440+1920+0\n"
                        "HDMI-1 disconnected (normal)\nHDMI-2 connected (normal)\n") == [(1920, 1080), (2560, 1440)]
    # Written into the game's files, changed by the game's menu as it writes, read back.
    import tempfile
    real = (GAME_SETTINGS, MENU_FILE, CONTROLS_INI)
    with tempfile.TemporaryDirectory() as d:
        GAME_SETTINGS, MENU_FILE, CONTROLS_INI = Path(d) / "settings.ini", Path(d) / "menu_style.ini", Path(d) / "controls.ini"
        GAME_SETTINGS.write_text("; the game's file\n[picture]\nresolution = default\nframe_rate = default ; cap\n[untested]\ntexture_quality = low\n")
        CONTROLS_INI.write_text("move_up = W\nsensitivity = 1\n")
        a = apply_preset(Settings(), "Smooth")
        a.mouse_sens = 1.5
        to_game(a)
        text = GAME_SETTINGS.read_text()
        assert "resolution = 2560x1440" in text and "frame_rate = 60" in text and "texture_quality = low" in text, text
        assert text.index("upscaler_mode = quality") < text.index("[untested]"), "new keys in [picture]"
        assert "move_up = W" in CONTROLS_INI.read_text() and ini_values(CONTROLS_INI)["sensitivity"] == "1.5"
        # Native ultrawide: offered, written, and read back from the game's menu.
        assert set(ULTRAWIDE) <= set(RESOLUTIONS)
        u = apply_preset(Settings(), "Smooth")
        u.resolution = "3440x1440"
        to_game(u)
        assert ini_values(GAME_SETTINGS)["resolution"] == "3440x1440"
        back = apply_preset(Settings(), "Smooth")
        from_game(back)
        assert (back.resolution, back.preset) == ("3440x1440", "Custom"), back
        to_game(a)
        b = apply_preset(Settings(), "Smooth")
        b.mouse_sens = 1.5
        assert not from_game(b) and b.preset == "Smooth", "as written: nothing changed"
        # The game's menu: a 30 fps cap, windowed (the menu takes the line out), FSR Balanced.
        set_ini_values(GAME_SETTINGS, {"frame_rate": "30", "upscaler_mode": "balanced"})
        MENU_FILE.write_text("".join(f"{k} = {v}\n" for k, v in ini_values(MENU_FILE).items() if k != "display_mode"))
        c = apply_preset(Settings(), "Smooth")
        assert from_game(c)
        assert (c.frame_cap, c.fullscreen, c.fsr_quality, c.mouse_sens, c.preset) == ("30 fps", False, "Balanced", 1.5, "Custom"), c
        # A value the launcher does not offer (the game's ultra quality) leaves the launcher's.
        set_ini_values(GAME_SETTINGS, {"upscaler_mode": "ultra quality"})
        assert not from_game(c) and c.fsr_quality == "Balanced"
        previous = {path: values for path, values, _ in game_values(c)}
        set_ini_values(GAME_SETTINGS, {"resolution": "3440x1440"})
        c.frame_cap = "40 fps"
        to_game(c, previous)
        game = ini_values(GAME_SETTINGS)
        assert (game["frame_rate"], game["resolution"]) == ("40", "3440x1440")
        to_game(c, missing_only=True)
        assert ini_values(GAME_SETTINGS)["upscaler_mode"] == "ultra quality"
        assert "display_mode" not in ini_values(MENU_FILE)
        set_ini_values(GAME_SETTINGS, {"frame_generation": "off", "frame_generator": "mvfg"})
        from_game(c)
        previous = {path: values for path, values, _ in game_values(c)}
        c.frame_generation, c.fg_kind = True, "FSR 2x"
        to_game(c, previous)
        assert (ini_values(GAME_SETTINGS)["frame_generation"], ini_values(GAME_SETTINGS)["frame_generator"]) == ("2x", "fsr")
        controls = CONTROLS_INI.read_bytes()
        set_ini_values(MENU_FILE, {"prompts": "ps"})
        to_game(apply_preset(c, "Smooth"), preset=True)
        assert CONTROLS_INI.read_bytes() == controls and ini_values(MENU_FILE)["prompts"] == "ps"
        MENU_FILE.write_text("controls = pad\n")
        previous = {path: values for path, values, _ in game_values(c)}
        c.button_icons = "Keyboard keys"
        to_game(c, previous)
        menu = ini_values(MENU_FILE)
        assert (menu["display_mode"], menu["controls"], menu["prompts"]) == ("borderless", "pad", "keys")
        GAME_SETTINGS.write_text("frame_generation = 3x\n")
        to_game(c, missing_only=True)
        assert "frame_generator" not in ini_values(GAME_SETTINGS)
        set_ini_values(GAME_SETTINGS, {"frame_generation": "default", "frame_generator": "default"})
        from_game(c)
        assert not c.frame_generation and not ml_frame_generation(c, True, ini_values(GAME_SETTINGS))
        GAME_SETTINGS.write_text("upscaler = default\nframe_generation = 1.0\nframe_generation = typo\n")
        from_game(c)
        assert c.frame_generation and ml_frame_generation(c, True, ini_values(GAME_SETTINGS, resolve_modes=True))
        from unittest.mock import patch
        with patch.dict(globals(), {"fsr_there": lambda: True, "amd_card_ids": lambda: (0x7550, 0)}):
            for setting in ("", "frame_generator = default\n"):
                GAME_SETTINGS.write_text("frame_generation = 2x\n" + setting)
                c.fg_kind = "MVFG 3x"
                from_game(c)
                assert c.fg_kind == "FSR 2x"
        CONTROLS_INI.unlink()
        c.mouse_invert_y = True
        previous = {path: values for path, values, _ in game_values(c)}
        c.mouse_sens = 2.5
        to_game(c, previous)
        assert ini_values(CONTROLS_INI)["invert_y"] == "1"
        GAME_SETTINGS.write_text("resolution = 1440P\nresolution = typo\n")
        assert ini_values(GAME_SETTINGS, resolve_modes=True)["resolution"] == "2560x1440"
    # The keys file: made from the example on a first start, not from the mouse values alone; an
    # earlier launcher's file of the mouse values alone made whole, its values kept; a player's own kept.
    with tempfile.TemporaryDirectory() as d:
        example = Path(d) / "example.ini"
        example.write_text("; every key\nmove_up = W\nsensitivity = 1.0\ninvert_y = 0\n")
        CONTROLS_INI = Path(d) / "controls.ini"
        assert keys_file_from_example(example) and "; every key" in CONTROLS_INI.read_text()
        CONTROLS_INI.write_text("sensitivity = 1.5\ninvert_y = 1\n")
        assert keys_file_from_example(example)
        kept = ini_values(CONTROLS_INI)
        assert kept["move_up"] == "W" and kept["sensitivity"] == "1.5" and kept["invert_y"] == "1", kept
        assert "; every key" in CONTROLS_INI.read_text()
        CONTROLS_INI.write_text("move_up = I\n")
        assert keys_file_from_example(example) and CONTROLS_INI.read_text() == "move_up = I\n"
    GAME_SETTINGS, MENU_FILE, CONTROLS_INI = real
    tail = "2026-12-06T00:33:16Z  INFO larp_gpu::host: 55.6 fps, 18.0 ms/frame (4.7 ms preparing: copies 0.0 ms), 6745 draws/frame"
    assert last_fps_of(tail) == "55.6 fps real · 18.0 ms a frame · 6745 draws", last_fps_of(tail)
    assert why_it_ended("a\nlarp-linux: no dll\nexit 1") == "no dll"
    # The AppImage's update note: only for another release than its own.
    assert release_note("2026-12-09", "2026-12-08.3").startswith("SlaktarnVI 2026-12-09 is out")
    assert release_note("2026-12-08.3", "2026-12-08.3") == "" and release_note("", "x") == "" and release_note("x", "") == ""
    assert release_note("2026-12-08.2", "2026-12-08.3") == "", "an older release marked latest says nothing"
    assert release_note("2026-12-08.10", "2026-12-08.9").startswith("SlaktarnVI 2026-12-08.10")
    assert release_note("2026-12-09", "2026-12-08.3") and release_order("2026-12-08") == (2026, 12, 8, 0)
    # FSR 4 asked of Proton with FSR4_UPGRADE on every card (the runtime takes 3.1 itself where the
    # card's driver does not run 4); FSR 3.1 forced only by choice.
    import tempfile
    with tempfile.TemporaryDirectory() as d:
        def card(name: str, vendor: str, device: str, revision: str = "0xc0") -> None:
            dev = Path(d) / name / "device"
            dev.mkdir(parents=True)
            (dev / "vendor").write_text(vendor + "\n")
            (dev / "device").write_text(device + "\n")
            (dev / "revision").write_text(revision + "\n")
        assert can_fsr4(d)  # no card to read: the setting stands
        card("card0", "0x1002", "0x744c")  # RX 7900
        assert not can_fsr4(d) and amd_card_ids(d) == (0x744C, 0xC0)
        card("card1", "0x1002", "0x7550")  # RX 9070 XT
        assert can_fsr4(d)
        # Beside a processor's built-in graphics (less video memory): the card's name, not its.
        (Path(d) / "card0" / "device" / "mem_info_vram_total").write_text(str(512 << 20))
        (Path(d) / "card1" / "device" / "mem_info_vram_total").write_text(str(16 << 30))
        assert amd_card_ids(d) == (0x7550, 0xC0)
        # A card with its own memory beside built-in graphics: no shared figure (this PC's case).
        for card_name, own, shared in (("card0", 512 << 20, 15 << 30), ("card1", 16 << 30, 15 << 30)):
            (Path(d) / card_name / "device" / "mem_info_vram_total").write_text(str(own))
            (Path(d) / card_name / "device" / "mem_info_gtt_total").write_text(str(shared))
        assert shared_card_memory_gb(d) == 0
    with tempfile.TemporaryDirectory() as d:
        # Built-in graphics alone (a Ryzen AI MAX): 4 GB of its own, 60 GB shared.
        dev = Path(d) / "card0" / "device"
        dev.mkdir(parents=True)
        (dev / "mem_info_vram_total").write_text(str(4 << 30))
        (dev / "mem_info_gtt_total").write_text(str(60 << 30))
        assert shared_card_memory_gb(d) == 60
    real_can, can_fsr4 = can_fsr4, lambda: True
    fsr = launch_env(Settings(upscaler="fsr", fsr4=True))
    if fsr_there():
        assert fsr["FSR4_UPGRADE"] == "1" and "LARP_FSR_VERSION" not in fsr, fsr
        assert "FSR4_UPGRADE" not in launch_env(Settings(upscaler="fsr", fsr4=False))
    can_fsr4 = lambda: False
    # A card before the RX 9000: FSR 4 is asked for all the same, and the runtime answers with
    # 3.1 where the card's driver does not run it (an RX 6700 XT ran FSR 4.1.1, issue 12).
    older = launch_env(Settings(upscaler="fsr", fsr4=True))
    if fsr_there():
        assert older["FSR4_UPGRADE"] == "1" and "LARP_FSR_VERSION" not in older, older
    assert "FSR4_UPGRADE" not in launch_env(Settings(upscaler="game", fsr4=False))
    # FSR 4's frame generation: a GE-Proton 11-16 or newer whose amdxc64.dll hands it out, the newest.
    assert ge_version("GE-Proton11-17-x86_64") == (11, 17) and ge_version("1796543759 GE-Proton11-17") == (11, 17)
    assert ge_version("experimental-11.0-20261112") is None
    with tempfile.TemporaryDirectory() as d:
        def tool(name: str, shim: bool) -> None:
            lib = Path(d) / name / "files" / "lib" / "wine" / "x86_64-windows"
            lib.mkdir(parents=True)
            (Path(d) / name / "files" / "bin").mkdir()
            (Path(d) / name / "files" / "bin" / "wine").write_text("")
            (lib / "amdxc64.dll").write_bytes(b"MZ..UpdateFfxApiProviderEx.." if shim else b"MZ..")
        assert ml_fg_proton([Path(d)]) is None
        tool("GE-Proton11-11-x86_64", True)  # too old: it ended the game 2 to 4 s in
        tool("GE-Proton10-34", True)
        assert ml_fg_proton([Path(d)]) is None
        tool("GE-Proton11-17-x86_64", True)
        tool("GE-Proton11-20-x86_64", False)  # no shim that hands it out
        assert ml_fg_proton([Path(d), Path(d) / "missing"]).name == "GE-Proton11-17-x86_64"
        assert hands_out_ml_fg(Path(d) / "GE-Proton11-17-x86_64") and not hands_out_ml_fg(Path(d) / "GE-Proton11-20-x86_64")
    on = Settings(upscaler="fsr", fsr4=True, frame_generation=True, fg_kind="FSR 2x")
    assert ml_frame_generation(on, True) and not ml_frame_generation(on, False)
    for off in (Settings(upscaler="fsr", fsr4=False, frame_generation=True), Settings(upscaler="game", fsr4=True),
                Settings(upscaler="fsr", fsr4=True, frame_generation=False),
                Settings(upscaler="fsr", fsr4=True, frame_generation=True, fg_kind="MVFG 3x")):
        assert not ml_frame_generation(off, True), off
    real_ge, named = ml_fg_proton, os.environ.pop("PROTON", None)
    try:
        ml_fg_proton = lambda roots=None: Path("/tools/GE-Proton11-17-x86_64")
        can_fsr4 = lambda: True
        env = launch_env(on)
        if fsr_there():
            assert env["PROTON"] == "/tools/GE-Proton11-17-x86_64" and env["PREFIX"].endswith("prefix-ge"), env
            assert env["LARP_WINE_WIN11"] == "1" and env["LARP_FSR_FG_VERSION"] == "4.0", env
        assert "PROTON" not in launch_env(Settings(upscaler="fsr", fsr4=False, frame_generation=True))
        can_fsr4 = lambda: False  # a card before the RX 9000: FSR 3.1's frame generation, Proton as before
        assert "PROTON" not in launch_env(on) and "LARP_FSR_FG_VERSION" not in launch_env(on)
        ml_fg_proton, can_fsr4 = (lambda roots=None: None), (lambda: True)  # no such GE-Proton installed
        assert "PROTON" not in launch_env(on)
        os.environ["PROTON"] = "/my/own/proton"  # a Proton named by hand is kept
        ml_fg_proton = lambda roots=None: Path("/tools/GE-Proton11-17-x86_64")
        assert "PROTON" not in launch_env(on)
    finally:
        ml_fg_proton = real_ge
        os.environ.pop("PROTON", None)
        if named is not None:
            os.environ["PROTON"] = named
    can_fsr4 = real_can
    # The card's sold name from libdrm's list, by device and revision.
    ids = "# comment\n7550,\tC0,\tAMD Radeon RX 9070 XT\n7550,\tC3,\tAMD Radeon RX 9070\n"
    assert marketing_name(ids, 0x7550, 0xC0) == "AMD Radeon RX 9070 XT"
    assert marketing_name(ids, 0x7550, 0xC3) == "AMD Radeon RX 9070"
    assert marketing_name(ids, 0x7550, 0xC1) is None and marketing_name("", 1, 2) is None
    # The update line: only when the branch is behind.
    assert update_note("0\n") == "" and update_note("") == "" and update_note("x") == ""
    assert update_note("1\n").startswith("A new version is out (1 change)")
    assert "(12 changes)" in update_note("12")
    # The stats box's look, when it is on: SlaktarnVI's by default, the panel in two sizes, nothing when off.
    plain = launch_env(Settings(stats_overlay=True))
    assert plain["LARP_PANEL_STYLE"] == "slaktarn" and plain["LARP_PERF_OVERLAY"] == "1", plain
    compact = launch_env(Settings(stats_overlay=True, stats_style="Compact"))
    assert compact["LARP_PANEL_STYLE"] == "slaktarn" and compact["LARP_PERF_OVERLAY"] == "small"
    detailed = launch_env(Settings(stats_overlay=True, stats_style="Detailed"))
    assert detailed["LARP_PANEL_STYLE"] == "slaktarn" and detailed["LARP_PERF_OVERLAY"] == "1" and detailed["LARP_PANEL_DETAIL"] == "1"
    assert plain["LARP_PANEL_DETAIL"] == "0" and compact["LARP_PANEL_DETAIL"] == "0"
    assert all(style[1] == "slaktarn" for style in STATS_STYLES), "every size in SlaktarnVI's look"
    assert launch_env(Settings(stats_overlay=False))["LARP_PERF_OVERLAY"] == "0"
    # The stats box is off for a new player, and no preset turns it on or off.
    assert Settings().stats_overlay is False and launch_env(Settings())["LARP_PERF_OVERLAY"] == "0"
    assert all("stats_overlay" not in p for p in PRESETS.values())
    assert apply_preset(Settings(stats_overlay=True), "Smooth").stats_overlay is True
    assert launch_env(Settings(stats_style="gone"))["LARP_PANEL_STYLE"] == "slaktarn"
    for name in PRESETS:  # a preset leaves the look alone
        assert apply_preset(Settings(stats_style="Compact"), name).stats_style == "Compact"
    # Launcher music: on by default with the built-in track (from the start), a file of your own
    # from its chosen second, nothing when off or when the chosen file is gone.
    assert BUILTIN_MUSIC.is_file() and BUILTIN_MUSIC.stat().st_size < 4_000_000, BUILTIN_MUSIC
    assert Settings().music and music_source(Settings()) == BUILTIN_MUSIC
    assert music_source(Settings(music=False)) is None
    assert music_start_s(Settings()) == 0 and music_start_s(Settings(music_file="/x.ogg", music_start=20)) == 20
    with tempfile.TemporaryDirectory() as d:
        own = Path(d) / "mine.ogg"
        own.write_bytes(b"x")
        assert music_source(Settings(music_file=str(own))) == own
        assert music_source(Settings(music_file=str(Path(d) / "gone.ogg"))) is None
        assert music_source(Settings(music_file=str(Path(d) / "mine.txt"))) is None
    # No other project's name in what the launcher says.
    assert not any("larp" in what.lower() for what, _ in KEY_LIST)
    print("selftest ok")
    return 0



if __name__ == "__main__":
    if "--selftest" in sys.argv:
        sys.exit(selftest())
    if "--dry-run" in sys.argv:
        settings = Settings.load()
        for k, v in sorted(launch_env(settings, ini_values(GAME_SETTINGS, resolve_modes=True)).items()):
            print(f"{k}={v}")
        print(f"bash {BASE / 'run.sh'}")
        sys.exit(0)
    sys.exit(run_window())
