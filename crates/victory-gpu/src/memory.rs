//! Title memory by address, for translated shaders that read and write
//! through raw 40-bit addresses (`victory_shader::emit::SLOT_MEMORY`: the
//! console's ray-tracing structure builder and the programs that walk its
//! structures; the structures themselves lie in plain title memory, in no
//! buffer object).
//!
//! A 64 KiB page in a title buffer that holds all of it is in that buffer's
//! copy ([`crate::shadow`]), which every other access uses. A page outside
//! buffers has a page of its own in an **arena**: memory of ours with a copy
//! on the card ([`crate::shadow::by_address`]). The streamed structures lie
//! anywhere between other data (6.6 GB of title memory in 4 MiB windows, run
//! light-1; 8 GB in windows of 256 KiB, light-2), so a page is what is kept.
//!
//! This module keeps what a shader needs to find the pages:
//!
//! - the **directory**: per 64 KiB page of title address space the number
//!   of the copy that holds the page (0: none) and the page's byte offset
//!   in it; one for all lists, entries only ever go from empty to filled.
//!   The CPU writes it in memory of its own and shaders read a copy of that
//!   on the card, brought up to date as title memory is (over the bus, every
//!   step of every ray waited for it);
//! - per view heap a run of slots with a raw unordered access view of each
//!   numbered copy (slot 0 of the run: a null view, for pages without a
//!   copy);
//! - the **faults**: the page numbers shaders found empty, read back here
//!   once a frame, so the pages are there from the next frame on. A pointer a
//!   shader takes out of memory cannot be known before it runs.
//!
//! **A page that is not there when a shader touches it is a lost access**:
//! the read gives 0, the store is dropped, and the fault note only helps
//! the next frame. For the structure builder that is the same as a dropped
//! stage, so before one of its dispatches the host makes ready what it can
//! see the dispatch name:
//!
//! - 256 KiB from each root view outside buffers, and where title memory has a
//!   packed ("dehydrated") structure there, all of it: the title ships its
//!   structures packed, and the builder's rehydration stages unpack each in
//!   place once it is streamed in;
//! - 4 MiB from each unordered access view outside buffers (structures built);
//! - the page of each pair of root constants that is a title address and of
//!   each root constant that is one in 256-byte units;
//! - the first page of every structure a list's upload memory names
//!   (a top-level build's instances).
//!
//! **What comes back to title memory**: what the builder stores in title
//! buffers of at most [`BACK`] bytes it names (the sizes the title reads to
//! make a structure smaller). Structures and scratch memory stay on the card
//! (the first whole run of the builder wrote garbage over the title's
//! objects). So an arena's page is the only place a structure is whole, and
//! title memory must not go over it: of a page the title wrote only the
//! dwords that changed since they were last taken go up. A packed structure
//! goes up whole when the builder comes to it, whatever is known of it: the
//! same bytes streamed in again do not differ from those last taken, and the
//! card holds them unpacked (run light-3: a quarter of the structures
//! unpacked a second time, into garbage all over their neighbours).
//!
//! **Stores are bounded**: a structure the builder misreads makes it store
//! anywhere. Pages of title buffers take its stores only once one of its
//! dispatches was given that buffer as an unordered access view (its scratch
//! memory, its results); what else a store reaches is an arena's.
//!
//! A packed structure is gone when title memory has no header of it any more
//! (looked at over [`SWEEP`] frames); the pages it alone has are given back.
//! A page whose title memory the title unmaps or frees is given back when the
//! next frame begins, if the memory is not committed again by then
//! ([`title_let_go`]).
//!
//! With `VICTORY_BVH_ZERO_PAGE=1` a page taken from a fault whose title
//! memory is all zeros holds no place of its own: it shares one read-only
//! place of zeros until the title writes it or a list names it
//! ([`zero_page`]).
//!
//! shortcut: a page held for anything else is kept while its memory is the
//! title's, used or not.
//! shortcut: pages a list does not name are looked at again in turn, over
//! [`SWEEP`] frames.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use victory_shader::emit::{
    MEMORY_COUNTERS, MEMORY_FAULTS, MEMORY_NOTES, MEMORY_PAGES, MEMORY_READ_ONLY, MEMORY_SWITCHES, SWITCH_COPY_PEEL, SWITCH_FLAT_COPY, SWITCH_HALVES_LOOK,
    SWITCH_NODE_B128, SWITCH_WALKS_RUN_ON,
};
use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::host::HostHeap;
use crate::host::{HostList, host};
use crate::shadow::Shadow;

/// Copies that can be numbered (the run of heap slots is one longer).
const COPIES: u32 = (1 << 12) - 1;
/// A directory page.
const PAGE: u64 = 1 << 16;
/// An arena's bytes (`VICTORY_ARENA_MB`, 16 to 512; unset: 256).
///
/// Each arena is a host copy of its own, and a shader picks it by a number
/// the directory gives per page. Lanes of a wave whose nodes lie in
/// different arenas take one pass each through every load of a node (the
/// driver loops over the different descriptors a load names): the eight
/// programs that walk the structures were 120 ms of the card's 187 a frame
/// (run rtt), with 1,500 such loops in the costliest one's code. At 64 MiB
/// the structures lay in 24 arenas; four times bigger, a wave's nodes are
/// more often in one.
fn arena() -> u64 {
    static BYTES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BYTES.get_or_init(|| {
        let mb = std::env::var("VICTORY_ARENA_MB").ok().and_then(|v| v.trim().parse::<u64>().ok());
        mb.unwrap_or(256).clamp(16, 512).next_power_of_two() << 20
    })
}
/// What is compared at a time.
const PIECE: usize = 4096;
/// Pages held, at most (3 GiB).
const MOST: usize = 3 << 14;
/// Pages of title memory with small title buffers in them, at most.
const WINDOWS: usize = 512;
/// The biggest packed structure taken for one.
const PACKED: u64 = 64 << 20;
/// For so many frames what a page holds may still be on its way.
const YOUNG: u64 = 4;
/// Free pages there are, at least, when a list is recorded.
const SPARE: usize = 1024;
/// A packed structure not named for so many frames is another one.
const AGAIN: u64 = 8;
/// From a root view; from one that is written (a structure being built).
const VIEW: u64 = 256 << 10;
const BUILT: u64 = 4 << 20;
/// The biggest title buffer whose builder results come back.
const BACK: u64 = 256 << 10;
/// Pages taken from the faults in one frame, at most: a ray in a structure
/// that is not right goes anywhere, and 2,048 a frame took all the pages
/// there are in the first seconds (run light-4).
///
/// Of the pages faulted, only those of committed title memory are taken and
/// count (`VICTORY_BVH_FAULTS_STRAY=1`: all, as before): a page that is not
/// committed reads nothing either way, and a stray pointer goes there.
///
/// There is no bound on them in all any more, only the memory: a bound of
/// 2,048 and then 8,192 in all was met in the first minute (runs rt1, t17b:
/// 54 s), and from then on 12-560 committed pages a frame the walking
/// programs touched stayed without a copy for the rest of the run, the most
/// where the title streamed new places in (t17b: 319 a frame at 144 s, 560
/// at 255 s, 494 at 295 s), the scenes whose structures came out black (a
/// statue, a bridge and its roads, the shore under the mangroves; all right
/// without ray tracing, t17c). What bounds them now is [`ROOM`], and the
/// pages of memory the title unmaps or frees are given back
/// ([`title_let_go`]).
const FAULTS: usize = 512;
/// Pages taken from faults only while more than so many are left of
/// [`MOST`]: the builder's views and the packed structures that stream in
/// take theirs from there (they grew by 9,000 pages over run t17b).
const ROOM: usize = 8192;

/// Whether faulted pages of memory that is not committed are taken too
/// (`VICTORY_BVH_FAULTS_STRAY=1`).
fn stray_faults_taken() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_BVH_FAULTS_STRAY"))
}

/// Pages taken from the faults that are held at once, at most
/// (`VICTORY_BVH_FAULTS_HELD=<n>`; unset: no bound but [`ROOM`]).
fn faults_most() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("VICTORY_BVH_FAULTS_HELD").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(usize::MAX)
    })
}

/// Whether a page faulted may be taken: `held` pages are held, `faulted` of
/// them taken from faults.
fn fault_taken(held: usize, faulted: usize, most: usize) -> bool {
    held + ROOM < MOST && faulted < most
}

/// The bound on pages taken from faults in all that there was (runs rt2 to
/// t17b), for [`late_shown`].
const BOUND_BEFORE: u64 = 8192;

/// Whether the pages taken from faults after the first [`BOUND_BEFORE`] in
/// all are shown to shaders (`VICTORY_BVH_FAULTS_LATE=0`: kept, but read as
/// zeros, and no more taken, as with the bound before; a switch of
/// `VICTORY_AB`, so that one run shows both in the same scenes).
fn late_shown() -> bool {
    crate::toggled!("VICTORY_BVH_FAULTS_LATE")
}

/// Whether a page faulted may be taken while the late ones are `shown` or
/// not, with `taken` taken from faults in all so far: hidden, only those
/// within the bound before are.
fn may_take(held: usize, faulted: usize, most: usize, shown: bool, taken: u64) -> bool {
    fault_taken(held, faulted, most) && (shown || taken < BOUND_BEFORE)
}

/// Whether a page taken from a fault whose title memory is all zeros gets no
/// place of its own (`VICTORY_BVH_ZERO_PAGE=1`; off unless set, A/B-able
/// in-run with `VICTORY_AB`): its directory entry points at one place of
/// zeros that all such pages share, read-only ([`MEMORY_READ_ONLY`]: a store
/// or atomic there goes to the null view, and is dropped). Such a **zero
/// page** is looked at as any held page is (the sweep, a list that names it,
/// a submission that takes it), and at the look that finds the title's bytes
/// there are not zeros any more it gets a place of its own and takes them, as
/// a page new from a fault does. A page a list names for anything else (a
/// view the builder writes, its 4 MiB, a packed structure, constants, upload
/// memory) gets its place when it is named.
///
/// About a third of the pages taken from faults were zeros, and their places
/// brought the pages held to the bound ([`ROOM`]): from ~315 s on, 13 to 233
/// pages a frame were left without a copy by it, and rays read zeros where
/// the title had more (run t18u).
///
/// Off: the builder stores by pointers of its own as well as through the
/// views it is given. A store of it into a page taken from a fault is kept
/// in that page's place, and dropped in the zero page, so rays may read
/// other bytes there; only an A/B of the picture can turn it on. Off, and
/// never on in the run, nothing here is done: no place of zeros is made.
fn zero_page() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    asked_for("VICTORY_BVH_ZERO_PAGE", &ON)
}

/// Whether the zero pages ([`zero_page`]) are given back, the oldest first and
/// at most [`FAULTS`] a frame, while more than [`MOST`] - 2 [`ROOM`] pages
/// hold places, and pages of zeros faulted then are left without a copy
/// instead of being taken as zero pages again (`VICTORY_BVH_AGING=1`; off
/// unless set, A/B-able in-run with `VICTORY_AB`).
///
/// Only the zero pages. What would age the pages that have places is when a
/// ray last met them, and nothing cheap tells that: the notes are of pages
/// that had no copy, and [`Held::looked`] is when the host last looked at a
/// page (the sweep, a list that named it), not when a ray read it. A zero
/// page given back reads zeros and drops stores as before, so the picture
/// stays; but it held no place either, so what aging gives back is its entry
/// and its part of the sweep. And once the bound is met, a page of zeros left
/// so that the title writes later stays without a copy, where a zero page
/// would get its place. Off until an A/B shows a gain.
fn aging() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    asked_for("VICTORY_BVH_AGING", &ON)
}

/// How a page taken from a fault whose title memory is all zeros is held
/// ([`Memory::map_as`]).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Zeros {
    /// In a place of its own, as any page (as before).
    Placed,
    /// As a zero page ([`zero_page`]).
    Shared,
    /// Not at all: left without a copy ([`aging`], above its line).
    Left,
}

/// How a page of zeros taken from a fault is held, with the zero page `on`,
/// aging `aging` and `held` pages in places.
fn zeros_way(on: bool, aging: bool, held: usize) -> Zeros {
    match (on, aging && held > MOST - 2 * ROOM) {
        (false, _) => Zeros::Placed,
        (true, false) => Zeros::Shared,
        (true, true) => Zeros::Left,
    }
}

/// How many zero pages aging ([`aging`]) gives back this frame, with `held`
/// pages in places and `zeros` zero pages.
fn to_age(held: usize, zeros: usize) -> usize {
    if held > MOST - 2 * ROOM { zeros.min(FAULTS) } else { 0 }
}

/// What [`Memory::map_as`] did with a page.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mapped {
    /// It has a copy (a zero page's too).
    Copy,
    /// It has none.
    Not,
    /// It has none: a page of zeros left so ([`Zeros::Left`]).
    Left,
}

/// Whether title memory `from..to` of `page` is all zeros (memory that is not
/// there reads as zeros).
fn title_zeros(page: u64, from: usize, to: usize) -> bool {
    let mut title = [0u8; PIECE];
    let mut at = from;
    while at < to {
        let n = (PIECE - at % PIECE).min(to - at);
        crate::host::copy_mapped(title.as_mut_ptr(), (page as usize * PAGE as usize + at) as *const u8, n, false);
        if !all_zeros(&title[..n]) {
            return false;
        }
        at += n;
    }
    true
}

/// Whether `bytes` are all zeros (64 at a time, ored).
fn all_zeros(bytes: &[u8]) -> bool {
    bytes.chunks(64).all(|c| c.iter().fold(0, |a, &b| a | b) == 0)
}

/// The words of the report on the zero pages ([`zero_page`]): those `held`
/// now and, since the last line, `counts` ([`Stats::zero`]).
fn zero_text(held: usize, counts: &[u64; 5]) -> String {
    format!(
        "; zero pages (VICTORY_BVH_ZERO_PAGE) {held} held now, since the last line {} made, {} given places of their own \
         ({} found none), {} given back by aging (VICTORY_BVH_AGING) and {} pages of zeros left without a copy by it",
        counts[0], counts[1], counts[2], counts[3], counts[4]
    )
}

/// Whether title memory by address is in use (a shader came to it): before,
/// nothing the title lets go of is noted.
static IN_USE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Ranges of title memory the title unmapped or freed since the last frame
/// (`[at, at + len)`; no length: the allocation at `at`).
static LET_GO: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// The title is about to unmap or free `[at, at + len)` (no length: the
/// allocation at `at`). The pages held for it that are not committed memory
/// any more when the next frame begins are given back: nothing of the title's
/// is there, and its next memory there comes in as a fault would. (A view
/// mapped again at once, as when views are joined, is committed by then and
/// its page stays; what it holds comes in as the title's writes do.)
///
/// Called with the runtime's locks held: this takes no lock but its own.
pub(crate) fn title_let_go(at: usize, len: usize) {
    if !IN_USE.load(std::sync::atomic::Ordering::Relaxed) || (len != 0 && at.saturating_add(len) as u64 <= 1 << 32) {
        return;
    }
    let mut ranges = LET_GO.lock().unwrap_or_else(|e| e.into_inner());
    ranges.push((at as u64, len as u64));
    // (No frame for long, as while the title loads: what follows each other
    // is one range.)
    if ranges.len() >= 1 << 16 {
        coalesce(&mut ranges);
    }
}

/// Ranges that overlap or follow each other made one; allocations (no
/// length) once each.
fn coalesce(ranges: &mut Vec<(u64, u64)>) {
    ranges.sort_unstable();
    ranges.dedup();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for &(at, len) in ranges.iter() {
        match out.last_mut() {
            Some(last) if len != 0 && last.1 != 0 && at <= last.0 + last.1 => last.1 = last.1.max(at + len - last.0),
            _ => out.push((at, len)),
        }
    }
    *ranges = out;
}

/// The held pages (in `sorted`) that [`title_let_go`]'s range `[at, at +
/// len)` lets go: those in it that `committed` says are not committed memory
/// any more. With no length, the allocation at `at`, whose end is not known
/// once it is free: the held pages from `at` on up to the first that is
/// committed (another allocation's).
fn let_go_pages(sorted: &std::collections::BTreeSet<u64>, at: u64, len: u64, committed: impl Fn(u64) -> bool) -> Vec<u64> {
    let first = at / PAGE;
    if len == 0 {
        return sorted.range(first..).copied().take_while(|&page| !committed(page)).collect();
    }
    let last = (at + len - 1) / PAGE;
    sorted.range(first..=last).copied().filter(|&page| !committed(page)).collect()
}
/// Frames over which every page is looked at once.
const SWEEP: usize = 128;

/// What a draw or dispatch does with title memory by address.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Use {
    Reads,
    /// Stores by address, as the structure builder; `back`: its results in
    /// small title buffers come back.
    Builds { back: bool },
}

/// A page of title memory in an arena.
struct Held {
    /// Where in the arena's memory, and the arena's place in `copies`.
    at: usize,
    copy: usize,
    /// The write-watch asking after which it was last taken (0: never).
    taken: u64,
    /// The frame it was last looked at in, and the one it came in.
    looked: u64,
    born: u64,
    /// Packed structures that have bytes in it, and whether it is held for
    /// them alone.
    owners: u32,
    theirs: bool,
    /// Taken because a shader found it without a copy; after the first
    /// [`BOUND_BEFORE`] taken so ([`late_shown`]).
    fault: bool,
    late: bool,
    /// A zero page ([`zero_page`]): `at` and `copy` are the place of zeros
    /// all of them share, read-only.
    zero: bool,
}

/// A packed structure the builder came to.
struct Packed {
    /// The frame it last did.
    frame: u64,
    len: u64,
    /// Its first two dwords in title memory.
    header: u64,
}

struct Memory {
    /// The CPU's entries (number, offset), and the copy shaders read.
    directory: (*mut u32, Arc<Shadow>),
    faults: (ID3D12Resource, *mut u32, u64),
    /// Copy `n` is `copies[n - 1]`.
    copies: Vec<Arc<Shadow>>,
    /// Places of title buffers' copies among `copies`.
    numbers: HashMap<usize, usize>,
    /// Arenas: place in `copies`, address.
    arenas: Vec<(usize, usize)>,
    /// By title page, and their numbers in order.
    pages: HashMap<u64, Held>,
    sorted: std::collections::BTreeSet<u64>,
    /// Their numbers in the order they came, with the frame each came in (one
    /// given back and taken again is there twice, the first no longer its
    /// own), and where the sweep is.
    order: Vec<(u64, u64)>,
    sweep: usize,
    /// Windows of title memory itself ([`Memory::map`]).
    windows: usize,
    /// Packed structures the builder came to: the frame it last did.
    packed: HashMap<u64, Packed>,
    /// Their addresses in the order they came, and where the sweep is.
    packed_order: Vec<u64>,
    packed_sweep: usize,
    /// Places of pages that are free: the copy, the address in the arena.
    free: Vec<(usize, usize)>,
    /// The place of zeros the zero pages share ([`zero_page`]): the copy, the
    /// address; made for the first. And the zero pages, by the frame they
    /// came in (the oldest first) and their numbers.
    zero_place: Option<(usize, usize)>,
    zero_pages: std::collections::BTreeSet<(u64, u64)>,
    /// Copies of title buffers the builder may store in.
    open: std::collections::HashSet<usize>,
    /// Pages taken from faults that are held, and how many were taken in all.
    faulted: usize,
    faults_taken: u64,
    /// Pages given a copy for faults in all, as the bound before counted them
    /// (those of title buffers too).
    faults_mapped: u64,
    /// What the title let go of before this frame ([`Memory::let_go`]).
    let_go_due: Vec<(u64, u64)>,
    /// Whether the late pages are shown ([`late_shown`]), since which frame,
    /// and the pages left without a copy since then.
    shown: bool,
    shown_since: u64,
    left_since: u64,
    /// Per host view heap (by address): the first slot of its run, and how
    /// many copies have their view there.
    heaps: HashMap<usize, (u32, u32)>,
    /// The frame the faults were last read in.
    frame: u64,
    /// Pages asked for this frame that are not the title's memory.
    refused: std::collections::HashSet<u64>,
    /// The counters of diagnostic translations when last read, and how many
    /// of their notes are logged.
    counters_seen: Vec<u32>,
    notes_logged: u32,
    stats: Stats,
    #[cfg(feature = "diagnostics")]
    dump: dump::Dump,
    #[cfg(feature = "diagnostics")]
    trace: trace::Trace,
}

/// Since the last report.
#[derive(Default)]
struct Stats {
    from: Option<(std::time::Instant, u64)>,
    uses: [u64; 2],
    faults: u64,
    unknown: u64,
    back: u64,
    /// Pages looked at, bytes that changed, packed structures sent.
    looked: u64,
    changed: u64,
    packed: u64,
    packed_bytes: u64,
    gone: u64,
    /// Of them, replaced by another one at the same address.
    replaced: u64,
    /// Pages that came for an address in constants, a written view, another
    /// view, a structure named in upload memory.
    came: [u64; 4],
    micros: u64,
    /// Pages found without a copy that were left so because of the bounds on
    /// pages taken from faults, and the different pages faulted.
    left: u64,
    distinct: std::collections::HashSet<u64>,
    /// Pages faulted in memory that is not committed (stray pointers).
    stray: u64,
    /// Pages given back because the title unmapped or freed their memory, and
    /// of those taken from faults.
    let_go: u64,
    let_go_faults: u64,
    /// Pages taken from faults, and of every fourth of them those whose title
    /// memory was zeros (a walk through a structure that is not right) and
    /// how many were looked at.
    taken: u64,
    zeros: [u64; 2],
    /// Zero pages ([`zero_page`]) made, given places of their own, of those
    /// that found none, given back by aging ([`aging`]), and pages of zeros
    /// faulted that aging left without a copy.
    zero: [u64; 5],
    /// Of diagnostic translations ([`MEMORY_COUNTERS`]), by program: what
    /// came to its first three counters, and the fourth as last read (a
    /// maximum so far).
    counted: Vec<[u64; 4]>,
    /// Of the pages faulted, those the counts above do not say, by
    /// [`Noted`], and of them all those below 4 GiB (diagnostics builds).
    #[cfg(feature = "diagnostics")]
    noted: [u64; 6],
    #[cfg(feature = "diagnostics")]
    noted_low: u64,
}

/// What became of a page shaders noted without a copy where the report's
/// other counts (left, stray, taken) do not say it (diagnostics builds):
/// with them, each page faulted is counted once.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Noted {
    /// It had a copy by the time the notes were read.
    Had,
    /// Given a copy that is no place of ours: its title buffer's, or a
    /// window's.
    Theirs,
    /// Below 4 GiB, where no page is given a copy.
    Low,
    /// The directory's last entry, which addresses past the directory read.
    End,
    /// Turned down ([`Memory::possible`]): not committed whole, or not the
    /// title's memory whose writes are watched.
    TurnedDown,
    /// No copy or place was found for it: its title buffer's copy was not
    /// there or could not be numbered, or no window or arena place was left.
    NoPlace,
}

/// Why [`Memory::map`] gave no copy to a page noted without one: the tests
/// of [`Memory::possible`] in their order (`refused`: the page is in this
/// frame's list of those it turned down), then what comes after them.
#[cfg(feature = "diagnostics")]
fn unmapped(page: u64, refused: bool) -> Noted {
    if page < 0x1_0000 {
        Noted::Low
    } else if page >= u64::from(MEMORY_PAGES) - 1 {
        Noted::End
    } else if refused {
        Noted::TurnedDown
    } else {
        Noted::NoPlace
    }
}

/// The report's words for what became of the pages that had no copy, a
/// frame (diagnostics builds): those taken, the [`Noted`] classes and,
/// of all of them, those below 4 GiB.
#[cfg(feature = "diagnostics")]
fn noted_text(noted: &[u64; 6], taken: u64, low: u64, frames: f64) -> String {
    let n = |class: Noted| noted[class as usize] as f64 / frames;
    format!(
        "; of the pages that had no copy, a frame {:.1} were taken, {:.1} given their title buffer's or a window's copy, \
         {:.1} had one by then, {:.1} lay below 4 GiB, {:.1} at the directory's end, {:.1} were turned down, \
         {:.1} found no copy or place, and the rest were left or stray (of them all, {:.1} below 4 GiB)",
        taken as f64 / frames,
        n(Noted::Theirs),
        n(Noted::Had),
        n(Noted::Low),
        n(Noted::End),
        n(Noted::TurnedDown),
        n(Noted::NoPlace),
        low as f64 / frames
    )
}

// SAFETY: the mappings are of memory the struct owns; all access is under
// the mutex.
unsafe impl Send for Memory {}

static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);

/// What a draw binds.
pub(crate) struct Ready {
    pub(crate) directory: u64,
    pub(crate) faults: u64,
    /// The view heap slot of the null view; copy `n`'s view is `n` further.
    pub(crate) base: u32,
}

impl Memory {
    fn new() -> Option<Memory> {
        let host = host()?;
        let bytes = u64::from(MEMORY_PAGES) * 8;
        // Zeroed, and watched for writes as the title's memory is.
        let entries = crate::upload::reserve(bytes as usize)?;
        let directory = crate::shadow::by_address(entries as u64, bytes, false)?;
        crate::host::name(&directory.buffer, || "title memory by address: directory".into());
        // (With the counters and notes of diagnostic translations after the
        // faults' notes.)
        let (faults, data) = host.shared_buffer(u64::from(MEMORY_FAULTS + MEMORY_COUNTERS + MEMORY_NOTES) * 4)?;
        crate::host::name(&faults, || "title memory by address: faults".into());
        // SAFETY: a fresh mapping of at least that many bytes.
        unsafe { std::ptr::write_bytes(data, 0, (MEMORY_FAULTS + MEMORY_COUNTERS + MEMORY_NOTES) as usize * 4) };
        // SAFETY: a live buffer.
        let gpu = unsafe { faults.GetGPUVirtualAddress() };
        tracing::info!("title memory by address: a shader reads or writes through raw addresses");
        IN_USE.store(true, std::sync::atomic::Ordering::Relaxed);
        Some(Memory {
            directory: (entries as *mut u32, directory),
            faults: (faults, data.cast::<u32>(), gpu),
            copies: Vec::new(),
            numbers: HashMap::new(),
            arenas: Vec::new(),
            pages: HashMap::new(),
            sorted: Default::default(),
            order: Vec::new(),
            sweep: 0,
            windows: 0,
            packed: HashMap::new(),
            packed_order: Vec::new(),
            packed_sweep: 0,
            free: Vec::new(),
            zero_place: None,
            zero_pages: Default::default(),
            open: Default::default(),
            faulted: 0,
            faults_taken: 0,
            faults_mapped: 0,
            let_go_due: Vec::new(),
            shown: true,
            shown_since: 0,
            left_since: 0,
            heaps: HashMap::new(),
            frame: u64::MAX,
            refused: Default::default(),
            counters_seen: vec![0; MEMORY_COUNTERS as usize],
            notes_logged: 0,
            stats: Stats::default(),
            #[cfg(feature = "diagnostics")]
            dump: Default::default(),
            #[cfg(feature = "diagnostics")]
            trace: Default::default(),
        })
    }

    /// The directory's entry of `page`.
    fn entry(&self, page: u64) -> *mut u32 {
        debug_assert!(page < u64::from(MEMORY_PAGES));
        // SAFETY: inside the directory.
        unsafe { self.directory.0.add(page as usize * 2) }
    }

    /// The place in `copies` of the copy that holds `page`, if one does.
    fn copy_of(&self, page: u64) -> Option<usize> {
        if page >= u64::from(MEMORY_PAGES) {
            return None;
        }
        // SAFETY: an entry of the directory.
        ((unsafe { self.entry(page).read() } & !MEMORY_READ_ONLY) as usize).checked_sub(1)
    }

    /// Whether `page` can be given a place: in the directory, not turned down
    /// this frame, and the title's GPU memory. (A shader's pointer, or a
    /// constant taken for an address, may be anything.)
    fn possible(&mut self, page: u64) -> bool {
        // Not the last entry: addresses past the directory read it, and it
        // stays empty.
        if page < 0x1_0000 || page >= u64::from(MEMORY_PAGES) - 1 || self.refused.contains(&page) {
            return false;
        }
        let at = (page * PAGE) as usize;
        let ours = crate::texture::committed(at as *const u8, PAGE as usize)
            && crate::watch::writes(at, at + PAGE as usize, true).is_some();
        if !ours {
            self.refused.insert(page);
            self.stats.unknown += 1;
        }
        ours
    }

    /// Gives a copy a number, if one is left.
    fn number(&mut self, shadow: Arc<Shadow>) -> Option<usize> {
        let key = Arc::as_ptr(&shadow) as usize;
        if let Some(&n) = self.numbers.get(&key) {
            return Some(n);
        }
        if self.copies.len() >= COPIES as usize {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(COPIES, "title memory by address: no number left for another copy; its pages read zeros"));
            return None;
        }
        // SAFETY: a live buffer.
        let flags = unsafe { shadow.buffer.GetDesc() }.Flags;
        if flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
            return None;
        }
        self.copies.push(shadow);
        let n = self.copies.len() - 1;
        self.numbers.insert(key, n);
        Some(n)
    }

    /// Gives `page` a place, if it has none and the memory is the title's;
    /// whether it has one then. A zero page ([`zero_page`]) gets a place of
    /// its own.
    fn map(&mut self, page: u64) -> bool {
        self.map_as(page, Zeros::Placed) == Mapped::Copy
    }

    /// [`Memory::map`], where a page that would take a place in an arena and
    /// whose title memory is all zeros is held as `zeros` says (a page taken
    /// from a fault).
    fn map_as(&mut self, page: u64, zeros: Zeros) -> Mapped {
        // (Named for anything else: the builder may store there, through a
        // view it is given.)
        if zeros == Zeros::Placed && self.pages.get(&page).is_some_and(|h| h.zero) {
            self.promote(page, false);
        }
        if self.copy_of(page).is_some() || self.unhide(page) {
            return Mapped::Copy;
        }
        if !self.possible(page) {
            return Mapped::Not;
        }
        let start = page * PAGE;
        if crate::shadow::in_buffer(start, PAGE).is_some() {
            let Some(shadow) = crate::shadow::find(start, PAGE) else {
                return Mapped::Not;
            };
            let fresh = !self.numbers.contains_key(&(Arc::as_ptr(&shadow) as usize));
            let Some(n) = self.number(shadow.clone()) else {
                return Mapped::Not;
            };
            // Every page the copy holds whole, not only the one asked for.
            // shortcut: a page of a title buffer inside this one that has a
            // copy of its own is given this copy too.
            if fresh {
                let (first, len) = shadow.span();
                let mut at = first.next_multiple_of(PAGE);
                while at + PAGE <= first + len && at / PAGE < u64::from(MEMORY_PAGES) - 1 {
                    let entry = self.entry(at / PAGE);
                    // SAFETY: an entry of the directory.
                    if unsafe { entry.read() } == 0 {
                        close(entry, n, at - first);
                    }
                    at += PAGE;
                }
            }
            // SAFETY: as above.
            if unsafe { self.entry(page).read() } == 0 {
                close(self.entry(page), n, start - shadow.span().0);
            }
            return Mapped::Copy;
        }
        // Small title buffers in it: what the builder stores in them comes
        // back, so title memory itself.
        if self.windows < WINDOWS && crate::shadow::small_buffer_in(start, PAGE, BACK) {
            if let Some(shadow) = crate::shadow::by_address(start, PAGE, false)
                && let Some(n) = self.number(shadow)
            {
                self.windows += 1;
                fill(self.entry(page), n, 0);
                return Mapped::Copy;
            }
            return Mapped::Not;
        }
        // A page of zeros from a fault: no place of its own.
        if zeros != Zeros::Placed {
            // (The asking first: a write after it is seen at the next look.)
            let now = crate::watch::writes(start as usize, (start + PAGE) as usize, true).map_or(1, |a| a.0);
            if title_zeros(page, 0, PAGE as usize) {
                if zeros == Zeros::Left {
                    self.stats.zero[4] += 1;
                    return Mapped::Left;
                }
                if self.hold_zero(page, now) {
                    return Mapped::Copy;
                }
            }
        }
        if self.held() >= MOST {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(MOST, "title memory by address: no more pages are taken; others read zeros"));
            return Mapped::Not;
        }
        if let Some((copy, at)) = self.free.pop() {
            self.hold(page, at, copy);
            return Mapped::Copy;
        }
        if !self.another() {
            return Mapped::Not;
        }
        let Some((copy, at)) = self.free.pop() else {
            return Mapped::Not;
        };
        self.hold(page, at, copy);
        Mapped::Copy
    }

    /// Another arena's pages.
    fn another(&mut self) -> bool {
        let Some(at) = crate::upload::reserve(arena() as usize) else {
            return false;
        };
        let Some(n) = crate::shadow::by_address(at as u64, arena(), true).and_then(|s| self.number(s)) else {
            return false;
        };
        self.arenas.push((n, at));
        // The lowest first.
        self.free.extend((0..(arena() / PAGE) as usize).rev().map(|i| (n, at + i * PAGE as usize)));
        true
    }

    /// `page` is held at `at` in the arena that is `copy`.
    fn hold(&mut self, page: u64, at: usize, copy: usize) {
        let held = Held { at, copy, taken: 0, looked: u64::MAX, born: self.frame, owners: 0, theirs: false, fault: false, late: false, zero: false };
        self.pages.insert(page, held);
        self.sorted.insert(page);
        self.order.push((page, self.frame));
        fill(self.entry(page), copy, at as u64 - self.copies[copy].span().0);
    }

    /// Pages held in places of their own, and the place of zeros: the zero
    /// pages ([`zero_page`]) hold none.
    fn held(&self) -> usize {
        self.pages.len() - self.zero_pages.len() + usize::from(self.zero_place.is_some())
    }

    /// `page`'s entry shows it as `held` says: its place, or the place of
    /// zeros read-only for a zero page.
    fn point(&self, page: u64, held: &Held) {
        let offset = held.at as u64 - self.copies[held.copy].span().0;
        if held.zero {
            close(self.entry(page), held.copy, offset);
        } else {
            fill(self.entry(page), held.copy, offset);
        }
    }

    /// The place of zeros the zero pages share, made for the first.
    fn zero_place(&mut self) -> Option<(usize, usize)> {
        if self.zero_place.is_none() {
            let (copy, at) = match self.free.pop() {
                Some(place) => place,
                None => {
                    if !self.another() {
                        return None;
                    }
                    self.free.pop()?
                }
            };
            // (A place given back has another page's bytes, on the card too.)
            // SAFETY: a page of an arena of ours, under the mutex.
            unsafe { std::ptr::write_bytes(at as *mut u8, 0, PAGE as usize) };
            let base = at - self.copies[copy].span().0 as usize;
            self.copies[copy].resend(base, base + PAGE as usize);
            self.zero_place = Some((copy, at));
        }
        self.zero_place
    }

    /// `page`, whose title memory was all zeros at the asking `taken`, is
    /// held as a zero page; whether it is (the place of zeros needs a place
    /// the first time).
    fn hold_zero(&mut self, page: u64, taken: u64) -> bool {
        let Some((copy, at)) = self.zero_place() else { return false };
        let held = Held { at, copy, taken: taken.max(1), looked: self.frame, born: self.frame, owners: 0, theirs: false, fault: false, late: false, zero: true };
        self.point(page, &held);
        self.pages.insert(page, held);
        self.sorted.insert(page);
        self.order.push((page, self.frame));
        self.zero_pages.insert((self.frame, page));
        self.stats.zero[0] += 1;
        true
    }

    /// The zero page `page` gets a place of its own, whose bytes it takes at
    /// its next look as a new page does (`submitted`: at a submission, where
    /// only a place there is already will do, and the caller takes them);
    /// whether it has one. With no place left it stays a zero page.
    fn promote(&mut self, page: u64, submitted: bool) -> bool {
        if !self.pages.get(&page).is_some_and(|h| h.zero) {
            return false;
        }
        let place = if self.held() >= MOST {
            None
        } else {
            match self.free.pop() {
                Some(place) => Some(place),
                None if !submitted && self.another() => self.free.pop(),
                None => None,
            }
        };
        let Some((copy, at)) = place else {
            self.stats.zero[2] += 1;
            return false;
        };
        // Zeros in its place first, as it had them, on the card too: a place
        // given back has another page's bytes, and not every caller takes the
        // title's at once.
        // SAFETY: a page of an arena of ours, under the mutex.
        unsafe { std::ptr::write_bytes(at as *mut u8, 0, PAGE as usize) };
        let base = at - self.copies[copy].span().0 as usize;
        self.copies[copy].resend(base, base + PAGE as usize);
        let held = self.pages.get_mut(&page).expect("a zero page");
        (held.zero, held.copy, held.at, held.taken, held.looked) = (false, copy, at, 0, u64::MAX);
        let (born, hidden) = (held.born, held.late && !self.shown);
        self.zero_pages.remove(&(born, page));
        // (A late page hidden stays so: [`Memory::unhide`] shows it.)
        if !hidden {
            fill(self.entry(page), copy, at as u64 - self.copies[copy].span().0);
            if submitted {
                crate::watch::wrote(self.entry(page) as usize, 8);
            }
        }
        self.stats.zero[1] += 1;
        true
    }

    /// The zero pages from a phase of [`zero_page`] on get places of their
    /// own and their bytes while it is off (in-run A/B), [`FAULTS`] a frame,
    /// the oldest first: off is the way before.
    fn follow_zero_switch(&mut self, on: bool) {
        if on || self.zero_pages.is_empty() {
            return;
        }
        let pages: Vec<u64> = self.zero_pages.iter().take(FAULTS).map(|z| z.1).collect();
        for page in pages {
            if !self.promote(page, false) {
                break;
            }
            self.bring(page, page + 1);
        }
    }

    /// The zero pages at a new frame, with the zero page `on` and aging
    /// `aging` (the switches' values): those of a phase of it on get their
    /// places while it is off, and aging gives back what its line says.
    fn zero_frame(&mut self, on: bool, aging: bool) {
        self.follow_zero_switch(on);
        if aging {
            self.age(to_age(self.held(), self.zero_pages.len()));
        }
    }

    /// Aging ([`aging`]): the `n` oldest zero pages no packed structure has
    /// bytes in are given back. (A ray that meets one again reads zeros, as
    /// there, and its fault notes it. One a packed structure owns stays: a
    /// submission takes that structure's bytes only into pages held, and it
    /// is not placed again while it is known, so its next bytes would be
    /// missed until a fault in a later frame.)
    fn age(&mut self, n: usize) {
        let pages: Vec<u64> =
            self.zero_pages.iter().filter(|z| self.pages.get(&z.1).is_some_and(|h| h.owners == 0)).take(n).map(|z| z.1).collect();
        for page in pages {
            self.give_back(page);
            self.stats.zero[3] += 1;
        }
    }

    /// Shows `page` if it is held and hidden ([`late_shown`]): what else
    /// comes to it (a view the builder writes, a packed structure) took it
    /// with the bound before too. Whether it was.
    fn unhide(&mut self, page: u64) -> bool {
        if self.shown {
            return false;
        }
        let Some(held) = self.pages.get_mut(&page).filter(|h| h.late) else { return false };
        held.late = false;
        self.point(page, &self.pages[&page]);
        true
    }

    /// The late pages shown or hidden as [`late_shown`] says now; a line
    /// says what the frames since the last change left without a copy.
    fn follow_switch(&mut self) {
        let shown = late_shown();
        if shown == self.shown {
            return;
        }
        let mut changed = 0usize;
        for (&page, held) in &self.pages {
            if !held.late {
                continue;
            }
            let entry = self.entry(page);
            if shown {
                self.point(page, held);
            } else {
                // SAFETY: an entry of the directory, under the mutex.
                unsafe { entry.write_volatile(0) };
            }
            crate::watch::wrote(entry as usize, 8);
            changed += 1;
        }
        let frames = self.frame.saturating_sub(self.shown_since).max(1);
        tracing::info!(
            frame = self.frame,
            changed,
            "title memory by address: the pages taken from faults after the first {BOUND_BEFORE} {} \
             (VICTORY_BVH_FAULTS_LATE); while they were {}, {:.1} pages a frame were left without a copy ({} frames)",
            if shown { "are shown" } else { "are hidden" },
            if self.shown { "shown" } else { "hidden" },
            self.left_since as f64 / frames as f64,
            frames
        );
        (self.shown, self.shown_since, self.left_since) = (shown, self.frame, 0);
    }

    /// `page`'s place in its arena is given back: the page has no copy from
    /// here on (what a shader reads there is zeros, and the fault brings the
    /// title's memory in again).
    fn give_back(&mut self, page: u64) -> Option<Held> {
        let held = self.pages.remove(&page)?;
        self.sorted.remove(&page);
        // (The place of zeros is no zero page's own.)
        if held.zero {
            self.zero_pages.remove(&(held.born, page));
        } else {
            self.free.push((held.copy, held.at));
        }
        self.faulted -= usize::from(held.fault);
        // SAFETY: an entry of the directory, under the mutex.
        unsafe { self.entry(page).write_volatile(0) };
        Some(held)
    }

    /// The packed structure at `address` is gone: the pages it alone had are
    /// given back.
    fn gone(&mut self, address: u64) {
        let Some(packed) = self.packed.remove(&address) else { return };
        for page in address / PAGE..=(address + packed.len - 1) / PAGE {
            let Some(held) = self.pages.get_mut(&page) else { continue };
            held.owners = held.owners.saturating_sub(1);
            if held.owners == 0 && held.theirs {
                self.give_back(page);
            }
        }
        self.stats.gone += 1;
    }

    /// The packed structure at `address` gave way to another one at the same
    /// address ([`Memory::land`]): as [`Memory::gone`], but its pages stay
    /// where they are, and the new structure of `len` bytes takes them as they
    /// are (`VICTORY_BVH_KEEP_REPLACED=0`: given back, as before). Those past
    /// its end are given back as ever.
    ///
    /// Given back and placed again they would go to other places in the
    /// arenas, while the submission that lands the new structure has asked
    /// the write watch already: the card's directory would still name the old
    /// places when the builder unpacks the new structure there, and its
    /// packed bytes would go up to the new ones, where nothing unpacks them
    /// again; rays then walk packed bytes as nodes. VIctory-NVIDIA 49269a7,
    /// MJ26 792c4c1a (there, on our card: +5 fps).
    fn replaced(&mut self, address: u64, len: u64) {
        self.stats.replaced += 1;
        if !keep_replaced() {
            return self.gone(address);
        }
        let Some(packed) = self.packed.remove(&address) else { return };
        let last = (address + len - 1) / PAGE;
        for page in address / PAGE..=(address + packed.len - 1) / PAGE {
            let Some(held) = self.pages.get_mut(&page) else { continue };
            held.owners = held.owners.saturating_sub(1);
            if held.owners == 0 && held.theirs && page > last {
                self.give_back(page);
            }
        }
        self.stats.gone += 1;
    }

    /// The pages of the ranges the title let go of before the last frame
    /// began ([`title_let_go`]) that are not committed memory now are given
    /// back. (A frame later: views are unmapped and mapped again on the
    /// title's threads, and one looked at in between is not committed.)
    fn let_go(&mut self) {
        let mut ranges = std::mem::take(&mut *LET_GO.lock().unwrap_or_else(|e| e.into_inner()));
        std::mem::swap(&mut ranges, &mut self.let_go_due);
        if ranges.is_empty() || self.sorted.is_empty() {
            return;
        }
        coalesce(&mut ranges);
        let committed = |page: u64| crate::texture::committed((page * PAGE) as *const u8, PAGE as usize);
        for (at, len) in ranges {
            for page in let_go_pages(&self.sorted, at, len, committed) {
                if let Some(held) = self.give_back(page) {
                    self.stats.let_go += 1;
                    self.stats.let_go_faults += u64::from(held.fault);
                }
            }
        }
    }

    /// Whether the packed structure at `address` is still in title memory.
    fn there(&self, address: u64) -> bool {
        let mut header = [0u8; 8];
        crate::texture::committed(address as *const u8, 8) && {
            crate::host::copy_mapped(header.as_mut_ptr(), address as *const u8, 8, false);
            self.packed.get(&address).is_some_and(|p| p.header == u64::from_le_bytes(header))
        }
    }

    /// Looks at some of the pages and packed structures again.
    fn look_again(&mut self) {
        for _ in 0..self.order.len().div_ceil(SWEEP) {
            self.sweep = (self.sweep + 1) % self.order.len();
            let (page, born) = self.order[self.sweep];
            if self.pages.get(&page).is_some_and(|h| h.born == born) {
                self.bring(page, page + 1);
            } else {
                self.order.swap_remove(self.sweep);
                if self.order.is_empty() {
                    break;
                }
            }
        }
        for _ in 0..self.packed_order.len().div_ceil(SWEEP) {
            self.packed_sweep = (self.packed_sweep + 1) % self.packed_order.len();
            let address = self.packed_order[self.packed_sweep];
            if !self.packed.contains_key(&address) {
                self.packed_order.swap_remove(self.packed_sweep);
                if self.packed_order.is_empty() {
                    break;
                }
            } else if !self.there(address) {
                self.gone(address);
            }
        }
    }

    /// A dispatch of the builder was given `address` to write: if it is in a
    /// title buffer's copy, stores by address reach that from here on.
    fn opens(&mut self, address: u64) {
        let Some(n) = self.map(address / PAGE).then(|| self.copy_of(address / PAGE)).flatten() else {
            return;
        };
        if self.pages.contains_key(&(address / PAGE)) || !self.open.insert(n) {
            return;
        }
        // (Its pages hold what the CPU writes beside the builder's scratch.)
        self.copies[n].keep_stores();
        let (first, len) = self.copies[n].span();
        tracing::info!(
            start = format_args!("{first:#x}"),
            len,
            "title memory by address: the structure builder may store in a title buffer"
        );
        for page in first.div_ceil(PAGE)..(first + len) / PAGE {
            if self.copy_of(page) == Some(n) {
                fill(self.entry(page), n, page * PAGE - first);
            }
        }
    }

    /// [`Memory::map`] of the pages of `[address, address + len)`, up to the
    /// first that is not the title's, and what the title wrote there since
    /// they were taken goes into the arenas.
    fn ready(&mut self, address: u64, len: u64) {
        let first = address / PAGE;
        let mut end = first;
        while end * PAGE < address + len && self.map(end) {
            end += 1;
        }
        self.bring(first, end);
    }

    /// Takes the pages `[first, end)` that are in arenas from title memory
    /// where it wrote them.
    fn bring(&mut self, first: u64, end: u64) {
        // Once a frame: the builder names the same pages list after list.
        let frame = self.frame;
        if !(first..end).any(|page| self.pages.get(&page).is_some_and(|h| h.looked != frame)) {
            return;
        }
        let started = std::time::Instant::now();
        let answer = crate::watch::writes((first * PAGE) as usize, (end * PAGE) as usize, true);
        for page in first..end {
            let Some(held) = self.pages.get_mut(&page) else {
                continue;
            };
            if held.looked == frame {
                continue;
            }
            held.looked = frame;
            self.stats.looked += 1;
            let wrote = answer
                .as_ref()
                .map(|(_, w)| w.binary_search_by_key(&(page as usize), |w| w.0).map_or(0, |i| w[i].1));
            let now = answer.as_ref().map_or(1, |a| a.0);
            let stale = held.taken == 0 || wrote.is_none_or(|w| w > held.taken);
            if !stale {
                continue;
            }
            // A zero page stays one while the title's bytes there are zeros;
            // else it gets a place of its own now and takes them as a page new
            // from a fault does.
            if held.zero {
                if title_zeros(page, 0, PAGE as usize) {
                    held.taken = now.max(1);
                    continue;
                }
                if !self.promote(page, false) {
                    continue;
                }
            }
            let Some(held) = self.pages.get_mut(&page) else { continue };
            held.looked = frame;
            let never = std::mem::replace(&mut held.taken, now.max(1)) == 0;
            let shadow = &self.copies[held.copy];
            let base = held.at - shadow.span().0 as usize;
            let mut title = [0u8; PIECE];
            let mut runs = Vec::new();
            // One pass over the page in records of 32 bytes that go over ours
            // where they differ (`VICTORY_PAGES_FAST`, in-run with
            // `VICTORY_AB`): title memory read once, no copy of it first; of
            // a record that differs only the dwords that differ are said
            // (what the card's copy has of the others may be newer, from
            // the card). A page not all there goes on as below (what is not
            // there reads as zeros), after the records it did.
            let mut done = Vec::new();
            if !never && crate::safecopy::on() && crate::toggled!("VICTORY_PAGES_FAST") {
                let mut masks = [0u8; PAGE as usize / 32];
                // SAFETY: a page of an arena of ours, under the mutex, that
                // nothing else touches meanwhile; title memory as a copy's
                // source; the copies are made here.
                let whole = unsafe { crate::safecopy::changed((page * PAGE) as *const u8, held.at as *mut u8, PAGE as usize / 32, &mut masks) };
                self.stats.changed += dword_runs(&masks, base, &mut done);
                if whole {
                    if shadow.own_side() {
                        shadow.changed_runs(done.into_iter());
                    }
                    continue;
                }
            }
            for piece in (0..PAGE as usize).step_by(PIECE) {
                let from = (page * PAGE) as usize + piece;
                // (Pages that are not there read as zeros.)
                crate::host::copy_mapped(title.as_mut_ptr(), from as *const u8, PIECE, false);
                // SAFETY: a page of an arena of ours, under the mutex.
                let ours = unsafe { std::slice::from_raw_parts_mut((held.at + piece) as *mut u8, PIECE) };
                let before = runs.len();
                self.stats.changed += merge(&title, ours, never, &mut runs) as u64 * 4;
                for run in &mut runs[before..] {
                    *run = (base + piece + run.0, base + piece + run.1);
                }
            }
            runs.append(&mut done);
            // (An arena whose memory is its copy's CPU side: what changed is
            // said here; else the copy's refresh finds it.)
            if !never && shadow.own_side() {
                shadow.changed_runs(runs.into_iter());
            }
            if never {
                shadow.resend(base, base + PAGE as usize);
            }
        }
        self.stats.micros += started.elapsed().as_micros() as u64;
    }

    /// The bytes of a packed structure title memory has at `address` by now,
    /// and its first two dwords.
    fn packed_at(&self, address: u64) -> Option<(u64, u64)> {
        if address & 0xFF != 0 {
            return None;
        }
        let mut header = [0u8; 8];
        crate::host::copy_mapped(header.as_mut_ptr(), address as *const u8, 8, false);
        let header = u64::from_le_bytes(header);
        Some((packed_len(header)?, header))
    }

    /// At the submission of a list whose builder dispatch was given `address`
    /// outside buffers, in the order of its copies: what title memory has
    /// there now goes up. When the dispatch is recorded it may not be there
    /// yet: the title's queue waits for its streaming. (Nothing is asked of
    /// the write watch here: the submission's asking stands.)
    fn land(&mut self, address: u64) {
        let page = address / PAGE;
        if !crate::texture::committed((page * PAGE) as *const u8, PAGE as usize) {
            return;
        }
        let Some((len, header)) = self.packed_at(address) else {
            // Anything else: what came since its page was first taken.
            for page in page..=(address + VIEW - 1) / PAGE {
                if self.pages.get(&page).is_some_and(|h| h.born + YOUNG >= self.frame) {
                    self.take(page, 0, PAGE as usize, false);
                }
            }
            return;
        };
        if let Some(known) = self.packed.get_mut(&address) {
            let soon = known.frame + AGAIN >= self.frame;
            known.frame = self.frame;
            if known.header == header && soon {
                return;
            }
            if known.header != header {
                self.replaced(address, len);
            }
        }
        let last = (address + len - 1) / PAGE;
        if !self.packed.contains_key(&address) {
            self.packed.insert(address, Packed { frame: self.frame, len, header });
            self.packed_order.push(address);
            for page in page..=last {
                let new = self.copy_of(page).is_none();
                if new && !self.place(page) {
                    continue;
                }
                if let Some(held) = self.pages.get_mut(&page) {
                    held.owners += 1;
                    held.theirs |= new;
                }
            }
            self.stats.packed_bytes += len;
        }
        for page in page..=last {
            let from = address.max(page * PAGE) - page * PAGE;
            let to = (address + len).min((page + 1) * PAGE) - page * PAGE;
            self.take(page, from as usize, to as usize, true);
        }
        self.stats.packed += 1;
    }

    /// A place in an arena for a page of committed title memory, at a
    /// submission: only one there is already (the list brings up the arenas
    /// it knew when it was recorded).
    fn place(&mut self, page: u64) -> bool {
        if page < 0x1_0000
            || page >= u64::from(MEMORY_PAGES) - 1
            || !crate::texture::committed((page * PAGE) as *const u8, PAGE as usize)
            || crate::shadow::in_buffer(page * PAGE, PAGE).is_some()
        {
            return false;
        }
        if self.unhide(page) {
            crate::watch::wrote(self.entry(page) as usize, 8);
            self.take(page, 0, PAGE as usize, true);
            return true;
        }
        let Some((copy, at)) = self.free.pop() else {
            return false;
        };
        self.hold(page, at, copy);
        crate::watch::wrote(self.entry(page) as usize, 8);
        self.take(page, 0, PAGE as usize, true);
        true
    }

    /// Bytes `from..to` of `page` from title memory into its arena's page, at
    /// a submission; `whole`: sent whether they differ from those last taken
    /// or not.
    fn take(&mut self, page: u64, from: usize, to: usize, whole: bool) {
        let Some(held) = self.pages.get(&page) else { return };
        // A zero page: nothing to take while the bytes are zeros; else a place
        // of its own, with all the page (its place had other bytes).
        if held.zero {
            if !title_zeros(page, from, to) && self.promote(page, true) {
                self.take(page, 0, PAGE as usize, true);
            }
            return;
        }
        let shadow = &self.copies[held.copy];
        let base = held.at - shadow.span().0 as usize;
        let mut title = [0u8; PIECE];
        let mut runs = Vec::new();
        let mut at = from;
        while at < to {
            let n = (PIECE - at % PIECE).min(to - at);
            crate::host::copy_mapped(title.as_mut_ptr(), (page as usize * PAGE as usize + at) as *const u8, n, false);
            // SAFETY: a page of an arena of ours, under the mutex.
            let ours = unsafe { std::slice::from_raw_parts_mut((held.at + at) as *mut u8, n) };
            if *ours != title[..n] {
                let before = runs.len();
                if n.is_multiple_of(4) && at.is_multiple_of(4) {
                    merge(&title[..n], ours, false, &mut runs);
                } else {
                    ours.copy_from_slice(&title[..n]);
                    runs.push((0, n));
                }
                for run in &mut runs[before..] {
                    *run = (base + at + run.0, base + at + run.1);
                }
                crate::watch::wrote(held.at + at, n);
            }
            at += n;
        }
        if whole {
            shadow.resend(base + from, base + to);
        } else if shadow.own_side() {
            shadow.changed_runs(runs.into_iter());
        }
    }

    /// The pages shaders found empty since the last frame, as the switches
    /// say ([`zero_page`], [`aging`]).
    fn take_faults(&mut self) {
        self.take_faults_as(zero_page(), aging());
    }

    /// [`Memory::take_faults`] with the zero page `zero_on` and aging
    /// `aging` (the switches' values, given so that a test can feed faults
    /// through either way).
    fn take_faults_as(&mut self, zero_on: bool, aging: bool) {
        self.take_counters();
        let mut pages = Vec::new();
        for i in 1..MEMORY_FAULTS as usize {
            // SAFETY: inside the faults' mapping; the GPU may be writing,
            // a number missed now is written again next frame.
            let at = unsafe { self.faults.1.add(i) };
            // SAFETY: as above.
            let page = unsafe { at.read_volatile() };
            if page != 0 {
                pages.push(u64::from(page));
                // SAFETY: as above.
                unsafe { at.write_volatile(0) };
            }
        }
        if pages.is_empty() {
            return;
        }
        pages.sort_unstable();
        let mut made = 0;
        let most = faults_most();
        for &page in &pages {
            self.stats.distinct.insert(page);
            #[cfg(feature = "diagnostics")]
            {
                self.stats.noted_low += u64::from(page < 0x1_0000);
            }
            if self.copy_of(page).is_some() {
                #[cfg(feature = "diagnostics")]
                {
                    self.stats.noted[Noted::Had as usize] += 1;
                }
                continue;
            }
            // Held and hidden ([`late_shown`]): left, as with the bound before.
            if self.pages.contains_key(&page) {
                self.stats.left += 1;
                self.left_since += 1;
                continue;
            }
            if !stray_faults_taken() && !crate::texture::committed((page * PAGE) as *const u8, 1) {
                self.stats.stray += 1;
                continue;
            }
            if made < FAULTS && may_take(self.held(), self.faulted, most, self.shown, self.faults_mapped) {
                let had = self.pages.len();
                let mapped = self.map_as(page, zeros_way(zero_on, aging, self.held()));
                if mapped == Mapped::Copy {
                    made += 1;
                    // (Counted as the bound before counted: every page given
                    // a copy, in a title buffer's too.)
                    let late = self.faults_mapped >= BOUND_BEFORE;
                    self.faults_mapped += 1;
                    // (A page of a title buffer has its copy: no place of ours.)
                    if self.pages.len() > had
                        && let Some(held) = self.pages.get_mut(&page)
                    {
                        (held.fault, held.late) = (true, late);
                        self.faulted += 1;
                        self.faults_taken += 1;
                        self.stats.taken += 1;
                    } else {
                        #[cfg(feature = "diagnostics")]
                        {
                            self.stats.noted[Noted::Theirs as usize] += 1;
                        }
                    }
                    self.bring(page, page + 1);
                    #[cfg(feature = "diagnostics")]
                    self.zeros(page);
                } else if mapped == Mapped::Not {
                    // (`possible` leaves a page it turns down in `refused`.)
                    #[cfg(feature = "diagnostics")]
                    {
                        self.stats.noted[unmapped(page, self.refused.contains(&page)) as usize] += 1;
                    }
                }
            } else {
                self.stats.left += 1;
                self.left_since += 1;
            }
        }
        self.stats.faults += pages.len() as u64;
        // The first frames that leave pages without a copy by the memory: all
        // of them, and which of them hold a packed structure's first bytes or
        // lie in a title buffer (to tell walked structures from stray
        // pointers).
        static WHOLE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if made < pages.len()
            && !may_take(self.held(), self.faulted, most, self.shown, self.faults_mapped)
            && WHOLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 3
        {
            let mut text = String::new();
            for &page in pages.iter().filter(|&&p| self.copy_of(p).is_none()) {
                let at = page * PAGE;
                let committed = crate::texture::committed(at as *const u8, PAGE as usize);
                let buffer = crate::shadow::in_buffer(at, 1).is_some();
                let packed = committed && self.packed_at(at).is_some();
                text += &format!(" {at:#x}{}{}{}", if committed { "" } else { "?" }, if buffer { "b" } else { "" }, if packed { "p" } else { "" });
            }
            tracing::warn!(frame = self.frame, "title memory by address: pages left without a copy by the bounds (?: not committed, b: in a title buffer, p: a packed structure there):{text}");
        }
        // Each is an access that read 0 or was dropped.
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let said = SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if said < 40 || said.is_multiple_of(100) {
            let some: Vec<String> = pages
                .iter()
                .step_by(pages.len().div_ceil(12))
                .map(|&p| format!("{:#x}", p * PAGE))
                .collect();
            tracing::warn!(
                frame = self.frame,
                pages = pages.len(),
                made,
                held = self.held(),
                ?some,
                "title memory by address: shaders touched pages that had no copy (those accesses read 0 or were dropped); those that are the title's are there now"
            );
        }
    }

    /// The counters diagnostic translations add to ([`MEMORY_COUNTERS`]
    /// dwords after the faults' notes, four a program: a count, the lanes
    /// that counted, the lanes, the most one lane counted), read each frame.
    /// The card is their only writer (a write of ours could meet the
    /// write-back of its cache), so what came is the difference from the last
    /// read.
    fn take_counters(&mut self) {
        let n = MEMORY_COUNTERS as usize;
        if self.stats.counted.len() < n / 4 {
            self.stats.counted.resize(n / 4, [0; 4]);
        }
        for k in 0..n {
            // SAFETY: inside the faults' mapping (made with the counters);
            // the card may be adding to it.
            let now = unsafe { self.faults.1.add(MEMORY_FAULTS as usize + k).read_volatile() };
            let came = now.wrapping_sub(self.counters_seen[k]);
            self.counters_seen[k] = now;
            let c = &mut self.stats.counted[k / 4][k % 4];
            if k % 4 == 3 {
                *c = (*c).max(u64::from(now));
            } else {
                *c += u64::from(came);
            }
        }
        // Their notes ([`MEMORY_NOTES`]), each logged once.
        let notes = self.faults.1.wrapping_add((MEMORY_FAULTS + MEMORY_COUNTERS) as usize);
        // SAFETY: inside the faults' mapping (made with the notes).
        let written = unsafe { notes.read_volatile() }.min(MEMORY_NOTES / 16 - 1);
        for n in self.notes_logged..written {
            let words: Vec<String> = (0..16)
                // SAFETY: as above; note `n` is dwords 1 + 16n to 16n + 16.
                .map(|k| format!("{:08x}", unsafe { notes.add(1 + 16 * n as usize + k).read_volatile() }))
                .collect();
            tracing::info!("title memory by address: note {n} of a diagnostic translation: {}", words.join(" "));
        }
        self.notes_logged = self.notes_logged.max(written);
        // The switches of translated programs this frame (in-run with
        // `VICTORY_AB`): whether structure walks that go round run on to the
        // loop limit (`VICTORY_WALK_CYCLES=0`), whether a box node's second
        // half has a look of its own in its first half's page too
        // (`VICTORY_NODE_HALVES=0`), whether a box node's second half is read
        // without the loop over the lanes' copies when the wave's lanes all
        // read one copy (`VICTORY_COPY_PEEL=0`: in the loop), whether nodes
        // are read 16 bytes a load where they lie on 16 bytes in their copy
        // (`VICTORY_NODE_B128=1`), whether loads of title memory by address
        // of two to four dwords go through that loop (`VICTORY_FLAT_COPY=1`).
        // The last two are off unless asked for, and their code is not in the
        // translations then (`victory_shader::emit::node_b128`, `flat_copy`):
        // in the shader lab the title's walks read their copies a dword a
        // load all the same, and with the loads by address through the loop
        // they took 24 more VGPRs, and two waves of twelve fewer.
        let mut switches = 0;
        if !crate::toggled!("VICTORY_WALK_CYCLES") {
            switches |= SWITCH_WALKS_RUN_ON;
        }
        if !crate::toggled!("VICTORY_NODE_HALVES") {
            switches |= SWITCH_HALVES_LOOK;
        }
        if crate::toggled!("VICTORY_COPY_PEEL") {
            switches |= SWITCH_COPY_PEEL;
        }
        static B128: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if asked_for("VICTORY_NODE_B128", &B128) {
            switches |= SWITCH_NODE_B128;
        }
        static FLAT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if asked_for("VICTORY_FLAT_COPY", &FLAT) {
            switches |= SWITCH_FLAT_COPY;
        }
        // SAFETY: inside the faults' mapping (made with the notes).
        unsafe { self.faults.1.add(MEMORY_SWITCHES as usize).write_volatile(switches) };
    }

    /// Of every fourth page taken from a fault, whether the title memory it
    /// took was all zeros (counted in the report): a walk through a structure
    /// that is not right comes to memory nothing was written to.
    #[cfg(feature = "diagnostics")]
    fn zeros(&mut self, page: u64) {
        if !self.stats.taken.is_multiple_of(4) {
            return;
        }
        let Some(held) = self.pages.get(&page) else { return };
        // SAFETY: a page of an arena of ours, under the mutex; `bring` just
        // took the title's bytes into it.
        let ours = unsafe { std::slice::from_raw_parts(held.at as *const u64, PAGE as usize / 8) };
        self.stats.zeros[0] += u64::from(ours.iter().all(|&w| w == 0));
        self.stats.zeros[1] += 1;
    }

    /// The structures named in a list's upload memory around `address`
    /// (instances of a top-level build: a structure's address is their last
    /// 8 bytes): the first page of each.
    fn named_in_upload(&mut self, address: u64) {
        let Some((from, len)) = crate::upload::block(address as usize) else {
            return;
        };
        // SAFETY: the block is handed out and stays mapped; the title wrote
        // it before it recorded the dispatch.
        let words = unsafe { std::slice::from_raw_parts(from as *const u64, len / 8) };
        let mut seen = std::collections::HashSet::new();
        for &word in words {
            if word & 0xFF == 0 && (1 << 32..1 << 37).contains(&word) && seen.insert(word / PAGE) && self.map(word / PAGE) {
                let page = word / PAGE;
                self.bring(page, page + 1);
            }
        }
    }

    /// A small title buffer whose results come back, if its pages are
    /// windows of title memory itself (or a copy of the buffer's own).
    fn small(&mut self, list: &HostList, start: u64, len: u64) {
        let mut at = start;
        while at < start + len {
            let page = at / PAGE;
            let n = ((page + 1) * PAGE).min(start + len) - at;
            self.map(page);
            if let Some(k) = self.copy_of(page)
                && !self.pages.contains_key(&page)
            {
                self.copies[k].refresh(list, at, n);
                self.copies[k].gpu_writes(list, at, n);
                self.stats.back += 1;
            }
            at += n;
        }
    }

    /// Every copy is brought up to date when `list` is submitted, after what
    /// it deferred so far (once until a copy of the title's intervenes).
    fn bring_up(&self, list: &HostList) {
        let (start, len) = self.directory.1.span();
        self.directory.1.refresh(list, start, len);
        for shadow in &self.copies {
            let (start, len) = shadow.span();
            shadow.refresh(list, start, len);
        }
    }

    /// Every ten seconds or so, what was used.
    fn report(&mut self) {
        let now = std::time::Instant::now();
        let (since, frame) = *self.stats.from.get_or_insert((now, self.frame));
        if now.duration_since(since).as_secs_f64() < 10.0 {
            return;
        }
        let frames = self.frame.wrapping_sub(frame).max(1) as f64;
        let s = std::mem::take(&mut self.stats);
        // Diagnostics: the directory's starts ([`STARTS`]).
        #[cfg(feature = "diagnostics")]
        let starts = {
            let [all, off] = [0, 1].map(|i| STARTS[i].swap(0, std::sync::atomic::Ordering::Relaxed));
            format!("; since the last line {all} directory starts written, {off} of them not on 16 bytes")
        };
        #[cfg(not(feature = "diagnostics"))]
        let starts = "";
        // What became of every page that had no copy (diagnostics builds).
        #[cfg(feature = "diagnostics")]
        let noted = noted_text(&s.noted, s.taken, s.noted_low, frames);
        #[cfg(not(feature = "diagnostics"))]
        let noted = "";
        // The zero pages, once there is one or a switch of them is on.
        let zero = if self.zero_place.is_some() || zero_page() || aging() {
            zero_text(self.zero_pages.len(), &s.zero)
        } else {
            String::new()
        };
        tracing::info!(
            "title memory by address: {} pages ({} MB) in {} arenas, {} copies in all; per frame {:.0} dispatches that read, {:.0} that build, \
             {:.1} pages that had no copy, {:.1} pages turned down, {:.1} results brought back; {:.0} pages looked at, {:.1} KB changed, \
             {:.1} packed structures ({} there), {:.2} ms; {} windows; since the last line {} KB of packed structures came and {} of them went ({} replaced), \
             and pages for constants {}, views written {}, others {}, upload memory {}, faults {} (from faults {} held now, {} taken in all, {} held after the first 8192 and {}); \
             since the last line {} different pages faulted, {:.1} a frame left without a copy by the bounds (the memory; of pages from faults held, {}), \
             {:.1} a frame in memory that is not committed (stray, not taken); \
             {} pages given back as the title let their memory go ({} of them from faults); \
             of the pages taken from faults {} of {} looked at were zeros{}{}{}",
            self.held(),
            (self.held() as u64 * PAGE) >> 20,
            self.arenas.len(),
            self.copies.len(),
            s.uses[0] as f64 / frames,
            s.uses[1] as f64 / frames,
            s.faults as f64 / frames,
            s.unknown as f64 / frames,
            s.back as f64 / frames,
            s.looked as f64 / frames,
            s.changed as f64 / 1024.0 / frames,
            s.packed as f64 / frames,
            self.packed.len(),
            s.micros as f64 / 1000.0 / frames,
            self.windows,
            s.packed_bytes >> 10,
            s.gone,
            s.replaced,
            s.came[0],
            s.came[1],
            s.came[2],
            s.came[3],
            s.taken,
            self.faulted,
            self.faults_taken,
            self.pages.values().filter(|h| h.late).count(),
            if self.shown { "shown" } else { "hidden" },
            s.distinct.len(),
            s.left as f64 / frames,
            match faults_most() {
                usize::MAX => "no bound on those".to_string(),
                most => format!("at most {most}"),
            },
            s.stray as f64 / frames,
            s.let_go,
            s.let_go_faults,
            s.zeros[0],
            s.zeros[1],
            starts,
            noted,
            zero
        );
        let counted: Vec<String> = s
            .counted
            .iter()
            .enumerate()
            .filter(|(_, c)| c.iter().any(|&x| x > 0))
            .map(|(k, c)| format!("{k}: {:.1} {:.1} {:.1} {}", c[0] as f64 / frames, c[1] as f64 / frames, c[2] as f64 / frames, c[3]))
            .collect();
        if !counted.is_empty() {
            // What each counter means is the translation's.
            tracing::info!(
                "title memory by address: counters of diagnostic translations (by program the first three a frame, the fourth as read): {}",
                counted.join("; ")
            );
        }
        // Where the copies shaders walk lie: a read of the PC's memory crosses
        // the bus (upstream d13e9e0c's line).
        let in_pc = |shadow: &Arc<Shadow>| {
            let mut props = D3D12_HEAP_PROPERTIES::default();
            // SAFETY: a live committed buffer.
            unsafe { shadow.buffer.GetHeapProperties(Some(&mut props), None) }.is_ok()
                && props.Type != D3D12_HEAP_TYPE_DEFAULT
                && !(props.Type == D3D12_HEAP_TYPE_CUSTOM && props.MemoryPoolPreference == D3D12_MEMORY_POOL_L1)
        };
        let arena = |n: usize| self.arenas.iter().any(|a| a.0 == n);
        let (mut pc, mut pc_mb, mut pc_arenas, mut all_mb) = (0, 0u64, 0, 0u64);
        for (n, shadow) in self.copies.iter().enumerate() {
            all_mb += shadow.span().1 >> 20;
            if in_pc(shadow) {
                pc += 1;
                pc_mb += shadow.span().1 >> 20;
                pc_arenas += usize::from(arena(n));
            }
        }
        tracing::info!(
            "title memory by address: of the {} copies ({all_mb} MB), {pc} in the PC's memory ({pc_mb} MB; arenas {pc_arenas} of {})",
            self.copies.len(),
            self.arenas.len()
        );
        self.stats.from = Some((now, self.frame));
    }
}

/// A list with this key ([`HostList::used`]) asks the builder for sizes.
const SIZES: usize = usize::MAX - (9 << 33);

/// Whether a submission that asks for the sizes of structures is waited for,
/// and landed, before the title goes on (`VICTORY_BVH_SIZES_WAIT=1`; off).
///
/// Off: it does not help. In run light-15, with it, 33 of 154 copies had the
/// slot's old size still (all of them recorded one frame after the size was
/// asked for) against 53 of 230 in light-11, 48 of 275 dynamic structures
/// were good, and the title asks in every frame, so every frame waits (109 ms
/// against 90). The title reads the slot before our submission of the asking
/// list is through, or reads it for another purpose; not known.
///
/// The title asks for a new structure's compacted size (a program of one
/// thread stores it into a small buffer), reads it a frame or two later
/// without looking whether it is there, takes memory of that size and copies
/// the structure into it. With submissions that land up to two frames late it
/// read what the slot held before, some other structure's size, and the copy
/// wrote over its neighbours: of 230 such copies of run light-11, 99 were
/// asked for two frames earlier and landed in that frame, none of those with
/// the right size.
fn sizes_wait() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_SIZES_WAIT").is_some_and(|v| v == "1"))
}

/// Whether a dispatch of the builder is its program of a structure's size:
/// one thread, the structure's address and what to store (1: the compacted
/// size) as constants, a small title buffer to store into.
fn asks_size(written: &[u64], constants: &[u32], threads: Option<[u32; 3]>) -> bool {
    threads == Some([1, 1, 1])
        && matches!(*constants, [_, hi, 1..=3, ..] if (1..0x20).contains(&hi))
        && written.first().is_some_and(|&at| crate::shadow::in_buffer(at, 1).is_some_and(|b| b.1 <= BACK))
}

/// The title's small buffer copies out of the builder's compacted sizes take
/// what the builder stored, not what title memory held at submission
/// (`HostList::late_size_copy`). On whenever the builder is
/// (`VICTORY_BVH_BUILDER=1`); `VICTORY_BVH_SIZE_COPY=0` turns it off. After
/// VIctory-NVIDIA 1788f11 and MJ26 f6e40733, 0f116d96 (there, on our card:
/// 8.9 and 9.2 fps without, 14.6 and 19.7 with).
pub(crate) fn size_copies() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        size_copies_asked(
            std::env::var("VICTORY_BVH_SIZE_COPY").ok().as_deref(),
            std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1"),
        )
    })
}

/// [`size_copies`] of the switch's value and whether the builder is on.
fn size_copies_asked(value: Option<&str>, builder: bool) -> bool {
    builder && value.is_none_or(|v| v.trim() != "0")
}

/// The 4 KiB pages the builder's size programs store in ([`size_copies`]).
static SIZE_PAGES: Mutex<std::collections::BTreeSet<u64>> = Mutex::new(std::collections::BTreeSet::new());

/// Whether `[at, at + len)` lies in pages the builder's size programs store in.
pub(crate) fn in_size_pages(at: u64, len: u64) -> bool {
    let pages = SIZE_PAGES.lock().unwrap_or_else(|e| e.into_inner());
    len > 0 && (at / 4096..=(at + len - 1) / 4096).all(|p| pages.contains(&p))
}

/// With [`size_copies`]: small title copies that could not be placed, put
/// behind their list (`late`) or left at submission; a line now and then.
pub(crate) fn size_copy_counted(late: bool) {
    static COUNTS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];
    use std::sync::atomic::Ordering::Relaxed;
    let n = COUNTS[usize::from(late)].fetch_add(1, Relaxed) + 1;
    if late && (n.is_power_of_two() || n.is_multiple_of(5000)) {
        tracing::info!(
            "structure size copies: {n} small copies out of the builder's sizes done behind their list, {} other small copies left at submission, {} size pages (VICTORY_BVH_SIZE_COPY)",
            COUNTS[0].load(Relaxed),
            SIZE_PAGES.lock().unwrap_or_else(|e| e.into_inner()).len()
        );
    }
}

/// Free pages there are, at least, when a list that builds is recorded:
/// [`SPARE`], or `VICTORY_ARENA_SPARE=<pages>`. A packed structure that comes
/// at a submission takes its pages from these alone, and a page it finds no
/// place for reads 0 while the builder unpacks it there.
fn spare() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("VICTORY_ARENA_SPARE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(SPARE))
}

/// The title asked the structure builder to unpack packed structures whose
/// unpacking reads these title ranges (their vertices, indices, transforms:
/// `victory_hle`'s `rehydrate_prep`). With `apply` they are made ready now,
/// before the builder records its stages: those read them by address through
/// pointers in their inputs, which nothing else here sees, and a page without
/// a copy reads 0 at a stage that runs once. The pages without a copy before
/// and after, and the frame. (MJ26 54437e26.)
pub fn prepare_inputs(ranges: &[(u64, u64)], apply: bool) -> (u32, u32, u64) {
    let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = guard.as_mut() else { return (0, 0, 0) };
    let missing =
        |m: &Memory, at: u64, len: u64| (at / PAGE..=(at + len - 1) / PAGE).filter(|&p| m.copy_of(p).is_none()).count() as u32;
    let (mut before, mut after) = (0, 0);
    for &(at, len) in ranges {
        if len == 0 || at < 1 << 32 {
            continue;
        }
        let len = len.min(PACKED);
        before += missing(m, at, len);
        if apply {
            m.ready(at, len);
        }
        after += missing(m, at, len);
    }
    (before, after, m.frame)
}

/// See [`Memory::replaced`].
fn keep_replaced() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_BVH_KEEP_REPLACED").map_or(true, |v| v.trim() != "0"))
}

/// Whether one of `lists` asks for sizes.
pub(crate) fn asked_sizes<'a>(lists: impl Iterator<Item = &'a HostList>) -> bool {
    let mut lists = lists;
    let asked = sizes_wait() && lists.any(|l| l.used(SIZES));
    if asked {
        static TIMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = TIMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_power_of_two() || n.is_multiple_of(100) {
            tracing::info!(n, frame = crate::frame::current(), "submissions that ask for structures' sizes, waited for");
        }
    }
    asked
}

/// Whether the switch `name`, off unless its variable is set and not `0`,
/// is on: read once into `once`; with `VICTORY_AB` naming it (diagnostics
/// builds), on and off while the title runs.
fn asked_for(name: &str, once: &std::sync::OnceLock<bool>) -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick(name) {
        return on;
    }
    *once.get_or_init(|| crate::switch::on(name))
}

/// [`fill`] of a page stores by address do not reach.
fn close(entry: *mut u32, n: usize, offset: u64) {
    fill(entry, n | MEMORY_READ_ONLY as usize, offset);
}

/// The offset first: a shader that sees the number sees it too.
fn fill(entry: *mut u32, n: usize, offset: u64) {
    #[cfg(feature = "diagnostics")]
    count_start(&STARTS, offset);
    // SAFETY: an entry of the directory, under the mutex.
    unsafe {
        entry.add(1).write_volatile(offset as u32);
        entry.write_volatile(n as u32 + 1);
    }
}

/// Diagnostics, since the last report: the directory's starts written
/// ([`fill`]: where in its copy a page begins, which a shader adds a node's
/// place in the page to), and of those the starts not on 16 bytes. Nodes lie
/// on 64 bytes in title memory, so only such a start puts a node off 16
/// bytes in its copy: a load of four dwords at once there needs another way.
#[cfg(feature = "diagnostics")]
static STARTS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Counts a directory start at `offset` into `starts` ([`STARTS`]).
#[cfg(feature = "diagnostics")]
fn count_start(starts: &[std::sync::atomic::AtomicU64; 2], offset: u64) {
    starts[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    starts[1].fetch_add(u64::from(offset & 15 != 0), std::sync::atomic::Ordering::Relaxed);
}

/// The bytes of a packed structure whose first two dwords these are: the
/// version (6) with the marks of a bottom level and of one that is packed,
/// and its size unpacked in 64-byte nodes.
fn packed_len(header: u64) -> Option<u64> {
    let (version, nodes) = (header as u32, header >> 32);
    let marks = version >> 16;
    // The header counts its nodes of 64 bytes without the last one: the
    // builder's own program of a structure's size stores one more.
    let len = (nodes + 1) * 64;
    (version & 0xFFFF == 6 && marks & 0x8100 == 0x8100 && nodes > 0 && len <= PACKED).then_some(len)
}

/// The runs of bytes (from `base`) of the dwords [`crate::safecopy::changed`]
/// found changed (`masks`: a byte for each record of 32 bytes, a bit for
/// each of its dwords), each run of neighbours one; their bytes. Eight
/// records at a time, a run of dwords at a time.
fn dword_runs(masks: &[u8], base: usize, runs: &mut Vec<(usize, usize)>) -> u64 {
    let mut bytes = 0;
    for (w, eight) in masks.chunks(8).enumerate() {
        // Dword 64 w + i: bit i.
        let mut left = eight.iter().rev().fold(0u64, |word, &m| word << 8 | u64::from(m));
        let mut at = 0;
        while left != 0 {
            let skip = left.trailing_zeros();
            left >>= skip;
            at += skip;
            let ones = left.trailing_ones();
            let from = base + 4 * (64 * w + at as usize);
            let to = from + 4 * ones as usize;
            bytes += (to - from) as u64;
            match runs.last_mut() {
                Some(last) if last.1 == from => last.1 = to,
                _ => runs.push((from, to)),
            }
            left = left.checked_shr(ones).unwrap_or(0);
            at += ones;
        }
    }
    bytes
}

/// Puts what `title` holds into `ours` (what was last taken): the dwords that
/// differ. How many.
fn merge(title: &[u8], ours: &mut [u8], never: bool, runs: &mut Vec<(usize, usize)>) -> usize {
    if never {
        ours.copy_from_slice(title);
        runs.push((0, ours.len()));
        return ours.len() / 4;
    }
    if ours == title {
        return 0;
    }
    let mut changed = 0;
    for (k, (t, o)) in title.chunks_exact(4).zip(ours.chunks_exact_mut(4)).enumerate() {
        if t != o {
            o.copy_from_slice(t);
            changed += 1;
            // Runs of the dwords that changed, as offsets in `ours`.
            match runs.last_mut() {
                Some(last) if last.1 == 4 * k => last.1 += 4,
                _ => runs.push((4 * k, 4 * k + 4)),
            }
        }
    }
    changed
}

/// Before a draw whose shader reads title memory by address: what its
/// root arguments name is made ready (`addresses`: its root views, of them
/// `written` those it writes; `constants`: its root constants, see the
/// module), every numbered copy
/// has its view in `heap`'s run and is brought up to date when `list` is
/// submitted. None if the host cannot hold it; the draw is then dropped.
pub(crate) fn ready(
    list: &HostList,
    heap: &HostHeap,
    addresses: &[u64],
    written: &[u64],
    constants: &[u32],
    use_: Use,
    threads: Option<[u32; 3]>,
) -> Option<Ready> {
    let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Memory::new();
    }
    let m = guard.as_mut()?;
    let frame = crate::frame::current();
    if m.frame != frame {
        m.frame = frame;
        m.refused.clear();
        m.let_go();
        m.follow_switch();
        m.zero_frame(zero_page(), aging());
        m.take_faults();
        m.look_again();
        m.report();
        #[cfg(feature = "diagnostics")]
        m.trace.look(frame);
    }
    #[cfg(feature = "diagnostics")]
    if use_ != Use::Reads {
        m.trace.dispatch(frame, list, addresses, written, constants, threads);
    }
    let builds = use_ != Use::Reads;
    if builds && sizes_wait() && asks_size(written, constants, threads) {
        list.first_use(SIZES);
    }
    if builds && size_copies() && asks_size(written, constants, threads) {
        SIZE_PAGES.lock().unwrap_or_else(|e| e.into_inner()).insert(written[0] / 4096);
    }
    while builds && m.free.len() < spare() && m.held() + m.free.len() < MOST && m.another() {}
    m.stats.uses[usize::from(builds)] += 1;
    // Once per list and page named: the builder dispatches hundreds of times
    // a frame with the same arguments.
    const READ: usize = usize::MAX - 0x6d;
    let named = |kind: usize, at: u64| list.first_use(usize::MAX - (kind << 26) - (at / PAGE) as usize);
    // A title address in two constants (low dword, then bits 32 to 39), or
    // in one in 256-byte units (the builder's alone). A constant that only
    // looks like one names memory nothing reads; one that is not the title's
    // memory is refused.
    let held = |m: &Memory| m.pages.len() as u64;
    let before = held(m);
    for (i, &c) in constants.iter().enumerate() {
        if let Some(&high) = constants.get(i + 1)
            && (1..=0x1F).contains(&high)
            && c >= 0x1_0000
        {
            let at = u64::from(c) | u64::from(high) << 32;
            if named(1, at) {
                m.ready(at, 1);
            }
        }
        if builds && (0x0100_0000..0x2000_0000).contains(&c) {
            let at = u64::from(c) << 8;
            if named(1, at) {
                m.ready(at, 1);
            }
        }
    }
    let mut came = [held(m) - before, 0, 0, 0];
    for &at in addresses.iter().filter(|&&a| a >= 1 << 32) {
        // (Several structures to a page.)
        let mut packed = false;
        if builds
            && list.first_use(usize::MAX - (3 << 33) - (at >> 8) as usize)
            && crate::shadow::in_buffer(at, 1).is_none()
            && m.possible(at / PAGE)
        {
            // What it needs, as far as it is known now; the rest when the
            // list is submitted ([`Memory::land`]).
            if let Some((len, _)) = m.packed_at(at) {
                packed = true;
                for page in at / PAGE..=(at + len - 1) / PAGE {
                    let new = m.copy_of(page).is_none();
                    if m.map(page)
                        && new
                        && let Some(held) = m.pages.get_mut(&page)
                    {
                        held.theirs = true;
                    }
                }
                m.bring(at / PAGE, (at + len - 1) / PAGE + 1);
            }
            list.defer_host(move || {
                if let Some(m) = MEMORY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    m.land(at);
                }
            });
            m.bring_up(list);
        }
        if builds && written.contains(&at) && list.first_use(usize::MAX - (4 << 33) - (at >> 2 & 0x7FFF_FFFF) as usize) {
            if let Some((start, len)) = crate::shadow::in_buffer(at, 1)
                && len <= BACK
                && use_ == (Use::Builds { back: true })
                && list.first_use(usize::MAX - (5 << 33) - (start >> 2 & 0x7FFF_FFFF) as usize)
            {
                m.small(list, start, len);
            }
            m.opens(at);
            if !packed && crate::shadow::in_buffer(at, 1).is_none() {
                #[cfg(feature = "diagnostics")]
                {
                    let built = m.dump.built.entry(at).or_insert((frame, frame, 0));
                    (built.1, built.2) = (frame, built.2 + 1);
                }
                let before = held(m);
                m.ready(at, BUILT);
                came[1] += held(m).saturating_sub(before);
            }
        }
        if packed || !named(2, at) {
            continue;
        }
        let before = held(m);
        match crate::shadow::in_buffer(at, 1) {
            Some(_) => {
                m.ready(at, 1);
                m.named_in_upload(at);
                came[3] += held(m).saturating_sub(before);
            }
            None => {
                m.ready(at, if builds { VIEW } else { PAGE });
                came[2] += held(m).saturating_sub(before);
            }
        }
    }
    for (sum, n) in m.stats.came.iter_mut().zip(came) {
        *sum += n;
    }
    let key = std::ptr::from_ref(heap) as usize;
    let (base, made) = match m.heaps.get(&key) {
        Some(&run) => run,
        None => {
            // Held for the heap's life: not given back with a list's slots.
            let base = heap.dynamic(COPIES + 1)?;
            // Every slot of the run: a number shows no view of another kind.
            for n in 0..=COPIES {
                heap.null_raw_uav_at(base + n);
            }
            (base, 0)
        }
    };
    for (n, shadow) in m.copies.iter().enumerate().skip(made as usize) {
        let (_, len) = shadow.span();
        heap.raw_uav_at(base + 1 + n as u32, &shadow.buffer, 0, len);
    }
    m.heaps.insert(key, (base, m.copies.len() as u32));
    // Every copy by every list that has come to by-address memory, whoever
    // numbered it: an arena another list made while this one was being
    // recorded was brought up to date by that list's submission alone, which
    // may run after this one's (structures unpacked from zeros, and then
    // written over by the arena's first upload: in frames that stream much in
    // half of them, run light-8).
    let first_read = list.first_use(READ);
    if list.first_use(usize::MAX - (6 << 33) - m.copies.len()) {
        m.bring_up(list);
    }
    if first_read {
        list.keep(&m.faults.0);
        #[cfg(feature = "diagnostics")]
        m.dump(list, addresses);
    }
    #[cfg(feature = "diagnostics")]
    if use_ == Use::Reads {
        m.dump.walked(addresses);
    }
    let directory = &m.directory.1;
    Some(Ready {
        directory: directory.gpu(directory.span().0),
        faults: m.faults.2,
        base,
    })
}

/// `VICTORY_BVH_TRACE=1`: the sizes the builder is asked for (its program of
/// one thread that stores a structure's compacted size) and when title memory
/// has them, and the copies to a place of that size.
#[cfg(feature = "diagnostics")]
mod trace {
    use super::*;

    #[derive(Default)]
    pub(super) struct Trace {
        /// Frame, where the size goes, the structure, what title memory had.
        asked: Vec<(u64, u64, u64, u64)>,
        /// By structure, what its size was when last seen to change.
        sizes: HashMap<u64, (u64, u64)>,
        said: u32,
    }

    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_TRACE").is_some_and(|v| v == "1"))
    }

    fn value(at: u64) -> u64 {
        let mut b = [0u8; 8];
        crate::host::copy_mapped(b.as_mut_ptr(), at as *const u8, 8, false);
        u64::from_le_bytes(b)
    }

    impl Trace {
        fn say(&mut self, text: String) {
            self.said += 1;
            if self.said < 6000 {
                tracing::info!("bvh trace: {text}");
            }
        }

        pub(super) fn look(&mut self, frame: u64) {
            if !on() {
                return;
            }
            let mut gone = Vec::new();
            for i in 0..self.asked.len() {
                let (then, at, structure, was) = self.asked[i];
                let now = value(at);
                if now != was {
                    self.sizes.insert(structure, (now, frame));
                    gone.push(i);
                    self.say(format!("frame {frame}: size of {structure:#x} at {at:#x} asked in {then}: {was:#x} -> {now:#x}"));
                } else if frame > then + 60 {
                    gone.push(i);
                    self.say(format!("frame {frame}: size of {structure:#x} at {at:#x} asked in {then}: still {was:#x}"));
                }
            }
            for i in gone.into_iter().rev() {
                self.asked.swap_remove(i);
            }
        }

        pub(super) fn dispatch(
            &mut self,
            frame: u64,
            list: &HostList,
            addresses: &[u64],
            written: &[u64],
            constants: &[u32],
            threads: Option<[u32; 3]>,
        ) {
            if !on() {
                return;
            }
            let _ = addresses;
            let list = std::ptr::from_ref(list) as usize & 0xFFFF_FFFF;
            if threads == Some([1, 1, 1])
                && let [lo, hi, mode, ..] = *constants
                && (1..=3).contains(&mode)
                && hi < 0x20
                && let Some(&at) = written.first()
                && crate::shadow::in_buffer(at, 1).is_some_and(|b| b.1 <= BACK)
            {
                let structure = u64::from(lo) | u64::from(hi) << 32;
                let was = value(at);
                self.say(format!("frame {frame} list {list:x}: asks mode {mode} of {structure:#x} to {at:#x}, there {was:#x}"));
                if mode == 1 {
                    self.asked.push((frame, at, structure, was));
                }
            } else if threads == Some([32, 1, 1])
                && let [from, to] = *written
                && [from, to].iter().all(|&a| a >= 1 << 32 && crate::shadow::in_buffer(a, 1).is_none())
            {
                let known = self.sizes.get(&from).copied();
                self.say(format!("frame {frame} list {list:x}: copies {from:#x} to {to:#x} constants {:x?}, its size was {known:x?}", &constants[..constants.len().min(4)]));
            }
        }
    }
}

/// `VICTORY_MEMORY_DUMP=<folder>`: when a file `go` appears there, the arenas
/// as the card holds them are copied out and written (`arena-<n>.bin`), with
/// `pages.txt` (title page, arena, offset) and the structures the walking
/// programs were given: to look at the structures offline.
#[cfg(feature = "diagnostics")]
mod dump {
    use super::*;

    #[derive(Default)]
    pub(super) struct Dump {
        walked: std::collections::BTreeSet<u64>,
        /// Views the builder was given to write outside buffers: the first
        /// and the last frame, how often.
        pub(super) built: std::collections::BTreeMap<u64, (u64, u64, u64)>,
        /// The frame it is written at, and the copies.
        due: Option<(u64, Vec<(ID3D12Resource, usize)>)>,
        done: bool,
    }

    impl Dump {
        pub(super) fn walked(&mut self, addresses: &[u64]) {
            if !self.done && self.walked.len() < 64 {
                self.walked.extend(addresses);
            }
        }
    }

    fn folder() -> Option<&'static std::path::PathBuf> {
        static FOLDER: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
        FOLDER.get_or_init(|| std::env::var_os("VICTORY_MEMORY_DUMP").map(Into::into)).as_ref()
    }

    fn turn(buffer: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: the same pointer, not counted; the barrier is
                    // used while the buffer lives.
                    pResource: unsafe { std::mem::transmute_copy(buffer) },
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        }
    }

    impl Memory {
        /// At a list's first use: the copies are recorded into it.
        pub(super) fn dump(&mut self, list: &HostList, _: &[u64]) {
            let Some(folder) = folder() else { return };
            if let Some((due, _)) = &self.dump.due {
                if self.frame < *due {
                    return;
                }
                let copies = self.dump.due.take().map(|d| d.1).unwrap_or_default();
                let mut text = String::new();
                for a in &self.dump.walked {
                    text += &format!("walked {a:#x}\n");
                }
                for (a, (first, last, n)) in &self.dump.built {
                    text += &format!("built {a:#x} {first} {last} {n}\n");
                }
                for (a, p) in &self.packed {
                    text += &format!("packed {a:#x} {} {}\n", p.len, p.frame);
                }
                text += &format!("frame {}\n", self.frame);
                for (page, held) in &self.pages {
                    let arena = self.arenas.iter().position(|a| a.0 == held.copy).unwrap_or(usize::MAX);
                    let at = held.at - self.arenas[arena].1;
                    text += &format!("{:#x} {arena} {at:#x}\n", page * PAGE);
                }
                let _ = std::fs::write(folder.join("pages.txt"), text);
                for (n, (_, data)) in copies.iter().enumerate() {
                    // SAFETY: a mapping of an arena's bytes; the copies ran
                    // frames ago.
                    let bytes = unsafe { std::slice::from_raw_parts(*data as *const u8, arena() as usize) };
                    let _ = std::fs::write(folder.join(format!("arena-{n}.bin")), bytes);
                }
                tracing::info!(arenas = copies.len(), "title memory by address: the arenas are written out");
                return;
            }
            if self.dump.done || !folder.join("go").exists() {
                return;
            }
            self.dump.done = true;
            let Some(host) = host() else { return };
            let mut copies = Vec::new();
            for &(n, _) in &self.arenas {
                let buffer = &self.copies[n].buffer;
                let Some((to, data)) = host.shared_buffer(arena()) else { break };
                // SAFETY: an open list; live buffers of those sizes. The list
                // has not used the arena yet.
                unsafe {
                    list.list.ResourceBarrier(&[turn(buffer, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                    list.list.CopyBufferRegion(&to, 0, buffer, 0, arena());
                    list.list.ResourceBarrier(&[turn(buffer, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON)]);
                }
                list.keep(&to);
                copies.push((to, data as usize));
            }
            self.dump.due = Some((self.frame + 12, copies));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_copies_go_with_the_builder_unless_switched_off() {
        assert!(size_copies_asked(None, true));
        assert!(size_copies_asked(Some("1"), true));
        assert!(!size_copies_asked(Some(" 0 "), true));
        assert!(!size_copies_asked(None, false));
        assert!(!size_copies_asked(Some("1"), false));
    }

    #[test]
    fn dwords_that_changed_are_runs_of_their_bytes() {
        let mut masks = [0u8; 2048];
        // Records 0-2 whole, 63 and 64 whole (a run over a word of masks),
        // of 100 dwords 1 and 2, of 101 dword 7 and of 102 dword 0 (one run
        // over two records), of 2047 the last dword.
        for r in [0, 1, 2, 63, 64] {
            masks[r] = 0xFF;
        }
        masks[100] = 0b110;
        masks[101] = 0x80;
        masks[102] = 1;
        masks[2047] = 0x80;
        let mut runs = Vec::new();
        assert_eq!(dword_runs(&masks, 0x1000, &mut runs), (5 * 8 + 5) * 4);
        assert_eq!(
            runs,
            [
                (0x1000, 0x1000 + 96),
                (0x1000 + 63 * 32, 0x1000 + 65 * 32),
                (0x1000 + 100 * 32 + 4, 0x1000 + 100 * 32 + 12),
                (0x1000 + 101 * 32 + 28, 0x1000 + 102 * 32 + 4),
                (0x1000 + 2047 * 32 + 28, 0x1000 + 2048 * 32),
            ]
        );
        let mut none = Vec::new();
        assert_eq!(dword_runs(&[0; 2048], 0, &mut none), 0);
        assert!(none.is_empty());
    }

    /// The one pass over a page ([`crate::safecopy::changed`] and
    /// [`dword_runs`]) says what the piecewise compare ([`merge`]) says:
    /// the same dwords, no others, and ours as the title's after.
    #[test]
    fn a_page_in_one_pass_says_the_dwords_the_piecewise_compare_says() {
        assert!(crate::safecopy::on());
        let mut x = 0x9E37_79B9u32;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        let len = PAGE as usize;
        for round in 0..24 {
            let title: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            let mut ours = title.clone();
            // Single bytes, dwords, stretches of a few records and (in
            // some rounds) a whole stretch of 4 KiB that differ.
            for _ in 0..(next() % 64) {
                let at = next() as usize % len;
                ours[at] ^= 1 << (next() % 8);
            }
            for _ in 0..(next() % 8) {
                let at = next() as usize % (len - 300);
                for b in &mut ours[at..at + (next() as usize % 300)] {
                    *b = !*b;
                }
            }
            if round % 6 == 5 {
                let piece = next() as usize % (len / PIECE) * PIECE;
                for b in &mut ours[piece..piece + PIECE] {
                    *b = b.wrapping_add(1);
                }
            }
            let base = 0x30_0000;
            let mut piecewise = ours.clone();
            let (mut want, mut dwords) = (Vec::new(), 0);
            for piece in (0..len).step_by(PIECE) {
                let before = want.len();
                dwords += merge(&title[piece..piece + PIECE], &mut piecewise[piece..piece + PIECE], false, &mut want);
                for run in &mut want[before..] {
                    *run = (base + piece + run.0, base + piece + run.1);
                }
            }
            let mut masks = [0u8; PAGE as usize / 32];
            // SAFETY: our own memory on both sides.
            assert!(unsafe { crate::safecopy::changed(title.as_ptr(), ours.as_mut_ptr(), len / 32, &mut masks) });
            let mut got = Vec::new();
            assert_eq!(dword_runs(&masks, base, &mut got), dwords as u64 * 4, "round {round}");
            // (The piecewise runs stop at each piece's end.)
            let joined = |runs: &[(usize, usize)]| {
                let mut out: Vec<(usize, usize)> = Vec::new();
                for &run in runs {
                    match out.last_mut() {
                        Some(last) if last.1 == run.0 => last.1 = run.1,
                        _ => out.push(run),
                    }
                }
                out
            };
            assert_eq!(got, joined(&want), "round {round}");
            assert!(got.iter().all(|r| r.0 % 4 == 0 && r.1 % 4 == 0 && r.0 < r.1));
            assert_eq!(ours, title, "round {round}");
            assert_eq!(piecewise, title, "round {round}");
        }
    }

    #[test]
    fn a_piece_takes_what_changed() {
        let mut title = [7u8; PIECE];
        let mut ours = vec![0u8; PIECE];
        let mut runs = Vec::new();
        assert_eq!(merge(&title, &mut ours, true, &mut runs), PIECE / 4);
        assert_eq!(ours, title);
        assert_eq!(runs, [(0, PIECE)]);
        runs.clear();
        assert_eq!(merge(&title, &mut ours, false, &mut runs), 0);
        assert!(runs.is_empty());
        // A dword of it.
        title[41] = 8;
        assert_eq!(merge(&title, &mut ours, false, &mut runs), 1);
        assert_eq!(ours, title);
        assert_eq!(runs, [(40, 44)], "the dword that changed, and no other");
    }

    #[test]
    fn the_dwords_that_changed_are_said_in_runs() {
        // What goes to the card of an arena whose memory is its CPU side: the
        // card holds structures the builder unpacked in place, so a dword
        // the title did not change must not go up (run light-3).
        let mut title = [1u8; PIECE];
        let mut ours = title.to_vec();
        for i in [8, 9, 12, 20, PIECE - 1] {
            title[i] = 2;
        }
        let mut runs = Vec::new();
        assert_eq!(merge(&title, &mut ours, false, &mut runs), 4);
        assert_eq!(runs, [(8, 16), (20, 24), (PIECE - 4, PIECE)]);
        assert_eq!(ours, title);
        // A piece's part, as a take of some bytes of a page reads it.
        let mut runs = Vec::new();
        let (mut title, mut ours) = ([0u8; 64], [0u8; 64]);
        title[60] = 5;
        merge(&title, &mut ours, false, &mut runs);
        assert_eq!(runs, [(60, 64)]);
    }

    #[test]
    fn a_packed_structure_is_known_by_its_header() {
        let header = |version: u32, nodes: u32| u64::from(version) | u64::from(nodes) << 32;
        assert_eq!(packed_len(header(0x8102_0006, 0x9a1a)), Some(0x9a1b * 64));
        // Unpacked, a top level, another version, no size, too big.
        assert_eq!(packed_len(header(0x8002_0006, 0x9a1a)), None);
        assert_eq!(packed_len(header(0x0000_0006, 5)), None);
        assert_eq!(packed_len(header(0x8102_0007, 5)), None);
        assert_eq!(packed_len(header(0x8102_0006, 0)), None);
        assert_eq!(packed_len(header(0x8102_0006, 1 << 21)), None);
    }

    #[test]
    fn memory_the_title_lets_go_gives_back_the_pages_not_committed_any_more() {
        let sorted: std::collections::BTreeSet<u64> =
            [0x10_0000, 0x10_0001, 0x10_0003, 0x10_0008, 0x20_0000].into_iter().collect();
        // Four pages unmapped, the second mapped again at once (views joined).
        let committed = |page: u64| page == 0x10_0001 || page >= 0x10_0008;
        assert_eq!(let_go_pages(&sorted, 0x10_0000 * PAGE, 4 * PAGE, committed), [0x10_0000, 0x10_0003]);
        // A part of a page: the page goes if its memory is not committed.
        assert_eq!(let_go_pages(&sorted, 0x10_0003 * PAGE + 0x100, 0x100, committed), [0x10_0003]);
        assert!(let_go_pages(&sorted, 0x10_0001 * PAGE, 1, committed).is_empty());
        // An allocation freed whole: from its start to the first page that is
        // committed, another allocation's.
        let other = |page: u64| page == 0x10_0008 || page == 0x20_0000;
        assert_eq!(let_go_pages(&sorted, 0x10_0000 * PAGE, 0, other), [0x10_0000, 0x10_0001, 0x10_0003]);
        assert_eq!(let_go_pages(&sorted, 0x10_0002 * PAGE, 0, other), [0x10_0003]);
        // Nothing held there.
        assert!(let_go_pages(&sorted, 0x30_0000 * PAGE, 0, committed).is_empty());
        assert!(let_go_pages(&sorted, 0x10_0004 * PAGE, 4 * PAGE, |_| false).is_empty());
    }

    #[test]
    fn ranges_let_go_that_follow_each_other_are_one() {
        let mut ranges = vec![(0x30_0000, 0x1_0000), (0x10_0000, 0x1_0000), (0x11_0000, 0x2_0000), (0x12_0000, 0x100), (0x50_0000, 0), (0x50_0000, 0), (0x13_0000, 0x1_0000)];
        coalesce(&mut ranges);
        assert_eq!(ranges, [(0x10_0000, 0x4_0000), (0x30_0000, 0x1_0000), (0x50_0000, 0)]);
    }

    #[test]
    fn faults_take_pages_while_room_is_left_for_the_builder() {
        // No bound on how many in all (run t17b: met at 54 s, black scenes
        // after), only the memory.
        assert!(fault_taken(0, 0, usize::MAX));
        assert!(fault_taken(MOST - ROOM - 1, 40_000, usize::MAX));
        assert!(!fault_taken(MOST - ROOM, 0, usize::MAX));
        // `VICTORY_BVH_FAULTS_HELD`.
        assert!(fault_taken(100, 9, 10));
        assert!(!fault_taken(100, 10, 10));
    }

    /// A page noted without a copy that [`Memory::map`] gave none is told
    /// by [`Memory::possible`]'s tests in their order; past them, no copy
    /// or place was found for it.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn a_page_noted_that_map_gave_no_copy_is_told_by_why() {
        let last = u64::from(MEMORY_PAGES) - 1;
        assert_eq!(unmapped(1, false), Noted::Low);
        // The last page below 4 GiB, and the first from there on.
        assert_eq!(unmapped(0xFFFF, false), Noted::Low);
        assert_eq!(unmapped(0x1_0000, false), Noted::NoPlace);
        assert_eq!(unmapped(0x1_0000, true), Noted::TurnedDown);
        assert_eq!(unmapped(last - 1, true), Noted::TurnedDown);
        assert_eq!(unmapped(last - 1, false), Noted::NoPlace);
        assert_eq!(unmapped(last, false), Noted::End);
        // (`possible` turns these down before it lists a page.)
        assert_eq!(unmapped(0xFFFF, true), Noted::Low);
        assert_eq!(unmapped(last, true), Noted::End);
    }

    /// The report says each class of the pages that had no copy, a frame,
    /// in its place.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn the_report_says_what_became_of_the_pages_that_had_no_copy() {
        let mut noted = [0; 6];
        for (class, n) in [(Noted::Had, 10), (Noted::Theirs, 20), (Noted::Low, 30), (Noted::End, 40), (Noted::TurnedDown, 50), (Noted::NoPlace, 60)] {
            noted[class as usize] = n;
        }
        assert_eq!(
            noted_text(&noted, 70, 80, 10.0),
            "; of the pages that had no copy, a frame 7.0 were taken, 2.0 given their title buffer's or a window's copy, \
             1.0 had one by then, 3.0 lay below 4 GiB, 4.0 at the directory's end, 5.0 were turned down, \
             6.0 found no copy or place, and the rest were left or stray (of them all, 8.0 below 4 GiB)"
        );
    }

    #[test]
    fn hidden_late_pages_keep_the_bound_before() {
        // Shown: only the memory bounds them.
        assert!(may_take(0, 0, usize::MAX, true, 50_000));
        assert!(!may_take(MOST - ROOM, 0, usize::MAX, true, 0));
        // Hidden (`VICTORY_BVH_FAULTS_LATE=0`, or its phases of `VICTORY_AB`):
        // as with the bound before, none after the first 8,192 in all.
        assert!(may_take(0, 0, usize::MAX, false, BOUND_BEFORE - 1));
        assert!(!may_take(0, 0, usize::MAX, false, BOUND_BEFORE));
    }

    /// Every directory start is counted, and those off 16 bytes apart (a
    /// node from one of them is off 16 bytes in its copy).
    #[cfg(feature = "diagnostics")]
    #[test]
    fn directory_starts_off_16_bytes_are_counted() {
        let starts = [const { std::sync::atomic::AtomicU64::new(0) }; 2];
        for offset in [0, 16, 0x40, PAGE, 0x7FFF_FFF0, 8, 4, 1, 15, PAGE + 8, 0x24] {
            count_start(&starts, offset);
        }
        assert_eq!(starts.each_ref().map(|s| s.load(std::sync::atomic::Ordering::Relaxed)), [11, 6]);
    }

    /// Title memory of `pages` pages of the test's own (write-watched, from
    /// 4 GiB on, as the title's), and the directory and arenas of a host on
    /// the card (under Proton with `VICTORY_TEST_ANY_ADAPTER=1`); the first
    /// page's number.
    fn rig(pages: usize) -> (Memory, u64) {
        let mut m = Memory::new().expect("a host on the card");
        m.frame = 1;
        let at = crate::upload::reserve(pages * PAGE as usize).expect("title memory");
        (m, at as u64 / PAGE)
    }

    /// `page`'s entry in the directory: the number, the offset.
    fn entry(m: &Memory, page: u64) -> [u32; 2] {
        // SAFETY: an entry of the directory.
        unsafe { [m.entry(page).read(), m.entry(page).add(1).read()] }
    }

    /// The entry of a place.
    fn entry_of(m: &Memory, (copy, at): (usize, usize)) -> [u32; 2] {
        [copy as u32 + 1, (at as u64 - m.copies[copy].span().0) as u32]
    }

    /// A page of our memory or of title memory.
    fn bytes(at: usize) -> &'static [u8] {
        // SAFETY: a page of an arena of the test's, or of its title memory.
        unsafe { std::slice::from_raw_parts(at as *const u8, PAGE as usize) }
    }

    /// A packed structure replaced at its address keeps its pages where they
    /// are (the card's directory names them already), but for those past the
    /// new one's end; one that is gone gives all of them back.
    #[test]
    fn a_structure_replaced_at_its_address_keeps_its_pages() {
        let (mut m, first) = rig(3);
        let pages = first..first + 3;
        for page in pages.clone() {
            assert!(m.map(page));
            let held = m.pages.get_mut(&page).unwrap();
            (held.owners, held.theirs) = (1, true);
        }
        let address = first * PAGE;
        m.packed.insert(address, Packed { frame: 1, len: 3 * PAGE, header: 1 });
        let before: Vec<_> = pages.clone().map(|p| entry(&m, p)).collect();
        m.replaced(address, 2 * PAGE);
        assert_eq!(entry(&m, first), before[0]);
        assert_eq!(entry(&m, first + 1), before[1]);
        assert_eq!(entry(&m, first + 2)[0], 0, "past the new one's end");
        assert!(m.packed.is_empty() && m.pages[&first].owners == 0 && m.pages[&first].theirs);
        m.pages.get_mut(&first).unwrap().owners = 1;
        m.packed.insert(address, Packed { frame: 1, len: PAGE, header: 2 });
        m.gone(address);
        assert_eq!(entry(&m, first)[0], 0);
    }

    /// Pages of zeros taken from faults share one place of zeros, read-only
    /// (stores there are dropped: `victory_shader`'s
    /// `a_read_only_page_reads_its_copy_and_drops_stores`), and hold no
    /// place of their own; placed as before, a page has its own; left by
    /// aging, none.
    #[test]
    fn pages_of_zeros_from_faults_share_the_place_of_zeros_read_only() {
        let (mut m, first) = rig(4);
        assert_eq!(m.map_as(first, Zeros::Shared), Mapped::Copy);
        assert_eq!(m.map_as(first + 1, Zeros::Shared), Mapped::Copy);
        let place = m.zero_place.expect("the place of zeros");
        let [number, offset] = entry_of(&m, place);
        assert_eq!(entry(&m, first), [number | MEMORY_READ_ONLY, offset]);
        assert_eq!(entry(&m, first + 1), [number | MEMORY_READ_ONLY, offset]);
        assert!(m.pages[&first].zero && m.pages[&(first + 1)].zero);
        assert!(all_zeros(bytes(place.1)));
        assert_eq!(m.held(), 1, "the place of zeros alone holds a place");
        assert!(!m.free.contains(&place));
        assert_eq!(m.stats.zero[0], 2);
        // Placed as before: a place of its own, written to.
        assert_eq!(m.map_as(first + 2, Zeros::Placed), Mapped::Copy);
        let own = &m.pages[&(first + 2)];
        assert!(!own.zero);
        assert_eq!(entry(&m, first + 2), entry_of(&m, (own.copy, own.at)));
        assert_eq!(m.held(), 2);
        // Left by aging: no copy, and counted.
        assert_eq!(m.map_as(first + 3, Zeros::Left), Mapped::Left);
        assert_eq!(entry(&m, first + 3), [0, 0]);
        assert!(!m.pages.contains_key(&(first + 3)));
        assert_eq!(m.stats.zero[4], 1);
        // A zero page given back: its place stays the place of zeros.
        m.give_back(first + 1);
        assert_eq!(entry(&m, first + 1)[0], 0);
        assert!(!m.free.contains(&place));
        assert_eq!(m.held(), 2);
    }

    /// The first bytes the title writes in a zero page are taken at its next
    /// look into a place of its own, which its entry shows from then on; the
    /// other zero page and the place of zeros stay. A zero page a list names
    /// (a view the builder writes) gets its place then, and so does one a
    /// submission takes bytes of that are not zeros.
    #[test]
    fn a_zero_page_takes_a_place_of_its_own_with_the_first_bytes_the_title_writes() {
        let (mut m, first) = rig(4);
        for page in first..first + 4 {
            assert_eq!(m.map_as(page, Zeros::Shared), Mapped::Copy);
        }
        let place = m.zero_place.expect("the place of zeros");
        // Looked at again with nothing written: it stays.
        m.frame = 2;
        m.bring(first, first + 4);
        assert!((first..first + 4).all(|page| m.pages[&page].zero));
        // SAFETY: the test's title memory.
        unsafe { ((first * PAGE) as *mut u32).add(77).write_volatile(0xC0FF_EE01) };
        m.frame = 3;
        m.bring(first, first + 2);
        let held = &m.pages[&first];
        assert!(!held.zero, "written: a place of its own");
        assert_ne!((held.copy, held.at), place);
        assert_eq!(entry(&m, first), entry_of(&m, (held.copy, held.at)), "not read-only, its place");
        assert_eq!(bytes(held.at), bytes((first * PAGE) as usize), "its place has the title's bytes");
        assert!(m.pages[&(first + 1)].zero);
        assert_eq!(entry(&m, first + 1)[0], (place.0 as u32 + 1) | MEMORY_READ_ONLY);
        assert!(all_zeros(bytes(place.1)));
        assert_eq!((m.stats.zero[1], m.zero_pages.len(), m.held()), (1, 3, 2));
        // Named by a list for anything else: its place, which had another
        // page's bytes, has its zeros until a look takes the title's.
        let next = *m.free.last().expect("a free place");
        // SAFETY: a free place of an arena of the test's.
        unsafe { std::ptr::write_bytes(next.1 as *mut u8, 0x5A, PAGE as usize) };
        assert!(m.map(first + 1));
        let held = &m.pages[&(first + 1)];
        assert!(!held.zero);
        assert_eq!((held.copy, held.at), next);
        assert!(all_zeros(bytes(held.at)));
        // At a submission: nothing while its bytes are zeros; then a place
        // there is already, and all of the page.
        m.take(first + 2, 0, PAGE as usize, false);
        assert!(m.pages[&(first + 2)].zero);
        // SAFETY: the test's title memory.
        unsafe { (((first + 2) * PAGE) as *mut u8).add(0x1234).write_volatile(9) };
        m.take(first + 2, 0x1000, 0x2000, true);
        let held = &m.pages[&(first + 2)];
        assert!(!held.zero);
        assert_eq!(bytes(held.at), bytes(((first + 2) * PAGE) as usize));
        assert_eq!((m.stats.zero[1], m.zero_pages.len()), (3, 1));
        assert!(all_zeros(bytes(place.1)));
    }

    /// With the zero page switched off (in-run A/B), the zero pages left get
    /// places of their own and their bytes, the oldest first.
    #[test]
    fn the_zero_page_switched_off_gives_the_zero_pages_their_places() {
        let (mut m, first) = rig(2);
        assert_eq!(m.map_as(first, Zeros::Shared), Mapped::Copy);
        m.frame = 2;
        assert_eq!(m.map_as(first + 1, Zeros::Shared), Mapped::Copy);
        m.follow_zero_switch(true);
        assert_eq!(m.zero_pages.len(), 2);
        m.frame = 3;
        m.follow_zero_switch(false);
        assert!(m.zero_pages.is_empty());
        for page in [first, first + 1] {
            let held = &m.pages[&page];
            assert!(!held.zero);
            assert_eq!(entry(&m, page), entry_of(&m, (held.copy, held.at)));
            assert_eq!(bytes(held.at), bytes((page * PAGE) as usize));
        }
    }

    /// Aging gives back the zero pages, the oldest first, and not the pages
    /// with places; only above its line, at most [`FAULTS`] a frame.
    #[test]
    fn aging_gives_back_the_zero_pages_first() {
        let (mut m, first) = rig(3);
        assert_eq!(m.map_as(first + 1, Zeros::Shared), Mapped::Copy);
        m.frame = 2;
        assert_eq!(m.map_as(first, Zeros::Shared), Mapped::Copy);
        assert_eq!(m.map_as(first + 2, Zeros::Placed), Mapped::Copy);
        m.pages.get_mut(&(first + 2)).unwrap().fault = true;
        m.faulted += 1;
        m.age(1);
        assert!(!m.pages.contains_key(&(first + 1)), "the oldest");
        assert_eq!(entry(&m, first + 1)[0], 0);
        assert!(m.pages[&first].zero);
        m.age(5);
        assert!(!m.pages.contains_key(&first));
        assert!(m.pages.contains_key(&(first + 2)), "a page with a place stays");
        assert_eq!((m.stats.zero[3], m.faulted, m.held()), (2, 1, 2));
        assert!(!m.free.contains(&m.zero_place.unwrap()));
        // A zero page a packed structure has bytes in stays, older or not:
        // its next bytes are taken only while it is held.
        m.frame = 3;
        assert_eq!(m.map_as(first, Zeros::Shared), Mapped::Copy);
        m.pages.get_mut(&first).unwrap().owners = 1;
        m.frame = 4;
        assert_eq!(m.map_as(first + 1, Zeros::Shared), Mapped::Copy);
        m.age(1);
        assert!(m.pages[&first].zero, "owned by a packed structure");
        assert!(!m.pages.contains_key(&(first + 1)), "the next oldest instead");
        m.age(5);
        assert!(m.pages[&first].zero);
        assert_eq!(m.stats.zero[3], 3);
        // SAFETY: the test's title memory.
        unsafe { ((first * PAGE) as *mut u32).add(5).write_volatile(0xBEEF) };
        m.take(first, 0, 0x100, true);
        let held = &m.pages[&first];
        assert!(!held.zero);
        assert_eq!(bytes(held.at), bytes((first * PAGE) as usize), "the structure's bytes are taken");
        let line = MOST - 2 * ROOM;
        assert_eq!(to_age(line, 10), 0);
        assert_eq!(to_age(line + 1, 10), 10);
        assert_eq!(to_age(MOST, 5000), FAULTS);
        assert_eq!(to_age(MOST, 0), 0);
    }

    /// The faults' notes with `pages` in them, as shaders write them.
    fn note(m: &Memory, pages: impl Iterator<Item = u64>) {
        for (i, page) in pages.enumerate() {
            // SAFETY: inside the faults' mapping.
            unsafe { m.faults.1.add(1 + i).write_volatile(page as u32) };
        }
    }

    /// Pages of zeros from faults through [`Memory::take_faults`]: with the
    /// switches unset (off) and given off, each gets a place of its own as
    /// before and no place of zeros is made; the zero page given on, each is
    /// a zero page. At a frame, the zero pages stay while it is on and get
    /// their places when it is given off.
    #[test]
    fn faults_of_pages_of_zeros_are_taken_as_the_switches_say() {
        let (mut m, first) = rig(6);
        note(&m, first..first + 2);
        m.take_faults();
        note(&m, first + 2..first + 4);
        m.take_faults_as(false, true);
        for page in first..first + 4 {
            let held = &m.pages[&page];
            assert!(!held.zero && held.fault, "off: a place of its own");
            assert_eq!(entry(&m, page), entry_of(&m, (held.copy, held.at)));
        }
        assert!(m.zero_place.is_none() && m.zero_pages.is_empty());
        assert_eq!(m.held(), 4);
        note(&m, first + 4..first + 6);
        m.take_faults_as(true, false);
        let place = m.zero_place.expect("the place of zeros");
        for page in first + 4..first + 6 {
            assert!(m.pages[&page].zero && m.pages[&page].fault, "on: a zero page");
            assert_eq!(entry(&m, page), [(place.0 as u32 + 1) | MEMORY_READ_ONLY, entry_of(&m, place)[1]]);
        }
        assert_eq!((m.held(), m.zero_pages.len(), m.faulted), (5, 2, 6));
        m.zero_frame(true, true);
        assert_eq!(m.zero_pages.len(), 2, "on, below aging's line: they stay");
        m.zero_frame(false, false);
        assert!(m.zero_pages.is_empty(), "off: their places");
        assert!((first + 4..first + 6).all(|page| !m.pages[&page].zero));
    }

    /// How a page of zeros from a fault is held: as before with the zero
    /// page off; with it a zero page, but with aging above its line none.
    #[test]
    fn pages_of_zeros_are_held_as_the_switches_say() {
        let line = MOST - 2 * ROOM;
        for aging in [false, true] {
            assert_eq!(zeros_way(false, aging, MOST), Zeros::Placed);
            assert_eq!(zeros_way(true, aging, line), Zeros::Shared);
        }
        assert_eq!(zeros_way(true, false, MOST), Zeros::Shared);
        assert_eq!(zeros_way(true, true, line + 1), Zeros::Left);
        assert!(all_zeros(&[0; 100]));
        let mut one = [0u8; 100];
        one[99] = 1;
        assert!(!all_zeros(&one));
    }

    /// The memory line's counts of the zero pages, each in its place.
    #[test]
    fn the_report_counts_the_zero_pages() {
        assert_eq!(
            zero_text(7, &[1, 2, 3, 4, 5]),
            "; zero pages (VICTORY_BVH_ZERO_PAGE) 7 held now, since the last line 1 made, 2 given places of their own \
             (3 found none), 4 given back by aging (VICTORY_BVH_AGING) and 5 pages of zeros left without a copy by it"
        );
    }
}
