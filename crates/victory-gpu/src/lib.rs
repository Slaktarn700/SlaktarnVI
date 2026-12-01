//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees, `external` host
//! libraries recording into title lists. Planned:
//! `present` (swap chain).

#[cfg(windows)]
mod ambient;
#[cfg(windows)]
mod lightprobe;
#[cfg(windows)]
mod texlate;
#[cfg(windows)]
mod texstore;
#[cfg(all(windows, feature = "diagnostics"))]
mod capture;
#[cfg(windows)]
mod compose;
pub mod console;
#[cfg(windows)]
mod cardmem;
#[cfg(all(windows, feature = "diagnostics"))]
mod copystat;
#[cfg(all(windows, feature = "diagnostics"))]
mod faultbook;
#[cfg(windows)]
mod cores;
pub mod descriptor;
pub mod device;
#[cfg(windows)]
mod draw;
pub mod dxgi;
#[cfg(windows)]
pub mod external;
pub mod fence;
pub mod frame;
#[cfg(all(windows, feature = "diagnostics"))]
mod book;
#[cfg(windows)]
mod blocked;
#[cfg(windows)]
mod framegen;
#[cfg(windows)]
mod host;
/// Handles the fullscreen request on the thread that owns a title window.
#[cfg(windows)]
pub fn fullscreen_window_message(hwnd: *mut std::ffi::c_void, message: u32, token: usize) -> bool {
    host::fullscreen_window_message(windows::Win32::Foundation::HWND(hwnd), message, token)
}
#[cfg(windows)]
mod indirect;
#[cfg(windows)]
mod inplace;
#[cfg(windows)]
mod port;
#[cfg(windows)]
mod port_cbv;
#[cfg(windows)]
mod port_late;
#[cfg(windows)]
pub mod port_descriptors;
#[cfg(windows)]
mod port_journal;
#[cfg(windows)]
mod land;
pub mod list;
pub mod object;
pub mod pipeline;
#[cfg(windows)]
mod picked;
#[cfg(windows)]
mod pool;
#[cfg(all(windows, feature = "diagnostics"))]
mod popwatch;
#[cfg(windows)]
mod primitive;
pub mod query;
pub mod queue;
#[cfg(all(windows, feature = "diagnostics"))]
pub mod replay;
#[cfg(windows)]
mod residency;
pub mod resource;
pub mod root;
#[cfg(windows)]
mod rootstring;
#[cfg(windows)]
mod safecopy;
#[cfg(windows)]
mod sampler;
#[cfg(windows)]
pub mod shader_cache;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod shadow;
#[cfg(windows)]
mod slotcopy;
#[cfg(windows)]
mod tiles;
pub mod signature;
mod switch;
#[cfg(all(windows, feature = "diagnostics"))]
mod ab;
#[cfg(all(windows, feature = "diagnostics"))]
mod spread;
#[cfg(all(windows, feature = "diagnostics"))]
mod stall;
#[cfg(all(windows, feature = "diagnostics"))]
pub use stall::watch_stalls;

/// The number of `switch` among those a `VICTORY_AB` run changes, if it is
/// one (for switches outside this crate: read once, then [`ab_on`]).
#[cfg(all(windows, feature = "diagnostics"))]
pub fn ab_bit(switch: &str) -> Option<u32> {
    ab::bit(switch)
}

/// Whether the `VICTORY_AB` switch of that number is on now.
#[cfg(all(windows, feature = "diagnostics"))]
pub fn ab_on(bit: u32) -> bool {
    ab::on(bit)
}
#[cfg(windows)]
mod tdr;
#[cfg(windows)]
mod texture;
pub mod timeline;
#[cfg(windows)]
pub mod titlewrite;
#[cfg(windows)]
mod upload;
#[cfg(windows)]
mod watch;
#[cfg(windows)]
mod texback;
// (One file for the test programs of both crates.)
#[cfg(all(test, windows))]
#[path = "../../victory-shader/src/test_display.rs"]
mod test_display;

#[cfg(windows)]
pub use host::on_failure;
#[cfg(windows)]
pub use memory::prepare_inputs;
#[cfg(windows)]
pub use host::panel_keys;

/// Gives the key guide its text: a box in the lower right corner of what is
/// shown, over the title's picture. F1 shows and hides it while one of our
/// windows has the focus; it starts hidden. With `VICTORY_KEY_GUIDE=1` it is
/// shown for the first 15 s of rows, and `title` alone for 4 s after each
/// change of it; `always` shows it until F1 hides it. [`key_guide_notice`]
/// shows `title` alone whatever it says, but for `0`.
///
/// `title` names the layout ("Keyboard and mouse, on foot"). A row is the
/// pad's button ("RB"), the key ("Q") and what it does; the first 24 are
/// shown, with a "..." line if there are more. Letters are shown as capitals,
/// and texts too long for their column (12, 18 and 36 letters) are cut. No
/// rows: nothing is shown.
///
/// Any thread may call it at any time, as often as it likes: the same text
/// again is compared and no more, other text is copied and shown within a
/// tenth of a second. It never waits for the card or for a frame. Before the
/// first call with rows nothing of the guide runs. The key is only looked at
/// here; `victory-hle` keeps it from the title. (Does nothing on other systems than Windows.)
pub fn key_guide(title: &str, rows: &[(String, String, String)]) {
    #[cfg(windows)]
    host::guide::key_guide(title, rows);
    #[cfg(not(windows))]
    let _ = (title, rows);
}

/// Shows the key guide's title alone for 4 s, for a change nobody may miss (the
/// keys do something else now), unless the whole guide is shown or
/// `VICTORY_KEY_GUIDE` is `0`. Any thread, as [`key_guide`].
pub fn key_guide_notice() {
    #[cfg(windows)]
    host::guide::notice();
}

/// The whole guide is shown for a menu of the caller's, or no longer. From the
/// first call on F1 is the caller's alone. Any thread, as [`key_guide`].
pub fn key_guide_menu(open: bool) {
    #[cfg(windows)]
    host::guide::menu(open);
    #[cfg(not(windows))]
    let _ = open;
}

/// Whether `switch` is on now, if it is one of those `VICTORY_AB` turns on and
/// off while the title runs (`ab`).
#[cfg(all(windows, feature = "diagnostics"))]
pub fn switched(switch: &str) -> Option<bool> {
    ab::pick(switch)
}

/// What the frame is at (`copystat::phase`), for the sampling profiler.
#[cfg(all(windows, feature = "diagnostics"))]
pub fn frame_phase() -> u32 {
    copystat::phase()
}

/// Frames the title has begun (its frame waits that ended), for logs.
pub fn frames_begun() -> u64 {
    frame::current()
}
#[cfg(windows)]
pub use inplace::{title_memory_freeing, title_memory_quiesce, title_memory_section, title_memory_section_gone, title_memory_view};
#[cfg(windows)]
pub use watch::{
    view_watch, kernel_writing, title_memory_allocated, title_memory_freed, title_memory_gpu_only, title_memory_unguarded, title_placeholder_released, title_placeholder_reserved, title_memory_reading, title_memory_remapped,
    title_memory_remapping, title_memory_splitting, title_memory_unmapping, title_memory_written,
    writing as kernel_will_write,
};
