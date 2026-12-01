//! Bytes that copies at their place ([`place`]) in submissions still in the
//! air put on the card, and that the CPU holds (`VICTORY_FILL_FORWARD_AIR`,
//! off by default): a fill of upload memory on a learned page
//! (`card_steps`' learning) takes them instead of making its submission wait
//! until the flight has landed. Never tried in the title: a person has to
//! watch it first.
//!
//! What such a fill reads after the wait: what the newest write ahead of it in
//! the queue's order left there. Where that write is a copy at its place whose
//! source the CPU took when its submission was prepared, those are the bytes
//! in that list's upload memory, which the card copies and nothing else does.
//! They are kept ([`Put`]) with the flight ([`Known`]).
//!
//! The rules, each of which keeps the wait if it does not hold:
//!
//! - All of a submission's fills on learned pages are answered, also those no
//!   flight writes, or none is. A fill no flight in the air writes has nothing
//!   to take, so its submission waits: what is learned stays protected.
//! - The newest event that touches any byte of the fill is one copy that puts
//!   all of it. Anything declared behind it (a shader's write, a buffer copy, a
//!   step of ours, another copy at its place, a read-back, a write whose place
//!   in its flight is not known, title bytes sent up, memory unmapped or freed)
//!   ends the whole record, not its overlap alone.
//! - Title memory holds what it held when the copy was prepared, or the copy's
//!   bytes, or (a copy left to its landing) those of a copy before it in
//!   another flight, which landed since, with nothing else between the two:
//!   else the title wrote there since, and only it knows.
//! - No list named twice in a submission, no memory read in place, no page a
//!   landing found otherwise ([`landed`]).
//! - What else the submission reads on the CPU from learned pages (a buffer
//!   copy, a copy at its place that takes its source, a texture, vertices
//!   expanded) is not read early.
//! - Not more than [`MOST_EARLY`] is copied on the CPU early: all of it is
//!   looked at again at the landing.
//! - The rest of the submission passes `card_steps::plan`, which refuses
//!   whatever else the flights are in the way of.
//!
//! The fills taken so are left out of the compare at the landing (the bytes
//! are not title memory's); the submission's other fills and the sources of its
//! copies at their place stay in it, so that what is written late is learned as
//! ever. The sources of its buffer copies and the vertices it expands on the
//! CPU are compared too ([`Later`]): where one is written late, no submission
//! that reads it on the CPU is answered again ([`late_source`]). No page is
//! spared or forgotten.
//!
//! Before its lists are sent every answer is looked at once more ([`undone`]):
//! where title bytes were sent under it, its memory went away, or title memory
//! holds what no copy told, the flights are waited for and the fill is done
//! again, from title memory, as after the wait.
//!
//! What this does not cover. A write of the title's CPU to the place between
//! that look and the landing is found only at the landing (the page is then
//! never answered again). Textures and refreshes are read earlier than after
//! the wait and not compared: the write watch has what is written behind them
//! read again at their next use, so one written late in every frame stays a
//! frame behind. That is what card steps do to other submissions, but here it
//! is these, and nothing off the title can show that it is harmless.
//!
//! `=shadow` waits as ever and counts what would have been taken, whether it
//! was right, and what of the rest changed meanwhile. It sees another state
//! than the switch on makes: with every such submission waited for fewer
//! flights are in the air, so what it counts as answered is an upper bound.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64};

use super::*;

const NAME: &str = "VICTORY_FILL_FORWARD_AIR";
const PAGE: usize = 4096;
/// The most bytes kept of one copy, and of one flight.
pub(super) const ONE: usize = 64 << 10;
const FLIGHT: usize = 1 << 20;
/// The most an answered submission copies on the CPU (with the vertices it
/// expands): its reads are kept to its landing.
pub(super) const MOST_EARLY: usize = 4 << 20;
/// The most copies in flights ahead of one that its place is looked at for.
const OLDER: usize = 8;

pub(super) type Range = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    /// Waits as before, and counts.
    Shadow,
    On,
}

/// The switch's value, and whether it was understood.
fn parse(value: Option<&str>) -> (Mode, bool) {
    match value {
        None | Some("0") => (Mode::Off, true),
        Some("1") => (Mode::On, true),
        Some("shadow") => (Mode::Shadow, true),
        Some(_) => (Mode::Off, false),
    }
}

fn asked() -> Mode {
    static ASKED: OnceLock<Mode> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let value = std::env::var(NAME).ok();
        let (mode, known) = parse(value.as_deref());
        if !known {
            tracing::warn!("{NAME}={}: not 0, 1 or shadow; off", value.unwrap_or_default());
        }
        mode
    })
}

/// Whether what flights put is kept: not asked for yet, no, yes.
static WATCHING: AtomicU8 = AtomicU8::new(0);

/// Whether what the copies at their place put, and what ends it, is kept
/// (also while `VICTORY_AB` has the switch off: nothing may be missed).
#[inline]
pub(crate) fn watching() -> bool {
    match WATCHING.load(Ordering::Relaxed) {
        0 => {
            #[cfg(feature = "diagnostics")]
            let picked = crate::ab::bit(NAME).is_some();
            #[cfg(not(feature = "diagnostics"))]
            let picked = false;
            let on = picked || asked() != Mode::Off;
            WATCHING.store(1 + u8::from(on), Ordering::Relaxed);
            on
        }
        n => n == 2,
    }
}

/// Tests: the mode asked for from now on (with [`watched`]).
#[cfg(test)]
static TEST_MODE: Mutex<Option<Mode>> = Mutex::new(None);

#[cfg(test)]
pub(super) fn set_mode(mode: Option<Mode>) {
    *TEST_MODE.lock().unwrap_or_else(|e| e.into_inner()) = mode;
}

pub(super) fn mode() -> Mode {
    if !watching() {
        return Mode::Off;
    }
    let mode = asked();
    #[cfg(feature = "diagnostics")]
    let mode = crate::ab::pick(NAME).map_or(mode, |on| if on { Mode::On } else { Mode::Off });
    #[cfg(test)]
    let mode = TEST_MODE.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or(mode);
    if mode != Mode::Off
        && let Some(why) = kept_off(&Others::now())
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("{NAME} stays off: {why}"));
        return Mode::Off;
    }
    mode
}

/// The other switches this one depends on.
#[derive(Clone, Copy, Default)]
struct Others {
    stage: u32,
    exact: bool,
    learns: bool,
    gate: bool,
    forward: bool,
    later: bool,
    own: bool,
    port_late: bool,
    copy_mode: bool,
    in_place: bool,
}

impl Others {
    fn now() -> Others {
        let learning = card_steps::learning();
        Others {
            stage: card_steps::stage(),
            exact: relay_exact(),
            learns: learning.on,
            gate: learning.gate,
            forward: place::forwarding(),
            later: learning.later,
            own: learning.own,
            port_late: crate::port_late::on(),
            #[cfg(feature = "diagnostics")]
            copy_mode: crate::copystat::mode() != 0,
            #[cfg(not(feature = "diagnostics"))]
            copy_mode: false,
            in_place: crate::inplace::level() != 0,
        }
    }
}

/// Why it stays off whatever was asked for.
fn kept_off(o: &Others) -> Option<&'static str> {
    let rules = [
        (o.stage == 0, "VICTORY_CARD_STEPS is off"),
        (!o.exact, "the relay's second stage is off (VICTORY_RELAY)"),
        (!o.learns, "VICTORY_CARD_STEPS_LEARN=0"),
        (o.gate, "VICTORY_CARD_STEPS_GATE is on"),
        (o.forward, "VICTORY_FILL_FORWARD is on"),
        (o.later, "VICTORY_CARD_STEPS_LEARN_LATER is on"),
        (o.own, "VICTORY_CARD_STEPS_LEARN_OWN is on"),
        (o.port_late, "VICTORY_PORT_LATE is on"),
        (o.copy_mode, "VICTORY_COPY_MODE is set"),
        (o.in_place, "VICTORY_INPLACE is set (writes in place are not declared)"),
    ];
    rules.into_iter().find(|r| r.0).map(|r| r.1)
}

/// The rules a test leaves out, one at a time: what finds nothing then proves
/// nothing.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    Shader,
    Copy,
    Run,
    Unheld,
    Unordered,
    Sends,
    PendingSends,
    Gone,
    OwnGone,
    Cover,
    Newest,
    Twice,
    Title,
    Older,
    Every,
    Sources,
    Unknown,
    InPlace,
    Bad,
    Empty,
    Landed,
    Later,
}

#[cfg(test)]
thread_local! {
    static LEFT_OUT: std::cell::Cell<Option<Rule>> = const { std::cell::Cell::new(None) };
}

/// Whether a rule holds (always, but in a test that plants the bug).
macro_rules! holds {
    ($rule:ident) => {{
        #[cfg(test)]
        let holds = LEFT_OUT.get() != Some(Rule::$rule);
        #[cfg(not(test))]
        let holds = true;
        holds
    }};
}

/// Bytes a copy at its place puts on the card, held by us.
pub(super) struct Put {
    dst: usize,
    bytes: Arc<[u8]>,
    /// What title memory held right after its prepare.
    then: Arc<[u8]>,
    /// Title memory took the bytes at the prepare.
    free: bool,
    /// A fill took its bytes, or would have.
    used: AtomicBool,
}

impl Put {
    pub(super) fn new(dst: usize, bytes: Arc<[u8]>, then: Arc<[u8]>, free: bool) -> Put {
        Put { dst, bytes, then, free, used: AtomicBool::new(false) }
    }

    fn range(&self) -> Range {
        (self.dst, self.dst + self.bytes.len())
    }

    /// Its bytes of `[src, src + len)`, if it has all of them.
    fn of(&self, src: usize, len: usize) -> Option<&[u8]> {
        self.bytes.get(src.checked_sub(self.dst)?..)?.get(..len)
    }

    fn then_of(&self, src: usize, len: usize) -> Option<&[u8]> {
        self.then.get(src.checked_sub(self.dst)?..)?.get(..len)
    }
}

impl std::fmt::Debug for Put {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#x}+{:#x}", self.dst, self.bytes.len())
    }
}

/// One flight's effect on what is known ahead of it and behind it, all of its
/// writes as joined ranges in order.
#[derive(Debug, Default)]
pub(super) struct Known {
    /// Title bytes sent up in front of its lists.
    sends: Vec<Range>,
    /// Memory that went away before it was sent.
    gone: Vec<Range>,
    wrote: Vec<Range>,
    /// It may have written anything.
    all: bool,
    /// What still stands at its end.
    puts: Vec<Arc<Put>>,
}

/// What a step does to what is known.
pub(super) enum Ev {
    Put { dst: usize, len: usize, held: Option<Arc<Put>> },
    Shader { at: usize, len: usize },
    Copy { at: usize, len: usize },
    All,
}

fn overlap(a: Range, b: Range) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn end_puts(puts: &mut Vec<Arc<Put>>, r: Range) {
    puts.retain(|p| !overlap(p.range(), r));
}

/// A flight's steps in their order; `sends` in front of them, `unordered`
/// somewhere among them, `gone` up to now.
pub(super) fn reduce(events: impl IntoIterator<Item = Ev>, sends: Vec<Range>, unordered: &[Range], gone: Vec<Range>) -> Known {
    let mut known = Known::default();
    let puts = &mut known.puts;
    let mut wrote = Vec::new();
    for event in events {
        match event {
            Ev::Put { dst, len, held } => {
                if held.is_some() || holds!(Unheld) {
                    end_puts(puts, (dst, dst + len));
                    wrote.push((dst, dst + len));
                }
                let room = FLIGHT - puts.iter().map(|p| p.bytes.len()).sum::<usize>().min(FLIGHT);
                puts.extend(held.filter(|p| len > 0 && len <= ONE.min(room) && p.range() == (dst, dst + len)));
            }
            Ev::Shader { at, len } if holds!(Shader) => {
                end_puts(puts, (at, at + len));
                wrote.push((at, at + len));
            }
            Ev::Copy { at, len } if holds!(Copy) => {
                end_puts(puts, (at, at + len));
                wrote.push((at, at + len));
            }
            Ev::All if holds!(Run) => {
                puts.clear();
                known.all = true;
            }
            _ => {}
        }
    }
    if holds!(Unordered) {
        for &r in unordered {
            end_puts(puts, r);
            wrote.push(r);
        }
    }
    if holds!(OwnGone) {
        for &r in &gone {
            end_puts(puts, r);
        }
    }
    join_ranges(&mut known.wrote, wrote);
    join_ranges(&mut known.sends, sends);
    join_ranges(&mut known.gone, gone);
    known
}

/// Why a fill, or all of a submission's, has nothing to take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    /// Nothing in the air was seen to put it: also every fill whose writers
    /// have all landed.
    NoRecord,
    Partial,
    TwoPuts,
    Written,
    Run,
    Unheld,
    Sent,
    Gone,
    Unknown,
    Twice,
    Empty,
    InPlace,
    Bad,
    TitleWrote,
    NotThere,
    /// Another CPU read of the submission is on a learned page.
    Source,
    /// `card_steps::plan` or what follows it.
    Plan,
}

impl Why {
    const ALL: [(Why, &str); 17] = [
        (Why::NoRecord, "nothing in the air put it"),
        (Why::Partial, "put in part"),
        (Why::TwoPuts, "put by two"),
        (Why::Written, "written by a shader or a copy behind it"),
        (Why::Run, "a step of ours behind it"),
        (Why::Unheld, "put by a copy whose bytes are not held"),
        (Why::Sent, "title bytes sent behind it"),
        (Why::Gone, "memory went away"),
        (Why::Unknown, "a flight not looked at"),
        (Why::Twice, "a list named twice"),
        (Why::Empty, "no bytes"),
        (Why::InPlace, "memory read in place"),
        (Why::Bad, "found otherwise at a landing before"),
        (Why::TitleWrote, "the title wrote there"),
        (Why::NotThere, "not mapped"),
        (Why::Source, "another read of a learned page"),
        (Why::Plan, "the rest of the submission"),
    ];
}

/// What stands at a point of the queue's order.
#[derive(Default)]
pub(super) struct Standing {
    live: Vec<Live>,
    /// Records that ended, the newest last.
    dead: Vec<(Range, Why)>,
}

struct Live {
    dst: usize,
    len: usize,
    from: From,
    /// What stood there in the flights ahead of its own that may have landed
    /// since it was prepared, the newest first.
    older: Vec<Arc<Put>>,
}

enum From {
    Air(Arc<Put>),
    /// Upload memory of a list of the submission itself.
    Own(usize),
}

impl Live {
    fn range(&self) -> Range {
        (self.dst, self.dst + self.len)
    }
}

impl Standing {
    /// The copies of flights it ends, each with those that stood before it.
    fn end(&mut self, why: Why, touched: impl Fn(Range) -> bool) -> Vec<Vec<Arc<Put>>> {
        let mut ended = Vec::new();
        self.live.retain(|l| {
            let over = touched(l.range());
            if over {
                self.dead.push((l.range(), why));
                if let From::Air(put) = &l.from {
                    ended.push(std::iter::once(put).chain(&l.older).cloned().collect());
                }
            }
            !over
        });
        ended
    }

    /// A flight behind everything so far.
    pub(super) fn flight(&mut self, known: Option<&Known>) {
        let Some(known) = known else {
            if holds!(Unknown) {
                self.end(Why::Unknown, |_| true);
            }
            return;
        };
        if known.all {
            self.end(Why::Run, |_| true);
        }
        if holds!(Sends) {
            self.end(Why::Sent, |r| touches(&known.sends, r.0, r.1));
        }
        if holds!(Gone) {
            self.end(Why::Gone, |r| touches(&known.gone, r.0, r.1));
        }
        let ended = if holds!(Newest) { self.end(Why::Written, |r| touches(&known.wrote, r.0, r.1)) } else { Vec::new() };
        for put in &known.puts {
            // (One that title memory took at its prepare: nothing older lands
            // over it, or it would not have.)
            let older = ended.iter().rev().find(|e| !put.free && overlap(e[0].range(), put.range()) && holds!(Older));
            let older = older.map_or_else(Vec::new, |e| e.iter().take(OLDER).cloned().collect());
            self.live.push(Live { dst: put.dst, len: put.bytes.len(), from: From::Air(put.clone()), older });
        }
    }

    /// What was told since the last flight was built.
    pub(super) fn told(&mut self, sends: &[Range], gone: &[Range]) {
        let joined = |ranges: &[Range]| {
            let mut joined = Vec::new();
            join_ranges(&mut joined, ranges.iter().copied());
            joined
        };
        if holds!(PendingSends) {
            let sends = joined(sends);
            self.end(Why::Sent, |r| touches(&sends, r.0, r.1));
        }
        if holds!(Gone) {
            let gone = joined(gone);
            self.end(Why::Gone, |r| touches(&gone, r.0, r.1));
        }
    }

    /// Where a fill of `[src, src + len)` would take its bytes.
    fn at(&self, src: usize, len: usize) -> Result<&Live, Why> {
        let r = (src, src + len);
        let mut over = self.live.iter().rev().filter(|l| overlap(l.range(), r));
        match (over.next(), over.next()) {
            (Some(l), _) if !holds!(Cover) => Ok(l),
            (Some(_), Some(_)) => Err(Why::TwoPuts),
            (Some(l), None) if l.dst <= r.0 && r.1 <= l.dst + l.len => Ok(l),
            (Some(_), None) => Err(Why::Partial),
            (None, _) => Err(self.dead.iter().rev().find(|d| overlap(d.0, r)).map_or(Why::NoRecord, |d| d.1)),
        }
    }
}

/// A step as the decision sees it.
#[derive(Clone, Copy, Debug)]
pub(super) enum View {
    /// A copy at its place, and where its list holds the bytes if it took
    /// them on the CPU.
    Put { dst: usize, src: usize, len: usize, from: Option<usize> },
    Copy { dst: usize, src: usize, len: usize },
    Shader { at: usize, len: usize },
    Run,
    Fill { dst: usize, src: usize, len: usize },
    /// Another read on the CPU.
    Read { src: usize, len: usize },
}

/// A list of a submission: its address, whether it is named twice, its steps
/// with their places.
pub(super) struct Run {
    pub(super) list: usize,
    pub(super) twice: bool,
    pub(super) steps: Vec<(usize, View)>,
}

/// The steps of `runs`. One list's lock at a time: a submission may name a
/// list twice.
pub(super) fn views(runs: &[&HostList]) -> Vec<Run> {
    let lists: Vec<usize> = runs.iter().map(|l| std::ptr::from_ref::<HostList>(l) as usize).collect();
    let view = |step: &Step| match step {
        Step::Placed(p) => Some(View::Put { dst: p.dst, src: p.src, len: p.len, from: p.held_at() }),
        &Step::Copy(dst, src, len) => Some(View::Copy { dst, src, len }),
        &Step::GpuWrite(_, at, len) => Some(View::Shader { at, len }),
        Step::Run(_) => Some(View::Run),
        &Step::Fill(dst, src, len, _) => Some(View::Fill { dst, src, len }),
        Step::Texture(upload) => {
            let (src, len) = upload.staging.memory();
            Some(View::Read { src, len })
        }
        &Step::Host(_, (from, to)) => (from < to).then(|| View::Read { src: from, len: to - from }),
        Step::Refresh(..) => None,
    };
    let steps = |list: &&HostList| list.deferred().copies.iter().enumerate().filter_map(|(i, s)| Some((i, view(s)?))).collect();
    runs.iter()
        .zip(&lists)
        .map(|(list, &at)| Run { list: at, twice: lists.iter().filter(|&&l| l == at).count() > 1, steps: steps(list) })
        .collect()
}

/// Where a fill takes its bytes.
#[derive(Clone, Debug)]
pub(super) enum Source {
    Air(Arc<Put>),
    /// The upload memory's address.
    Own(usize),
}

/// A fill that takes bytes held.
#[derive(Clone, Debug)]
pub(super) struct Forward {
    /// Its list by address, its place in it.
    pub(super) step: (usize, usize),
    pub(super) dst: usize,
    pub(super) src: usize,
    pub(super) len: usize,
    pub(super) from: Source,
    /// The copies ahead of it that may have landed since ([`Live`]).
    older: Vec<Arc<Put>>,
}

impl Forward {
    /// Where its bytes are, as long as this is held (and its submission's
    /// lists are not reset).
    pub(super) fn bytes_at(&self) -> usize {
        match &self.from {
            Source::Air(put) => put.of(self.src, self.len).map_or(0, |b| b.as_ptr() as usize),
            Source::Own(at) => *at,
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: bytes of the Arc, or upload memory of a list that the
        // caller's submission holds.
        unsafe { std::slice::from_raw_parts(self.bytes_at() as *const u8, self.len) }
    }
}

/// What the decision asks of title memory and of the learning.
pub(super) struct Env<'a> {
    pub(super) learned: &'a dyn Fn(usize, usize) -> bool,
    /// What is read on the CPU there is not read early.
    pub(super) source: &'a dyn Fn(usize, usize) -> bool,
    pub(super) read: &'a dyn Fn(usize, &mut [u8]) -> bool,
    pub(super) in_place: &'a dyn Fn(usize, usize) -> bool,
    pub(super) bad: &'a dyn Fn(usize, usize) -> bool,
}

/// The first reason a submission keeps the wait: the fill (place, length).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Refused {
    pub(super) why: Why,
    pub(super) src: usize,
    pub(super) len: usize,
}

/// All fills of `runs` on learned pages, with where each takes its bytes, from
/// what stands ahead of the submission; or the first that has nothing.
pub(super) fn decide(mut ahead: Standing, runs: &[Run], env: &Env) -> Result<Vec<Forward>, Refused> {
    let mut forwards = Vec::new();
    let mut refused: Option<Refused> = None;
    let mut refuse = |why, src, len| {
        refused.get_or_insert(Refused { why, src, len });
    };
    for run in runs {
        for &(i, view) in &run.steps {
            match view {
                View::Put { dst, src, len, from } => {
                    if from.is_some() && holds!(Sources) && (env.source)(src, len) {
                        refuse(Why::Source, src, len);
                    }
                    let r = (dst, dst + len);
                    let held = from.filter(|_| len > 0 && (!run.twice || !holds!(Twice)));
                    if held.is_some() || holds!(Unheld) {
                        ahead.end(Why::Unheld, |l| overlap(l, r));
                    }
                    match held {
                        Some(from) => ahead.live.push(Live { dst, len, from: From::Own(from), older: Vec::new() }),
                        None => ahead.dead.push((r, if run.twice { Why::Twice } else { Why::Unheld })),
                    }
                }
                View::Copy { dst, src, len } => {
                    if holds!(Sources) && (env.source)(src, len) {
                        refuse(Why::Source, src, len);
                    }
                    if holds!(Copy) {
                        ahead.end(Why::Written, |l| overlap(l, (dst, dst + len)));
                    }
                }
                View::Shader { at, len } if holds!(Shader) => {
                    ahead.end(Why::Written, |l| overlap(l, (at, at + len)));
                }
                View::Run if holds!(Run) => {
                    ahead.end(Why::Run, |_| true);
                }
                View::Fill { dst, src, len } if (env.learned)(src, len) => {
                    match fill(&ahead, run.twice, src, len, env) {
                        Ok((from, older)) => forwards.push(Forward { step: (run.list, i), dst, src, len, from, older }),
                        Err(why) => refuse(why, src, len),
                    }
                }
                View::Read { src, len } if holds!(Sources) && (env.source)(src, len) => refuse(Why::Source, src, len),
                _ => {}
            }
        }
    }
    match refused {
        Some(refused) if holds!(Every) => Err(refused),
        _ => Ok(forwards),
    }
}

/// Which copy tells of `now`, what title memory holds at `[src, src + len)`
/// where `put` is the newest: that one (0: its bytes, or what was there at its
/// prepare) or one of `older` (counted from 1), which may have landed since.
/// None: the title wrote there.
fn told_by(put: &Put, older: &[Arc<Put>], src: usize, len: usize, now: &[u8]) -> Option<usize> {
    if [put.of(src, len), put.then_of(src, len)].contains(&Some(now)) {
        return Some(0);
    }
    older.iter().position(|p| p.of(src, len) == Some(now)).map(|i| i + 1)
}

/// Where one fill takes its bytes, and the copies that stood before that one.
fn fill(ahead: &Standing, twice: bool, src: usize, len: usize, env: &Env) -> Result<(Source, Vec<Arc<Put>>), Why> {
    if twice && holds!(Twice) {
        return Err(Why::Twice);
    }
    if len == 0 && holds!(Empty) {
        return Err(Why::Empty);
    }
    if holds!(InPlace) && (env.in_place)(src, len) {
        return Err(Why::InPlace);
    }
    if holds!(Bad) && (env.bad)(src, len) {
        return Err(Why::Bad);
    }
    let live = ahead.at(src, len)?;
    let mut now = vec![0; len];
    if !(env.read)(src, &mut now) {
        return Err(Why::NotThere);
    }
    match &live.from {
        From::Own(from) => Ok((Source::Own(from + src.saturating_sub(live.dst)), Vec::new())),
        From::Air(put) => {
            let by = told_by(put, &live.older, src, len, &now);
            if holds!(Title) && by.is_none() {
                return Err(Why::TitleWrote);
            }
            if by.is_some_and(|n| n > 0) {
                COUNTS[C::Older as usize].fetch_add(1, Ordering::Relaxed);
            }
            Ok((Source::Air(put.clone()), live.older.clone()))
        }
    }
}

/// What was told and no flight has taken yet. A leaf: no lock is taken while
/// it is held.
#[derive(Default)]
struct Pending {
    sends: Vec<Range>,
    gone: Vec<Range>,
}

static PENDING: Mutex<Pending> = Mutex::new(Pending { sends: Vec::new(), gone: Vec::new() });

fn pending() -> std::sync::MutexGuard<'static, Pending> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tests: what was told, whoever takes it.
#[cfg(test)]
static TOLD: Mutex<Vec<(bool, Range)>> = Mutex::new(Vec::new());

/// Tests: what was told of `[from, to)` (sends: true), and forgotten.
#[cfg(test)]
pub(crate) fn told(from: usize, to: usize) -> Vec<(bool, Range)> {
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    let mine = told.iter().copied().filter(|t| overlap(t.1, (from, to))).collect();
    told.retain(|t| !overlap(t.1, (from, to)));
    mine
}

/// Tests: what is told is kept while this is held, whatever the switch says.
/// One at a time.
#[cfg(test)]
pub(crate) struct Watched(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

#[cfg(test)]
pub(crate) fn watched() -> Watched {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    WATCHING.store(2, Ordering::Relaxed);
    Watched(one)
}

#[cfg(test)]
impl Drop for Watched {
    fn drop(&mut self) {
        *TEST_MODE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        TOLD.lock().unwrap_or_else(|e| e.into_inner()).clear();
        BAD.lock().unwrap_or_else(|e| e.into_inner()).clear();
        LATE_SOURCES.lock().unwrap_or_else(|e| e.into_inner()).clear();
        WATCHING.store(0, Ordering::Relaxed);
    }
}

/// `ranges` more, joined when there are many: as they are, then (where nothing
/// takes them for long) as whole pages, then as ever larger pieces, which ends
/// more than it must and never less.
fn add(all: &mut Vec<Range>, ranges: impl Iterator<Item = Range>) {
    for r in ranges.filter(|r| r.0 < r.1) {
        match all.last_mut() {
            Some(last) if r.0 <= last.1 && last.0 <= r.1 => *last = (last.0.min(r.0), last.1.max(r.1)),
            _ => all.push(r),
        }
    }
    if all.len() > 1 << 16 {
        join_ranges(all, []);
        for bits in [12, 16, 20, 24, 63] {
            if all.len() <= 1 << 15 {
                break;
            }
            let whole = |r: Range| (r.0 >> bits << bits, r.1.div_ceil(1 << bits).saturating_mul(1 << bits));
            all.iter_mut().for_each(|r| *r = whole(*r));
            join_ranges(all, []);
        }
    }
}

/// Title bytes at `ranges` (title addresses) go to a host copy: told after
/// they can be taken to go, and before the lock under which they are is let
/// go of. Told later than they are sent they end more than they must; never
/// less.
pub(crate) fn sent(ranges: impl Iterator<Item = Range>) {
    if !watching() {
        return;
    }
    #[cfg(test)]
    let ranges: Vec<Range> = ranges.collect();
    #[cfg(test)]
    TOLD.lock().unwrap_or_else(|e| e.into_inner()).extend(ranges.iter().map(|&r| (true, r)));
    #[cfg(test)]
    let ranges = ranges.into_iter();
    add(&mut pending().sends, ranges);
}

/// Title memory `[at, at + len)` (no length: from `at` on) is unmapped,
/// mapped anew or freed.
pub(crate) fn gone(at: usize, len: usize) {
    if !watching() {
        return;
    }
    let r = (at, if len == 0 { usize::MAX } else { at.saturating_add(len) });
    #[cfg(test)]
    TOLD.lock().unwrap_or_else(|e| e.into_inner()).push((false, r));
    add(&mut pending().gone, std::iter::once(r));
}

/// The sends told of so far: of the submission being prepared, taken before
/// it takes the bytes that go up (`Host::card_before`).
pub(super) fn take_sends() -> Vec<Range> {
    if !watching() {
        return Vec::new();
    }
    std::mem::take(&mut pending().sends)
}

/// Of `forwards` those that cannot stay: title bytes were sent up under them or
/// their memory went away since the decision (`sends`: taken; and whether that
/// is why), or title memory holds what none of the copies told. `still`: those
/// that took a flight's bytes ([`still`]; the others read what is right
/// whatever was sent). What was taken is right where title memory holds it.
/// Nothing was sent yet: the caller waits until no flight writes them, and
/// does them again ([`do_again`]).
pub(super) fn undone<'a>(
    forwards: &'a [Forward],
    still: &std::collections::HashMap<(usize, usize), usize>,
    sends: &[Range],
) -> Vec<(&'a Forward, bool)> {
    if forwards.is_empty() {
        return Vec::new();
    }
    let told: Vec<Range> = {
        let p = pending();
        sends.iter().chain(&p.sends).chain(&p.gone).copied().collect()
    };
    let over = |f: &'a Forward| {
        let Source::Air(put) = &f.from else { return None };
        if !still.contains_key(&f.step) {
            return None;
        }
        let told = told.iter().any(|&s| overlap(s, (f.src, f.src + f.len)));
        let mut now = vec![0; f.len];
        let there = read_into(f.src as *const u8, &mut now);
        if there && now == f.bytes() {
            return None;
        }
        (told || !there || told_by(put, &f.older, f.src, f.len, &now).is_none()).then_some((f, told))
    };
    forwards.iter().filter_map(over).collect()
}

/// The fills of `undone`, the flights that write what they read landed: from
/// title memory, as after the wait. A page whose answer was not that, or under
/// which title bytes are sent, waits from now on.
pub(super) fn do_again(undone: &[(&Forward, bool)]) {
    for &(f, told) in undone {
        COUNTS[C::Meanwhile as usize].fetch_add(1, Ordering::Relaxed);
        copy_mapped(f.dst as *mut u8, f.src as *const u8, f.len, false);
        // SAFETY: upload memory of a list of the submission.
        let now = unsafe { std::slice::from_raw_parts(f.dst as *const u8, f.len) };
        if told || now != f.bytes() {
            spoil(f.src, f.src + f.len);
        }
    }
}

/// Pages a landing found otherwise than held. A leaf.
static BAD: Mutex<std::collections::BTreeSet<usize>> = Mutex::new(std::collections::BTreeSet::new());

pub(super) fn bad(src: usize, len: usize) -> bool {
    let bad = BAD.lock().unwrap_or_else(|e| e.into_inner());
    bad.range(src / PAGE..(src + len.max(1)).div_ceil(PAGE)).next().is_some()
}

/// Pages whose bytes a submission that did not wait copied on the CPU, or
/// expanded, and a landing found written since: no submission that reads them
/// so is answered. A leaf.
static LATE_SOURCES: Mutex<std::collections::BTreeSet<usize>> = Mutex::new(std::collections::BTreeSet::new());

pub(super) fn late_source(src: usize, len: usize) -> bool {
    let late = LATE_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    !late.is_empty() && len != 0 && late.range(src / PAGE..(src + len).div_ceil(PAGE)).next().is_some()
}

/// The pages of `[from, to)` are never answered again; whether one was not
/// so before.
fn spoil(from: usize, to: usize) -> bool {
    let mut bad = BAD.lock().unwrap_or_else(|e| e.into_inner());
    let before = bad.len();
    bad.extend(from / PAGE..to.div_ceil(PAGE));
    bad.len() > before
}

/// What a copy at its place put, as its prepare took it, with its list by
/// address and its place in it ([`Batch::held`]).
pub(super) type Held = ((usize, usize), Arc<Put>);

/// What was sent and has not landed, by number: also what is not in the line
/// yet. A leaf.
static SENT: Mutex<Vec<(u64, Arc<Known>)>> = Mutex::new(Vec::new());

/// The flight that `runs` (our own list first) become, of submission
/// `number`, which is about to be sent; `unordered`: what they write at places
/// in them not known, or behind them.
pub(super) fn built(number: u64, runs: &[&HostList], held: Vec<Held>, sends: Vec<Range>, unordered: &[Range]) -> Arc<Known> {
    let mut held: std::collections::HashMap<(usize, usize), Arc<Put>> = held.into_iter().collect();
    let gone = std::mem::take(&mut pending().gone);
    let mut events = Vec::new();
    for run in views(runs) {
        for (i, view) in run.steps {
            events.push(match view {
                View::Put { dst, len, .. } => {
                    let held = held.remove(&(run.list, i)).filter(|_| !run.twice);
                    Ev::Put { dst, len, held }
                }
                View::Copy { dst, len, .. } => Ev::Copy { at: dst, len },
                View::Shader { at, len } => Ev::Shader { at, len },
                View::Run => Ev::All,
                View::Fill { .. } | View::Read { .. } => continue,
            });
        }
    }
    let known = Arc::new(reduce(events, sends, unordered, gone));
    let finished = FINISHED.load(Ordering::Acquire);
    let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
    sent.retain(|s| s.0 > finished);
    sent.push((number, known.clone()));
    drop(sent);
    known
}

/// What `runs` write at places in them not known, or behind them: what is
/// found written through views picked on the card, the bottom-of-pipe writes,
/// the read-backs of buffers (those of textures are the caller's).
pub(super) fn unordered(runs: &[&HostList], picked: &crate::picked::Ranges) -> Vec<Range> {
    let mut all: Vec<Range> = picked.written.iter().chain(&picked.looked).map(|(_, at, len)| (*at, *at + *len)).collect();
    for list in runs {
        let deferred = list.deferred();
        all.extend(deferred.writes.iter().map(|&(at, _, bytes)| (at, at + bytes)));
        all.extend(deferred.backs.iter().map(|&(_, at, [row, rows, pitch])| (at, at + rows.saturating_sub(1) * pitch + row)));
    }
    all
}

/// What stands behind `flights` (in the queue's order), with what was told
/// since the last was built.
pub(super) fn standing(flights: &[Option<Arc<Known>>]) -> Standing {
    let mut standing = Standing::default();
    for known in flights {
        standing.flight(known.as_deref());
    }
    // (Joined and looked through with the lock let go of.)
    let (sends, gone) = {
        let pending = pending();
        (pending.sends.clone(), pending.gone.clone())
    };
    standing.told(&sends, &gone);
    standing
}

/// Of `forwards`, those whose flight is still in the air (`air`: what flights
/// may write), by step: where the fill reads instead of title memory. One
/// whose flight landed since the decision reads title memory, as after the
/// wait.
pub(super) fn still(forwards: &[Forward], air: &[Range]) -> std::collections::HashMap<(usize, usize), usize> {
    let in_air = |f: &&Forward| match f.from {
        Source::Air(_) => touches(air, f.src, f.src + f.len) || !holds!(Landed),
        Source::Own(_) => true,
    };
    let still: std::collections::HashMap<_, _> = forwards.iter().filter(in_air).map(|f| (f.step, f.bytes_at())).collect();
    COUNTS[C::Landed as usize].fetch_add((forwards.len() - still.len()) as u64, Ordering::Relaxed);
    still
}

/// Memory whose writes are not declared.
pub(super) fn in_place(src: usize, len: usize) -> bool {
    crate::port::touches(src, len) || crate::shadow::peek(src as u64, len as u64).is_some_and(|s| s.in_place())
}

/// What a landing finds: title memory under every copy that stands at its end
/// is what the copy put, unless the title wrote there or the card put
/// something else. Nothing else of ours writes there while it is in the air.
/// Not looked at where one of `later`, sent behind them, writes too: the pieces
/// a landing fetches are read behind whatever the card has run by then, so
/// that one's bytes may have come already (they are looked at when it lands).
fn differing(
    flights: &[Option<Arc<Known>>],
    later: &[Arc<Known>],
    gone: &[Range],
    read: &dyn Fn(usize, &mut [u8]) -> bool,
) -> Vec<(Arc<Put>, usize)> {
    let mut standing = Standing::default();
    for known in flights {
        standing.flight(known.as_deref());
    }
    standing.told(&[], gone);
    if holds!(Later) {
        for known in later {
            standing.flight(Some(known));
        }
        standing.live.retain(|l| !later.iter().flat_map(|k| &k.puts).any(|p| overlap(p.range(), l.range())));
    }
    let mut out = Vec::new();
    for live in &standing.live {
        let From::Air(put) = &live.from else { continue };
        let mut now = vec![0; put.bytes.len()];
        COUNTS[C::Compared as usize].fetch_add(1, Ordering::Relaxed);
        if read(put.dst, &mut now)
            && let Some(at) = now.iter().zip(put.bytes.iter()).position(|(a, b)| a != b)
        {
            out.push((put.clone(), at));
        }
    }
    out
}

/// The flights that land together, what their shaders wrote put into title
/// memory and the title not told yet; `last`: the number of the last.
pub(super) fn landed(flights: &[Option<Arc<Known>>], last: u64) {
    if !watching() {
        return;
    }
    let later: Vec<Arc<Known>> = {
        let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
        sent.retain(|s| s.0 > last);
        sent.iter().map(|s| s.1.clone()).collect()
    };
    let gone = pending().gone.clone();
    for (put, at) in differing(flights, &later, &gone, &|at, to| read_into(at as *const u8, to)) {
        COUNTS[C::Differed as usize].fetch_add(1, Ordering::Relaxed);
        let used = put.used.load(Ordering::Relaxed);
        COUNTS[C::UsedDiffered as usize].fetch_add(u64::from(used), Ordering::Relaxed);
        if spoil(put.range().0, put.range().1) {
            tracing::info!(
                put = format_args!("{put:?}"),
                first = at,
                free = put.free,
                taken = used,
                "a copy at its place: at its landing title memory holds something else ({NAME}: these pages wait from now on)"
            );
        }
    }
}

/// Counters, since the last frame-rate line.
#[derive(Clone, Copy)]
pub(super) enum C {
    /// Submissions with a fill on a learned page, looked at.
    Looked,
    /// Of those, answered (and with shadow: that would have been).
    Answered,
    /// Their fills.
    Fills,
    /// Answers dropped: their flight had landed (not seen in shadow, where
    /// all have).
    Landed,
    /// Answers undone before they were sent ([`undone`]); in shadow those that
    /// would be, as far as the copies refreshed told at the decision.
    Meanwhile,
    /// Shadow: answers with title bytes sent under them in their own
    /// submission, the echo of the landings waited for among them.
    MeanwhileMost,
    /// Fills of which only a copy ahead of the newest told title memory's
    /// bytes.
    Older,
    /// Copies compared at their landing, differing, those taken by a fill.
    Compared,
    Differed,
    UsedDiffered,
    /// Shadow: fills out of a flight compared with what was read after the
    /// wait, differing. (Those out of their own submission are equal by
    /// construction, and only counted.)
    Read,
    ReadDiffered,
    ReadOwn,
    /// Shadow: plans that were not asked about a host copy that may have to
    /// be made.
    NotAsked,
}

pub(super) static COUNTS: [AtomicU64; 14] = [const { AtomicU64::new(0) }; 14];
/// First reasons, in [`Why`]'s order.
static REASONS: [AtomicU64; 17] = [const { AtomicU64::new(0) }; 17];
/// Of the rest of a submission (shadow), by [`Kind`]: ranges compared before
/// the wait and after it, differing, differing in bytes no flight declared.
static REST: [[AtomicU64; 3]; KINDS] = [const { [const { AtomicU64::new(0) }; 3] }; KINDS];
/// Shadow: textures compared at the landing of the submission that would not
/// have waited, and differing.
static TEXTURES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Shadow: bytes of the rest, and those not looked at (over the most).
static REST_BYTES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Places seen in shadow: (place, length, out of its own submission): times,
/// differing.
type Places = std::collections::HashMap<(usize, usize, bool), [u64; 2]>;
static PLACES: Mutex<Option<Places>> = Mutex::new(None);
/// Pages that the other fills of answered submissions, and the sources of their
/// copies at their place, would have been learned for, in all.
static WOULD_LEARN: Mutex<std::collections::BTreeSet<usize>> = Mutex::new(std::collections::BTreeSet::new());
/// Pages that would have been [`LATE_SOURCES`], in all.
static WOULD_HOLD: Mutex<std::collections::BTreeSet<usize>> = Mutex::new(std::collections::BTreeSet::new());

pub(super) fn count(refused: Refused) {
    REASONS[refused.why as usize].fetch_add(1, Ordering::Relaxed);
}

/// The submission's `forwards` are taken.
pub(super) fn taken(forwards: &[Forward]) {
    COUNTS[C::Answered as usize].fetch_add(1, Ordering::Relaxed);
    COUNTS[C::Fills as usize].fetch_add(forwards.len() as u64, Ordering::Relaxed);
    for f in forwards {
        if let Source::Air(put) = &f.from {
            put.used.store(true, Ordering::Relaxed);
        }
    }
}

/// What came of looking at a submission that waits.
#[derive(Default)]
pub(super) struct Looked {
    pub(super) refused: Option<Refused>,
    pub(super) probe: Option<Probe>,
}

/// What else a submission reads on the CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Fill,
    Copy,
    Placed,
    Texture,
    Refresh,
    /// Vertices expanded.
    Host,
}

const KINDS: usize = 6;

impl Kind {
    const ALL: [&str; KINDS] = ["fills", "buffer copies", "copies at their place", "textures", "refreshes", "vertices"];
}

/// A read of the CPU that would be done at once.
pub(super) struct Early {
    pub(super) kind: Kind,
    pub(super) at: usize,
    pub(super) len: usize,
    /// A step ahead of it in its submission writes what it reads: it read
    /// something else than is there at the decision.
    pub(super) behind: bool,
}

/// An [`Early`] as it was read at the decision.
struct Rest {
    kind: Kind,
    at: usize,
    read: Vec<u8>,
    behind: bool,
    /// What of it flights in the air had declared.
    declared: Vec<Range>,
}

/// Shadow: a submission that would not have waited, looked at around its
/// wait.
pub(super) struct Probe {
    forwards: Vec<Forward>,
    rest: Vec<Rest>,
}

impl Probe {
    /// `rest`: the reads the CPU would have done at once; `written`: what
    /// flights may write.
    pub(super) fn new(forwards: Vec<Forward>, rest: &[Early], written: &[Range]) -> Probe {
        const MOST: usize = 8 << 20;
        taken(&forwards);
        let mut seen = std::collections::HashSet::new();
        let (mut held, mut bytes) = (Vec::new(), 0);
        for &Early { kind, at, len, behind } in rest {
            if len == 0 || !seen.insert((kind as usize, at, len, behind)) {
                continue;
            }
            if bytes + len > MOST || kind == Kind::Refresh && len > ONE {
                REST_BYTES[1].fetch_add(len as u64, Ordering::Relaxed);
                continue;
            }
            let mut read = vec![0; len];
            read_there(at as *const u8, &mut read);
            bytes += len;
            let declared = written.iter().copied().filter(|&w| overlap(w, (at, at + len))).collect();
            held.push(Rest { kind, at, read, behind, declared });
        }
        REST_BYTES[0].fetch_add(bytes as u64, Ordering::Relaxed);
        Probe { forwards, rest: held }
    }

    /// After the wait, before the first step.
    pub(super) fn waited(&self) {
        let mut now = Vec::new();
        for Rest { kind, at, read, declared, .. } in &self.rest {
            now.resize(read.len(), 0);
            read_there(*at as *const u8, &mut now[..read.len()]);
            let counts = &REST[*kind as usize];
            counts[0].fetch_add(1, Ordering::Relaxed);
            if now[..read.len()] != read[..] {
                counts[1].fetch_add(1, Ordering::Relaxed);
                let explains = |i: usize| declared.iter().any(|&w| overlap(w, (at + i, at + i + 1)));
                if (0..read.len()).any(|i| now[i] != read[i] && !explains(i)) {
                    counts[2].fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    /// The fills are done, and `sends` taken: each fill with what it would
    /// have taken. What else would have been read is kept for the landing.
    pub(super) fn filled(self, sends: &[Range]) -> Later {
        let told: Vec<Range> = sends.iter().copied().chain(pending().sends.iter().copied()).collect();
        for f in &self.forwards {
            // SAFETY: upload memory of a list of the submission.
            let read = unsafe { std::slice::from_raw_parts(f.dst as *const u8, f.len) };
            let same = f.bytes() == read;
            let own = matches!(f.from, Source::Own(_));
            if own {
                COUNTS[C::ReadOwn as usize].fetch_add(1, Ordering::Relaxed);
            } else {
                COUNTS[C::Read as usize].fetch_add(1, Ordering::Relaxed);
                COUNTS[C::ReadDiffered as usize].fetch_add(u64::from(!same), Ordering::Relaxed);
                let sent = told.iter().any(|&s| overlap(s, (f.src, f.src + f.len)));
                COUNTS[C::MeanwhileMost as usize].fetch_add(u64::from(sent), Ordering::Relaxed);
            }
            let mut places = PLACES.lock().unwrap_or_else(|e| e.into_inner());
            let place = places.get_or_insert_with(Default::default).entry((f.src, f.len, own)).or_default();
            place[0] += 1;
            place[1] += u64::from(!same);
        }
        let kept = self.rest.into_iter().filter(|r| !r.behind && r.kind != Kind::Refresh);
        Later { shadow: true, reads: kept.map(|r| (r.kind, r.at, r.read)).collect() }
    }
}

/// Shadow: whether a refresh of a host copy (`reference`: its bytes of
/// `[from, to)`, or none if they cannot be asked for) would send title bytes
/// under `f`, an answer that title memory does not hold: it would be undone.
pub(super) fn would_undo(f: &Forward, from: usize, to: usize, reference: &[u8]) -> bool {
    let mut now = vec![0; f.len];
    if !matches!(f.from, Source::Air(_)) || reference.len() != to - from || !read_into(f.src as *const u8, &mut now) || now == f.bytes() {
        return false;
    }
    now.get(from - f.src..to - f.src).is_some_and(|now| now != reference)
}

/// What a submission that did not wait copied on the CPU or expanded, as it
/// was right before it read it (in shadow: all that it would have read at
/// once), until it lands.
pub(super) struct Later {
    shadow: bool,
    reads: Vec<(Kind, usize, Vec<u8>)>,
}

/// What the submission being prepared is about to read is kept.
pub(super) fn reads(kept: &mut Vec<(Kind, usize, Vec<u8>)>, kind: Kind, at: usize, len: usize) {
    let mut read = vec![0; len];
    if len != 0 && read_into(at as *const u8, &mut read) {
        kept.push((kind, at, read));
    }
}

impl Later {
    pub(super) fn of(reads: Vec<(Kind, usize, Vec<u8>)>) -> Later {
        Later { shadow: false, reads }
    }

    /// The submission landed: what of it was written since.
    pub(super) fn landed(&self) {
        let mut now = Vec::new();
        for (kind, at, read) in &self.reads {
            now.resize(read.len(), 0);
            let differs = read_into(*at as *const u8, &mut now[..read.len()]) && now[..read.len()] != read[..];
            let pages = match kind {
                Kind::Texture => {
                    TEXTURES[0].fetch_add(1, Ordering::Relaxed);
                    TEXTURES[1].fetch_add(u64::from(differs), Ordering::Relaxed);
                    continue;
                }
                Kind::Copy | Kind::Host if self.shadow => &WOULD_HOLD,
                Kind::Copy | Kind::Host => &LATE_SOURCES,
                _ => &WOULD_LEARN,
            };
            if !differs {
                continue;
            }
            let mut pages = pages.lock().unwrap_or_else(|e| e.into_inner());
            let before = pages.len();
            pages.extend(at / PAGE..(at + read.len()).div_ceil(PAGE));
            if pages.len() > before && !self.shadow {
                tracing::info!(
                    at = format_args!("{at:#x}+{:#x}", read.len()),
                    "read early on the CPU and written since ({NAME}: submissions that read it wait from now on)"
                );
            }
        }
    }
}

/// For the frame-rate line.
pub(super) fn log(frames: f64) {
    if !watching() {
        return;
    }
    let all: Vec<u64> = COUNTS.iter().map(|c| c.swap(0, Ordering::Relaxed)).collect();
    let c: Vec<f64> = all.iter().map(|&n| n as f64 / frames).collect();
    let reasons: Vec<String> = Why::ALL
        .iter()
        .filter_map(|&(why, name)| {
            let n = REASONS[why as usize].swap(0, Ordering::Relaxed) as f64 / frames;
            (n > 0.0).then(|| format!("{name} {n:.2}"))
        })
        .collect();
    let shadow = mode() == Mode::Shadow;
    let landed = if shadow { "not seen in shadow".to_string() } else { format!("{:.2}", c[C::Landed as usize]) };
    tracing::info!(
        "fills answered from copies in the air ({NAME}, {:?}), per frame: {:.2} submissions with a fill on a learned page, {:.2} of \
         them answered whole{} ({:.2} fills; landed meanwhile: {landed}); refused: {}. In all since the last line: {} fills told by a \
         copy ahead of the newest, {} copies compared at their landing, {} differed ({} of them taken), {} answers {}",
        mode(),
        c[C::Looked as usize],
        c[C::Answered as usize],
        if shadow { " (an upper bound: fewer flights are in the air than with it on)" } else { "" },
        c[C::Fills as usize],
        if reasons.is_empty() { "none".to_string() } else { reasons.join(", ") },
        all[C::Older as usize],
        all[C::Compared as usize],
        all[C::Differed as usize],
        all[C::UsedDiffered as usize],
        all[C::Meanwhile as usize],
        if shadow { "that would be undone before sending, as the copies refreshed told" } else { "undone before sending, the flights waited for" },
    );
    if !shadow {
        return;
    }
    let rest: Vec<String> = REST
        .iter()
        .zip(Kind::ALL)
        .map(|(r, name)| {
            let [seen, differed, not] = [0, 1, 2].map(|i| r[i].swap(0, Ordering::Relaxed));
            format!("{name} {seen}/{differed}/{not}")
        })
        .collect();
    tracing::info!(
        "{NAME}=shadow since the last line: {} fills out of a flight read after the wait, {} not what they would have taken ({} more out \
         of their own submission, equal by construction: no proof); {} answers with title bytes sent under them in their own submission, \
         the landings' echo among them; {} submissions not asked about a host copy; the rest of those submissions, read at the decision \
         and after the wait (compared/differing/in bytes no flight declared): {}; {} KB of it, {} KB not looked at (they prove nothing); \
         at their landings {} textures compared, {} differing; in all {} pages would be learned, {} would hold back submissions that \
         read them",
        all[C::Read as usize],
        all[C::ReadDiffered as usize],
        all[C::ReadOwn as usize],
        all[C::MeanwhileMost as usize],
        all[C::NotAsked as usize],
        rest.join(", "),
        REST_BYTES[0].swap(0, Ordering::Relaxed) / 1024,
        REST_BYTES[1].swap(0, Ordering::Relaxed) / 1024,
        TEXTURES[0].swap(0, Ordering::Relaxed),
        TEXTURES[1].swap(0, Ordering::Relaxed),
        WOULD_LEARN.lock().unwrap_or_else(|e| e.into_inner()).len(),
        WOULD_HOLD.lock().unwrap_or_else(|e| e.into_inner()).len(),
    );
    static SAID: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.is_some_and(|at| at.elapsed().as_secs() < 30) {
        return;
    }
    *said = Some(std::time::Instant::now());
    drop(said);
    let places = PLACES.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    let mut places: Vec<_> = places.into_iter().collect();
    places.sort_unstable_by_key(|(_, n)| std::cmp::Reverse(n[0]));
    for ((at, len, own), [times, differed]) in places.into_iter().take(24) {
        let from = if own { "its own submission" } else { "a flight" };
        tracing::info!("{NAME}=shadow: fill {at:#x}+{len:#x} out of {from}: {times} times, {differed} differed from what it read");
    }
}

#[cfg(test)]
mod tests;
