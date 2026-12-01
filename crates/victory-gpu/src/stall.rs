//! Diagnostics: says, once a stall, what everything stands at when the title
//! has not presented for [`LIMIT_MS`] while there are submissions. A title's
//! own watchdog ends it some 30 s into a hang, from a thread that says
//! nothing of the one that hung, when little is left to see (run n3).
//!
//! It reports only. It takes no lock a stuck thread may hold: the line of the
//! queues and that of the flights are looked at if nobody has them
//! (`try_lock`), what is written goes past the locks of the log and of
//! standard error, from a buffer of its own; the one call into the host that
//! may take a lock there (the fence's value) is made by another thread and
//! not waited for long. Last come the stacks of all threads, from the caller's
//! dump, which ends by itself.
//!
//! `VICTORY_STALL_WATCH=0`: not started.

use std::io::Write;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// How long without a present.
const LIMIT_MS: u64 = 5000;
/// How long where all that says so is a submission after the last present
/// (the title may idle; a signal that was lost leaves no more than this).
const IDLE_MS: u64 = 15_000;
/// Stalls reported in a run, at most (a loading screen may be one).
const MOST: u32 = 3;

/// What an entry of the queues' line is, taken under its lock without
/// allocating.
#[derive(Clone, Copy)]
pub(crate) struct Seen {
    pub(crate) what: &'static str,
    /// The fence or memory it stands at, the value there now (`None`: not
    /// readable) and the value waited for.
    pub(crate) waits: Option<(usize, Option<u64>, u64)>,
    /// Lists in it (of them translated, where they are being).
    pub(crate) lists: (usize, usize),
}

/// The line of what the queues were given.
#[derive(Clone, Copy, Default)]
pub(crate) struct Heads {
    pub(crate) items: usize,
    pub(crate) presents: usize,
    pub(crate) runs: usize,
    /// The queue whose entry is being done now.
    pub(crate) running: Option<usize>,
    /// The first entry of each queue: its number, the queue.
    pub(crate) heads: [Option<(u64, usize, Seen)>; 8],
}

/// The line of what waits for the card.
#[derive(Clone, Copy, Default)]
pub(crate) struct Flights {
    pub(crate) items: usize,
    pub(crate) flights: usize,
    /// The host fence's value behind the first and the last.
    pub(crate) first: u64,
    pub(crate) target: u64,
    pub(crate) settling: bool,
    /// The first value written and the first fence signalled behind them.
    pub(crate) write: Option<usize>,
    pub(crate) signal: Option<(usize, u64)>,
}

/// What there is besides the line of the queues.
#[derive(Clone, Copy, PartialEq)]
enum More {
    Nothing,
    /// A submission followed the last present; all are done.
    Submitted,
    /// Some are not done.
    Waiting,
}

/// How many [`Pause`]s there are.
static PAUSES: AtomicU32 = AtomicU32::new(0);

/// While one lives nothing is a stall: our own tools hold the frame up.
pub(crate) struct Pause;

pub(crate) fn pause() -> Pause {
    PAUSES.fetch_add(1, Relaxed);
    Pause
}

impl Drop for Pause {
    fn drop(&mut self) {
        PAUSES.fetch_sub(1, Relaxed);
    }
}

fn paused() -> bool {
    PAUSES.load(Relaxed) > 0 || crate::replay::record::recording()
}

/// `f`'s answer, asked again a few times: a lock held for a moment is no
/// sign of anything.
fn asked_again<T>(f: impl Fn() -> Option<T>) -> Option<T> {
    for _ in 0..5 {
        if let Some(answer) = f() {
            return Some(answer);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    f()
}

/// What the thread that submits is doing: the step's number in
/// [`STEPS`] (0: nothing) and when it began.
static STEP: AtomicU64 = AtomicU64::new(0);
static STEP_SINCE: AtomicU64 = AtomicU64::new(0);
const STEPS: [&str; 6] = ["nothing", "a submission", "submissions joined", "a present", "a signal", "a wait that is met"];

/// The thread that submits begins a step, or (0) ends one.
pub(crate) fn step(number: u64) {
    STEP_SINCE.store(crate::copystat::now_us(), Relaxed);
    STEP.store(number, Relaxed);
}

/// Standard error, past its lock.
struct Raw;

impl Write for Raw {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
        use windows_sys::Win32::Storage::FileSystem::WriteFile;
        let mut written = 0;
        // SAFETY: the bytes given, to this process's own handle.
        let done = unsafe {
            WriteFile(GetStdHandle(STD_ERROR_HANDLE), bytes.as_ptr(), bytes.len() as u32, &mut written, std::ptr::null_mut())
        };
        if done == 0 { Err(std::io::Error::last_os_error()) } else { Ok(written as usize) }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One line in one write, cut where the buffer ends.
fn line(out: &mut dyn Write, text: std::fmt::Arguments) {
    let mut buffer = [0u8; 400];
    let mut rest = &mut buffer[..399];
    let _ = rest.write_fmt(text);
    let n = 399 - rest.len();
    buffer[n] = b'\n';
    let _ = out.write_all(&buffer[..=n]);
}

#[derive(Default)]
struct Watch {
    presents: u64,
    /// When the count last moved, milliseconds.
    since: u64,
    said: bool,
    reports: u32,
}

impl Watch {
    /// Not looked at now: the time counts from here.
    fn wait(&mut self, now: u64) {
        self.since = now;
    }

    /// Looks: whether a stall was found now (reported to `out`). `lane` is
    /// asked only when it may be one; `None`: somebody has its lock. `more`:
    /// what other submissions there are.
    fn look(
        &mut self,
        now: u64,
        presents: u64,
        lane: impl FnOnce() -> Option<Heads>,
        more: impl FnOnce() -> More,
        out: &mut dyn Write,
    ) -> bool {
        if presents != self.presents {
            (self.presents, self.since, self.said) = (presents, now, false);
        }
        // (Nothing was shown yet: the title starts.)
        if presents == 0 || self.said || self.reports >= MOST || now.saturating_sub(self.since) < LIMIT_MS {
            return false;
        }
        let lane = lane();
        if lane.is_some_and(|l| l.items == 0 && l.running.is_none()) {
            match more() {
                More::Nothing => return false,
                More::Submitted if now.saturating_sub(self.since) < IDLE_MS => return false,
                More::Submitted | More::Waiting => {}
            }
        }
        self.said = true;
        self.reports += 1;
        line(
            out,
            format_args!(
                "VIctory: stall: no present for {} ms with submissions (frame {presents})",
                now.saturating_sub(self.since)
            ),
        );
        lane_lines(out, lane);
        true
    }
}

fn lane_lines(out: &mut dyn Write, lane: Option<Heads>) {
    let Some(lane) = lane else {
        line(out, format_args!("  the queues' line: its lock is held"));
        return;
    };
    line(
        out,
        format_args!(
            "  the queues' line: {} entries ({} presents, {} submissions), of queue {:#x} one is being done (0: none)",
            lane.items,
            lane.presents,
            lane.runs,
            lane.running.unwrap_or(0)
        ),
    );
    for (number, queue, seen) in lane.heads.into_iter().flatten() {
        match seen.waits {
            Some((at, now, wanted)) => line(
                out,
                format_args!(
                    "    queue {queue:#x} first, number {number}: {} at {at:#x}, now {:#x}{}, wanted {wanted:#x}",
                    seen.what,
                    now.unwrap_or(0),
                    if now.is_none() { " (not readable)" } else { "" }
                ),
            ),
            None => line(
                out,
                format_args!(
                    "    queue {queue:#x} first, number {number}: {} ({} lists, {} translated)",
                    seen.what, seen.lists.0, seen.lists.1
                ),
            ),
        }
    }
}

fn flight_lines(out: &mut dyn Write, flights: Option<Flights>) {
    let Some(f) = flights else {
        line(out, format_args!("  the flights' line: its lock is held"));
        return;
    };
    let (fence, value) = f.signal.unwrap_or((0, 0));
    line(
        out,
        format_args!(
            "  the flights' line: {} entries, {} flights, host fence wanted {} (first) to {} (last), settling {}; \
             first write to {:#x}, first signal {value:#x} of fence {fence:#x}",
            f.items,
            f.flights,
            f.first,
            f.target,
            f.settling,
            f.write.unwrap_or(0)
        ),
    );
}

/// `f`'s answer if it comes within `limit`; the thread that makes it is left.
fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("stall probe".into()).spawn(move || tell.send(f())).ok()?;
    told.recv_timeout(limit).ok()
}

/// What else there is to say.
fn rest(out: &mut dyn Write) {
    let step = STEP.load(Relaxed) as usize;
    line(
        out,
        format_args!(
            "  the thread that submits does {} ({} ms); {} submissions not begun",
            STEPS[step.min(STEPS.len() - 1)],
            crate::copystat::now_us().saturating_sub(STEP_SINCE.load(Relaxed)) / 1000,
            crate::queue::queued()
        ),
    );
    flight_lines(out, crate::host::flights_seen());
    match crate::host::made_host() {
        None => line(out, format_args!("  no host device")),
        Some(_) => match within(Duration::from_secs(1), crate::host::fence_reached) {
            Some(Some(value)) => line(out, format_args!("  the host fence is at {value}")),
            _ => line(out, format_args!("  the host fence's value did not come in 1 s")),
        },
    }
}

/// Starts the watch; `dump` prints every thread's stack and ends by itself.
pub fn watch_stalls(dump: fn() -> bool) {
    if std::env::var_os("VICTORY_STALL_WATCH").is_some_and(|v| v == "0") {
        return;
    }
    let began = std::time::Instant::now();
    let watch = move || {
        let mut watch = Watch::default();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now = began.elapsed().as_millis() as u64;
            if paused() {
                watch.wait(now);
                continue;
            }
            let more = || {
                if crate::queue::queued() > 0 || asked_again(crate::host::flights_seen).is_none_or(|f| f.items > 0) {
                    More::Waiting
                } else if crate::copystat::submitted_since_present() {
                    More::Submitted
                } else {
                    More::Nothing
                }
            };
            let lane = || asked_again(crate::queue::heads);
            if watch.look(now, crate::queue::presented(), lane, more, &mut Raw) {
                rest(&mut Raw);
                dump();
            }
        }
    };
    let _ = std::thread::Builder::new().name("victory-stall".into()).spawn(watch);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(out: &[u8]) -> String {
        String::from_utf8(out.to_vec()).unwrap()
    }

    fn unmet() -> Option<Heads> {
        let seen = Seen { what: "a wait for a fence", waits: Some((0xabc0, Some(6), 7)), lists: (0, 0) };
        let mut heads = [None; 8];
        heads[0] = Some((3, 0x11, seen));
        Some(Heads { items: 2, presents: 1, runs: 1, running: None, heads })
    }

    /// A wait not met past the limit is said once, with its fence and
    /// values; again only after a present, and not for ever.
    #[test]
    fn a_stall_is_said_once() {
        let mut watch = Watch::default();
        let mut out = Vec::new();
        // Before the first present the title starts: silent.
        assert!(!watch.look(60_000, 0, unmet, || More::Waiting, &mut out));
        assert!(!watch.look(61_000, 1, unmet, || More::Waiting, &mut out));
        assert!(!watch.look(61_000 + LIMIT_MS - 1, 1, unmet, || More::Waiting, &mut out));
        assert!(out.is_empty());
        assert!(watch.look(61_000 + LIMIT_MS, 1, unmet, || More::Nothing, &mut out));
        let said = text(&out);
        assert!(said.contains("no present for 5000 ms") && said.contains("at 0xabc0, now 0x6, wanted 0x7"), "{said}");
        out.clear();
        assert!(!watch.look(90_000, 1, unmet, || More::Waiting, &mut out));
        assert!(out.is_empty());
        // It went on and stalled again.
        let mut at = 100_000;
        for present in 2..10 {
            assert!(!watch.look(at, present, unmet, || More::Waiting, &mut out));
            at += LIMIT_MS;
            assert_eq!(watch.look(at, present, unmet, || More::Waiting, &mut out), present < 1 + u64::from(MOST));
        }
    }

    /// An empty line and nothing else: silent, however long; a held lock or
    /// flights on the card are something.
    #[test]
    fn no_submissions_no_stall() {
        let mut watch = Watch::default();
        let mut out = Vec::new();
        let empty = || Some(Heads::default());
        watch.look(0, 1, empty, || More::Nothing, &mut out);
        assert!(!watch.look(600_000, 1, empty, || More::Nothing, &mut out));
        assert!(out.is_empty());
        assert!(watch.look(600_500, 1, empty, || More::Waiting, &mut out));
        assert!(!watch.look(601_000, 2, empty, || More::Nothing, &mut out));
        out.clear();
        assert!(watch.look(700_000, 2, || None, || More::Nothing, &mut out));
        assert!(text(&out).contains("its lock is held"));
    }

    /// A submission done and no present after it may be an idle title: said
    /// only later (it is all that a lost signal leaves).
    #[test]
    fn an_idle_title_is_said_later() {
        let mut watch = Watch::default();
        let mut out = Vec::new();
        let empty = || Some(Heads::default());
        let after = |watch: &mut Watch, now| watch.look(now, 1, empty, || More::Submitted, &mut Vec::new());
        assert!(!after(&mut watch, 0));
        assert!(!after(&mut watch, LIMIT_MS));
        assert!(!after(&mut watch, IDLE_MS - 1));
        assert!(watch.look(IDLE_MS, 1, empty, || More::Submitted, &mut out));
    }

    /// While our own tools hold the frame up (a recording), and from the end
    /// of that on, the time counts anew.
    #[test]
    fn a_recording_is_no_stall() {
        let mut watch = Watch::default();
        let mut out = Vec::new();
        assert!(!watch.look(1000, 1, unmet, || More::Waiting, &mut out));
        for now in (1500..13_000).step_by(500) {
            watch.wait(now);
        }
        assert!(!watch.look(13_000, 1, unmet, || More::Waiting, &mut out));
        assert!(out.is_empty() && watch.reports == 0);
        assert!(watch.look(12_500 + LIMIT_MS, 1, unmet, || More::Waiting, &mut out));
        assert!(!paused());
        let (one, two) = (pause(), pause());
        drop(one);
        assert!(paused());
        drop(two);
        assert!(!paused());
    }

    /// A lock held for a moment is asked for again.
    #[test]
    fn a_lock_held_for_a_moment_is_no_sign() {
        let n = std::cell::Cell::new(0);
        let third = || {
            n.set(n.get() + 1);
            (n.get() == 3).then_some(7)
        };
        assert_eq!(asked_again(third), Some(7));
        assert_eq!(asked_again(|| None::<u32>), None);
    }

    /// A call that does not come back is not waited for.
    #[test]
    fn a_probe_that_hangs_is_left() {
        assert_eq!(within(Duration::from_secs(5), || 3), Some(3));
        let began = std::time::Instant::now();
        assert_eq!(within(Duration::from_millis(50), || std::thread::sleep(Duration::from_secs(20))), None);
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    /// A line longer than the buffer is cut, and still ends.
    #[test]
    fn long_lines_are_cut() {
        let mut out = Vec::new();
        line(&mut out, format_args!("{}", "x".repeat(1000)));
        assert_eq!((out.len(), out[399]), (400, b'\n'));
    }
}
