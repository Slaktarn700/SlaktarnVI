//! The title's output size and render scale (`VICTORY_OUTPUT`,
//! `VICTORY_RENDER_SCALE`, `VICTORY_FFX_SCALE`, `VICTORY_UPSCALER`; each off
//! without it): places
//! in the title's code changed at load, each compared byte for byte first
//! and left alone, said so, if it differs (another build of the title).
//!
//! What the title does (the title's executable 1.0.2.1, image offsets):
//!
//! - **Output size.** Its settings (`settings.xml` in its storage,
//!   `video/resolutionFullscreen`, 3840x2160 as a Series X wrote it; read
//!   into the live settings at +0x204/+0x208, the defaults' 1920x1080 at
//!   +0x5b37a20 overwritten) are applied by +0x22434a0: from +0x224352b it
//!   hands them to +0x2478130, the one writer of the screen size
//!   (+0xa9438cc/+0xa9438d0), and when the height changes calls +0xd8c3a0.
//!   The back buffers (+0x247ad10, by +0x501f4a0 and +0xcc2780) take that
//!   size through the copy +0x5eb24f0 makes (+0x75e6fe0). The display mode
//!   list it matches against is its own (+0x5a38910: 1280x720, 1664x936,
//!   1920x1080, 2560x1440, 3840x2160 at 60 Hz, table +0x615c0c0), not the
//!   DXGI output's, which is why `VICTORY_DISPLAY_MODE` changes nothing.
//!   Here that block becomes: write the size asked for into the settings
//!   (+0x204/+0x208), then the title's own else-path (screen size set,
//!   +0xd8c3a0 if the height changed). Everything that reads the settings
//!   after it (the device parameters +0x1e0fb30, the render size +0x7b4e10)
//!   sees the same size. The back buffers' pool (64 MB on Series X) is
//!   checked to be used up but for 2 MB (+0x247af25, an `int3`); for another
//!   size that check is jumped over.
//! - **Render scale.** The upscaler the title picks (+0x7e93f0: 6, its own,
//!   except on Series S with a flag, 7, AMD FidelityFX) gives the render
//!   size from the output size (+0x7e92f0 → the upscaler's +0x50 method):
//!   its own (+0x7e9440) multiplies by a scale at +0x90 of it, set to 2/3 at
//!   +0x28f1e78 (so 2560x1440 for 4K, 1280x720 for 1080p);
//!   `VICTORY_RENDER_SCALE` replaces that constant (Series X; run res-4 at
//!   1.0). FidelityFX's (+0x28ef680, Series S) multiplies by 1.0 on Series X,
//!   2/3 on Series S; `VICTORY_FFX_SCALE` points its two loads at a constant
//!   in its padding (as pull request #53 did). [`ffx_scale`] says which
//!   values it takes and what is used instead of the others.
//!
//!   Its method clamps nothing (the title's own, +0x7e9440, takes 0.2 to 1).
//!   At 0.5 on Series S with the console's DLL (run res-6, no host upscaler)
//!   the title divided by a jitter phase count of 0 (+0x28f03e8) 49 s in. The
//!   count, at +0x10c of the upscaler, is written by one query (0x10004) when
//!   the context is made (+0x28ef1d0); the title looks at neither the
//!   create's nor the query's code, so a create or a query that fails leaves
//!   the 0 it began with. The formula itself, 8 x (output / render)^2, gives 0
//!   only when the render is more than 2.8 times wider than the output. The
//!   host's module (`victory_hle`'s fidelityfx) now always writes 1 or more.
//! - **Upscaler.** `VICTORY_UPSCALER=<kind>` makes the picker return
//!   `kind` (pull request #53): 6 the title's own, 7 FidelityFX.

use crate::frame_rate::Patched;

/// Sizes the title has a display mode for (its own list, +0x615c0c0).
pub const MODES: [(u32, u32); 5] = [(1280, 720), (1664, 936), (1920, 1080), (2560, 1440), (3840, 2160)];

/// `VICTORY_OUTPUT=<w>x<h>`: one of [`MODES`]. `None` if unset or not one
/// (said why).
pub fn asked_output() -> Option<(u32, u32)> {
    let spec = std::env::var("VICTORY_OUTPUT").ok()?;
    let size = parse_output(&spec);
    if size.is_none() {
        eprintln!("VIctory: VICTORY_OUTPUT={spec}: expected one of the title's modes: 1920x1080, 2560x1440, 1280x720, 1664x936, 3840x2160");
    }
    size
}

pub fn parse_output(spec: &str) -> Option<(u32, u32)> {
    let (w, h) = spec.trim().split_once(['x', 'X'])?;
    let size = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    MODES.contains(&size).then_some(size)
}

/// `VICTORY_RENDER_SCALE=<s>`, 0.5 to 1.0 (0.5: half the output's width and
/// height): the title's own upscaler's scale (Series X; 2/3 without it).
/// Tested at 1.0 (run res-4); below 2/3 the title's largest render size
/// (+0x94, max(2/3, scale)) stays at 2/3. `None` if unset or out of range
/// (said why).
pub fn asked_render_scale() -> Option<f32> {
    let spec = std::env::var("VICTORY_RENDER_SCALE").ok()?;
    let scale = parse_render_scale(&spec);
    if scale.is_none() {
        eprintln!("VIctory: VICTORY_RENDER_SCALE={spec}: expected 0.5 to 1.0");
    }
    scale
}

pub fn parse_render_scale(spec: &str) -> Option<f32> {
    spec.trim().parse::<f32>().ok().filter(|s| (0.5..=1.0).contains(s))
}

/// FidelityFX's smallest render scale with the host's upscaler: a third, the
/// "Ultra Performance" of its presets.
pub const FFX_MIN: f32 = 1.0 / 3.0;
/// Its smallest without the host's upscaler (the console's DLL then runs;
/// 0.5 itself crashed there once, run res-6) or with the output not known.
pub const FFX_MIN_CONSOLE: f32 = 0.5;
/// What is used for something that is no scale, and for one too low for the
/// console's DLL: the title's own on Series S.
pub const FFX_DEFAULT: f32 = 2.0 / 3.0;
/// The smallest render size a scale below [`FFX_MIN_CONSOLE`] may give: the
/// smallest the whole title was run at (1920x1080 at 0.5, host's upscaler).
/// FidelityFX itself was tested at a third of every mode; what the title's
/// own passes and pools do under this size is not known.
pub const FFX_MIN_RENDER: (u32, u32) = (960, 540);

/// The size FidelityFX's method (+0x28ef680) gives: each side times the
/// scale as an f32, cut to a whole number.
pub fn ffx_render_size(scale: f32, output: (u32, u32)) -> (u32, u32) {
    ((output.0 as f32 * scale) as u32, (output.1 as f32 * scale) as u32)
}

/// The smallest scale allowed: for `output` (`None`: not known), with or
/// without the host's upscaler.
fn ffx_smallest(output: Option<(u32, u32)>, host: bool) -> f32 {
    match output {
        Some((w, h)) if host => {
            let fits = (FFX_MIN_RENDER.0 as f32 / w as f32).max(FFX_MIN_RENDER.1 as f32 / h as f32);
            fits.clamp(FFX_MIN, FFX_MIN_CONSOLE)
        }
        _ => FFX_MIN_CONSOLE,
    }
}

/// The scale used for `VICTORY_FFX_SCALE=spec`, always one; and, if it is not
/// the one asked for, why. (Without one the title would render FidelityFX at
/// the full output size on Series X, the opposite of a low scale.)
///
/// A third written short (0.333, 0.3333) is the third: 3840x2160 then gives
/// 1280x720, not 1279x719.
pub fn ffx_scale(spec: &str, output: Option<(u32, u32)>, host: bool) -> (f32, Option<String>) {
    let Some(asked) = spec.trim().parse::<f32>().ok().filter(|s| s.is_finite() && *s > 0.0) else {
        return (FFX_DEFAULT, Some("not a scale above 0".into()));
    };
    if asked > 1.0 {
        return (1.0, Some("above 1".into()));
    }
    let asked = if (asked - FFX_MIN).abs() < 0.0005 { FFX_MIN } else { asked };
    let smallest = ffx_smallest(output, host);
    if asked >= smallest {
        return (asked, None);
    }
    if !host {
        // Not 0.5: the value that crashed with the console's DLL.
        return (FFX_DEFAULT, Some("below 0.5 without the host's upscaler (VICTORY_FIDELITYFX_DIR)".into()));
    }
    let why = if asked < FFX_MIN {
        "below a third".into()
    } else if let Some((w, h)) = output {
        let (rw, rh) = ffx_render_size(asked, (w, h));
        format!("{rw}x{rh} for an output of {w}x{h}, under {}x{}", FFX_MIN_RENDER.0, FFX_MIN_RENDER.1)
    } else {
        "below 0.5 with no accepted VICTORY_OUTPUT".into()
    };
    (smallest, Some(why))
}

/// `VICTORY_FFX_SCALE=<s>`: FidelityFX's render scale, [`ffx_scale`]'s rules;
/// what is used instead of another value is said. `None` if unset.
pub fn asked_ffx_scale(output: Option<(u32, u32)>, host: bool) -> Option<f32> {
    let spec = std::env::var("VICTORY_FFX_SCALE").ok()?;
    let (scale, instead) = ffx_scale(&spec, output, host);
    if let Some(why) = instead {
        tracing::warn!(asked = spec, why, used = scale, "resolution: VICTORY_FFX_SCALE not taken as asked; the upscaler stays on at another scale");
        eprintln!("VIctory: VICTORY_FFX_SCALE={spec}: {why}; the upscaler stays on at {scale}");
    }
    if !host && scale <= FFX_MIN_CONSOLE {
        tracing::warn!(scale, "resolution: without the host's upscaler the title crashed at this scale once (run res-6)");
    }
    Some(scale)
}

/// Sites written by [`apply_asked`]: bit 0 [`FFX_SCALE`], bit 1 [`PICKER`].
static WRITTEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether [`FFX_SCALE`] was written.
pub fn ffx_scale_written() -> bool {
    WRITTEN.load(std::sync::atomic::Ordering::Relaxed) & 1 != 0
}

/// Whether [`PICKER`] was written.
pub fn picker_written() -> bool {
    WRITTEN.load(std::sync::atomic::Ordering::Relaxed) & 2 != 0
}

/// Whether the picker may be written: not to FidelityFX when a scale was asked
/// for and could not be (it would render at the full output size).
fn picker_allowed(kind: u32, scale_asked: bool, scale_written: bool) -> bool {
    kind != 7 || !scale_asked || scale_written
}

/// `VICTORY_UPSCALER=<kind>`: 6 (the title's own) or 7 (FidelityFX).
pub fn asked_upscaler() -> Option<u32> {
    let spec = std::env::var("VICTORY_UPSCALER").ok()?;
    let kind = spec.trim().parse::<u32>().ok().filter(|k| matches!(k, 6 | 7));
    if kind.is_none() {
        eprintln!("VIctory: VICTORY_UPSCALER={spec}: expected 6 (the title's own) or 7 (FidelityFX)");
    }
    kind
}

/// A place to change: its offset in the image and the bytes there
/// (compared first; the replacement is at most as long).
pub struct Site {
    pub at: usize,
    pub what: &'static str,
    pub bytes: &'static [u8],
}

/// The screen size setter, its screen height, and what +0x22434a0 calls when
/// the height changed.
pub const SET_SCREEN_SIZE: usize = 0x2478130;
pub const SCREEN_HEIGHT: usize = 0xa9438d0;
pub const HEIGHT_CHANGED: usize = 0xd8c3a0;

/// +0x22434a0 from +0x224352b to +0x2243568: the settings' size handed to
/// the screen size.
pub const OUTPUT: Site = Site {
    at: 0x224352b,
    what: "settings' output size applied",
    bytes: &[
        0x8b, 0x0d, 0x9b, 0x03, 0x70, 0x08, // mov ecx, [+0xa9438cc]
        0x8b, 0x86, 0x04, 0x02, 0x00, 0x00, // mov eax, [rsi+204h]
        0x39, 0xc1, 0x75, 0x0d, // cmp ecx, eax ; jne
        0x8b, 0x96, 0x08, 0x02, 0x00, 0x00, // mov edx, [rsi+208h]
        0xe8, 0xea, 0x4b, 0x23, 0x00, 0xeb, 0x20, // call +0x2478130 ; jmp +0x2243568
        0x8b, 0xbe, 0x08, 0x02, 0x00, 0x00, // mov edi, [rsi+208h]
        0x8b, 0x2d, 0x7c, 0x03, 0x70, 0x08, // mov ebp, [+0xa9438d0]
        0x89, 0xc1, 0x89, 0xfa, // mov ecx, eax ; mov edx, edi
        0xe8, 0xd3, 0x4b, 0x23, 0x00, // call +0x2478130
        0x39, 0xfd, 0x74, 0x07, 0xb1, 0x01, // cmp ebp, edi ; je ; mov cl, 1
        0xe8, 0x38, 0x8e, 0xb4, 0xfe, // call +0xd8c3a0
    ],
};

/// +0x247ad10, after the back buffers are made in their pool (64 MB on
/// Series X, 82 MB on Series S, from +0x247ad45): `int3` unless less than
/// 2 MB of the pool is left over. Sized for 3840x2160; at 1920x1080 49 MB
/// are left (run res-1 stopped here). With another output size the check
/// becomes a jump over the `int3`; the pool stays as large.
pub const POOL_CHECK: Site = Site {
    at: 0x247af25,
    what: "back buffer pool's left-over check",
    bytes: &[0x48, 0x3d, 0xff, 0xff, 0x1f, 0x00, 0x76, 0x01, 0xcc], // cmp rax, 1FFFFFh ; jbe +1 ; int3
};

/// What goes at [`POOL_CHECK`]: `jmp +1` in place of `jbe +1`.
pub fn pool_check_code() -> Vec<u8> {
    let mut c = POOL_CHECK.bytes[..8].to_vec();
    c[6] = 0xeb;
    c
}

/// The title's own upscaler, its method +0x28f1e70: `mov dword [rcx+90h],
/// 2/3` (the scale +0x7e9440 renders at).
pub const OWN_SCALE: Site = Site {
    at: 0x28f1e78,
    what: "the title's own upscaler's render scale",
    bytes: &[0xc7, 0x81, 0x90, 0x00, 0x00, 0x00, 0xab, 0xaa, 0x2a, 0x3f],
};

/// FidelityFX's render size method, +0x28ef680, and its padding: the scale
/// is 1.0 (+0x5fc6ed8) or, on Series S, 2/3 (+0x615d95c), loaded at +0x28
/// and +0x32.
pub const FFX_SCALE: Site = Site {
    at: 0x28ef680,
    what: "FidelityFX's render scale",
    bytes: &[
        0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x44, 0x89, 0xcb, 0x4c, 0x89, 0xc6, 0x48, 0x89, 0xd7, 0x49, 0x89,
        0xce, 0xe8, 0xa6, 0x5a, 0x78, 0xfd, 0x0f, 0xb6, 0xc0, 0x41, 0x89, 0x86, 0x90, 0x00, 0x00, 0x00, 0x84, 0xc0, 0x75, 0x0a,
        0xc5, 0xfa, 0x10, 0x05, 0x28, 0x78, 0x6d, 0x03, 0xeb, 0x08, 0xc5, 0xfa, 0x10, 0x05, 0xa2, 0xe2, 0x86, 0x03, 0xc5, 0xf2,
        0x2a, 0x54, 0x24, 0x70, 0xc5, 0xf2, 0x2a, 0xcb, 0xc5, 0xfa, 0x59, 0xc9, 0xc5, 0xfa, 0x2c, 0xc1, 0x89, 0x07, 0xc5, 0xfa,
        0x59, 0xc2, 0xc5, 0xfa, 0x2c, 0xc0, 0x89, 0x06, 0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5f, 0x5e, 0x41, 0x5e, 0xc3, 0xcc, 0xcc,
        0xcc, 0xcc, 0xcc, 0xcc,
    ],
};

/// The upscaler picker, +0x7e93f0, to its first `ret`.
pub const PICKER: Site = Site {
    at: 0x7e93f0,
    what: "upscaler picker",
    bytes: &[
        0x48, 0x83, 0xec, 0x28, 0x80, 0x3d, 0x6d, 0xf0, 0x3a, 0x07, 0x00, 0x75, 0x09, 0x83, 0x3d, 0x68, 0xf0, 0x3a, 0x07, 0x00,
        0x74, 0x28, 0xe8, 0x35, 0xbd, 0x88, 0xff, 0x8a, 0x0d, 0x5b, 0xf0, 0x3a, 0x07, 0x80, 0xe1, 0x40, 0x80, 0xf9, 0x01, 0xb9,
        0x07, 0x00, 0x00, 0x00, 0x83, 0xd9, 0x00, 0x84, 0xc0, 0xb8, 0x06, 0x00, 0x00, 0x00, 0x0f, 0x45, 0xc1, 0x48, 0x83, 0xc4,
        0x28, 0xc3,
    ],
};

/// `VICTORY_UI_LEGACY=1` (on 2560x1440 and other non-4K outputs): the title's
/// UI is laid out for 3840x2160 and scaled onto the output, as Series S's
/// preset does. Series X's preset has the legacy UI flag at 0 and no legacy
/// size, so with a 1440p output the HUD and menus are laid out on a 2560x1440
/// stage with their 4K-sized content: 1.5 times too large ("zoomed in").
pub fn asked_legacy_ui() -> bool {
    std::env::var("VICTORY_UI_LEGACY").is_ok_and(|v| v.trim() == "1")
}

/// The settings collection's copy, +0x1d70b98: its last store of the video
/// block and the `vzeroupper` after it (11 bytes; the stock bytes are kept as
/// their BLAKE3 hash only, as in the DexNom/VIctory fork this comes from). The
/// legacy UI flag is at `[rsi+0x638]`, the legacy UI size at
/// `[rsi+0x63c]`/`[rsi+0x640]`.
pub const SETTINGS_COPY_AT: usize = 0x1d70b98;
pub const SETTINGS_COPY_LEN: usize = 11;
pub const SETTINGS_COPY_HASH: &str = "9d8829e6720f7624fd7004b8905ccfd6e1d9c6610ec186100f8350e091344038";
/// Free `int3` padding between two functions, for [`settings_cave_code`].
pub const SETTINGS_CAVE: Site = Site { at: 0x55ff285, what: "settings cave", bytes: &[0xcc; 59] };
/// The UI memory pool's size, `mov ecx, 0x4000000` (Series X). With the legacy
/// flag the UI setup also makes two 3840x2160 surfaces: 0x5E00000 holds them
/// and the two 2560x1440 targets.
pub const UI_POOL: Site = Site { at: 0x247ad4a, what: "UI memory pool size", bytes: &[0xb9, 0, 0, 0, 4] };
pub const UI_POOL_LEGACY: [u8; 5] = [0xb9, 0, 0, 0xe0, 0x05];

/// `jmp cave` and NOPs over the copy's store.
pub fn settings_copy_code() -> Vec<u8> {
    let mut c = vec![0x90; SETTINGS_COPY_LEN];
    c[0] = 0xe9;
    c[1..5].copy_from_slice(&rel(SETTINGS_CAVE.at, SETTINGS_COPY_AT + 5));
    c
}

/// The cave: the copy's store, then legacy flag 1 and legacy size 3840x2160,
/// the `vzeroupper`, and a jump back after the patched site.
pub fn settings_cave_code() -> Vec<u8> {
    let mut c = vec![0xc5, 0xfe, 0x7f, 0x86, 0x38, 0x06, 0, 0]; // vmovdqu [rsi+638h], ymm0
    c.extend([0xc6, 0x86, 0x38, 0x06, 0, 0, 0x01]); // mov byte [rsi+638h], 1
    c.extend([0x48, 0xb8]); // mov rax, 3840 | 2160 << 32
    c.extend((3840u64 | 2160u64 << 32).to_le_bytes());
    c.extend([0x48, 0x89, 0x86, 0x3c, 0x06, 0, 0]); // mov [rsi+63ch], rax
    c.extend([0xc5, 0xf8, 0x77]); // vzeroupper
    c.push(0xe9);
    let next = SETTINGS_CAVE.at + c.len() + 4;
    c.extend(rel(SETTINGS_COPY_AT + SETTINGS_COPY_LEN, next));
    c.resize(SETTINGS_CAVE.bytes.len(), 0xcc);
    c
}

/// `rel32` from the end of an instruction at image offset `next` to `to`.
fn rel(to: usize, next: usize) -> [u8; 4] {
    ((to as i64 - next as i64) as i32).to_le_bytes()
}

/// What goes at [`OUTPUT`] for `width` x `height` (the same length).
pub fn output_code(width: u32, height: u32) -> Vec<u8> {
    let at = OUTPUT.at;
    let mut c = Vec::with_capacity(OUTPUT.bytes.len());
    c.push(0xb8); // mov eax, width
    c.extend(width.to_le_bytes());
    c.extend([0x89, 0x86, 0x04, 0x02, 0x00, 0x00]); // mov [rsi+204h], eax
    c.push(0xbf); // mov edi, height
    c.extend(height.to_le_bytes());
    c.extend([0x89, 0xbe, 0x08, 0x02, 0x00, 0x00]); // mov [rsi+208h], edi
    c.extend([0x8b, 0x2d]); // mov ebp, [screen height]
    c.extend(rel(SCREEN_HEIGHT, at + c.len() + 4));
    c.extend([0x89, 0xc1, 0x89, 0xfa]); // mov ecx, eax ; mov edx, edi
    c.push(0xe8); // call the setter
    c.extend(rel(SET_SCREEN_SIZE, at + c.len() + 4));
    let end = OUTPUT.bytes.len();
    c.extend([0x39, 0xfd, 0x74, (end - (c.len() + 4)) as u8]); // cmp ebp, edi ; je end
    c.extend([0xb1, 0x01, 0xe8]); // mov cl, 1 ; call
    c.extend(rel(HEIGHT_CHANGED, at + c.len() + 4));
    c.extend([0xeb, (end - (c.len() + 2)) as u8]); // jmp end
    c.resize(end, 0xcc);
    c
}

/// What goes at [`OWN_SCALE`] for `scale`.
pub fn own_scale_code(scale: f32) -> Vec<u8> {
    let mut c = OWN_SCALE.bytes[..6].to_vec();
    c.extend(scale.to_le_bytes());
    c
}

/// What goes at [`FFX_SCALE`] for `scale`: both loads read `scale`, written
/// into the padding at +0x64.
pub fn ffx_scale_code(scale: f32) -> Vec<u8> {
    const LOADS: [usize; 2] = [0x28, 0x32];
    const SLOT: usize = 0x64;
    let mut c = FFX_SCALE.bytes.to_vec();
    c[SLOT..SLOT + 4].copy_from_slice(&scale.to_le_bytes());
    for l in LOADS {
        c[l + 4..l + 8].copy_from_slice(&((SLOT - (l + 8)) as i32).to_le_bytes());
    }
    c
}

/// `mov eax, kind ; ret`.
pub fn picker_code(kind: u32) -> Vec<u8> {
    let mut c = vec![0xb8];
    c.extend(kind.to_le_bytes());
    c.push(0xc3);
    c
}

/// Compares `site`'s bytes in the image of `size` bytes at `base`.
///
/// # Safety
/// The image is mapped.
pub unsafe fn matches(base: usize, size: usize, site: &Site) -> Patched {
    if site.at.checked_add(site.bytes.len()).is_none_or(|end| end > size) {
        return Patched::Failed("outside the image");
    }
    // SAFETY: inside the mapped image (checked above).
    let there = unsafe { std::slice::from_raw_parts((base + site.at) as *const u8, site.bytes.len()) };
    if there == site.bytes { Patched::Done } else { Patched::Differs }
}

/// Writes `code` over `site` if its bytes are the expected ones.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn write(base: usize, size: usize, site: &Site, code: &[u8]) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if code.len() > site.bytes.len() {
        return Patched::Failed("replacement longer than the bytes compared");
    }
    // SAFETY: the caller's promise.
    let found = unsafe { matches(base, size, site) };
    if found != Patched::Done {
        return found;
    }
    let at = base + site.at;
    let mut old = 0;
    // SAFETY: inside the image (checked); made writable for this and put
    // back; nothing runs it yet.
    unsafe {
        if VirtualProtect(at as *const _, code.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Patched::Failed("Windows would not make it writable");
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
        VirtualProtect(at as *const _, code.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, code.len());
    }
    Patched::Done
}

/// The settings copy as a [`Site`] if its bytes in the image are the stock
/// ones (by hash).
///
/// # Safety
/// The image of `size` bytes at `base` is mapped.
#[cfg(windows)]
unsafe fn settings_copy_site(base: usize, size: usize) -> Option<&'static Site> {
    if SETTINGS_COPY_AT.checked_add(SETTINGS_COPY_LEN)? > size {
        return None;
    }
    // SAFETY: inside the mapped image (checked above).
    let there = unsafe { std::slice::from_raw_parts((base + SETTINGS_COPY_AT) as *const u8, SETTINGS_COPY_LEN) };
    if blake3::hash(there).to_hex().as_str() != SETTINGS_COPY_HASH {
        return None;
    }
    let bytes: &'static [u8] = Box::leak(there.to_vec().into_boxed_slice());
    Some(Box::leak(Box::new(Site { at: SETTINGS_COPY_AT, what: "settings copy (legacy UI flag and size)", bytes })))
}

/// Applies what the switches ask for; a line each in the log and on
/// standard output. `host_ffx`: the host's upscaler serves the title's.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, host_ffx: bool) {
    let mut asked: Vec<(&Site, Vec<u8>, String)> = Vec::new();
    let output = asked_output();
    if let Some((w, h)) = output {
        asked.push((&OUTPUT, output_code(w, h), format!("{w}x{h}")));
        if (w, h) != (3840, 2160) {
            asked.push((&POOL_CHECK, pool_check_code(), format!("{w}x{h}")));
        }
    }
    if asked_legacy_ui() {
        // All three or none: the jump into the cave without the cave written,
        // or the bigger UI surfaces without the bigger pool, would break the
        // title. So each site must hold its stock bytes first.
        let stock = |site: &Site| {
            site.at.checked_add(site.bytes.len()).is_some_and(|end| end <= size)
                // SAFETY: inside the mapped image (checked just before).
                && unsafe { std::slice::from_raw_parts((base + site.at) as *const u8, site.bytes.len()) } == site.bytes
        };
        // SAFETY: the caller's promise.
        match unsafe { settings_copy_site(base, size) } {
            Some(site) if stock(&SETTINGS_CAVE) && stock(&UI_POOL) => {
                asked.push((&UI_POOL, UI_POOL_LEGACY.to_vec(), "0x5e00000".into()));
                asked.push((&SETTINGS_CAVE, settings_cave_code(), "legacy UI 3840x2160".into()));
                asked.push((site, settings_copy_code(), "jumps to the cave".into()));
            }
            _ => tracing::warn!("resolution: the settings copy, its cave or the UI pool is not the stock one; legacy UI not applied"),
        }
        if asked_output().is_none_or(|size| size == (3840, 2160)) {
            asked.push((&POOL_CHECK, pool_check_code(), "legacy UI".into()));
        }
    }
    if let Some(s) = asked_render_scale() {
        asked.push((&OWN_SCALE, own_scale_code(s), format!("{s}")));
    }
    let scale = asked_ffx_scale(output, host_ffx);
    if let Some(s) = scale {
        asked.push((&FFX_SCALE, ffx_scale_code(s), format!("{s}")));
    }
    let kind = asked_upscaler();
    if let Some(kind) = kind {
        asked.push((&PICKER, picker_code(kind), format!("returns {kind}")));
    }
    for (site, code, value) in asked {
        let offset = format!("{:#x}", site.at);
        // The scale comes before it.
        if site.at == PICKER.at && !picker_allowed(kind.unwrap_or(0), scale.is_some(), ffx_scale_written()) {
            tracing::warn!(site = %offset, what = site.what, "resolution: not patched, the render scale that goes with it could not be; the title's own choice stays");
            println!("resolution: {} ({value}) at title+{offset}: left alone without its render scale", site.what);
            continue;
        }
        // SAFETY: the caller's promise.
        let done = unsafe { write(base, size, site, &code) };
        if done == Patched::Done {
            let bit = if site.at == FFX_SCALE.at { 1 } else if site.at == PICKER.at { 2 } else { 0 };
            WRITTEN.fetch_or(bit, std::sync::atomic::Ordering::Relaxed);
        }
        match done {
            Patched::Done => tracing::info!(site = %offset, what = site.what, value, "resolution: patched"),
            Patched::Differs => tracing::warn!(site = %offset, what = site.what, "resolution: not patched, the title's bytes there are not the ones expected (another build?)"),
            Patched::Failed(why) => tracing::warn!(site = %offset, what = site.what, why, "resolution: not patched"),
        }
        println!("resolution: {} ({value}) at title+{offset}: {done:?}", site.what);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_parse() {
        assert_eq!(parse_output("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_output(" 2560X1440 "), Some((2560, 1440)));
        assert_eq!(parse_output("1600x900"), None);
        assert_eq!(parse_output("1080p"), None);
        assert_eq!(parse_render_scale("0.67"), Some(0.67));
        assert_eq!(parse_render_scale("0.5"), Some(0.5));
        assert_eq!(parse_render_scale("1"), Some(1.0));
        assert_eq!(parse_render_scale("0.4"), None);
        assert_eq!(parse_render_scale("1.5"), None);
    }

    /// The launcher's scales (name, as it writes it, the preset's ratio).
    const LAUNCHER: [(&str, f64); 5] = [("1", 1.0), ("0.6667", 1.5), ("0.5882", 1.7), ("0.5", 2.0), ("0.3333", 3.0)];

    /// Each at each output size: passed through, or the smallest that fits
    /// where a third would be too small, and then said.
    #[test]
    fn the_launchers_scales_pass_through() {
        for output in MODES {
            for (spec, ratio) in LAUNCHER {
                let (scale, instead) = ffx_scale(spec, Some(output), true);
                let small = spec == "0.3333" && output.1 < 2160;
                if small {
                    assert_eq!(scale, if output.1 == 1440 { 0.375 } else { 0.5 }, "{output:?}");
                    assert!(instead.unwrap().contains("under 960x540"));
                    continue;
                }
                assert_eq!(instead, None, "{spec} {output:?}");
                assert!((f64::from(scale) - 1.0 / ratio).abs() < 1e-4, "{spec}: {scale}");
                let (w, h) = ffx_render_size(scale, output);
                // Within a pixel of the preset's size, never 0, never larger.
                assert!((f64::from(w) - f64::from(output.0) / ratio).abs() <= 1.01, "{spec} {output:?}: {w}");
                assert!((f64::from(h) - f64::from(output.1) / ratio).abs() <= 1.01, "{spec} {output:?}: {h}");
                assert!(w >= 640 && h >= 360 && w <= output.0 && h <= output.1);
            }
        }
        // As seen in the logs of runs (1440p), and the third, exact.
        assert_eq!(ffx_render_size(0.6667, (2560, 1440)), (1706, 960));
        assert_eq!(ffx_render_size(0.5882, (2560, 1440)), (1505, 847));
        assert_eq!(ffx_render_size(0.5, (2560, 1440)), (1280, 720));
        for (output, render) in [((1920, 1080), (960, 540)), ((2560, 1440), (960, 540)), ((3840, 2160), (1280, 720))] {
            assert_eq!(ffx_render_size(ffx_scale("0.3333", Some(output), true).0, output), render);
        }
    }

    /// A scale always comes out, inside the bounds, whatever is asked.
    #[test]
    fn a_scale_not_taken_is_replaced_and_said() {
        let hd = Some((3840, 2160));
        let said = |spec: &str, output, host| {
            let (scale, why) = ffx_scale(spec, output, host);
            (scale, why.unwrap_or_else(|| panic!("{spec}: taken as {scale}")))
        };
        for (spec, scale, why) in [
            ("0.3", FFX_MIN, "below a third"),
            ("0.332", FFX_MIN, "below a third"),
            ("0.0001", FFX_MIN, "below a third"),
            ("1.0001", 1.0, "above 1"),
            ("2", 1.0, "above 1"),
            ("0", FFX_DEFAULT, "not a scale"),
            ("-1", FFX_DEFAULT, "not a scale"),
            ("nan", FFX_DEFAULT, "not a scale"),
            ("inf", FFX_DEFAULT, "not a scale"),
            ("", FFX_DEFAULT, "not a scale"),
            ("half", FFX_DEFAULT, "not a scale"),
        ] {
            let (got, reason) = said(spec, hd, true);
            assert_eq!(got, scale, "{spec}");
            assert!(reason.contains(why), "{spec}: {reason}");
        }
        assert_eq!(FFX_DEFAULT, 0.666_666_7);
        // Whatever is asked, where the output is known: a size FidelityFX's
        // method gives that is no smaller than 0.5's at the smallest mode.
        for output in MODES {
            for step in -100..3000 {
                for host in [true, false] {
                    let (scale, _) = ffx_scale(&format!("{}", step as f32 / 1000.0), Some(output), host);
                    let (w, h) = ffx_render_size(scale, output);
                    assert!((640..=output.0).contains(&w) && (360..=output.1).contains(&h), "{step} {output:?}: {w}x{h}");
                    // Below 0.5 only sizes the title was run at.
                    assert!(scale >= 0.5 || (host && w >= 960 && h >= 540), "{step} {output:?}: {w}x{h}");
                }
            }
        }
        // No host upscaler, or an output not known: nothing below 0.5.
        for spec in ["0.3333", "0.49", "0.1"] {
            // Not 0.5, which crashed there.
            assert_eq!(said(spec, hd, false).0, FFX_DEFAULT);
        }
        assert!(said("0.3333", hd, false).1.contains("VICTORY_FIDELITYFX_DIR"));
        assert_eq!(said("0.3333", None, true).0, 0.5);
        assert!(said("0.49", None, true).1.contains("VICTORY_OUTPUT"));
        // The bounds themselves.
        assert_eq!(ffx_scale("0.5", None, false), (0.5, None));
        assert_eq!(ffx_scale("1.0", None, false), (1.0, None));
        assert_eq!(ffx_scale(" 0.333 ", hd, true), (FFX_MIN, None));
        assert_eq!(ffx_scale("0.334", hd, true), (0.334, None));
        assert_eq!(ffx_scale("0.4", hd, true), (0.4, None));
        // Judged by the size it gives, replaced by the nearest that fits.
        let (qhd, small) = (Some((2560, 1440)), Some((1664, 936)));
        assert_eq!(ffx_scale("0.4", qhd, true), (0.4, None));
        assert_eq!(ffx_scale("0.375", qhd, true), (0.375, None));
        let (scale, why) = said("0.37", qhd, true);
        assert_eq!(scale, 0.375);
        assert_eq!(why, "947x532 for an output of 2560x1440, under 960x540");
        assert_eq!(said("0.4", small, true).0, 0.5);
        assert_eq!(said("0.1", qhd, true).0, 0.375);
    }

    /// FidelityFX is not picked without the scale asked for.
    #[test]
    fn the_picker_goes_with_its_scale() {
        assert!(picker_allowed(7, true, true));
        assert!(!picker_allowed(7, true, false));
        assert!(picker_allowed(7, false, false));
        assert!(picker_allowed(6, true, false));
    }

    /// The calls and loads in the bytes compared are the ones the
    /// replacement keeps.
    #[test]
    fn the_output_block_is_the_titles() {
        let b = OUTPUT.bytes;
        assert_eq!(b.len(), 61);
        let target = |op_end: usize| (OUTPUT.at + op_end) as i64 + i64::from(i32::from_le_bytes(b[op_end - 4..op_end].try_into().unwrap()));
        assert_eq!(target(27), SET_SCREEN_SIZE as i64);
        assert_eq!(target(50), SET_SCREEN_SIZE as i64);
        assert_eq!(target(61), HEIGHT_CHANGED as i64);
        assert_eq!(target(41), SCREEN_HEIGHT as i64);
        assert_eq!(target(6), (SCREEN_HEIGHT - 4) as i64, "the width before it");
        // jne to the else path at 29; jmp +0x20 and je +7 both land at the end.
        assert_eq!((b[14], 16 + b[15] as usize), (0x75, 29));
        assert_eq!((b[27], 29 + b[28] as usize), (0xeb, 61));
        assert_eq!((b[52], 54 + b[53] as usize), (0x74, 61));
    }

    #[test]
    fn the_output_code_keeps_the_titles_else_path() {
        let c = output_code(1920, 1080);
        assert_eq!(c.len(), OUTPUT.bytes.len());
        assert_eq!(c[0], 0xb8);
        assert_eq!(c[1..5], 1920u32.to_le_bytes());
        assert_eq!(c[5..11], [0x89, 0x86, 0x04, 0x02, 0x00, 0x00]);
        assert_eq!(c[12..16], 1080u32.to_le_bytes());
        assert_eq!(c[16..22], [0x89, 0xbe, 0x08, 0x02, 0x00, 0x00]);
        let target = |op_end: usize| (OUTPUT.at + op_end) as i64 + i64::from(i32::from_le_bytes(c[op_end - 4..op_end].try_into().unwrap()));
        assert_eq!(c[22..24], [0x8b, 0x2d]);
        assert_eq!(target(28), SCREEN_HEIGHT as i64);
        assert_eq!(c[32], 0xe8);
        assert_eq!(target(37), SET_SCREEN_SIZE as i64);
        assert_eq!(c[37..40], [0x39, 0xfd, 0x74]);
        assert_eq!(41 + c[40] as usize, 61, "je lands at the end");
        assert_eq!(c[43], 0xe8);
        assert_eq!(target(48), HEIGHT_CHANGED as i64);
        assert_eq!(c[48], 0xeb);
        assert_eq!(50 + c[49] as usize, 61, "jmp lands at the end");
        assert!(c[50..].iter().all(|&x| x == 0xcc));
    }

    #[test]
    fn the_legacy_ui_cave_returns_after_the_copy() {
        let cave = settings_cave_code();
        assert_eq!(cave.len(), SETTINGS_CAVE.bytes.len());
        let jmp = cave.iter().rposition(|&b| b == 0xe9).unwrap();
        let back = i32::from_le_bytes(cave[jmp + 1..jmp + 5].try_into().unwrap());
        assert_eq!((SETTINGS_CAVE.at + jmp + 5).wrapping_add_signed(back as isize), SETTINGS_COPY_AT + SETTINGS_COPY_LEN);
        let copy = settings_copy_code();
        let to = i32::from_le_bytes(copy[1..5].try_into().unwrap());
        assert_eq!((SETTINGS_COPY_AT + 5).wrapping_add_signed(to as isize), SETTINGS_CAVE.at);
    }

    #[test]
    fn the_scale_codes() {
        let own = own_scale_code(0.5);
        assert_eq!(own[..6], OWN_SCALE.bytes[..6]);
        assert_eq!(own[6..], 0.5f32.to_le_bytes());
        assert_eq!(OWN_SCALE.bytes[6..], (2.0f32 / 3.0).to_le_bytes());
        let ffx = ffx_scale_code(0.75);
        assert_eq!(ffx.len(), FFX_SCALE.bytes.len());
        assert_eq!(ffx[0x64..0x68], 0.75f32.to_le_bytes());
        for at in [0x28, 0x32] {
            assert_eq!(ffx[at..at + 4], [0xc5, 0xfa, 0x10, 0x05], "vmovss xmm0, [rip+d]");
            let disp = i32::from_le_bytes(ffx[at + 4..at + 8].try_into().unwrap());
            assert_eq!(at as i32 + 8 + disp, 0x64);
        }
        // Only the two displacements and the padding change.
        let changed: Vec<usize> = (0..ffx.len()).filter(|&i| ffx[i] != FFX_SCALE.bytes[i]).collect();
        assert!(changed.iter().all(|&i| (0x2c..0x30).contains(&i) || (0x36..0x3a).contains(&i) || (0x64..0x68).contains(&i)));
        assert_eq!(picker_code(7), [0xb8, 7, 0, 0, 0, 0xc3]);
        assert_eq!(pool_check_code(), [0x48, 0x3d, 0xff, 0xff, 0x1f, 0x00, 0xeb, 0x01]);
    }

    #[cfg(windows)]
    #[test]
    fn a_site_is_written_only_over_its_bytes() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, VirtualAlloc, VirtualFree};
        // SAFETY: fresh memory of our own, read-only to code as the image's is.
        unsafe {
            let place = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, 0x40) as *mut u8;
            assert!(!place.is_null());
            let site = Site { at: 0x100, what: "test", bytes: OWN_SCALE.bytes };
            std::ptr::copy_nonoverlapping(site.bytes.as_ptr(), place.add(0x100), site.bytes.len());
            let mut old = 0;
            windows_sys::Win32::System::Memory::VirtualProtect(place.cast(), 0x1000, PAGE_EXECUTE_READ, &mut old);
            assert_eq!(write(place as usize, 0x1000, &site, &own_scale_code(0.5)), Patched::Done);
            assert_eq!(std::slice::from_raw_parts(place.add(0x106), 4), 0.5f32.to_le_bytes());
            // Already changed: its bytes differ now, nothing is written again.
            assert_eq!(write(place as usize, 0x1000, &site, &own_scale_code(0.75)), Patched::Differs);
            assert_eq!(std::slice::from_raw_parts(place.add(0x106), 4), 0.5f32.to_le_bytes());
            let far = Site { at: 0xffa, what: "test", bytes: OWN_SCALE.bytes };
            assert!(matches!(write(place as usize, 0x1000, &far, &own_scale_code(0.5)), Patched::Failed(_)));
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
