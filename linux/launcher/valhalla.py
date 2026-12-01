#!/usr/bin/env python3
"""Valhalla launcher, by Slaktarn.

Settings before the game starts (graphics, AMD FSR upscaling and frame
generation, Series X or S profile, performance), a system check, shader
preparation, and Play / Stop. It starts the game through run-7900.sh with
the settings as its environment, so every run is the same as the tested ones.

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
import signal
import subprocess
import sys
import time
from dataclasses import asdict, dataclass, field, fields
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = HERE.parent  # the folder with run-7900.sh, game/, the Proton copy
# Caches, saves and settings: beside the scripts, or outside VIctory's source
# tree when they lie in one (the runtime refuses game-derived output inside
# it): ~/.local/share/valhalla, or VALHALLA_HOME.
STORE = (Path(os.environ.get("VALHALLA_HOME") or Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local" / "share") / "valhalla")
         if (BASE.parent / ".victory-root").exists() else BASE)
SETTINGS_FILE = STORE / "victory-data" / "launcher.json"
KEYS_FILE = STORE / "keys.txt"  # the user's own keys, if there are any
LOG_DIR = STORE / "logs"
LOG_FILE = LOG_DIR / "valhalla.log"  # the game's (the run before: valhalla-previous.log)
LAUNCHER_LOG = LOG_DIR / "launcher.log"  # this program's, with what the start scripts say
# The program: bin/ in a package, else this tree's build.
EXE = next((p for p in (BASE / "bin" / "valhalla.exe",
                        BASE / "target-7900" / "x86_64-pc-windows-msvc" / "diag" / "valhalla.exe",
                        *(BASE.parent / "target" / d / "valhalla.exe"
                          for d in ("x86_64-pc-windows-msvc/diag", "x86_64-pc-windows-msvc/release", "diag", "release")))
            if p.exists()),
           BASE / "bin" / "valhalla.exe")
FIDELITYFX = BASE / "keep" / "fidelityfx"
SHADER_CACHE = STORE / "victory-data" / "cache-7900" / "shaders"


def game_exe(folder: Path) -> Path | None:
    """The game's executable in `folder`, as run-7900.sh picks it: GAME_EXE names it, else the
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
    said = re.findall(r"^VALHALLA: (.*)$", tail, re.M)
    if said:
        return said[-1]
    if m := re.findall(r"VIctory: (unhandled exception .*|host GPU failure.*|fatal.*)", tail):
        return "The game crashed: " + m[-1][:300]
    lines = [line for line in tail.splitlines() if line.strip() and not re.match(r"(info|fixme|warn):", line)]
    return "The game ended by itself. The last lines of its log:\n\n" + "\n".join(line[:200] for line in lines[-6:])


def report(s: "Settings") -> str:
    """All a bug report needs, for the clipboard: the PC, the settings, and the logs' ends."""
    out = ["### PC"] + [f"{'ok     ' if ok else 'MISSING'} {what}: {found}" for what, found, ok in system_info()]
    out += ["", "### Settings"] + [f"{k}={v}" for k, v in sorted(asdict(s).items()) if k != "game_dir"]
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
    """AMD's upscaler is in keep/fidelityfx."""
    return (FIDELITYFX / "amd_fidelityfx_upscaler_dx12.dll").exists()


def shader_compiler() -> tuple[str, bool]:
    """Microsoft's shader compiler, without which the world is black: what is there, and whether it will do."""
    for folder in (BASE / "keep" / "ms-d3d", EXE.parent):
        try:
            data = (folder / "d3dcompiler_47.dll").read_bytes()
        except OSError:
            continue
        if "6.3.9600".encode("utf-16-le") in data:
            return "too old (6.3.9600): the world would be black; use a Windows 10 or 11 SDK's", False
        return "found", True
    return "missing: the world would be black (put d3dcompiler_47.dll in keep/ms-d3d)", False


def shaders_prepared() -> bool:
    """Whether this PC has translated the game's shaders (Tools > Prepare)."""
    try:
        return any(SHADER_CACHE.iterdir())
    except OSError:
        return False
# The title's own key art and logo, read from its folder when the window opens.
def key_art(game_dir: Path) -> list[Path]:
    return [game_dir / "xbs_splash.png", game_dir / "xbs_logo_480.png"]

RESOLUTIONS = ["1280x720", "1664x936", "1920x1080", "2560x1440", "3840x2160"]
# Name, render scale (of the output) for AMD FSR.
FSR_QUALITY = [
    ("Native AA", 1.0),
    ("Quality", 0.6667),
    ("Balanced", 0.5882),
    ("Performance", 0.5),
    ("Ultra Performance", 0.3333),
]
# Name, frame interval the title is paced at (ms): whole vblanks of 60 Hz, as
# on the console. (16 ms ticks put 30 fps video on a 2-2-2-3 tick cadence:
# Bink's logo video juddered, 2026-11-26.)
FRAME_CAPS = [("30 fps", "33.333"), ("60 fps", "16.667")]


# Name, VICTORY_KEY_GUIDE: the box on the screen that names the keys.
# (The layout's name: the keys mean other things on foot and in a vehicle.)
KEY_GUIDE = [("Layout name at changes", "layout"), ("Only with F1", "0"), ("Always on", "always")]

# The keys in short (docs/keyboard-mouse.md has all of them).
KEY_LIST = [
    ("Mouse", "Click into the game's window to hold the mouse. Esc, Alt+Tab or F2 frees it."),
    ("On foot", "W A S D move · Shift run · Space jump · Ctrl crouch · Q cover · R reload · "
                "Tab weapon wheel (hold) · E pick up · F interact, enter · G throw · left mouse fire · "
                "right mouse aim"),
    ("Vehicle", "W accelerate · S brake, reverse · A D steer · Space handbrake · Shift boost · Ctrl or H horn · "
                "F leave"),
    ("Both", "C look behind · P phone, out and away · M map (wheel zooms, click marks) · Esc pause · Page Up and Down mouse sensitivity · Z radar · 1 2 3 4 or arrows D-pad · Enter accept · "
             "Backspace back"),
    ("Layout", "F changes between on foot and vehicle. Caps Lock changes it by hand when it guessed wrong."),
    ("F1", "The settings menu in the game: mouse sliders and every key. F1 or Esc closes it."),
]


@dataclass
class Settings:
    preset: str = "High"
    resolution: str = "2560x1440"
    upscaler: str = "fsr"  # "game": the title's own; "fsr": AMD FSR on the host
    fsr_quality: str = "Quality"
    fsr4: bool = True  # FSR 4 (machine learning, RDNA 4) in place of FSR 3.1
    frame_generation: bool = True
    frame_cap: str = "60 fps"
    reflections_hold: bool = True
    ambient: float = 0.8
    ray_tracing: bool = False  # experimental, about a third slower
    safe_mode: bool = False  # without the newest, faster ways
    stats_overlay: bool = True
    stats_overlay_style: str = "full"
    skip_intro: bool = True
    hw_log: bool = True
    keyboard_mouse: bool = True  # keyboard and mouse as the game's pad
    mouse_sens: float = 1.0
    mouse_sens_y: float = 1.0  # up and down, on top of mouse_sens
    mouse_aim: float = 1.0  # while aiming, on top
    mouse_invert_y: bool = False
    key_guide: str = KEY_GUIDE[0][0]  # the keys on the screen (KEY_GUIDE)
    game_dir: str = ""  # the game's folder (its own files); empty: game/ beside Valhalla

    def game_path(self) -> Path:
        return Path(self.game_dir).expanduser() if self.game_dir else BASE / "game"

    @staticmethod
    def load() -> "Settings":
        try:
            data = json.loads(SETTINGS_FILE.read_text())
        except (OSError, ValueError):
            return Settings()
        known = {f.name for f in fields(Settings)}
        s = Settings(**{k: v for k, v in data.items() if k in known})
        # Choices that are no more (a frame cap that was taken out) are the usual ones again, and a
        # preset is what it is now, not what it was when it was chosen.
        for name, choices in (("frame_cap", FRAME_CAPS), ("fsr_quality", FSR_QUALITY)):
            if getattr(s, name) not in dict(choices):
                setattr(s, name, getattr(Settings(), name))
        if s.resolution not in RESOLUTIONS:
            s.resolution = Settings().resolution
        return apply_preset(s, s.preset)

    def save(self) -> None:
        SETTINGS_FILE.parent.mkdir(parents=True, exist_ok=True)
        SETTINGS_FILE.write_text(json.dumps(asdict(self), indent=2))


PRESETS: dict[str, dict] = {
    # A lower-spec PC: 1080p, FSR Performance, frame generation for smoothness,
    # 30 fps pacing. (The Series S profile and low memory mode are no choices
    # here any more: with the first the title stops itself at its start on some
    # PCs, issue 13; the second made every window wait for card memory, 4-5 fps.)
    "Low": dict(resolution="1920x1080", upscaler="fsr", fsr_quality="Performance", fsr4=False,
                frame_generation=True, frame_cap="30 fps",
                ray_tracing=False, safe_mode=False),
    "Medium": dict(resolution="1920x1080", upscaler="fsr", fsr_quality="Quality", fsr4=True,
                   frame_generation=False, frame_cap="60 fps",
                   ray_tracing=False, safe_mode=False),
    "High": dict(resolution="2560x1440", upscaler="fsr", fsr_quality="Quality", fsr4=True,
                 frame_generation=True, frame_cap="60 fps",
                 ray_tracing=False, safe_mode=False),
    # S70: the tested runs' settings (Slaktarn's RX 9070 XT, 9800X3D). Ray tracing off since
    # 2026-11-30: it is slow and has picture problems (it stays a switch of its own).
    "S70": dict(resolution="2560x1440", upscaler="fsr", fsr_quality="Quality", fsr4=True,
                frame_generation=True, frame_cap="60 fps",
                ray_tracing=False, safe_mode=False, reflections_hold=True, ambient=0.8,
                stats_overlay=True, skip_intro=True),
    "Ultra": dict(resolution="3840x2160", upscaler="fsr", fsr_quality="Quality", fsr4=True,
                  frame_generation=True, frame_cap="60 fps",
                  ray_tracing=False, safe_mode=False),
}


def apply_preset(s: Settings, name: str) -> Settings:
    values = PRESETS.get(name)
    if values is None:
        s.preset = "Custom"
        return s
    for k, v in values.items():
        setattr(s, k, v)
    s.preset = name
    return s


def mouse_range(v: float) -> float:
    """A mouse sensitivity within the sliders' range."""
    return min(5.0, max(0.2, v))


def windows_path(p: Path) -> str:
    """The Wine drive Z: path of a Linux path."""
    return "Z:" + str(p).replace("/", "\\")


def can_fsr4(cards: str = "/sys/class/drm") -> bool:
    """Whether a card here runs FSR 4: an AMD one of the RX 9000 series (as the runtime
    knows them, 0x7550 to 0x75ff). With no card to be read, the setting stands."""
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


def launch_env(s: Settings) -> dict[str, str]:
    """The settings as run-7900.sh's environment."""
    env: dict[str, str] = {
        "LOG": str(LOG_FILE),
        "EXE": str(EXE),
        "VICTORY_OUTPUT": s.resolution,
        "VICTORY_FRAME_INTERVAL_MS": dict(FRAME_CAPS).get(s.frame_cap, "16.667"),
        "VICTORY_AMBIENT": f"{s.ambient:g}",
        "VICTORY_AMBIENT_REFLECT": "1" if s.reflections_hold else "0",
        "VICTORY_PIPELINE_WAIT_MS": "30",
        "VICTORY_PANEL": "1" if s.stats_overlay else "0",
        "VICTORY_PANEL_STYLE": s.stats_overlay_style,
        "SKIP_INTRO": "1" if s.skip_intro else "0",
        "VICTORY_CARD_BUFFERS_MIN_KB": "64",
        "GAME_DIR": str(s.game_path()),
    }
    if s.keyboard_mouse:
        env["VICTORY_KBM"] = "1"
        env["VICTORY_KBM_FILE"] = windows_path(KEYS_FILE)
        env["VICTORY_MOUSE_SENS"] = f"{mouse_range(s.mouse_sens):g}"
        env["VICTORY_MOUSE_SENS_Y"] = f"{mouse_range(s.mouse_sens_y):g}"
        env["VICTORY_MOUSE_AIM"] = f"{mouse_range(s.mouse_aim):g}"
        env["VICTORY_MOUSE_INVERT_Y"] = "1" if s.mouse_invert_y else "0"
        env["VICTORY_KEY_GUIDE"] = dict(KEY_GUIDE).get(s.key_guide, KEY_GUIDE[0][1])
    else:
        env["VICTORY_KBM"] = "0"
    # (Without AMD's DLL the title's own upscaler: there is none to draw with.)
    if s.upscaler == "fsr" and fsr_there():
        env["VICTORY_FIDELITYFX_DIR"] = windows_path(FIDELITYFX)
        env["VICTORY_UPSCALER"] = "7"
        env["VICTORY_FFX_SCALE"] = f"{dict(FSR_QUALITY).get(s.fsr_quality, 0.6667):g}"
        # The upscaler version the runtime asks the DLL for: without it the DLL
        # makes its newest, FSR 4, which cards before the RX 9000 cannot run
        # (a black world under the interface: issue 7 of the public repository).
        fsr4 = s.fsr4 and can_fsr4()
        env["VICTORY_FSR_VERSION"] = "4" if fsr4 else "3"
        if fsr4:
            env["FSR4_UPGRADE"] = "1"
            env["PROTON_FSR4_UPGRADE"] = "1"
        if s.frame_generation:
            env["VICTORY_FIDELITYFX_FRAMEGEN"] = "1"
    if s.ray_tracing:
        env["RT"] = "1"
    if s.safe_mode:
        env["SAFE"] = "1"
    return env


def game_pids() -> list[int]:
    """The game's process: comm `main`, args with `valhalla.exe run`."""
    out = []
    for proc in Path("/proc").iterdir():
        if not proc.name.isdigit():
            continue
        try:
            comm = (proc / "comm").read_text().strip()
            args = (proc / "cmdline").read_bytes().replace(b"\0", b" ")
        except OSError:
            continue
        if comm == "main" and b"valhalla.exe" in args and b" run" in args:
            out.append(int(proc.name))
    return out


def last_fps() -> str | None:
    """The newest frame-rate line of the game's log, in short."""
    try:
        with open(LOG_FILE, "rb") as f:
            f.seek(0, os.SEEK_END)
            f.seek(max(0, f.tell() - 200_000))
            tail = f.read().decode(errors="replace")
    except OSError:
        return None
    lines = re.findall(r"victory_gpu::host: ([\d.]+) fps, ([\d.]+) ms/frame.*?(\d+) draws/frame", tail)
    if not lines:
        return None
    fps, ms, draws = lines[-1]
    return f"{float(fps):.1f} fps real · {float(ms):.1f} ms a frame · {draws} draws"


def proton_dir() -> Path | None:
    """The Proton the scripts run: our patched copy, PROTON, or Steam's Proton Experimental."""
    if os.environ.get("PROTON"):
        own = Path(os.environ["PROTON"])
        return own if (own / "files" / "bin" / "wine").exists() else None
    if os.environ.get("PATCHED", "1") == "1" and (BASE / "proton-patched" / "files" / "bin" / "wineserver").exists():
        return BASE / "proton-patched"
    home = Path.home()
    for steam in (home / ".steam/steam", home / ".steam/root", home / ".local/share/Steam",
                  home / ".var/app/com.valvesoftware.Steam/.local/share/Steam",
                  home / ".var/app/com.valvesoftware.Steam/data/Steam", home / "snap/steam/common/.local/share/Steam"):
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
    rows.append(("Memory", f"{ram_gb:.0f} GB" + ("" if ram_gb >= 30 else " (use Low memory mode)"), ram_gb >= 15))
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
    rows.append(("Graphics card", gpu, gpu != "?"))
    proton = proton_dir()
    rows.append(("Proton", str(proton) if proton else "missing (Proton Experimental from Steam, or PROTON=)", proton is not None))
    folder = game_dir or Settings.load().game_path()
    game = game_exe(folder)
    rows.append(("Game files", str(folder) if game else f"no executable in {folder}", game is not None))
    rows.append(("Valhalla build", "found" if EXE.exists() else "missing (build it first)", EXE.exists()))
    compiler, ok = shader_compiler()
    rows.append(("Shader compiler", compiler, ok))
    fsr = fsr_there()
    rows.append(("AMD FidelityFX", "found" if fsr else "missing: the game's own upscaler is used", fsr))
    rows.append(("Launch script", "found" if (BASE / "run-7900.sh").exists() else "missing", (BASE / "run-7900.sh").exists()))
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
        QAbstractButton, QApplication, QButtonGroup, QComboBox, QFrame, QGridLayout, QHBoxLayout, QLabel,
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
            self.art = next((QPixmap(str(p)) for p in key_art(Settings.load().game_path()) if p.exists()),
                            QPixmap())
            self.dim = 0.0
            self.front = QPixmap()
            self.back = QPixmap()
            self.size_cached = (0, 0)
            self.offset = [0.0, 0.0]
            self.started = time.time()
            self.timer = QTimer(self)
            self.timer.timeout.connect(self.step)
            self.timer.start(16)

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
            """The art blurred (Gaussian, once), for the deep layer."""
            if getattr(self, "_soft", None) is not None:
                return self._soft
            pix = self.art.scaled(640, 360, Qt.KeepAspectRatioByExpanding, Qt.SmoothTransformation)
            try:
                import io
                from PIL import Image, ImageFilter
                from PySide6.QtCore import QBuffer, QByteArray, QIODevice
                data = QByteArray()
                buf = QBuffer(data)
                buf.open(QIODevice.WriteOnly)
                pix.save(buf, "PNG")
                im = Image.open(io.BytesIO(bytes(data))).convert("RGB").filter(ImageFilter.GaussianBlur(14))
                out = io.BytesIO()
                im.save(out, "PNG")
                blurred = QPixmap()
                blurred.loadFromData(out.getvalue())
                self._soft = blurred
            except Exception:
                self._soft = pix.scaled(40, 22, Qt.IgnoreAspectRatio, Qt.SmoothTransformation)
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
            self.side_status = label("", "credit")
            bar.addWidget(self.side_status)
            bar.addSpacing(18)
            bar.addWidget(label("by Slaktarn", "credit"))
            v.addLayout(bar)
            v.addWidget(self.stack, 1)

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
            names = ["Low", "Medium", "High", "Ultra", "S70", "Custom"]
            for i, name in enumerate(names):
                b = QPushButton(name.upper())
                b.setObjectName("segfirst" if i == 0 else "seglast" if i == len(names) - 1 else "seg")
                b.setCheckable(True)
                b.setCursor(Qt.PointingHandCursor)
                b.setProperty("preset", name)
                b.clicked.connect(lambda _=False, n=name: self.choose_preset(n))
                self.preset_buttons.addButton(b)
                presets.addWidget(b)
            presets.addStretch(1)
            v.addWidget(label("PRESET", "group"))
            v.addLayout(presets)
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
            self.summary_labels = {}
            self.stack.addWidget(hero)

        def build_graphics(self) -> None:
            area, v = page("Graphics", "Picture and AMD FidelityFX. Changes apply the next time the game starts.")
            rows = group(v, "Display")
            self.resolution = QComboBox()
            self.resolution.addItems(RESOLUTIONS)
            rows.add("Output resolution", "The size the game renders its frame for.", self.resolution)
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
            rows.add("FSR quality", "The share of the output the game renders before upscaling. Ultra Performance gives a third at 3840x2160, 38% at 2560x1440 and 50% below that.", self.fsr_quality)
            self.fsr4 = Toggle()
            rows.add("FSR 4", "Machine-learning upscaling on Radeon RX 9000 cards; on others FSR 3.1 is used by itself.", self.fsr4)
            self.frame_generation = Toggle()
            rows.add("Frame generation", "About twice the frames on screen. Smoother motion; the game still reacts "
                     "at its real frame rate. Best from 30 real fps up.", self.frame_generation)
            rows = group(v, "Lighting")
            slider = QWidget()
            sh = QHBoxLayout(slider)
            sh.setContentsMargins(0, 0, 0, 0)
            self.ambient = QSlider(Qt.Horizontal)
            self.ambient.setRange(40, 140)
            self.ambient.setFixedWidth(150)
            self.ambient_label = label("", "rowdesc")
            self.ambient_label.setFixedWidth(34)
            sh.addWidget(self.ambient)
            sh.addWidget(self.ambient_label)
            rows.add("Indirect light", "The strength of the light that stands in for ray-traced bounce light.", slider)
            self.reflections_hold = Toggle()
            rows.add("Hold reflections", "Keeps reflections to the light around them: no open-sky glow indoors.",
                     self.reflections_hold)
            self.ray_tracing = Toggle()
            rows.add("Ray tracing", "Experimental. The game's ray-traced indirect light, about a third slower.",
                     self.ray_tracing)
            v.addStretch(1)
            self.stack.addWidget(area)

        def build_performance(self) -> None:
            area, v = page("Performance", "How Valhalla works.")
            rows = group(v, "Engine")
            self.safe_mode = Toggle()
            rows.add("Safe mode", "Without the newest, faster ways, if something looks wrong.", self.safe_mode)
            rows = group(v, "While playing")
            self.stats_overlay = Toggle()
            rows.add("Stats overlay", "Rendered FPS (not including generated frames), final FPS and the frame's parts. "
                     "F3 shows and hides it.",
                     self.stats_overlay)
            self.stats_overlay_style = QComboBox()
            self.stats_overlay_style.addItem("Full", "full")
            self.stats_overlay_style.addItem("Compact", "compact")
            rows.add("Overlay style", "Compact shows rendered FPS (not including generated frames) "
                     "and frame time without a background.",
                     self.stats_overlay_style)
            self.skip_intro = Toggle()
            rows.add("Skip the intro", "Presses Enter through the opening screens.", self.skip_intro)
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
            rows.add("Game folder", "Your own copy of the game (the folder with its executable). "
                     "Valhalla ships without any game files.", cell)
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
            self.prepare_button = QPushButton("Prepare")
            self.prepare_button.setObjectName("ghost")
            self.prepare_button.clicked.connect(self.prepare)
            rows.add("Shaders and pipelines", "After an update: translates every shader and builds the pipelines "
                     "the game used ahead, so the first minutes stutter less.", self.prepare_button)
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
            cell, self.mouse_sens_y, self.mouse_sens_y_label = slider()
            rows.add("Vertical sensitivity", "Up and down, on top of the mouse sensitivity.", cell)
            cell, self.mouse_aim, self.mouse_aim_label = slider()
            rows.add("Aim sensitivity", "On top while the aim button (right mouse) is held.", cell)
            self.mouse_invert_y = Toggle()
            rows.add("Invert up and down", "Mouse up looks down.", self.mouse_invert_y)
            rows = group(v, "Keys")
            self.key_guide = QComboBox()
            self.key_guide.addItems([name for name, _ in KEY_GUIDE])
            rows.add("Key guide", "Names the keys in the lower right corner. F1 shows or hides it. The layout (on foot, vehicle) is named for 4 s when it changes.", self.key_guide)
            for what, keys in KEY_LIST:
                rows.add(what, keys, QWidget())
            rows.add("Your own keys", f"Change keys in {KEYS_FILE} (how: docs/keyboard-mouse.md).", QWidget())
            v.addStretch(1)
            self.stack.addWidget(area)

        # Settings <-> widgets.
        def toggles(self) -> list:
            return [self.fsr4, self.frame_generation, self.reflections_hold, self.ray_tracing, self.safe_mode,
                    self.stats_overlay, self.skip_intro, self.hw_log,
                    self.keyboard_mouse, self.mouse_invert_y]

        def connect_changes(self) -> None:
            for w in (self.resolution, self.frame_cap, self.upscaler, self.fsr_quality, self.key_guide, self.stats_overlay_style):
                w.currentIndexChanged.connect(self.changed)
            for w in self.toggles():
                w.toggled.connect(self.changed)
            for w in (self.ambient, self.mouse_sens, self.mouse_sens_y, self.mouse_aim):
                w.valueChanged.connect(self.changed)

        def show_settings(self) -> None:
            s = self.s
            self.loading = True
            self.resolution.setCurrentText(s.resolution)
            self.frame_cap.setCurrentText(s.frame_cap)
            self.ambient.setValue(int(round(s.ambient * 100)))
            self.reflections_hold.setChecked(s.reflections_hold)
            self.ray_tracing.setChecked(s.ray_tracing)
            self.upscaler.setCurrentIndex(max(0, self.upscaler.findData(s.upscaler)))
            self.fsr_quality.setCurrentIndex(max(0, self.fsr_quality.findData(s.fsr_quality)))
            self.fsr4.setChecked(s.fsr4)
            self.frame_generation.setChecked(s.frame_generation)
            self.safe_mode.setChecked(s.safe_mode)
            self.stats_overlay.setChecked(s.stats_overlay)
            self.stats_overlay_style.setCurrentIndex(max(0, self.stats_overlay_style.findData(s.stats_overlay_style)))
            self.skip_intro.setChecked(s.skip_intro)
            self.hw_log.setChecked(s.hw_log)
            self.keyboard_mouse.setChecked(s.keyboard_mouse)
            self.mouse_sens.setValue(int(round(s.mouse_sens * 100)))
            self.mouse_sens_y.setValue(int(round(s.mouse_sens_y * 100)))
            self.mouse_aim.setValue(int(round(s.mouse_aim * 100)))
            self.mouse_invert_y.setChecked(s.mouse_invert_y)
            self.key_guide.setCurrentIndex(max(0, self.key_guide.findText(s.key_guide)))
            for b in self.preset_buttons.buttons():
                b.setChecked(b.property("preset") == s.preset)
            self.refresh()
            self.loading = False

        def read_settings(self) -> None:
            s = self.s
            s.resolution = self.resolution.currentText()
            s.frame_cap = self.frame_cap.currentText()
            s.ambient = self.ambient.value() / 100
            s.reflections_hold = self.reflections_hold.isChecked()
            s.ray_tracing = self.ray_tracing.isChecked()
            s.upscaler = self.upscaler.currentData()
            s.fsr_quality = self.fsr_quality.currentData()
            s.fsr4 = self.fsr4.isChecked()
            s.frame_generation = self.frame_generation.isChecked()
            s.safe_mode = self.safe_mode.isChecked()
            s.stats_overlay = self.stats_overlay.isChecked()
            s.stats_overlay_style = self.stats_overlay_style.currentData()
            s.skip_intro = self.skip_intro.isChecked()
            s.hw_log = self.hw_log.isChecked()
            s.keyboard_mouse = self.keyboard_mouse.isChecked()
            s.mouse_sens = self.mouse_sens.value() / 100
            s.mouse_sens_y = self.mouse_sens_y.value() / 100
            s.mouse_aim = self.mouse_aim.value() / 100
            s.mouse_invert_y = self.mouse_invert_y.isChecked()
            s.key_guide = self.key_guide.currentText()

        def refresh(self) -> None:
            s = self.s
            fsr = self.upscaler.currentData() == "fsr" and fsr_there()
            for w in (self.fsr_quality, self.fsr4, self.frame_generation):
                w.setEnabled(fsr)
            self.ambient_label.setText(f"{self.ambient.value() / 100:.2f}")
            for bar, value in ((self.mouse_sens, self.mouse_sens_label), (self.mouse_sens_y, self.mouse_sens_y_label),
                               (self.mouse_aim, self.mouse_aim_label)):
                value.setText(f"{bar.value() / 100:.2f}")
            for w in (self.mouse_sens, self.mouse_sens_y, self.mouse_aim, self.mouse_invert_y, self.key_guide):
                w.setEnabled(self.keyboard_mouse.isChecked())
            up = f"FSR {'4' if s.fsr4 and can_fsr4() else '3.1'} {s.fsr_quality}" if s.upscaler == "fsr" else "GAME UPSCALER"
            chips = [s.resolution, up.upper(),
                     "FRAME GENERATION" if s.upscaler == "fsr" and s.frame_generation else "NO FRAME GENERATION",
                     "SERIES X", s.frame_cap.upper()]
            for c, text in zip(self.chip_labels, chips):
                c.setText(text)
            bad = [what for what, _, ok in system_info() if not ok]
            self.checks_line.setText("Everything Valhalla needs is in place." if not bad
                                     else "Missing: " + ", ".join(bad) + "  (see System)")
            for w in self.toggles():
                w.update()

        def changed(self, *_: object) -> None:
            if self.loading:
                return
            self.read_settings()
            if self.s.preset != "Custom" and any(
                getattr(self.s, k) != v for k, v in PRESETS.get(self.s.preset, {}).items()
            ):
                self.s.preset = "Custom"
                for b in self.preset_buttons.buttons():
                    b.setChecked(b.property("preset") == "Custom")
            self.refresh()
            self.s.save()
            self.tick()

        def choose_preset(self, name: str) -> None:
            apply_preset(self.s, name)
            self.show_settings()
            self.s.save()
            self.tick()

        # Play, stop and the status.
        def play(self) -> None:
            if game_pids():
                QMessageBox.information(self, "Valhalla", "The game is running already.")
                return
            missing = [f"{what}: {found}" for what, found, ok in system_info() if not ok and what in
                       ("Proton", "Game files", "Valhalla build", "Launch script", "Shader compiler")]
            if missing:
                log("Play: not started, " + "; ".join(missing))
                QMessageBox.warning(self, "Valhalla", "The game cannot start yet.\n\n" + "\n".join(missing))
                return
            self.read_settings()
            self.s.save()
            # The first start on a PC: the shaders are translated and the
            # pipelines built first (else the world is black while they are
            # made in play), then the game starts by itself.
            if not shaders_prepared():
                self.play_after_prepare = True
                self.status.setText("First start: preparing the shaders (a few minutes, once)…")
                self.go(4)
                self.nav.button(4).setChecked(True)
                self.prepare()
                return
            env = dict(os.environ)
            own = launch_env(self.s)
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
                self.game = subprocess.Popen(["bash", str(BASE / "run-7900.sh")], cwd=BASE, env=env,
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
            if code == 0 or self.stopping:
                return
            tail = read_tail(LOG_FILE) if LOG_FILE.exists() and LOG_FILE.stat().st_mtime >= self.started_at - 1 else ""
            why = why_it_ended(tail + read_tail(LAUNCHER_LOG, 2_000) if "VALHALLA:" not in tail else tail)
            log("  " + why)
            QMessageBox.warning(self, "Valhalla", private(why) + f"\n\nThe logs: {private(str(LOG_DIR))}  (Tools, "
                                "\u201cCopy a report\u201d puts all that a bug report needs on the clipboard)")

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
                         (f"FSR {'4' if s.fsr4 and can_fsr4() else '3.1'} {s.fsr_quality}" if s.upscaler == "fsr" else "Game upscaler"),
                         ("Frame generation" if s.upscaler == "fsr" and s.frame_generation else None),
                         "Series X", s.frame_cap]
                self.status.setText("Ready")
                self.side_status.setText("")

        # Tools.
        def prepare(self) -> None:
            if self.tool is not None:
                return
            self.console_out.clear()
            steps = [["bash", str(BASE / "run-victory.sh"), "shaders", str(self.s.game_path())],
                     ["bash", str(BASE / "run-victory.sh"), "warm", "--used"]]
            env = dict(os.environ)
            env.update({"VICTORY_EXE": str(EXE), "VICTORY_CACHE_DIR": str(STORE / "victory-data" / "cache-7900"),
                        "VICTORY_PIPELINE_BOOK": "1", "VICTORY_PORT_CBV": "1"})
            self.prepare_button.setEnabled(False)
            self.prepare_button.setText("Preparing…")
            self.run_steps(steps, env)

        def run_steps(self, steps: list[list[str]], env: dict[str, str]) -> None:
            if not steps:
                self.tool = None
                self.prepare_button.setEnabled(True)
                self.prepare_button.setText("Prepare")
                self.console_out.appendPlainText("\nDone.")
                if getattr(self, "play_after_prepare", False):
                    self.play_after_prepare = False
                    if shaders_prepared():
                        self.play()
                    else:
                        QMessageBox.warning(self, "Valhalla", "The shaders were not prepared: see Tools.")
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

            def done(code: int, *_: object) -> None:
                log(f"ended, code {code}: {' '.join(steps[0][1:])}")
                self.run_steps(steps[1:], env)
            proc.finished.connect(done)
            log("$ " + " ".join(steps[0][1:]))
            self.console_out.appendPlainText("$ " + " ".join(steps[0][1:]))
            self.tool = proc
            proc.start(steps[0][0], steps[0][1:])

        def choose_game_dir(self) -> None:
            from PySide6.QtWidgets import QFileDialog
            chosen = QFileDialog.getExistingDirectory(self, "The game's folder", str(self.s.game_path()))
            if not chosen:
                return
            if game_exe(Path(chosen)) is None:
                QMessageBox.warning(self, "Valhalla", "There is no game executable in that folder"
                                    + (f" ({os.environ['GAME_EXE']}, named by GAME_EXE)." if os.environ.get("GAME_EXE") else "."))
                return
            self.s.game_dir = chosen
            self.s.save()
            self.game_label.setText(chosen)
            QMessageBox.information(self, "Valhalla", "Game folder set. Restart the launcher to see its art.")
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
    """The presets and settings give the environments the runs were tested with."""
    global can_fsr4
    real, can_fsr4 = can_fsr4, lambda: True  # whatever card is here
    global fsr_there
    there, fsr_there = fsr_there, lambda: True  # and whether AMD's DLL is
    s = apply_preset(Settings(), "High")
    env = launch_env(s)
    assert env["VICTORY_OUTPUT"] == "2560x1440" and env["VICTORY_UPSCALER"] == "7", env
    assert env["VICTORY_FFX_SCALE"] == "0.6667" and env["VICTORY_FIDELITYFX_FRAMEGEN"] == "1", env
    assert env["FSR4_UPGRADE"] == "1" and env["VICTORY_FRAME_INTERVAL_MS"] == "16.667", env
    assert "RT" not in env and env["VICTORY_PIPELINE_WAIT_MS"] == "30", env
    low = launch_env(apply_preset(Settings(), "Low"))
    # No preset has ray tracing on, and nothing here sets the Series S profile, low memory mode or
    # captures: 1 fps, starts that fail, 4 fps.
    for name, values in PRESETS.items():
        assert not values["ray_tracing"], name
        assert not {"CONSOLE", "VICTORY_WINDOW_PLAIN", "VICTORY_CAPTURE", "RT"} & set(launch_env(apply_preset(Settings(), name))), name
    # Settings saved before: what is no more is left out, and a preset is what it is now.
    global SETTINGS_FILE
    import tempfile
    kept, folder = SETTINGS_FILE, tempfile.TemporaryDirectory()
    SETTINGS_FILE = Path(folder.name) / "launcher.json"
    SETTINGS_FILE.write_text(json.dumps(dict(preset="S70", ray_tracing=True, console="series-s", low_memory=True,
                                             frame_cap="Unlimited", pipeline_wait_ms=500, resolution="1x1")))
    old = Settings.load()
    assert not old.ray_tracing and old.frame_cap == "60 fps" and old.resolution == "2560x1440", old
    SETTINGS_FILE.write_text(json.dumps(dict(preset="Custom", ray_tracing=True, frame_cap="Unlimited", resolution="1x1")))
    old = Settings.load()
    assert old.ray_tracing and old.frame_cap == "60 fps" and old.resolution == "2560x1440" and old.preset == "Custom", old
    SETTINGS_FILE, _ = kept, folder.cleanup()
    # Without AMD's DLL, whatever is chosen: the title's own upscaler.
    fsr_there = lambda: False
    without = launch_env(apply_preset(Settings(), "S70"))
    assert not {"VICTORY_UPSCALER", "VICTORY_FIDELITYFX_DIR", "VICTORY_FIDELITYFX_FRAMEGEN"} & set(without), without
    fsr_there = lambda: True
    assert low["VICTORY_FRAME_INTERVAL_MS"] == "33.333" and low["VICTORY_FFX_SCALE"] == "0.5", low
    own = Settings(upscaler="game", frame_generation=True)
    assert "VICTORY_UPSCALER" not in launch_env(own) and "VICTORY_FIDELITYFX_FRAMEGEN" not in launch_env(own)
    assert env["VICTORY_PANEL"] == "1" and env["VICTORY_PANEL_STYLE"] == "full"
    compact = launch_env(Settings(stats_overlay=False, stats_overlay_style="compact"))
    assert compact["VICTORY_PANEL"] == "0" and compact["VICTORY_PANEL_STYLE"] == "compact"
    # A changed setting is no longer the preset.
    s2 = apply_preset(Settings(), "Medium")
    assert s2.preset == "Medium" and apply_preset(s2, "nope").preset == "Custom"
    assert windows_path(Path("/a/b")) == "Z:\\a\\b"
    s70 = launch_env(apply_preset(Settings(), "S70"))
    assert s70["VICTORY_OUTPUT"] == "2560x1440" and s70["VICTORY_FFX_SCALE"] == "0.6667", s70
    assert s70["FSR4_UPGRADE"] == "1" and s70["VICTORY_FIDELITYFX_FRAMEGEN"] == "1", s70
    assert s70["VICTORY_FSR_VERSION"] == "4", s70
    assert launch_env(Settings(upscaler="fsr", fsr4=False))["VICTORY_FSR_VERSION"] == "3"
    import tempfile
    with tempfile.TemporaryDirectory() as d:
        def card(name: str, vendor: str, device: str) -> None:
            (Path(d) / name / "device").mkdir(parents=True)
            (Path(d) / name / "device" / "vendor").write_text(vendor + "\n")
            (Path(d) / name / "device" / "device").write_text(device + "\n")
        assert real(d), "nothing to be read: the setting stands"
        card("card0", "0x1002", "0x13c0")
        card("card0-DP-1", "0x1002", "0x7550")
        assert not real(d), "an older card"
        card("card1", "0x10de", "0x7550")
        assert not real(d), "another maker's"
        card("card2", "0x1002", "0x7590")
        assert real(d)
    can_fsr4 = lambda: False
    older = launch_env(Settings(upscaler="fsr", fsr4=True))
    assert older["VICTORY_FSR_VERSION"] == "3" and "PROTON_FSR4_UPGRADE" not in older, older
    can_fsr4 = lambda: True
    assert "VICTORY_FSR_VERSION" not in launch_env(Settings(upscaler="game"))
    assert s70["VICTORY_FRAME_INTERVAL_MS"] == "16.667", s70
    assert "RT" not in s70 and launch_env(Settings(ray_tracing=True))["RT"] == "1", s70
    # Keyboard and mouse: on unless turned off, kept by presets, no preset's business.
    keys = launch_env(Settings(mouse_sens=1.5, mouse_sens_y=0.8, mouse_aim=0.5, mouse_invert_y=True))
    assert Settings().keyboard_mouse and keys["VICTORY_KBM"] == "1" and keys["VICTORY_MOUSE_SENS"] == "1.5", keys
    assert keys["VICTORY_MOUSE_SENS_Y"] == "0.8" and keys["VICTORY_MOUSE_AIM"] == "0.5", keys
    assert keys["VICTORY_MOUSE_INVERT_Y"] == "1" and keys["VICTORY_KBM_FILE"].endswith("\\keys.txt"), keys
    assert launch_env(Settings(mouse_sens=99))["VICTORY_MOUSE_SENS"] == "5"
    off = launch_env(Settings(keyboard_mouse=False))
    assert off["VICTORY_KBM"] == "0" and not any(k.startswith("VICTORY_MOUSE") for k in off), off
    # The key guide: the layout's name at its changes and F1 unless asked for; nothing without the keys.
    assert keys["VICTORY_KEY_GUIDE"] == "layout" and "VICTORY_KEY_GUIDE" not in off
    assert launch_env(Settings(key_guide="Always on"))["VICTORY_KEY_GUIDE"] == "always"
    assert launch_env(Settings(key_guide="Only with F1"))["VICTORY_KEY_GUIDE"] == "0"
    # (Settings saved with a name that is no more.)
    assert launch_env(Settings(key_guide="F1 only"))["VICTORY_KEY_GUIDE"] == "layout"
    # What a game that ended by itself is told by.
    assert why_it_ended("a\nVALHALLA: no dll\nexit 1") == "no dll"
    stop = "VIctory: unhandled exception 0x80000003 at victory-image.dll+0x1"
    assert "crashed" in why_it_ended("20 fps, 9000 draws/frame\n" + stop)
    assert "three" in why_it_ended("info:  x\none\ntwo\nthree")
    assert private(f"{Path.home()}/x " + str(Path.home()).replace("/", "\\")) == "~/x ~"
    with tempfile.TemporaryDirectory() as d:
        assert game_exe(Path(d)) is None and game_exe(Path(d) / "no") is None
        (Path(d) / "small.exe").write_bytes(b"0")
        assert game_exe(Path(d)) is None, "a helper program"
        with open(Path(d) / "The Title.EXE", "wb") as f:
            f.truncate(5 << 20)
        if not os.environ.get("GAME_EXE"):
            assert game_exe(Path(d)).name == "The Title.EXE"
    for name in PRESETS:
        assert apply_preset(Settings(key_guide="Always on"), name).key_guide == "Always on"
        assert apply_preset(Settings(mouse_sens=2.0, keyboard_mouse=False), name).mouse_sens == 2.0
        assert not apply_preset(Settings(keyboard_mouse=False), name).keyboard_mouse
    # Every variable any setting sets is read: by the runtime's sources, the
    # launch scripts, or Proton (the FSR 4 upgrade).
    every = Settings(upscaler="fsr", fsr4=True, frame_generation=True, ray_tracing=True,
                     safe_mode=True, stats_overlay=False, skip_intro=False)
    names = set(launch_env(every)) | {"NO_HW_LOG"}
    # (VALHALLA_SOURCE: another checkout, for a branch that is not merged yet.)
    tree = Path(os.environ.get("VALHALLA_SOURCE") or BASE / "victory7900")
    sources = [BASE / "run-7900.sh", BASE / "run-victory.sh"] + list((tree / "crates").rglob("*.rs")) \
        + list((tree / "apps").rglob("*.rs"))
    text = "\n".join(p.read_text(errors="replace") for p in sources if p.exists())
    proton_read = {"FSR4_UPGRADE", "PROTON_FSR4_UPGRADE"}
    if (tree / "crates").exists():  # (a package has no sources)
        unread = sorted(n for n in names - proton_read if n not in text)
        assert not unread, f"set by the launcher, read nowhere: {unread}"
    print("selftest ok")
    return 0


if __name__ == "__main__":
    if "--selftest" in sys.argv:
        sys.exit(selftest())
    if "--dry-run" in sys.argv:
        settings = Settings.load()
        for k, v in sorted(launch_env(settings).items()):
            print(f"{k}={v}")
        print(f"bash {BASE / 'run-7900.sh'}")
        sys.exit(0)
    sys.exit(run_window())
