//! Diagnostics: which list of a frame the refreshes of the pass over the
//! heap's views went up with (counters alone; ReTerryDavis/ReVIctory b2a3e09a
//! gives them to the first list submitted that picks, VICTORY_SWEEP_FIRST
//! there. Here nothing is moved yet).
//!
//! The pass (`crate::draw` `heap_buffers`) is begun by whichever list is
//! translated first in a frame that picks views out of the heap, and its
//! refreshes are steps of that list. Lists are translated on many threads and
//! submitted in the title's order: a picker submitted before the list that
//! has them may run on what the copies held before. May: its own steps, or
//! another list's, may have brought them up to date, and with refreshes put
//! in front of a submission those of a later list of the same part come
//! before it too. These counts are of the order alone.
//!
//! A frame here is what is submitted between two presents, as the submitting
//! lane does them (shown or not). The pass goes by the title's frame waits
//! instead, at the translation: a list translated ahead of a wait and submitted
//! behind a present counts by the present.

use super::*;

/// What a list knows of it: the heap it picks from, whether it began the
/// heap's pass, and the refreshes the pass found (known at its close).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pick {
    pub(super) heap: usize,
    pub(super) began: bool,
    pub(super) found: usize,
}

impl Pick {
    /// It holds refreshes.
    fn has(&self) -> bool {
        self.began && self.found > 0
    }
}

/// A list's picks, a heap each.
#[derive(Default)]
pub(crate) struct Picks(Vec<Pick>);

impl Picks {
    pub(super) fn picks(&mut self, heap: usize) {
        if !self.0.iter().any(|p| p.heap == heap) {
            self.0.push(Pick { heap, began: false, found: 0 });
        }
    }

    pub(super) fn began(&mut self, heap: usize) {
        self.picks(heap);
        self.0.iter_mut().filter(|p| p.heap == heap).for_each(|p| p.began = true);
    }

    /// The pass over `heap` that the list began found `n` refreshes.
    pub(super) fn found(&mut self, heap: usize, n: usize) {
        self.0.iter_mut().filter(|p| p.heap == heap && p.began).for_each(|p| p.found += n);
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

/// A heap in the frame being submitted.
struct Seen {
    heap: usize,
    /// The submission of its first picker, and whether that one has refreshes.
    first: (u64, bool),
    /// The first picker that has refreshes (began a pass that found some): its
    /// submission.
    has: Option<u64>,
    pickers: u64,
    passes: u64,
    empty: u64,
}

#[derive(Default)]
struct Frames {
    /// Submissions so far.
    submissions: u64,
    heaps: Vec<Seen>,
    counts: [u64; KINDS],
}

/// Counts, of frames (a heap each): the first picker has the refreshes; a
/// later one of its submission; one of a later submission; there were none
/// (its passes found nothing); no pass. Then pickers, passes, and passes that
/// found nothing to refresh.
const KINDS: usize = 8;
const PICKERS: usize = 5;
const PASSES: usize = 6;
const EMPTY: usize = 7;

impl Frames {
    /// A submission's lists, in order.
    fn submitted(&mut self, lists: impl Iterator<Item = Pick>) {
        self.submissions += 1;
        let this = self.submissions;
        for p in lists {
            let i = self.heaps.iter().position(|s| s.heap == p.heap).unwrap_or_else(|| {
                self.heaps.push(Seen { heap: p.heap, first: (this, p.has()), has: None, pickers: 0, passes: 0, empty: 0 });
                self.heaps.len() - 1
            });
            let seen = &mut self.heaps[i];
            seen.pickers += 1;
            if p.has() {
                seen.has.get_or_insert(this);
            }
            if p.began {
                seen.passes += 1;
                seen.empty += u64::from(p.found == 0);
            }
        }
    }

    /// The frame is shown.
    fn shown(&mut self) {
        for s in self.heaps.drain(..) {
            let kind = match (s.first, s.has) {
                ((_, true), _) => 0,
                ((first, _), Some(has)) if first == has => 1,
                (_, Some(_)) => 2,
                (_, None) if s.passes > 0 => 3,
                (_, None) => 4,
            };
            self.counts[kind] += 1;
            self.counts[PICKERS] += s.pickers;
            self.counts[PASSES] += s.passes;
            self.counts[EMPTY] += s.empty;
        }
    }
}

static FRAMES: Mutex<Option<Frames>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Frames) -> R) -> R {
    f(FRAMES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Frames::default))
}

/// A submission's lists go, in this order (the submission lock is held).
pub(super) fn submitted(runs: &[&HostList]) {
    let mut picks = Vec::new();
    for list in runs {
        picks.extend_from_slice(&list.picks().0);
    }
    if !picks.is_empty() {
        with(|f| f.submitted(picks.into_iter()));
    }
}

/// A present is done: what is submitted from here on is the next frame's.
pub(crate) fn shown() {
    with(Frames::shown);
}

/// Tests: those that look at the frame being submitted, or end it.
#[cfg(test)]
pub(crate) fn one_in_test() -> std::sync::MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tests: a submission of one list that picks from `heap`.
#[cfg(test)]
pub(crate) fn submitted_in_test(heap: usize) {
    with(|f| f.submitted(std::iter::once(Pick { heap, began: false, found: 0 })));
}

/// Tests: of the frame being submitted, the pickers of `heap`, whether the
/// first one has refreshes and whether any has.
#[cfg(test)]
pub(crate) fn seen_in_test(heap: usize) -> Option<(u64, bool, bool)> {
    with(|f| f.heaps.iter().find(|s| s.heap == heap).map(|s| (s.pickers, s.first.1, s.has.is_some())))
}

/// For the frame line.
pub(super) fn log() {
    let c = with(|f| std::mem::take(&mut f.counts));
    let all: u64 = c[..PICKERS].iter().sum();
    if all == 0 {
        return;
    }
    let part = |n: u64| 100.0 * n as f64 / all as f64;
    tracing::info!(
        "the heap pass's refreshes by the order of the submissions: {all} frames with lists that pick from the heap: with the first such list \
         {} ({:.0}%), with a later one of its submission {} ({:.0}%), of a later submission {} ({:.0}%), passes that found nothing {} ({:.0}%), no pass {} ({:.0}%); \
         {:.1} such lists a frame; {} passes, {} of them found nothing to refresh (counted alone: nothing is moved)",
        c[0],
        part(c[0]),
        c[1],
        part(c[1]),
        c[2],
        part(c[2]),
        c[3],
        part(c[3]),
        c[4],
        part(c[4]),
        c[PICKERS] as f64 / all as f64,
        c[PASSES],
        c[EMPTY],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(heap: usize, began: bool) -> Pick {
        Pick { heap, began, found: usize::from(began) * 9 }
    }

    /// A refresh of some title memory.
    fn some_refresh() -> aside::Refresh {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        // SAFETY: memory of our own, kept.
        let at = unsafe { VirtualAlloc(std::ptr::null(), 64 << 10, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as u64;
        (crate::shadow::find(at, 64).expect("a host copy"), at, at + 64)
    }

    /// Each frame by where its refreshes went, whatever order the lists were
    /// translated in; a present ends a frame, and one without pickers is none.
    #[test]
    fn frames_are_told_by_the_list_that_has_the_refreshes() {
        let mut f = Frames::default();
        let mut frame = |submissions: &[&[Pick]]| {
            submissions.iter().for_each(|s| f.submitted(s.iter().copied()));
            f.shown();
            std::mem::take(&mut f.counts)
        };
        let (a, b) = (pick(1, true), pick(1, false));
        assert_eq!(frame(&[&[a, b], &[b]]), [1, 0, 0, 0, 0, 3, 1, 0]);
        assert_eq!(frame(&[&[b, a]]), [0, 1, 0, 0, 0, 2, 1, 0]);
        assert_eq!(frame(&[&[b], &[a, b]]), [0, 0, 1, 0, 0, 3, 1, 0]);
        assert_eq!(frame(&[&[b], &[b]]), [0, 0, 0, 0, 1, 2, 0, 0]);
        assert_eq!(frame(&[]), [0; KINDS]);
        // The first and a later one (another frame's pass): with the first.
        assert_eq!(frame(&[&[a], &[a]]), [1, 0, 0, 0, 0, 2, 2, 0]);
        // Two passes: the first of them is the one that counts.
        assert_eq!(frame(&[&[b, a], &[a]]), [0, 1, 0, 0, 0, 3, 2, 0]);
        // What a frame before had is not this one's.
        assert_eq!(frame(&[&[a]]), [1, 0, 0, 0, 0, 1, 1, 0]);
        assert_eq!(frame(&[&[b]]), [0, 0, 0, 0, 1, 1, 0, 0]);
        // Two heaps, each its own.
        assert_eq!(frame(&[&[pick(2, false), a]]), [1, 0, 0, 0, 1, 2, 1, 0]);
        // A pass that found nothing holds nothing: there was nothing to have,
        // or a later list has it.
        let empty = Pick { found: 0, ..a };
        assert_eq!(frame(&[&[empty]]), [0, 0, 0, 1, 0, 1, 1, 1]);
        assert_eq!(frame(&[&[empty, a]]), [0, 1, 0, 0, 0, 2, 2, 1]);
        assert_eq!(frame(&[&[empty], &[b], &[a]]), [0, 0, 1, 0, 0, 3, 2, 1]);
        assert_eq!(frame(&[&[a], &[empty]]), [1, 0, 0, 0, 0, 2, 2, 1]);
    }

    /// A list's picks: the heap once, the pass it began, what that found;
    /// nothing of it in a list reset.
    #[test]
    fn a_list_notes_what_it_picks_and_began() {
        let Some(host) = super::super::alone::tests::card() else { return };
        let list = host.new_list().expect("a host list");
        list.picks().picks(7);
        list.picks().picks(7);
        list.picks().picks(8);
        assert_eq!(list.picks().0, [pick(7, false), pick(8, false)]);
        // As the recorder does: what is found is there at the close.
        list.picks().began(8);
        let refresh = some_refresh();
        list.refreshes_coming(8, move || vec![refresh.clone(), refresh]);
        list.close();
        assert_eq!(list.picks().0, [pick(7, false), Pick { heap: 8, began: true, found: 2 }]);
        list.reset();
        assert_eq!(list.picks().0, []);
        list.picks().began(9);
        list.picks().found(9, 3);
        list.picks().found(7, 5);
        assert_eq!(list.picks().0, [Pick { heap: 9, began: true, found: 3 }]);
        list.close();
    }

    /// A list that runs a shader that picks out of a title heap notes it (each
    /// heap, though the pass is begun once a list), and the frame's first one
    /// that it began the pass; no other of the frame does. A submission tells.
    #[test]
    fn the_recorder_notes_the_pickers_and_the_submission_tells() {
        let host = super::super::alone::tests::card();
        let Some(host) = host else { return };
        let heap = crate::descriptor::heap_in_test(8);
        let at = std::ptr::from_ref(heap) as usize;
        let picker = |heaps: &[&crate::descriptor::Heap]| {
            let list = host.new_list().expect("a host list");
            for &heap in heaps {
                let mut state = crate::draw::State::default();
                state.set_heaps(&[std::ptr::from_ref(heap).cast()]);
                state.heap_buffers_in_test(&list).expect("a table of strides");
                state.heap_buffers_in_test(&list).expect("a table of strides");
            }
            list.close();
            list
        };
        let of = |list: &HostList| list.picks().0.clone();
        // Two lists of one frame, the first of them the frame's first picker.
        // (Other tests end frames, and their lists pick: such a frame is not
        // told by, and another is taken.)
        let lists = (0..1000)
            .find_map(|_| {
                crate::frame::test_advance();
                let frame = crate::frame::current();
                let lists = [picker(&[heap]), picker(&[heap])];
                for list in &lists {
                    assert_eq!(of(list).iter().map(|p| p.heap).collect::<Vec<_>>(), [at]);
                }
                let [first, second] = [0, 1].map(|n| of(&lists[n])[0].began);
                (frame == crate::frame::current() && first && !second).then_some(lists)
            })
            .expect("no frame had one pass, begun by its first picker");
        // A list that picks from two heaps notes both.
        let other = crate::descriptor::heap_in_test(8);
        let both = picker(&[heap, other]);
        assert_eq!(of(&both).iter().map(|p| p.heap).collect::<Vec<_>>(), [at, std::ptr::from_ref(other) as usize]);
        // The first one's pass found some.
        lists[0].picks().found(at, 3);
        let _one = one_in_test();
        assert_eq!(seen_in_test(at), None);
        host.execute(&[&lists[1], &lists[0]]);
        assert_eq!(seen_in_test(at), Some((2, false, true)), "the later one has them");
        shown();
        assert_eq!(seen_in_test(at), None, "the frame did not end");
        host.execute(&[&lists[0], &lists[1]]);
        assert_eq!(seen_in_test(at), Some((2, true, true)), "the first one has them");
        shown();
    }
}
