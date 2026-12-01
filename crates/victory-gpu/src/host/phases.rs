//! Diagnostics: what the waits for landings are made of. One thread lands
//! flights; it says which phase it is in, and a wait takes how much of each
//! phase passed meanwhile. So the parts of a wait are all of it.

use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

/// What the thread that lands flights does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Phase {
    /// Nothing in the line.
    Idle,
    /// The card runs the line's first flight.
    Card,
    /// Looks through what is to come back.
    Look,
    /// The card copies what is to come back.
    Fetch,
    /// What came goes into title memory.
    Merge,
    /// The title is told, and what is left.
    Rest,
    /// Textures' and buffers' read-backs.
    ReadBack,
    /// The fills and copies of card steps are looked at and let go.
    Steps,
    /// The plans and the lists' tables are given back.
    Lists,
}

const PHASES: usize = 9;
pub(super) type Parts = [u64; PHASES];

/// Nanoseconds of each phase so far; the one it is in, and since when.
struct Clock {
    done: Parts,
    now: Phase,
    since: u64,
    /// When waiters were last woken.
    told: u64,
}

impl Clock {
    const fn new() -> Clock {
        Clock { done: [0; PHASES], now: Phase::Idle, since: 0, told: 0 }
    }

    fn enter(&mut self, phase: Phase, at: u64) {
        self.done[self.now as usize] += at.saturating_sub(self.since);
        (self.now, self.since) = (phase, at.max(self.since));
    }

    fn at(&self, at: u64) -> Parts {
        let mut parts = self.done;
        parts[self.now as usize] += at.saturating_sub(self.since);
        parts
    }
}

/// The waits' sums since the last line of the log, for a reason to wait.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Sums {
    waits: u64,
    parts: Parts,
    /// From the last waking to the waiter's going on (in the parts, too).
    woken: u64,
    /// Flights in the line when the wait began.
    ahead: u64,
}

impl Sums {
    fn add(&mut self, from: &Parts, to: &Parts, woken: u64, ahead: u64) {
        self.waits += 1;
        for (sum, (from, to)) in self.parts.iter_mut().zip(from.iter().zip(to)) {
            *sum += to - from;
        }
        self.woken += woken;
        self.ahead += ahead;
    }
}

/// Waits for title memory read (learned pages), and all others.
const KINDS: usize = 2;

static CLOCK: Mutex<Clock> = Mutex::new(Clock::new());
static SUMS: Mutex<[Sums; KINDS]> = Mutex::new([Sums { waits: 0, parts: [0; PHASES], woken: 0, ahead: 0 }; KINDS]);

fn lock<T>(of: &'static Mutex<T>) -> MutexGuard<'static, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

fn ns() -> u64 {
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    START.elapsed().as_nanos() as u64
}

/// The thread that lands flights is in this phase from now on.
pub(super) fn enter(phase: Phase) {
    let mut clock = lock(&CLOCK);
    // (The time is taken behind the lock: it never goes back.)
    let at = ns();
    clock.enter(phase, at);
}

/// Waiters are woken now.
pub(super) fn told() {
    let mut clock = lock(&CLOCK);
    clock.told = ns();
}

/// A wait that began.
pub(super) struct Wait {
    from: Parts,
    began: u64,
    ahead: u64,
}

pub(super) fn begin(ahead: usize) -> Wait {
    let clock = lock(&CLOCK);
    let began = ns();
    Wait { from: clock.at(began), began, ahead: ahead as u64 }
}

pub(super) fn end(wait: Wait, read: bool) {
    let (to, woken) = {
        let clock = lock(&CLOCK);
        let at = ns();
        (clock.at(at), at.saturating_sub(clock.told.max(wait.began)))
    };
    lock(&SUMS)[usize::from(!read)].add(&wait.from, &to, woken, wait.ahead);
}

/// A line for each kind of wait, a frame's share.
pub(super) fn report(frames: f64) {
    let sums = std::mem::take(&mut *lock(&SUMS));
    for (sums, kind) in sums.iter().zip(["title memory read", "all else"]) {
        tracing::info!("{}", said(sums, kind, frames));
    }
}

fn said(sums: &Sums, kind: &str, frames: f64) -> String {
    let p = sums.parts.map(|ns| ns as f64 / 1e6 / frames);
    let all: f64 = p.iter().sum();
    format!(
        "waits for landings, {kind}, per frame: {:.1} waits, {all:.1} ms, of it the card running {:.1}, looking through {:.1}, \
         the card fetching {:.1}, merging {:.1}, the rest {:.1}, nothing in the line {:.1} (and read-backs {:.1}, steps {:.1}, lists {:.1}); {:.1} of it after the waking; \
         {:.1} flights in the line when it began",
        sums.waits as f64 / frames,
        p[Phase::Card as usize],
        p[Phase::Look as usize],
        p[Phase::Fetch as usize],
        p[Phase::Merge as usize],
        p[Phase::Rest as usize],
        p[Phase::Idle as usize],
        p[Phase::ReadBack as usize],
        p[Phase::Steps as usize],
        p[Phase::Lists as usize],
        sums.woken as f64 / 1e6 / frames,
        sums.ahead as f64 / sums.waits.max(1) as f64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_are_all_of_a_wait() {
        let mut clock = Clock::new();
        clock.enter(Phase::Card, 100);
        // It begins in the middle of a phase and ends in the middle of one.
        let from = clock.at(150);
        clock.enter(Phase::Look, 400);
        clock.enter(Phase::Fetch, 450);
        clock.enter(Phase::Merge, 700);
        clock.enter(Phase::Rest, 800);
        clock.enter(Phase::Idle, 850);
        let to = clock.at(900);
        let mut sums = Sums::default();
        sums.add(&from, &to, 50, 3);
        let of = |p: Phase| sums.parts[p as usize];
        assert_eq!(sums.parts.iter().sum::<u64>(), 900 - 150);
        assert_eq!((of(Phase::Card), of(Phase::Look), of(Phase::Fetch)), (250, 50, 250));
        assert_eq!((of(Phase::Merge), of(Phase::Rest), of(Phase::Idle)), (100, 50, 50));
    }

    #[test]
    fn a_phase_twice_is_added_up_and_one_in_one_phase_is_all_that() {
        let mut clock = Clock::new();
        clock.enter(Phase::Card, 0);
        let from = clock.at(10);
        for i in 0..5 {
            clock.enter(Phase::Look, 100 + i * 100);
            clock.enter(Phase::Card, 150 + i * 100);
        }
        let to = clock.at(700);
        assert_eq!(to[Phase::Look as usize] - from[Phase::Look as usize], 250);
        assert_eq!(to.iter().sum::<u64>() - from.iter().sum::<u64>(), 690);
        let (from, to) = (clock.at(700), clock.at(760));
        assert_eq!(to[Phase::Card as usize] - from[Phase::Card as usize], 60);
    }

    #[test]
    fn the_line_says_a_frames_share() {
        let mut sums = Sums::default();
        sums.add(&[0; PHASES], &[0, 30_000_000, 2_000_000, 4_000_000, 3_000_000, 1_000_000, 0, 0, 0], 500_000, 4);
        sums.add(&[0; PHASES], &[0; PHASES], 0, 2);
        let line = said(&sums, "x", 2.0);
        assert!(line.contains("1.0 waits, 20.0 ms, of it the card running 15.0, looking through 1.0"), "{line}");
        assert!(line.contains("fetching 2.0, merging 1.5, the rest 0.5, nothing in the line 0.0"), "{line}");
        assert!(line.contains("3.0 flights in the line"), "{line}");
    }
}
