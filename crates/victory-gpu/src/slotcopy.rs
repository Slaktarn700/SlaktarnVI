//! Descriptor slots whose buffer view shows another host copy than the one
//! its range is found in now.
//!
//! A slot is made from a record and stays until the record changes. The
//! window of title memory outside buffers that a view is found in does not
//! stay: a root view's window made later may be the view's own by name, begin
//! nearer or reach further, and a buffer may be made over the memory. The pass
//! over the heap and the draws that read the title's own slots then brought
//! the copy they found up to date, and the slot showed the other one, which
//! only got what something else asked for in it; what shaders wrote through
//! it was looked for in the wrong copy.
//!
//! `VICTORY_SLOT_COPY=1` (off by default; A/B-able in one run with
//! `VICTORY_AB=<s>,VICTORY_SLOT_COPY`): the copy the slot was made on is
//! brought up to date ([`crate::descriptor::host::HostHeap::slot_copy`]), in
//! title slots and in the slots of a draw's own tables. No slot is made again
//! for it: the window found now may hold only the bytes its root view asked
//! for, and lists under way read the slot. But for one whose copy is dead (its
//! buffer released, let go, or title memory in place that is something else
//! now), in which nothing can be brought up to date: that one goes over to the
//! copy found after all sent before has run
//! ([`crate::descriptor::host::HostHeap::slot_copy_now`]).
//!
//! Diagnostics with `VICTORY_SLOT_LOOKS=1` (off by default: it costs lookups
//! and compares of bytes, so frame times are not to be compared with it):
//! which slots show another copy and whether the bytes are old.

/// Whether a slot's own copy is brought up to date.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.get() {
        return on;
    }
    // (Asked for each table entry of each draw: the A/B's names are looked
    // through once.)
    #[cfg(feature = "diagnostics")]
    {
        static BIT: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
        if let Some(bit) = BIT.get_or_init(|| crate::ab::bit("VICTORY_SLOT_COPY")) {
            return crate::ab::on(*bit);
        }
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_SLOT_COPY"))
}

/// Whether the pass looks at what slots show (`VICTORY_SLOT_LOOKS=1`).
#[cfg(feature = "diagnostics")]
pub(crate) fn looks() -> bool {
    #[cfg(test)]
    if FORCED.get().is_some() {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_SLOT_LOOKS"))
}

#[cfg(test)]
thread_local! {
    /// The switch as a test has it on its own thread.
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(feature = "diagnostics")]
mod counts {
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};

    use crate::descriptor::View;
    use crate::descriptor::host::{HostHeap, Shows};
    use crate::shadow::Shadow;

    /// What a look at the bytes a slot shows says.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Verdict {
        /// Not looked at, or not to be told.
        Unknown,
        /// They are title memory's: harmless now.
        Same,
        /// They are not, but the title wrote them lately, or it is the first
        /// look: a refresh may be on its way.
        Changing,
        /// They are not, and they did not change in [`SETTLED`] frames, though
        /// title memory was another all the time (it changed again since):
        /// stale, but for memory the title writes the same bytes to by turns.
        Behind,
        /// The same, and title memory did not change either: stale.
        Stale,
        /// The copy is dead: nothing brings it up to date, and its bytes are
        /// what they were.
        Dead,
        /// Title memory in place: always its bytes.
        InPlace,
    }

    /// Frames after which a look says that no refresh comes: the pass looks
    /// at a slot every 16, and a refresh comes in the frame of its ask.
    pub(super) const SETTLED: u64 = 8;

    /// A look's hashes of title memory and of the copy, and whether they are
    /// the same bytes.
    pub(super) type Look = (bool, u64, u64);

    /// `now` after `before`, the last settled look at the same bytes of the
    /// same copy (the frame and the hashes), in frame `frame`: what it says,
    /// and what the next look is told of.
    pub(super) fn judge(before: Option<(u64, u64, u64)>, now: Option<Look>, frame: u64) -> (Verdict, Option<(u64, u64, u64)>) {
        match (now, before) {
            (None, _) => (Verdict::Unknown, None),
            (Some((true, ..)), _) => (Verdict::Same, None),
            (Some((_, title, held)), Some((since, t, h))) if h == held => {
                let verdict = match frame.saturating_sub(since) >= SETTLED {
                    false => Verdict::Changing,
                    true if t == title => Verdict::Stale,
                    true => Verdict::Behind,
                };
                (verdict, before)
            }
            (Some((_, title, held)), _) => (Verdict::Changing, Some((frame, title, held))),
        }
    }

    /// A slot that shows another copy than the one found.
    struct Seen {
        frame: u64,
        /// The copy it shows (0: none we know), the range, the copy's bytes.
        what: (u64, u64, u64),
        bytes: u64,
        look: Option<(u64, u64, u64)>,
        verdict: Verdict,
        uav: bool,
        /// The slot's own copy was brought up to date.
        own: bool,
    }

    #[derive(Default)]
    struct State {
        slots: HashMap<(usize, u32), Seen>,
        /// Bytes compared in a frame.
        spent: (u64, u64),
    }

    static STATE: Mutex<Option<State>> = Mutex::new(None);

    /// Since the start, of the looks at slots that show another copy than the
    /// one found: those where the slot's own was brought up to date
    /// (`VICTORY_SLOT_COPY=1`), and the other ones (shader views, unordered
    /// ones).
    static LOOKS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

    /// What was found there, where the slot's own copy was not brought up to
    /// date (0) and was (1): same, changing, behind, stale shader views, stale
    /// unordered views, not told, on a dead copy, in place.
    static FOUND: [[AtomicU64; 8]; 2] = [const { [const { AtomicU64::new(0) }; 8] }; 2];

    /// Of a range, the bytes compared: all, or the first and last of them.
    const ENDS: u64 = 8 << 10;
    /// Bytes compared in a frame.
    const MOST: u64 = 2 << 20;
    /// A slot not seen in this many frames shows what is found again.
    const STANDS: u64 = 64;

    /// The pass over the heap looked at title slot `index`, a buffer view,
    /// and brings `refreshed` up to date for it: the copy it shows (`own`) or
    /// the one found.
    /// shortcut: with the slot's own, the one found is looked up here only to
    /// count, as the pass did before; a build without diagnostics does not.
    pub(crate) fn looked(host: &HostHeap, index: u32, view: &View, own: Option<&Arc<Shadow>>, refreshed: &Arc<Shadow>) {
        let other = match own {
            Some(own) => crate::descriptor::host::buffer_copy(view).is_some_and(|found| found.0.id() != own.id()),
            None => host.shows(index, &refreshed.buffer) == Some(false),
        };
        if !other {
            return;
        }
        let uav = crate::draw::view_kind(view) == Some(victory_shader::ResourceType::Uav);
        let shows = host.slot_shows(index, view);
        LOOKS[if own.is_some() { 0 } else { 1 + usize::from(uav) }].fetch_add(1, Relaxed);
        // What is known of it without its bytes.
        let known = match &shows {
            Shows::Copy((copy, ..)) if copy.in_place() => Some(Verdict::InPlace),
            Shows::Dead => Some(Verdict::Dead),
            _ => None,
        };
        let shown = match shows {
            Shows::Copy(shown) if known.is_none() => Some(shown),
            _ => None,
        };
        let frame = crate::frame::current();
        let what = shown.as_ref().map_or((0, 0, 0), |(copy, at, len)| (copy.id(), *at, *len));
        let bytes = shown.as_ref().map_or(0, |(copy, ..)| copy.span().1);
        let key = (std::ptr::from_ref(host) as usize, index);
        let (before, paid) = {
            let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
            let state = state.get_or_insert_with(State::default);
            if state.spent.0 != frame {
                state.spent = (frame, 0);
            }
            let cost = what.2.min(2 * ENDS);
            let paid = cost > 0 && state.spent.1 + cost <= MOST;
            state.spent.1 += if paid { cost } else { 0 };
            (state.slots.get(&key).filter(|s| s.what == what).map(|s| (s.look, s.verdict)), paid)
        };
        let now = shown.as_ref().filter(|_| paid).and_then(|(copy, at, len)| compare(copy, *at, *len));
        // (Not looked at now: what was known stays for the next look.)
        let (verdict, look) = if let Some(known) = known {
            (known, None)
        } else if paid {
            judge(before.and_then(|b| b.0), now, frame)
        } else {
            (Verdict::Unknown, before.and_then(|b| b.0))
        };
        let n = match verdict {
            Verdict::Same => 0,
            Verdict::Changing => 1,
            Verdict::Behind => 2,
            Verdict::Stale => 3 + usize::from(uav),
            Verdict::Unknown => 5,
            Verdict::Dead => 6,
            Verdict::InPlace => 7,
        };
        FOUND[usize::from(own.is_some())][n].fetch_add(1, Relaxed);
        if matches!(verdict, Verdict::Stale | Verdict::Dead) && before.is_none_or(|b| b.1 != verdict) {
            static SAID: AtomicU64 = AtomicU64::new(0);
            let said = SAID.fetch_add(1, Relaxed) + 1;
            if said <= 32 || said.is_power_of_two() {
                let of = |copy: &Shadow| format!("{:#x}+{:#x}", copy.span().0, copy.span().1);
                tracing::warn!(
                    said,
                    slot = index,
                    address = format_args!("{:#x}", what.1),
                    bytes = what.2,
                    unordered = uav,
                    dead = verdict == Verdict::Dead,
                    own = own.is_some(),
                    shows = shown.as_ref().map(|s| of(&s.0)),
                    found = crate::descriptor::host::buffer_copy(view).map(|f| of(&f.0)),
                    "a slot shows a host copy with old bytes, or a dead one: {}",
                    format!("{view:?}").chars().take(200).collect::<String>()
                );
            }
        }
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        // (And what was found of it.)
        let verdict = if paid || known.is_some() { verdict } else { before.map_or(verdict, |b| b.1) };
        let seen = Seen { frame, what, bytes, look, verdict, uav, own: own.is_some() };
        state.get_or_insert_with(State::default).slots.insert(key, seen);
    }

    fn compare(copy: &Arc<Shadow>, at: u64, len: u64) -> Option<Look> {
        if len <= 2 * ENDS {
            return copy.held_same(at, len as usize);
        }
        let first = copy.held_same(at, ENDS as usize)?;
        let last = copy.held_same(at + len - ENDS, ENDS as usize)?;
        Some((first.0 && last.0, first.1 ^ last.1.rotate_left(1), first.2 ^ last.2.rotate_left(1)))
    }

    /// For the memory line.
    pub(crate) fn line() -> String {
        if !super::looks() {
            return format!(
                "slots that show another host copy: not looked at (VICTORY_SLOT_LOOKS=1); {} made again off a dead copy",
                crate::descriptor::host::DEAD_REMADE.load(Relaxed)
            );
        }
        let frame = crate::frame::current();
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let state = state.get_or_insert_with(State::default);
        state.slots.retain(|_, s| frame.saturating_sub(s.frame) <= STANDS);
        let of = |f: &dyn Fn(&Seen) -> bool| state.slots.values().filter(|s| f(s)).count();
        let copies: HashSet<(u64, u64)> = state.slots.values().filter(|s| s.what.0 != 0).map(|s| (s.what.0, s.bytes)).collect();
        // What the slots' own copies cost: the span refreshed of each reaches
        // from its first view to its last.
        let mut spans: HashMap<u64, (u64, u64, u64)> = HashMap::new();
        for s in state.slots.values().filter(|s| s.own && s.what.0 != 0) {
            let (id, at, len) = s.what;
            let span = spans.entry(id).or_insert((at, at + len, 0));
            *span = (span.0.min(at), span.1.max(at + len), span.2 + len);
        }
        let looks = LOOKS.each_ref().map(|n| n.load(Relaxed));
        let found = FOUND.each_ref().map(|all| all.each_ref().map(|n| n.load(Relaxed)));
        let told = |f: &[u64; 8]| {
            format!(
                "the bytes were the same in {}, changing in {}, behind in {}, old in {} shader views and {} unordered ones, \
                 not compared in {}, on a dead copy in {}, in place in {}",
                f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7]
            )
        };
        format!(
            "slots that show another host copy than the one found: now {} ({} unordered), {} of them with old bytes, {} on a dead copy, \
             showing {} copies ({} MB); brought up to date for them: {} copies, spans of {} KB (their views {} KB); looks since the \
             start: {} with the slot's own brought up to date (VICTORY_SLOT_COPY=1), {} shader views and {} unordered ones without; \
             without, {}; with, {}; {} slots made again off a dead copy",
            state.slots.len(),
            of(&|s| s.uav),
            of(&|s| matches!(s.verdict, Verdict::Behind | Verdict::Stale)),
            of(&|s| s.verdict == Verdict::Dead),
            copies.len(),
            copies.iter().map(|c| c.1).sum::<u64>() >> 20,
            spans.len(),
            spans.values().map(|s| s.1 - s.0).sum::<u64>() >> 10,
            spans.values().map(|s| s.2).sum::<u64>() >> 10,
            looks[0],
            looks[1],
            looks[2],
            told(&found[0]),
            told(&found[1]),
            crate::descriptor::host::DEAD_REMADE.load(Relaxed),
        )
    }

    /// The verdict of the last look at `slot` (tests).
    #[cfg(test)]
    pub(super) fn verdict(host: &HostHeap, index: u32) -> Option<Verdict> {
        let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.as_ref()?.slots.get(&(std::ptr::from_ref(host) as usize, index)).map(|s| s.verdict)
    }
}

#[cfg(feature = "diagnostics")]
pub(crate) use counts::{line, looked};

#[cfg(test)]
mod tests;
