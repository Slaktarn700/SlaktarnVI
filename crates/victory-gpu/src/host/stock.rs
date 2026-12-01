//! Buffers of 64 KiB made 64 at once and waited for once
//! (`VICTORY_BATCH_BUFFERS=1`; off by default).
//!
//! New memory is waited for until the card has it mapped ([`super::mapped`]):
//! a round trip that costs nearly the same after 64 buffers as after one. A
//! copy of a small title buffer is two buffers and took two such waits; the
//! first scene makes some 3,400 of them. With the switch a miss makes
//! [`BATCH`] buffers, waits once, hands one out and keeps the others ready
//! for the next ones.
//!
//! - Nothing is made ahead of the first need, and nothing comes back: a
//!   buffer handed out was made zeroed and had no user before, as a new one,
//!   and goes when its user lets it go. It may have lain ready for a while,
//!   and a shader's raw access past a neighbour's view has no end
//!   ([`keep_freed`]): diagnostics builds look whether a shared one is still
//!   zeros when it is handed out. Only the bytes of a copy past the
//!   title's range are used as they are: budgets and hashes are written
//!   before the first use, scratch is used again without being cleared.
//! - A buffer gets onto the list only after its batch's wait returned, so no
//!   thread can be handed memory that is not mapped (`wait_resident`). None
//!   on the list is let go: memory given back is a page fault for an access
//!   past the one before it ([`keep_freed`]).
//! - Only small copies, the hashes of copies, lists' budgets and the
//!   indirect scratch of 64 KiB come from here. They may get a wider buffer
//!   than they asked for (hashes and budgets do); all these are read through
//!   root views and copied by offset, and none of their users asks for the
//!   buffer's width. Copies ask for 64 KiB and get that: the card's steps
//!   and the views made of them go by the width.
//! - With the submission order or the compare's lock held no batch is made
//!   ([`Host::small_uav_held`]): what is ready, else one buffer as before.
//!   A copy's are made with the map of title buffers locked, as single ones
//!   are: fewer stops, each longer (the line here says the longest batch).
//!   Hashes are made ready at a submission, before the two locks; after a
//!   failure not again for [`REST`].
//! - `VICTORY_WAIT_RESIDENT=0`: no waits to save, so everything as before.

use super::*;

/// The size every buffer here has.
const SIZE: u64 = 1 << 16;
/// Buffers made at a miss.
const BATCH: usize = 64;
/// The most made ready ahead ([`Shelf::fill`]). (Threads that miss together
/// may leave more: what they made stays.)
const CAP: usize = 256;
/// How long no hashes are made ahead after that failed: where memory is
/// short, not at each submission again.
const REST: std::time::Duration = std::time::Duration::from_secs(1);

/// [`on`] for a setting, and whether new memory is waited for at all.
fn wanted(setting: Option<&std::ffi::OsStr>, waits: bool) -> bool {
    waits && setting.is_some_and(|v| v == "1")
}

/// Whether small buffers come in batches (`VICTORY_BATCH_BUFFERS=1`).
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| wanted(std::env::var_os("VICTORY_BATCH_BUFFERS").as_deref(), wait_resident()))
}

/// Whether a buffer of `size` bytes may come from here.
fn fits(size: u64) -> bool {
    size <= SIZE
}

#[cfg(test)]
thread_local! {
    /// What [`on`] says on this thread, whatever the switch.
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// Buffers this thread was handed, and batches it made.
    static MINE: std::cell::Cell<[u64; 2]> = const { std::cell::Cell::new([0; 2]) };
}

/// Runs `work` with [`on`] as `on` says, on this thread.
#[cfg(test)]
pub(super) fn forced<T>(on: bool, work: impl FnOnce() -> T) -> T {
    struct Back(Option<bool>);
    impl Drop for Back {
        fn drop(&mut self) {
            FORCED.set(self.0);
        }
    }
    let _back = Back(FORCED.replace(Some(on)));
    work()
}

/// What a test sees of the waits ([`mapped`]) and makings ([`resident`]) of
/// its own thread.
#[cfg(test)]
pub(super) mod seam {
    use std::cell::Cell;

    thread_local! {
        /// Made and not waited for yet.
        pub(super) static MADE: Cell<u64> = const { Cell::new(0) };
        /// Waits that returned.
        pub(super) static WAITS: Cell<u64> = const { Cell::new(0) };
        /// Waits fail.
        pub(super) static FAIL: Cell<bool> = const { Cell::new(false) };
    }

    pub(in crate::host) fn made() {
        MADE.set(MADE.get() + 1);
    }

    pub(in crate::host) fn wait_asked() -> windows::core::Result<()> {
        if FAIL.get() { Err(windows::Win32::Foundation::E_FAIL.into()) } else { Ok(()) }
    }

    pub(in crate::host) fn wait_returned() {
        MADE.set(0);
        WAITS.set(WAITS.get() + 1);
    }
}

/// How the buffers of a [`Shelf`] are made.
trait Maker {
    /// Made, not waited for.
    type Made;
    /// Waited for, and ready to use.
    type Ready;
    type Error;
    fn make(&mut self) -> Result<Self::Made, Self::Error>;
    /// Waits for all made so far.
    fn wait(&mut self) -> Result<(), Self::Error>;
    /// What is left to do after the wait.
    fn finish(&mut self, made: Self::Made) -> Result<Self::Ready, Self::Error>;
}

/// Buffers waited for and not handed out yet.
struct Shelf<T>(Mutex<Vec<T>>);

impl<T> Shelf<T> {
    const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    fn ready(&self) -> std::sync::MutexGuard<'_, Vec<T>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One that is ready.
    fn pop(&self) -> Option<T> {
        self.ready().pop()
    }

    /// One that is ready, or of a batch made now. Threads that miss together
    /// make a batch each; the lock is not held meanwhile.
    fn take<M: Maker<Ready = T>>(&self, maker: &mut M) -> Result<T, M::Error> {
        if let Some(one) = self.pop() {
            return Ok(one);
        }
        let (one, others) = Self::batch(maker)?;
        self.ready().extend(others);
        Ok(one)
    }

    /// Makes batches until `least` are ready ([`CAP`] at most). `false` after
    /// a short one: memory is short, no more are tried.
    fn fill<M: Maker<Ready = T>>(&self, least: usize, maker: &mut M) -> Result<bool, M::Error> {
        for _ in 0..CAP / BATCH {
            if self.ready().len() >= least.min(CAP) {
                break;
            }
            let (one, mut others) = Self::batch(maker)?;
            others.push(one);
            let all = others.len() == BATCH;
            self.ready().extend(others);
            if !all {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A batch, waited for: one, and the others. Short if the making fails
    /// on the way (little memory); an error if none could be made, or the
    /// wait failed (then none of them is used).
    fn batch<M: Maker<Ready = T>>(maker: &mut M) -> Result<(T, Vec<T>), M::Error> {
        let first = maker.make()?;
        let mut made = Vec::with_capacity(BATCH);
        made.push(first);
        while made.len() < BATCH {
            match maker.make() {
                Ok(one) => made.push(one),
                Err(_) => break,
            }
        }
        maker.wait()?;
        let mut ready = Vec::with_capacity(made.len());
        let mut refused = None;
        for one in made {
            match maker.finish(one) {
                Ok(one) => ready.push(one),
                Err(e) => refused = Some(e),
            }
        }
        match (ready.pop(), refused) {
            (Some(one), _) => Ok((one, ready)),
            (None, Some(e)) => Err(e),
            // (At least one was made.)
            (None, None) => unreachable!("a batch of none"),
        }
    }
}

/// Makes shared buffers (`Host::shared_buffer`), mapped.
/// (When the batch was begun.)
struct Shared<'a>(&'a Host, Option<std::time::Instant>);

impl Maker for Shared<'_> {
    type Made = ID3D12Resource;
    /// (The mapping's address.)
    type Ready = (ID3D12Resource, usize);
    type Error = windows::core::Error;

    fn make(&mut self) -> windows::core::Result<ID3D12Resource> {
        self.1.get_or_insert_with(std::time::Instant::now);
        self.0.shared_resident(SIZE)
    }

    fn wait(&mut self) -> windows::core::Result<()> {
        waited(self.0, 0, self.1.take())
    }

    fn finish(&mut self, made: ID3D12Resource) -> windows::core::Result<Self::Ready> {
        let mut data = std::ptr::null_mut();
        // SAFETY: a CPU-visible buffer, mapped until it goes.
        unsafe { made.Map(0, None, Some(&mut data))? };
        Ok((made, data as usize))
    }
}

/// Makes buffers of the card's (`Host::uav_buffer_for`).
/// (When the batch was begun.)
struct Card<'a>(&'a Host, Option<std::time::Instant>);

impl Maker for Card<'_> {
    type Made = ID3D12Resource;
    type Ready = ID3D12Resource;
    type Error = windows::core::Error;

    fn make(&mut self) -> windows::core::Result<ID3D12Resource> {
        self.1.get_or_insert_with(std::time::Instant::now);
        self.0.uav_resident(SIZE)
    }

    fn wait(&mut self) -> windows::core::Result<()> {
        waited(self.0, 1, self.1.take())
    }

    fn finish(&mut self, made: ID3D12Resource) -> windows::core::Result<ID3D12Resource> {
        Ok(made)
    }
}

/// Batches made of shared and of the card's buffers; hand-outs of both;
/// buffers made alone under a lock ([`Host::small_uav_held`]).
static COUNTS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// Microseconds of making and waiting for batches: all, the longest.
static TIMES: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Shared buffers handed out that were zeros no more (diagnostics builds).
#[cfg(feature = "diagnostics")]
static STRAY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Waits for a batch of `side` (0 shared, 1 the card's) made from `begun` on.
fn waited(host: &Host, side: usize, begun: Option<std::time::Instant>) -> windows::core::Result<()> {
    mapped(&host.device)?;
    let us = begun.map_or(0, |b| b.elapsed().as_micros() as u64);
    TIMES[0].fetch_add(us, Ordering::Relaxed);
    TIMES[1].fetch_max(us, Ordering::Relaxed);
    #[cfg(test)]
    MINE.set([MINE.get()[0], MINE.get()[1] + 1]);
    COUNTS[side].fetch_add(1, Ordering::Relaxed);
    let n = [0, 1, 2, 3, 4].map(|i| COUNTS[i].load(Ordering::Relaxed));
    let batches = n[0] + n[1];
    if batches == 1 || batches.is_multiple_of(16) {
        tracing::info!(
            "buffers of 64 KiB made {BATCH} at once and waited for once (VICTORY_BATCH_BUFFERS=1), since the start: {} batches shared, {} of the card's; {} and {} handed out; {} made alone under a lock; batches took {:.1} ms, the longest {:.2} ms",
            n[0],
            n[1],
            n[2],
            n[3],
            n[4],
            TIMES[0].load(Ordering::Relaxed) as f64 / 1e3,
            TIMES[1].load(Ordering::Relaxed) as f64 / 1e3
        );
    }
    Ok(())
}

/// A buffer of `side` is handed out.
fn handed(side: usize) {
    #[cfg(test)]
    MINE.set([MINE.get()[0] + 1, MINE.get()[1]]);
    COUNTS[2 + side].fetch_add(1, Ordering::Relaxed);
}

/// Says it if the 64 KiB at `data`, about to be handed out, are not zeros:
/// something wrote a buffer that has no user. Whether they are.
#[cfg(feature = "diagnostics")]
fn zeros(data: usize) -> bool {
    // SAFETY: the mapping of a buffer nobody has been handed.
    let words = unsafe { std::slice::from_raw_parts(data as *const u64, SIZE as usize / 8) };
    let Some(at) = words.iter().position(|&w| w != 0) else {
        return true;
    };
    let n = STRAY.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 16 || n.is_power_of_two() {
        tracing::warn!("a buffer not handed out yet was written: {:#018x} at {:#x} ({n} such so far)", words[at], at * 8);
    }
    false
}

/// The two sides' shelves.
pub(super) struct Stock {
    shared: Shelf<(ID3D12Resource, usize)>,
    card: Shelf<ID3D12Resource>,
    /// Until when nothing is made ahead ([`REST`]).
    rest: Mutex<Option<std::time::Instant>>,
}

impl Stock {
    pub(super) const fn new() -> Self {
        Self { shared: Shelf::new(), card: Shelf::new(), rest: Mutex::new(None) }
    }

    /// `Host::shared_buffer` for `size` bytes, from here if it may.
    fn shared(&self, host: &Host, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        if !on() || !fits(size) {
            return host.shared_buffer(size);
        }
        MADE[2].fetch_add(1, Ordering::Relaxed);
        MADE[3].fetch_add(size, Ordering::Relaxed);
        let made = self.shared.take(&mut Shared(host, None)).map(|(b, data)| (b, data as *mut u8));
        if let Ok((_, _data)) = &made {
            #[cfg(feature = "diagnostics")]
            zeros(*_data as usize);
            handed(0);
        }
        Host::shared_given(made, size)
    }

    /// `Host::uav_buffer_for`, from here if it may.
    fn card(&self, host: &Host, size: u64, kind: crate::cardmem::Kind) -> Option<ID3D12Resource> {
        if !on() || !fits(size) {
            return host.uav_buffer_for(size, kind);
        }
        MADE[4].fetch_add(1, Ordering::Relaxed);
        MADE[5].fetch_add(size, Ordering::Relaxed);
        let made = self.card.take(&mut Card(host, None));
        if made.is_ok() {
            handed(1);
        }
        Host::uav_given(made, size, kind)
    }

    /// [`Stock::card`] for a caller that holds a lock others wait for: never
    /// makes a batch.
    fn card_held(&self, host: &Host, size: u64, kind: crate::cardmem::Kind) -> Option<ID3D12Resource> {
        if !on() || !fits(size) {
            return host.uav_buffer_for(size, kind);
        }
        let Some(ready) = self.card.pop() else {
            COUNTS[4].fetch_add(1, Ordering::Relaxed);
            return host.uav_buffer_for(size, kind);
        };
        MADE[4].fetch_add(1, Ordering::Relaxed);
        MADE[5].fetch_add(size, Ordering::Relaxed);
        handed(1);
        Host::uav_given(Ok(ready), size, kind)
    }

    /// Before the locks: has as many of the card's buffers ready as `copies`
    /// lack hashes ([`Stock::card_held`] hands them out).
    fn hashes_ahead<'a>(&self, host: &Host, copies: impl Iterator<Item = &'a std::sync::Arc<crate::shadow::Shadow>>) {
        let mut seen = std::collections::HashSet::new();
        let lack = copies
            .filter(|c| c.card_lacks_before().is_some_and(fits) && seen.insert(std::sync::Arc::as_ptr(c) as usize))
            .count();
        self.ahead(host, lack);
    }

    /// Has `least` of the card's buffers ready if it can; after a failure
    /// not again for [`REST`].
    fn ahead(&self, host: &Host, least: usize) {
        if least == 0 {
            return;
        }
        let rest = *self.rest.lock().unwrap_or_else(|e| e.into_inner());
        if rest.is_some_and(|until| std::time::Instant::now() < until) {
            return;
        }
        // (What was lacking, the maker under the lock says.)
        if !matches!(self.card.fill(least, &mut Card(host, None)), Ok(true)) {
            *self.rest.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now() + REST);
        }
    }
}

impl Host {
    /// [`Host::shared_buffer`] for a small copy or a list's budget: with
    /// `VICTORY_BATCH_BUFFERS=1` at least `size` bytes wide, from what is ready.
    pub(crate) fn small_shared(&self, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        self.stock.shared(self, size)
    }

    /// [`Host::uav_buffer_for`] for a small copy, a budget or indirect
    /// scratch, as [`Host::small_shared`].
    pub(crate) fn small_uav(&self, size: u64, kind: crate::cardmem::Kind) -> Option<ID3D12Resource> {
        self.stock.card(self, size, kind)
    }

    /// [`Host::small_uav`] with [`CARD_WORK`] or [`QUEUE_ORDER`] held.
    pub(super) fn small_uav_held(&self, size: u64, kind: crate::cardmem::Kind) -> Option<ID3D12Resource> {
        self.stock.card_held(self, size, kind)
    }

    /// Before [`CARD_WORK`] and [`QUEUE_ORDER`] are taken: hashes for
    /// `copies` will be asked for under them.
    pub(super) fn hashes_ahead<'a>(&self, copies: impl Iterator<Item = &'a std::sync::Arc<crate::shadow::Shadow>>) {
        self.stock.hashes_ahead(self, copies);
    }

    /// Lets go of what is ready.
    #[cfg(test)]
    pub(super) fn stock_cleared(&self) {
        self.stock.shared.ready().clear();
        self.stock.card.ready().clear();
    }
}

#[cfg(test)]
mod tests;
