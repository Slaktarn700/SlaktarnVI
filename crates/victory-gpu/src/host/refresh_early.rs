//! A submission's refreshes begun while it waits for flights to land
//! (`VICTORY_REFRESH_EARLY=1`; off by default; A/B-able with
//! `VICTORY_AB=<s>,VICTORY_REFRESH_EARLY`).
//!
//! The submitting thread stands some 17 ms a frame waiting for flights whose
//! writes a fill reads, with the threads beside it idle, and then refreshes
//! its copies of title memory for some 16 ms (run gon). Here those threads
//! refresh some of the same ranges meanwhile.
//!
//! Nothing is left out: the submission asks and refreshes as before after its
//! wait, and takes what was written since. A refresh early is the one an
//! earlier submission would make: it is noted by the number of its own asking
//! ([`crate::watch::writes`]), so a page written after it is taken again.
//!
//! Only of copies no list ever declared shader writes to: nothing is
//! snapshot or compared of them, and no landing writes them. And only of
//! those the guards watch (view memory): the others' one asking for the whole
//! submission is cheaper than one each.
//!
//! The early refreshes are over, begun or not, before the submitting thread
//! goes on from its wait ([`Early::finish`]): none runs beside its preparing.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use super::{Batch, HostList, Step};
use crate::shadow::Shadow;

/// Whether early refreshes are made.
fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_REFRESH_EARLY") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_REFRESH_EARLY"))
}

type Span = (Arc<Shadow>, usize, usize);

struct State {
    spans: Vec<Span>,
    next: AtomicUsize,
    stop: AtomicBool,
    /// Threads at it now.
    running: Mutex<usize>,
    over: Condvar,
}

impl State {
    fn work(&self) {
        {
            let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            // (Under the lock: who stops finds it counted or it finds the stop.)
            if self.stop.load(Ordering::SeqCst) {
                return;
            }
            *running += 1;
        }
        #[cfg(feature = "diagnostics")]
        let began = std::time::Instant::now();
        while !self.stop.load(Ordering::SeqCst) {
            let Some((shadow, from, to)) = self.spans.get(self.next.fetch_add(1, Ordering::Relaxed)) else {
                break;
            };
            count(0, 1);
            if !shadow.nothing_new(*from, to - from) {
                count(1, 1);
                count(2, shadow.update(*from, to - from) as u64);
            }
        }
        #[cfg(feature = "diagnostics")]
        count(3, began.elapsed().as_nanos() as u64);
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        *running -= 1;
        if *running == 0 {
            self.over.notify_all();
        }
    }
}

/// Refreshes begun early; over when dropped.
pub(super) struct Early(Option<Arc<State>>);

impl Early {
    /// Begins those of the submission `runs`.
    pub(super) fn begin(runs: &[&HostList]) -> Early {
        if !on() {
            return Early(None);
        }
        #[cfg(feature = "diagnostics")]
        let began = std::time::Instant::now();
        let (spans, _) = Batch::default().front_spans_of(runs, &[], false);
        let mut written = std::collections::HashSet::new();
        for list in runs {
            for step in &list.deferred().copies {
                if let Step::GpuWrite(shadow, ..) = step {
                    written.insert(Arc::as_ptr(shadow) as usize);
                }
            }
        }
        let spans = spans.into_iter().filter(|s| !written.contains(&(Arc::as_ptr(&s.0) as usize))).collect();
        let early = Early::of(spans);
        #[cfg(feature = "diagnostics")]
        count(5, began.elapsed().as_nanos() as u64);
        early
    }

    /// Begins those of `spans` that may go early.
    fn of(mut spans: Vec<Span>) -> Early {
        spans.retain(|(shadow, ..)| shadow.goes_early());
        if spans.is_empty() {
            return Early(None);
        }
        let threads = spans.len();
        let state = Arc::new(State {
            spans,
            next: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            running: Mutex::new(0),
            over: Condvar::new(),
        });
        let of = state.clone();
        crate::shadow::wide_aside(threads, move || of.work());
        Early(Some(state))
    }

    /// No more is begun, and what was is over.
    pub(super) fn finish(&mut self) {
        let Some(state) = self.0.take() else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        let began = std::time::Instant::now();
        state.stop.store(true, Ordering::SeqCst);
        let mut running = state.running.lock().unwrap_or_else(|e| e.into_inner());
        while *running != 0 {
            running = state.over.wait(running).unwrap_or_else(|e| e.into_inner());
        }
        #[cfg(feature = "diagnostics")]
        count(4, began.elapsed().as_nanos() as u64);
    }
}

impl Drop for Early {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Since the last line: spans looked at, refreshed, bytes copied,
/// nanoseconds of the threads, of the submitting thread waiting for what was
/// begun, and of it finding what to begin.
#[cfg(feature = "diagnostics")]
static COUNTS: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

#[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
fn count(what: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    COUNTS[what].fetch_add(n, Ordering::Relaxed);
}

/// The frame lines' line, per frame.
#[cfg(feature = "diagnostics")]
pub(super) fn line(frames: f64) {
    let n: Vec<f64> = COUNTS.iter().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    if n.iter().all(|&v| v == 0.0) {
        return;
    }
    tracing::info!(
        "refreshes begun while a submission waits for flights per frame (VICTORY_REFRESH_EARLY=1): {:.0} spans looked at, {:.0} refreshed, \
         {:.2} MB copied, {:.2} ms of the threads; the submitting thread {:.2} ms finding them, {:.2} ms waiting for what was begun",
        n[0],
        n[1],
        n[2] / 1e6,
        n[3] / 1e6,
        n[5] / 1e6,
        n[4] / 1e6,
    );
}

#[cfg(test)]
pub(super) fn run_in_test(spans: Vec<Span>, wait: bool) {
    let mut early = Early::of(spans);
    if wait && let Some(state) = &early.0 {
        while state.next.load(Ordering::SeqCst) < state.spans.len() {
            std::thread::yield_now();
        }
    }
    early.finish();
    assert!(early.0.is_none(), "over");
}
