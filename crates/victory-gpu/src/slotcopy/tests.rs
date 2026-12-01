use std::sync::Arc;

use victory_shader::{ResourceType, RootType, UsedResource};
use windows_sys::Win32::System::Memory as mem;

use super::FORCED;
use crate::descriptor::host::{CopyRange, HostHeap, Shows, buffer_copy};
use crate::descriptor::{Heap, View};
use crate::shadow::{Shadow, find, register, unregister};

const MIB: u64 = 1 << 20;
const CELL: u64 = 4 * MIB;
const LEN: usize = 128;

/// Title memory of three cells, committed, on their line; never given back.
/// Not write-watched: each refresh copies all it is asked for.
fn title() -> u64 {
    // SAFETY: memory of our own.
    unsafe {
        let room = mem::VirtualAlloc(std::ptr::null(), 24 << 20, mem::MEM_RESERVE, mem::PAGE_READWRITE) as u64;
        let at = room.next_multiple_of(CELL);
        assert!(!mem::VirtualAlloc(at as _, 12 << 20, mem::MEM_COMMIT, mem::PAGE_READWRITE).is_null());
        at
    }
}

fn write(at: u64, byte: u8) {
    // SAFETY: the tests' title memory.
    unsafe { std::ptr::write_bytes(at as *mut u8, byte, LEN) };
}

/// What the copy's CPU side holds.
fn held(copy: &Shadow, at: u64) -> Vec<u8> {
    held_of(copy, at, LEN)
}

fn held_of(copy: &Shadow, at: u64, len: usize) -> Vec<u8> {
    let offset = copy.offset_in(at).unwrap() as usize;
    // SAFETY: inside the copy's mapping; nothing else writes this copy.
    unsafe { std::slice::from_raw_parts(copy.card_data().add(offset), len) }.to_vec()
}

/// The frame counter, the tables and the switch are the program's: the tests
/// of this file that ask what a frame or a look did go one at a time (run
/// alone in parallel, 4 of 6 runs failed).
static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Rig {
    heap: &'static Heap,
    host: Arc<HostHeap>,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl Rig {
    fn new() -> Option<Rig> {
        crate::host::host()?;
        let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let heap = crate::descriptor::heap_in_test(8);
        Some(Rig { heap, host: heap.host()?.clone(), _turn: turn })
    }

    /// Writes into slot `slot` a raw view of [`LEN`] bytes at `at`, of a buffer
    /// of 64 KiB there.
    fn view(&self, slot: u32, at: u64, unordered: bool) {
        self.view_of(slot, at, unordered, [39, 1, 5768, 0, 0, 0, LEN as u32 / 4, 0, 1, 0]);
    }

    fn view_of(&self, slot: u32, at: u64, unordered: bool, srv: [u32; 10]) {
        let resource = [1u32, 0, 0, 0, 1 << 16, 0, 1, 1 | 1 << 16, 0, 1, 0, 1, 0, 0];
        let uav = [39, 1, 0, 0, LEN as u32 / 4, 0, 0, 0, 1, 0];
        let mut words = [0u32; 16];
        words[..10].copy_from_slice(if unordered { &uav } else { &srv });
        (words[10], words[11]) = (at as u32, (at >> 32) as u32);
        let (make, handle) = (
            if unordered { crate::descriptor::create_placed_uav } else { crate::descriptor::create_placed_srv },
            self.heap.handle(slot).unwrap(),
        );
        make(std::ptr::null(), &resource, &words, handle);
    }

    fn seen(&self, slot: u32) -> View {
        self.host.mirror(slot, self.heap.handle(slot).unwrap(), true).unwrap()
    }

    /// What a draw that reads the title's slot goes by.
    fn now(&self, slot: u32) -> Option<CopyRange> {
        self.host.slot_copy_now(slot, self.heap.handle(slot).unwrap(), &self.seen(slot))
    }

    fn dead(&self, slot: u32) -> bool {
        matches!(self.host.slot_shows(slot, &self.seen(slot)), Shows::Dead)
    }

    /// The copy the pass finds for the slot.
    fn found(&self, slot: u32) -> Arc<Shadow> {
        buffer_copy(&self.seen(slot)).unwrap().0
    }

    /// Passes until each slot was looked at, then what the last one asks for
    /// is brought up to date.
    fn pass(&self, on: bool) {
        FORCED.set(Some(on));
        let mut last = Vec::new();
        for _ in 0..16 {
            last = crate::draw::heap_buffer_pass(self.heap, &self.host, crate::frame::current());
        }
        FORCED.set(None);
        for (copy, from, to) in last {
            copy.update(from as usize, (to - from) as usize);
        }
    }

    /// Slot `slot`, made on `old`, is brought up to date by the pass after
    /// another window is found for it: not without the switch, with it.
    fn stale_without(&self, slot: u32, old: &Arc<Shadow>, at: u64) {
        let new = self.found(slot);
        assert_ne!(new.id(), old.id(), "another window is found: {:x?} {:x?}", old.span(), new.span());
        assert_eq!(self.host.slot_copy(slot, &self.seen(slot)).unwrap().0.id(), old.id(), "the slot shows the old one");
        write(at, 2);
        self.pass(false);
        assert_eq!(held(&new, at), [2; LEN]);
        assert_eq!(held(old, at), [1; LEN], "the old bytes: the defect");
        self.pass(true);
        assert_eq!(held(old, at), [2; LEN], "what the slot shows");
        // The next one, too.
        write(at, 3);
        self.pass(true);
        assert_eq!(held(old, at), [3; LEN]);
    }
}

/// A slot made in a root view's long window goes on showing it when a root
/// view makes the last cell's window, which the slot's own ask names.
#[test]
fn a_slot_is_brought_up_to_date_in_the_window_it_shows() {
    let Some(rig) = Rig::new() else { return };
    let start = title();
    let at = start + 2 * CELL;
    write(at, 1);
    let long = find(start + 0x1_0100, 1).unwrap();
    rig.view(1, at, false);
    rig.pass(false);
    assert_eq!((rig.found(1).id(), held(&long, at)), (long.id(), vec![1; LEN]), "shared");
    find(at + 0x100, 1).unwrap();
    rig.stale_without(1, &long, at);
}

/// The same where the window made later is not the one the ask names: it
/// begins nearer below the view.
#[test]
fn a_nearer_window_made_later_takes_no_bytes_from_the_slot() {
    let Some(rig) = Rig::new() else { return };
    let start = title();
    let at = start + CELL + 0x2_0000;
    write(at, 1);
    let long = find(start + 0x1_0100, 1).unwrap();
    rig.view(1, at, false);
    rig.pass(false);
    assert_eq!(rig.found(1).id(), long.id());
    let near = find(start + CELL + 0x100, 1).unwrap();
    assert!(near.span().1 > CELL && near.id() != long.id());
    rig.stale_without(1, &long, at);
}

/// And where the memory a root view of the same cell reaches grew.
#[test]
fn a_longer_window_of_the_same_cell_takes_no_bytes_from_the_slot() {
    let Some(rig) = Rig::new() else { return };
    // SAFETY: memory of our own.
    let room = unsafe { mem::VirtualAlloc(std::ptr::null(), 24 << 20, mem::MEM_RESERVE, mem::PAGE_READWRITE) } as u64;
    let start = room.next_multiple_of(CELL);
    // SAFETY: as above.
    let commit = |at: u64, len: usize| unsafe { mem::VirtualAlloc(at as _, len, mem::MEM_COMMIT, mem::PAGE_READWRITE) };
    commit(start, 8 << 20);
    let at = start + CELL + 0x2_0000;
    write(at, 1);
    let short = find(start + 0x100, 1).unwrap();
    rig.view(1, at, false);
    rig.pass(false);
    assert_eq!(rig.found(1).id(), short.id());
    commit(start + 2 * CELL, 4 << 20);
    // (Committed memory is asked of again after a second.)
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let longer = find(start + 0x100, 1).unwrap();
    assert!(longer.span().1 > short.span().1, "{:x?} {:x?}", short.span(), longer.span());
    rig.stale_without(1, &short, at);
}

/// A buffer the title makes over the memory, and lets go again: the slot's
/// window serves it all the while; a slot made in the buffer's copy holds no
/// copy of a buffer that is gone, and goes by the lookup then.
#[test]
fn a_buffer_made_over_the_memory_takes_no_bytes_and_a_released_one_is_not_held() {
    let Some(rig) = Rig::new() else { return };
    let at = title();
    write(at, 1);
    rig.view(1, at, false);
    rig.pass(false);
    let window = rig.found(1);
    register(at as usize, at, 1 << 16);
    rig.stale_without(1, &window, at);
    // A slot made now shows the buffer's copy.
    rig.view(2, at, false);
    let copy = rig.found(2);
    assert_ne!(copy.id(), window.id());
    assert!(rig.host.shows_copy_in_test(2, &copy));
    let alive = Arc::downgrade(&copy);
    unregister(at as usize, at);
    // Held by a list (here: by us), and yet not served from.
    assert!(rig.dead(2));
    assert_eq!(rig.found(2).id(), window.id(), "found in the window again");
    rig.pass(true);
    drop(copy);
    assert!(alive.upgrade().is_none(), "the slot's hold is weak");
    assert!(rig.dead(2));
}

/// A slot on the copy of a buffer that was released goes over to the copy
/// found, after some frames in which that one was brought up to date; not
/// without the switch, and not while another one is found than at the first
/// look. The raw twins and the record stay.
#[test]
fn a_slot_on_a_dead_copy_is_made_again_later() {
    let Some(rig) = Rig::new() else { return };
    let at = title();
    write(at, 1);
    find(at + 0x100, 1).unwrap();
    for (slot, dropped) in [(1, false), (2, true)] {
        register(at as usize, at, 1 << 16);
        rig.view(slot, at, false);
        rig.pass(true);
        let copy = rig.found(slot);
        assert!(rig.host.shows_copy_in_test(slot, &copy));
        assert_eq!(copy.span(), (at, 1 << 16));
        unregister(at as usize, at);
        let held = (!dropped).then_some(copy);
        write(at, 2);
        let off = || rig.pass(false);
        off();
        (0..16).for_each(|_| crate::frame::test_advance());
        off();
        assert!(rig.dead(slot), "nothing changes without the switch");
        let window = rig.found(slot);
        rig.pass(true);
        assert!(rig.dead(slot), "not at once");
        assert_eq!(self::held(&window, at), [2; LEN], "what it goes over to is brought up to date already");
        rig.pass(true);
        assert!(rig.dead(slot), "not in the same frame");
        // Another one is found now: the wait begins again.
        (0..16).for_each(|_| crate::frame::test_advance());
        register(at as usize + 1, at, 1 << 17);
        rig.pass(true);
        assert!(rig.dead(slot));
        unregister(at as usize + 1, at);
        rig.pass(true);
        assert!(rig.dead(slot));
        (0..16).for_each(|_| crate::frame::test_advance());
        rig.pass(true);
        assert!(!rig.dead(slot));
        assert!(rig.host.shows_copy_in_test(slot, &window));
        assert!(rig.host.made(slot));
        write(at, 3);
        rig.pass(true);
        assert_eq!(self::held(&window, at), [3; LEN]);
        assert_eq!(rig.now(slot).map(|s| (s.0.id(), s.1, s.2)), Some((window.id(), at, LEN as u64)));
        drop(held);
    }
}

/// A draw's table entry goes by the same: the copy found until the slot goes
/// over, then that of the slot.
#[test]
fn a_draw_takes_a_slot_off_a_dead_copy() {
    let Some(rig) = Rig::new() else { return };
    let at = title();
    register(at as usize, at, 1 << 16);
    rig.view(1, at, true);
    let _ = rig.seen(1);
    unregister(at as usize, at);
    // Nothing written again: the same slot the whole time.
    assert!(rig.dead(1));
    assert!(rig.now(1).is_none());
    (0..8).for_each(|_| crate::frame::test_advance());
    let (copy, address, len) = rig.now(1).unwrap();
    assert_eq!((copy.id(), address, len), (rig.found(1).id(), at, LEN as u64));
    assert!(rig.host.shows_copy_in_test(1, &copy));
}

/// Title memory in place is the slot's own for as long as it stands; when it
/// is something else the slot goes over to a copy of that.
#[test]
fn a_slot_in_place_is_left_alone_until_its_memory_goes() {
    let Some(rig) = Rig::new() else { return };
    let at = title();
    let Some(place) = crate::shadow::window_in_place_in_test(at) else {
        eprintln!("not in place here");
        return;
    };
    rig.view(1, at + 0x1000, true);
    assert_eq!(rig.found(1).id(), place.id());
    // A buffer made over it: found, but the slot shows the memory itself.
    register(at as usize, at, 1 << 17);
    let copy = rig.found(1);
    assert_ne!(copy.id(), place.id());
    assert_eq!(rig.now(1).map(|s| s.0.id()), Some(place.id()));
    rig.pass(true);
    #[cfg(feature = "diagnostics")]
    assert_eq!(super::counts::verdict(&rig.host, 1), Some(super::counts::Verdict::InPlace));
    drop(place);
    assert_eq!(crate::shadow::in_place_let_go(at, 1 << 16), 1);
    assert!(rig.dead(1));
    rig.pass(true);
    #[cfg(feature = "diagnostics")]
    assert_eq!(super::counts::verdict(&rig.host, 1), Some(super::counts::Verdict::Dead));
    (0..16).for_each(|_| crate::frame::test_advance());
    rig.pass(true);
    assert!(rig.host.shows_copy_in_test(1, &copy));
    unregister(at as usize, at);
}

/// A view that reaches past its copy is served what the copy holds.
#[test]
fn a_view_past_its_copys_end_is_served_to_the_end() {
    let Some(rig) = Rig::new() else { return };
    let at = title();
    // A buffer that ends in the view, with another over the rest; the host's
    // buffers are 64 KiB, so the view is made.
    let end = at + 0x1_0000 - 64;
    register(at as usize, at, end - at);
    let view = end - 64;
    write(view, 1);
    let resource = [1u32, 0, 0, 0, (end - at) as u32, 0, 1, 1 | 1 << 16, 0, 1, 0, 1, 0, 0];
    let mut words = [0u32; 16];
    words[..10].copy_from_slice(&[39, 1, 5768, 0, (view - at) as u32 / 4, 0, LEN as u32 / 4, 0, 1, 0]);
    (words[10], words[11]) = (at as u32, (at >> 32) as u32);
    crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &words, rig.heap.handle(1).unwrap());
    let copy = rig.found(1);
    assert_eq!(copy.span(), (at, end - at), "found by the buffer the view is of");
    assert!(rig.host.shows_copy_in_test(1, &copy));
    let (shown, address, len) = rig.now(1).unwrap();
    assert_eq!((shown.id(), address, len), (copy.id(), view, 64));
    unregister(at as usize, at);
}

/// Title memory that is write-watched: each window knows for itself what it
/// missed, however often another one asked what changed meanwhile.
#[test]
fn an_old_window_of_watched_memory_gets_what_it_missed() {
    let Some(rig) = Rig::new() else { return };
    const MEM_WRITE_WATCH: u32 = 0x20_0000;
    // SAFETY: memory of our own, never given back.
    let start = unsafe {
        let room = mem::VirtualAlloc(std::ptr::null(), 24 << 20, mem::MEM_RESERVE | MEM_WRITE_WATCH, mem::PAGE_READWRITE) as u64;
        let at = room.next_multiple_of(CELL);
        assert!(!mem::VirtualAlloc(at as _, 12 << 20, mem::MEM_COMMIT, mem::PAGE_READWRITE).is_null());
        crate::watch::title_memory_made_anew(at as usize, 12 << 20);
        at
    };
    let at = start + 2 * CELL;
    // Two pieces of the view's window, on pages of their own.
    let other = at + 0x8_0000;
    for piece in [at, other] {
        write(piece, 1);
    }
    let long = find(start + 0x1_0100, 1).unwrap();
    rig.view(1, at, false);
    rig.view(2, other, false);
    rig.pass(false);
    assert_eq!((held(&long, at), held(&long, other)), (vec![1; LEN], vec![1; LEN]));
    let new = find(at + 0x100, 1).unwrap();
    assert_ne!(new.id(), long.id());
    // Many refreshes of the new one, each of which asks (and resets) what
    // the title wrote; the last of them after nothing was written.
    for byte in 2..10 {
        write(if byte % 2 == 0 { at } else { other }, byte);
        rig.pass(false);
        assert_eq!(held(&new, if byte % 2 == 0 { at } else { other }), [byte; LEN]);
    }
    rig.pass(false);
    assert_eq!((held(&long, at), held(&long, other)), (vec![1; LEN], vec![1; LEN]), "the defect");
    assert!(!new.unwatched() && !long.unwatched(), "watched");
    rig.pass(true);
    assert_eq!((held(&long, at), held(&long, other)), (vec![8; LEN], vec![9; LEN]), "all it missed");
    // Both by turns.
    write(at, 20);
    rig.pass(true);
    write(other, 21);
    rig.pass(false);
    rig.pass(true);
    assert_eq!((held(&long, at), held(&long, other)), (vec![20; LEN], vec![21; LEN]));
}

/// A copy in the card's memory: what the slot shows goes up to it.
#[test]
fn an_old_copy_on_the_card_gets_its_bytes_sent() {
    let Some(rig) = Rig::new() else { return };
    let at = title();
    write(at, 1);
    register(at as usize, at, 8 << 20);
    rig.view(1, at, true);
    let big = rig.found(1);
    if !big.carded() {
        // (No card with room, or a higher limit.)
        unregister(at as usize, at);
        return;
    }
    rig.pass(false);
    // A smaller buffer inside it is found from now on.
    register(at as usize + 1, at, 1 << 16);
    let small = rig.found(1);
    assert_ne!(small.id(), big.id());
    let sent = |copy: &Shadow| copy.card_dirty_now().iter().any(|&(a, e)| a == 0 && e >= LEN);
    let before = big.card_dirty_now();
    write(at, 2);
    rig.pass(false);
    assert_eq!((held(&big, at), big.card_dirty_now()), (vec![1; LEN], before), "the defect");
    rig.pass(true);
    assert_eq!(held(&big, at), [2; LEN]);
    assert!(sent(&big), "to be sent to the card: {:x?}", big.card_dirty_now());
    unregister(at as usize + 1, at);
    unregister(at as usize, at);
}

/// The slots of a draw's own table: a list that binds the table again after
/// another window was made refreshes and writes the copy its slots are on.
#[test]
fn a_lists_own_table_keeps_its_copy() {
    use crate::descriptor::host::{list_views, listed_view};
    let Some(rig) = Rig::new() else { return };
    let start = title();
    let at = start + 2 * CELL;
    let long = find(start + 0x1_0100, 1).unwrap();
    rig.view(1, at, false);
    let view = rig.seen(1);
    let words = crate::descriptor::record_at(rig.heap.handle(1).unwrap()).unwrap();
    let first = rig.host.dynamic(4).unwrap();
    for (on, recording) in [(true, u64::MAX - 1), (false, u64::MAX)] {
        FORCED.set(Some(on));
        rig.host.make_at(first, &view);
        rig.host.make_listed(recording, words, first + 1).unwrap();
        // The second table of the recording: the descriptor is copied.
        rig.host.make_listed(recording, words, first + 2).unwrap();
        FORCED.set(None);
        assert!(listed_view(recording, words).is_some() && list_views());
        for slot in first..first + 3 {
            let shown = rig.host.slot_copy(slot, &view).map(|s| s.0.id());
            assert_eq!(shown, on.then(|| long.id()), "{slot} {on}");
        }
    }
    FORCED.set(Some(true));
    rig.host.make_at(first, &view);
    rig.host.make_listed(u64::MAX - 1, words, first + 1).unwrap();
    find(at + 0x100, 1).unwrap();
    assert_ne!(rig.found(1).id(), long.id());
    // (Made on the window from before, copied after the other was made.)
    rig.host.make_listed(u64::MAX - 1, words, first + 2).unwrap();
    FORCED.set(None);
    for slot in first..first + 3 {
        assert_eq!(rig.host.slot_copy(slot, &view).unwrap().0.id(), long.id(), "{slot}");
    }
    rig.host.make_null(first);
    assert!(rig.host.slot_copy(first, &view).is_none());
}

/// A slot written anew shows the copy found then, and one written null or
/// with a constant buffer shows none.
#[test]
fn a_slot_made_again_shows_what_is_found_then() {
    let Some(rig) = Rig::new() else { return };
    let start = title();
    let at = start + 2 * CELL;
    let long = find(start + 0x1_0100, 1).unwrap();
    rig.view(1, at, false);
    assert_eq!(rig.host.slot_copy(1, &rig.seen(1)).unwrap().0.id(), long.id());
    let last = find(at + 0x100, 1).unwrap();
    rig.view(1, at + 256, false);
    let view = rig.seen(1);
    let (copy, address, len) = rig.host.slot_copy(1, &view).unwrap();
    assert_eq!((copy.id(), address, len), (last.id(), at + 256, LEN as u64));
    assert_eq!(buffer_copy(&view).unwrap().0.id(), last.id());
    // Not for a view its copy does not hold.
    rig.view(2, start, false);
    assert!(rig.host.slot_copy(1, &rig.seen(2)).is_none());
    crate::descriptor::create_cbv(std::ptr::null(), &[at as u32, (at >> 32) as u32, 256, 0], rig.heap.handle(1).unwrap());
    let _ = rig.host.mirror(1, rig.heap.handle(1).unwrap(), true);
    assert!(rig.host.slot_copy(1, &view).is_none());
}

/// Views that start on no element of their window have a copy of their own
/// bytes, twelve-byte elements among them: that is what is served.
#[test]
fn a_view_with_its_own_bytes_is_served_from_them() {
    let Some(rig) = Rig::new() else { return };
    let start = title();
    let at = start + 2 * CELL + 8;
    write(at, 1);
    let long = find(start + 0x1_0100, 1).unwrap();
    assert!(!(at - long.span().0).is_multiple_of(12), "on no element");
    // R32G32B32_FLOAT, ten elements.
    rig.view_of(1, at, false, [6, 1, 5768, 0, 0, 0, 10, 0, 0, 0]);
    let (copy, address, len) = rig.host.slot_copy(1, &rig.seen(1)).unwrap();
    assert_eq!((address, len), (at, 120));
    assert_eq!(copy.id(), rig.found(1).id());
    assert_eq!(copy.span(), (at, 120));
    assert!(rig.host.shows_copy_in_test(1, &copy) && copy.id() != long.id());
    // Off its elements in the window of another cell, too: the same bytes.
    find(start + 2 * CELL + 0x100, 1).unwrap();
    assert_eq!(rig.host.slot_copy(1, &rig.seen(1)).unwrap().0.id(), copy.id());
    write(at, 2);
    rig.pass(true);
    assert_eq!(held_of(&copy, at, 120), [2; 120]);
}

/// A draw that reads the title's own slot through a table brings the copy
/// the slot shows up to date, and what it may write through the slot is
/// declared there.
#[test]
fn a_draw_reads_and_writes_the_copy_its_slot_shows() {
    let Some(rig) = Rig::new() else { return };
    let device = crate::host::host().unwrap();
    let start = title();
    let at = start + 2 * CELL;
    let long = find(start + 0x1_0100, 1).unwrap();
    for (slot, unordered) in [(1, false), (2, true)] {
        rig.view(slot, at, unordered);
        assert_eq!(rig.found(slot).id(), long.id());
    }
    let last = find(at + 0x100, 1).unwrap();
    let heap: *const Heap = rig.heap;
    for (slot, kind) in [(1u32, ResourceType::Srv), (2, ResourceType::Uav)] {
        let used = UsedResource {
            kind,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 4,
            dwords: 4,
            user_data: 4,
            slot: 1,
        };
        for (on, copy) in [(false, &last), (true, &long)] {
            let list = device.new_list().unwrap();
            let mut state = crate::draw::State::default();
            state.set_heaps(&[heap.cast()]);
            state.set_table(true, 1, rig.heap.handle(slot).unwrap());
            FORCED.set(Some(on));
            state.table_entry(&list, &used, true);
            FORCED.set(None);
            let [refreshed, written] = list.ranges_in_test();
            assert_eq!(refreshed, [(copy.id(), at as usize, LEN)], "slot {slot}, {on}");
            let want = if kind == ResourceType::Uav { vec![(copy.id(), at as usize, LEN)] } else { vec![] };
            assert_eq!(written, want, "slot {slot}, {on}");
        }
    }
}

/// The same of a draw's table made afresh, bound again in the same list after
/// another window was made: from the known table, and in a table that holds
/// the same view again.
#[test]
fn a_draws_own_table_is_refreshed_where_its_slots_are() {
    let Some(rig) = Rig::new() else { return };
    let device = crate::host::host().unwrap();
    let heap: *const Heap = rig.heap;
    let used = |kind, at: u32, dwords| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords: at,
        lower_bound: 0,
        stride: 4,
        dwords,
        user_data: 4,
        slot: 1,
    };
    let plan = crate::draw::TablePlan::new(&[used(ResourceType::Cbv, 0, 4), used(ResourceType::Uav, 8, 4)], &[]);
    for on in [false, true] {
        let start = title();
        let at = start + 2 * CELL;
        let long = find(start + 0x1_0100, 1).unwrap();
        // Two tables: a constant buffer, the view.
        for first in [0u32, 4] {
            let constant = start + 0x100 * u64::from(first + 1);
            let words = [constant as u32, (constant >> 32) as u32, 256, 0];
            crate::descriptor::create_cbv(std::ptr::null(), &words, rig.heap.handle(first).unwrap());
            rig.view(first + 1, at, true);
        }
        let list = device.new_list().unwrap();
        let mut state = crate::draw::State::default();
        state.set_heaps(&[heap.cast()]);
        let mut bind = |first: u32| {
            state.set_table(true, 1, rig.heap.handle(first).unwrap());
            FORCED.set(Some(on));
            assert_eq!(state.tables(&list, &plan, &[], true).len(), 1);
            FORCED.set(None);
        };
        bind(0);
        let on_long = (long.id(), at as usize, LEN);
        let uavs = |all: &[(u64, usize, usize)]| all.iter().copied().filter(|r| r.1 == at as usize).collect::<Vec<_>>();
        assert_eq!(uavs(&list.ranges_in_test()[1]), [on_long]);
        let last = find(at + 0x100, 1).unwrap();
        assert_ne!(rig.found(1).id(), long.id());
        let want = if on { vec![on_long] } else { vec![on_long, (last.id(), at as usize, LEN)] };
        for first in [0, 4] {
            bind(first);
            let [refreshed, written] = list.ranges_in_test();
            assert_eq!((uavs(&refreshed), uavs(&written)), (want.clone(), want.clone()), "table {first}, {on}");
        }
    }
}

/// Where the slot shows what is found, the switch changes nothing of what
/// the pass asks for.
#[test]
fn slots_that_show_what_is_found_are_passed_over_alike() {
    let Some(rig) = Rig::new() else { return };
    let start = title();
    find(start + 0x1_0100, 1).unwrap();
    for slot in 0..4 {
        rig.view(slot, start + u64::from(slot) * 0x30_0000, slot == 3);
    }
    let asks = |on| {
        FORCED.set(Some(on));
        let mut all = Vec::new();
        for _ in 0..17 {
            let pass = crate::draw::heap_buffer_pass(rig.heap, &rig.host, crate::frame::current());
            all = pass.into_iter().map(|(copy, from, to)| (copy.id(), from, to)).collect();
        }
        FORCED.set(None);
        all.sort_unstable();
        all
    };
    let off = asks(false);
    assert!(!off.is_empty());
    assert_eq!(asks(true), off);
}

#[cfg(feature = "diagnostics")]
mod told {
    use super::super::counts::*;
    use super::*;

    #[test]
    fn old_bytes_are_told_from_bytes_on_their_way() {
        use Verdict::*;
        assert_eq!(judge(None, None, 5), (Unknown, None));
        assert_eq!(judge(Some((1, 2, 3)), Some((true, 4, 4)), 50), (Same, None));
        let first = Some((5, 2, 3));
        assert_eq!(judge(None, Some((false, 2, 3)), 5), (Changing, first));
        assert_eq!(judge(first, Some((false, 2, 3)), 5 + SETTLED - 1), (Changing, first));
        assert_eq!(judge(first, Some((false, 2, 3)), 5 + SETTLED), (Stale, first));
        // Title memory went on, the copy did not.
        assert_eq!(judge(first, Some((false, 9, 3)), 5 + SETTLED), (Behind, first));
        // A refresh came: looked at anew.
        assert_eq!(judge(first, Some((false, 9, 2)), 50), (Changing, Some((50, 9, 2))));
    }

    /// The pass tells a slot with old bytes from one whose bytes are the
    /// title's, and with the switch finds none.
    #[test]
    fn the_pass_tells_old_bytes() {
        let Some(rig) = Rig::new() else { return };
        let start = title();
        let at = start + 2 * CELL;
        write(at, 1);
        find(start + 0x1_0100, 1).unwrap();
        rig.view(1, at, false);
        rig.pass(false);
        assert_eq!(verdict(&rig.host, 1), None, "it shows what is found");
        find(at + 0x100, 1).unwrap();
        rig.pass(false);
        assert_eq!(verdict(&rig.host, 1), Some(Verdict::Same), "another copy, the same bytes");
        write(at, 2);
        rig.pass(false);
        assert_eq!(verdict(&rig.host, 1), Some(Verdict::Changing), "the first look");
        (0..SETTLED).for_each(|_| crate::frame::test_advance());
        rig.pass(false);
        assert_eq!(verdict(&rig.host, 1), Some(Verdict::Stale));
        rig.pass(true);
        rig.pass(true);
        assert_eq!(verdict(&rig.host, 1), Some(Verdict::Same), "brought up to date");
        assert!(line().starts_with("slots that show another host copy"));
    }
}
