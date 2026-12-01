//! The ranges of a host copy that shaders of a submission not yet copied back
//! may be writing, and a word beside them that says whether there are any.
//!
//! With `VICTORY_PENDING_FLAG=1` (off by default, A/B-able in-run) a look that
//! only asks whether something is pending reads the word, and takes the lock
//! only where it says so: most of a frame's 10,000 looks are at copies that
//! nothing writes.
//!
//! Why the word's answer is as good as the lock's:
//! - It changes only with the lock held: true before a range goes in
//!   ([`Held::push`]), false only where the last one went out (as the lock is
//!   let go, [`Held`]'s drop). So with the lock held it says what the list
//!   says, and the changes of both come in the same order, the lock's.
//! - A look that comes after a declaration (in the same thread, or handed on:
//!   the submission's lock, the jobs' queue) reads the word as the
//!   declaration left it or as something later left it: an atomic's readers
//!   never see an older value than one that happened before them. Later and
//!   false means the list was empty after the declaration, and the range had
//!   been copied back. The look may say "nothing" then, as the lock's would.
//! - A look that says "nothing" because the last range went out must see what
//!   the copy-back did before (title memory, the copy's number of its own
//!   state): the store that clears the word is `Release` and the look's load
//!   `Acquire`, as the lock's end and beginning would be. It comes with the
//!   lock still held, behind all that the copy-back does under it.
//! - A look beside a declaration, in no order with it, may miss it; with the
//!   lock it may come first as well. Nothing is written before such a look
//!   for the declaring thread to see (looks only read), so nothing hangs on
//!   their lock's other direction.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// Whether a look reads the word first.
fn flagged() -> bool {
    #[cfg(test)]
    if let Some(on) = FLAG_IN_TEST.get() {
        return on;
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_PENDING_FLAG") {
        return on;
    }
    // Read here: the word beside the pending ranges.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_PENDING_FLAG"))
}

#[cfg(test)]
thread_local! {
    /// [`flagged`], for what this thread does.
    pub(super) static FLAG_IN_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The ranges (from, to), and the word.
#[derive(Default)]
pub(super) struct Pending {
    ranges: Mutex<Vec<(usize, usize)>>,
    any: AtomicBool,
}

/// The ranges, held. Read as a slice; changed through its methods alone.
pub(super) struct Held<'a> {
    ranges: MutexGuard<'a, Vec<(usize, usize)>>,
    any: &'a AtomicBool,
}

impl Held<'_> {
    /// One more range.
    pub(super) fn push(&mut self, range: (usize, usize)) {
        self.any.store(true, Ordering::Release);
        self.ranges.push(range);
    }

    /// Only those `keep` says stay. (The word follows as this is dropped.)
    pub(super) fn retain(&mut self, keep: impl FnMut(&(usize, usize)) -> bool) {
        self.ranges.retain(keep);
    }
}

impl std::ops::Deref for Held<'_> {
    type Target = [(usize, usize)];
    fn deref(&self) -> &[(usize, usize)] {
        &self.ranges
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        // (The lock is still held: the fields go after this.)
        if self.ranges.is_empty() && self.any.load(Ordering::Relaxed) {
            self.any.store(false, Ordering::Release);
        }
    }
}

impl Pending {
    pub(super) fn hold(&self) -> Held<'_> {
        Held { ranges: crate::blocked::lock(&self.ranges, crate::blocked::Lane::Copies), any: &self.any }
    }

    /// Whether the word says that there is nothing.
    fn none(&self) -> bool {
        flagged() && !self.any.load(Ordering::Acquire)
    }

    /// Whether there are any.
    pub(super) fn any(&self) -> bool {
        !self.none() && !self.hold().is_empty()
    }

    /// Whether one of them holds a byte of `[from, to)`.
    pub(super) fn any_in(&self, from: usize, to: usize) -> bool {
        !self.none() && self.hold().iter().any(|&(a, e)| a < to && e > from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;

    /// What the word says with the lock held is what the list says, whatever
    /// several threads put in and take out: a store outside the lock, before
    /// or after, shows here.
    #[test]
    fn the_word_is_the_lists_under_the_lock() {
        let pending = Pending::default();
        let stop = AtomicBool::new(false);
        let looks = AtomicU64::new(0);
        std::thread::scope(|s| {
            for t in 0..4usize {
                let (pending, stop) = (&pending, &stop);
                s.spawn(move || {
                    let range = (t * 0x1000, t * 0x1000 + 0x100);
                    while !stop.load(Ordering::Relaxed) {
                        pending.hold().push(range);
                        pending.hold().retain(|r| *r != range);
                        std::thread::yield_now();
                    }
                });
            }
            for _ in 0..2 {
                let (pending, stop, looks) = (&pending, &stop, &looks);
                s.spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let held = pending.hold();
                        let (word, list) = (held.any.load(Ordering::Relaxed), !held.is_empty());
                        // (Not a panic with the threads beside still running.)
                        if word != list {
                            stop.store(true, Ordering::Relaxed);
                            panic!("the word says {word}, the list {list}");
                        }
                        drop(held);
                        looks.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            let began = std::time::Instant::now();
            while began.elapsed().as_millis() < 2000 && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            stop.store(true, Ordering::Relaxed);
        });
        assert!(looks.into_inner() > 1000, "hardly looked");
        assert!(!pending.any.into_inner(), "nothing is pending, and the word says so");
    }

    /// A look that comes after a declaration returned, on another thread,
    /// sees it, until the range is taken out; while other threads' ranges
    /// come and go on the same copy.
    #[test]
    fn a_look_after_a_declaration_sees_it() {
        let pending = Arc::new(Pending::default());
        // Declared so many rounds; looked at so many.
        let (declared, looked) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let stop = Arc::new(AtomicBool::new(false));
        std::thread::scope(|s| {
            for t in 1..4usize {
                let (pending, stop) = (pending.clone(), stop.clone());
                s.spawn(move || {
                    let range = (t << 20, (t << 20) + 64);
                    while !stop.load(Ordering::Relaxed) {
                        pending.hold().push(range);
                        std::thread::yield_now();
                        pending.hold().retain(|r| *r != range);
                        std::thread::yield_now();
                    }
                });
            }
            let looker = s.spawn({
                let (pending, declared, looked, stop) = (pending.clone(), declared.clone(), looked.clone(), stop.clone());
                move || {
                    FLAG_IN_TEST.set(Some(true));
                    let mut round = 0;
                    while !stop.load(Ordering::Relaxed) {
                        if declared.load(Ordering::Acquire) == round {
                            std::hint::spin_loop();
                            continue;
                        }
                        round += 1;
                        if !(pending.any() && pending.any_in(16, 17)) {
                            stop.store(true, Ordering::Relaxed);
                            panic!("round {round}: declared, and not seen");
                        }
                        assert!(!pending.any_in(128, 256), "another range's");
                        looked.store(round, Ordering::Release);
                    }
                    round
                }
            });
            let began = std::time::Instant::now();
            let mut round = 0u64;
            while began.elapsed().as_millis() < 2000 && !stop.load(Ordering::Relaxed) {
                round += 1;
                pending.hold().push((0, 64));
                declared.store(round, Ordering::Release);
                while looked.load(Ordering::Acquire) < round && !stop.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
                pending.hold().retain(|r| *r != (0, 64));
            }
            stop.store(true, Ordering::Relaxed);
            assert!(looker.join().is_ok(), "a declaration was missed");
            assert!(round > 100, "hardly looked: {round}");
        });
    }

    /// A look that finds nothing, after the last range went out, sees what was
    /// done under the lock behind the taking out: the word is cleared as the
    /// lock is let go, not before.
    #[test]
    fn a_look_that_finds_nothing_sees_what_the_copy_back_did() {
        let pending = Pending::default();
        // Rounds declared; rounds whose copy-back is counted.
        let (declared, own) = (AtomicU64::new(0), AtomicU64::new(0));
        let stop = AtomicBool::new(false);
        let (mut looks, mut between) = (0u64, 0u64);
        let mut missed = None;
        std::thread::scope(|s| {
            s.spawn(|| {
                for round in 1..=200_000u64 {
                    pending.hold().push((0, 64));
                    declared.store(round, Ordering::Release);
                    let mut held = pending.hold();
                    held.retain(|_| false);
                    // (Behind the taking out, with the lock held, as
                    // `copy_back_done` counts the copy's own state.)
                    for _ in 0..round % 64 {
                        std::hint::spin_loop();
                    }
                    own.store(round, Ordering::Relaxed);
                    drop(held);
                    // (Nothing pending for a moment, now and then.)
                    for _ in 0..round % 16 {
                        std::hint::spin_loop();
                    }
                }
                stop.store(true, Ordering::Release);
            });
            FLAG_IN_TEST.set(Some(true));
            while !stop.load(Ordering::Acquire) {
                let b = declared.load(Ordering::Acquire);
                if pending.any() {
                    continue;
                }
                // Round `b` is declared and no more: what took it out is seen.
                let seen = own.load(Ordering::Relaxed);
                if seen < b && missed.is_none() {
                    missed = Some((b, seen));
                }
                looks += 1;
                between += u64::from(b > 0 && b < 200_000);
            }
        });
        assert_eq!(missed, None, "(round declared, round seen): nothing pending, and its copy-back not seen");
        assert!(looks > 0 && between > 100, "{between} of {looks} looks found nothing between the rounds");
        assert!(!pending.any());
        FLAG_IN_TEST.set(None);
        assert_eq!(own.into_inner(), 200_000);
    }

    /// With the switch off the lock is asked, and both say the same.
    #[test]
    fn the_switch_changes_no_answer() {
        let pending = Pending::default();
        let both = |f: &dyn Fn() -> bool| {
            let answers = [false, true].map(|on| {
                FLAG_IN_TEST.set(Some(on));
                f()
            });
            FLAG_IN_TEST.set(None);
            assert_eq!(answers[0], answers[1]);
            answers[0]
        };
        assert!(!both(&|| pending.any()));
        pending.hold().push((100, 200));
        pending.hold().push((300, 400));
        assert!(both(&|| pending.any()));
        for (from, to, want) in [(0, 100, false), (0, 101, true), (199, 200, true), (200, 300, false), (399, 500, true)] {
            assert_eq!(both(&|| pending.any_in(from, to)), want, "{from}..{to}");
        }
        pending.hold().retain(|r| r.0 == 300);
        assert!(both(&|| pending.any()));
        pending.hold().retain(|_| false);
        assert!(!both(&|| pending.any()));
    }

    /// Nanoseconds a look at 4,500 copies' ranges, nothing pending, with the
    /// lock and with the word, alone and from five threads. Benchmark.
    #[test]
    #[ignore = "benchmark"]
    fn looks_cost() {
        let copies: Vec<Pending> = (0..4500).map(|_| Pending::default()).collect();
        for threads in [1usize, 5] {
            for on in [false, true] {
                const ROUNDS: usize = 200;
                let began = std::time::Instant::now();
                std::thread::scope(|s| {
                    for _ in 0..threads {
                        let copies = &copies;
                        s.spawn(move || {
                            FLAG_IN_TEST.set(Some(on));
                            let mut met = 0;
                            for _ in 0..ROUNDS {
                                met += copies.iter().filter(|c| std::hint::black_box(c).any_in(4096, 8192)).count();
                            }
                            assert_eq!(met, 0);
                        });
                    }
                });
                let ns = began.elapsed().as_nanos() as f64 / (ROUNDS * copies.len()) as f64;
                println!("{threads} threads, the word {}: {ns:.1} ns a look", if on { "first" } else { "not read" });
            }
        }
    }
}
