//! The settings menu's new look, as Darner's F1 menu draws it: the whole
//! picture in a plum gradient, the tabs along the top, the rows of the tab
//! on the left and what the row picked does on the right. The rows, their
//! values and what changing them does are the menu's (`super::menu`); this
//! file says which tab and section a row is in and how it all looks.
//!
//! Painted on the processor with GDI (Bahnschrift and Verdana) into a
//! picture the size of the output only when something changes, and blended
//! over the game by each pixel's alpha (`larp_gpu::overlay`): the
//! background 20% see-through, the text and the controls solid. The layout
//! is that of a 1920 x 1080 reference, scaled and kept in a 16:9 area in
//! the middle. M switches to the classic panel; if the picture cannot be
//! painted the classic panel is shown instead.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;

use larp_game::settings::{Page, When};

use crate::modules::gameinput::mouse;

use super::State;
use super::menu::{self, BACK, CONFIRM, DOWN, LEFT, NEXT_PAGE, PREV_PAGE, RESET, RESET_ALL, RIGHT, UP};

/// Where the cursor is in the new look.
#[derive(Default)]
pub(super) struct Place {
    tab: usize,
    /// Per tab: the row picked (an index into the tab's rows).
    row: Vec<usize>,
    /// Asking whether to reset the tab's options to their defaults.
    pub(super) ask_reset: bool,
    /// Choosing a value of the row from its list (Enter opened it): the
    /// value the cursor is on.
    pub(super) choosing: Option<usize>,
    /// The last input came from a pad: its buttons are shown at the foot.
    pub(super) pad: bool,
    /// The settings as they were when the menu opened or were last applied: what Discard puts
    /// back. `None` while the menu is closed.
    pub(super) kept: Option<Kept>,
    /// Asking whether to apply the changes before the menu closes: the button picked (0 Apply,
    /// 1 Discard, 2 Cancel).
    pub(super) ask_leave: Option<usize>,
}

/// The settings the menu changes, as they stand: the game's options, the menu's own file, the
/// start options kept elsewhere (`controls.ini`, the stats box shown) and keyboard driving.
#[derive(Clone, PartialEq, Debug, Default)]
pub(super) struct Kept {
    opts: Vec<super::Pick>,
    values: std::collections::BTreeMap<String, String>,
    starts: Vec<usize>,
    keyboard_driving: bool,
}

/// Start options kept outside the menu's file, by their index in `extra::STARTS`.
fn kept_elsewhere(i: usize) -> bool {
    let o = &super::extra::STARTS[i];
    o.store == super::extra::Store::Controls || o.key == "panel_shown"
}

pub(super) fn kept_now(s: &State) -> Kept {
    Kept {
        opts: s.opts.iter().map(|o| o.wanted).collect(),
        values: menu::values(s),
        starts: (0..super::extra::STARTS.len()).map(|i| if kept_elsewhere(i) { super::extra::current(s, i) } else { 0 }).collect(),
        keyboard_driving: mouse::keyboard_driving_wanted(),
    }
}

/// Whether a setting was changed since the menu opened or the last Apply.
fn dirty(s: &State) -> bool {
    s.menu.look.kept.as_ref().is_some_and(|k| *k != kept_now(s))
}

/// The changes kept: each was written when it was made, so Apply takes them as the new start.
fn apply(s: &mut State) {
    let changed = dirty(s);
    s.menu.look.kept = Some(kept_now(s));
    s.menu.note = Some(t(if changed { "look.apply.done" } else { "look.apply.nothing" }).to_owned());
    if changed {
        println!("settings       menu: changes applied");
    }
}

/// Every setting changed since the menu opened (or the last Apply) put back as it was, through
/// the same paths a change takes (written, and given to the game at once where it can be).
fn discard(s: &mut State) {
    let Some(k) = s.menu.look.kept.clone() else { return };
    for (o, &was) in k.opts.iter().enumerate() {
        if o < s.opts.len() && s.opts[o].wanted != was && s.opts[o].env.is_none() {
            menu::change(s, o, was);
        }
    }
    // Start options in the menu's file through their own setter (the window mode switches back
    // at once), then the menu's other values (see-through, text size, console).
    for (i, o) in super::extra::STARTS.iter().enumerate() {
        if kept_elsewhere(i) || super::extra::fixed(i) {
            continue;
        }
        let was = k.values.get(o.key).and_then(|v| o.values.iter().position(|(x, _)| x == v)).unwrap_or_else(|| super::extra::default_of(o));
        if super::extra::current(s, i) != was {
            super::extra::set(s, i, was);
        }
    }
    let now = menu::values(s);
    for key in now.keys().chain(k.values.keys()).cloned().collect::<std::collections::BTreeSet<_>>() {
        if now.get(&key) != k.values.get(&key) && super::extra::start(&key).is_none() {
            menu::set_value(s, &key, k.values.get(&key).map(String::as_str));
        }
    }
    for (i, &was) in k.starts.iter().enumerate() {
        if kept_elsewhere(i) && !super::extra::fixed(i) && super::extra::current(s, i) != was {
            super::extra::set(s, i, was);
        }
    }
    if mouse::keyboard_driving_wanted() != k.keyboard_driving {
        menu::set_keyboard_driving(s, k.keyboard_driving);
    }
    s.menu.look.kept = Some(kept_now(s));
    println!("settings       menu: changes discarded");
}

/// Leaving the menu (Esc, its key, Back): at once when nothing changed, else asked first.
pub(super) fn leave(s: &mut State) {
    if dirty(s) {
        s.menu.look.choosing = None;
        s.menu.look.ask_leave = Some(0);
    } else {
        menu::close(s);
    }
}

/// The leave question's button `b` (0 Apply, 1 Discard, 2 Cancel) taken.
fn answer_leave(s: &mut State, b: usize) {
    s.menu.look.ask_leave = None;
    match b {
        0 => {
            apply(s);
            menu::close(s);
        }
        1 => {
            discard(s);
            menu::close(s);
        }
        _ => {}
    }
}

/// A row of a tab: an option (an index into the state's) or the menu's style.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Item {
    Opt(usize),
    Style,
    Console,
    See,
    /// The size of the new look's text.
    Text,
    /// NVIDIA's shader heap.
    Heap,
    /// One of `super::extra::STARTS`.
    Start(usize),
    /// Writes every F10 setting to a shareable `.ini` (`super::share`).
    Export,
    /// Reads such a file, chosen in a dialog, and applies it.
    Import,
    /// The recommended settings for this PC, reviewed before anything changes
    /// (`super::recommend`).
    Recommend,
    /// Starts the game again (two presses).
    Restart,
    /// Keyboard driving (takes effect after a restart).
    KeyboardDriving,
    /// The graphics preset (SlaktarnVI's): [`PRESETS`] over [`PRESET_KEYS`].
    Preset,
}

/// The title's main quality options a preset sets. Left out: the ray-tracing structure and
/// ray-traced shadows, the hair memory budget and the other heavy ones, which were among those set
/// when the title stopped with every option at ultra (2026-12-07).
const PRESET_KEYS: [&str; 12] = [
    "directional_shadow_quality",
    "local_shadow_quality",
    "global_illumination_quality",
    "lighting_quality",
    "mirror_quality",
    "particle_quality",
    "reflection_quality",
    "subsurface_scatter_quality",
    "tessellation",
    "texture_quality",
    "volumetrics_quality",
    "water_quality",
];

/// The presets by name: Default (the title's own values), Low, Medium (each option at
/// that level, the value index [`menu::index`] counts), and Custom (shown when they differ; not
/// chosen).
///
/// High and Ultra are not offered: on this port they broke the picture (changed while playing,
/// the lighting and textures stayed wrong until a restart, going back to Default too) and every
/// option at ultra stopped the game (2026-12-07). Options at those levels make it Custom.
const PRESETS: [&str; 4] = ["Default", "Low", "Medium", "Custom"];
const CUSTOM: usize = 3;

/// The quality levels the preset's options do not offer either ([`PRESETS`]): one the file has
/// still shows, so that it can be seen and changed.
const UNSAFE_LEVELS: [&str; 2] = ["high", "ultra"];

/// The preset the options stand at now ([`CUSTOM`] when they differ).
fn preset_now(s: &State) -> usize {
    preset_of(PRESET_KEYS.iter().filter_map(|k| s.opts.iter().find(|o| o.def.key == *k)).map(|o| menu::index(o.wanted)))
}

/// The preset of these value indexes (0 the title's own, 1 low to 4 ultra): theirs if they are all
/// one, else [`CUSTOM`].
fn preset_of(mut indexes: impl Iterator<Item = usize>) -> usize {
    let Some(first) = indexes.next() else { return 0 };
    if first < CUSTOM && indexes.all(|i| i == first) { first } else { CUSTOM }
}

/// Every option of [`PRESET_KEYS`] at preset `to` (Custom changes nothing); one fixed by the
/// environment is left as it is.
fn set_preset(s: &mut State, to: usize) {
    if to >= CUSTOM {
        return;
    }
    // Every preset plays from behind the character: first-person view off.
    if let Some(o) = s.opts.iter().position(|o| o.def.key == "first_person")
        && s.opts[o].env.is_none()
        && let Some(off) = s.opts[o].def.choices.iter().position(|c| c.text == "off")
        && s.opts[o].wanted != Some(off)
    {
        menu::change(s, o, Some(off));
    }
    for key in PRESET_KEYS {
        if let Some(o) = s.opts.iter().position(|o| o.def.key == key)
            && s.opts[o].env.is_none()
            && menu::index(s.opts[o].wanted) != to
        {
            menu::change(s, o, menu::pick(to));
        }
    }
}

struct Section {
    title: &'static str,
    items: Vec<Item>,
}

struct Tab {
    name: &'static str,
    sections: Vec<Section>,
}

/// The tested options' places: tab, then its sections and their keys. A
/// key that is not an option is passed over; `*style` is the menu's style.
const LAYOUT: &[(&str, &[(&str, &[&str])])] = &[
    (
        "look.tab.graphics",
        &[
            ("look.section.graphics", &["*preset"]),
            (
                "look.section.quality",
                &[
                    "texture_quality",
                    "directional_shadow_quality",
                    "local_shadow_quality",
                    "lighting_quality",
                    "global_illumination_quality",
                    "reflection_quality",
                    "mirror_quality",
                    "water_quality",
                    "volumetrics_quality",
                    "particle_quality",
                    "subsurface_scatter_quality",
                    "tessellation",
                ],
            ),
            ("look.section.detail", &["taa", "texture_detail"]),
            ("look.section.blur", &["motion_blur", "motion_blur_limit", "motion_blur_scale"]),
        ],
    ),
    (
        "look.tab.display",
        &[
            ("look.section.output", &["+display_mode", "resolution", "frame_rate", "sync_interval", "+stretch"]),
            ("look.section.image", &["gamma", "exposure"]),
            // (LarpCity's HDR rows are left out like the other Windows display ones: Proton's
            // D3D12 has no HDR output to give them.)
            ("look.section.effects", &["vignette", "film_grain", "lens_flares"]),
            ("look.section.fov", &["fov_third_on_foot", "fov_third_vehicle", "fov_first_on_foot", "fov_first_vehicle"]),
            ("look.section.upscaler", &["upscaler", "upscaler_mode", "upscaler_sharpening", "scaling_mode"]),
            ("look.section.generation", &["frame_generation", "frame_generator"]),
            ("look.section.weather", &["weather_fix"]),
        ],
    ),
    (
        "look.tab.controls",
        &[
            ("look.section.mouse", &["+sensitivity", "+invert_y", "+wheel_invert"]),
            ("look.section.camera", &["first_person", "+vehicle_auto_center"]),
            ("look.section.vehicle", &["*keyboard_driving"]),
            ("look.section.pad", &["+controls", "+prompts", "+ds_triggers", "+ds_trigger_strength", "+ds_lightbar", "+ds_haptics", "+haptics_gain"]),
        ],
    ),
    (
        "look.tab.interface",
        &[
            ("look.section.language", &["language"]),
            ("look.section.panels", &["+panel_shown", "+perf_overlay"]),
            ("look.section.menu", &["*see", "*text"]),
        ],
    ),
    (
        "look.tab.system",
        &[
            ("look.section.console", &["*console"]),
            ("look.section.memory", &["+stream_budget", "+card_budget"]),
            ("look.section.files", &["*export", "*import", "*recommend", "*restart"]),
        ],
    ),
];

/// Options SlaktarnVI's menu leaves out (Linux and AMD only): NVIDIA's (the memory heap switch,
/// the shader heap, Reflex, frame generation's unlocker and DLSS's pacing), AMD's Windows
/// driver's Anti-Lag 2, the advisor (off in SlaktarnVI's run scripts), the other panel's own looks
/// (SlaktarnVI's stats box has its own: F3, F4, F5), the radar's experimental ultrawide place and
/// size, the older two-option performance preset (the graphics preset replaces it) and the menu's
/// classic style.
const HIDDEN: &[&str] = &[
    "nvapi_cvv",
    "heap",
    "reflex",
    "mfg_unlocker",
    "fg_backend",
    "antilag2",
    "advisor",
    "panel_corner",
    "panel_scale",
    "panel_opacity",
    "panel_color",
    "panel_small_detail",
    "hud_placement",
    "hud_scale",
    "graphics_preset",
    "style",
    "sync_interval",
];

/// Values of an option SlaktarnVI's menu does not offer: NVIDIA's DLSS and DittoSR (not shipped).
/// So are the FSR qualities and frame generation counts the launcher does not offer (ultra
/// performance's render size was refused, the public repository's issue 48).
const HIDDEN_VALUES: &[(&str, &str)] = &[
    ("upscaler", "dlss"),
    ("upscaler", "dittosr"),
    ("frame_generator", "dlss"),
    ("frame_generator", "ditto"),
    ("upscaler_mode", "ultra quality"),
    ("upscaler_mode", "ultra performance"),
    ("frame_generation", "5x"),
    ("frame_generation", "6x"),
];

/// The current size of every monitor attached to the desktop (the game shows on one of them), the
/// primary one's alone if none is told; empty where none can be read. Not the primary one alone: a
/// 1440p monitor beside 1080p ones may have a 1080p one as primary (issue #62).
fn monitors() -> Vec<(u32, u32)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Graphics::Gdi::{
            DEVMODEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS,
            EnumDisplayDevicesW, EnumDisplaySettingsW,
        };
        let current = |name: *const u16| {
            // SAFETY: plain data the call fills in, its size set first.
            let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
            mode.dmSize = size_of::<DEVMODEW>() as u16;
            // SAFETY: the current mode of the display named (null: the primary one), into `mode`.
            let read = unsafe { EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut mode) } != 0;
            read.then_some((mode.dmPelsWidth, mode.dmPelsHeight)).filter(|&(w, h)| w > 0 && h > 0)
        };
        let mut sizes = Vec::new();
        for index in 0..16 {
            // SAFETY: plain data the call fills in, its size set first.
            let mut device: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
            device.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            // SAFETY: the display adapter at `index`, into `device`; zero past the last one.
            if unsafe { EnumDisplayDevicesW(std::ptr::null(), index, &mut device, 0) } == 0 {
                break;
            }
            if device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0
                && let Some(size) = current(device.DeviceName.as_ptr())
            {
                sizes.push(size);
            }
        }
        if sizes.is_empty() {
            sizes.extend(current(std::ptr::null()));
        }
        sizes
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// Whether one of `monitors` can show the resolution ([`resolution_fits`]); with none known, as
/// for an unknown monitor.
pub(super) fn fits_a_monitor(text: &str, monitors: &[(u32, u32)]) -> bool {
    if monitors.is_empty() {
        resolution_fits(text, None)
    } else {
        monitors.iter().any(|&m| resolution_fits(text, Some(m)))
    }
}

/// Whether a resolution (`"WxH"`) can be shown on a monitor of `monitor`'s size: not wider or
/// taller than it, and an ultrawide one (wider than 16:9) only on a monitor at least as wide in
/// shape. A 16:9 one shows on an ultrawide monitor with bars. With the monitor unknown, every 16:9
/// one and no ultrawide one.
pub(super) fn resolution_fits(text: &str, monitor: Option<(u32, u32)>) -> bool {
    let Some((w, h)) = text.split_once('x').and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))) else {
        return true;
    };
    let wide = f64::from(w) / f64::from(h) > 16.0 / 9.0 + 0.05;
    match monitor {
        None => !wide,
        Some((mw, mh)) => {
            w <= mw && h <= mh && (!wide || f64::from(mw) / f64::from(mh) >= f64::from(w) / f64::from(h) - 0.05)
        }
    }
}

#[cfg(test)]
#[test]
fn only_resolutions_the_monitor_can_show_are_offered() {
    let ultrawide = Some((3440, 1440));
    let normal = Some((2560, 1440));
    assert!(resolution_fits("3440x1440", ultrawide) && resolution_fits("2560x1440", ultrawide), "16:9 with bars");
    assert!(!resolution_fits("5120x1440", ultrawide), "32:9 is wider than the monitor");
    assert!(!resolution_fits("3440x1440", normal) && !resolution_fits("3840x2160", normal));
    assert!(resolution_fits("1920x1080", normal) && resolution_fits("2560x1440", normal));
    assert!(resolution_fits("5120x1440", Some((5120, 1440))) && resolution_fits("3440x1440", Some((5120, 1440))));
    assert!(!resolution_fits("3440x1440", None) && resolution_fits("2560x1440", None), "unknown: no ultrawide");
    assert!(!resolution_fits("3440x1440", Some((3840, 2160))), "a 16:9 monitor too high but not as wide in shape");
}

#[test]
#[ignore = "reads this PC's monitors: run by hand"]
fn the_monitors_here_are_read() {
    let found = monitors();
    println!("monitors: {found:?}");
    assert!(!found.is_empty(), "no monitor read");
}

#[test]
fn a_resolution_one_monitor_can_show_is_offered() {
    // A 1440p monitor beside two 1080p ones, a 1080p one primary (issue #62).
    let three = [(1920, 1080), (2560, 1440), (1920, 1080)];
    assert!(fits_a_monitor("2560x1440", &three) && fits_a_monitor("1920x1080", &three));
    assert!(!fits_a_monitor("3840x2160", &three) && !fits_a_monitor("3440x1440", &three));
    // None known: as for an unknown monitor (16:9 ones, no ultrawide).
    assert!(fits_a_monitor("2560x1440", &[]) && !fits_a_monitor("3440x1440", &[]));
}

/// The values option `o` offers, as picks in the order shown: the default, then its choices but
/// [`HIDDEN_VALUES`] (one the file has is still shown, so that it can be seen and changed).
fn picks(s: &State, o: usize) -> Vec<super::Pick> {
    let opt = &s.opts[o];
    let shown_on = if opt.def.key == "resolution" { monitors() } else { Vec::new() };
    std::iter::once(None)
        .chain((0..opt.def.choices.len()).map(Some))
        .filter(|&p| match p {
            Some(i) => {
                let text = opt.def.choices[i].text;
                p == opt.wanted
                    || (!hidden_value(opt.def.key, text)
                        && (opt.def.key != "resolution" || fits_a_monitor(text, &shown_on)))
            }
            None => true,
        })
        .collect()
}

/// Whether option `key`'s value `text` is left out of its list: [`HIDDEN_VALUES`], and the
/// preset's options' [`UNSAFE_LEVELS`].
fn hidden_value(key: &str, text: &str) -> bool {
    HIDDEN_VALUES.contains(&(key, text)) || (PRESET_KEYS.contains(&key) && UNSAFE_LEVELS.contains(&text))
}

/// The title's options this menu shows only when `LARP_MENU_ADVANCED` is set: the ones read by the
/// title whose effect here is not known (some stopped the game at ultra, 2026-12-07).
fn advanced() -> bool {
    std::env::var_os("LARP_MENU_ADVANCED").is_some_and(|v| !v.is_empty() && v != "0")
}

/// Whether the layout's `key` (with its `+` or `*`) is left out ([`HIDDEN`]).
fn hidden(key: &str) -> bool {
    HIDDEN.contains(&key.trim_start_matches(['+', '*']))
}

/// The untested options' tabs, by their keys.
const UNTESTED_TABS: [&str; 4] = ["look.tab.quality", "look.tab.shadows", "look.tab.textures", "look.tab.water"];

fn untested_tab(key: &str) -> usize {
    if key.contains("shadow") || key.starts_with("rt_") {
        1
    } else if key.starts_with("water") || key.starts_with("volumetrics") {
        3
    } else if key.starts_with("tex_")
        || key.contains("lod")
        || key.contains("texture")
        || key.contains("mip")
        || key.contains("cull")
        || key.contains("decoration")
        || key == "object_detail_distance"
    {
        2
    } else {
        0
    }
}

/// The tabs with the options there are, every option in one of them.
fn tabs(s: &State) -> Vec<Tab> {
    let find = |key: &str| s.opts.iter().position(|o| o.def.key == key);
    let mut placed = vec![false; s.opts.len()];
    let mut tabs: Vec<Tab> = LAYOUT
        .iter()
        .map(|(name, sections)| Tab {
            name,
            sections: sections
                .iter()
                .map(|(title, keys)| Section {
                    title,
                    items: keys
                        .iter()
                        .filter_map(|&k| {
                            if hidden(k) {
                                if let Some(o) = find(k.trim_start_matches(['+', '*'])) {
                                    placed[o] = true;
                                }
                                return None;
                            }
                            if k == "*style" {
                                return Some(Item::Style);
                            }
                            if k == "*see" {
                                return Some(Item::See);
                            }
                            if k == "*text" {
                                return Some(Item::Text);
                            }
                            if k == "*heap" {
                                return Some(Item::Heap);
                            }
                            if k == "*recommend" {
                                return Some(Item::Recommend);
                            }
                            if k == "*restart" {
                                return Some(Item::Restart);
                            }
                            if k == "*export" {
                                return Some(Item::Export);
                            }
                            if k == "*import" {
                                return Some(Item::Import);
                            }
                            if k == "*keyboard_driving" {
                                return Some(Item::KeyboardDriving);
                            }
                            if k == "*preset" {
                                return Some(Item::Preset);
                            }
                            if let Some(key) = k.strip_prefix('+') {
                                return super::extra::start(key).map(Item::Start);
                            }
                            if k == "*console" {
                                return Some(Item::Console);
                            }
                            let o = find(k)?;
                            placed[o] = true;
                            Some(Item::Opt(o))
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    // Tested options this layout does not name: under "Other" in the first tab.
    let other: Vec<Item> = (0..s.opts.len())
        .filter(|&o| !placed[o] && s.opts[o].def.page == Page::Picture && !hidden(s.opts[o].def.key))
        .map(Item::Opt)
        .collect();
    tabs[0].sections.push(Section { title: "look.section.other", items: other });
    let mut untested: Vec<Vec<Item>> = vec![Vec::new(); UNTESTED_TABS.len()];
    for (o, opt) in s.opts.iter().enumerate() {
        if opt.def.page == Page::Untested && !placed[o] && advanced() {
            untested[untested_tab(opt.def.key)].push(Item::Opt(o));
        }
    }
    for (name, items) in UNTESTED_TABS.iter().zip(untested) {
        tabs.push(Tab { name, sections: vec![Section { title: "look.section.untested", items }] });
    }
    for t in &mut tabs {
        t.sections.retain(|s| !s.items.is_empty());
    }
    tabs.retain(|t| !t.sections.is_empty());
    tabs
}

fn rows(tab: &Tab) -> Vec<Item> {
    tab.sections.iter().flat_map(|s| s.items.iter().copied()).collect()
}

fn t(key: &str) -> &str {
    larp_core::i18n::text(key)
}

/// How many values a row has and the index of the one it has, in the order
/// the help lists them; none for a row whose value is not chosen here.
fn values_of(s: &State, item: &Item) -> Option<(usize, usize)> {
    match *item {
        Item::Opt(o) if s.opts[o].env.is_none() => {
            let picks = picks(s, o);
            Some((picks.len(), picks.iter().position(|&p| p == s.opts[o].wanted).unwrap_or(0)))
        }
        Item::Style => Some((2, usize::from(menu::classic(s)))),
        Item::Text => Some((TEXTS.len(), TEXTS.iter().position(|t| t.0 == text_size(s).0).unwrap_or(0))),
        Item::Heap => {
            let now = super::extra::asked().or(super::extra::heap().flatten());
            Some((super::extra::HEAPS.len(), super::extra::HEAPS.iter().position(|&mb| Some(mb) == now).unwrap_or(0)))
        }
        Item::Start(i) if !super::extra::fixed(i) => Some((super::extra::STARTS[i].values.len(), super::extra::current(s, i))),
        Item::See => Some((menu::SEES.len(), menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(0))),
        Item::Console if !menu::console_fixed() => Some((2, usize::from(menu::series_s(s)))),
        Item::KeyboardDriving => Some((2, usize::from(mouse::keyboard_driving_wanted()))),
        Item::Preset => Some((PRESETS.len(), preset_now(s))),
        _ => None,
    }
}

/// The row given its value `to`, an index as [`values_of`] counts.
fn set_to(s: &mut State, item: Item, to: usize) {
    match item {
        Item::Opt(o) => {
            if let Some(&to) = picks(s, o).get(to)
                && to != s.opts[o].wanted
            {
                menu::change(s, o, to);
            }
        }
        Item::Style => {
            if (to == 1) != menu::classic(s) {
                menu::switch_style(s);
            }
        }
        Item::Text => menu::set_value(s, "text", (to != 0).then_some(TEXTS[to].0)),
        Item::Heap => {
            let mb = super::extra::HEAPS[to];
            let now = super::extra::asked().or(super::extra::heap().flatten());
            if Some(mb) != now && !super::extra::set_heap(mb) {
                s.menu.note = Some(t("look.heap.refused").to_owned());
            }
        }
        Item::Start(i) => {
            if super::extra::current(s, i) != to {
                super::extra::set(s, i, to);
            }
        }
        Item::See => menu::set_see(s, menu::SEES[to]),
        Item::Console => {
            if (to == 1) != menu::series_s(s) {
                menu::switch_console(s);
            }
        }
        Item::KeyboardDriving => menu::set_keyboard_driving(s, to != 0),
        Item::Preset => set_preset(s, to),
        Item::Restart | Item::Export | Item::Import | Item::Recommend => {}
    }
}

/// The new look's share of a press: `act`, the actions pressed or repeating.
pub(super) fn act_on(s: &mut State, act: u32) {
    let tabs = tabs(s);
    let n = tabs.len();
    s.menu.look.row.resize(n, 0);
    s.menu.look.tab = s.menu.look.tab.min(n - 1);
    let tab = s.menu.look.tab;
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row[tab].min(list.len().saturating_sub(1));
    let armed = s.menu.note.as_deref() == Some(t("look.restart.again"));
    s.menu.note = None;
    // Apply the changes before leaving? Left and right pick, Enter takes, Space applies, Esc stays.
    if let Some(b) = s.menu.look.ask_leave {
        if act & (LEFT | PREV_PAGE) != 0 {
            s.menu.look.ask_leave = Some((b + 2) % 3);
        } else if act & (RIGHT | NEXT_PAGE) != 0 {
            s.menu.look.ask_leave = Some((b + 1) % 3);
        } else if act & menu::APPLY != 0 {
            answer_leave(s, 0);
        } else if act & CONFIRM != 0 {
            answer_leave(s, b);
        } else if act & BACK != 0 {
            answer_leave(s, 2);
        }
        return;
    }
    // Reset the tab? Yes or no, nothing else.
    if s.menu.look.ask_reset {
        if act & CONFIRM != 0 {
            for item in &list {
                if let Item::Opt(o) = *item
                    && s.opts[o].env.is_none()
                {
                    menu::change(s, o, None);
                }
            }
            s.menu.look.ask_reset = false;
        } else if act & BACK != 0 {
            s.menu.look.ask_reset = false;
        }
        return;
    }
    // Choosing from the row's list: up and down move, Enter takes, back leaves.
    if let Some(k) = s.menu.look.choosing {
        let Some((n, _)) = list.get(at).and_then(|i| values_of(s, i)) else {
            s.menu.look.choosing = None;
            return;
        };
        if act & UP != 0 {
            s.menu.look.choosing = Some((k + n - 1) % n);
        } else if act & DOWN != 0 {
            s.menu.look.choosing = Some((k + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.look.choosing = None;
            set_to(s, list[at], k);
        } else if act & BACK != 0 {
            s.menu.look.choosing = None;
        }
        return;
    }
    if act & menu::APPLY != 0 {
        apply(s);
    } else if act & UP != 0 {
        s.menu.look.row[tab] = (at + list.len() - 1) % list.len();
    } else if act & DOWN != 0 {
        s.menu.look.row[tab] = (at + 1) % list.len();
    } else if act & PREV_PAGE != 0 {
        s.menu.look.tab = (tab + n - 1) % n;
    } else if act & NEXT_PAGE != 0 {
        s.menu.look.tab = (tab + 1) % n;
    } else if act & RESET_ALL != 0 {
        s.menu.look.ask_reset = true;
    } else if act & CONFIRM != 0
        && let Some((n, now)) = list.get(at).and_then(|i| values_of(s, i))
        && n > 2
    {
        s.menu.look.choosing = Some(now);
    } else if act & (LEFT | RIGHT | CONFIRM | RESET) != 0 {
        let back = act & LEFT != 0;
        match list.get(at) {
            Some(Item::Export) => {
                if act & CONFIRM != 0 {
                    s.menu.note = Some(super::share::export(s));
                }
            }
            Some(Item::Import) => {
                if act & CONFIRM != 0 {
                    s.menu.note = Some(super::share::start_import(s));
                }
            }
            Some(Item::Recommend) => {
                if act & CONFIRM != 0 {
                    super::recommend::open(s, false);
                }
            }
            Some(Item::Restart) => {
                if act & CONFIRM != 0 {
                    if !armed {
                        s.menu.note = Some(t("look.restart.again").to_owned());
                    } else if !super::extra::restart() {
                        s.menu.note = Some(t("look.restart.failed").to_owned());
                    }
                }
            }
            Some(Item::Style) => {
                if act & RESET == 0 || menu::classic(s) {
                    menu::switch_style(s);
                }
            }
            Some(Item::Text) => {
                let now = TEXTS.iter().position(|t| t.0 == text_size(s).0).unwrap_or(0);
                let n = TEXTS.len();
                let to = if act & RESET != 0 { 0 } else if back { (now + n - 1) % n } else { (now + 1) % n };
                menu::set_value(s, "text", (to != 0).then_some(TEXTS[to].0));
            }
            Some(Item::Heap) => {
                if act & RESET == 0 {
                    let now = super::extra::asked().or(super::extra::heap().flatten());
                    let to = match now {
                        Some(1024) if !back => 2048,
                        Some(2048) if back => 1024,
                        Some(mb @ (1024 | 2048)) => mb,
                        _ => if back { 2048 } else { 1024 },
                    };
                    if Some(to) != now && !super::extra::set_heap(to) {
                        s.menu.note = Some(t("look.heap.refused").to_owned());
                    }
                }
            }
            Some(&Item::Start(i)) if super::extra::STARTS[i].key == "graphics_preset" => {
                if act & CONFIRM != 0 {
                    super::extra::toggle_performance_preset(s);
                } else if act & RIGHT != 0 {
                    super::extra::apply_performance_preset(s);
                } else if act & (RESET | LEFT) != 0 {
                    super::extra::restore_performance_preset(s);
                }
            }
            Some(&Item::Start(i)) if super::extra::fixed(i) => {
                s.menu.note = Some(t("look.start.fixed").to_owned());
            }
            Some(&Item::Start(i)) => {
                let n = super::extra::STARTS[i].values.len();
                let now = super::extra::current(s, i);
                let to = if act & RESET != 0 {
                    super::extra::default_of(&super::extra::STARTS[i])
                } else if back {
                    (now + n - 1) % n
                } else {
                    (now + 1) % n
                };
                super::extra::set(s, i, to);
            }
            Some(Item::See) => {
                let now = menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(2);
                let count = menu::SEES.len();
                let to = if act & RESET != 0 {
                    menu::SEE_DEFAULT
                } else {
                    menu::SEES[if back { (now + count - 1) % count } else { (now + 1) % count }]
                };
                menu::set_see(s, to);
            }
            Some(Item::Console) if menu::console_fixed() => {
                s.menu.note = Some(t("look.console.cli").to_owned());
            }
            Some(Item::Console) => {
                if act & RESET == 0 || menu::series_s(s) {
                    menu::switch_console(s);
                }
            }
            Some(Item::Preset) => {
                // Default, Low, Medium, High, Ultra round (Custom is where it stands, not a step).
                let now = preset_now(s).min(CUSTOM - 1);
                let to = if act & RESET != 0 {
                    0
                } else if back {
                    (now + CUSTOM - 1) % CUSTOM
                } else {
                    (now + 1) % CUSTOM
                };
                set_preset(s, to);
            }
            Some(Item::KeyboardDriving) => {
                let now = usize::from(mouse::keyboard_driving_wanted());
                let to = if act & RESET != 0 { 0 } else { 1 - now };
                if to != now {
                    menu::set_keyboard_driving(s, to != 0);
                }
            }
            Some(&Item::Opt(o)) => match s.opts[o].def.env.filter(|_| s.opts[o].env.is_some()) {
                Some(var) => s.menu.note = Some(larp_core::i18n::format("menu.note.fixed_by_env", &[&var])),
                None if act & RESET != 0 => menu::change(s, o, None),
                None => {
                    let picks = picks(s, o);
                    let count = picks.len();
                    let now = picks.iter().position(|&p| p == s.opts[o].wanted).unwrap_or(0);
                    let next = if back { (now + count - 1) % count } else { (now + 1) % count };
                    menu::change(s, o, picks[next]);
                }
            },
            None => {}
        }
    } else if act & BACK != 0 {
        leave(s);
    }
}

/// A row's control at the right of the list.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Control {
    /// Off or on, as a switch.
    Switch(bool),
    /// One of a list: the value, its place ("2 / 5") and both arrows.
    Choice,
    /// Set in the launcher: the value, with the launcher named, and no arrows.
    Locked,
}

/// A line of the list as it is laid out.
#[derive(Clone)]
enum Line {
    Heading(String),
    Row { label: String, value: String, values: Vec<String>, control: Control, dim: bool, pending: bool },
}

/// What the picture shows, read from the state under its lock, so that the
/// painting (at the present) needs nothing of it.
#[derive(Clone)]
struct View {
    chinese: bool,
    title: String,
    tabs: Vec<String>,
    tab: usize,
    lines: Vec<Line>,
    picked: usize,
    help_title: String,
    help_text: String,
    options: Vec<(String, bool)>,
    /// The option the cursor is on while a value is chosen from the list.
    pub(super) choosing: Option<usize>,
    notes: Vec<String>,
    foot_note: Option<String>,
    pad: bool,
    ask_reset: bool,
    /// The leave question, with the button picked.
    ask_leave: Option<usize>,
    /// Changes not applied yet (Apply is lit).
    dirty: bool,
    see: u8,
    /// The text's own scale (letters and button prompts, not the layout).
    text: f32,
    words: Words,
}

/// The look's own words in the language shown.
#[derive(Clone)]
struct Words {
    options: String,
    buttons: [(String, char); 6],
    reset_title: String,
    reset_text: String,
    yes: String,
    no: String,
    /// The leave question: its title and text, then Apply, Discard and Cancel.
    leave_title: String,
    leave_text: String,
    leave: [String; 3],
    /// The tag of a row set in the launcher.
    launcher: String,
}

fn upper(text: &str, chinese: bool) -> String {
    if chinese { text.to_owned() } else { text.to_uppercase() }
}

/// The sizes of the new look's text: kept value, message key, scale (as Darner's).
const TEXTS: [(&str, &str, f32); 4] =
    [("small", "look.text.small", 1.0), ("medium", "look.text.medium", 1.12), ("large", "look.text.large", 1.25), ("xlarge", "look.text.xlarge", 1.4)];

fn text_size(s: &State) -> (&'static str, &'static str, f32) {
    let kept = menu::value(s, "text");
    TEXTS.iter().copied().find(|t| Some(t.0) == kept.as_deref()).unwrap_or(TEXTS[0])
}

/// The text size kept in the menu's file, by its name (`small` when none).
pub(super) fn text_name(s: &State) -> &'static str {
    text_size(s).0
}

/// The names of the text sizes, the default first.
pub(super) fn text_names() -> Vec<&'static str> {
    TEXTS.iter().map(|t| t.0).collect()
}

fn heap_name(mb: Option<u32>) -> String {
    match mb {
        Some(mb) => format!("{mb} MiB"),
        None => format!("512 MiB ({})", t("look.heap.driver_default")),
    }
}

fn console_name(series_s: bool) -> &'static str {
    if series_s { "Xbox Series S" } else { "Xbox Series X" }
}

fn view(s: &State) -> View {
    let chinese = larp_core::i18n::language().starts_with("zh");
    let tabs = tabs(s);
    let tab = s.menu.look.tab.min(tabs.len() - 1);
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let style_words = [t("look.menu_style.new").to_owned(), t("look.menu_style.classic").to_owned()];
    let console_words = [console_name(false).to_owned(), console_name(true).to_owned()];
    let mut lines = Vec::new();
    let mut picked = 0;
    let mut n = 0;
    let mut pending_any = false;
    for section in &tabs[tab].sections {
        lines.push(Line::Heading(upper(t(section.title), chinese)));
        for item in &section.items {
            if n == at {
                picked = lines.len();
            }
            n += 1;
            lines.push(match *item {
                Item::Style => Line::Row {
                    label: t("look.menu_style.label").to_owned(),
                    value: style_words[usize::from(menu::classic(s))].clone(),
                    values: style_words.to_vec(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Export => Line::Row {
                    label: t("look.share.export.label").to_owned(),
                    value: t("look.share.export.value").to_owned(),
                    values: vec![t("look.share.export.value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Import => Line::Row {
                    label: t("look.share.import.label").to_owned(),
                    value: t("look.share.import.value").to_owned(),
                    values: vec![t("look.share.import.value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Recommend => Line::Row {
                    label: t("recommend.row.label").to_owned(),
                    value: t("recommend.row.value").to_owned(),
                    values: vec![t("recommend.row.value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Restart => Line::Row {
                    label: t("look.restart.label").to_owned(),
                    value: t("look.restart.value").to_owned(),
                    values: vec![t("look.restart.value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Preset => Line::Row {
                    label: t("look.preset.label").to_owned(),
                    value: PRESETS[preset_now(s)].to_owned(),
                    values: PRESETS.iter().map(|p| (*p).to_owned()).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::KeyboardDriving => {
                    let on = mouse::keyboard_driving_wanted();
                    // (Never pending a restart: it applies at once, or this build does not have it.)
                    Line::Row {
                        label: t("controls.keyboard_driving.label").to_owned(),
                        value: t(if on { "menu.choice.on" } else { "menu.choice.off" }).to_owned(),
                        values: vec![t("menu.choice.off").to_owned(), t("menu.choice.on").to_owned()],
                        control: Control::Switch(on),
                        dim: false,
                        pending: false,
                    }
                }
                Item::Text => Line::Row {
                    label: t("look.text.label").to_owned(),
                    value: t(text_size(s).1).to_owned(),
                    values: TEXTS.iter().map(|x| t(x.1).to_owned()).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Heap => {
                    let read = super::extra::heap();
                    let pending = super::extra::asked().is_some_and(|a| Some(Some(a)) != read);
                    pending_any |= pending;
                    let shown = super::extra::asked().map(Some).or(read);
                    Line::Row {
                        label: t("look.heap.label").to_owned(),
                        value: shown.map_or_else(|| t("look.heap.unknown").to_owned(), heap_name),
                        values: super::extra::HEAPS.iter().map(|&mb| heap_name(Some(mb))).collect(),
                        control: Control::Choice,
                        dim: read.is_none(),
                        pending,
                    }
                }
                Item::Start(i) => {
                    let o = &super::extra::STARTS[i];
                    let at = super::extra::current(s, i);
                    let values: Vec<String> = o.values.iter().map(|v| super::extra::name(v.1).to_owned()).collect();
                    let off_on = o.values.len() == 2 && o.values.iter().all(|v| v.1.starts_with("menu.choice.o"));
                    match super::extra::fixed_text(i) {
                        Some(value) => Line::Row {
                            label: t(&format!("look.start.{}.label", o.key)).to_owned(),
                            values: vec![value.clone()],
                            value,
                            control: Control::Locked,
                            dim: false,
                            pending: false,
                        },
                        None => Line::Row {
                            label: t(&format!("look.start.{}.label", o.key)).to_owned(),
                            value: super::extra::kept_text(s, i).unwrap_or_else(|| values[at].clone()),
                            control: if off_on { Control::Switch(o.values[at].0 == "1") } else { Control::Choice },
                            values,
                            dim: false,
                            pending: false,
                        },
                    }
                }
                Item::See => Line::Row {
                    label: t("look.see.label").to_owned(),
                    value: format!("{} %", menu::see(s)),
                    values: menu::SEES.iter().map(|v| format!("{v} %")).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                },
                Item::Console => {
                    let chosen = menu::series_s(s);
                    let running = crate::console::current() == crate::console::Console::SeriesS;
                    let pending = !menu::console_fixed() && chosen != running;
                    pending_any |= pending;
                    Line::Row {
                        label: t("look.console.label").to_owned(),
                        value: console_words[usize::from(chosen)].clone(),
                        values: console_words.to_vec(),
                        control: Control::Choice,
                        dim: menu::console_fixed(),
                        pending,
                    }
                }
                Item::Opt(o) => {
                    let opt = &s.opts[o];
                    let label = menu::setting_label(opt.def).to_owned();
                    match &opt.env {
                        Some((text, v)) => {
                            let value = env_text(opt, text, *v);
                            Line::Row { label, values: vec![value.clone()], value, control: Control::Locked, dim: false, pending: false }
                        }
                        None => {
                            let values: Vec<(super::Pick, String)> = picks(s, o).into_iter().map(|p| (p, opt.display_text(p))).collect();
                            let texts: Vec<&str> = opt.def.choices.iter().map(|c| c.text).collect();
                            let control = match opt.wanted {
                                Some(i) if texts == ["off", "on"] => Control::Switch(i == 1),
                                _ => Control::Choice,
                            };
                            let pending = opt.wanted != opt.running && matches!(opt.when(s.live), When::Start(_));
                            pending_any |= pending;
                            let values: Vec<String> = values.into_iter().map(|(p, v)| with_size(s, opt, p, v)).collect();
                            let value = with_size(s, opt, opt.wanted, opt.display_text(opt.wanted));
                            Line::Row { label, value, values, control, dim: unused(s, opt), pending }
                        }
                    }
                }
            });
        }
    }
    let (help_title, help_text, options, mut notes) = match list.get(at) {
        Some(Item::Style) => (
            t("look.menu_style.label").to_owned(),
            t("look.menu_style.about").to_owned(),
            vec![(style_words[0].clone(), !menu::classic(s)), (style_words[1].clone(), menu::classic(s))],
            Vec::new(),
        ),
        Some(Item::Export) => (
            t("look.share.export.label").to_owned(),
            larp_core::i18n::format("look.share.export.about", &[&super::share::FILE_NAME]),
            Vec::new(),
            vec![t("look.share.effect").to_owned()],
        ),
        Some(Item::Import) => (
            t("look.share.import.label").to_owned(),
            t("look.share.import.about").to_owned(),
            Vec::new(),
            vec![t("look.share.effect").to_owned()],
        ),
        Some(Item::Recommend) => (
            t("recommend.row.label").to_owned(),
            t("recommend.row.about").to_owned(),
            Vec::new(),
            Vec::new(),
        ),
        Some(Item::Restart) => (
            t("look.restart.label").to_owned(),
            t("look.restart.about").to_owned(),
            Vec::new(),
            Vec::new(),
        ),
        Some(Item::Preset) => {
            let now = preset_now(s);
            (
                t("look.preset.label").to_owned(),
                t("look.preset.about").to_owned(),
                PRESETS.iter().enumerate().map(|(i, p)| ((*p).to_owned(), i == now)).collect(),
                vec![t("look.preset.note").to_owned()],
            )
        }
        Some(Item::KeyboardDriving) => (
            t("controls.keyboard_driving.label").to_owned(),
            t("controls.about.keyboard_driving").to_owned(),
            vec![
                (t("menu.choice.off").to_owned(), !mouse::keyboard_driving_wanted()),
                (t("menu.choice.on").to_owned(), mouse::keyboard_driving_wanted()),
            ],
            Vec::new(),
        ),
        Some(Item::Text) => (
            t("look.text.label").to_owned(),
            t("look.text.about").to_owned(),
            TEXTS.iter().map(|x| (t(x.1).to_owned(), x.0 == text_size(s).0)).collect(),
            Vec::new(),
        ),
        Some(Item::Heap) => {
            let read = super::extra::heap();
            let mut notes = vec![t("look.heap.admin").to_owned()];
            if read.is_none() {
                notes.push(t("look.heap.unknown").to_owned());
            }
            if let Some(a) = super::extra::asked() {
                notes.push(format!("\t{}", larp_core::i18n::format("look.heap.asked", &[&heap_name(Some(a))])));
            }
            (
                t("look.heap.label").to_owned(),
                t("look.heap.about").to_owned(),
                super::extra::HEAPS.iter().map(|&mb| (heap_name(Some(mb)), read == Some(Some(mb)))).collect(),
                notes,
            )
        }
        Some(&Item::Start(i)) => {
            let o = &super::extra::STARTS[i];
            let at = super::extra::current(s, i);
            let fixed = super::extra::fixed_text(i);
            let notes = if fixed.is_some() {
                vec![t("look.start.fixed_by").to_owned()]
            } else if matches!(
                o.key,
                "display_mode"
                    | "graphics_preset"
                    | "ds_trigger_strength"
                    | "ds_lightbar"
                    | "haptics_gain"
                    | "sensitivity"
                    | "invert_y"
                    | "wheel_invert"
            ) || o.key.starts_with("panel_")
                || (o.key == "ds_haptics" && crate::modules::gameinput::dualsense_haptics_live())
                || (o.key == "vehicle_auto_center" && crate::vehicle::auto_center_hook_active())
            {
                vec![format!("\t{}", t("menu.effect.now"))]
            } else {
                vec![t("look.console.next").to_owned()]
            };
            let options = match fixed {
                Some(value) => vec![(value, true)],
                None => o.values.iter().enumerate().map(|(j, v)| (super::extra::name(v.1).to_owned(), j == at)).collect(),
            };
            (t(&format!("look.start.{}.label", o.key)).to_owned(), t(&format!("look.start.{}.about", o.key)).to_owned(), options, notes)
        }
        Some(Item::See) => (
            t("look.see.label").to_owned(),
            t("look.see.about").to_owned(),
            menu::SEES.iter().map(|&v| (format!("{v} %"), v == menu::see(s))).collect(),
            Vec::new(),
        ),
        Some(Item::Console) => {
            let chosen = menu::series_s(s);
            let running = crate::console::current() == crate::console::Console::SeriesS;
            let mut notes = vec![t("look.console.next").to_owned()];
            if menu::console_fixed() {
                notes.push(t("look.console.cli").to_owned());
            }
            notes.push(format!("\t{}", larp_core::i18n::format("menu.status.this_run", &[&console_name(running)])));
            (
                t("look.console.label").to_owned(),
                t("look.console.about").to_owned(),
                vec![(console_words[0].clone(), !chosen), (console_words[1].clone(), chosen)],
                notes,
            )
        }
        Some(&Item::Opt(o)) => {
            let opt = &s.opts[o];
            // The default named for whose it is: the game's or the layer's.
            let layer = opt.def.target.layer_default().is_some();
            let short = larp_core::i18n::text(if layer { "menu.value.default" } else { "menu.value.title" });
            let shown = opt.display_text(None);
            let whose = t(if layer { "look.default.layer_name" } else { "look.default.title_name" });
            // "Default (Larp): DLSS ...", the value known after a colon.
            let detail = shown.strip_prefix(short).map(str::trim).and_then(|d| d.strip_prefix('(')).and_then(|d| d.strip_suffix(')'));
            let default_text = match detail {
                Some(d) if !d.is_empty() => format!("{whose}: {d}"),
                _ => whose.to_owned(),
            };
            let options: Vec<(String, bool)> = picks(s, o)
                .into_iter()
                .map(|p| (with_size(s, opt, p, if p.is_none() { default_text.clone() } else { opt.display_text(p) }), opt.wanted == p))
                .collect();
            let mut notes = Vec::new();
            if matches!(opt.def.key, "scaling_mode" | "upscaler_mode") {
                let (w, h) = output_size(s);
                notes.push(larp_core::i18n::format("look.res.output", &[&format!("{w} × {h}")]));
                if unused(s, opt) {
                    notes.push(t(if opt.def.key == "scaling_mode" { "look.res.unused_upscaler" } else { "look.res.needs_upscaler" }).to_owned());
                }
            }
            match (&opt.env, opt.def.env) {
                (Some((text, v)), Some(var)) => notes.push(larp_core::i18n::format("menu.effect.env", &[&var, &env_text(opt, text, *v)])),
                _ => {
                    let when = opt.when(s.live);
                    let soon = matches!(when, When::Now | When::Reset);
                    let running = if opt.wanted != opt.running && !soon {
                        larp_core::i18n::format("menu.status.this_run", &[&opt.display_text(opt.running)])
                    } else {
                        super::ours_status(opt.def.target)
                    };
                    // A line after a tab: plain help under the pink note, in white.
                    notes.push(format!("{}\t{running}", super::file::when_localized(when)));
                }
            }
            if s.manager.is_none() && opt.def.target.in_block() {
                notes.push(t("menu.status.no_hooks").to_owned());
            }
            if PRESET_KEYS.contains(&opt.def.key) {
                notes.push(format!("\t{}", t("look.quality.note")));
            }
            let options = if opt.env.is_some() { vec![(env_text(opt, &opt.env.as_ref().expect("set").0, opt.env.as_ref().expect("set").1), true)] } else { options };
            (menu::setting_label(opt.def).to_owned(), menu::setting_about(opt.def).to_owned(), options, notes)
        }
        None => (String::new(), String::new(), Vec::new(), Vec::new()),
    };
    if tabs[tab].sections.iter().any(|s| s.title == "look.section.untested") {
        notes.push(format!("\t{}", t("menu.page_about.untested")));
    }
    let foot_note = match &s.menu.note {
        Some(note) => Some(note.clone()),
        None if pending_any => Some(t("look.pending_restart").to_owned()),
        None => None,
    };
    View {
        chinese,
        title: t("menu.title").to_owned(),
        tabs: tabs.iter().map(|t_| upper(t(t_.name), chinese)).collect(),
        tab,
        lines,
        picked,
        help_title: upper(&help_title, chinese),
        help_text,
        options,
        choosing: s.menu.look.choosing,
        notes,
        foot_note,
        pad: s.menu.look.pad,
        ask_reset: s.menu.look.ask_reset,
        ask_leave: s.menu.look.ask_leave,
        dirty: dirty(s),
        see: menu::see(s),
        text: text_size(s).2,
        words: Words {
            options: t("look.options").to_owned(),
            buttons: [
                (upper(t("look.foot.reset_all"), chinese), 'Y'),
                (upper(t("look.foot.reset_default"), chinese), 'X'),
                (upper(t("look.foot.switch_tab"), chinese), 'T'),
                (upper(t("look.foot.select"), chinese), 'A'),
                (upper(t("look.foot.apply"), chinese), 'S'),
                (upper(t("look.foot.back"), chinese), 'B'),
            ],
            reset_title: t("look.reset.title").to_owned(),
            reset_text: t("look.reset.text").to_owned(),
            yes: upper(t("look.reset.yes"), chinese),
            no: upper(t("look.reset.no"), chinese),
            leave_title: t("look.apply.title").to_owned(),
            leave_text: t("look.apply.text").to_owned(),
            leave: [
                upper(t("look.apply.apply"), chinese),
                upper(t("look.apply.discard"), chinese),
                upper(t("look.apply.cancel"), chinese),
            ],
            launcher: upper(t("look.launcher"), chinese),
        },
    }
}

/// The value the launcher gave option `opt` (`text`, read as `v`) by its name in the menu.
fn env_text(opt: &super::Opt, text: &str, v: f64) -> String {
    match opt.def.choices.iter().position(|c| (c.value - v).abs() < 1e-3) {
        Some(i) => opt.display_text(Some(i)),
        None => text.to_owned(),
    }
}

fn opt_of<'a>(s: &'a State, key: &str) -> Option<&'a super::Opt> {
    s.opts.iter().find(|o| o.def.key == key)
}

/// The value an option has in the file (the environment's first), if any.
fn value_of(opt: &super::Opt) -> Option<f64> {
    match &opt.env {
        Some((_, v)) => Some(*v),
        None => opt.wanted.map(|i| opt.def.choices[i].value),
    }
}

/// The output size chosen (at the next start), else the console's default.
fn output_size(s: &State) -> (u32, u32) {
    match opt_of(s, "resolution").and_then(value_of) {
        Some(v) => larp_game::settings::size_of(v),
        None if crate::console::current() == crate::console::Console::SeriesS => (1920, 1080),
        None => (3840, 2160),
    }
}

/// Whether DLSS or FSR upscales (the default is the layer's DLSS or FSR).
fn upscaler_on(s: &State) -> bool {
    opt_of(s, "upscaler").and_then(value_of).is_none_or(|v| v != 0.0)
}

/// Whether the option does nothing as the others stand.
fn unused(s: &State, opt: &super::Opt) -> bool {
    match opt.def.key {
        "scaling_mode" => upscaler_on(s),
        "upscaler_mode" => !upscaler_on(s),
        _ => false,
    }
}

/// The render size of a value of the render scale or of the upscaler's mode,
/// after its name: "2/3 · 1280 × 720".
fn with_size(s: &State, opt: &super::Opt, pick: Option<usize>, text: String) -> String {
    let (w, h) = output_size(s);
    let size = match opt.def.key {
        "scaling_mode" => {
            let i = match pick {
                Some(i) => Some(i),
                None => opt.title.map(|v| v as usize),
            };
            i.and_then(|i| opt.def.choices.get(i)).and_then(|c| {
                let (a, b) = c.text.split_once('/')?;
                let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
                Some(((w as f64 * a / b).round() as u32, (h as f64 * a / b).round() as u32))
            })
        }
        "upscaler_mode" => {
            let r = match &opt.env {
                Some((_, v)) => *v,
                None => pick.map_or(0.5, |i| opt.def.choices[i].value),
            };
            let side = |x: u32| (((x as f64 * r) / 16.0).round() as u32 * 16).max(16);
            Some((side(w), side(h)))
        }
        _ => None,
    };
    match size {
        Some((a, b)) => format!("{text} · {a} × {b}"),
        None => text,
    }
}

/// Shows the menu as it stands in the new look, from the next present on.
/// False if it cannot be (the caller shows the classic panel).
pub(super) fn show(s: &State) -> bool {
    if s.opts.is_empty() {
        return false;
    }
    let v = view(s);
    // A first painting here, small, tells whether GDI paints at all (its places are not kept).
    if painted(&v, 320, 180).is_none() {
        return false;
    }
    larp_gpu::overlay::show_painted(Arc::new(move |w, h| paint(&v, w, h)));
    true
}

// ---------------------------------------------------------------- painting

type Rgb = (u8, u8, u8);

const WHITE: Rgb = (0xFF, 0xFF, 0xFF);
const IVORY: Rgb = (0xEE, 0xF0, 0xF3);
const PINK: Rgb = (0xFF, 0x5C, 0x8A);

const TITLE_FACE: &str = "Inter";
const HEAD_FACE: &str = "Inter";
const BODY_FACE: &str = "Inter";
const CHINESE_FACE: &str = "Microsoft YaHei UI";

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[repr(C)]
struct GdiSize {
    cx: i32,
    cy: i32,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn CreateDIBSection(
        hdc: *mut c_void,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, object: *mut c_void) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> *mut c_void;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn TextOutW(hdc: *mut c_void, x: i32, y: i32, text: *const u16, count: i32) -> i32;
    fn GetTextExtentPoint32W(hdc: *mut c_void, text: *const u16, count: i32, size: *mut GdiSize) -> i32;
    fn GdiFlush() -> i32;
}

const TRANSPARENT: i32 = 1;
const ANTIALIASED_QUALITY: u32 = 4;
const DEFAULT_CHARSET: u32 = 1;

type Font = (&'static str, u32, i32);

/// A DIB section to paint on: shapes into its pixels, text with GDI as it
/// comes (GDI leaves the alpha byte of the pixels it touched at 0, which
/// [`Canvas::finish`] makes solid).
struct Canvas {
    dc: *mut c_void,
    bitmap: *mut c_void,
    old: *mut c_void,
    bits: *mut u8,
    w: i32,
    h: i32,
    fonts: HashMap<Font, *mut c_void>,
    chinese: bool,
}

impl Canvas {
    fn new(w: u32, h: u32, chinese: bool) -> Option<Canvas> {
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                size: size_of::<BitmapInfoHeader>() as u32,
                width: w as i32,
                height: -(h as i32),
                planes: 1,
                bit_count: 32,
                compression: 0,
                size_image: 0,
                x_pels_per_meter: 0,
                y_pels_per_meter: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0],
        };
        // SAFETY: a DC and a DIB section of our own, released in `drop`.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT);
            Some(Canvas { dc, bitmap, old, bits: bits.cast(), w: w as i32, h: h as i32, fonts: HashMap::new(), chinese })
        }
    }

    fn px(&mut self) -> &mut [u8] {
        // SAFETY: the DIB section's pixels, 4 bytes each, ours while the canvas lives; GDI's
        // drawing so far is finished first.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize)
        }
    }

    fn font(&mut self, (face, px, weight): Font) -> *mut c_void {
        let face = if self.chinese { CHINESE_FACE } else { face };
        *self.fonts.entry((face, px, weight)).or_insert_with(|| {
            let name: Vec<u16> = face.encode_utf16().chain([0]).collect();
            // SAFETY: a font of our own, deleted in `drop`.
            unsafe { CreateFontW(-(px as i32), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, 0, 0, ANTIALIASED_QUALITY, 0, name.as_ptr()) }
        })
    }

    fn width(&mut self, text: &str, font: Font) -> f32 {
        let f = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = GdiSize { cx: 0, cy: 0 };
        // SAFETY: our DC and font; the text and size are ours.
        unsafe {
            SelectObject(self.dc, f);
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut size);
        }
        size.cx as f32
    }

    /// Text at `x` with its middle at `mid`.
    fn text(&mut self, x: f32, mid: f32, text: &str, font: Font, (r, g, b): Rgb) {
        let f = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let top = mid - font.1 as f32 * if font.0 == BODY_FACE { 0.70 } else { 0.62 };
        // SAFETY: our DC and font; the text is ours.
        unsafe {
            SelectObject(self.dc, f);
            SetTextColor(self.dc, u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16);
            TextOutW(self.dc, x.round() as i32, top.round() as i32, wide.as_ptr(), wide.len() as i32);
        }
    }

    /// `text` cut with "…" to fit `room`.
    fn fitted(&mut self, text: &str, font: Font, room: f32) -> String {
        if self.width(text, font) <= room {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        for n in (0..chars.len()).rev() {
            let cut = chars[..n].iter().collect::<String>().trim_end().to_owned() + "…";
            if self.width(&cut, font) <= room {
                return cut;
            }
        }
        String::new()
    }

    /// `text` broken into lines no wider than `room`.
    fn wrap(&mut self, text: &str, font: Font, room: f32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        let cjk = text.chars().any(|c| larp_core::i18n::char_width(c) > 1);
        let pieces: Vec<String> =
            if cjk { text.chars().map(String::from).collect() } else { text.split_whitespace().map(|w| format!("{w} ")).collect() };
        for p in pieces {
            let next = format!("{line}{p}");
            if !line.is_empty() && self.width(next.trim_end(), font) > room {
                lines.push(line.trim_end().to_owned());
                line = p;
            } else {
                line = next;
            }
        }
        if !line.trim().is_empty() {
            lines.push(line.trim_end().to_owned());
        }
        lines
    }

    /// `rgb` over pixel `(x, y)` by `a`; `solid`: the pixel becomes as solid as that much of it.
    fn put(px: &mut [u8], w: i32, h: i32, x: i32, y: i32, (r, g, b): Rgb, a: f32, solid: bool) {
        if x < 0 || y < 0 || x >= w || y >= h || a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let i = (y * w + x) as usize * 4;
        let p = &mut px[i..i + 4];
        p[0] = mix(p[0], b, a);
        p[1] = mix(p[1], g, a);
        p[2] = mix(p[2], r, a);
        if solid {
            let old = if p[3] == 0 { 255.0 } else { f32::from(p[3]) };
            p[3] = (old + (255.0 - old) * a).round().clamp(1.0, 255.0) as u8;
        }
    }

    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: Rgb, a: f32, solid: bool) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
            let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
            for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(w) {
                let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
                Self::put(px, w, h, x, y, rgb, a * cx * cy, solid);
            }
        }
    }



    /// A shape by its signed distance (negative inside) over its box, smoothed at the edge.
    fn shape(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), rgb: Rgb, a: f32, solid: bool, d: impl Fn(f32, f32) -> f32) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in (y0.floor() as i32 - 1).max(0)..(y1.ceil() as i32 + 1).min(h) {
            for x in (x0.floor() as i32 - 1).max(0)..(x1.ceil() as i32 + 1).min(w) {
                let cover = (0.5 - d(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    Self::put(px, w, h, x, y, rgb, a * cover, solid);
                }
            }
        }
    }

    fn capsule(&mut self, x: f32, y: f32, w: f32, h: f32, rgb: Rgb) {
        let r = h / 2.0;
        let (ax, bx, cy) = (x + r, x + w - r, y + r);
        self.shape((x, y, x + w, y + h), rgb, 1.0, true, |px, py| {
            let qx = px.clamp(ax, bx);
            ((px - qx).powi(2) + (py - cy).powi(2)).sqrt() - r
        });
    }

    fn disc(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb) {
        self.shape((cx - r, cy - r, cx + r, cy + r), rgb, 1.0, true, |px, py| ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r);
    }

    fn line(&mut self, (ax, ay): (f32, f32), (bx, by): (f32, f32), t: f32, rgb: Rgb) {
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        let r = t / 2.0;
        let b = (ax.min(bx) - r, ay.min(by) - r, ax.max(bx) + r, ay.max(by) + r);
        self.shape(b, rgb, 1.0, true, |px, py| {
            let s = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
            ((px - ax - s * dx).powi(2) + (py - ay - s * dy).powi(2)).sqrt() - r
        });
    }

    /// A chevron pointing left or right, its middle at `(x, y)`, `h` high.
    fn chevron(&mut self, x: f32, y: f32, h: f32, right: bool, rgb: Rgb) {
        let w = h * 0.45 * if right { 1.0 } else { -1.0 };
        let t = (h * 0.13).max(1.4);
        self.line((x - w / 2.0, y - h / 2.0), (x + w / 2.0, y), t, rgb);
        self.line((x + w / 2.0, y), (x - w / 2.0, y + h / 2.0), t, rgb);
    }

    /// The picture as RGBA: GDI's letters (alpha left at 0) made solid.
    fn finish(mut self) -> Vec<[u8; 4]> {
        self.px().chunks_exact(4).map(|p| [p[2], p[1], p[0], if p[3] == 0 { 255 } else { p[3] }]).collect()
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: objects created by `new` and `font`, deselected before deletion.
        unsafe {
            SelectObject(self.dc, self.old);
            for &f in self.fonts.values() {
                DeleteObject(f);
            }
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

fn mix(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round().clamp(0.0, 255.0) as u8
}

/// The reference's measures scaled into the picture: `k` reference pixels to one, and the
/// 16:9 area's corner.
#[derive(Clone, Copy)]
struct Geo {
    k: f32,
    ox: f32,
    oy: f32,
    /// The text's own scale ([`TEXTS`]).
    text: f32,
}

impl Geo {
    fn x(&self, v: f32) -> f32 {
        self.ox + v * self.k
    }
    fn y(&self, v: f32) -> f32 {
        self.oy + v * self.k
    }
    fn s(&self, v: f32) -> f32 {
        v * self.k
    }
    fn px(&self, v: f32) -> u32 {
        (v * self.k * self.text).round().max(8.0) as u32
    }
}

// ------------------------------------------------- the look (SlaktarnVI's launcher's)

/// What a place of the picture does when clicked (or hovered, for a row): see [`mouse`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Hit {
    Tab(usize),
    /// A row, by its place among the tab's rows (headings not counted).
    Row(usize),
    /// A row's value one back, one on, or its list opened.
    Back(usize),
    On(usize),
    Open(usize),
    /// A row's switch, with whether it is on.
    Switch(usize, bool),
    /// One of the row picked's values in the help's list.
    Option(usize),
    /// The foot's buttons, by their key ('B', 'A', 'X', 'Y', 'T', 'S'), and the questions'.
    Button(char),
    Yes,
    No,
    Apply,
    Discard,
}

/// The places of the last picture, as shares of its width and height (x0, y0, x1, y1).
static HITS: std::sync::Mutex<Vec<([f32; 4], Hit)>> = std::sync::Mutex::new(Vec::new());

/// What is at (`fx`, `fy`), shares of the output's width and height, in the last picture: the
/// smallest place there (a row's arrow before the row).
pub(super) fn hit_at(fx: f32, fy: f32) -> Option<Hit> {
    hit_in(&HITS.lock().unwrap_or_else(|e| e.into_inner()), fx, fy)
}

/// A place being painted, gathered for [`HITS`].
struct Places {
    w: f32,
    h: f32,
    list: Vec<([f32; 4], Hit)>,
}

impl Places {
    fn add(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), hit: Hit) {
        self.list.push(([x0 / self.w, y0 / self.h, x1 / self.w, y1 / self.h], hit));
    }
}

/// The palette: the launcher's.
const GROUND: Rgb = (0x0B, 0x0C, 0x10);
const PANEL: Rgb = (0x15, 0x16, 0x1C);
const SOFT: Rgb = (0x9E, 0xA0, 0xA6);
const FAINT: Rgb = (0x6E, 0x71, 0x78);

/// The layout of the 1920 x 1080 reference.
const MARGIN_X: f32 = 72.0;
const LIST_X1: f32 = 1040.0;
const HELP_X0: f32 = 1112.0;
const HELP_X1: f32 = 1848.0;
const LIST_TOP: f32 = 248.0;
const LIST_BOTTOM: f32 = 978.0;
const ROW_H: f32 = 62.0;
const LABEL_H: f32 = 44.0;
const SECTION_GAP: f32 = 22.0;

impl Canvas {
    /// `text` with `space` more between its letters, from `x`; its width.
    fn spaced(&mut self, x: f32, mid: f32, text: &str, font: Font, rgb: Rgb, space: f32) -> f32 {
        let mut at = x;
        for ch in text.chars() {
            let s = ch.to_string();
            self.text(at, mid, &s, font, rgb);
            at += self.width(&s, font) + space;
        }
        at - x - space
    }

    fn spaced_width(&mut self, text: &str, font: Font, space: f32) -> f32 {
        let n = text.chars().count() as f32;
        text.chars().map(|ch| self.width(&ch.to_string(), font)).sum::<f32>() + space * (n - 1.0).max(0.0)
    }

    /// A box with rounded corners, filled.
    fn rounded(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), r: f32, rgb: Rgb, a: f32, solid: bool) {
        let (cx, cy, hx, hy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
        self.shape((x0, y0, x1, y1), rgb, a, solid, |px, py| {
            let qx = (px - cx).abs() - (hx - r);
            let qy = (py - cy).abs() - (hy - r);
            (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
        });
    }

    /// A rounded box's edge, `t` thick.
    fn rounded_edge(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), r: f32, t: f32, rgb: Rgb, a: f32) {
        let (cx, cy, hx, hy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
        self.shape((x0, y0, x1, y1), rgb, a, true, |px, py| {
            let qx = (px - cx).abs() - (hx - r);
            let qy = (py - cy).abs() - (hy - r);
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
            (d + t / 2.0).abs() - t / 2.0
        });
    }
}

/// The name on a key's cap: the keyboard's key, or the pad's button.
fn cap_name(key: char, pad: bool) -> &'static str {
    match (key, pad) {
        ('T', false) => "Q / E",
        ('T', true) => "LB / RB",
        ('S', true) => "START",
        ('A', true) => "A",
        ('B', true) => "B",
        ('X', true) => "X",
        ('Y', true) => "Y",
        ('A', false) => "ENTER",
        ('X', false) => "DEL",
        ('S', false) => "SPACE",
        ('Y', false) => "F",
        _ => "ESC",
    }
}

/// A key's cap at the foot (or "LB / RB", a pad's button): a ghost box with its name; its width.
fn key_cap(c: &mut Canvas, geo: Geo, x: f32, mid: f32, key: char, pad: bool) -> f32 {
    let name = cap_name(key, pad);
    let f = (HEAD_FACE, geo.px(14.0), 700);
    let tw = c.width(name, f);
    let (bw, bh) = ((tw + geo.s(18.0)).max(geo.s(30.0)), geo.s(26.0));
    c.rounded((x, mid - bh / 2.0, x + bw, mid + bh / 2.0), geo.s(4.0), WHITE, 0.06, true);
    c.rounded_edge((x, mid - bh / 2.0, x + bw, mid + bh / 2.0), geo.s(4.0), geo.s(1.0).max(1.0), WHITE, 0.28);
    c.text(x + (bw - tw) / 2.0, mid, name, f, IVORY);
    bw
}

/// The picture of `v` for an output `w` x `h`; its places are kept for the mouse ([`hit_at`]).
fn paint(v: &View, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    let (w, h, px, places) = painted(v, w, h)?;
    *HITS.lock().unwrap_or_else(|e| e.into_inner()) = places;
    *SHOWN_AT.lock().unwrap_or_else(|e| e.into_inner()) = shown_at(w, h);
    Some((w, h, px))
}

/// Where the menu's picture shows in the window, as shares of it (x0, y0, x1, y1): between the
/// bars on a monitor of another shape than the output (a 3440x1440 one for 2560x1440).
static SHOWN_AT: std::sync::Mutex<[f32; 4]> = std::sync::Mutex::new([0.0, 0.0, 1.0, 1.0]);

#[cfg(windows)]
fn shown_at(w: u32, h: u32) -> [f32; 4] {
    larp_gpu::overlay::shown_share(w, h)
}

#[cfg(not(windows))]
fn shown_at(_w: u32, _h: u32) -> [f32; 4] {
    [0.0, 0.0, 1.0, 1.0]
}

/// A place in the window (shares of it) as a place in the menu's picture, which shows at `at`.
fn in_picture((fx, fy): (f32, f32), at: [f32; 4]) -> (f32, f32) {
    let (w, h) = ((at[2] - at[0]).max(1e-6), (at[3] - at[1]).max(1e-6));
    ((fx - at[0]) / w, (fy - at[1]) / h)
}

/// The mouse's place in the window made a place in the menu's picture, as last painted.
pub(crate) fn into_picture(m: Mouse) -> Mouse {
    let at = *SHOWN_AT.lock().unwrap_or_else(|e| e.into_inner());
    match m {
        Mouse::Move(x, y) => {
            let (x, y) = in_picture((x, y), at);
            Mouse::Move(x, y)
        }
        Mouse::Click(x, y) => {
            let (x, y) = in_picture((x, y), at);
            Mouse::Click(x, y)
        }
        wheel @ Mouse::Wheel(_) => wheel,
    }
}

#[cfg(test)]
#[test]
fn a_click_on_an_ultrawide_monitor_is_read_inside_the_bars() {
    // 2560x1440 shown on 3440x1440: 440 pixels of bar at each side.
    let at = [440.0 / 3440.0, 0.0, 3000.0 / 3440.0, 1.0];
    // The window's middle is the picture's middle; the picture's left edge is 440 pixels in.
    assert_eq!(in_picture((0.5, 0.5), at), (0.5, 0.5));
    let (x, _) = in_picture((440.0 / 3440.0, 0.0), at);
    assert!(x.abs() < 1e-6);
    // The user's click at 0.245 of the window (on GRAPHICS as shown) is at 0.157 of the picture,
    // where the first tab is (0.152 to 0.205), not the second.
    let (x, _) = in_picture((0.245, 0.06), at);
    assert!((0.152..0.205).contains(&x), "{x}");
    // A monitor of the output's shape: as it is.
    assert_eq!(in_picture((0.3, 0.7), [0.0, 0.0, 1.0, 1.0]), (0.3, 0.7));
}

/// What is at (`fx`, `fy`) among `places`: the smallest place there.
fn hit_in(places: &[([f32; 4], Hit)], fx: f32, fy: f32) -> Option<Hit> {
    places
        .iter()
        .filter(|(r, _)| fx >= r[0] && fx < r[2] && fy >= r[1] && fy < r[3])
        .min_by(|a, b| {
            let area = |r: &[f32; 4]| (r[2] - r[0]) * (r[3] - r[1]);
            area(&a.0).total_cmp(&area(&b.0))
        })
        .map(|(_, h)| *h)
}

/// The picture of `v` for an output `w` x `h`, and its places as shares of it.
#[allow(clippy::type_complexity)]
fn painted(v: &View, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>, Vec<([f32; 4], Hit)>)> {
    if w < 64 || h < 36 {
        return None;
    }
    let mut c = Canvas::new(w, h, v.chinese)?;
    let k = (w as f32 / 1920.0).min(h as f32 / 1080.0);
    let geo = Geo { k, ox: (w as f32 - 1920.0 * k) / 2.0, oy: (h as f32 - 1080.0 * k) / 2.0, text: v.text };
    let mut places = Places { w: w as f32, h: h as f32, list: Vec::new() };
    let hair = geo.s(1.0).max(1.0);

    // The ground: the launcher's near-black, flat, see-through as chosen.
    {
        let alpha = (255.0 * (1.0 - f32::from(v.see) / 100.0)).round() as u8;
        let px = c.px();
        for p in px.chunks_exact_mut(4) {
            p.copy_from_slice(&[GROUND.2, GROUND.1, GROUND.0, alpha]);
        }
    }

    // The top bar, as the launcher's: the wordmark, the tabs (the one shown white with a pink
    // line under it), and the maker at the right.
    let bar_mid = geo.y(66.0);
    let mark = (TITLE_FACE, geo.px(25.0), 800);
    let mut x = geo.x(MARGIN_X);
    x += c.spaced(x, bar_mid, "VALHALLA", mark, WHITE, geo.s(4.0)) + geo.s(56.0);
    let tab_font = (TITLE_FACE, geo.px(15.5), 600);
    let tab_space = geo.s(1.2);
    let names: Vec<String> = v.tabs.iter().map(|n| upper(n, v.chinese)).collect();
    let room_end = geo.x(1700.0);
    // The bar slides so the tab shown is in sight.
    let widths: Vec<f32> = names.iter().map(|n| c.spaced_width(n, tab_font, tab_space)).collect();
    let gap = geo.s(34.0);
    let mut shift = 0.0;
    {
        let end_of_shown: f32 = widths[..=v.tab.min(widths.len() - 1)].iter().map(|w| w + gap).sum::<f32>();
        if x + end_of_shown > room_end {
            shift = x + end_of_shown - room_end;
        }
    }
    let mut tx = x - shift;
    for (i, name) in names.iter().enumerate() {
        let wd = widths[i];
        if tx >= x - geo.s(2.0) && tx + wd <= room_end + geo.s(2.0) {
            let active = i == v.tab;
            c.spaced(tx, bar_mid, name, tab_font, if active { WHITE } else { SOFT }, tab_space);
            if active {
                c.rect(tx, bar_mid + geo.s(17.0), tx + wd, bar_mid + geo.s(19.0), PINK, 1.0, true);
            }
            places.add((tx - gap / 2.0, bar_mid - geo.s(24.0), tx + wd + gap / 2.0, bar_mid + geo.s(24.0)), Hit::Tab(i));
        }
        tx += wd + gap;
    }
    let by = (BODY_FACE, geo.px(14.0), 400);
    let bw = c.width("by Slaktarn", by);
    c.text(geo.x(1848.0) - bw, bar_mid, "by Slaktarn", by, SOFT);

    // The page's heading: what it is in small letters, the tab's name large.
    c.spaced(geo.x(MARGIN_X), geo.y(150.0), &upper(&v.title, v.chinese), (HEAD_FACE, geo.px(13.0), 700), FAINT, geo.s(2.4));
    let tab_name = v.tabs.get(v.tab).cloned().unwrap_or_default();
    c.text(geo.x(MARGIN_X), geo.y(192.0), &tab_name, (TITLE_FACE, geo.px(36.0), 700), WHITE);

    // The list: sections of rows in panels, as the launcher's groups; it scrolls to keep the row
    // picked in sight.
    let label_font = (BODY_FACE, geo.px(17.5), 500);
    let group_font = (HEAD_FACE, geo.px(12.5), 700);
    let value_font = (BODY_FACE, geo.px(15.5), 500);
    let mut ys: Vec<(f32, f32)> = Vec::with_capacity(v.lines.len());
    let mut y = LIST_TOP;
    for (i, l) in v.lines.iter().enumerate() {
        match l {
            Line::Heading(_) => {
                if i > 0 {
                    y += SECTION_GAP;
                }
                ys.push((y, y + LABEL_H));
                y += LABEL_H;
            }
            Line::Row { .. } => {
                ys.push((y, y + ROW_H));
                y += ROW_H;
            }
        }
    }
    let content_end = y;
    let mut scroll: f32 = 0.0;
    if let Some(&(_, end)) = ys.get(v.picked) {
        let at = v.picked;
        let first = if at > 0 && matches!(v.lines[at - 1], Line::Heading(_)) { at - 1 } else { at };
        if end > LIST_BOTTOM {
            scroll = end - LIST_BOTTOM;
        }
        if ys[first].0 - scroll < LIST_TOP {
            scroll = ys[first].0 - LIST_TOP;
        }
    }
    scroll = scroll.clamp(0.0, (content_end - LIST_BOTTOM).max(0.0));
    let visible = |y0: f32, y1: f32| y0 - scroll >= LIST_TOP - 0.5 && y1 - scroll <= LIST_BOTTOM + 0.5;
    // The panels first: each section's rows (as much of them as shows).
    let mut i = 0;
    while i < v.lines.len() {
        if matches!(v.lines[i], Line::Heading(_)) {
            i += 1;
            continue;
        }
        let first = i;
        while i < v.lines.len() && matches!(v.lines[i], Line::Row { .. }) {
            i += 1;
        }
        let (top, bot) = (ys[first].0 - scroll, ys[i - 1].1 - scroll);
        let (top, bot) = (top.max(LIST_TOP), bot.min(LIST_BOTTOM));
        if bot > top {
            let b = (geo.x(MARGIN_X), geo.y(top), geo.x(LIST_X1), geo.y(bot));
            c.rounded(b, geo.s(8.0), PANEL, 0.92, true);
            c.rounded_edge(b, geo.s(8.0), hair, WHITE, 0.07);
        }
    }
    let (rx0, rx1) = (MARGIN_X, LIST_X1);
    let mut item = 0usize;
    for (i, (l, &(y0, y1))) in v.lines.iter().zip(&ys).enumerate() {
        let this_item = item;
        if matches!(l, Line::Row { .. }) {
            item += 1;
        }
        if !visible(y0, y1) {
            continue;
        }
        let (y0, y1) = (y0 - scroll, y1 - scroll);
        let mid = geo.y((y0 + y1) / 2.0);
        match l {
            Line::Heading(title) => {
                c.spaced(geo.x(rx0 + 4.0), geo.y(y1 - 14.0), &upper(title, v.chinese), group_font, FAINT, geo.s(2.2));
            }
            Line::Row { label, value, values, control, dim, pending } => {
                let picked = i == v.picked;
                let first_row = i == 0 || matches!(v.lines[i - 1], Line::Heading(_));
                if !first_row {
                    c.rect(geo.x(rx0 + 22.0), geo.y(y0), geo.x(rx1 - 22.0), geo.y(y0) + hair, WHITE, 0.06, false);
                }
                if picked {
                    c.rect(geo.x(rx0 + 1.0), geo.y(y0 + 1.0), geo.x(rx1 - 1.0), geo.y(y1 - 1.0), PINK, 0.13, false);
                    c.rect(geo.x(rx0 + 1.0), geo.y(y0 + 10.0), geo.x(rx0 + 4.0), geo.y(y1 - 10.0), PINK, 1.0, true);
                }
                places.add((geo.x(rx0), geo.y(y0), geo.x(rx1), geo.y(y1)), Hit::Row(this_item));
                if *pending {
                    c.disc(geo.x(rx0 + 13.0), mid, geo.s(3.5), PINK);
                }
                let ink = if *dim { FAINT } else { WHITE };
                let label = c.fitted(label, label_font, geo.s(470.0));
                c.text(geo.x(rx0 + 26.0), mid, &label, label_font, ink);
                // The control at the right: a switch, or a box with the value and both arrows.
                let right = geo.x(rx1 - 24.0);
                match *control {
                    Control::Switch(on) => {
                        let (wd, ht) = (geo.s(46.0), geo.s(24.0));
                        let sx = right - wd;
                        let track = if on { PINK } else { (0x3A, 0x3C, 0x45) };
                        c.capsule(sx, mid - ht / 2.0, wd, ht, track);
                        let r = ht / 2.0 - geo.s(3.0);
                        c.disc(if on { sx + wd - ht / 2.0 } else { sx + ht / 2.0 }, mid, r, if *dim { SOFT } else { WHITE });
                        places.add((sx - geo.s(12.0), mid - geo.s(22.0), right + geo.s(12.0), mid + geo.s(22.0)), Hit::Switch(this_item, on));
                    }
                    Control::Choice => {
                        let (bw, bh) = (geo.s(300.0), geo.s(38.0));
                        let b = (right - bw, mid - bh / 2.0, right, mid + bh / 2.0);
                        c.rounded(b, geo.s(5.0), WHITE, 0.055, true);
                        c.rounded_edge(b, geo.s(5.0), hair, if picked { PINK } else { WHITE }, if picked { 0.75 } else { 0.14 });
                        let arrows = values.len() > 1;
                        let pad = geo.s(if arrows { 40.0 } else { 16.0 });
                        let shown = c.fitted(value, value_font, bw - 2.0 * pad);
                        let vw = c.width(&shown, value_font);
                        c.text(right - bw / 2.0 - vw / 2.0, mid, &shown, value_font, ink);
                        if arrows {
                            let chev = geo.s(12.0);
                            let tone = if picked { WHITE } else { SOFT };
                            c.chevron(right - bw + geo.s(18.0), mid, chev, false, tone);
                            c.chevron(right - geo.s(18.0), mid, chev, true, tone);
                            places.add((right - bw, b.1, right - bw + geo.s(40.0), b.3), Hit::Back(this_item));
                            places.add((right - geo.s(40.0), b.1, right, b.3), Hit::On(this_item));
                        }
                        places.add((right - bw + geo.s(40.0), b.1, right - geo.s(40.0), b.3), Hit::Open(this_item));
                    }
                    Control::Locked => {
                        let (bw, bh) = (geo.s(300.0), geo.s(38.0));
                        let b = (right - bw, mid - bh / 2.0, right, mid + bh / 2.0);
                        c.rounded_edge(b, geo.s(5.0), hair, if picked { PINK } else { WHITE }, if picked { 0.55 } else { 0.10 });
                        let tag_font = (HEAD_FACE, geo.px(11.0), 700);
                        let tag_w = c.spaced_width(&v.words.launcher, tag_font, geo.s(1.6));
                        let shown = c.fitted(value, value_font, bw - geo.s(32.0));
                        let vw = c.width(&shown, value_font);
                        c.text(right - bw / 2.0 - vw / 2.0, mid, &shown, value_font, SOFT);
                        c.spaced(right - bw - geo.s(14.0) - tag_w, mid, &v.words.launcher, tag_font, FAINT, geo.s(1.6));
                        places.add((right - bw, b.1, right, b.3), Hit::Open(this_item));
                    }
                }
            }
        }
    }
    // More above or below: a thin bar at the list's right, as long as the part shown.
    let total = content_end - LIST_TOP;
    if total > LIST_BOTTOM - LIST_TOP + 0.5 {
        let shown = (LIST_BOTTOM - LIST_TOP) / total;
        let t0 = LIST_TOP + (LIST_BOTTOM - LIST_TOP) * (scroll / total);
        let t1 = (t0 + (LIST_BOTTOM - LIST_TOP) * shown).min(LIST_BOTTOM);
        c.rounded((geo.x(LIST_X1 + 12.0), geo.y(t0), geo.x(LIST_X1 + 16.0), geo.y(t1)), geo.s(2.0), WHITE, 0.25, true);
    }

    // The help, in a panel of its own at the right: what the row picked does, its values (which
    // can be clicked), and what changing it does.
    let help_font = (BODY_FACE, geo.px(15.5), 400);
    let (hx0, hx1) = (HELP_X0, HELP_X1);
    let pad = 32.0;
    let mut hy = LIST_TOP + pad + 18.0;
    let mut texts: Vec<(f32, f32)> = Vec::new(); // (where, height) of what is drawn, for the panel's foot
    let help_title = c.fitted(&v.help_title, (TITLE_FACE, geo.px(21.0), 700), geo.s(hx1 - hx0 - 2.0 * pad));
    // The panel is drawn first, as high as its content, then the content on it.
    let wrapped = c.wrap(&v.help_text, help_font, geo.s(hx1 - hx0 - 2.0 * pad));
    let mut height = pad + 18.0 + 40.0 + wrapped.len() as f32 * 27.0;
    if v.options.len() > 1 {
        height += 34.0 + 30.0 + v.options.len().min(12) as f32 * 44.0;
    }
    let notes: Vec<(String, Rgb, Font)> = v
        .notes
        .iter()
        .flat_map(|n| {
            let (warn, plain) = n.split_once('\t').unwrap_or((n.as_str(), ""));
            [(warn.to_owned(), PINK, (BODY_FACE, geo.px(14.5), 500)), (plain.to_owned(), SOFT, help_font)]
        })
        .filter(|(t, _, _)| !t.is_empty())
        .collect();
    let mut note_lines = Vec::new();
    for (t, rgb, f) in &notes {
        for l in c.wrap(t, *f, geo.s(hx1 - hx0 - 2.0 * pad)) {
            note_lines.push((l, *rgb, *f));
        }
    }
    if !note_lines.is_empty() {
        height += 22.0 + note_lines.len() as f32 * 25.0;
    }
    height += pad;
    let panel_bot = (LIST_TOP + height).min(LIST_BOTTOM);
    let hb = (geo.x(hx0), geo.y(LIST_TOP), geo.x(hx1), geo.y(panel_bot));
    c.rounded(hb, geo.s(8.0), PANEL, 0.92, true);
    c.rounded_edge(hb, geo.s(8.0), hair, WHITE, 0.07);
    c.text(geo.x(hx0 + pad), geo.y(hy), &help_title, (TITLE_FACE, geo.px(21.0), 700), WHITE);
    hy += 40.0;
    for l in &wrapped {
        c.text(geo.x(hx0 + pad), geo.y(hy), l, help_font, SOFT);
        hy += 27.0;
    }
    texts.push((hy, 0.0));
    if v.options.len() > 1 {
        hy += 34.0;
        c.spaced(geo.x(hx0 + pad), geo.y(hy), &upper(&v.words.options, v.chinese), group_font, FAINT, geo.s(2.2));
        hy += 30.0;
        for (n, (o, current)) in v.options.iter().enumerate().take(12) {
            let (o0, o1) = (hy - 20.0, hy + 20.0);
            let chosen = v.choosing == Some(n);
            if chosen {
                c.rounded((geo.x(hx0 + pad - 10.0), geo.y(o0), geo.x(hx1 - pad + 10.0), geo.y(o1)), geo.s(5.0), PINK, 0.16, false);
            }
            if *current {
                c.disc(geo.x(hx0 + pad + 4.0), geo.y(hy), geo.s(4.0), PINK);
            }
            let f = (BODY_FACE, geo.px(15.5), if *current { 600 } else { 400 });
            c.text(geo.x(hx0 + pad + 22.0), geo.y(hy), o, f, if *current || chosen { WHITE } else { SOFT });
            places.add((geo.x(hx0 + pad - 10.0), geo.y(o0), geo.x(hx1 - pad + 10.0), geo.y(o1)), Hit::Option(n));
            hy += 44.0;
        }
    }
    if !note_lines.is_empty() {
        hy += 22.0;
        for (l, rgb, f) in &note_lines {
            if hy > LIST_BOTTOM - 20.0 {
                break;
            }
            c.text(geo.x(hx0 + pad), geo.y(hy), l, *f, *rgb);
            hy += 25.0;
        }
    }

    // The foot: a note at the left, the keys at the right (each can be clicked).
    let foot_mid = geo.y(1030.0);
    let word_font = (BODY_FACE, geo.px(14.5), 500);
    let mut right = geo.x(1848.0);
    for (word, key) in v.words.buttons.iter().rev() {
        let ww = c.width(word, word_font);
        let x0 = right - ww;
        let lit = *key == 'S' && v.dirty;
        if lit {
            // A pink pill behind the key and its word: there is something to apply.
            let probe = key_cap_width(&mut c, geo, *key, v.pad);
            let pill = (x0 - geo.s(10.0) - probe - geo.s(10.0), foot_mid - geo.s(20.0), right + geo.s(12.0), foot_mid + geo.s(20.0));
            c.rounded(pill, geo.s(6.0), PINK, 0.22, true);
            c.rounded_edge(pill, geo.s(6.0), hair, PINK, 0.85);
        }
        c.text(x0, foot_mid, word, word_font, if lit { WHITE } else { SOFT });
        // The cap before the word.
        let cap_w = {
            let probe = key_cap_width(&mut c, geo, *key, v.pad);
            let cx = x0 - geo.s(10.0) - probe;
            key_cap(&mut c, geo, cx, foot_mid, *key, v.pad)
        };
        let start = x0 - geo.s(10.0) - cap_w;
        places.add((start - geo.s(6.0), foot_mid - geo.s(18.0), right + geo.s(6.0), foot_mid + geo.s(18.0)), Hit::Button(*key));
        right = start - geo.s(if *key == 'S' { 40.0 } else { 30.0 });
    }
    if let Some(note) = &v.foot_note {
        let f = (BODY_FACE, geo.px(15.0), 500);
        let note = c.fitted(note, f, (right - geo.x(MARGIN_X) - geo.s(20.0)).max(geo.s(200.0)));
        c.text(geo.x(MARGIN_X), foot_mid, &note, f, PINK);
    }

    // A question in the middle, over a darker ground: resetting the tab, or applying the changes
    // before the menu closes. Its buttons from the right: the first one pink, the others ghosts,
    // the one picked by the keys ringed.
    let question: Option<(&str, &str, Vec<(&str, Hit)>, Option<usize>)> = if v.ask_reset {
        Some((&v.words.reset_title, &v.words.reset_text, vec![(v.words.yes.as_str(), Hit::Yes), (v.words.no.as_str(), Hit::No)], None))
    } else {
        v.ask_leave.map(|b| {
            let [apply, discard, cancel] = &v.words.leave;
            (v.words.leave_title.as_str(), v.words.leave_text.as_str(), vec![(apply.as_str(), Hit::Apply), (discard.as_str(), Hit::Discard), (cancel.as_str(), Hit::No)], Some(b))
        })
    };
    if let Some((title, text, buttons, focus)) = question {
        places.list.clear();
        c.rect(0.0, 0.0, w as f32, h as f32, GROUND, 0.72, true);
        let (dx0, dy0, dx1, dy1) = (640.0, 370.0, 1280.0, 690.0);
        let db = (geo.x(dx0), geo.y(dy0), geo.x(dx1), geo.y(dy1));
        c.rounded(db, geo.s(10.0), PANEL, 1.0, true);
        c.rounded_edge(db, geo.s(10.0), hair, WHITE, 0.10);
        c.rect(geo.x(dx0 + 40.0), geo.y(dy0 + 28.0), geo.x(dx0 + 72.0), geo.y(dy0 + 31.0), PINK, 1.0, true);
        let mut yy = dy0 + 70.0;
        for l in c.wrap(title, (TITLE_FACE, geo.px(26.0), 700), geo.s(dx1 - dx0 - 80.0)) {
            c.text(geo.x(dx0 + 40.0), geo.y(yy), &l, (TITLE_FACE, geo.px(26.0), 700), WHITE);
            yy += 38.0;
        }
        yy += 8.0;
        for l in c.wrap(text, help_font, geo.s(dx1 - dx0 - 80.0)) {
            c.text(geo.x(dx0 + 40.0), geo.y(yy), &l, help_font, SOFT);
            yy += 27.0;
        }
        let (bh, by) = (44.0, dy1 - 40.0 - 44.0);
        let bf = (BODY_FACE, geo.px(15.5), 600);
        // Laid out from the right in reverse, so the first button sits at the right.
        let widths: Vec<f32> = buttons.iter().map(|(word, _)| (c.width(word, bf) / geo.k + 48.0).max(120.0)).collect();
        let mut bx1 = dx1 - 40.0;
        for (n, ((word, hit), bw)) in buttons.iter().zip(&widths).enumerate() {
            let b = (geo.x(bx1 - bw), geo.y(by), geo.x(bx1), geo.y(by + bh));
            if n == 0 {
                c.rounded(b, geo.s(5.0), PINK, 1.0, true);
            } else {
                c.rounded(b, geo.s(5.0), WHITE, 0.06, true);
                c.rounded_edge(b, geo.s(5.0), hair, WHITE, 0.25);
            }
            if focus == Some(n) {
                let ring = (b.0 - geo.s(4.0), b.1 - geo.s(4.0), b.2 + geo.s(4.0), b.3 + geo.s(4.0));
                c.rounded_edge(ring, geo.s(8.0), geo.s(2.0).max(1.0), WHITE, 0.85);
            }
            let tw = c.width(word, bf);
            c.text(geo.x(bx1 - bw / 2.0) - tw / 2.0, geo.y(by + bh / 2.0), word, bf, WHITE);
            places.add(b, *hit);
            bx1 -= bw + 14.0;
        }
    }
    Some((w, h, c.finish(), places.list))
}

/// The mouse over the menu: where (shares of the output's width and height) or how far the wheel
/// turned (notches, up positive).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mouse {
    Move(f32, f32),
    Click(f32, f32),
    Wheel(i32),
}

/// The tab's row `i` picked; whether it changed.
fn pick_row(s: &mut State, i: usize) -> bool {
    let tabs = tabs(s);
    let n = tabs.len();
    s.menu.look.row.resize(n, 0);
    let tab = s.menu.look.tab.min(n - 1);
    let rows_n = rows(&tabs[tab]).len();
    if i >= rows_n || s.menu.look.row[tab] == i {
        return false;
    }
    s.menu.look.row[tab] = i;
    true
}

/// What the mouse does, as the keys would: hovering picks a row; a click on a tab shows it, on a
/// row picks it, on a value's arrow or a switch changes it, on a value opens its list, on one of the
/// help's values takes it, on a key at the foot does what the key does; the wheel moves the row
/// picked (or the value, while one is chosen). Whether the picture is to be made again.
pub(super) fn mouse(s: &mut State, m: Mouse) -> bool {
    match m {
        Mouse::Wheel(0) => false,
        Mouse::Wheel(n) => {
            let act = if n > 0 { UP } else { DOWN };
            for _ in 0..n.unsigned_abs().min(5) {
                act_on(s, act);
            }
            true
        }
        Mouse::Move(fx, fy) => match hit_at(fx, fy) {
            // Over the leave question's buttons: the one under the mouse is the one picked.
            Some(hit @ (Hit::Apply | Hit::Discard | Hit::No)) if s.menu.look.ask_leave.is_some() => {
                let b = match hit {
                    Hit::Apply => 0,
                    Hit::Discard => 1,
                    _ => 2,
                };
                let moved = s.menu.look.ask_leave != Some(b);
                s.menu.look.ask_leave = Some(b);
                moved
            }
            Some(Hit::Row(i) | Hit::Back(i) | Hit::On(i) | Hit::Open(i) | Hit::Switch(i, _))
                if s.menu.look.choosing.is_none() && !s.menu.look.ask_reset && s.menu.look.ask_leave.is_none() =>
            {
                pick_row(s, i)
            }
            _ => false,
        },
        Mouse::Click(fx, fy) => {
            let Some(hit) = hit_at(fx, fy) else { return false };
            match hit {
                Hit::Tab(i) => {
                    s.menu.look.tab = i;
                    s.menu.look.choosing = None;
                }
                Hit::Row(i) => {
                    s.menu.look.choosing = None;
                    pick_row(s, i);
                }
                Hit::Back(i) | Hit::On(i) | Hit::Switch(i, _) | Hit::Open(i) => {
                    s.menu.look.choosing = None;
                    pick_row(s, i);
                    act_on(s, match hit {
                        Hit::Back(_) | Hit::Switch(_, true) => LEFT,
                        Hit::Open(_) => CONFIRM,
                        _ => RIGHT,
                    });
                }
                Hit::Option(k) => {
                    if s.menu.look.choosing.is_some() {
                        s.menu.look.choosing = Some(k);
                        act_on(s, CONFIRM);
                    } else {
                        let tabs = tabs(s);
                        let tab = s.menu.look.tab.min(tabs.len() - 1);
                        let list = rows(&tabs[tab]);
                        let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
                        if let Some(&item) = list.get(at) {
                            set_to(s, item, k);
                        }
                    }
                }
                Hit::Button('B') | Hit::No => {
                    act_on(s, BACK);
                    if !menu::is_open() {
                        return false;
                    }
                }
                Hit::Apply => answer_leave(s, 0),
                Hit::Discard => answer_leave(s, 1),
                Hit::Button('S') => act_on(s, menu::APPLY),
                Hit::Button('A') | Hit::Yes => act_on(s, CONFIRM),
                Hit::Button('X') => act_on(s, RESET),
                Hit::Button('Y') => act_on(s, RESET_ALL),
                Hit::Button(_) => act_on(s, NEXT_PAGE),
            }
            true
        }
    }
}

/// A key cap's width, as [`key_cap`] draws it.
fn key_cap_width(c: &mut Canvas, geo: Geo, key: char, pad: bool) -> f32 {
    let name = cap_name(key, pad);
    let tw = c.width(name, (HEAD_FACE, geo.px(14.0), 700));
    (tw + geo.s(18.0)).max(geo.s(30.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state as the game has it: the settings files copied from `LARP_MENU_FILES` (a folder with
    /// `settings.ini` and `menu_style.ini`) into a scratch folder, and the options the launcher
    /// sets (its `LARP_*` variables in this test's environment) fixed.
    fn real_state(dir: &std::path::Path) -> State {
        std::fs::create_dir_all(dir).expect("a scratch folder");
        if let Some(from) = std::env::var_os("LARP_MENU_FILES") {
            for name in ["settings.ini", "menu_style.ini"] {
                let _ = std::fs::copy(std::path::Path::new(&from).join(name), dir.join(name));
            }
        }
        let path = dir.join("settings.ini");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|_| super::super::file::default_text());
        let file = super::super::file::File::parse(&text);
        let mut opts: Vec<super::super::Opt> = larp_game::settings::SETTINGS
            .iter()
            .map(|def| super::super::Opt { def, wanted: None, running: None, queued: None, title: None, env: None })
            .collect();
        for o in &mut opts {
            if let Some(e) = file.entries().find(|e| e.key == o.def.key)
                && let Some(pick) = super::super::parse(o.def, e.value)
            {
                o.wanted = pick;
                o.running = pick;
            }
            o.env = super::super::env(o.def);
        }
        State { path, file, opts, menu: Default::default(), manager: None, live: false, applied: false }
    }

    /// What Apply and Discard do, as most games have them: leaving with a change asks first,
    /// Discard puts the option and its file line back, Apply keeps it, and nothing asks when
    /// nothing changed.
    #[test]
    fn leaving_with_changes_asks_and_discard_puts_back_what_was_there() {
        let dir = std::env::temp_dir().join(format!("larp-apply-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = real_state(&dir);
        let gamma = s.opts.iter().position(|o| o.def.key == "gamma").expect("gamma");
        // Opened: nothing changed, so Esc leaves at once.
        s.menu.look.kept = Some(kept_now(&s));
        act_on(&mut s, BACK);
        assert!(s.menu.look.kept.is_none() && s.menu.look.ask_leave.is_none(), "left without a question");
        // Opened again and gamma changed: Esc asks, Discard puts it back.
        s.menu.look.kept = Some(kept_now(&s));
        menu::change(&mut s, gamma, Some(3));
        assert!(dirty(&s));
        act_on(&mut s, BACK);
        assert_eq!(s.menu.look.ask_leave, Some(0), "asked, Apply picked");
        act_on(&mut s, RIGHT);
        assert_eq!(s.menu.look.ask_leave, Some(1), "Discard picked");
        act_on(&mut s, CONFIRM);
        assert_eq!(s.opts[gamma].wanted, None, "gamma back to the game's own");
        assert!(s.menu.look.kept.is_none(), "the menu closed");
        // And in the file: gamma's line says default again.
        let after = std::fs::read_to_string(&s.path).unwrap_or_default();
        let gamma_line = after.lines().find(|l| l.trim_start().starts_with("gamma ")).unwrap_or("");
        assert!(gamma_line.contains("default"), "{gamma_line}");
        // Cancel stays in the menu with the change; Space applies it, and then Esc leaves at once.
        s.menu.look.kept = Some(kept_now(&s));
        menu::change(&mut s, gamma, Some(5));
        act_on(&mut s, BACK);
        act_on(&mut s, BACK);
        assert!(s.menu.look.ask_leave.is_none() && s.menu.look.kept.is_some(), "Cancel: still open");
        act_on(&mut s, menu::APPLY);
        assert!(!dirty(&s) && s.opts[gamma].wanted == Some(5), "applied and kept");
        act_on(&mut s, BACK);
        assert!(s.menu.look.kept.is_none(), "nothing left to apply: closed at once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The upscaler's and the frame generator's lists offer no NVIDIA DLSS and no DittoSR.
    #[test]
    fn the_lists_offer_amd_and_ours_only() {
        let dir = std::env::temp_dir().join(format!("larp-picks-{}", std::process::id()));
        let s = real_state(&dir);
        for key in ["upscaler", "frame_generator"] {
            let o = s.opts.iter().position(|o| o.def.key == key).expect(key);
            let shown: Vec<&str> = picks(&s, o).into_iter().flatten().map(|i| s.opts[o].def.choices[i].text).collect();
            assert!(shown.contains(&"fsr") && !shown.iter().any(|t| ["dlss", "dittosr", "ditto"].contains(t)), "{key}: {shown:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every preset plays from behind the character, whatever first-person view was.
    #[test]
    fn every_preset_turns_first_person_off() {
        let dir = std::env::temp_dir().join(format!("larp-preset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = real_state(&dir);
        let fp = s.opts.iter().position(|o| o.def.key == "first_person").expect("first_person");
        let on = s.opts[fp].def.choices.iter().position(|c| c.text == "on");
        for preset in 0..CUSTOM {
            menu::change(&mut s, fp, on);
            set_preset(&mut s, preset);
            assert_eq!(s.opts[fp].def.choices[s.opts[fp].wanted.expect("set")].text, "off", "{}", PRESETS[preset]);
            assert_eq!(preset_now(&s), preset);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `LARP_MENU_TABS=<folder> cargo test real_tabs -- --ignored` paints every tab of the real
    /// menu at 1920x1080 into `<folder>/tab<N>.rgba`, the row `LARP_MENU_ROW` (default 0) picked.
    #[test]
    #[ignore]
    fn real_tabs() {
        let Some(out) = std::env::var_os("LARP_MENU_TABS") else { return };
        let out = std::path::PathBuf::from(out);
        let mut s = real_state(&out.join("state"));
        let row: usize = std::env::var("LARP_MENU_ROW").ok().and_then(|r| r.parse().ok()).unwrap_or(0);
        let n = tabs(&s).len();
        s.menu.look.row = vec![row; n];
        for tab in 0..n {
            s.menu.look.tab = tab;
            let v = view(&s);
            let t0 = std::time::Instant::now();
            for _ in 0..3 {
                let _ = paint(&v, 2560, 1440);
            }
            eprintln!("tab {tab}: painted at 2560x1440 in {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0 / 3.0);
            let (w, h, px) = paint(&v, 1920, 1080).expect("a picture");
            assert_eq!((w, h), (1920, 1080));
            std::fs::write(out.join(format!("tab{tab}.rgba")), px.concat()).expect("written");
        }
    }

    /// A menu as it could stand, for looking at: `LARP_MENU_PICTURE=<file.rgba> <exe> render_menu
    /// --ignored` paints it at 1920x1080 into the file (RGBA, row by row).
    #[test]
    #[ignore]
    fn render_menu() {
        let row = |label: &str, value: &str, values: &[&str], control: Control, dim: bool| Line::Row {
            label: label.into(),
            value: value.into(),
            values: values.iter().map(|v| v.to_string()).collect(),
            control,
            dim,
            pending: false,
        };
        let v = View {
            chinese: false,
            title: "Settings".into(),
            tabs: ["Display", "Controls", "HUD", "Upscaling", "Frames"].map(String::from).to_vec(),
            tab: if std::env::var_os("LARP_MENU_PRESET").is_some() { 0 } else { 1 },
            lines: vec![
                Line::Heading("GRAPHICS".into()),
                row("Graphics preset", "Default", &PRESETS, Control::Choice, false),
                Line::Heading("MOUSE".into()),
                row("Look sensitivity", "1.0x", &["0.5x", "1.0x", "1.5x"], Control::Choice, false),
                row("Invert look Y", "Off", &["Off", "On"], Control::Switch(false), false),
                row("Invert wheel", "On", &["Off", "On"], Control::Switch(true), false),
                Line::Heading("CAMERA".into()),
                row("First person", "Off", &["Off", "On"], Control::Switch(false), false),
                row("Vehicle camera centring", "Auto", &["Off", "Auto", "On"], Control::Choice, false),
                Line::Heading("VEHICLE".into()),
                row("Keyboard driving", "Off", &["Off", "On"], Control::Switch(false), true),
            ],
            picked: 1,
            help_title: "Graphics preset".into(),
            help_text: "Sets the game's main quality options together: shadows, lighting, global illumination, mirrors, particles, reflections, skin, tessellation, textures, volumetrics and water. Default keeps the game's own values. Changing one of those options makes it Custom.".into(),
            options: PRESETS.iter().enumerate().map(|(i, p)| ((*p).to_owned(), i == 0)).collect(),
            choosing: Some(3),
            notes: vec!["Applies the next time the game starts (Restart game is in the System tab).".into()],
            foot_note: None,
            pad: false,
            ask_reset: false,
            ask_leave: std::env::var_os("LARP_MENU_LEAVE").map(|_| 0),
            dirty: true,
            see: 20,
            text: 1.0,
            words: Words {
                options: "Options".into(),
                buttons: [("RESET ALL".into(), 'Y'), ("DEFAULT".into(), 'X'), ("SWITCH TAB".into(), 'T'), ("SELECT".into(), 'A'), ("APPLY".into(), 'S'), ("BACK".into(), 'B')],
                reset_title: "Reset settings to default?".into(),
                reset_text: "The settings in this tab will be set back to their defaults.".into(),
                yes: "YES".into(),
                no: "NO".into(),
                leave_title: "Apply changes?".into(),
                leave_text: "You changed settings. Apply keeps them; Discard puts back what they were when you opened the menu.".into(),
                leave: ["APPLY".into(), "DISCARD".into(), "CANCEL".into()],
                launcher: "LAUNCHER".into(),
            },
        };
        let (w, h, px) = paint(&v, 1920, 1080).expect("GDI paints");
        assert_eq!((w, h), (1920, 1080));
        if let Some(path) = std::env::var_os("LARP_MENU_PICTURE") {
            let bytes: Vec<u8> = px.iter().flatten().copied().collect();
            std::fs::write(path, bytes).expect("written");
        }
    }

    #[test]
    fn the_mouse_finds_tabs_rows_arrows_switches_and_keys() {
        let (_, _, _, places) = painted(&sample(false), 1920, 1080).expect("painted");
        let at = |x: f32, y: f32| hit_in(&places, x / 1920.0, y / 1080.0);
        // The sample: a heading, then "one" (a choice) and "two" (a switch, on).
        let first = LIST_TOP + LABEL_H; // the first row's top
        assert_eq!(at(300.0, first + ROW_H / 2.0), Some(Hit::Row(0)));
        assert_eq!(at(LIST_X1 - 30.0, first + ROW_H / 2.0), Some(Hit::On(0)));
        assert_eq!(at(LIST_X1 - 24.0 - 290.0, first + ROW_H / 2.0), Some(Hit::Back(0)));
        assert_eq!(at(LIST_X1 - 24.0 - 150.0, first + ROW_H / 2.0), Some(Hit::Open(0)));
        assert_eq!(at(LIST_X1 - 40.0, first + ROW_H * 1.5), Some(Hit::Switch(1, true)));
        assert!(places.iter().any(|(_, h)| matches!(h, Hit::Tab(5))), "the tab shown can be clicked");
        assert!(places.iter().any(|(_, h)| *h == Hit::Button('B')), "the foot's Back");
        assert!(places.iter().any(|(_, h)| *h == Hit::Option(1)), "the help's values");
        assert_eq!(at(10.0, 1070.0), None, "nothing in the corner");
        // The reset question: only its two buttons.
        let (_, _, _, ask) = painted(&sample(true), 1920, 1080).expect("painted");
        assert!(ask.iter().all(|(_, h)| matches!(h, Hit::Yes | Hit::No)) && ask.len() == 2);
    }

    #[test]
    fn presets_are_the_options_levels_and_custom_when_they_differ() {
        assert_eq!(preset_of([0, 0, 0].into_iter()), 0, "all the title's own: Default");
        assert_eq!(preset_of([1, 1, 1].into_iter()), 1, "Low");
        assert_eq!(preset_of([2, 2, 2].into_iter()), 2, "Medium");
        assert_eq!(preset_of([1, 1, 2].into_iter()), CUSTOM, "one differs: Custom");
        assert_eq!(preset_of([0, 2].into_iter()), CUSTOM);
        // High and Ultra are no presets: every option at either is Custom.
        assert_eq!(preset_of([3, 3, 3].into_iter()), CUSTOM, "all at high");
        assert_eq!(preset_of([4, 4, 4].into_iter()), CUSTOM, "all at ultra");
        assert_eq!(PRESETS, ["Default", "Low", "Medium", "Custom"]);
        // Nor are they in the quality options' lists.
        for key in PRESET_KEYS {
            assert!(hidden_value(key, "high") && hidden_value(key, "ultra") && !hidden_value(key, "medium"), "{key}");
        }
        assert!(!hidden_value("gamma", "high"));
        // The layout shows the preset and no menu style any more.
        let all: Vec<&str> = LAYOUT.iter().flat_map(|(_, s)| s.iter().flat_map(|(_, k)| k.iter().copied())).collect();
        assert!(all.contains(&"*preset") && !all.contains(&"*style"));
        // None of the heavy ones a preset leaves alone.
        for heavy in ["bvh_quality", "rt_directional_shadows", "rt_local_shadows", "hair_gpu_memory_budget"] {
            assert!(!PRESET_KEYS.contains(&heavy), "{heavy}");
        }
    }

    #[test]
    fn nvidia_and_windows_only_options_are_left_out() {
        for key in ["nvapi_cvv", "reflex", "+mfg_unlocker", "+fg_backend", "antilag2", "+advisor", "+panel_color"] {
            assert!(hidden(key), "{key}");
        }
        for key in ["upscaler", "frame_generation", "+sensitivity", "*console", "+perf_overlay"] {
            assert!(!hidden(key), "{key}");
        }
        // Each hidden key is a real one (no stale names): an option, a start option or one of the
        // menu's own rows.
        for h in HIDDEN {
            let known = larp_game::settings::SETTINGS.iter().any(|d| d.key == *h)
                || super::super::extra::start(h).is_some()
                || ["heap", "style"].contains(h);
            assert!(known, "{h} is no option");
        }
        // NVIDIA's DLSS and DittoSR are not offered, and no NVIDIA row is in the layout.
        for (key, value) in HIDDEN_VALUES {
            let def = larp_game::settings::SETTINGS.iter().find(|d| d.key == *key).expect("an option");
            assert!(def.choices.iter().any(|c| c.text == *value), "{key}: {value}");
        }
        let all: Vec<&str> = LAYOUT.iter().flat_map(|(_, s)| s.iter().flat_map(|(_, k)| k.iter().copied())).collect();
        for shown in all.iter().filter(|k| !hidden(k)) {
            let about = larp_game::settings::SETTINGS.iter().find(|d| d.key == *shown).map(|d| d.about).unwrap_or("");
            assert!(!shown.contains("nvapi") && !shown.contains("nvidia") && !about.starts_with("NVIDIA"), "{shown}");
        }
    }

    #[test]
    fn untested_tabs() {
        assert_eq!(untested_tab("shadow_soft_shadows"), 1);
        assert_eq!(untested_tab("rt_local_shadows"), 1);
        assert_eq!(untested_tab("water_quality"), 3);
        assert_eq!(untested_tab("texture_distance_hd_models"), 2);
        assert_eq!(untested_tab("object_detail_distance"), 2);
        assert_eq!(untested_tab("lighting_quality"), 0);
    }

    #[test]
    fn the_display_tab_has_the_screen_effect_and_fov_rows_and_each_is_an_option() {
        let display = LAYOUT.iter().find(|(tab, _)| *tab == "look.tab.display").expect("display tab");
        let section = |title: &str| display.1.iter().find(|(t, _)| *t == title).map(|(_, keys)| *keys);
        assert_eq!(section("look.section.effects"), Some(&["vignette", "film_grain", "lens_flares"][..]));
        assert_eq!(
            section("look.section.fov"),
            Some(&["fov_third_on_foot", "fov_third_vehicle", "fov_first_on_foot", "fov_first_vehicle"][..])
        );
        // (HDR is Windows only: SlaktarnVI's menu has no row for it.)
        assert!(section("look.section.hdr").is_none());
        for key in ["vignette", "film_grain", "lens_flares", "fov_third_on_foot", "fov_first_vehicle", "motion_blur"] {
            assert!(larp_game::settings::SETTINGS.iter().any(|s| s.key == key), "{key} is no option");
            assert!(
                LAYOUT.iter().flat_map(|(_, sections)| sections.iter()).any(|(_, keys)| keys.contains(&key)),
                "{key} has no row"
            );
        }
    }

    #[test]
    fn the_display_tab_has_the_weather_fix_row_and_it_is_an_option() {
        let display = LAYOUT.iter().find(|(tab, _)| *tab == "look.tab.display").expect("display tab");
        let section = display.1.iter().find(|(title, _)| *title == "look.section.weather").map(|(_, keys)| *keys);
        assert_eq!(section, Some(&["weather_fix"][..]));
        assert!(larp_game::settings::SETTINGS.iter().any(|s| s.key == "weather_fix"), "weather_fix is no option");
        // Its strings are in the catalog (every locale has every English key: `larp_core::i18n`).
        for key in ["look.section.weather", "setting.weather_fix.label", "setting.weather_fix.about"] {
            assert_ne!(larp_core::i18n::text(key), key, "{key} has no text");
        }
    }

    #[test]
    fn controls_tab_includes_keyboard_driving_toggle() {
        let controls = LAYOUT
            .iter()
            .find(|(tab, _)| *tab == "look.tab.controls")
            .expect("controls tab");
        assert!(
            controls
                .1
                .iter()
                .any(|(_, items)| items.contains(&"*keyboard_driving"))
        );
    }

    fn row(label: &str, control: Control) -> Line {
        Line::Row {
            label: label.into(),
            value: "b".into(),
            values: vec!["a".into(), "b".into()],
            control,
            dim: false,
            pending: true,
        }
    }

    fn sample(ask_reset: bool) -> View {
        let lines = vec![Line::Heading("H".into()), row("one", Control::Choice), row("two", Control::Switch(true))];
        View {
            chinese: false,
            title: "LARP SETTINGS".into(),
            tabs: (0..7).map(|i| format!("TAB NUMBER {i}")).collect(),
            tab: 5,
            lines,
            picked: 1,
            help_title: "T".into(),
            help_text: "some help text that wraps".into(),
            options: vec![("a".into(), true), ("b".into(), false)],
            choosing: None,
            notes: vec!["note\tplain".into()],
            foot_note: Some("pending".into()),
            pad: false,
            ask_reset,
            ask_leave: None,
            dirty: true,
            see: 20,
            text: 1.0,
            words: Words {
                options: "Options".into(),
                buttons: [('Y', "RESET ALL"), ('X', "RESET"), ('T', "TAB"), ('A', "SELECT"), ('S', "APPLY"), ('B', "BACK")].map(|(k, w)| (w.to_owned(), k)),
                reset_title: "RESET?".into(),
                reset_text: "text".into(),
                yes: "YES".into(),
                no: "NO".into(),
                leave_title: "APPLY?".into(),
                leave_text: "text".into(),
                leave: ["APPLY".into(), "DISCARD".into(), "CANCEL".into()],
                launcher: "LAUNCHER".into(),
            },
        }
    }

    #[test]
    fn paints() {
        for ask in [false, true] {
            let (w, h, px) = paint(&sample(ask), 1280, 720).expect("painted");
            assert_eq!(px.len(), (w * h) as usize);
            assert!(px.iter().any(|p| p[3] == 255));
        }
        // The background is see-through.
        let (_, _, px) = paint(&sample(false), 1280, 720).unwrap();
        assert!(px.iter().any(|p| p[3] == 204));
    }

    /// A picture of the look in `LARP_MENU_SHOT` (a .ppm file), to compare with Darner's.
    #[test]
    #[ignore = "writes a picture; run with LARP_MENU_SHOT"]
    fn look_picture() {
        let Some(path) = std::env::var_os("LARP_MENU_SHOT") else { return };
        let (w, h, px) = paint(&sample(false), 1920, 1080).unwrap();
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        for p in px {
            ppm.extend_from_slice(&p[..3]);
        }
        std::fs::write(path, ppm).unwrap();
    }
}
