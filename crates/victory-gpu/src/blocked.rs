//! Diagnostics: what the submitting thread stands still for while it
//! prepares a submission (about 14 of its 28 ms a frame, which a profile of
//! running code does not show), and what a flush of refreshes is made of.
//!
//! Counted always, a few clock readings each:
//! - [`Wide`]: a call that spreads work over threads, by its number of jobs:
//!   giving them out, the caller's own jobs (with those of other callers it
//!   takes meanwhile), and from its last job to the end of the last worker's;
//! - [`lane_ns`]: the submitting thread's waits by what for, and its kernel
//!   and driver calls that may wait inside; what it does in a submission
//!   apart from what it does outside of one ([`inside`]). Nobody can time
//!   what is left from here: page faults, and a processor given to another
//!   thread;
//! - [`flushed`]: flushes by what forced them, with their spans;
//! - [`heaps_waited`]: a preparing's round of the heaps' records: how it was
//!   asked for, and how old it was when it was waited for;
//! - [`texture_looked`]: textures looked at twice in one submission.
//!
//! Of one flush in eight ([`flush`]) the whole time is split: an account
//! ([`part`]) is at one part at any moment, so that the parts' sum is the
//! time it took; the helpers' spans of that flush have accounts of their own
//! ([`span`]).
//!
//! Logged with the preparing's line ([`split_text`]) and with the submitting
//! thread's account ([`line`]). A build without diagnostics has nothing of it.

/// What an account is at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) enum Part {
    /// Nothing named below: the notes of the pages, comparing, our own lists.
    Rest,
    /// Looking which copies are known to copy nothing.
    Known,
    /// Asking about several copies at once.
    AskAhead,
    /// Giving jobs to the threads, and waking them.
    Wake,
    /// Doing another caller's jobs while waiting.
    Others,
    /// Waiting for the last worker.
    Last,
    /// A long copy spread over the threads (but for what is named).
    Spread,
    /// A texture's refresh beside the copies'.
    Texture,
    /// Asking what was written (kernel, guards, journal).
    Ask,
    /// Changing protections.
    Protect,
    /// Waiting for a lock.
    Lock,
    /// Copying title memory.
    Copy,
    /// Noting what is to go to the card.
    Send,
}

/// What forced a flush of refreshes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) enum Cause {
    /// In front of a submission's steps.
    Front,
    /// Before a copy into title memory.
    Copy,
    /// Before work of ours that may write title memory.
    Run,
    /// What is left at the end.
    End,
}

/// What [`lane_ns`] counts; those before [`Lane::Asking`] are waits, the
/// others calls into the kernel or the driver that may wait inside.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) enum Lane {
    SubmitLock,
    Flights,
    Card,
    Heaps,
    /// The guards' and the journal's locks, and ranges others ask about.
    Watch,
    /// The last workers of the landing's and the askings' pools.
    Pools,
    /// A texture another thread refreshes, or title memory being remapped.
    Textures,
    /// The host copies' own locks (what shaders write, what is taken, what
    /// goes up, the landing's merge).
    Copies,
    /// The lock of the flights' line (not the wait for flights).
    Line,
    /// The record of what a prepare did in title memory, or a copy there.
    CardSteps,
    /// The lock of the kept threads' queue, but for what is in a wait for the
    /// last worker.
    Jobs,
    Asking,
    Protecting,
    Reading,
    /// Giving lists to the queue, and its signals.
    Sending,
}

/// How a round of the heaps' records was asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) enum Asked {
    Submit,
    WaitGone,
    Prepare,
}

/// Where the submitting thread is in its preparing, for its waits for last
/// workers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) enum Place {
    Elsewhere,
    Asking,
    Front,
    Steps,
    End,
    Snapshots,
    Card,
}

#[cfg(feature = "diagnostics")]
pub(crate) use on::*;

#[cfg(feature = "diagnostics")]
mod on {
    use super::{Asked, Cause, Lane, Part, Place};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
    use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};
    use std::time::Instant;

    const PARTS: usize = 13;
    const _: () = assert!(Part::Send as usize + 1 == PARTS);
    type Parts = [u64; PARTS];
    type Counts<const N: usize> = [AtomicU64; N];

    const fn counts<const N: usize>() -> Counts<N> {
        [const { AtomicU64::new(0) }; N]
    }

    fn add(to: &[AtomicU64], what: &[u64]) {
        for (to, &n) in to.iter().zip(what) {
            if n != 0 {
                to.fetch_add(n, Relaxed);
            }
        }
    }

    fn take<const N: usize>(of: &Counts<N>) -> [f64; N] {
        std::array::from_fn(|i| of[i].swap(0, Relaxed) as f64)
    }

    fn ns(from: Instant, to: Instant) -> u64 {
        to.saturating_duration_since(from).as_nanos() as u64
    }

    /// The processor's own counter: a reading costs a sixth of the system's
    /// clock (60 ns under Proton), and there are thousands a frame here.
    #[derive(Clone, Copy)]
    struct Tick(u64);

    impl Tick {
        #[inline]
        fn now() -> Tick {
            // SAFETY: every processor this runs on has it.
            Tick(unsafe { std::arch::x86_64::_rdtsc() })
        }

        /// Nanoseconds from `from` to this.
        fn since(self, from: Tick) -> u64 {
            (self.0.saturating_sub(from.0) as f64 * ns_a_tick()) as u64
        }
    }

    #[cfg(test)]
    pub(super) fn tick_in_test() -> u64 {
        Tick::now().0
    }

    #[cfg(test)]
    pub(super) fn ns_a_tick_in_test() -> f64 {
        ns_a_tick()
    }

    /// Measured once against the system's clock.
    fn ns_a_tick() -> f64 {
        static EACH: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
        *EACH.get_or_init(|| {
            let began = Instant::now();
            rate(|| {
                let before = Tick::now().0;
                let clock = began.elapsed().as_nanos() as u64;
                (before, clock, Tick::now().0)
            })
        })
    }

    /// Nanoseconds a tick, from readings of the clock with the counter before
    /// and after it. A thread held up between two of them is seen by their
    /// distance, so of several readings the closest counts; and of five spans
    /// of a millisecond (the clock steps by 100 ns) the middle one.
    pub(super) fn rate(mut read: impl FnMut() -> (u64, u64, u64)) -> f64 {
        let mut close = || {
            let (a, ns, b) = (0..8).map(|_| read()).min_by_key(|r| r.2.saturating_sub(r.0)).expect("eight readings");
            (a / 2 + b / 2, ns)
        };
        let mut each: [f64; 5] = std::array::from_fn(|_| {
            let (tick, ns) = close();
            loop {
                let (tick_now, ns_now) = close();
                let took = ns_now.saturating_sub(ns);
                if took >= 1_000_000 {
                    break took as f64 / tick_now.saturating_sub(tick).max(1) as f64;
                }
                std::hint::spin_loop();
            }
        });
        each.sort_by(f64::total_cmp);
        each[2]
    }

    // -----------------------------------------------------------------------
    // The submitting thread.

    static LANE_ID: AtomicU32 = AtomicU32::new(0);

    thread_local! {
        static ON_LANE: bool = {
            let on = std::thread::current().name() == Some("victory-submit");
            if on {
                // SAFETY: a plain query.
                LANE_ID.store(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, Relaxed);
            }
            on
        };
        static PLACE: Cell<Place> = const { Cell::new(Place::Elsewhere) };
        static INSIDE: Cell<bool> = const { Cell::new(false) };
    }

    /// Whether this is the submitting thread.
    pub(crate) fn lane() -> bool {
        ON_LANE.try_with(|l| *l).unwrap_or(false)
    }

    /// The submitting thread's number (0: none seen yet).
    pub(crate) fn lane_id() -> u32 {
        LANE_ID.load(Relaxed)
    }

    /// The submitting thread is at `place` from now on.
    pub(crate) fn at(place: Place) {
        PLACE.set(place);
    }

    /// This thread's submission begins or ends: what it waits for is counted
    /// apart from here on ([`line`] is of the time in submissions).
    pub(crate) fn inside(inside: bool) {
        INSIDE.set(inside);
        PLACE.set(Place::Elsewhere);
    }

    const LANES: usize = 15;
    const _: () = assert!(Lane::Sending as usize + 1 == LANES);
    /// Outside of submissions, and inside.
    static LANE: [Counts<LANES>; 2] = [const { counts() }; 2];
    const PLACES: usize = 7;
    const _: () = assert!(Place::Card as usize + 1 == PLACES);
    static LAST_AT: Counts<PLACES> = counts();
    /// Outside of submissions.
    static LAST_OUTSIDE: AtomicU64 = AtomicU64::new(0);

    /// `ns` went on `what`, counted if this is the submitting thread.
    pub(crate) fn lane_ns(what: Lane, ns: u64) {
        if lane() {
            let inside = INSIDE.get();
            LANE[usize::from(inside)][what as usize].fetch_add(ns, Relaxed);
            #[cfg(test)]
            test::LANE.with(|l| l[usize::from(inside)][what as usize].set(l[usize::from(inside)][what as usize].get() + ns));
        }
    }

    /// `take`s a lock that was not free, at [`Part::Lock`] meanwhile;
    /// what it took, in nanoseconds.
    #[cold]
    fn waits_for<T>(take: impl FnOnce() -> T) -> (T, u64) {
        let _waiting = part(Part::Lock);
        let began = Instant::now();
        let got = take();
        (got, ns(began, Instant::now()))
    }

    /// `of`, locked; a wait for it is counted as the submitting thread's on
    /// `what`, and as a lock in a flush that is split. (Free: no clock read.)
    pub(crate) fn lock<T>(of: &Mutex<T>, what: Lane) -> MutexGuard<'_, T> {
        match of.try_lock() {
            Ok(held) => held,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let (held, ns) = waits_for(|| of.lock().unwrap_or_else(|e| e.into_inner()));
                lane_ns(what, ns);
                held
            }
        }
    }

    /// As [`lock`], to read.
    pub(crate) fn read<T>(of: &RwLock<T>, what: Lane) -> RwLockReadGuard<'_, T> {
        match of.try_read() {
            Ok(held) => held,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let (held, ns) = waits_for(|| of.read().unwrap_or_else(|e| e.into_inner()));
                lane_ns(what, ns);
                held
            }
        }
    }

    /// As [`lock`], to write.
    pub(crate) fn write<T>(of: &RwLock<T>, what: Lane) -> RwLockWriteGuard<'_, T> {
        match of.try_write() {
            Ok(held) => held,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let (held, ns) = waits_for(|| of.write().unwrap_or_else(|e| e.into_inner()));
                lane_ns(what, ns);
                held
            }
        }
    }

    // -----------------------------------------------------------------------
    // Accounts.

    struct Account {
        /// In use; and counting now (not while it stands, [`aside`]).
        held: Cell<bool>,
        on: Cell<bool>,
        part: Cell<Part>,
        /// What forced the flush it is of.
        cause: Cell<Cause>,
        since: Cell<Option<Tick>>,
        ns: [Cell<u64>; PARTS],
    }

    impl Account {
        /// The time since the last change belongs to the part it was at; now
        /// it is at `part`.
        fn to(&self, part: Part) {
            let now = Tick::now();
            if let Some(since) = self.since.replace(Some(now)) {
                let at = &self.ns[self.part.get() as usize];
                at.set(at.get() + now.since(since));
            }
            self.part.set(part);
        }

        fn begin(&self, at: Part, cause: Cause) {
            // (The first time measures: not in the account.)
            ns_a_tick();
            self.cause.set(cause);
            self.ns.iter().for_each(|n| n.set(0));
            self.part.set(at);
            self.since.set(Some(Tick::now()));
            self.held.set(true);
            self.on.set(true);
        }

        fn end(&self) -> Parts {
            self.to(Part::Rest);
            self.on.set(false);
            self.held.set(false);
            self.since.set(None);
            std::array::from_fn(|i| self.ns[i].get())
        }
    }

    thread_local! {
        static ACCOUNT: Account = const {
            Account {
                held: Cell::new(false),
                on: Cell::new(false),
                part: Cell::new(Part::Rest),
                cause: Cell::new(Cause::End),
                since: Cell::new(None),
                ns: [const { Cell::new(0) }; PARTS],
            }
        };
    }

    /// The account is at a part until this is dropped.
    #[must_use]
    pub(crate) struct At {
        /// The part it was at, and whether the account stood still meanwhile.
        back: Option<(Part, bool)>,
    }

    impl At {
        /// Another part from here on.
        pub(crate) fn then(&self, part: Part) {
            if matches!(self.back, Some((_, false))) {
                ACCOUNT.with(|a| a.to(part));
            }
        }
    }

    impl Drop for At {
        fn drop(&mut self) {
            if let Some((back, stood)) = self.back {
                ACCOUNT.with(|a| {
                    if stood {
                        a.on.set(true);
                    }
                    a.to(back);
                });
            }
        }
    }

    fn enter(part: Part, stand: bool) -> At {
        // (Asked in every copy: without an account one load and a branch.)
        let back = ACCOUNT.with(|a| {
            a.on.get().then(|| {
                let back = a.part.get();
                a.to(part);
                if stand {
                    a.on.set(false);
                }
                (back, stand)
            })
        });
        At { back }
    }

    /// This thread's account, if it has one, is at `part` until what comes
    /// back is dropped, and then at what it was at before.
    pub(crate) fn part(part: Part) -> At {
        enter(part, false)
    }

    /// As [`part`], and what is done meanwhile is not split: it is not the
    /// flush's own.
    pub(crate) fn aside(part: Part) -> At {
        enter(part, true)
    }

    /// What forced the flush this thread has an account of, if it has one (a
    /// flush that is split).
    pub(crate) fn sampled() -> Option<Cause> {
        ACCOUNT.with(|a| a.on.get().then(|| a.cause.get()))
    }

    const CAUSE_COUNT: usize = 4;
    const _: () = assert!(Cause::End as usize + 1 == CAUSE_COUNT);
    /// By what forced the flush: front flushes are few and long, others many
    /// and short, and what is split of each stands for its like alone.
    static FLUSHERS: [Counts<PARTS>; CAUSE_COUNT] = [const { counts() }; CAUSE_COUNT];
    static HELPERS: [Counts<PARTS>; CAUSE_COUNT] = [const { counts() }; CAUSE_COUNT];
    /// Flushes split, and their nanoseconds; spans in them, those that copied,
    /// and the bytes.
    static SPLIT: [Counts<5>; CAUSE_COUNT] = [const { counts() }; CAUSE_COUNT];

    /// A flush; split if it is one of eight.
    #[must_use]
    pub(crate) struct Flush(Option<Cause>);

    /// A flush that `cause` forced begins on this thread. One in eight is
    /// split, spread evenly but at no fixed step (a frame has about 32
    /// flushes: every eighth would be the same four ones).
    pub(crate) fn flush(cause: Cause) -> Flush {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Relaxed);
        flush_if(picked(n), cause)
    }

    /// Whether flush number `n` is split.
    pub(super) fn picked(n: u64) -> bool {
        n.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 61 == 0
    }

    pub(super) fn flush_if(on: bool, cause: Cause) -> Flush {
        #[cfg(test)]
        let on = on || test::SPLIT_ALL.get();
        Flush((on && begins(cause)).then_some(cause))
    }

    /// Begins this thread's account, unless it has one.
    fn begins(cause: Cause) -> bool {
        ACCOUNT.with(|a| {
            let free = !a.held.get();
            if free {
                a.begin(Part::Rest, cause);
            }
            free
        })
    }

    impl Drop for Flush {
        fn drop(&mut self) {
            if let Some(cause) = self.0 {
                let parts = ACCOUNT.with(Account::end);
                add(&FLUSHERS[cause as usize], &parts);
                add(&SPLIT[cause as usize], &[1, parts.iter().sum()]);
                #[cfg(test)]
                test::FLUSHER.set(parts);
            }
        }
    }

    /// A piece of a flush's work, on any thread of it ([`sampled`] there).
    #[must_use]
    pub(crate) struct Span(Option<Cause>, bool);

    /// A helper's piece of work for a flush that is split begins; the
    /// flusher's own are in its account already, and so is a piece within a
    /// piece.
    pub(crate) fn span(sampled: Option<Cause>) -> Span {
        Span(sampled, sampled.is_some_and(begins))
    }

    impl Span {
        /// It was a copy's refresh, and copied `bytes`.
        pub(crate) fn copied(&self, bytes: usize) {
            if let Some(cause) = self.0 {
                add(&SPLIT[cause as usize], &[0, 0, 1, u64::from(bytes > 0), bytes as u64]);
                #[cfg(test)]
                test::SPANS.fetch_add(1, Relaxed);
            }
        }
    }

    impl Drop for Span {
        fn drop(&mut self) {
            if let (Some(cause), true) = (self.0, self.1) {
                let parts = ACCOUNT.with(Account::end);
                add(&HELPERS[cause as usize], &parts);
                #[cfg(test)]
                add(&test::HELPERS, &parts);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Flushes by cause.

    /// Per cause: flushes, their spans, their nanoseconds.
    static CAUSES: [Counts<3>; CAUSE_COUNT] = [const { counts() }; CAUSE_COUNT];
    /// Flushes before copies of which no span overlaps what is copied.
    static APART: AtomicU64 = AtomicU64::new(0);

    /// A flush of `spans` refreshes forced by `cause` took `ns`.
    pub(crate) fn flushed(cause: Cause, spans: usize, ns: u64) {
        add(&CAUSES[cause as usize], &[1, spans as u64, ns]);
        #[cfg(test)]
        test::CAUSES.with(|c| c[cause as usize].set(c[cause as usize].get() + 1));
    }

    /// Of the flush before a copy of `len` bytes from `src` to `dst`: whether
    /// one of `due` (from, to) holds a byte of either. (By their addresses:
    /// another view of the same pages is not seen.)
    pub(crate) fn copy_met(due: impl Iterator<Item = (usize, usize)>, dst: usize, src: usize, len: usize) {
        let mut due = due;
        let met = due.any(|(a, b)| a < dst + len && dst < b || a < src + len && src < b);
        if !met {
            APART.fetch_add(1, Relaxed);
        }
        #[cfg(test)]
        test::MET.set(Some(met));
    }

    // -----------------------------------------------------------------------
    // Work spread over threads.

    /// Classes of a call by its jobs: 2, 3-4, 5 and more.
    fn class(jobs: usize) -> usize {
        match jobs {
            0..=2 => 0,
            3..=4 => 1,
            _ => 2,
        }
    }

    /// Per thread kind (others, the submitting one) and class: calls, jobs,
    /// those the caller ran; nanoseconds of giving them out, of the caller's
    /// jobs, of waiting from its last job on, and of that in others' jobs;
    /// and in others' jobs before its last job, which is in none of the
    /// former. (Giving out, its jobs, others' before, and the wait: the whole
    /// call.)
    static WIDE: [[Counts<8>; 3]; 2] = [const { [const { counts() }; 3] }; 2];

    /// One call of `shadow::wide`, on the caller's thread.
    pub(crate) struct Wide {
        jobs: usize,
        own: u64,
        began: Tick,
        given: Tick,
        /// When the caller's last own job ended.
        last: Tick,
        /// In other callers' jobs since then, and before.
        others: u64,
        before: u64,
        /// Waiting for the queue's lock, not counted yet.
        queued: u64,
        at: At,
    }

    impl Wide {
        pub(crate) fn begin(jobs: usize) -> Wide {
            // (The first time measures: not in the call.)
            ns_a_tick();
            let began = Tick::now();
            Wide { jobs, own: 0, began, given: began, last: began, others: 0, before: 0, queued: 0, at: part(Part::Wake) }
        }

        /// The queue, locked.
        pub(crate) fn queue<'a, T>(&mut self, of: &'a Mutex<T>) -> MutexGuard<'a, T> {
            match of.try_lock() {
                Ok(held) => held,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    let (held, ns) = waits_for(|| of.lock().unwrap_or_else(|e| e.into_inner()));
                    self.queued += ns;
                    held
                }
            }
        }

        /// Waits for the queue's lock up to here are not in the wait for the
        /// last worker.
        fn queue_waited(&mut self) {
            lane_ns(Lane::Jobs, std::mem::take(&mut self.queued));
        }

        /// The jobs are given out.
        pub(crate) fn given(&mut self) {
            self.given = Tick::now();
            self.last = self.given;
            self.queue_waited();
            if let Some((back, _)) = self.at.back {
                self.at.then(back);
            }
        }

        /// The caller ran one of its own jobs.
        pub(crate) fn ran(&mut self) {
            self.own += 1;
            self.last = Tick::now();
            // (The queue is first in, first out: others' jobs that were there
            // before come before its own.)
            self.before += std::mem::take(&mut self.others);
            self.queue_waited();
        }

        /// The caller runs `job`, another caller's.
        pub(crate) fn other(&mut self, job: impl FnOnce()) {
            let began = Tick::now();
            {
                let _aside = aside(Part::Others);
                job();
            }
            self.others += Tick::now().since(began);
        }

        /// No jobs are left to take: waiting for those that run.
        pub(crate) fn waits(&mut self) {
            self.at.then(Part::Last);
        }

        /// All jobs are done.
        pub(crate) fn done(self) {
            let now = Tick::now();
            let last = now.since(self.last);
            let waited = last.saturating_sub(self.others);
            let on_lane = lane();
            let counted = [
                1,
                self.jobs as u64,
                self.own,
                self.given.since(self.began),
                self.last.since(self.given).saturating_sub(self.before),
                last,
                self.others,
                self.before,
            ];
            add(&WIDE[usize::from(on_lane)][class(self.jobs)], &counted);
            if on_lane {
                if INSIDE.get() { &LAST_AT[PLACE.get() as usize] } else { &LAST_OUTSIDE }.fetch_add(waited, Relaxed);
            }
            #[cfg(test)]
            test::WIDE.set((counted, now.since(self.began), class(self.jobs)));
        }
    }

    // -----------------------------------------------------------------------
    // The heaps' records.

    const ROUNDS: usize = 64;
    /// The last rounds asked for, each at its number's place: the number, how,
    /// and when.
    static ASKED: Mutex<[(u64, Asked, Option<Instant>); ROUNDS]> = Mutex::new([(0, Asked::Prepare, None); ROUNDS]);
    /// Per way of asking: preparings, the rounds done already when they were
    /// waited for, the nanoseconds since they were asked for, and those then
    /// waited. (The last: rounds nobody is known to have asked for.)
    static AGES: [Counts<4>; 4] = [const { counts() }; 4];

    /// Round `round` of the heaps' records is asked for, if nobody did.
    pub(crate) fn heaps_asked(round: u64, how: Asked) {
        let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
        let place = &mut asked[round as usize % ROUNDS];
        if place.0 != round {
            *place = (round, how, Some(Instant::now()));
        }
    }

    /// A preparing waited for round `round` from `began` on; `done`: it was
    /// over before.
    pub(crate) fn heaps_waited(round: u64, began: Instant, done: bool) {
        let waited = ns(began, Instant::now());
        let found = {
            let asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
            Some(asked[round as usize % ROUNDS]).filter(|a| a.0 == round)
        };
        let (how, age) = found.map_or((3, 0), |(_, how, at)| (how as usize, at.map_or(0, |at| ns(at, began))));
        add(&AGES[how], &[1, u64::from(done), age, waited]);
        lane_ns(Lane::Heaps, waited);
        #[cfg(test)]
        test::AGE.set((how, age, waited));
    }

    // -----------------------------------------------------------------------
    // Textures.

    /// Textures looked at by submissions; those looked at before by the same
    /// submission, the nanoseconds of those looks and the bytes they read.
    static TEXTURES: Counts<4> = counts();

    thread_local! {
        static AGAIN: Cell<bool> = const { Cell::new(false) };
    }

    /// The texture being looked at was looked at by this submission before.
    pub(crate) fn texture_again() {
        AGAIN.set(true);
    }

    /// A submission's look at a texture is over; it read `read` bytes and
    /// took `took`.
    pub(crate) fn texture_looked(read: usize, took: std::time::Duration) {
        let again = AGAIN.replace(false);
        add(&TEXTURES, &if again { [1, 1, took.as_nanos() as u64, read as u64] } else { [1, 0, 0, 0] });
        #[cfg(test)]
        test::LOOKS.with(|l| l.set((l.get().0 + 1, l.get().1 + u64::from(again))));
    }

    // -----------------------------------------------------------------------
    // The lines.

    fn parts_text(parts: &[f64; PARTS], ms: impl Fn(f64) -> f64) -> String {
        const NAMES: [&str; PARTS] = [
            "the rest",
            "looking for copies of nothing",
            "asking for several at once",
            "waking threads",
            "other callers' jobs",
            "waiting for the last worker",
            "long copies spread",
            "textures beside",
            "asking",
            "changing protections",
            "waiting for locks",
            "copying",
            "noting what goes to the card",
        ];
        let text: Vec<String> =
            NAMES.iter().zip(parts).filter(|p| *p.1 > 0.0).map(|(name, &n)| format!("{name} {:.2}", ms(n))).collect();
        if text.is_empty() { "nothing".into() } else { text.join(", ") }
    }

    /// For the preparing's line, per frame.
    pub(crate) fn split_text(frames: f64) -> String {
        let per = |n: f64| n / frames;
        let ms = |n: f64| n / 1e6 / frames;
        let causes = [0, 1, 2, 3].map(|i| take(&CAUSES[i]));
        let apart = APART.swap(0, Relaxed) as f64;
        let cause = |i: usize| {
            let [n, spans, ns] = causes[i];
            format!("{:.1} of {:.0} spans {:.2} ms", per(n), per(spans), ms(ns))
        };
        let split = [0, 1, 2, 3].map(|i| take(&SPLIT[i]));
        // What was split of a cause's flushes stands for all of that cause's,
        // by their time.
        let times = scales(&causes.map(|c| c[2]), &split.map(|s| s[1]));
        let unsplit: f64 = (0..CAUSE_COUNT).filter(|&i| times[i] == 0.0).map(|i| causes[i][2]).sum();
        let like = |of: &[Counts<PARTS>; CAUSE_COUNT]| {
            let mut sum = [0.0; PARTS];
            for (counts, times) in of.iter().zip(times) {
                sum.iter_mut().zip(take(counts)).for_each(|(sum, n)| *sum += n * times);
            }
            sum
        };
        let (flusher, helpers) = (like(&FLUSHERS), like(&HELPERS));
        let total = |i: usize| split.iter().map(|s| s[i]).sum::<f64>();
        let (spans, copying, bytes) = (total(2), total(3), total(4));
        let counted = |i: usize| format!("{:.0} of {:.0}", split[i][0], causes[i][0]);
        let wide = |kind: usize| {
            let text: Vec<String> = ["2 jobs", "3-4", "5 and more"]
                .iter()
                .enumerate()
                .map(|(c, name)| {
                    let [calls, jobs, own, wake, work, last, others, before] = take(&WIDE[kind][c]);
                    format!(
                        "{name}: {:.1} calls (the caller ran {:.1} of {:.1} jobs), giving out {:.2} ms, its jobs {:.2}, other \
                         callers' jobs before its last {:.2}, then the last worker {:.2} ({:.2} of it in other callers' jobs)",
                        per(calls),
                        per(own),
                        per(jobs),
                        ms(wake),
                        ms(work),
                        ms(before),
                        ms(last),
                        ms(others)
                    )
                })
                .collect();
            text.join("; ")
        };
        let ages: Vec<String> = ["at the submit", "at a wait gone", "at the preparing", "by nobody known"]
            .iter()
            .enumerate()
            .filter_map(|(i, name)| {
                let [n, done, age, waited] = take(&AGES[i]);
                (n > 0.0).then(|| {
                    format!("{name} {:.1} (each {:.2} ms old, {:.1} done), {:.2} ms waited", per(n), age / 1e6 / n, per(done), ms(waited))
                })
            })
            .collect();
        let [looks, again, again_ns, again_bytes] = take(&TEXTURES);
        format!(
            "; flushes by what forced them: in front {}, title copies {} ({:.1} with no span in what is copied, other views of it not \
             looked at), work of ours {}, the end {}; one flush in eight split (in front {}, title copies {}, work of \
             ours {}, the end {}; {spans:.0} spans, {copying:.0} of them copied {:.1} MB; ms a frame, as all of a cause were like those \
             split; {:.2} ms in causes of which none was split): the flusher {:.2} = {}; its helpers {:.2} = {}; work spread \
             over threads, the submitting thread: {}; other threads: {}; rounds of the heaps' records by how they were asked for: {}; \
             textures looked at {:.0}, again in the same submission {:.1} ({:.2} ms, {:.1} MB read); the refreshes' time on the line of a \
             frame is {}",
            cause(0),
            cause(1),
            per(apart),
            cause(2),
            cause(3),
            counted(0),
            counted(1),
            counted(2),
            counted(3),
            bytes / 1e6,
            ms(unsplit),
            ms(flusher.iter().sum()),
            parts_text(&flusher, ms),
            ms(helpers.iter().sum()),
            parts_text(&helpers, ms),
            wide(1),
            wide(0),
            if ages.is_empty() { "none".into() } else { ages.join(", ") },
            per(looks),
            per(again),
            ms(again_ns),
            per(again_bytes) / 1e6,
            if crate::host::span_times() {
                "the threads' sum of each refresh, at most the wall's (VICTORY_SPAN_TIMES=1)"
            } else {
                "the flushes' wall time (with VICTORY_SPAN_TIMES=1: as before that switch)"
            },
        )
    }

    /// By what the time split of each cause's flushes is to be multiplied to
    /// come to all of that cause's (0: none was split).
    pub(super) fn scales(all: &[f64; CAUSE_COUNT], split: &[f64; CAUSE_COUNT]) -> [f64; CAUSE_COUNT] {
        std::array::from_fn(|i| if split[i] > 0.0 { all[i] / split[i] } else { 0.0 })
    }

    /// For the submitting thread's account: of `wall` microseconds in
    /// submissions, `ran` of them running, where the others went. (Waits spin
    /// a little first, which is running too: what is left over is not exact.)
    pub(crate) fn line(frames: f64, wall: u64, ran: u64) -> String {
        const NAMES: [&str; LANES] = [
            "submission lock",
            "flights",
            "the card",
            "the heaps' records",
            "guards and journal",
            "other pools'",
            "textures and remapping",
            "the copies' locks",
            "the line's lock",
            "the prepares' record",
            "the jobs' queue",
            "asking",
            "protections",
            "reading title memory",
            "sending the lists",
        ];
        const WAITS: usize = Lane::Asking as usize;
        let [outside, l] = [0, 1].map(|i| take(&LANE[i]));
        let p = take(&LAST_AT);
        let last_outside = LAST_OUTSIDE.swap(0, Relaxed) as f64;
        let ms = |n: f64| n / 1e6 / frames;
        let us = |n: u64| n as f64 / 1e3 / frames;
        let text = |of: &[f64; LANES], which: std::ops::Range<usize>| {
            let each: Vec<String> = which.map(|i| format!("{} {:.2}", NAMES[i], ms(of[i]))).collect();
            each.join(", ")
        };
        let workers: f64 = p.iter().sum();
        let named = l[..WAITS].iter().sum::<f64>() + workers;
        let idle = wall as f64 - ran as f64;
        format!(
            "; of {:.1} ms in submissions not running {:.1}; its waits by name {:.2} ms: {}, last workers {:.2} (asking {:.2}, in front \
             {:.2}, steps {:.2}, the end {:.2}, snapshots {:.2}, card copies {:.2}, elsewhere {:.2}); not named {:.2} (page faults, the \
             processor given to others, and waits inside the calls that follow; waits that spin are named and run); in kernel and driver \
             calls that may wait inside: {}; its waits outside submissions {:.2} ms: {}, last workers {:.2}; calls there: {}",
            us(wall),
            us(wall.saturating_sub(ran)),
            ms(named),
            text(&l, 0..WAITS),
            ms(workers),
            ms(p[Place::Asking as usize]),
            ms(p[Place::Front as usize]),
            ms(p[Place::Steps as usize]),
            ms(p[Place::End as usize]),
            ms(p[Place::Snapshots as usize]),
            ms(p[Place::Card as usize]),
            ms(p[Place::Elsewhere as usize]),
            idle / 1e3 / frames - ms(named),
            text(&l, WAITS..LANES),
            ms(outside[..WAITS].iter().sum::<f64>() + last_outside),
            text(&outside, 0..WAITS),
            ms(last_outside),
            text(&outside, WAITS..LANES),
        )
    }

    /// What the tests look at: the counts above are everybody's.
    #[cfg(test)]
    pub(crate) mod test {
        use super::{Cell, Counts, PARTS, Parts, counts};
        thread_local! {
            /// Every flush of this thread is split.
            pub(crate) static SPLIT_ALL: Cell<bool> = const { Cell::new(false) };
            pub(crate) static FLUSHER: Cell<Parts> = const { Cell::new([0; PARTS]) };
            pub(crate) static CAUSES: [Cell<u64>; 4] = const { [const { Cell::new(0) }; 4] };
            pub(crate) static MET: Cell<Option<bool>> = const { Cell::new(None) };
            pub(crate) static WIDE: Cell<([u64; 8], u64, usize)> = const { Cell::new(([0; 8], 0, 0)) };
            pub(crate) static AGE: Cell<(usize, u64, u64)> = const { Cell::new((9, 0, 0)) };
            pub(crate) static LANE: [[Cell<u64>; super::LANES]; 2] = const { [const { [const { Cell::new(0) }; super::LANES] }; 2] };
            pub(crate) static LOOKS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
        }
        pub(crate) static HELPERS: Counts<PARTS> = counts();
        pub(crate) static SPANS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    }
}

#[cfg(not(feature = "diagnostics"))]
pub(crate) use off::*;

/// A build without diagnostics: nothing.
#[cfg(not(feature = "diagnostics"))]
mod off {
    use super::{Cause, Lane, Part, Place};
    use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

    pub(crate) struct At;

    // (They end where they are dropped, as those that count do.)
    impl Drop for At {
        #[inline(always)]
        fn drop(&mut self) {}
    }

    impl Drop for Flush {
        #[inline(always)]
        fn drop(&mut self) {}
    }

    impl Drop for Span {
        #[inline(always)]
        fn drop(&mut self) {}
    }

    #[inline(always)]
    pub(crate) fn part(_: Part) -> At {
        At
    }

    #[inline(always)]
    pub(crate) fn aside(_: Part) -> At {
        At
    }

    #[inline(always)]
    pub(crate) fn at(_: Place) {}

    #[inline(always)]
    pub(crate) fn lock<T>(of: &Mutex<T>, _: Lane) -> MutexGuard<'_, T> {
        of.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[inline(always)]
    pub(crate) fn read<T>(of: &RwLock<T>, _: Lane) -> RwLockReadGuard<'_, T> {
        of.read().unwrap_or_else(|e| e.into_inner())
    }

    #[inline(always)]
    pub(crate) fn write<T>(of: &RwLock<T>, _: Lane) -> RwLockWriteGuard<'_, T> {
        of.write().unwrap_or_else(|e| e.into_inner())
    }

    #[inline(always)]
    pub(crate) fn sampled() -> Option<Cause> {
        None
    }

    pub(crate) struct Flush;

    #[inline(always)]
    pub(crate) fn flush(_: Cause) -> Flush {
        Flush
    }

    pub(crate) struct Span;

    #[inline(always)]
    pub(crate) fn span(_: Option<Cause>) -> Span {
        Span
    }

    impl Span {
        #[inline(always)]
        pub(crate) fn copied(&self, _: usize) {}
    }

    pub(crate) struct Wide;

    impl Wide {
        #[inline(always)]
        pub(crate) fn begin(_: usize) -> Wide {
            Wide
        }
        #[inline(always)]
        pub(crate) fn queue<'a, T>(&mut self, of: &'a Mutex<T>) -> MutexGuard<'a, T> {
            of.lock().unwrap_or_else(|e| e.into_inner())
        }
        #[inline(always)]
        pub(crate) fn given(&mut self) {}
        #[inline(always)]
        pub(crate) fn ran(&mut self) {}
        #[inline(always)]
        pub(crate) fn other(&mut self, job: impl FnOnce()) {
            job();
        }
        #[inline(always)]
        pub(crate) fn waits(&mut self) {}
        #[inline(always)]
        pub(crate) fn done(self) {}
    }
}

#[cfg(all(test, feature = "diagnostics"))]
mod tests;
