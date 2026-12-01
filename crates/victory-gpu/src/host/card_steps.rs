//! Steps of a submission that read title memory flights in the air may
//! still write, done on the card in the flights' order instead of on the
//! CPU after a wait for them (`VICTORY_CARD_STEPS`, see [`stage`]).

use std::borrow::Cow;
use std::sync::Arc;

use super::*;
use crate::shadow::Shadow;

/// The stage (`VICTORY_CARD_STEPS`; off by default): `1` constant buffers
/// of descriptor tables (`Step::Fill` with a slot of its own), `2` the
/// title's buffer copies (`Step::Copy`) too, with the steps of the same
/// submission that depend on them. Only with the relay's second stage
/// (`relay_exact`).
///
/// Why: eleven dispatches a frame (the skinning passes, in two early
/// submissions) write through a view of the title's whole 174 MB heap, at
/// places they read out of job records in buffers: no bound of what they
/// write is known before they ran (frame capture replay2: 17af15c4015cb4b6,
/// 55679a0547649d0b, 89d08e561897d4e5, fdd56d97a806bcca and three more,
/// all through one view at offset 5920 of the title's bindless table). The
/// title's ring of constants lies in the same heap. One constant buffer of
/// 480 bytes and one copy of 20 KiB a frame, at a new place of the ring
/// each time, waited for these passes to land: 25-30 ms of a 105 ms frame,
/// the submitting thread standing (run record-1; with `VICTORY_FILL_TITLE=1`
/// in run relaycopy-1 the copy alone took over the wait).
///
/// What is done: a list of ours goes to the card in front of the
/// submission's lists, in the same call. It copies the bytes read from the
/// host copy that the flights write into a buffer of ours, and from there
/// to the destination's host copy (a copy), or the fill's descriptor slot
/// is pointed at that buffer (a fill; the slot is the fill's alone, the
/// root signatures say such descriptors are volatile, and the list that
/// names it has not gone to the card).
///
/// Why that is the value the CPU would have read after the wait. After the
/// wait title memory holds, for every byte read, what the title wrote, or
/// what the last of the flights that wrote it wrote (the landings put it
/// there, in order). The host copy on the card holds the same when our list
/// runs: every flight that may write one of these bytes writes this same
/// host copy ([`holder`]: a write through another host copy, a read-back
/// or a value written behind a flight there, and the old wait is taken),
/// they are all ahead of our list on the queue, and the title's own bytes
/// are brought up to date by a refresh step of our list, which is prepared
/// like any other list's (also under flights' declared writes:
/// `stale_under_flights`, which settles if it cannot). Nothing of this
/// submission writes these bytes earlier than our list: the steps are done
/// in front of all its lists in either case, and among themselves in the
/// order they stand in wherever one depends on another: [`plan`] takes
/// every copy and fill of the submission that writes what a taken one
/// reads or writes, or reads what a taken one writes. Every draw that
/// reads a buffer view of the heap relies on the same refresh and the same
/// order; what is new is only that a constant buffer and a copy do too.
/// Where a page is not mapped the host copy may hold other bytes than the
/// CPU's copy would have left: refused.
///
/// For a copy's destination our list declares a shader write, exactly the
/// bytes copied, after a refresh of them: from there on it is what any
/// shader's write is. The relay compares, and puts what changed into title
/// memory before the title is told anything of this flight (its
/// bottom-of-pipe writes and fences come after, in order); CPU steps of
/// later submissions that read it find it declared and wait, or are done
/// here. Refused: a step of the submission that cannot be taken (a texture,
/// vertices expanded, a fill of memory of another kind) reads the
/// destination behind the copy, or a refresh brings another host copy of it
/// up to date ([`plan`], [`elsewhere`]); so is a step left to the CPU that
/// reads what a copy at its place left to its landing puts ahead of it, or
/// what a taken copy or a copy at its place out of such bytes does
/// ([`READ_EARLY`]), and a copy at its place that takes on the CPU a source
/// flights write ([`TAKEN_EARLY`]), as both waited before. While such a copy is in the air a
/// submission that refreshes another host copy of its destination, or
/// reads it in a step that is not checked otherwise, waits for it
/// ([`copied_read`]); with the copy done on the CPU it was there at once.
///
/// What stage 2 does not see: code of ours that reads title memory away
/// from a submission's steps (the pass over textures picked by index, while
/// a list is recorded). With the CPU's copy such a read of the destination
/// found the bytes at once; now it finds them when the flight has landed.
/// The landing tells the guards (`crate::watch::landing`), so a texture
/// made from older bytes is made again. This is why stage 2 is its own.
pub(super) fn stage() -> u32 {
    static STAGE: OnceLock<u32> = OnceLock::new();
    *STAGE.get_or_init(|| match std::env::var("VICTORY_CARD_STEPS").ok().as_deref() {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    })
}

/// Whether a copy at its place in a list ([`place`]) is only in the way of
/// what is done on the card in front of the lists if that stands behind it in
/// them (`VICTORY_PLACED_ORDER=1`; off: wherever it stands), and a
/// submission where it does is cut behind the copy's list ([`cut_for`]). Off:
/// the case did not come up once in runs submit-1 to submit-3, so it has only
/// its tests behind it.
///
/// The fills of constant buffers read the title's ring (7,500 a frame in the
/// opening), and one copy of a few hundred bytes a frame writes into it at its
/// place in a list. The whole submission was refused for it, and stood 40 to
/// 60 ms until the flights had landed (run n19).
fn placed_order() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_PLACED_ORDER") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_PLACED_ORDER"))
}

/// Why [`plan`] refuses for [`place`].
const BEHIND_PLACED: &str = "a copy at its place in a list writes what it reads, or reads or writes what it writes";

/// Why [`plan`] refuses for a copy at its place left to its landing.
const TAKEN_EARLY: &str = "a copy at its place takes on the CPU a source flights write";
const READ_EARLY: &str = "a step on the CPU reads what a copy ahead of it puts in title memory only at its landing";

/// The bytes of our buffer between reading and writing: what one submission
/// may do this way (each place read once, however many fills take it).
const BETWEEN: u64 = 4 << 20;

/// The most steps of a submission done this way.
const MOST: usize = 12288;

/// How a fill's bytes get where its list reads them, if the card brings
/// them.
#[derive(Clone)]
pub(super) enum FillTo {
    /// A descriptor slot that shows the fill's memory, and nothing else does
    /// (title heap, slot): it is made to show our buffer instead.
    Slot(usize, u32),
    /// A buffer the card can write, filled from its beginning.
    Buffer(ID3D12Resource),
}

/// Title memory something in the air writes: the host copy it goes through
/// (`None`: none, the bytes reach title memory when the flight lands), from,
/// to, and whether it is the destination of a copy done here.
pub(super) struct Writer {
    shadow: Option<Arc<Shadow>>,
    from: usize,
    to: usize,
    copy: bool,
}

/// What `items` of the line write.
pub(super) fn writers(items: &[Late]) -> Vec<Writer> {
    let mut out = Vec::new();
    for item in items {
        match item {
            Late::Run(flight) => {
                for (shadow, ranges) in &flight.back {
                    out.extend(ranges.iter().map(|&(from, to)| Writer {
                        shadow: Some(shadow.clone()),
                        from,
                        to,
                        copy: false,
                    }));
                }
                for &i in &flight.order {
                    for &(_, at, [row, rows, pitch]) in &flight.lists[i].host().deferred().backs {
                        out.push(Writer {
                            shadow: None,
                            from: at,
                            to: at + rows.saturating_sub(1) * pitch + row,
                            copy: false,
                        });
                    }
                }
                out.extend(flight.texture_back_ranges.iter().map(|&(from, to)| Writer {
                    shadow: None,
                    from,
                    to,
                    copy: false,
                }));
                out.extend(flight.own.iter().flat_map(Taken::copied));
            }
            Late::Write(at, _, bytes) => out.push(Writer {
                shadow: None,
                from: *at,
                to: *at + *bytes,
                copy: false,
            }),
            Late::Signal(..) => {}
        }
    }
    out
}

/// The destinations of copies done here that have not landed.
pub(super) fn copies(line: &Line) -> Vec<Writer> {
    if stage() < 2 {
        return Vec::new();
    }
    let flying = line.line.iter().filter_map(|l| match l {
        Late::Run(flight) => flight.own.as_ref(),
        _ => None,
    });
    let landing = line.landing.iter().filter(|w| w.copy).map(|w| Writer {
        shadow: w.shadow.clone(),
        ..*w
    });
    flying.flat_map(Taken::copied).chain(landing).collect()
}

/// Whether `runs` refresh another host copy of a destination in `copies`,
/// or read it in a step that flights are not waited for otherwise
/// (`Step::Host`): that reads title memory, where the copy is not yet.
pub(super) fn copied_read(copies: &[Writer], runs: &[&HostList]) -> bool {
    if copies.is_empty() {
        return false;
    }
    runs.iter().any(|list| {
        list.deferred().copies.iter().any(|step| match step {
            Step::Refresh(shadow, at, len) => copies
                .iter()
                .any(|w| w.from < *at + *len && *at < w.to && w.shadow.as_ref().is_none_or(|s| !Arc::ptr_eq(s, shadow))),
            Step::Host(_, (from, to)) => copies.iter().any(|w| w.from < *to && *from < w.to),
            _ => false,
        })
    })
}

/// What a step of a submission does to title memory, as the plan sees it.
/// `asked`: flights in the air stop it from being done on the CPU now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
    Copy { dst: usize, src: usize, len: usize, asked: bool },
    /// `to`: its memory can be given the bytes on the card.
    Fill { src: usize, len: usize, asked: bool, to: bool },
    /// A fill that takes bytes held ([`known`]): it reads and writes nothing.
    Known,
    /// Another read on the CPU (a texture, vertices expanded).
    Read { from: usize, to: usize, asked: bool },
    /// A refresh of a host copy (named by its address).
    Refresh { shadow: usize, from: usize, to: usize },
    /// A copy that its list does on the card ([`place`]): `waits`, what it
    /// waits for flights in the air for without card steps
    /// ([`place::Placed::waits`]); `takes`, whether it takes its source on
    /// the CPU at submission.
    Placed { dst: usize, src: usize, len: usize, waits: place::Waits, takes: bool },
    /// Anything, anywhere.
    Run,
}

fn meet(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// The bytes `d` reads and writes as a copy or a fill (empty ranges for
/// what it does not).
fn reads_writes(d: &Does) -> Option<((usize, usize), (usize, usize))> {
    match *d {
        Does::Copy { dst, src, len, .. } => Some(((src, src + len), (dst, dst + len))),
        Does::Fill { src, len, .. } => Some(((src, src + len), (0, 0))),
        _ => None,
    }
}

fn touched(ranges: &[(usize, usize)], r: (usize, usize)) -> bool {
    touches(ranges, r.0, r.1)
}

/// The steps of `does` (by place) to be done on the card, in order, each
/// with its level; or why not. All that are asked for, and every copy and
/// fill that is in the way of one that is done there: it writes what that
/// one reads or writes, or reads what it writes, whichever comes first. So
/// what is left on the CPU writes none of their bytes, and reads of them
/// only what a taken copy has not been told to write yet: bytes a step
/// ahead of it reads, in title memory as it is.
///
/// `behind`: for [`BEHIND_PLACED`], the copy at its place and the first step
/// behind it that is in its way.
///
/// Steps of a level are done together, every read before every write; a
/// step that writes what an earlier one reads or writes, or reads what it
/// writes, is of a higher level. Our list does them level by level.
fn plan(does: &[Does], stage: u32, by_order: bool, behind: &mut Option<(usize, usize)>) -> Result<Vec<(usize, u32)>, &'static str> {
    let takes = |d: &Does| match *d {
        Does::Copy { .. } if stage < 2 => Err("a buffer copy (VICTORY_CARD_STEPS=2 does it on the card)"),
        Does::Fill { to: false, .. } => Err("a fill of memory the card cannot be given the bytes of"),
        _ => Ok(()),
    };
    let mut taken = vec![false; does.len()];
    let (mut read, mut written) = (Vec::new(), Vec::new());
    let mut more = Vec::new();
    for (i, d) in does.iter().enumerate() {
        match *d {
            Does::Run => return Err("a step of ours runs"),
            Does::Read { asked: true, .. } => return Err("a texture reads it"),
            Does::Copy { asked: true, .. } | Does::Fill { asked: true, .. } => more.push(i),
            _ => {}
        }
    }
    while !more.is_empty() {
        // (Joined once for the round: one by one the 2,800 fills of a frame
        // sorted the ranges each time, 16 ms of the submitting thread.)
        let (mut reads, mut writes) = (Vec::new(), Vec::new());
        for i in std::mem::take(&mut more) {
            takes(&does[i])?;
            taken[i] = true;
            if let Some((r, w)) = reads_writes(&does[i]) {
                if w.0 < w.1 && meet(r, w) {
                    return Err("a copy onto itself");
                }
                reads.push(r);
                writes.push(w);
            }
        }
        join_ranges(&mut read, reads);
        if writes.iter().any(|w| w.0 < w.1) {
            join_ranges(&mut written, writes);
        }
        if taken.iter().filter(|t| **t).count() > MOST {
            return Err("too many steps depend on it");
        }
        for (i, d) in does.iter().enumerate() {
            // A fill that cannot be taken is looked at below.
            if taken[i] || matches!(d, Does::Fill { to: false, .. }) {
                continue;
            }
            if let Some((r, w)) = reads_writes(d)
                && (touched(&written, r) || touched(&written, w) || touched(&read, w))
            {
                more.push(i);
            }
        }
    }
    // A copy at its place in a list comes after what is done in front of all
    // of them: as it should after the steps ahead of it, but not after those
    // behind it that read or write its bytes.
    for (p, d) in does.iter().enumerate() {
        if let Does::Placed { dst, src, len, .. } = *d
            && (touched(&read, (dst, dst + len)) || touched(&written, (dst, dst + len)) || touched(&written, (src, src + len)))
        {
            let (to, from) = ((dst, dst + len), (src, src + len));
            let in_the_way = |i: usize| {
                reads_writes(&does[i]).is_some_and(|(r, w)| meet(r, to) || w.0 < w.1 && (meet(w, to) || meet(w, from)))
            };
            let found = (p + 1..does.len()).find(|&i| taken[i] && in_the_way(i));
            *behind = found.map(|i| (p, i));
            if !by_order || found.is_some() {
                return Err(BEHIND_PLACED);
            }
        }
    }
    let order: Vec<usize> = (0..does.len()).filter(|&i| taken[i]).collect();
    // What stays on the CPU and reads what an earlier taken copy writes
    // would read it too early.
    let mut behind: Vec<(usize, usize)> = Vec::new();
    for (i, d) in does.iter().enumerate() {
        if taken[i] {
            if let Some((_, w)) = reads_writes(d)
                && w.0 < w.1
            {
                join_ranges(&mut behind, [w]);
            }
            continue;
        }
        match *d {
            Does::Read { from, to, .. } if touched(&behind, (from, to)) => {
                return Err("a texture or expanded vertices read what it writes");
            }
            Does::Fill { src, len, .. } if touched(&behind, (src, src + len)) => {
                return Err("a fill of memory the card cannot be given the bytes of reads what it writes");
            }
            _ => {}
        }
    }
    // A copy at its place that flights in the air write the source or the
    // destination of is left to its landing (`Host::run_deferred`): title
    // memory takes its bytes only when the submission lands, and one that
    // takes its source on the CPU would take it before they wrote it.
    // Without card steps the submission waits for them in either case
    // ([`place::Placed::waits`], [`place::read_by`]), and the copy is then
    // done in title memory at its place. Sent now, what stays on the CPU
    // behind such a copy and reads its destination would read the bytes from
    // before it, where on the console the copy has put its own. Nor can it
    // be taken onto the card: what is taken is done in front of all lists,
    // ahead of the copy ([`BEHIND_PLACED`]).
    //
    // So are the bytes a taken copy writes: only the card does it, and title
    // memory has them at the landing. A copy at its place behind either that
    // copies out of them is done in title memory at submission all the same,
    // with what was there before: it reads them too early where it takes its
    // source on the CPU (the card copies that), and its own destination is
    // right in title memory only at the landing where it copies on the card.
    // Without card steps the first waited, and the chain waits too
    // ([`place::read_by`]).
    //
    // (Also with nothing for the card, if fills take bytes held: the
    // submission does not wait then either.)
    if !order.is_empty() || does.iter().any(|d| matches!(d, Does::Known)) {
        let mut landing: Vec<(usize, usize)> = Vec::new();
        for (i, d) in does.iter().enumerate() {
            let read = match *d {
                Does::Placed { waits: place::Waits::Yes, .. } => return Err(TAKEN_EARLY),
                _ if taken[i] || landing.is_empty() => None,
                Does::Copy { src, len, .. } | Does::Fill { src, len, .. } => Some((src, src + len)),
                Does::Read { from, to, .. } => Some((from, to)),
                Does::Placed { src, len, takes: true, .. } => Some((src, src + len)),
                _ => None,
            };
            if read.is_some_and(|r| touched(&landing, r)) {
                return Err(READ_EARLY);
            }
            let puts = match *d {
                Does::Placed { dst, src, len, waits, .. }
                    if waits == place::Waits::ForReaders || touched(&landing, (src, src + len)) =>
                {
                    Some((dst, dst + len))
                }
                Does::Copy { dst, len, .. } if taken[i] => Some((dst, dst + len)),
                _ => None,
            };
            if let Some(w) = puts {
                join_ranges(&mut landing, [w]);
            }
        }
    }
    let mut out: Vec<(usize, u32)> = Vec::with_capacity(order.len());
    // The copies among them, which alone put others behind them or have to
    // stand behind others.
    let mut copies: Vec<usize> = Vec::new();
    for &i in &order {
        let Some((r, w)) = reads_writes(&does[i]) else {
            continue;
        };
        let writes = w.0 < w.1;
        let mut level = 0;
        // Behind what writes what this reads or writes, and, if this
        // writes, behind what reads it.
        let ahead: Box<dyn Iterator<Item = usize>> =
            if writes { Box::new(0..out.len()) } else { Box::new(copies.iter().copied()) };
        for k in ahead {
            let (j, at): (usize, u32) = out[k];
            let Some((jr, jw)) = reads_writes(&does[j]) else {
                continue;
            };
            if at >= level && (meet(jw, r) || meet(jw, w) || meet(jr, w)) {
                level = at + 1;
            }
        }
        if writes {
            copies.push(out.len());
        }
        out.push((i, level));
    }
    Ok(out)
}

/// Whether a refresh of `does` brings a host copy other than `shadow` up to
/// date in `[from, to)`.
fn elsewhere(does: &[Does], shadow: usize, from: usize, to: usize) -> bool {
    does.iter().any(|d| match *d {
        Does::Refresh { shadow: s, from: a, to: b } => s != shadow && meet((a, b), (from, to)),
        _ => false,
    })
}

/// The host copy that holds `[from, to)` on the card once what `writers`
/// write is there: the one they all write it through, or without any the
/// one shaders would be given.
fn holder(writers: &[Writer], from: usize, to: usize) -> Result<Arc<Shadow>, &'static str> {
    let found = || crate::shadow::find(from as u64, (to - from) as u64).ok_or("no host copy of it").map(Some);
    held_by(writers, from, to, found)?.ok_or("no host copy of it")
}

/// [`holder`] of what is there already: none if a host copy may have to be
/// made.
fn holder_now(writers: &[Writer], from: usize, to: usize) -> Result<Option<Arc<Shadow>>, &'static str> {
    held_by(writers, from, to, || Ok(crate::shadow::peek(from as u64, (to - from) as u64)))
}

/// What [`holder`] looks up.
type Holder = Result<Option<Arc<Shadow>>, &'static str>;

fn held_by(writers: &[Writer], from: usize, to: usize, find: impl FnOnce() -> Holder) -> Holder {
    let mut found: Option<&Arc<Shadow>> = None;
    for w in writers.iter().filter(|w| meet((w.from, w.to), (from, to))) {
        match (&w.shadow, found) {
            (None, _) => return Err("a read-back or a value behind a flight is written there"),
            (Some(s), Some(f)) if !Arc::ptr_eq(s, f) => return Err("flights write it through two host copies"),
            (Some(s), _) => found = Some(s),
        }
    }
    let shadow = match found {
        Some(s) => s.clone(),
        None => match find()? {
            Some(s) => s,
            None => return Ok(None),
        },
    };
    let (start, len) = shadow.span();
    if shadow.in_place() || (from as u64) < start || to as u64 > start + len {
        return Err("no host copy holds all of it");
    }
    Ok(Some(shadow))
}

/// What is done on the card for the steps `chosen` ([`ops`]).
struct Ops {
    ops: Vec<Op>,
    /// The places read (host copy, address, bytes, level): where in the
    /// buffer between their bytes are, up to `end`.
    places: HashMap<(usize, usize, usize, u32), u64>,
    end: u64,
    /// A host copy was not there yet (`hold` gave none): its step is left out.
    not_asked: bool,
}

/// The steps `chosen` of `does`, or why the submission waits after all.
/// `hold`: what holds a range, behind what the writers write.
fn ops(
    does: &[Does],
    steps: &[(usize, usize)],
    chosen: &[(usize, u32)],
    runs: &[&HostList],
    mut writers: Vec<Writer>,
    hold: &dyn Fn(&[Writer], usize, usize) -> Holder,
) -> Result<Ops, &'static str> {
    let mut ops: Vec<Op> = Vec::with_capacity(chosen.len());
    let mut places: HashMap<(usize, usize, usize, u32), u64> = HashMap::default();
    // Some 2,800 fills a frame, of a few hundred places: what holds each
    // is looked for once, as long as no copy is added to the writers.
    let mut held: HashMap<(usize, usize), Arc<Shadow>> = HashMap::default();
    let mut room = HashMap::default();
    let (mut end, mut not_asked) = (0u64, false);
    for &(i, level) in chosen {
        let Some(((src, _), (dst, _))) = reads_writes(&does[i]) else {
            continue;
        };
        let (Does::Copy { len, .. } | Does::Fill { len, .. }) = does[i] else {
            continue;
        };
        if len == 0 {
            return Err("nothing to read");
        }
        let from = match held.get(&(src, len)) {
            Some(from) => from.clone(),
            None => {
                let Some(from) = hold(&writers, src, src + len)? else {
                    not_asked = true;
                    continue;
                };
                held.insert((src, len), from.clone());
                from
            }
        };
        let place = (Arc::as_ptr(&from) as usize, src, len, level);
        let at = match places.get(&place) {
            Some(&at) => at,
            None => {
                if end + len as u64 > BETWEEN {
                    return Err("too much at once");
                }
                if !mapped(src, src + len, &mut room) {
                    return Err("not all of what it reads is mapped");
                }
                let at = end;
                end = (end + len as u64).next_multiple_of(256);
                places.insert(place, at);
                at
            }
        };
        let to = match does[i] {
            Does::Copy { .. } => {
                let Some(to) = hold(&writers, dst, dst + len)? else {
                    // (One made for it is none of those refreshed.)
                    if elsewhere(does, 0, dst, dst + len) {
                        return Err("another host copy of what it writes is read");
                    }
                    not_asked = true;
                    continue;
                };
                if elsewhere(does, Arc::as_ptr(&to) as usize, dst, dst + len) {
                    return Err("another host copy of what it writes is read");
                }
                if !mapped(dst, dst + len, &mut room) {
                    return Err("not all of what it writes is mapped");
                }
                // What the steps behind it read of it is in that host
                // copy, or nowhere.
                writers.push(Writer {
                    shadow: Some(to.clone()),
                    from: dst,
                    to: dst + len,
                    copy: true,
                });
                held.clear();
                To::Copy(to, dst)
            }
            _ => match fill_to(runs, steps[i]) {
                Some(FillTo::Slot(heap, index)) => To::Slot(heap, index),
                Some(FillTo::Buffer(buffer)) => To::Buffer(buffer),
                None => continue,
            },
        };
        ops.push(Op {
            from: (from, src),
            len,
            at,
            level,
            to,
        });
    }
    Ok(Ops { ops, places, end, not_asked })
}

/// What `runs` copy and expand on the CPU, but for the steps `taken`.
pub(super) fn early_bytes(runs: &[&HostList], taken: &dyn Fn((usize, usize)) -> bool) -> usize {
    let of = |list: &&HostList| -> usize {
        let at = std::ptr::from_ref::<HostList>(list) as usize;
        let steps = list.deferred();
        let bytes = steps.copies.iter().enumerate().map(|(i, step)| match *step {
            Step::Copy(_, _, len) if !taken((at, i)) => len,
            Step::Host(_, (from, to)) => to.saturating_sub(from),
            _ => 0,
        });
        bytes.sum()
    };
    runs.iter().map(of).sum()
}

/// Why a submission is refused for [`early_bytes`] ([`known::MOST_EARLY`]).
const TOO_MUCH_EARLY: &str = "more is copied on the CPU early than is looked at again";

/// What the steps of `runs` do, and which step each is (its list by address,
/// its place in it). `written`: what flights may write.
fn does_of(written: &[(usize, usize)], runs: &[&HostList]) -> (Vec<Does>, Vec<(usize, usize)>) {
    let mut does = Vec::new();
    // Which step each is. One list's lock at a time: a submission may
    // name a list twice.
    let mut steps = Vec::new();
    for list in runs {
        for (i, step) in list.deferred().copies.iter().enumerate() {
            does.push(match step {
                &Step::Copy(dst, src, len) => Does::Copy {
                    dst,
                    src,
                    len,
                    asked: copy_blocked(written, dst, src, len).is_some(),
                },
                Step::Fill(_, src, len, to) => Does::Fill {
                    src: *src,
                    len: *len,
                    asked: read_blocked(written, *src, *len),
                    to: to.is_some(),
                },
                Step::Texture(staging) => {
                    let (at, len) = staging.memory();
                    Does::Read {
                        from: at,
                        to: at + len,
                        asked: touches(written, at, at + len),
                    }
                }
                &Step::Host(_, (from, to)) if from < to => Does::Read { from, to, asked: false },
                Step::Refresh(shadow, at, len) => Does::Refresh {
                    shadow: Arc::as_ptr(shadow) as usize,
                    from: *at,
                    to: *at + *len,
                },
                Step::Run(_) => Does::Run,
                Step::Placed(p) => Does::Placed {
                    dst: p.dst,
                    src: p.src,
                    len: p.len,
                    waits: p.waits(written),
                    takes: p.takes_source(),
                },
                Step::GpuWrite(..) | Step::Host(..) => continue,
            });
            steps.push((std::ptr::from_ref::<HostList>(list) as usize, i));
        }
    }
    (does, steps)
}

/// With flights in the air: before which of `runs` the submission is cut so
/// that what reads or writes the bytes of a copy at its place in an earlier
/// list ([`BEHIND_PLACED`]) is done on the card in front of a submission of
/// its own, behind that copy.
pub(super) fn cut_for(runs: &[&HostList]) -> Option<usize> {
    if stage() == 0 || !relay_exact() || !placed_order() || runs.len() < 2 {
        return None;
    }
    // (Most submissions have none.)
    let first = runs.iter().position(|l| l.deferred().copies.iter().any(|s| matches!(s, Step::Placed(_))))?;
    if first + 1 == runs.len() {
        return None;
    }
    let written = line().written.clone();
    blocked_by(&written, runs, false)?;
    let (does, steps) = does_of(&written, runs);
    let mut behind = None;
    if plan(&does, stage(), true, &mut behind) != Err(BEHIND_PLACED) {
        return None;
    }
    let (placed, reader) = behind?;
    let place = |i: usize| runs.iter().position(|l| std::ptr::from_ref::<HostList>(l) as usize == steps[i].0);
    let cut = place(placed)? + 1;
    (place(reader)? >= cut).then_some(cut)
}

/// Whether every page of `[from, to)` can be read (through the kernel:
/// asking Windows walks the page tables, milliseconds in the title's heap).
/// `known`: pages that could be, of the same submission: its fills' places
/// lie eight to a page, and each was read whole to find out.
fn mapped(from: usize, to: usize, known: &mut HashMap<usize, ()>) -> bool {
    const PAGE: usize = 4096;
    (from / PAGE..to.div_ceil(PAGE)).all(|page| {
        known.contains_key(&page) || {
            let there = read_into((page * PAGE).max(from) as *const u8, &mut [0]);
            if there {
                known.insert(page, ());
            }
            there
        }
    })
}

/// A table by addresses and numbers of ours.
type HashMap<K, V> = std::collections::HashMap<K, V, std::hash::BuildHasherDefault<AddressHash>>;

/// Where the bytes of the fill that is `step` (its list by address, its place
/// in it) go.
fn fill_to(runs: &[&HostList], step: (usize, usize)) -> Option<FillTo> {
    let list = runs.iter().find(|l| std::ptr::from_ref::<HostList>(l) as usize == step.0)?;
    match list.deferred().copies.get(step.1)? {
        Step::Fill(_, _, _, to) => to.clone(),
        _ => None,
    }
}

/// A step done on the card.
struct Op {
    from: (Arc<Shadow>, usize),
    len: usize,
    /// Its place in the buffer between.
    at: u64,
    level: u32,
    to: To,
}

enum To {
    /// A host copy, and the title address.
    Copy(Arc<Shadow>, usize),
    /// A descriptor slot (title heap, slot).
    Slot(usize, u32),
    /// A buffer's beginning.
    Buffer(ID3D12Resource),
}

/// Records a level of what [`stage`] describes into `list` (open): `reads`
/// are copied into `between` (source, offset in it, offset in `between`,
/// bytes), then `writes` out of it (destination, offset in it, offset in
/// `between`, bytes). `between` is left readable as constants (and must be
/// so, unless this is the `first` level), the others in the common state,
/// as the submission's lists expect them.
fn record(
    first: bool,
    list: &ID3D12GraphicsCommandList,
    between: &ID3D12Resource,
    reads: &[(&ID3D12Resource, u64, u64, u64)],
    writes: &[(&ID3D12Resource, u64, u64, u64)],
) {
    // Every range is checked against its buffer and the staging buffer before
    // it is recorded: vkd3d-proton does not validate CopyBufferRegion, and on
    // RADV a range past a buffer's end is a write by the card's command
    // processor to an address of no allocation — a GPU page fault and, when the
    // queue reset fails, a whole-GPU reset that takes the desktop with it
    // (2026-11-26: CPC write at 0xfffffffff000 on vkd3d's compute queue).
    let fits = |&&(buffer, offset, at, len): &&(&ID3D12Resource, u64, u64, u64)| {
        // SAFETY: a plain query of a live buffer.
        let width = unsafe { buffer.GetDesc() }.Width;
        let ok = len != 0
            && offset.checked_add(len).is_some_and(|end| end <= width)
            && at.checked_add(len).is_some_and(|end| end <= BETWEEN);
        if !ok {
            static SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if n < 16 || n.is_power_of_two() {
                tracing::warn!(offset, at, len, width, skipped = n + 1, "card step: a copy out of its buffer's range left out");
            }
        }
        ok
    };
    let reads: Vec<_> = reads.iter().filter(fits).copied().collect();
    let writes: Vec<_> = writes.iter().filter(fits).copied().collect();
    let (reads, writes) = (&reads[..], &writes[..]);
    let common = D3D12_RESOURCE_STATE_COMMON;
    let (source, dest) = (D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
    let mut sources: Vec<&ID3D12Resource> = Vec::new();
    let mut dests: Vec<&ID3D12Resource> = Vec::new();
    for (all, list) in [(reads, &mut sources), (writes, &mut dests)] {
        for &(buffer, ..) in all {
            if !list.iter().any(|b| b.as_raw() == buffer.as_raw()) {
                list.push(buffer);
            }
        }
    }
    let both = |b: &ID3D12Resource| dests.iter().any(|d| d.as_raw() == b.as_raw());
    let constants = source | D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER;
    let mut barriers = vec![transition(between, dest, constants)];
    barriers.extend(sources.iter().map(|b| transition(b, source, if both(b) { dest } else { common })));
    let done: Vec<D3D12_RESOURCE_BARRIER> = dests.iter().map(|b| transition(b, dest, common)).collect();
    // SAFETY: an open list; live buffers, and the callers' ranges lie in
    // them. The buffers start in the common state (the list is the first of
    // its call) and are promoted by their first use.
    unsafe {
        if first {
            // What earlier lists' shaders wrote, first.
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                        pResource: std::mem::ManuallyDrop::new(None),
                    }),
                },
            }]);
        } else {
            list.ResourceBarrier(&[transition(between, constants, dest)]);
        }
        for &(buffer, offset, at, len) in reads {
            list.CopyBufferRegion(between, at, buffer, offset, len);
        }
        list.ResourceBarrier(&barriers);
        for &(buffer, offset, at, len) in writes {
            list.CopyBufferRegion(buffer, offset, between, at, len);
        }
        if !done.is_empty() {
            list.ResourceBarrier(&done);
        }
    }
}

/// The list in front of a submission's, and its buffer ([`BETWEEN`] bytes).
struct Own {
    list: HostList,
    between: ID3D12Resource,
    /// What the buffer between held, read back ([`late`]).
    back: Option<ID3D12Resource>,
    /// Title memory where the fills read, before their landing put anything
    /// in ([`late`]); kept with the list for its next use.
    before: Before,
}

/// What title memory held where a submission's fills read, before their
/// landing put anything into it ([`Taken::before_landing`]).
#[derive(Default)]
struct Before {
    bytes: Vec<u8>,
    /// Where each fill's bytes are in `bytes`, fill after fill (`None`: not
    /// readable then).
    at: Vec<Option<usize>>,
    /// Places read already (place, bytes): the fills of one place share
    /// their bytes (some 2,800 fills a frame, of a few hundred places).
    seen: HashMap<(usize, usize), Option<usize>>,
}

impl Before {
    /// Reads title memory at `fills` (place, bytes), in their order.
    fn take(&mut self, fills: impl Iterator<Item = (usize, usize)>) {
        self.bytes.clear();
        self.at.clear();
        self.seen.clear();
        for (src, len) in fills {
            let at = match self.seen.get(&(src, len)) {
                Some(&at) => at,
                None => {
                    let at = self.bytes.len();
                    self.bytes.resize(at + len, 0);
                    let at = if read_into(src as *const u8, &mut self.bytes[at..]) {
                        Some(at)
                    } else {
                        self.bytes.truncate(at);
                        None
                    };
                    self.seen.insert((src, len), at);
                    at
                }
            };
            self.at.push(at);
        }
    }

    /// The bytes of fill `i` (`len` of them), if they were read.
    fn of(&self, i: usize, len: usize) -> Option<&[u8]> {
        let at = (*self.at.get(i)?)?;
        self.bytes.get(at..at + len)
    }
}

// SAFETY: D3D12 objects are free-threaded, and the list is touched by one
// thread at a time (the submitting one until it is sent, then the one that
// lands it, then nobody until it is taken out of `POOL`).
unsafe impl Send for Own {}

/// Those that have landed: closed, their steps dropped.
static POOL: Mutex<Vec<Own>> = Mutex::new(Vec::new());

/// Since the last frame-rate line: fills and copies done on the card, their
/// bytes, and submissions that waited instead, refused by a check.
static DONE: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// What [`Host::card_steps`] took off a submission: the list that does it,
/// for the submission to run first, and the steps the CPU leaves out (their
/// list by address, their place in it).
pub(super) struct Taken {
    own: Own,
    steps: std::collections::HashSet<(usize, usize), std::hash::BuildHasherDefault<AddressHash>>,
    copied: Vec<(Arc<Shadow>, usize, usize)>,
    /// The fills' places, lengths and places in the buffer between
    /// ([`late`]).
    sent: Vec<(usize, usize, u64)>,
    /// The fills of the submission done on the CPU: upload memory, place,
    /// length ([`late`]); without those that take bytes held ([`known`]),
    /// and with the sources its copies at their place take, if there are any
    /// of those.
    cpu: Vec<(usize, usize, usize)>,
    /// Where the fills of `sent` stand in its order: the last of those that
    /// read each place ([`Taken::copied_over`]).
    sent_at: Vec<InOrder>,
    /// Where those of `cpu` stand; one behind a gate after every step (the
    /// gate fills it again when it opens).
    cpu_at: Vec<InOrder>,
}

/// Where a step stands in its submission's order: its list's place among
/// the submission's lists, and its place among that list's steps; compared
/// as a pair, the list first. A list named twice in a submission does its
/// steps twice, once at each place: the bytes its fills leave in its upload
/// memory are those of its last place, where its fills stand; its copies
/// stand at each place apart ([`Prepared`]).
///
/// Why the order is the one the steps are done in on the CPU, where it
/// matters for [`late::Class::Later`]: `Host::run_deferred` does a
/// submission's lists one after another, each list's steps in order, with
/// one batch of fills over all of them; the fills noted in the batch are
/// done before the next copy, copy at its place or step of ours, so a copy
/// that stands after a fill (in its list or in a later one) writes after
/// that fill read, and one that stands ahead of it before. The fills done
/// on the card read at the front of all the submission's lists, from the
/// host copy that the refreshes brought up to date before the first step
/// that writes title memory on the CPU (a refresh is done before a title
/// write); and a copy ahead of such a fill that writes what it reads is
/// taken onto the card too ([`plan`], in order) or refused (a copy at its
/// place, [`BEHIND_PLACED`]). So of the submission's own copies left to the
/// CPU only those that stand after every fill that read a place on the card
/// can write it.
pub(super) type InOrder = (usize, usize);

/// Places the title writes after the submission that reads them was sent.
///
/// Without card steps a submission behind flights waits for them, and all its
/// fills read title memory after that; on the console the card reads a
/// constant buffer when the draw runs. Taken, the submission is sent at once:
/// the fills done on the card take their bytes then, and so do the ones left
/// to the CPU, which no flight writes and are done while it is prepared. The
/// title counts on the later moment: some constant buffers (at the boat five
/// places of 240 bytes to 32 KiB read on the card, and two of 32 and 544
/// bytes read on the CPU, the same ones frame after frame) are written again
/// by its CPU between sending and landing, and the draws get the bytes of
/// before: the skinned characters and the boat throw vertices off, a few times
/// a second, more the longer a cutscene runs and the more the camera moves
/// (`VICTORY_CARD_STEPS=1` and `2`). A check that read back what the card took
/// found every such fill's bytes changed by no write of the relay, and none
/// changed while the card's host copy was behind; with fills on the card
/// learned and those on the CPU not, the stretching stayed.
///
/// So what each fill of a taken submission read (on the card: read back from
/// the buffer between; on the CPU: the upload memory it filled) is compared
/// with title memory when the submission has landed (the title has not been
/// told: what it wrote meanwhile it wrote before the card was to read it).
/// Pages where they differ are learned, and a submission with any fill there
/// waits as without card steps. The first time is drawn with the old bytes;
/// from then on it is exact. At the boat that is about every submission card
/// steps took: 88 ms a frame against 94 without the check, and 95 without card
/// steps (the frame waits on the card; runs at one place, within their
/// spread). `VICTORY_CARD_STEPS_LEARN=0`: not.
///
/// The compare comes after the landing has put into title memory what the
/// flights' shaders wrote (`Host::relay_land`: the copies back of all its
/// flights first, then flight by flight the read-backs, this compare, and
/// what tells the title). So a place that shaders of the submission itself
/// write, or of one landed with it, is found written again too (test
/// `fills_written_again_are_told_by_their_landing`); the skinning passes
/// write through a view of the title's whole heap, which holds its ring of
/// constants. Run t18q learned 13 pages in 2 ms, all of fills on the CPU.
/// What wrote each fill found so is told by what title memory held there
/// just before the landing put anything in ([`Class`]: counted for the
/// frame-rate line, named in the learning's line).
mod late {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};

    const PAGE: usize = 4096;

    /// A page a fill was found written again in: whether by anything but
    /// what may be spared ([`Class::Own`], [`Class::Later`]), by those, and
    /// whether it is learned (named in the log, kept for later runs and
    /// counted, once).
    #[derive(Clone, Copy, Default)]
    struct Page {
        title: bool,
        own: bool,
        later: bool,
        learned: bool,
    }

    impl Page {
        /// Whether its fills wait, once it is learned: found written by
        /// something that is not spared now (`spare`: whether a page found
        /// so by that class alone is; asked only of [`Class::Own`] and
        /// [`Class::Later`]).
        fn waits(self, spare: &dyn Fn(Class) -> bool) -> bool {
            self.title || self.own && !spare(Class::Own) || self.later && !spare(Class::Later)
        }
    }

    static PAGES: Mutex<Option<std::collections::HashMap<usize, Page>>> = Mutex::new(None);
    /// The learned pages a submission's wait was named for ([`refused`]).
    static NAMED: Mutex<Option<std::collections::HashSet<usize>>> = Mutex::new(None);
    /// Fills done on the card compared, found written again, submissions
    /// refused for a learned page; pages learned in all; fills done on the CPU
    /// compared, found written again.
    pub(super) static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    /// The fills found written again (on the card and on the CPU) by what
    /// wrote them, in [`Class`]'s order, since the last frame-rate line.
    pub(super) static CLASSES: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

    pub(super) fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_STEPS_LEARN").is_none_or(|v| v != "0"))
    }

    /// Whether a fill found written again only by our own writes after it
    /// read ([`Class::Own`]) is counted and not learned
    /// (`VICTORY_CARD_STEPS_LEARN_OWN=1`; off by default: learned like any
    /// other). A/B-able in-run: such a page is kept apart; its fills wait only
    /// while the switch is off, from the first time one is found so then.
    ///
    /// Why the old wait would have given such a fill the same bytes: it waits
    /// for the flights ahead of the submission, then fills before any step or
    /// shader of the submission runs ("in either case", the module's text).
    /// The writes [`Class::Own`] allows come after that in both ways: what
    /// the landing put in for this submission's shaders, or for those of one
    /// sent after it and landed with it. A flight ahead, whose writes the
    /// wait would have read, is not taken for ours: one landed earlier put
    /// its writes in before the snapshot (a change there is
    /// [`Class::Title`]), one landed in the same landing makes the class
    /// [`Class::Ahead`], which is learned.
    ///
    /// What that does not cover, and why it is off: the learning stands on
    /// the title having been told nothing of the landing when it wrote. It
    /// writes these places for up to 30 ms after it is told of the landing of
    /// the flights ahead (gate runs gt2, stretching when the fills are done
    /// again right at that landing, and gw1), and the old wait, some 10 ms
    /// after that landing, is clean. A write that comes after this compare
    /// is never seen, by any class; a page learned for our own writes made
    /// its later fills wait, and so covered such writes too. Spared, it does
    /// not. Whether the title writes these pages that late is what an in-run
    /// A/B with the user watching for stretching tells.
    pub(super) fn spares_own() -> bool {
        #[cfg(feature = "diagnostics")]
        if let Some(on) = crate::ab::pick("VICTORY_CARD_STEPS_LEARN_OWN") {
            return on;
        }
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| crate::switch::on("VICTORY_CARD_STEPS_LEARN_OWN"))
    }

    /// Whether a fill found written again only by copies of submissions sent
    /// after it, and by what its landing put in ([`Class::Later`]), is
    /// counted and not learned (`VICTORY_CARD_STEPS_LEARN_LATER=1`; off by
    /// default: learned like any other). A/B-able in-run as
    /// [`spares_own`]: such a page is kept apart; its fills wait only while
    /// the switch is off, from the first time one is found so then.
    ///
    /// Run t18s learned all of its 13 pages as [`Class::Copy`], none as the
    /// title's, and about four submissions a frame then waited for the
    /// flights ahead, 40 to 60 ms a frame. The title's lists copy into these
    /// constant buffers; we do such a copy in title memory on the CPU when
    /// its submission is prepared. A copy of a submission sent after the one
    /// compared changes the bytes before that one's compare, which took it
    /// for a late write.
    ///
    /// Why that is not one. On the console the later submission's copy runs
    /// on the card after the earlier one's draws (the queue's order), so they
    /// read the bytes from before it: what the fill read. The old wait would
    /// have given them the same: it fills before the later submission is
    /// prepared at all (one submission at a time, under the submission lock).
    /// This is likely also why the gate was unsafe (run t18r): it filled again
    /// at the landing, after a later submission's copy had run, and gave the
    /// draws the next frame's bytes.
    ///
    /// The same holds for a copy of the submission itself that stands after
    /// the fill in its order, later in the fill's list or in a later list of
    /// it (run t18t, with this on: two small fills on the CPU still learned
    /// as copy, and four submissions a frame still waited, 40 to 75 ms): on
    /// the console it runs after the draw, and ours is done on the CPU after
    /// the fill read ([`super::InOrder`]). The old wait gives the same too:
    /// it fills in the same order. One that stands ahead of the fill is not:
    /// it ran before the fill read, so it explains nothing.
    ///
    /// A write of the title between the fill and the later copy, to bytes
    /// the copy then writes, is gone from title memory at the compare (on
    /// the console the draws would read it if they ran after it); the copy
    /// found it, though, and that is kept, so such a fill is not later
    /// ([`Class::Later`]).
    ///
    /// What it does not cover, and why it is off: a write of the title of
    /// the very bytes a later copy (or one of its own after the fill) finds
    /// or leaves there (before the copy, or after it), and one in the moment
    /// between our reading what a copy finds and the copy; a page learned
    /// for the copy made its later fills wait and so covered such writes.
    /// What [`spares_own`] says of writes after the compare holds here too.
    /// Whether the title writes these places so is what an in-run A/B with
    /// the user watching for stretching tells.
    pub(super) fn spares_later() -> bool {
        #[cfg(feature = "diagnostics")]
        if let Some(on) = crate::ab::pick("VICTORY_CARD_STEPS_LEARN_LATER") {
            return on;
        }
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| crate::switch::on("VICTORY_CARD_STEPS_LEARN_LATER"))
    }

    /// Whether a page found written again by `class` alone is spared now
    /// ([`spares_own`], [`spares_later`]; no other class is).
    pub(super) fn spares(class: Class) -> bool {
        match class {
            Class::Own => spares_own(),
            Class::Later => spares_later(),
            _ => false,
        }
    }

    /// What wrote a fill's bytes between its reading and the compare at its
    /// landing ([`class`]).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Class {
        /// Its landing alone: title memory held what the fill read when the
        /// landing began, every byte that differs now lies in what the
        /// landing put there (the pieces its copies back changed, its
        /// read-backs and bottom-of-pipe writes), and no flight landed ahead
        /// of it in the same landing. Shaders of the submission itself, or of
        /// one sent after it and landed with it.
        Own,
        /// Before its landing, or not known: the title's CPU, or writes of
        /// ours before it (an earlier landing's read-back or bottom-of-pipe
        /// write, a copy a submission does in title memory on the CPU when it
        /// is prepared).
        Title,
        /// While its landing was under way, but not by what the landing put
        /// there nor by copies of ours: the title meanwhile (run gw1: it
        /// writes these places for up to 30 ms after it is told of a landing,
        /// and a flight landed ahead of it in the same landing was told
        /// before this compare).
        Meanwhile,
        /// By copies of ours that a submission does in title memory on the
        /// CPU when it is prepared (its own, or one sent after it where
        /// [`Class::Later`] does not hold; the title copies a few hundred
        /// bytes a frame into its ring of constants at their place in a list,
        /// run n19), and the rest by its landing as in [`Class::Own`].
        /// Learned as the title's: a copy ahead of the fill in its own
        /// submission counts too, and a copy at its place too where it was
        /// left to its landing; under either, a write of the title would be
        /// taken for it. (One of its own after the fill counts as a later
        /// one.)
        Copy,
        /// As [`Class::Own`] or [`Class::Copy`], but a flight landed ahead
        /// of it in the same landing: what differs lies in what the landing
        /// put there, which may be this submission's shaders or that flight's.
        /// Ours either way, not the title's; learned, as the old wait would
        /// have read what the flight ahead put in. (Card steps take a
        /// submission because flights in the air write what it reads, so it
        /// often lands with the one ahead.)
        Ahead,
        /// By copies of submissions sent after it, done in title memory on
        /// the CPU when they were prepared, or of the submission itself that
        /// stand after the fill in its order ([`super::InOrder`]: later in
        /// the fill's list, or in a later list of it), and the rest by its
        /// landing as in [`Class::Own`] ([`later`]; spared with
        /// [`spares_later`]). Every byte that differs from what the fill read
        /// was changed by such copies alone, each finding what the one before
        /// it left (what they found and left is kept when they are prepared,
        /// [`super::Copied`]; the submission's own first, in order), or lies
        /// in what the landing put in, and it is not [`Class::Own`]. With a
        /// flight landed ahead of it in the same landing, what the landing put
        /// in does not count (it may be that flight's, which the old wait
        /// would have read: [`Class::Ahead`]), but later copies alone do: the
        /// old wait filled before a later submission was prepared (both under
        /// the submission lock). On the
        /// console either kind runs after the fill's draw.
        ///
        /// A byte that changed before the landing began counts: the later
        /// submission is prepared while this one is in the air, which may be
        /// before its landing begins. Only if title memory then held what a
        /// later copy left there, though; anything else that changed it then
        /// is the title's or an earlier landing's ([`Class::Title`]). A byte
        /// that changed while the landing was under way counts too: the copy
        /// may come then, of a submission whose flight is not in the line
        /// yet as well (its prepare as far as it got, [`super::UnderWay`];
        /// run t18u took two such fills for meanwhile).
        ///
        /// What a copy of the submission itself ahead of the fill put there
        /// does not count: it wrote before the draws on the console as well,
        /// and the fill read it. A change where such a copy writes may be
        /// later only if its source, where it read the changed bytes, still
        /// holds at the compare what it read there at the prepare (kept with
        /// it, [`super::Copied::reads`]); then what it put there was final,
        /// and the chain decides as for any other byte. Else a write of the
        /// title to that source after the copy, which a later copy of the
        /// same source then brings, would be taken for the later copy's,
        /// while the draw on the console, after the copy on the card, would
        /// have read it ([`Class::Copy`]; run t18aa: the copy ahead was done
        /// before the fill read, the fill read right, and one of its own
        /// after the fill changed the bytes). This holds for all such copies
        /// over the fill or for none: a late write to a source that lands on
        /// a byte that did not change was read by the fill on the console
        /// all the same. Any change of the source counts: the title's, a copy
        /// of ours into it, a landing's. Where it is not known (not kept,
        /// past the bounds, not readable at the prepare or at the compare, a
        /// copy of a flight not sent after it, a source that a copy standing
        /// before it writes into, or [`spares_later`] off), a change under
        /// the copy keeps the fill from later, as before. Where it is not
        /// known where the fill stands, all of its own count as ahead of it,
        /// none of them final.
        /// Nor does a later copy that was not kept (longer than
        /// [`super::COPIED_ONE`], past [`super::COPIED_MOST`] of its list, or
        /// left to its landing): the bytes must be what the copies left
        /// there, from what the fill read, not only lie where they write, so
        /// that a write of the title over them before a copy or after it is
        /// not taken for one.
        Later,
    }

    impl Class {
        pub(super) fn name(self) -> &'static str {
            match self {
                Class::Own => "own",
                Class::Title => "title",
                Class::Meanwhile => "meanwhile",
                Class::Copy => "copy",
                Class::Ahead => "ahead",
                Class::Later => "later",
            }
        }
    }

    /// What the compare found of a fill written again: its class, and how
    /// many of its bytes differed from what it read when the landing began,
    /// and how many the landing changed (`None`: not known).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct Seen {
        pub(super) class: Class,
        pub(super) before: Option<usize>,
        pub(super) landed: Option<usize>,
    }

    impl Seen {
        /// Nothing known but that it differs.
        pub(super) fn title() -> Seen {
            Seen { class: Class::Title, before: None, landed: None }
        }
    }

    /// What tells the compare what wrote a fill found written again: what
    /// `hold` gave (held while title memory there was read; this lets it go),
    /// the fill (its place among those compared), its title address, what it
    /// read, what title memory holds there now.
    pub(super) type See<'a, H> = dyn Fn(H, usize, usize, &[u8], &[u8]) -> Seen + 'a;

    /// What the compare goes by beside the prepare of another submission
    /// ([`super::Preparing`]).
    pub(super) struct Beside<'a, H> {
        /// Does the read for the fill at that address of that many bytes, and
        /// whether no copy of ours was done over it meanwhile (else it may
        /// not have been done at all), without a lock.
        pub(super) quiet: &'a dyn Fn(usize, usize, &mut dyn FnMut()) -> bool,
        /// For a fill (its place among those compared, its address, its
        /// bytes): held, no copy of ours is done over it, and the next is
        /// not begun.
        pub(super) hold: &'a dyn Fn(usize, usize, usize) -> H,
        pub(super) see: &'a See<'a, H>,
    }

    /// What wrote the bytes of a fill of `src` that read `read` and that hold
    /// `now` at its landing's compare: `before` is what title memory held
    /// there when the landing began (`None`: not readable then), `put` what
    /// the landing put into title memory over it (in order, joined) and
    /// `copies` what copies of ours put over it (the submission's own, those
    /// of submissions sent after it), `ahead` whether a flight landed ahead
    /// of it in the same landing (the old wait would have read what that one
    /// put in: never [`Class::Own`], but [`Class::Ahead`]; [`Class::Later`]
    /// only by later copies alone, [`chain_put`]).
    pub(super) fn class(
        src: usize,
        read: &[u8],
        before: Option<&[u8]>,
        now: &[u8],
        put: &[(usize, usize)],
        copies: &super::Over,
        ahead: bool,
    ) -> Class {
        let Some(before) = before else {
            return Class::Title;
        };
        if before == read && within(src, before, now, put) {
            return if ahead { Class::Ahead } else { Class::Own };
        }
        // With a flight landed ahead of it in the same landing, what the
        // landing put in may be that flight's, which the old wait would have
        // read: there only later copies count, nothing the landing put in.
        // A later copy does not depend on that flight: with the old wait the
        // later submission was not prepared before this one was filled (the
        // wait and the fill are under the submission lock that every prepare
        // takes, asynchronous submits too), so that wait read the bytes from
        // before it, as this fill did. (Not told apart: a read-back or
        // bottom-of-pipe write of the flight ahead that lands exactly the
        // value the chain holds there.) (run t18x: the 32 KB fill
        // 0xdf387aa00+0x7e30, 43 bytes changed by submission #3997's copy
        // before its landing, a flight ahead in it, learned as copy).
        if later(src, read, before, now, chain_put(put, ahead), copies) {
            return Class::Later;
        }
        let copies = copies.all();
        if !within(src, read, before, &copies) {
            return Class::Title;
        }
        let mut ours = copies.clone();
        super::join_ranges(&mut ours, put.iter().copied());
        if !within(src, before, now, &ours) {
            return Class::Meanwhile;
        }
        // With a flight ahead, what the landing put in may be that one's.
        if ahead && !within(src, before, now, &copies) { Class::Ahead } else { Class::Copy }
    }

    /// What the landing put in that the chain of [`later`] may take for the
    /// landing's own: nothing with a flight landed ahead of it in the same
    /// landing (that flight's writes may be in it). One helper, so that
    /// [`class`] and the log of why a fill is not later ([`tell_copy`]) ask
    /// the same chain.
    pub(super) fn chain_put(put: &[(usize, usize)], ahead: bool) -> &[(usize, usize)] {
        if ahead { &[] } else { put }
    }

    /// Whether every byte of a fill of `src` that differs between what it
    /// read and what title memory holds now was changed by copies of
    /// submissions sent after it, or lies in what the landing put in
    /// ([`Class::Later`]); `copies.put` is what those copies found in title
    /// memory and left there (in the order done, cut to the fill).
    ///
    /// Byte by byte, the copies over it must make a chain from what the fill
    /// read: each found what the one before it left (the first what the fill
    /// read), and title memory held what one of them left, or what the fill
    /// read, when the landing began (before it only copies of ours changed
    /// it), and holds what the last left now. Where the landing put
    /// something in, it may have done so at any time after it began: there a
    /// copy after that may find anything, and the byte may hold anything now
    /// (as [`Class::Own`] allows). A write of the title between the fill and
    /// a later copy over it breaks the chain (the copy found it), even where
    /// that copy put back what the fill read; so does one after the last copy
    /// (title memory holds it now), and a copy that was not kept, unless it
    /// left what was there.
    ///
    /// The submission's own copies after the fill are in `copies.put` as
    /// the later ones are, first; those ahead of it in `copies.own`. A byte
    /// that changed where one of those ahead writes is later only where all
    /// of those over the fill read sources that still hold what they read
    /// (`copies.held`, all or nothing over the fill): else a write of the
    /// title to the source would be taken for a later copy of the same
    /// source ([`Class::Copy`]), or, under a byte that did not change, would
    /// have been read by the fill on the console.
    fn later(src: usize, read: &[u8], before: &[u8], now: &[u8], put: &[(usize, usize)], copies: &super::Over) -> bool {
        refusal(src, read, before, now, put, copies).is_none()
    }

    /// Where the chain [`later`] asks for breaks, the first byte of the fill
    /// where it does (`None`: it holds, the fill is later). [`later`] is this,
    /// so what it tells is what refused, not a guess of it.
    pub(super) fn refusal(src: usize, read: &[u8], before: &[u8], now: &[u8], put: &[(usize, usize)], copies: &super::Over) -> Option<Refusal> {
        if copies.unknown {
            return Some(refusal_at(src, Broke::Unknown, 0, read, before, now));
        }
        let first = first_break(src, read, before, now, put, copies)?;
        let refusal = broke_at(first, src, read, before, now, put, copies);
        debug_assert!(refusal.is_some(), "the two asks tell the same");
        // (Were they not to, the fill is not later.)
        Some(refusal.unwrap_or_else(|| refusal_at(src + first, Broke::Now, first, read, before, now)))
    }

    /// A refusal at address `at`, byte `i` of the fill, for `why`.
    fn refusal_at(at: usize, why: Broke, i: usize, read: &[u8], before: &[u8], now: &[u8]) -> Refusal {
        Refusal {
            at,
            why,
            by: None,
            held: read.get(i).copied().unwrap_or(0),
            found: None,
            left: None,
            before: before.get(i).copied().unwrap_or(0),
            now: now.get(i).copied().unwrap_or(0),
            moved: None,
        }
    }

    /// Where the chain [`later`] asks for breaks at byte `i` of the fill, if
    /// it does.
    pub(super) fn broke_at(
        i: usize,
        src: usize,
        read: &[u8],
        before: &[u8],
        now: &[u8],
        put: &[(usize, usize)],
        copies: &super::Over,
    ) -> Option<Refusal> {
        let refused = |at: usize, why: Broke, i: usize| refusal_at(at, why, i, read, before, now);
        let lies = |ranges: &[(usize, usize)], at: usize| {
            let i = ranges.partition_point(|r| r.1 <= at);
            ranges.get(i).is_some_and(|r| r.0 <= at)
        };
        let (at, read, before, now) = (src + i, read[i], before[i], now[i]);
        if (read != before || before != now) && lies(&copies.own, at) && !lies(&copies.held, at) {
            // (Where a source changed, wherever over the fill: that is
            // what keeps it from later, more than a source not known.)
            return Some(match copies.moved.first() {
                Some(&(moved, _)) => Refusal { moved: Some(moved), ..refused(at, Broke::SourceChanged, i) },
                None => refused(at, Broke::UnderOwn, i),
            });
        }
        let landed = lies(put, at);
        // What the byte held as far as the copies tell, whether none of
        // them found anything else so far, whether title memory may have
        // held it when the landing began; and the last copy over it.
        let (mut held, mut kept, mut began) = (read, true, read == before);
        let mut last: Option<(Option<(u64, super::InOrder)>, u8, u8)> = None;
        for (j, (from, found, left)) in copies.put.iter().enumerate() {
            let Some((found, left)) = at.checked_sub(*from).and_then(|k| Some((*found.get(k)?, left[k]))) else {
                continue;
            };
            let by = copies.by.get(j).copied();
            if found != held {
                // (Only the landing may have written it in between.)
                if !landed {
                    return Some(Refusal { by, held, found: Some(found), left: Some(left), ..refused(at, Broke::Found, i) });
                }
                kept = false;
            }
            held = left;
            began |= kept && held == before;
            last = Some((by, found, left));
        }
        let why = if !began {
            Broke::Began
        } else if !(landed || held == now) {
            Broke::Now
        } else {
            return None;
        };
        let (by, found, left) = last.map_or((None, None, None), |(by, f, l)| (by, Some(f), Some(l)));
        Some(Refusal { by, held, found, left, ..refused(at, why, i) })
    }

    /// The first byte of the fill where the chain [`later`] asks for breaks,
    /// as [`broke_at`] asks it of one, but copy by copy over the whole
    /// place: byte by byte every copy is looked at for every byte, and a fill
    /// of 32 KiB that a few hundred copies of the flights in the air write
    /// over took milliseconds (run t18ac: 85 fills written again a frame, 230
    /// ms of landing). What each byte holds, whether the copies found that so far,
    /// and whether title memory may have held it when the landing began, as
    /// there; a copy that found what is held and left it changes none of the
    /// three (what is held with nothing found otherwise and is what the
    /// landing began with, `began` has already).
    pub(super) fn first_break(src: usize, read: &[u8], before: &[u8], now: &[u8], put: &[(usize, usize)], copies: &super::Over) -> Option<usize> {
        let len = read.len();
        let (before, now) = (&before[..len], &now[..len]);
        let lies = |ranges: &[(usize, usize)], at: usize| {
            let i = ranges.partition_point(|r| r.1 <= at);
            ranges.get(i).is_some_and(|r| r.0 <= at)
        };
        let mut held = read.to_vec();
        let mut kept = vec![true; len];
        let mut began: Vec<bool> = read.iter().zip(before).map(|(r, b)| r == b).collect();
        // The first byte that broke so far: what is behind it is not asked.
        let mut first = len;
        for (from, found, left) in &copies.put {
            let (a, b) = ((*from).max(src), (from + found.len()).min(src + first));
            if a >= b {
                continue;
            }
            let (found, left) = (&found[a - from..b - from], &left[a - from..b - from]);
            let at = a - src..b - src;
            let held = &mut held[at.clone()];
            let same = found == &held[..];
            if same && left == found {
                continue;
            }
            if !same {
                for k in (0..found.len()).filter(|&k| found[k] != held[k]) {
                    // (Only the landing may have written it in between.)
                    if !lies(put, a + k) {
                        first = a + k - src;
                        break;
                    }
                    kept[a + k - src] = false;
                }
            }
            held.copy_from_slice(left);
            for (((began, &kept), &left), &before) in began[at.clone()].iter_mut().zip(&kept[at.clone()]).zip(left).zip(&before[at]) {
                *began |= kept & (left == before);
            }
        }
        // What is left to ask of a byte, for those where there is anything.
        const PIECE: usize = 64;
        for from in (0..first).step_by(PIECE) {
            let at = from..(from + PIECE).min(first);
            if held[at.clone()] == now[at.clone()]
                && read[at.clone()] == before[at.clone()]
                && before[at.clone()] == now[at.clone()]
            {
                continue;
            }
            for i in at {
                let own = (read[i] != before[i] || before[i] != now[i]) && lies(&copies.own, src + i) && !lies(&copies.held, src + i);
                if own || !began[i] || !(held[i] == now[i] || lies(put, src + i)) {
                    return Some(i);
                }
            }
        }
        (first < len).then_some(first)
    }

    /// Why the chain of [`later`] broke at a byte ([`Refusal`]).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Broke {
        /// A prepare looked at was not kept: no copy of it is known.
        Unknown,
        /// The byte changed where a copy of the submission itself that stands
        /// ahead of the fill writes, or one of a flight not sent after it,
        /// and what one of those over the fill read from its source is not
        /// known (not kept, or a copy standing before it writes into that
        /// source: [`super::Over::held`]).
        UnderOwn,
        /// The byte changed where a copy of the submission itself that stands
        /// ahead of the fill writes, and the source of one of those over the
        /// fill, where it read what it put over the fill (not only over this
        /// byte: [`Refusal::moved`]), holds something else now than it read
        /// at the prepare, or cannot be read.
        SourceChanged,
        /// A copy found there something else than what the chain held, away
        /// from what the landing put in: a write before the copy that is no
        /// copy of ours on the chain.
        Found,
        /// When the landing began title memory held there what no copy on the
        /// chain left, nor what the fill read.
        Began,
        /// Title memory holds there now something else than what the last copy
        /// on the chain left, away from what the landing put in.
        Now,
    }

    impl Broke {
        fn name(self) -> &'static str {
            match self {
                Broke::Unknown => "a prepare looked at was not kept",
                Broke::UnderOwn => "changed under a copy of its own ahead of the fill, and what one over the fill read from its source not known",
                Broke::SourceChanged => {
                    "changed under a copy of its own ahead of the fill, and the source of one over the fill changed since its prepare, or \
                     cannot be read"
                }
                Broke::Found => "a copy found what the chain did not hold",
                Broke::Began => "title memory held at the landing's beginning what no copy left",
                Broke::Now => "title memory holds now what the last copy did not leave",
            }
        }
    }

    /// The first byte of a fill where the chain of [`later`] broke: where,
    /// why, the copy there (for [`Broke::Found`] the one that found the
    /// wrong byte, else the last over it; its submission's number and place
    /// in that one's order), what the chain held there (what that copy was
    /// to find; for [`Broke::Began`] and [`Broke::Now`] what the last left),
    /// what the copy found and left, what title memory held when the landing
    /// began and what it holds now.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct Refusal {
        pub(super) at: usize,
        pub(super) why: Broke,
        pub(super) by: Option<(u64, super::InOrder)>,
        pub(super) held: u8,
        pub(super) found: Option<u8>,
        pub(super) left: Option<u8>,
        pub(super) before: u8,
        pub(super) now: u8,
        /// For [`Broke::SourceChanged`]: the first byte of the fill where the
        /// source of a copy ahead changed.
        pub(super) moved: Option<usize>,
    }

    impl Refusal {
        /// In words, for the fill at `src`.
        pub(super) fn describe(&self, src: usize) -> String {
            let byte = |b: Option<u8>| b.map_or_else(|| "-".to_string(), |b| format!("{b:#04x}"));
            let by = self.by.map_or_else(|| "none".to_string(), |(n, (list, step))| format!("#{n} ({list}, {step})"));
            let moved = self.moved.map_or_else(String::new, |m| format!(" (first where it put byte {} of the fill)", m - src));
            format!(
                "at {:#x} (byte {} of the fill): {}{moved}; copy {by}; the chain held {:#04x}, the copy found {}, left {}; title \
                 memory held {:#04x} when the landing began, {:#04x} now",
                self.at,
                self.at - src,
                self.why.name(),
                self.held,
                byte(self.found),
                byte(self.left),
                self.before,
                self.now
            )
        }
    }

    /// A fill found written again, for [`tell_copy`]: its title address,
    /// what it read, what title memory held there when the landing began and
    /// holds now, its submission's number, where it stands in its order.
    pub(super) struct Fill<'a> {
        pub(super) src: usize,
        pub(super) read: &'a [u8],
        pub(super) before: &'a [u8],
        pub(super) now: &'a [u8],
        pub(super) number: u64,
        pub(super) at: Option<super::InOrder>,
    }

    /// How many fills learned as [`Class::Copy`] [`tell_copy`] names, and
    /// how many copies of each at most.
    const TOLD_MOST: usize = 16;
    const NAMED_MOST: usize = 12;

    /// Of [`tell_copy`]: how many fills it named, and their pages.
    static TOLD: Mutex<Option<(usize, std::collections::HashSet<usize>)>> = Mutex::new(None);

    /// A fill of [`Class::Copy`] about to be learned: named with the copies
    /// of ours over the bytes that changed and where the chain of [`later`]
    /// broke ([`told`]), for the first [`TOLD_MOST`] of them and once a page;
    /// `put` and `copies` as in [`class`]. So a run tells what still keeps
    /// such a fill from [`Class::Later`] (runs t18t and t18u: small fills on
    /// the CPU, "10 bytes before its landing, 0 by it", and one spared as
    /// later and learned as copy a frame after). It changes nothing.
    pub(super) fn tell_copy(fill: &Fill, put: &[(usize, usize)], copies: &super::Over) {
        let (src, len) = (fill.src, fill.read.len());
        // (A page whose fills wait already is not learned by this one.)
        if written(src, src + len) {
            return;
        }
        {
            let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
            let (n, pages) = told.get_or_insert_with(Default::default);
            let mut its = src / PAGE..(src + len).div_ceil(PAGE);
            if *n >= TOLD_MOST || its.any(|p| pages.contains(&p)) {
                return;
            }
            *n += 1;
            pages.extend(src / PAGE..(src + len).div_ceil(PAGE));
        }
        let (named, refusal) = told(fill, put, copies);
        let mut listed: Vec<String> = named.iter().take(NAMED_MOST).map(ToString::to_string).collect();
        if named.len() > NAMED_MOST {
            listed.push(format!("and {} more", named.len() - NAMED_MOST));
        }
        tracing::info!(
            fill = format_args!("{src:#x}+{len:#x}"),
            submission = fill.number,
            stands = fill.at.map_or_else(|| "not known".to_string(), |(list, step)| format!("({list}, {step})")),
            changed = format_args!("{} bytes before its landing, {} by it", differing(fill.read, fill.before), differing(fill.before, fill.now)),
            copies = listed.join("; "),
            broke = refusal.map_or_else(|| "nowhere".to_string(), |r| r.describe(src)),
            "card steps: a fill learned as copy: the copies of ours over the bytes that changed, and where the chain of later \
             broke (the first few such fills, once a page)"
        );
    }

    /// Tests: how many fills [`tell_copy`] named.
    #[cfg(test)]
    pub(super) fn told_count() -> usize {
        TOLD.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |t| t.0)
    }

    /// What [`tell_copy`] names of `fill`: the copies of `copies` over the
    /// bytes where what it read, what title memory held when the landing
    /// began and what it holds now are not all the same, in order, and the
    /// first byte where the chain of [`later`] broke.
    pub(super) fn told(fill: &Fill, put: &[(usize, usize)], copies: &super::Over) -> (Vec<super::Named>, Option<Refusal>) {
        let mut changed: Vec<(usize, usize)> = Vec::new();
        for i in 0..fill.read.len() {
            if fill.read[i] != fill.before[i] || fill.before[i] != fill.now[i] {
                match changed.last_mut() {
                    Some(last) if last.1 == fill.src + i => last.1 += 1,
                    _ => changed.push((fill.src + i, fill.src + i + 1)),
                }
            }
        }
        let named = copies.named.iter().filter(|n| super::touches(&changed, n.from, n.to)).copied().collect();
        (named, refusal(fill.src, fill.read, fill.before, fill.now, put, copies))
    }

    /// Whether every byte where `a` and `b` (title memory at `src`) differ
    /// lies in `ranges` (in order, joined).
    fn within(src: usize, a: &[u8], b: &[u8], ranges: &[(usize, usize)]) -> bool {
        let mut i = 0;
        while i < a.len() {
            if a[i] == b[i] {
                i += 1;
                continue;
            }
            let from = i;
            while i < a.len() && a[i] != b[i] {
                i += 1;
            }
            let (from, to) = (src + from, src + i);
            let at = ranges.partition_point(|r| r.1 <= from);
            if !ranges.get(at).is_some_and(|r| r.0 <= from && to <= r.1) {
                return false;
            }
        }
        true
    }

    /// How many bytes of `a` and `b` differ.
    pub(super) fn differing(a: &[u8], b: &[u8]) -> usize {
        a.iter().zip(b).filter(|(x, y)| x != y).count()
    }

    /// Whether the title was found writing a page of `[from, to)` late.
    pub(super) fn written(from: usize, to: usize) -> bool {
        learned_page(from, to).is_some()
    }

    /// The first page of `[from, to)` whose fills wait ([`written`]).
    pub(super) fn learned_page(from: usize, to: usize) -> Option<usize> {
        page_with(from, to, &spares)
    }

    /// [`learned_page`]; `spare`: whether a page learned for a class that may
    /// be spared alone is ([`spares`]; asked only of [`Class::Own`] and
    /// [`Class::Later`]).
    pub(super) fn page_with(from: usize, to: usize, spare: &dyn Fn(Class) -> bool) -> Option<usize> {
        let pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
        let pages = pages.as_ref()?;
        (from / PAGE..to.div_ceil(PAGE)).find(|page| pages.get(page).is_some_and(|p| p.learned && p.waits(spare)))
    }

    /// The submission has landed: what the fills of `sent` (place, length,
    /// place in the buffer between) read, in `back`, compared with title
    /// memory now; `beside.see` tells what wrote one found written again
    /// ([`look`]).
    pub(super) fn landed<H>(
        sent: &[(usize, usize, u64)],
        back: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
        beside: &Beside<H>,
    ) {
        use windows::Win32::Graphics::Direct3D12::D3D12_RANGE;
        let Some(end) = sent.iter().map(|&(_, len, at)| at as usize + len).max() else {
            return;
        };
        let mut mapped: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: a read-back buffer the landed list wrote, `end` bytes of it.
        if unsafe { back.Map(0, Some(&D3D12_RANGE { Begin: 0, End: end }), Some(&mut mapped)) }.is_err() || mapped.is_null() {
            return;
        }
        // SAFETY: mapped, `end` bytes.
        compare(sent, unsafe { std::slice::from_raw_parts(mapped as *const u8, end) }, beside);
        // SAFETY: mapped above; nothing written.
        unsafe { back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
    }

    /// [`landed`] with what the card read in `card`.
    pub(super) fn compare<H>(sent: &[(usize, usize, u64)], card: &[u8], beside: &Beside<H>) {
        let mut now = Vec::new();
        for (i, &(src, len, at)) in sent.iter().enumerate() {
            let Some(read) = card.get(at as usize..at as usize + len) else { continue };
            if let Some(seen) = look(i, src, read, &mut now, [0, 1], beside) {
                found(src, src + len, "on the card", seen);
            }
        }
    }

    /// The submission has landed: the fills of it the CPU did when it was
    /// sent (upload memory, place, length; the first is number `first` of
    /// those compared) compared with title memory now; `beside` as in
    /// [`landed`].
    pub(super) fn landed_cpu<H>(cpu: &[(usize, usize, usize)], first: usize, beside: &Beside<H>) {
        let mut now = Vec::new();
        for (i, &(dst, src, len)) in cpu.iter().enumerate() {
            // SAFETY: the submission's upload memory, alive until its lists
            // are reset, after this.
            let read = unsafe { std::slice::from_raw_parts(dst as *const u8, len) };
            if let Some(seen) = look(first + i, src, read, &mut now, [4, 5], beside) {
                found(src, src + len, "on the CPU", seen);
            }
        }
    }

    /// Fill `i`, of `src`, that read `read`: title memory there read into
    /// `now` and, if it differs, told by `see` (what is learned takes locks
    /// of its own, after this). `counts`: the places of [`COUNTS`] for
    /// compared and differing.
    ///
    /// Nearly every fill still holds what it read, and is found so without a
    /// lock; only one that differs, or over which a copy of ours was done
    /// while it was read, is read again held, and what that read says alone
    /// counts. (Run t18ac held for every fill, some 400 a frame, against a
    /// submitting thread that held for every copy.)
    ///
    /// Why one found equal without holding is classified as it would be held:
    /// no copy of ours was under way over it from before the read to after it
    /// (`quiet`), so of our copies all that count for it were whole before
    /// the read or not begun until after it, and the read gives what one held
    /// at that moment would have given: what it read, not written again,
    /// whatever the record says (the record is asked only of one that
    /// differs). A copy done after the read is a write after the compare,
    /// which no class ever sees ([`spares_own`]); so it was when holding made
    /// it wait. Were only the bytes looked at, and not the copies, a copy
    /// over the fill half done could give equal bytes though title memory
    /// held them at no moment: a byte that the title changed and the copy
    /// puts back, read after it, and one the copy changes, read before.
    /// (The title's own writes tear any read, held or not.)
    fn look<H>(i: usize, src: usize, read: &[u8], now: &mut Vec<u8>, counts: [usize; 2], beside: &Beside<H>) -> Option<Seen> {
        now.clear();
        now.resize(read.len(), 0);
        let mut there = true;
        let quiet = (beside.quiet)(src, read.len(), &mut || there = crate::host::read_into(src as *const u8, now));
        if quiet && !there {
            return None;
        }
        if quiet && now[..] == *read {
            COUNTS[counts[0]].fetch_add(1, Ordering::Relaxed);
            return None;
        }
        #[cfg(test)]
        super::hook::at(super::hook::At::Differs);
        let held = (beside.hold)(i, src, read.len());
        if !crate::host::read_into(src as *const u8, now) {
            return None;
        }
        COUNTS[counts[0]].fetch_add(1, Ordering::Relaxed);
        if now[..] == *read {
            return None;
        }
        COUNTS[counts[1]].fetch_add(1, Ordering::Relaxed);
        #[cfg(test)]
        super::hook::at(super::hook::At::Read);
        Some((beside.see)(held, i, src, read, now))
    }

    /// A fill of `[from, to)` found written again: counted by its class and
    /// learned, but with [`spares_own`] for our own writes alone and with
    /// [`spares_later`] for later submissions' copies.
    fn found(from: usize, to: usize, by: &str, seen: Seen) {
        CLASSES[seen.class as usize].fetch_add(1, Ordering::Relaxed);
        learn(from, to, by, seen, &spares);
    }

    /// A submission waits for the flights ahead for a fill of `[src, src +
    /// len)` on the learned page `page` (`card`: flights in the air write
    /// what it reads, so the card would have done it; else the CPU). Named
    /// once a page: the wait's blame line names the first step the flights
    /// hold up, which need not be this fill (run t18q).
    pub(super) fn refused(page: usize, src: usize, len: usize, card: bool) {
        if !first_refusal(page) {
            return;
        }
        let p = PAGES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|p| p.get(&page).copied()).unwrap_or_default();
        let learned_for = match (p.title, p.own, p.later) {
            (true, ..) => "a write not of its own landing nor of later submissions' copies alone",
            (false, true, true) => "its own landing's writes and later submissions' copies alone",
            (false, false, true) => "later submissions' copies alone (and its own landing's writes)",
            _ => "its own landing's writes alone",
        };
        tracing::info!(
            page = format_args!("{:#x}", page * PAGE),
            fill = format_args!("{src:#x}+{len:#x}"),
            on = if card { "the card" } else { "the CPU" },
            learned_for,
            "card steps: a submission waits for the flights ahead for a fill on a learned page (the first such fill of each page)"
        );
    }

    /// Whether no submission's wait was named for `page` yet ([`refused`]);
    /// from now on one was.
    pub(super) fn first_refusal(page: usize) -> bool {
        NAMED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(page)
    }

    /// Pages found written again only by our own writes or later
    /// submissions' copies that are not learned ([`spares`]).
    pub(super) fn spared() -> usize {
        let pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
        pages.as_ref().map_or(0, |p| p.values().filter(|p| !p.learned).count())
    }

    /// Tests: nothing learned (the pages are one set for the process).
    #[cfg(test)]
    pub(super) fn forget() {
        *PAGES.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *NAMED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// A fill of `[from, to)` was found written again (`by`: done on the
    /// card or on the CPU), as `seen` says; `spare` as in [`page_with`].
    pub(super) fn learn(from: usize, to: usize, by: &str, seen: Seen, spare: &dyn Fn(Class) -> bool) {
        let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
        let pages = pages.get_or_insert_with(Default::default);
        let known = |n: Option<usize>| n.map_or_else(|| "?".to_string(), |n| n.to_string());
        for page in from / PAGE..to.div_ceil(PAGE) {
            let new = !pages.contains_key(&page);
            let p = pages.entry(page).or_default();
            match seen.class {
                Class::Own => p.own = true,
                Class::Later => p.later = true,
                _ => p.title = true,
            }
            if p.learned {
                continue;
            }
            let changed = format!("{} bytes before its landing, {} by it", known(seen.before), known(seen.landed));
            let changed = changed.as_str();
            if p.waits(spare) {
                p.learned = true;
                COUNTS[3].fetch_add(1, Ordering::Relaxed);
                // (kept for later runs, where renderer port 1 may place it)
                crate::port_late::learned((page * PAGE) as u64);
                tracing::info!(
                    page = format_args!("{:#x}", page * PAGE),
                    fill = format_args!("{from:#x}+{:#x}", to - from),
                    by,
                    class = seen.class.name(),
                    changed,
                    "card steps: a constant buffer was written after the submission that reads it was sent; fills there \
                     wait from now on"
                );
            } else if new && seen.class == Class::Later {
                tracing::info!(
                    page = format_args!("{:#x}", page * PAGE),
                    fill = format_args!("{from:#x}+{:#x}", to - from),
                    by,
                    class = seen.class.name(),
                    changed,
                    "card steps: a constant buffer was written after the submission that reads it was sent, by copies \
                     of submissions sent after it: not learned (VICTORY_CARD_STEPS_LEARN_LATER=1)"
                );
            } else if new {
                tracing::info!(
                    page = format_args!("{:#x}", page * PAGE),
                    fill = format_args!("{from:#x}+{:#x}", to - from),
                    by,
                    class = seen.class.name(),
                    changed,
                    "card steps: a constant buffer was written after the submission that reads it was sent, by our own \
                     writes alone: not learned (VICTORY_CARD_STEPS_LEARN_OWN=1)"
                );
            }
        }
    }
}

/// A submission that reads places the title writes after sending ([`late`])
/// sent at once all the same, behind a gate on the queue
/// (`VICTORY_CARD_STEPS_GATE=1`; off by default, see [`gate::on`]: it waits
/// before it is prepared).
///
/// With thirteen pages learned every submission of a frame (four) waited for
/// the flights ahead before it was prepared at all, and the card stood
/// meanwhile: nothing of ours queued 15 ms a frame against 1 to 4 without
/// the learning, 11 ms of them while the submitting thread prepared what it
/// could have prepared during the wait (run cs1 against ab2; 19.5 against
/// 22.2 fps in a cutscene). Only those fills need the later moment: a few
/// constant buffers of 32 bytes to 32 KiB.
///
/// So the submission is prepared and sent as with card steps; its fills of
/// learned pages are done on the CPU into the list's upload memory, which
/// the card reads when the draws run; and the queue is told to wait for a
/// fence of ours in front of the submission's lists. When the flights ahead
/// that write those places have landed (the moment the wait ended) the
/// fills are done again from title memory as it is then, and the fence is
/// signalled. What else the submission reads of the flights' is done on the
/// card as before, or the old wait is taken ([`plan`] refuses).
pub(super) mod gate {
    use super::*;

    /// A fill: upload memory, title memory, bytes.
    pub(in crate::host) type Fill = (usize, usize, usize);

    struct Gate {
        /// Opens when the flight of this number has landed.
        after: u64,
        value: u64,
        fills: Vec<Fill>,
        made: std::time::Instant,
    }

    struct Gates {
        fence: Option<ID3D12Fence>,
        made: u64,
        /// The last gate's `after`: gates open in the order they were made
        /// (a fence passes every wait for a lower value).
        after: u64,
        waiting: std::collections::VecDeque<Gate>,
    }

    // SAFETY: a D3D12 fence (free-threaded) and addresses, under the lock.
    unsafe impl Send for Gates {}

    static GATES: Mutex<Gates> = Mutex::new(Gates { fence: None, made: 0, after: 0, waiting: std::collections::VecDeque::new() });

    /// Submissions sent behind a gate, their fills, and ns from a gate's
    /// making to its opening, since the last frame-rate line.
    pub(super) static COUNTS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

    /// Off by default: with it the stretching came back in the boat cutscene
    /// (run gt2, the user watching; 21 fps against 19.5 with the wait and
    /// 22.2 without the learning). The fills are done again the moment the
    /// flights ahead have landed, and the title writes those places a little
    /// after it is told of that landing: the wait is late enough only because
    /// preparing the submission takes some 10 ms more. `=1` for experiments.
    pub(super) fn on() -> bool {
        #[cfg(feature = "diagnostics")]
        if let Some(on) = crate::ab::pick("VICTORY_CARD_STEPS_GATE") {
            return on;
        }
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| crate::switch::on("VICTORY_CARD_STEPS_GATE"))
    }

    /// Whether a flight writes a place one of `fills` reads.
    fn in_the_way(writers: &[Writer], fills: &[Fill]) -> bool {
        writers.iter().any(|w| fills.iter().any(|&(_, src, len)| meet((w.from, w.to), (src, src + len))))
    }

    /// The gate for a submission about to be sent with `fills`: the fence
    /// and the value the queue is to wait for in front of its lists. Under
    /// the submission lock, before the submission is in the line. `None`:
    /// no fence could be made (the fills stay as they were done).
    pub(in crate::host) fn make(host: &Host, fills: Vec<Fill>) -> Option<(ID3D12Fence, u64)> {
        let after = {
            let line = line();
            let mut after = 0;
            for item in &line.line {
                if let Late::Run(flight) = item
                    && in_the_way(&writers(std::slice::from_ref(item)), &fills)
                {
                    after = after.max(flight.number);
                }
            }
            // Those being landed now are out of the line.
            if in_the_way(&line.landing, &fills) {
                after = after.max(DRAINED.load(Ordering::Acquire));
            }
            after
        };
        let mut gates = GATES.lock().unwrap_or_else(|e| e.into_inner());
        if gates.fence.is_none() {
            // SAFETY: a plain creation.
            gates.fence = unsafe { host.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok();
        }
        let fence = gates.fence.clone()?;
        COUNTS[0].fetch_add(1, Ordering::Relaxed);
        COUNTS[1].fetch_add(fills.len() as u64, Ordering::Relaxed);
        let value = put(&mut gates, after, fills);
        // (Landed while this looked: nobody else opens it.)
        open(&mut gates, FINISHED.load(Ordering::Acquire));
        Some((fence, value))
    }

    /// A gate more, to open after the flight `after` and not before the
    /// gates made before it: its value.
    fn put(gates: &mut Gates, after: u64, fills: Vec<Fill>) -> u64 {
        gates.made += 1;
        gates.after = gates.after.max(after);
        gates.waiting.push_back(Gate { after: gates.after, value: gates.made, fills, made: std::time::Instant::now() });
        gates.made
    }

    /// The flights up to number `last` have landed.
    pub(in crate::host) fn landed(last: u64) {
        let mut gates = GATES.lock().unwrap_or_else(|e| e.into_inner());
        if !gates.waiting.is_empty() {
            open(&mut gates, last);
        }
    }

    fn open(gates: &mut Gates, last: u64) {
        while gates.waiting.front().is_some_and(|g| g.after <= last) {
            let Some(gate) = gates.waiting.pop_front() else { break };
            COUNTS[2].fetch_add(gate.made.elapsed().as_nanos() as u64, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            watch::opened(&gate.fills);
            for &(dst, src, len) in &gate.fills {
                // (As the submission's fills are done; upload memory of lists
                // that have not run, alive until they are reset.)
                copy_mapped(dst as *mut u8, src as *const u8, len, false);
            }
            if let Some(fence) = &gates.fence {
                // SAFETY: our fence; values only go up.
                if let Err(e) = unsafe { fence.Signal(gate.value) } {
                    tracing::error!(error = %e, "a gate in front of a submission could not be opened");
                }
            }
        }
    }

    /// Diagnostics (`VICTORY_CARD_STEPS_GATE_WATCH=1`, with the gate): when
    /// the title writes the places a gate's fills read, counted from the
    /// gate's opening. Every eighth gate's places are read again every tenth
    /// of a millisecond for 30 ms by a thread of its own; logged once a
    /// second: how many places were as sent when the gate opened, how many
    /// changed after it, and when each changed for the last time.
    #[cfg(feature = "diagnostics")]
    pub(super) mod watch {
        use super::Fill;
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        use std::sync::{Mutex, OnceLock, mpsc};
        use std::time::{Duration, Instant};

        /// Upper ends of the classes of a place's last change, in tenths of
        /// a millisecond after the opening.
        const CLASSES: [u64; 8] = [2, 5, 10, 20, 40, 80, 160, 300];
        /// Places watched; as sent at the opening; changed after it; then by class.
        static SEEN: [AtomicU64; 11] = [const { AtomicU64::new(0) }; 11];
        static GATES: AtomicU64 = AtomicU64::new(0);

        fn on() -> bool {
            static ON: OnceLock<bool> = OnceLock::new();
            *ON.get_or_init(|| crate::switch::on("VICTORY_CARD_STEPS_GATE_WATCH"))
        }

        type Asked = (Instant, Vec<(usize, Vec<u8>, bool)>);

        fn watcher() -> &'static Mutex<mpsc::Sender<Asked>> {
            static TO: OnceLock<Mutex<mpsc::Sender<Asked>>> = OnceLock::new();
            TO.get_or_init(|| {
                let (to, from) = mpsc::channel::<Asked>();
                std::thread::spawn(move || {
                    for (opened, mut places) in from {
                        let mut last: Vec<Option<Duration>> = vec![None; places.len()];
                        let mut now = Vec::new();
                        while opened.elapsed() < Duration::from_millis(30) {
                            for (i, (src, bytes, _)) in places.iter_mut().enumerate() {
                                now.clear();
                                now.resize(bytes.len(), 0);
                                if crate::host::read_into(*src as *const u8, &mut now) && now != *bytes {
                                    bytes.copy_from_slice(&now);
                                    last[i] = Some(opened.elapsed());
                                }
                            }
                            std::thread::sleep(Duration::from_micros(100));
                        }
                        for (at, (_, _, as_sent)) in last.iter().zip(&places) {
                            SEEN[0].fetch_add(1, Relaxed);
                            SEEN[1].fetch_add(u64::from(*as_sent), Relaxed);
                            if let Some(at) = at {
                                SEEN[2].fetch_add(1, Relaxed);
                                let tenths = at.as_micros() as u64 / 100;
                                let class = CLASSES.iter().position(|&c| tenths < c).unwrap_or(CLASSES.len() - 1);
                                SEEN[3 + class].fetch_add(1, Relaxed);
                            }
                        }
                    }
                });
                Mutex::new(to)
            })
        }

        /// A gate opens now, before its fills are done again.
        pub(super) fn opened(fills: &[Fill]) {
            if !on() || !GATES.fetch_add(1, Relaxed).is_multiple_of(8) {
                return;
            }
            let mut seen = std::collections::HashSet::new();
            let mut places = Vec::new();
            for &(dst, src, len) in fills {
                if !seen.insert((src, len)) {
                    continue;
                }
                let mut bytes = vec![0; len];
                if !crate::host::read_into(src as *const u8, &mut bytes) {
                    continue;
                }
                // SAFETY: the fill's upload memory, alive until its lists are reset.
                let as_sent = unsafe { std::slice::from_raw_parts(dst as *const u8, len) } == &bytes[..];
                places.push((src, bytes, as_sent));
            }
            let _ = watcher().lock().unwrap_or_else(|e| e.into_inner()).send((Instant::now(), places));
        }

        pub(in crate::host::card_steps) fn log() {
            if !on() {
                return;
            }
            let s: Vec<u64> = SEEN.iter().map(|c| c.swap(0, Relaxed)).collect();
            tracing::info!(
                "card steps, the places behind gates watched (VICTORY_CARD_STEPS_GATE_WATCH): {} places, {} as sent when the gate opened, \
                 {} changed after it; their last change under 0.2 ms: {}, 0.5: {}, 1: {}, 2: {}, 4: {}, 8: {}, 16: {}, 30: {}",
                s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7], s[8], s[9], s[10]
            );
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A gate opens when the flight it waits for has landed, with its
        /// fills done again from the memory as it is then, and never before
        /// a gate made earlier.
        #[test]
        fn gates_open_in_order_and_fill_again() {
            let mut gates = Gates { fence: None, made: 0, after: 0, waiting: std::collections::VecDeque::new() };
            let title = [1u8, 2, 3, 4, 5, 6, 7, 8];
            let mut upload = [0u8; 8];
            let (src, dst) = (title.as_ptr() as usize, upload.as_mut_ptr() as usize);
            // The first waits for flight 7, the second for flight 3 only:
            // behind the first all the same.
            assert_eq!(put(&mut gates, 7, vec![(dst, src, 4)]), 1);
            assert_eq!(put(&mut gates, 3, vec![(dst + 4, src + 4, 4)]), 2);
            open(&mut gates, 3);
            assert_eq!(gates.waiting.len(), 2);
            assert_eq!(upload, [0; 8]);
            open(&mut gates, 6);
            assert_eq!(gates.waiting.len(), 2);
            open(&mut gates, 7);
            assert!(gates.waiting.is_empty());
            assert_eq!(upload, title);
            // Nothing ahead writes its places: open at the next look.
            let mut again = [0u8; 2];
            put(&mut gates, 0, vec![(again.as_mut_ptr() as usize, src, 2)]);
            assert_eq!(gates.waiting.front().map(|g| g.after), Some(7), "not before the gates made before it");
            open(&mut gates, 7);
            assert_eq!(again, [1, 2]);
        }
    }
}

/// Why a submission is refused for [`late`].
const WRITTEN_LATE: &str = "a fill reads a place the title was found writing after sending";

impl Taken {
    pub(super) fn list(&self) -> &HostList {
        &self.own.list
    }

    /// Whether step `i` of `list` is done by this.
    pub(super) fn takes(&self, list: &HostList, i: usize) -> bool {
        self.steps.contains(&(std::ptr::from_ref(list) as usize, i))
    }

    fn copied(&self) -> impl Iterator<Item = Writer> {
        self.copied.iter().map(|(shadow, from, to)| Writer {
            shadow: Some(shadow.clone()),
            from: *from,
            to: *to,
            copy: true,
        })
    }

    /// Before its landing puts anything into title memory: what title memory
    /// holds where its fills read ([`late`]), the fills on the card first.
    pub(super) fn before_landing(&mut self) {
        let fills = self.sent.iter().map(|&(src, len, _)| (src, len));
        self.own.before.take(fills.chain(self.cpu.iter().map(|&(_, src, len)| (src, len))));
    }

    /// The places its fills read (from, to).
    fn places(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let cpu = self.cpu.iter().map(|&(_, src, len)| (src, src + len));
        self.sent.iter().map(|&(src, len, _)| (src, src + len)).chain(cpu)
    }

    /// The submission has run and landed: the list and its buffer are free.
    /// `landing`: what its landing put into title memory over the fills
    /// (`None`: not known); `did`: what its prepare did in title memory
    /// ([`Prepared`]); `ahead`: a flight landed ahead of it in the same
    /// landing; `number`: its number among the submissions; `behind`: what
    /// follows it in the same landing.
    pub(super) fn landed(self, landing: Option<&Landing>, did: &Prepared, ahead: bool, number: u64, behind: &[Late]) {
        {
            let cards = self.sent.len();
            // The flights in the line, for the fills of this landing: taken
            // again only when another has joined it.
            let line_then: std::cell::RefCell<(u64, Vec<(u64, Arc<Prepared>)>)> = Default::default();
            let quiet = |src: usize, len: usize, read: &mut dyn FnMut()| UNDER_WAY.quiet(src, src + len, read);
            // Held from reading a fill's bytes now to having taken what tells
            // what wrote them: no copy of the submission being prepared is
            // begun meanwhile, none under way is over the fill or the sources
            // ([`Preparing`]).
            let hold = |i: usize, src: usize, len: usize| {
                let at = self.stands(i);
                // (Off, as before: every change under a copy of its own
                // ahead of the fill keeps it from later.)
                let spares = late::spares_later();
                let sources = if spares { self.sources(did, src, src + len, at) } else { Vec::new() };
                let mut apart = vec![(src, src + len)];
                apart.extend(sources.iter().map(|s| (s.from, s.from + s.len)));
                Held { state: UNDER_WAY.hold(&apart), at, spares, sources }
            };
            // What wrote fill `i` (the fills on the card first) of `src`,
            // which read `read` and holds `now` ([`late::class`]); the copies
            // are looked for only where the landing alone does not explain it.
            let see = |held: Held, i: usize, src: usize, read: &[u8], now: &[u8]| {
                let Held { state, at, spares, mut sources } = held;
                let Some(landing) = landing else {
                    return late::Seen::title();
                };
                let (from, to) = (src, src + read.len());
                // Under the lock only what must be of one moment with the
                // bytes read now: the sources, what the submission being
                // prepared did over the fill so far, and which flights are in
                // the line.
                for source in &mut sources {
                    source.read();
                }
                let preparing = state.under_way.as_ref().map(|u| u.cut(from, to));
                let joined = state.joined;
                drop(state);
                #[cfg(test)]
                hook::at(hook::At::Told);
                let before = self.own.before.of(i, read.len());
                let put = landing.over(from, to);
                let mut class = late::class(src, read, before, now, &put, &Over::default(), ahead);
                // (Own and Ahead here: what the landing put in explains it.)
                if !matches!(class, late::Class::Own | late::Class::Ahead) {
                    let mut line_then = line_then.borrow_mut();
                    if line_then.0 != joined {
                        *line_then = (joined, in_line(&line().line, joined));
                    }
                    let mut copies = self.copied_over(did, number, behind, &line_then.1, preparing.as_ref(), from, to, at, &sources);
                    if !spares {
                        (copies.held, copies.moved) = (Vec::new(), Vec::new());
                    }
                    if !copies.own.is_empty() || !copies.later.is_empty() {
                        class = late::class(src, read, before, now, &put, &copies, ahead);
                    }
                    if class == late::Class::Copy
                        && let Some(before) = before
                    {
                        // (What class() asked the chain with: with a flight ahead,
                        // nothing the landing put in.)
                        late::tell_copy(&late::Fill { src, read, before, now, number, at }, late::chain_put(&put, ahead), &copies);
                    }
                }
                late::Seen {
                    class,
                    before: before.map(|b| late::differing(read, b)),
                    landed: before.map(|b| late::differing(b, now)),
                }
            };
            let beside = late::Beside { quiet: &quiet, hold: &hold, see: &see };
            if let Some(back) = &self.own.back {
                late::landed(&self.sent, back, &beside);
            }
            late::landed_cpu(&self.cpu, cards, &beside);
        }
        // The host copies its steps held go; its commands stay until the
        // next use resets it.
        drop(std::mem::take(&mut *self.own.list.deferred()));
        POOL.lock().unwrap_or_else(|e| e.into_inner()).push(self.own);
    }

    /// Where fill `i` (those on the card first) stands in the submission's
    /// order.
    fn stands(&self, i: usize) -> Option<InOrder> {
        match i.checked_sub(self.sent.len()) {
            None => self.sent_at.get(i).copied(),
            Some(i) => self.cpu_at.get(i).copied(),
        }
    }

    /// The sources of the copies of its own (`did`) ahead of a fill of
    /// `[from, to)` that stands at `at`, as far as what they read there was
    /// kept: where each read what it put over the fill, not read again yet
    /// ([`Source::read`]).
    fn sources(&self, did: &Prepared, from: usize, to: usize, at: Option<InOrder>) -> Vec<Source> {
        let mut sources = Vec::new();
        let Some(at) = at.filter(|_| did.copied.from.iter().any(Option::is_some)) else {
            return sources;
        };
        did.over(from, to, &mut |copy, (dst, end)| {
            if copy <= at
                && let Some((src, _)) = did.copied.source_of(copy, dst, end - dst)
            {
                let (a, b) = (dst.max(from), end.min(to));
                sources.push(Source { copy, from: src + a - dst, len: b - a, now: None });
            }
        });
        sources
    }

    /// What the copies ours do in title memory on the CPU when their
    /// submission is prepared put over `[from, to)`, told apart by whose
    /// they are ([`Over`]), for a fill that stands at `at` in the
    /// submission's order. This submission's (number `number`, its prepare
    /// `did`): the copies it left to the CPU (a copy at its place counts
    /// wherever it was done); those ahead of the fill are its own
    /// ([`late::Class::Copy`]), those after it count with the later ones.
    /// Those of submissions sent after it ([`late::Class::Later`]): the
    /// flights that follow it in its landing (`behind`), those still in the
    /// line when title memory at the fill was read (`line`, [`in_line`]), and
    /// the submission being prepared then, as far as it got (`preparing`:
    /// what it did over the place, [`UnderWay::cut`]). `sources`: what
    /// [`Taken::sources`] gave of the place, read at that moment too. Each
    /// copy is named in [`Over::named`] too.
    ///
    /// Why a copy of its own after the fill is as a later one: on the console
    /// a list's commands run in order, so such a copy runs on the card after
    /// the draw that reads what the fill read, and the draw rightly read the
    /// bytes from before it; ours does it on the CPU after the fill read
    /// ([`InOrder`]). As for a later one, what it found and left is kept
    /// ([`Copied`]) and must make the chain [`late::Class::Later`] asks for.
    /// Where the fill stands is not known (`at` is `None`), all count as
    /// ahead of it, as before.
    ///
    /// Each submission's copies are what its own prepare did, kept with it
    /// ([`Prepared`]), never its lists as they are now: so a list a
    /// submission names twice gives both of its runs, in order, and the
    /// chain goes in the order the copies were done (this submission's
    /// after the fill, then the flights in their order, then the one being
    /// prepared: each prepare began after the one before was in the line).
    /// A prepare that was not kept makes nothing later ([`Over::unknown`]).
    ///
    /// Why these are all sent after it: a flight joins the end of the line
    /// when it is sent, under the submission lock its number is counted
    /// under, and the thread that lands, this one, takes flights off the
    /// front only, and none while it compares; what is in the line now came
    /// after this one, which was taken off it;
    /// the one being prepared is numbered after all of those ([`Preparing`]).
    /// A flight that is not (its number not above this one's) counts as the
    /// submission's own all the same: its copies are then not known to come
    /// after this one's fills on the card.
    #[allow(clippy::too_many_arguments)]
    fn copied_over<'a>(
        &self,
        did: &'a Prepared,
        number: u64,
        behind: &'a [Late],
        line: &'a [(u64, Arc<Prepared>)],
        preparing: Option<&'a UnderWay>,
        from: usize,
        to: usize,
        at: Option<InOrder>,
        sources: &[Source],
    ) -> Over<'a> {
        let (mut own, mut later, mut named) = (Vec::new(), Vec::new(), Vec::new());
        let mut over = Over { unknown: !did.kept, ..Over::default() };
        let after = |copy: InOrder| at.is_some_and(|at| copy > at);
        // Byte by byte of the place, what the copies of its own ahead of the
        // fill and those of flights not sent after it leave of a change under
        // them ([`Over::held`]): 0 none over it, 1 all of them final, 2 one
        // whose source is not known, 3 one whose source changed since (or
        // cannot be read now); the most of them. Only where it is known where
        // the fill stands and what the copies read was kept at all.
        //
        // A source that a copy standing before that one writes into is not
        // known either: on the console that copy runs on the card first, and
        // a late write of the title to its own source would come through it;
        // ours read its source at the prepare (so with a flight not sent
        // after this one, or the one being prepared if it were not).
        let fed = |copy: InOrder, (a, b): (usize, usize)| {
            let into = |did: &Prepared, before: &dyn Fn(InOrder) -> bool| {
                did.copies.iter().any(|&(dst, len, at)| before(at) && meet((dst, dst + len), (a, b)))
            };
            let in_behind = behind.iter().filter_map(|item| match item {
                Late::Run(f) => Some((f.number, &f.did)),
                _ => None,
            });
            let in_line = line.iter().map(|(n, did)| (*n, did));
            // (Of the one being prepared only what it did over the place is
            // here: were it not sent after this one, nothing would be known.)
            into(did, &|at| at < copy)
                || in_behind.chain(in_line).any(|(n, d)| n <= number && into(d, &|_| true))
                || preparing.is_some_and(|p| p.number <= number)
        };
        let mut marks = vec![0u8; if at.is_some() && did.copied.from.iter().any(Option::is_some) { to - from } else { 0 }];
        let mark = |marks: &mut [u8], (a, b): (usize, usize), value: u8| {
            if !marks.is_empty() {
                for m in &mut marks[a.max(from) - from..b.min(to) - from] {
                    *m = (*m).max(value);
                }
            }
        };
        did.over(from, to, &mut |copy, range| {
            let whose = if after(copy) { Whose::After } else { Whose::Ahead };
            if whose == Whose::After { later.push(range) } else { own.push(range) }
            named.push(Named { number, at: copy, whose, from: range.0, to: range.1, chained: false });
            if whose == Whose::Ahead {
                let (dst, len) = (range.0, range.1 - range.0);
                // What its source holds now where it read what it put over
                // the place, beside what it read there at the prepare.
                let (a, b) = (dst.max(from), (dst + len).min(to));
                let source = did.copied.source_of(copy, dst, len);
                let source = source.filter(|&(src, _)| !fed(copy, (src + a - dst, src + b - dst))).and_then(|(_, read)| {
                    let now = sources.iter().find(|s| s.copy == copy)?;
                    Some((now.now.as_deref(), &read[a - dst..b - dst]))
                });
                match source {
                    None => mark(&mut marks, range, 2),
                    Some((None, _)) => mark(&mut marks, range, 3),
                    Some((Some(now), read)) => {
                        mark(&mut marks, range, 1);
                        if now != read && !marks.is_empty() {
                            for k in (0..now.len()).filter(|&k| now[k] != read[k]) {
                                marks[a + k - from] = 3;
                            }
                        }
                    }
                }
            }
        });
        if at.is_some() {
            did.copied.over(from, to, &after, number, &mut over);
        }
        // Another submission's prepare, of number `n`; `whose`: what it is
        // if it was sent after this one.
        let mut other = |n: u64, did: &'a Prepared, whose: Whose| {
            let sent_after = n > number;
            over.unknown |= !did.kept;
            let (found, whose) = if sent_after { (&mut later, whose) } else { (&mut own, Whose::NotAfter) };
            did.over(from, to, &mut |copy, range| {
                found.push(range);
                named.push(Named { number: n, at: copy, whose, from: range.0, to: range.1, chained: false });
                // (Counted as its own, its source not known.)
                if !sent_after {
                    mark(&mut marks, range, 2);
                }
            });
            if sent_after {
                did.copied.over(from, to, &|_| true, n, &mut over);
            }
        };
        for item in behind {
            if let Late::Run(f) = item {
                other(f.number, &f.did, Whose::Later);
            }
        }
        for (n, did) in line {
            other(*n, did, Whose::Later);
        }
        // The newest of all: its copies so far came after every flight's.
        if let Some(p) = preparing {
            other(p.number, &p.did, Whose::Preparing);
        }
        // (Both in the order the copies were done, and each of `by` is of
        // `named`.)
        let mut by = over.by.iter().peekable();
        for n in &mut named {
            n.chained = by.next_if_eq(&&(n.number, n.at)).is_some();
        }
        join_ranges(&mut over.own, own);
        join_ranges(&mut over.later, later);
        over.named = named;
        let runs = |value: u8| {
            let mut runs: Vec<(usize, usize)> = Vec::new();
            for (k, _) in marks.iter().enumerate().filter(|m| *m.1 == value) {
                match runs.last_mut() {
                    Some(last) if last.1 == from + k => last.1 += 1,
                    _ => runs.push((from + k, from + k + 1)),
                }
            }
            runs
        };
        // All or nothing over the fill: a late write of the title to a source
        // that changed, or that is not known, may lie under a byte of the
        // fill that did not change, and the fill read wrong all the same (on
        // the console the copy would have brought it before the fill read).
        let all = !marks.iter().any(|&m| m >= 2);
        (over.held, over.moved) = (if all { runs(1) } else { Vec::new() }, runs(3));
        over
    }
}

/// What the compare of a fill holds from reading title memory there
/// ([`Preparing::hold`]), and what it asks for then: where the fill stands,
/// whether later copies are spared ([`late::spares_later`]), and the sources
/// to read.
struct Held<'a> {
    state: std::sync::MutexGuard<'a, State>,
    at: Option<InOrder>,
    spares: bool,
    sources: Vec<Source>,
}

/// Where a copy (which stands at `copy`) read what it put over a fill's
/// place ([`Taken::sources`]).
struct Source {
    copy: InOrder,
    from: usize,
    len: usize,
    /// What it holds at the compare (`None`: not readable).
    now: Option<Vec<u8>>,
}

impl Source {
    /// Reads what it holds now.
    fn read(&mut self) {
        let mut now = vec![0u8; self.len];
        self.now = read_into(self.from as *const u8, &mut now).then_some(now);
    }
}

/// The flights of `line` that had joined it when number `joined` had, as the
/// last ([`State::joined`]): their numbers and what their prepares did.
fn in_line(line: &[Late], joined: u64) -> Vec<(u64, Arc<Prepared>)> {
    let flights = line.iter().filter_map(|item| if let Late::Run(f) = item { Some(f) } else { None });
    flights.filter(|f| f.number <= joined).map(|f| (f.number, f.did.clone())).collect()
}

/// What a submission's prepare did in title memory on the CPU, kept with it
/// for the compare of a submission card steps took ([`Taken::copied_over`]):
/// where each copy wrote (those card steps took off it left out, every copy
/// at its place in), where it stands in the submission's order
/// ([`InOrder`]: the list's place among the submission's lists, each place
/// of a list named twice apart), and what they found and left ([`Copied`]),
/// in the order they were done. Kept while [`records`] says so, by the
/// submitting thread in [`UNDER_WAY`] while it is built (where a landing
/// reads it meanwhile) and then with its flight; taken from [`SPARE`], so
/// that the buffers of one submission serve the next ones.
///
/// Why not read what the lists hold at the landing: a list run twice in a
/// submission holds what it found and left the second time only, and the
/// compare took it once for each time it was named; and what a list holds
/// is what it was recorded with last, which is not by itself what this
/// submission did.
#[derive(Default, Clone)]
pub(super) struct Prepared {
    /// Whether it was kept; else nothing is known of its copies.
    kept: bool,
    /// Destination, length, where it stands: each copy, in the order done.
    copies: Vec<(usize, usize, InOrder)>,
    copied: Copied,
    /// Where copies write whose sources are kept too ([`keeps_sources`]), in
    /// order, joined.
    sources: Vec<(usize, usize)>,
}

/// Buffers of [`Prepared`] whose submission has landed, for the next ones.
static SPARE: Mutex<Vec<Prepared>> = Mutex::new(Vec::new());

impl Prepared {
    /// For a submission about to be prepared: kept if `kept`
    /// ([`records`]), in buffers of one that landed if there is one; what
    /// its copies over `sources` read from their sources too
    /// ([`keeps_sources`]).
    pub(super) fn take(kept: bool, sources: Vec<(usize, usize)>) -> Prepared {
        if !kept {
            return Prepared::default();
        }
        let mut did = SPARE.lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap_or_default();
        did.copies.clear();
        did.copied.clear();
        did.sources = sources;
        did.kept = true;
        did
    }

    /// Its submission has landed: its buffers serve another one, if they
    /// are not too big to hold on to (a few are enough: one a flight) and
    /// nothing else looks at them.
    pub(super) fn landed(did: Arc<Prepared>) {
        if let Some(did) = Arc::into_inner(did) {
            Prepared::give(did);
        }
    }

    /// [`Prepared::landed`] of one no flight holds.
    pub(super) fn give(did: Prepared) {
        if !did.kept || did.copied.bytes.capacity() > 2 * COPIED_MOST || did.copied.read.capacity() > 2 * COPIED_MOST {
            return;
        }
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        if spare.len() < 16 {
            spare.push(did);
        }
    }

    /// The next list of the submission begins: the bound of one list's
    /// prepare starts again ([`COPIED_MOST`]).
    pub(super) fn list(&mut self) {
        self.copied.list();
    }

    /// A copy that stands at `at`, of `len` bytes to `dst`, was done; `one`
    /// is what was kept of it.
    fn did(&mut self, at: InOrder, dst: usize, len: usize, one: &Copied) {
        self.copies.push((dst, len, at));
        self.copied.append(one);
    }

    /// What is to be kept of a copy of `len` bytes to `dst`.
    fn keeps(&self, dst: usize, len: usize) -> Keeps {
        Keeps { found: self.copied.room(len), sources: touches(&self.sources, dst, dst + len) }
    }

    /// Into `found`: where each copy that writes over `[from, to)` stands,
    /// and its destination.
    fn over(&self, from: usize, to: usize, found: &mut dyn FnMut(InOrder, (usize, usize))) {
        for &(dst, len, at) in &self.copies {
            if meet((dst, dst + len), (from, to)) {
                found(at, (dst, dst + len));
            }
        }
    }
}

/// What is kept of a copy ([`Prepared::keeps`]): what it finds and leaves
/// ([`Copied::found`]), what it reads from its source ([`Copied::reads`]).
#[derive(Clone, Copy)]
struct Keeps {
    found: bool,
    sources: bool,
}

/// A submission's prepare while it is under way, where the compare of a
/// landing reads it ([`UNDER_WAY`]): its number, and what it did so far
/// ([`Prepared`]).
///
/// Why: the thread that lands does so without the submission lock, while the
/// submitting thread prepares the next submission. Part way through, that one
/// has done some of its copies in title memory, but its flight is not in the
/// line yet; a compare then took what they put over a fill for a write while
/// the landing was under way (run t18u: two fills meanwhile, "0 bytes before
/// its landing, 195 by it", the same fills later in t18t).
pub(super) struct UnderWay {
    number: u64,
    did: Prepared,
}

impl UnderWay {
    /// Of it what its copies so far did over `[from, to)`.
    fn cut(&self, from: usize, to: usize) -> UnderWay {
        let did = Prepared {
            kept: self.did.kept,
            copies: self.did.copies.iter().copied().filter(|&(dst, len, _)| meet((dst, dst + len), (from, to))).collect(),
            copied: self.did.copied.cut(from, to),
            sources: Vec::new(),
        };
        UnderWay { number: self.number, did }
    }
}

/// [`UnderWay`] behind its lock, with the copy it does now. The submitting
/// thread takes the lock when a copy in title memory begins (noting where it
/// writes) and when it is done, for its record ([`Preparing::copy`]), not
/// across the copy (which may wait for a change of mapping, up to seconds);
/// the compare of a landing only for a fill that differs, or that a copy may
/// have been done over while it was read ([`Preparing::quiet`], which takes
/// no lock), and then only to read title memory there and to take what it
/// needs of the record ([`Taken::landed`]); and the submission takes it to
/// join the line ([`Preparing::join_line`]).
///
/// What that gives, for a fill read again under the lock while a submission P
/// is prepared (tests `a_copy_of_a_submission_being_prepared_is_seen_by_a_landing`,
/// `a_compare_waits_for_a_copy_under_way_over_its_fill`):
/// - Every copy P did before that read over the fill is in the record the
///   compare takes, in the order done, and none that it did after. A copy
///   begins and ends under the lock: noted ([`State::busy`]) before its first
///   byte, recorded under the same hold that takes the note away after its
///   last. The compare holds the lock, with no noted copy over the fill
///   ([`Preparing::hold`] waits for one that is), from before its read to
///   after it has cut the record. So a copy over the fill has either ended
///   before that hold, and is in the record whole, and wrote nothing since;
///   or begins after it, and wrote nothing before the read was done, nor is
///   in the record. One noted during the hold lies elsewhere: what it puts
///   is not in what was read, and it is recorded later (the cut takes only
///   what is over the fill). A copy after that read does not matter: what
///   title memory holds then is not compared.
/// - The same for the sources that the compare reads under that hold
///   ([`Taken::sources`]): no noted copy is over them either.
/// - P is in one of the two places the compare looks, never in both nor in
///   neither: it leaves the slot and joins the line under this lock and the
///   line's together, counted in [`State::joined`] under this one; the
///   compare takes the slot and that number under one hold, and of the line,
///   which it looks at after it, only the flights numbered up to it
///   ([`in_line`]). One that joined before the hold is among those (flights
///   join in the order of their numbers, and only the thread that lands,
///   which is the one that compares, takes any out of the line); P, if it
///   joins after, is not. What a flight's prepare did is not changed once it
///   is in the line (it is shared, and read without either lock).
/// - P's number is above every flight in the air and being landed: it is
///   taken from [`super::STARTED`] under the submission lock, which every
///   flight was numbered under and joined the line under before it was let
///   go. So its copies count as a later submission's.
///
/// A fill found equal without the lock: [`late`]'s `look`, with what
/// [`Preparing::quiet`] says.
///
/// So no copy waits while what wrote a fill is told (milliseconds a fill in
/// run t18ac, all under the lock, where the copies of a frame took 1.6 ms, or
/// 66 and more): a compare waits for a copy only if that writes over a fill
/// that is to be read again, a copy for a compare only while one such fill
/// is read and the record cut.
///
/// The order of the locks: the submission lock, then this, then the line's
/// (never the other way; the compare takes the line's after it let this one
/// go). The thread that lands never takes the submission lock; while a copy
/// is noted the submitting thread holds no lock of these, and takes none but
/// those of the write watch, which wait for none of these; so a compare that
/// waits for it waits only for the copy. A gate (`gate::make`) takes the
/// line's lock and, apart, its own, never this.
#[derive(Default)]
pub(super) struct Preparing {
    state: Mutex<State>,
    /// A noted copy is done.
    done: std::sync::Condvar,
    /// How often a copy was noted or done: odd while one is under way.
    turns: std::sync::atomic::AtomicU64,
    /// Where the copy under way writes, or the last one did ([`State::busy`]
    /// for who looks without the lock).
    place: [std::sync::atomic::AtomicUsize; 2],
}

/// What [`Preparing`] holds.
#[derive(Default)]
pub(super) struct State {
    under_way: Option<UnderWay>,
    /// Where the copy of `under_way` that is done now writes.
    busy: Option<(usize, usize)>,
    /// Compares that wait for it.
    waiting: u32,
    /// The number of the last submission that joined the line.
    joined: u64,
}

/// The submission being prepared ([`Preparing`]). Only one at a time: under
/// the submission lock.
pub(super) static UNDER_WAY: Preparing = Preparing {
    state: Mutex::new(State { under_way: None, busy: None, waiting: 0, joined: 0 }),
    done: std::sync::Condvar::new(),
    turns: std::sync::atomic::AtomicU64::new(0),
    place: [const { std::sync::atomic::AtomicUsize::new(0) }; 2],
};

/// A copy noted as under way ([`Preparing::note`]), until it is recorded
/// ([`Busy::done`]), or dropped without (nothing is recorded of it).
struct Busy<'a>(&'a Preparing);

impl Busy<'_> {
    /// The copy is done: `record` puts it into the record, in the hold of the
    /// lock that takes the note away.
    fn done(self, record: impl FnOnce(&mut UnderWay)) {
        let mut state = self.0.lock();
        if let Some(u) = state.under_way.as_mut() {
            record(u);
        }
        self.0.over(&mut state);
        drop(state);
        std::mem::forget(self);
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.over(&mut self.0.lock());
    }
}

impl Preparing {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        #[cfg(test)]
        LOCKED.set(LOCKED.get() + 1);
        crate::blocked::lock(&self.state, crate::blocked::Lane::CardSteps)
    }

    /// The lock, with no copy under way over any of `ranges`: one that is, is
    /// waited for.
    fn hold(&self, ranges: &[(usize, usize)]) -> std::sync::MutexGuard<'_, State> {
        let mut state = self.lock();
        while state.busy.is_some_and(|busy| ranges.iter().any(|&r| meet(busy, r))) {
            state.waiting += 1;
            #[cfg(test)]
            hook::at(hook::At::Waits);
            #[cfg(feature = "diagnostics")]
            let (waits, _part) = (std::time::Instant::now(), crate::blocked::part(crate::blocked::Part::Lock));
            state = self.done.wait(state).unwrap_or_else(|e| e.into_inner());
            #[cfg(feature = "diagnostics")]
            crate::blocked::lane_ns(crate::blocked::Lane::CardSteps, waits.elapsed().as_nanos() as u64);
            state.waiting -= 1;
        }
        state
    }

    /// Does `read`, and whether no copy was under way over `[from, to)` from
    /// before it to after it (if one is, `read` is not done; where that is
    /// not known, it is taken for one). Takes no lock.
    ///
    /// Why that is so: a copy is counted in `turns` when it is noted, before
    /// its first byte, and again when it is recorded, after its last; where
    /// it writes is put in `place` before the first count, after the second
    /// of the copy before it. Only one is under way at a time. If the count
    /// is even and the same after the read, none was under way, and none
    /// began. If it is odd and the same, one was, all the time, and what
    /// `place` said meanwhile was where that one writes (it is put there anew
    /// only after the count went on): apart from `[from, to)`, so nothing it
    /// wrote is in what was read. (The fences keep the read between the two
    /// looks, and a copy's bytes between its two counts: were a byte of a
    /// copy read that began after the first look, the second would see it
    /// counted.)
    fn quiet(&self, from: usize, to: usize, read: &mut dyn FnMut()) -> bool {
        let began = self.turns.load(Ordering::SeqCst);
        if !began.is_multiple_of(2) {
            let place = (self.place[0].load(Ordering::SeqCst), self.place[1].load(Ordering::SeqCst));
            if meet(place, (from, to)) {
                return false;
            }
        }
        std::sync::atomic::fence(Ordering::SeqCst);
        read();
        std::sync::atomic::fence(Ordering::SeqCst);
        self.turns.load(Ordering::SeqCst) == began
    }

    /// The copy under way is no more: its note goes, who waits for it is
    /// told.
    fn over(&self, state: &mut State) {
        std::sync::atomic::fence(Ordering::SeqCst);
        state.busy = None;
        self.turns.fetch_add(1, Ordering::SeqCst);
        if state.waiting > 0 {
            self.done.notify_all();
        }
    }

    /// A copy into `[dst, dst + len)` begins: noted, if a prepare is kept
    /// here, until what is given is done; and what is to be kept of it.
    fn note(&self, dst: usize, len: usize) -> Option<(Busy<'_>, Keeps)> {
        let mut state = self.lock();
        let keeps = state.under_way.as_ref()?.did.keeps(dst, len);
        state.busy = Some((dst, dst + len));
        self.place[0].store(dst, Ordering::SeqCst);
        self.place[1].store(dst + len, Ordering::SeqCst);
        self.turns.fetch_add(1, Ordering::SeqCst);
        std::sync::atomic::fence(Ordering::SeqCst);
        Some((Busy(self), keeps))
    }

    /// Submission `number` begins its prepare, kept in `did` if that is kept
    /// ([`records`]; else nothing is put here, and no compare runs while it
    /// is prepared: one only runs for a flight card steps took, which is in
    /// the line or being landed when [`records`] is asked).
    pub(super) fn begin(&self, number: u64, did: Prepared) {
        if !did.kept {
            return;
        }
        let old = self.lock().under_way.replace(UnderWay { number, did });
        if let Some(old) = old {
            Prepared::give(old.did);
        }
    }

    /// What submission `number` did, taken out (nothing kept if it is not
    /// the one here).
    fn take(state: &mut State, number: u64) -> Prepared {
        match state.under_way.take_if(|u| u.number == number) {
            Some(u) => u.did,
            None => Prepared::default(),
        }
    }

    /// The prepare of submission `number` is over without a flight (it is
    /// waited for): what it did is let go.
    pub(super) fn end(&self, number: u64) {
        let did = Preparing::take(&mut self.lock(), number);
        Prepared::give(did);
    }

    /// Submission `number` joins the line: `join` puts its flight there, with
    /// what its prepare did, under the line's lock and while this one is held
    /// (never in neither, never in both: [`State::joined`]).
    pub(super) fn join_line<R>(&self, number: u64, join: impl FnOnce(Prepared) -> R) -> R {
        let mut state = self.lock();
        let did = Preparing::take(&mut state, number);
        state.joined = number;
        join(did)
    }

    /// [`Prepared::list`].
    pub(super) fn list(&self) {
        if let Some(u) = self.lock().under_way.as_mut() {
            u.did.list();
        }
    }

    /// A copy that stands at `at` of `len` bytes from `src` to `dst`:
    /// `copy` does it, noted as under way meanwhile, and what it found and
    /// left there is recorded once it is done, and what it read from its
    /// source where that is kept ([`Copied`]).
    pub(super) fn copy(&self, at: InOrder, dst: usize, src: usize, len: usize, copy: impl FnOnce()) {
        match self.note(dst, len) {
            Some((busy, keeps)) => ONE.with_borrow_mut(|one| {
                #[cfg(test)]
                hook::at(hook::At::Noted);
                one.only(keeps);
                if keeps.found {
                    one.found(at, dst, len);
                    one.reads(src);
                }
                copy();
                one.wrote(dst, len);
                busy.done(|u| u.did.did(at, dst, len, one));
            }),
            None => copy(),
        }
        #[cfg(test)]
        hook::at(hook::At::Copied);
    }

    /// A copy at its place that stands at `at`, of `len` bytes from `src`
    /// to `dst`: `prepare` does it (in title memory where it is `free`, else
    /// it writes none of that) and gives what it put there, which is kept, as
    /// what it read from its source where that is ([`Copied::put`]).
    pub(super) fn placed(
        &self,
        at: InOrder,
        dst: usize,
        src: usize,
        len: usize,
        free: bool,
        prepare: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        if !free {
            // (What it finds is not known: it is done at its landing.)
            if let Some(u) = self.lock().under_way.as_mut() {
                u.did.copies.push((dst, len, at));
            }
            return prepare();
        }
        let Some((busy, keeps)) = self.note(dst, len) else {
            return prepare();
        };
        ONE.with_borrow_mut(|one| {
            one.only(keeps);
            if keeps.found {
                one.found(at, dst, len);
            }
            let bytes = prepare();
            if let Some(bytes) = &bytes {
                one.put(dst, bytes, Some(src));
            }
            one.drop_next();
            busy.done(|u| u.did.did(at, dst, len, one));
            bytes
        })
    }
}

thread_local! {
    /// What is kept of the copy a thread does now, until it is recorded
    /// ([`Preparing::copy`]).
    static ONE: std::cell::RefCell<Copied> = std::cell::RefCell::default();
}

#[cfg(test)]
thread_local! {
    /// How often this thread took a [`Preparing`]'s lock.
    static LOCKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Tests: places where a test holds a thread still, to land a submission
/// while another is part way through its prepare.
#[cfg(test)]
pub(super) mod hook {
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(in crate::host) enum At {
        /// A copy of a prepare was noted as under way
        /// ([`super::Preparing::copy`]) and is about to be done, no lock held.
        Noted,
        /// A copy of a prepare was done and recorded, no lock held.
        Copied,
        /// A compare is about to take the lock for a fill that differs, or
        /// that may be copied over now (`late::look`).
        Differs,
        /// A compare read title memory at a fill, found it differs, and is
        /// about to tell what wrote it, still holding what it held for the
        /// read (`late::look`).
        Read,
        /// It has taken what it needs under the lock, and let it go
        /// ([`super::Taken::landed`]).
        Told,
        /// A compare is about to wait for a copy under way over its fill
        /// ([`super::Preparing::hold`]), the lock held.
        Waits,
        /// Whether a submission waits is decided, and how its fills are
        /// answered (`Host::submit`); the submission lock is held.
        Decided,
        /// The title bytes told of are taken, those that go up not yet
        /// (`Host::submit`).
        SendsTaken,
    }

    type Hook = Arc<dyn Fn(At) + Send + Sync>;

    static HOOK: Mutex<Option<Hook>> = Mutex::new(None);

    /// From now on `hook` is called at each place (`None`: nothing is).
    pub(in crate::host) fn set(hook: Option<Hook>) {
        *HOOK.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    pub(in crate::host) fn at(at: At) {
        let hook = HOOK.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hook) = hook {
            hook(at);
        }
    }
}

/// The most bytes [`Copied`] keeps of one list's prepare, and of one copy
/// (each twice: what it found, what it left): the constant buffers found
/// written again are 32 bytes to 32 KiB, the copies into them as long or
/// shorter; a longer copy is not kept, and what it changed is not taken for
/// [`late::Class::Later`].
const COPIED_MOST: usize = 1 << 20;
const COPIED_ONE: usize = 64 << 10;

/// What the copies of a submission found in title memory on the CPU and put
/// there when it was prepared ([`late::Class::Later`], [`Prepared`]): read
/// from title memory right before each copy and right after it (a copy's
/// destination may not be all there), in the order they were done. With
/// [`Copied::sources`], what each read from its source too.
///
/// What a copy found tells a write of the title between a fill and the copy
/// from the copy: the copy writes over it, and title memory no longer has
/// it at the compare. What a copy ahead of a fill read from its source tells
/// whether that source changed after it ([`Taken::copied_over`]): if not,
/// what it put over the fill was final.
#[derive(Default, Clone)]
pub(super) struct Copied {
    /// For each copy kept: what it found, then what it left.
    bytes: Vec<u8>,
    /// Destination, length, where its bytes are in `bytes`, where it stands
    /// in the submission's order (the submission's own copies after a fill
    /// count as later ones, [`Taken::copied_over`]).
    at: Vec<(usize, usize, usize, InOrder)>,
    /// For each of `at`: its source and where what it read there is in
    /// `read` (`None`: not kept, or not the same before the copy and after
    /// it).
    from: Vec<Option<(usize, usize)>>,
    /// What the copies read from their sources, as `from` says.
    read: Vec<u8>,
    /// Whether what a copy reads from its source is kept ([`Copied::only`]).
    sources: bool,
    /// The copy about to be done ([`Copied::found`]): destination, length,
    /// where what it found is in `bytes`, where it stands.
    next: Option<(usize, usize, usize, InOrder)>,
    /// Its source and where what it read there is in `read`
    /// ([`Copied::reads`]).
    next_from: Option<(usize, usize)>,
    /// Where the bytes of the list being prepared begin in `bytes`.
    list_from: usize,
}

impl Copied {
    /// Nothing kept yet, of one copy, of which `keeps` is to be.
    fn only(&mut self, keeps: Keeps) {
        self.clear();
        self.sources = keeps.sources;
    }

    /// Whether there is room for a copy of `len` bytes within the bounds.
    fn room(&self, len: usize) -> bool {
        len > 0 && len <= COPIED_ONE && self.bytes.len() - self.list_from + 2 * len <= 2 * COPIED_MOST
    }

    /// The copies kept in `other`, after those here.
    fn append(&mut self, other: &Copied) {
        let (bytes, read) = (self.bytes.len(), self.read.len());
        self.at.extend(other.at.iter().map(|&(dst, len, at, stands)| (dst, len, at + bytes, stands)));
        self.from.extend(other.from.iter().map(|from| from.map(|(src, at)| (src, at + read))));
        self.bytes.extend_from_slice(&other.bytes);
        self.read.extend_from_slice(&other.read);
    }

    /// Of these copies what they found and left over `[from, to)`, cut to it
    /// (not what they read from their sources).
    fn cut(&self, from: usize, to: usize) -> Copied {
        let mut cut = Copied::default();
        for &(dst, len, at, stands) in &self.at {
            let (a, b) = (dst.max(from), (dst + len).min(to));
            if a < b {
                cut.at.push((a, b - a, cut.bytes.len(), stands));
                cut.from.push(None);
                for at in [at + a - dst, at + len + a - dst] {
                    cut.bytes.extend_from_slice(&self.bytes[at..at + b - a]);
                }
            }
        }
        cut
    }

    /// Nothing kept, the buffers kept.
    fn clear(&mut self) {
        self.bytes.clear();
        self.at.clear();
        self.from.clear();
        self.read.clear();
        self.next = None;
        self.next_from = None;
        self.list_from = 0;
    }

    /// The next list begins ([`Prepared::list`]).
    fn list(&mut self) {
        self.drop_next();
        self.list_from = self.bytes.len();
    }

    /// A copy that stands at `at` is about to put `len` bytes at `dst`:
    /// what title memory holds there is kept, within the bounds, for
    /// [`Copied::wrote`] or [`Copied::put`] once it is done.
    pub(super) fn found(&mut self, at: InOrder, dst: usize, len: usize) {
        self.drop_next();
        if !self.room(len) {
            return;
        }
        let from = self.bytes.len();
        self.bytes.resize(from + len, 0);
        if read_into(dst as *const u8, &mut self.bytes[from..]) {
            self.next = Some((dst, len, from, at));
        } else {
            self.bytes.truncate(from);
        }
    }

    /// The copy [`Copied::found`] was told of reads `src`: what title memory
    /// holds there is kept too, if sources are kept; [`Copied::wrote`] keeps
    /// it only if it is the same after the copy. (Within the bounds of what
    /// it found: no longer than that, of a copy whose found is kept.)
    fn reads(&mut self, src: usize) {
        let Some((_, len, _, _)) = self.next else {
            return;
        };
        if !self.sources {
            return;
        }
        let from = self.read.len();
        self.read.resize(from + len, 0);
        if read_into(src as *const u8, &mut self.read[from..]) {
            self.next_from = Some((src, from));
        } else {
            self.read.truncate(from);
        }
    }

    /// What [`Copied::found`] kept of a copy that was not done after all.
    fn drop_next(&mut self) {
        if let Some((_, _, at, _)) = self.next.take() {
            self.bytes.truncate(at);
        }
        self.drop_next_from();
    }

    /// What [`Copied::reads`] kept of the copy about to be done.
    fn drop_next_from(&mut self) {
        if let Some((_, at)) = self.next_from.take() {
            self.read.truncate(at);
        }
    }

    /// The copy [`Copied::found`] was told of put `len` bytes at `dst`
    /// just now: what title memory holds there is kept beside what it
    /// found. What it read from its source ([`Copied::reads`]) is kept if
    /// the source still holds it: else it may have read something else.
    pub(super) fn wrote(&mut self, dst: usize, len: usize) {
        let Some(next @ (to, n, at, _)) = self.next.take() else {
            self.drop_next_from();
            return;
        };
        if (to, n) != (dst, len) {
            self.bytes.truncate(at);
            self.drop_next_from();
            return;
        }
        self.bytes.resize(at + 2 * len, 0);
        if !read_into(dst as *const u8, &mut self.bytes[at + len..]) {
            self.bytes.truncate(at);
            self.drop_next_from();
            return;
        }
        self.at.push(next);
        let from = self.next_from.filter(|&(src, kept)| {
            let mut now = vec![0u8; len];
            read_into(src as *const u8, &mut now) && now[..] == self.read[kept..kept + len]
        });
        if from.is_none() {
            self.drop_next_from();
        }
        self.next_from = None;
        self.from.push(from);
    }

    /// The copy at its place [`Copied::found`] was told of put `bytes` at
    /// `dst` (`place::Placed::prepare`, which found them there after it),
    /// which it read from `src` (`None`: not known).
    pub(super) fn put(&mut self, dst: usize, bytes: &[u8], src: Option<usize>) {
        self.drop_next_from();
        let Some(next @ (to, n, at, _)) = self.next.take() else {
            return;
        };
        if (to, n) != (dst, bytes.len()) {
            self.bytes.truncate(at);
            return;
        }
        self.bytes.extend_from_slice(bytes);
        self.at.push(next);
        // (What it put is what it read: one read of the source, put as it is.)
        self.from.push(src.filter(|_| self.sources).map(|src| {
            self.read.extend_from_slice(bytes);
            (src, self.read.len() - bytes.len())
        }));
    }

    /// What copy `stands` of `len` bytes to `dst` read from its source, if
    /// it was kept ([`Copied::from`]): the source and the bytes.
    fn source_of(&self, stands: InOrder, dst: usize, len: usize) -> Option<(usize, &[u8])> {
        let i = self.at.iter().position(|&(to, n, _, at)| at == stands && (to, n) == (dst, len))?;
        let (src, at) = self.from.get(i).copied().flatten()?;
        Some((src, &self.read[at..at + len]))
    }

    /// Into `over`: what these copies (of submission `number`) found and
    /// left over `[from, to)`, cut to it, in order ([`Over::put`], and whose
    /// each is in [`Over::by`]); only those `keep` takes by where they stand.
    fn over<'a>(&'a self, from: usize, to: usize, keep: &dyn Fn(InOrder) -> bool, number: u64, over: &mut Over<'a>) {
        for &(dst, len, at, stands) in &self.at {
            let (a, b) = (dst.max(from), (dst + len).min(to));
            if a < b && keep(stands) {
                let (found, left) = (at + a - dst, at + len + a - dst);
                over.put.push((a, (&self.bytes[found..found + b - a]).into(), (&self.bytes[left..left + b - a]).into()));
                over.by.push((number, stands));
            }
        }
    }
}

/// Whether what a submission prepared now does in title memory is kept
/// ([`Prepared`]): a submission card steps took is in the air or being
/// landed, whose fills are compared at its landing, or card steps took this
/// one (`taken`: its own copies after a fill count as later ones, and those
/// ahead of it keep them from it, [`Taken::copied_over`]).
pub(super) fn records(line: &Line, taken: bool) -> bool {
    stage() > 0
        && late::on()
        && (taken || line.settling || line.line.iter().any(|l| matches!(l, Late::Run(Flight { own: Some(_), .. }))))
}

/// Where the copies of a submission's prepare write whose sources it keeps
/// ([`Prepared::sources`]), in order, joined: where the fills read of one
/// card steps took (`own`), which are compared at its landing, and only with
/// [`late::spares_later`], the one thing that asks for them
/// ([`Taken::sources`]). It asks for those of the submission's own copies
/// alone, and only of copies over a fill compared: [`Taken::places`] has
/// them all.
pub(super) fn keeps_sources(own: Option<&Taken>) -> Vec<(usize, usize)> {
    let mut places = Vec::new();
    if let Some(own) = own
        && late::spares_later()
    {
        join_ranges(&mut places, own.places());
    }
    places
}

/// For the tests, of the last landings: each submission card steps took,
/// with the places its fills read and whether it was the first flight of
/// its landing (told by the landing's items, not by what the landing hands
/// the compare).
#[cfg(test)]
pub(super) static LANDINGS: Mutex<Vec<(Vec<(usize, usize)>, bool)>> = Mutex::new(Vec::new());

/// A landing of `items` begins ([`LANDINGS`]).
#[cfg(test)]
pub(super) fn tell_landing(items: &[Late]) {
    let mut landings = LANDINGS.lock().unwrap_or_else(|e| e.into_inner());
    let flights = items.iter().filter_map(|item| if let Late::Run(f) = item { Some(f) } else { None });
    for (i, flight) in flights.enumerate() {
        if let Some(own) = &flight.own {
            landings.push((own.places().collect(), i == 0));
        }
    }
    let over = landings.len().saturating_sub(64);
    landings.drain(..over);
}

/// What copies of ours put over a fill's place ([`Taken::copied_over`]).
#[derive(Clone, Default)]
pub(super) struct Over<'a> {
    /// The destinations of the copies of the submission itself that stand
    /// ahead of the fill (all of them, where that is not known; and those
    /// of any flight not sent after it), in order, joined.
    own: Vec<(usize, usize)>,
    /// The destinations of the copies of the submission itself that stand
    /// after the fill, and of those of submissions sent after it, as their
    /// steps say, in order, joined.
    later: Vec<(usize, usize)>,
    /// What those found in title memory and left there, as kept when they
    /// were prepared ([`Copied`]), cut to the place, in the order they were
    /// done (the submission's own first): title address, what it found,
    /// what it left (where they were kept: a fill of 32 KiB may be under a
    /// thousand).
    put: Vec<(usize, Cow<'a, [u8]>, Cow<'a, [u8]>)>,
    /// The prepare of the submission, or of a flight looked at, was not
    /// kept ([`Prepared`]): its copies are not known, and nothing is
    /// [`late::Class::Later`].
    unknown: bool,
    /// Of `own`, the bytes under copies of the submission itself ahead of
    /// the fill alone whose sources were kept and still hold, at the
    /// compare, what each read there ([`Taken::copied_over`]): what they put
    /// there was final, and the chain of [`late::Class::Later`] decides
    /// there as anywhere else. Empty if any byte of the fill is under such
    /// a copy whose source is not known or changed. In order, joined.
    held: Vec<(usize, usize)>,
    /// Of `own`, the bytes under such a copy whose source was kept and
    /// holds something else now, or could not be read again (for what tells
    /// a fill learned as copy). In order, joined.
    moved: Vec<(usize, usize)>,
    /// Whose each of `put` is: its submission's number, where it stands in
    /// that one's order (the two tell a copy apart).
    by: Vec<(u64, InOrder)>,
    /// Every copy over the place, in the order of `put` (the submission's
    /// own, then the flights behind it, those in the line, the one being
    /// prepared), for what tells a fill learned as copy
    /// ([`late::tell_copy`]).
    named: Vec<Named>,
}

/// A copy of ours over a fill's place ([`Over::named`]): its submission's
/// number, where it stands in that one's order, whose it is, where it
/// writes, and whether what it found and left is on the chain of
/// [`late::Class::Later`] ([`Over::put`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Named {
    number: u64,
    at: InOrder,
    whose: Whose,
    from: usize,
    to: usize,
    chained: bool,
}

/// Whose a copy over a fill's place is ([`Taken::copied_over`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Whose {
    /// The fill's own submission's, standing ahead of the fill (or where the
    /// fill stands is not known).
    Ahead,
    /// The fill's own submission's, standing after the fill.
    After,
    /// A flight's whose number is not above the fill's submission's: counted
    /// as its own.
    NotAfter,
    /// A flight's sent after it (behind it in its landing, or in the line).
    Later,
    /// The submission being prepared now ([`UnderWay`]).
    Preparing,
}

impl Whose {
    fn name(self) -> &'static str {
        match self {
            Whose::Ahead => "its own, ahead of the fill",
            Whose::After => "its own, after the fill",
            Whose::NotAfter => "a flight not sent after it",
            Whose::Later => "a later flight",
            Whose::Preparing => "the submission being prepared",
        }
    }
}

impl std::fmt::Display for Named {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let chain = if self.chained { "on the chain" } else { "not on the chain" };
        write!(f, "#{} ({}, {}) {} {:#x}+{:#x} {chain}", self.number, self.at.0, self.at.1, self.whose.name(), self.from, self.to - self.from)
    }
}

impl Over<'_> {
    /// The destinations of all copies of ours, in order, joined.
    fn all(&self) -> Vec<(usize, usize)> {
        let mut all = self.own.clone();
        join_ranges(&mut all, self.later.iter().copied());
        all
    }
}

/// What a landing tells [`late`] of the fills of card steps it compares:
/// where they read, and what of that the landing puts into title memory.
pub(super) struct Landing {
    /// The places read, in order, joined.
    fills: Vec<(usize, usize)>,
    /// What the landing writes in title memory over them (title addresses).
    put: Vec<(usize, usize)>,
}

impl Landing {
    /// A landing of `items`, before anything of it goes into title memory:
    /// what title memory holds where the fills of their card steps read
    /// ([`Taken::before_landing`]), and the read-backs and bottom-of-pipe
    /// writes among them. `None`: no fills to compare.
    pub(super) fn begin(items: &mut [Late]) -> Option<Landing> {
        if !late::on() {
            return None;
        }
        let mut places = Vec::new();
        for item in items.iter_mut() {
            if let Late::Run(Flight { own: Some(own), .. }) = item {
                own.before_landing();
                places.extend(own.places());
            }
        }
        if places.is_empty() {
            return None;
        }
        let mut fills = Vec::new();
        join_ranges(&mut fills, places);
        let mut landing = Landing { fills, put: Vec::new() };
        for item in items.iter() {
            match item {
                Late::Run(flight) => {
                    for &(from, to) in &flight.texture_back_ranges {
                        landing.wrote(from, to);
                    }
                    for &i in &flight.order {
                        for &(_, at, [row, rows, pitch]) in &flight.lists[i].host().deferred().backs {
                            landing.wrote(at, at + rows.saturating_sub(1) * pitch + row);
                        }
                    }
                }
                &Late::Write(at, _, bytes) => landing.wrote(at, at + bytes),
                Late::Signal(..) => {}
            }
        }
        Some(landing)
    }

    /// The landing writes `[from, to)` of title memory: a piece of what
    /// shaders wrote, a read-back.
    pub(super) fn wrote(&mut self, from: usize, to: usize) {
        if touches(&self.fills, from, to) {
            self.put.push((from, to));
        }
    }

    /// What it writes over `[from, to)`, in order, joined.
    fn over(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        let mut over = Vec::new();
        join_ranges(&mut over, self.put.iter().copied().filter(|&(a, b)| a < to && from < b));
        over
    }
}

/// What [`Host::card_steps`] does about a submission.
#[derive(Default)]
pub(super) struct Chosen {
    pub(super) own: Option<Taken>,
    pub(super) gated: Vec<gate::Fill>,
    /// Fills that take bytes held, all of those on learned pages or none.
    pub(super) forwards: Vec<known::Forward>,
    pub(super) probe: Option<known::Probe>,
}

/// What the learning does, for [`known`]: whether it is on, and the switches
/// that change what it holds back.
pub(super) struct Learning {
    pub(super) on: bool,
    pub(super) gate: bool,
    pub(super) own: bool,
    pub(super) later: bool,
}

pub(super) fn learning() -> Learning {
    Learning { on: late::on(), gate: gate::on(), own: late::spares_own(), later: late::spares_later() }
}

/// Tests: the page of `at` is learned, as the title's.
#[cfg(test)]
pub(super) fn learn_page(at: usize) {
    late::learn(at, at + 1, "test", late::Seen::title(), &|_| false);
}

#[cfg(test)]
pub(super) fn forget_pages() {
    late::forget();
}

#[cfg(test)]
pub(super) fn is_learned(at: usize) -> bool {
    late::written(at, at + 1)
}

/// Tests: submissions that waited for a learned page, in all.
#[cfg(test)]
pub(super) fn waited() -> u64 {
    late::COUNTS[2].load(Ordering::Relaxed)
}

/// What each flight in the air left known, in the queue's order: those being
/// landed first.
fn in_the_air(line: &Line) -> Vec<Option<Arc<known::Known>>> {
    let flying = line.line.iter().filter_map(|l| if let Late::Run(flight) = l { Some(flight.known.clone()) } else { None });
    line.landing_known.iter().cloned().chain(flying).collect()
}

/// Where all fills of `runs` on learned pages take their bytes ([`known`]).
fn held_fills(flights: &[Option<Arc<known::Known>>], runs: &[&HostList]) -> Result<Vec<known::Forward>, known::Refused> {
    let env = known::Env {
        learned: &|src, len| late::written(src, src + len),
        source: &|src, len| late::written(src, src + len) || known::late_source(src, len),
        read: &|src, to| read_into(src as *const u8, to),
        in_place: &known::in_place,
        bad: &known::bad,
    };
    known::decide(known::standing(flights), &known::views(runs), &env)
}

impl Host {
    /// With flights in the air: if what keeps `runs` from being prepared
    /// now is reads of title memory that can all be done on the card
    /// ([`stage`]), the list that does them. `None` if nothing is in the
    /// way or the old wait is due. Under the submission lock.
    pub(super) fn card_steps(&self, runs: &[&HostList]) -> Chosen {
        if stage() == 0 || !relay_exact() {
            return Chosen::default();
        }
        let mode = known::mode();
        let (written, copies, flights) = {
            let line = line();
            if line.written.is_empty() {
                return Chosen::default();
            }
            let flights = if mode == known::Mode::Off { Vec::new() } else { in_the_air(&line) };
            (line.written.clone(), copies(&line), flights)
        };
        let looked = crate::timeline::span("steps on the card: whether in the way");
        if blocked_by(&written, runs, false).is_none() {
            return Chosen::default();
        }
        let read = copied_read(&copies, runs);
        looked.end();
        let mut looked = known::Looked::default();
        let taken = if read {
            // (Refused before its fills are looked at: counted all the same.)
            if mode != known::Mode::Off && late::on() {
                let fills = runs.iter().find_map(|list| {
                    let learned = |step: &Step| match *step {
                        Step::Fill(_, src, len, _) if late::written(src, src + len) => Some((src, len)),
                        _ => None,
                    };
                    list.deferred().copies.iter().find_map(learned)
                });
                if let Some((src, len)) = fills {
                    known::COUNTS[known::C::Looked as usize].fetch_add(1, Ordering::Relaxed);
                    known::count(known::Refused { why: known::Why::Plan, src, len });
                }
            }
            Err("a copy done on the card is read through another host copy")
        } else {
            self.take_steps(&written, runs, mode, &flights, &mut looked)
        };
        match taken {
            Ok(taken) => taken,
            Err(why) => {
                DONE[3].fetch_add(1, Ordering::Relaxed);
                #[cfg(feature = "diagnostics")]
                refused(why);
                let _ = why;
                if let Some(refused) = looked.refused {
                    known::count(refused);
                    if why != WRITTEN_LATE {
                        late::COUNTS[2].fetch_add(1, Ordering::Relaxed);
                    }
                }
                Chosen { probe: looked.probe, ..Chosen::default() }
            }
        }
    }

    /// `mode`, `flights`: how fills take bytes held, and what each flight
    /// ahead left of them ([`known`]); `looked`: what came of that, where the
    /// submission waits.
    fn take_steps(
        &self,
        written: &[(usize, usize)],
        runs: &[&HostList],
        mode: known::Mode,
        flights: &[Option<Arc<known::Known>>],
        looked: &mut known::Looked,
    ) -> Result<Chosen, &'static str> {
        let mut spent = crate::timeline::span("steps on the card: chosen");
        let (mut does, steps) = does_of(written, runs);
        // Every fill of the submission, taken or not: one done on the CPU is
        // done now too, not after the wait ([`late`]). With the gate such a
        // fill stays on the CPU and is done again when the gate opens.
        let mut gated: Vec<gate::Fill> = Vec::new();
        let mut forwards: Vec<known::Forward> = Vec::new();
        if late::on() {
            let gate = gate::on();
            for (k, d) in does.iter_mut().enumerate() {
                let Does::Fill { src, len, asked, to } = d else { continue };
                let Some(page) = late::learned_page(*src, *src + *len) else {
                    continue;
                };
                let card = *asked;
                if !gate && mode != known::Mode::Off {
                    if forwards.is_empty() {
                        known::COUNTS[known::C::Looked as usize].fetch_add(1, Ordering::Relaxed);
                        match held_fills(flights, runs) {
                            Ok(found) => {
                                // (For now: what comes after this may refuse.)
                                looked.refused = found.first().map(|f| known::Refused { why: known::Why::Plan, src: f.src, len: f.len });
                                forwards = found;
                            }
                            Err(refused) => looked.refused = Some(refused),
                        }
                    }
                    if mode == known::Mode::On && forwards.iter().any(|f| f.step == steps[k]) {
                        *d = Does::Known;
                        continue;
                    }
                }
                if !gate {
                    if mode == known::Mode::Shadow && !forwards.is_empty() {
                        looked.probe = self.probe(written, runs, forwards);
                        if looked.probe.is_some() {
                            looked.refused = None;
                        }
                    }
                    late::COUNTS[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    late::refused(page, *src, *len, card);
                    return Err(WRITTEN_LATE);
                }
                (*asked, *to) = (false, false);
                let (list, i) = steps[k];
                let dst = runs.iter().find(|l| std::ptr::from_ref::<HostList>(l) as usize == list).and_then(|l| {
                    match l.deferred().copies.get(i) {
                        Some(&Step::Fill(dst, ..)) => Some(dst),
                        _ => None,
                    }
                });
                match dst {
                    Some(dst) => gated.push((dst, *src, *len)),
                    None => {
                        late::refused(page, *src, *len, card);
                        return Err(WRITTEN_LATE);
                    }
                }
            }
        }
        let chosen = match plan(&does, stage(), placed_order(), &mut None) {
            Ok(chosen) => chosen,
            Err(why) => {
                if !gated.is_empty() {
                    late::COUNTS[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                return Err(why);
            }
        };
        let taken: std::collections::HashSet<(usize, usize), std::hash::BuildHasherDefault<AddressHash>> =
            chosen.iter().map(|&(i, _)| steps[i]).collect();
        if !forwards.is_empty() && early_bytes(runs, &|step| taken.contains(&step)) > known::MOST_EARLY {
            return Err(TOO_MUCH_EARLY);
        }
        if chosen.is_empty() && forwards.is_empty() {
            // Nothing for the card: with fills behind the gate the wait is
            // spared only if nothing else is in the flights' way.
            if !gated.is_empty() && blocked_by_but(written, runs, false, &|src, len| late::written(src, src + len)).is_some() {
                late::COUNTS[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                gated.clear();
            }
            return Ok(Chosen { gated, ..Chosen::default() });
        }
        spent.next("steps on the card: what holds their bytes");
        let writers = {
            let line = line();
            let mut all = writers(&line.line);
            all.extend(line.landing.iter().map(|w| Writer {
                shadow: w.shadow.clone(),
                ..*w
            }));
            all
        };
        let Ops { ops, mut places, end, .. } = ops(&does, &steps, &chosen, runs, writers, &|w, from, to| holder(w, from, to).map(Some))?;
        spent.next("steps on the card: the list");
        let Some(own) = self.own_list() else {
            return Err("no host list or buffer for it");
        };
        // First every refresh, then the writes: the bytes compared with are
        // the title's. (One step for each host copy, over all that is read of
        // it: a flush brings a copy up to date from the first range asked for
        // to the last, whatever the steps.)
        let mut spans: ByCopy<(Arc<Shadow>, usize, usize)> = ByCopy::default();
        for op in &ops {
            let to = match &op.to {
                To::Copy(to, dst) => Some((to, *dst)),
                _ => None,
            };
            for (shadow, at) in std::iter::once((&op.from.0, op.from.1)).chain(to) {
                let span = spans.entry(Arc::as_ptr(shadow) as usize).or_insert_with(|| (shadow.clone(), at, at + op.len));
                (span.1, span.2) = (span.1.min(at), span.2.max(at + op.len));
            }
        }
        for (shadow, from, to) in spans.into_values() {
            shadow.refresh(&own.list, from as u64, (to - from) as u64);
        }
        let mut copied = Vec::new();
        for op in &ops {
            if let To::Copy(to, dst) = &op.to {
                to.gpu_writes(&own.list, *dst as u64, op.len as u64);
                copied.push((to.clone(), *dst, *dst + op.len));
            }
        }
        #[cfg(feature = "diagnostics")]
        own.list.note_op(|| format!("{} copies of title memory done on the card, {end} bytes (VICTORY_CARD_STEPS)", ops.len()));
        let levels = ops.iter().map(|op| op.level).max().unwrap_or(0);
        for level in (0..=levels).filter(|_| !ops.is_empty() || forwards.is_empty()) {
            let mut reads = Vec::new();
            let mut writes = Vec::new();
            for op in ops.iter().filter(|op| op.level == level) {
                let len = op.len as u64;
                let read = (&op.from.0.buffer, op.from.0.offset(op.from.1 as u64), op.at, len);
                // (Each place once.)
                if places.remove(&(Arc::as_ptr(&op.from.0) as usize, op.from.1, op.len, level)).is_some() {
                    reads.push(read);
                }
                match &op.to {
                    To::Copy(to, dst) => writes.push((&to.buffer, to.offset(*dst as u64), op.at, len)),
                    To::Buffer(buffer) => writes.push((buffer, 0, op.at, len)),
                    To::Slot(..) => {}
                }
            }
            record(level == 0, &own.list.list, &own.between, &reads, &writes);
        }
        // Each list's place among the submission's lists: the last, for one
        // named twice ([`InOrder`]).
        let run_of: HashMap<usize, usize> = runs.iter().enumerate().map(|(k, l)| (std::ptr::from_ref::<HostList>(l) as usize, k)).collect();
        let in_order = |(list, i): (usize, usize)| -> InOrder { (run_of.get(&list).copied().unwrap_or(usize::MAX), i) };
        // What the fills read, read back ([`late`]): each place once, and
        // where its bytes are in the buffer between.
        let mut sent: Vec<(usize, usize, u64)> = Vec::new();
        let mut sent_at: Vec<InOrder> = Vec::new();
        if let Some(back) = own.back.as_ref().filter(|_| late::on() && end > 0) {
            // (The buffer between is readable as constants and as a copy
            // source after the last level.)
            // SAFETY: an open list; both buffers live and `BETWEEN` long.
            unsafe { own.list.list.CopyBufferRegion(back, 0, &own.between, 0, end) };
            let mut seen: HashMap<(usize, usize), ()> = HashMap::default();
            for op in ops.iter().filter(|op| !matches!(op.to, To::Copy(..))) {
                if seen.insert((op.from.1, op.len), ()).is_none() {
                    sent.push((op.from.1, op.len, op.at));
                }
            }
            // The card read them all at once, for every fill of the place:
            // where the last of those stands.
            let mut last: HashMap<(usize, usize), InOrder> = HashMap::default();
            for &(i, _) in &chosen {
                if let Does::Fill { src, len, .. } = does[i] {
                    let at = in_order(steps[i]);
                    let e = last.entry((src, len)).or_insert(at);
                    *e = (*e).max(at);
                }
            }
            sent_at = sent.iter().map(|&(src, len, _)| last.get(&(src, len)).copied().unwrap_or((usize::MAX, usize::MAX))).collect();
        }
        own.list.close();
        // SAFETY: a live buffer.
        let gpu = unsafe { own.between.GetGPUVirtualAddress() };
        spent.next("steps on the card: the slots");
        // (11,000 slots a frame in a street, two descriptors each: on
        // several threads, a slot always on the same one, in the steps'
        // order.)
        let parts = if ops.len() < 256 { 1 } else { 8 };
        crate::land::each_under(parts, &|part| {
            for op in &ops {
                if let To::Slot(heap, index) = &op.to
                    && *index as usize / 4 % parts == part
                {
                    // (A heap that is gone: nothing can read the slot.)
                    crate::descriptor::constant_slot(*heap, *index, &own.between, gpu + op.at, op.len as u32);
                }
            }
        });
        let copies = ops.iter().filter(|op| matches!(op.to, To::Copy(..))).count();
        DONE[0].fetch_add((ops.len() - copies) as u64, Ordering::Relaxed);
        DONE[1].fetch_add(copies as u64, Ordering::Relaxed);
        DONE[2].fetch_add(ops.iter().map(|op| op.len as u64).sum(), Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        noted(&ops);
        spent.end();
        let steps = taken;
        // The fills left to the CPU: done when the submission is prepared,
        // now, into upload memory that holds them until its lists are reset.
        let mut cpu = Vec::new();
        let mut cpu_at = Vec::new();
        let held: std::collections::HashSet<(usize, usize)> = forwards.iter().map(|f| f.step).collect();
        if late::on() {
            for list in runs {
                let at = std::ptr::from_ref::<HostList>(list) as usize;
                for (i, step) in list.deferred().copies.iter().enumerate() {
                    match step {
                        &Step::Fill(dst, src, len, _) if !steps.contains(&(at, i)) && !held.contains(&(at, i)) => {
                            cpu.push((dst, src, len));
                            let gated = gated.iter().any(|g| g.0 == dst);
                            cpu_at.push(if gated { (usize::MAX, usize::MAX) } else { in_order((at, i)) });
                        }
                        // Taken now, not after the wait: one that the title
                        // writes late is learned, and its submission waits
                        // the next time ([`known::Why::Source`]).
                        Step::Placed(p) if !forwards.is_empty() => {
                            if let Some(from) = p.held_at() {
                                cpu.push((from, p.src, p.len));
                                cpu_at.push(in_order((at, i)));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if !forwards.is_empty() {
            known::taken(&forwards);
        }
        let taken = Taken {
            own,
            steps,
            copied,
            sent,
            cpu,
            sent_at,
            cpu_at,
        };
        Ok(Chosen { own: Some(taken), gated, forwards, probe: None })
    }

    /// What `known`'s shadow keeps of a submission whose fills on learned
    /// pages could take `forwards`, if the rest of it could go without the
    /// wait too. Asks, and changes nothing: where no flight writes what a step
    /// taken reads or writes, a host copy may have to be made, and that is not
    /// asked.
    fn probe(&self, written: &[(usize, usize)], runs: &[&HostList], forwards: Vec<known::Forward>) -> Option<known::Probe> {
        let (mut does, steps) = does_of(written, runs);
        for (k, d) in does.iter_mut().enumerate() {
            if forwards.iter().any(|f| f.step == steps[k]) {
                *d = Does::Known;
            }
        }
        let chosen = plan(&does, stage(), placed_order(), &mut None).ok()?;
        let writers = {
            let line = line();
            let mut all = writers(&line.line);
            all.extend(line.landing.iter().map(|w| Writer { shadow: w.shadow.clone(), ..*w }));
            all
        };
        let taken: std::collections::HashSet<(usize, usize), std::hash::BuildHasherDefault<AddressHash>> =
            chosen.iter().map(|&(i, _)| steps[i]).collect();
        if early_bytes(runs, &|step| taken.contains(&step)) > known::MOST_EARLY {
            return None;
        }
        // (That no list of ours could be made is not asked.)
        let not_asked = ops(&does, &steps, &chosen, runs, writers, &holder_now).ok()?.not_asked;
        known::COUNTS[known::C::NotAsked as usize].fetch_add(u64::from(not_asked), Ordering::Relaxed);
        let mut rest = Vec::new();
        // What its steps wrote in title memory so far.
        let mut wrote: Vec<(usize, usize)> = Vec::new();
        let mut undone = std::collections::HashSet::new();
        for list in runs {
            let at = std::ptr::from_ref::<HostList>(list) as usize;
            for (i, step) in list.deferred().copies.iter().enumerate() {
                let (kind, (src, len)) = match step {
                    &Step::Fill(_, src, len, _) if !forwards.iter().any(|f| f.step == (at, i)) && !taken.contains(&(at, i)) => {
                        (known::Kind::Fill, (src, len))
                    }
                    &Step::Copy(_, src, len) if !taken.contains(&(at, i)) => (known::Kind::Copy, (src, len)),
                    Step::Placed(p) if p.takes_source() => (known::Kind::Placed, (p.src, p.len)),
                    Step::Texture(upload) => (known::Kind::Texture, upload.staging.memory()),
                    &Step::Host(_, (from, to)) => (known::Kind::Host, (from, to.saturating_sub(from))),
                    Step::Refresh(shadow, from, len) => {
                        // Title bytes it would send under an answer.
                        for f in &forwards {
                            let (a, b) = (f.src.max(*from), (f.src + f.len).min(from + len));
                            let start = shadow.span().0 as usize;
                            if a < b && start <= a && known::would_undo(f, a, b, &shadow.card_held(a - start, b - a)) {
                                undone.insert(f.step);
                            }
                        }
                        (known::Kind::Refresh, (*from, *len))
                    }
                    _ => continue,
                };
                let behind = wrote.iter().any(|&w| meet(w, (src, src + len)));
                rest.push(known::Early { kind, at: src, len, behind });
                match step {
                    &Step::Copy(dst, _, len) => wrote.push((dst, dst + len)),
                    Step::Placed(p) => wrote.push((p.dst, p.dst + p.len)),
                    _ => {}
                }
            }
        }
        known::COUNTS[known::C::Meanwhile as usize].fetch_add(undone.len() as u64, Ordering::Relaxed);
        Some(known::Probe::new(forwards, &rest, written))
    }

    /// A list of ours open for recording, and its buffer.
    fn own_list(&self) -> Option<Own> {
        let pooled = POOL.lock().unwrap_or_else(|e| e.into_inner()).pop();
        if let Some(own) = pooled {
            own.list.reset();
            return Some(own);
        }
        let between = self.uav_buffer(BETWEEN)?;
        name(&between, || "copies of title memory on the card".into());
        let list = self.new_list().ok()?;
        let back = if late::on() { self.read_back_buffer(BETWEEN) } else { None };
        Some(Own { list, between, back, before: Before::default() })
    }
}

/// Diagnostics: the copies and fills done on the card since the last
/// frame-rate line, by bytes, host copy read and host copy written (start
/// and length; zeros for a fill): how many, and the last title addresses.
#[cfg(feature = "diagnostics")]
type Noted = std::collections::HashMap<(usize, (u64, u64), (u64, u64)), (u64, usize, usize)>;
#[cfg(feature = "diagnostics")]
static NOTED: Mutex<Option<Noted>> = Mutex::new(None);

#[cfg(feature = "diagnostics")]
fn noted(ops: &[Op]) {
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    let noted = noted.get_or_insert_with(Default::default);
    for op in ops {
        let (to, dst) = match &op.to {
            To::Copy(to, dst) => (to.span(), *dst),
            To::Slot(..) | To::Buffer(_) => ((0, 0), 0),
        };
        let e = noted.entry((op.len, op.from.0.span(), to)).or_default();
        *e = (e.0 + 1, op.from.1, dst);
    }
}

/// For the frame-rate line.
pub(super) fn log(frames: f64) {
    if stage() == 0 {
        return;
    }
    let d: Vec<f64> = DONE.iter().map(|d| d.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    tracing::info!(
        "steps done on the card instead of waiting for flights, per frame (VICTORY_CARD_STEPS={}): {:.2} fills, {:.2} buffer \
         copies, {:.1} KB; {:.2} submissions refused and waited",
        stage(),
        d[0],
        d[1],
        d[2] / 1024.0,
        d[3],
    );
    if late::on() {
        // (Index 3 counts in all, the others since the last line.)
        let c: Vec<f64> = late::COUNTS
            .iter()
            .enumerate()
            .map(|(i, c)| if i == 3 { 0.0 } else { c.swap(0, Ordering::Relaxed) as f64 / frames })
            .collect();
        let k: Vec<f64> = late::CLASSES.iter().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames).collect();
        tracing::info!(
            "card steps, places the title writes after sending (VICTORY_CARD_STEPS_LEARN), per frame: {:.1} fills on the card \
             and {:.1} on the CPU compared at landing, {:.2} and {:.2} found written again (by what title memory held there \
             when their landing began: {:.2} by the landing's own writes, {:.2} by what it put in with a flight landed \
             ahead of theirs, {:.2} by copies of submissions sent after theirs, {:.2} by other copies of ours done on \
             the CPU, {:.2} before the landing, {:.2} while it was under way by nothing it put in), {:.2} submissions \
             waited for a learned page; {} pages learned, and {} found written by our own writes or later submissions' \
             copies alone not learned (VICTORY_CARD_STEPS_LEARN_OWN={}, VICTORY_CARD_STEPS_LEARN_LATER={})",
            c[0],
            c[4],
            c[1],
            c[5],
            k[0],
            k[4],
            k[5],
            k[3],
            k[1],
            k[2],
            c[2],
            late::COUNTS[3].load(Ordering::Relaxed),
            late::spared(),
            u8::from(late::spares_own()),
            u8::from(late::spares_later()),
        );
        #[cfg(feature = "diagnostics")]
        gate::watch::log();
        #[cfg(feature = "diagnostics")]
        crate::list::wait_kinds::log();
        let g: Vec<f64> = gate::COUNTS.iter().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames).collect();
        tracing::info!(
            "card steps, submissions sent behind a gate instead of that wait (VICTORY_CARD_STEPS_GATE={}), per frame: {:.2} with \
             {:.1} fills done again when it opened, {:.1} ms from making to opening",
            u8::from(gate::on()),
            g[0],
            g[1],
            g[2] / 1e6
        );
    }
    #[cfg(feature = "diagnostics")]
    {
        let r: Vec<f64> = place::READERS.iter().map(|r| r.swap(0, Ordering::Relaxed) as f64 / frames).collect();
        if r.iter().any(|&n| n > 0.0) {
            tracing::info!(
                "what a copy at its place writes, found read on the CPU behind it, per frame (looks, all threads): {:.2} by \
                 another such copy, {:.2} by a buffer copy, {:.2} by a fill, {:.2} by a texture, {:.2} by a step of ours",
                r[0],
                r[1],
                r[2],
                r[3],
                r[4]
            );
        }
        let noted = NOTED.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        let mut noted: Vec<_> = noted.into_iter().collect();
        noted.sort_unstable_by_key(|(_, e)| std::cmp::Reverse(e.0));
        for ((len, from, to), (n, src, dst)) in noted.into_iter().take(5) {
            let n = n as f64 / frames;
            if to.1 == 0 {
                tracing::info!("done on the card, per frame: {n:.2} fills of {len:#x} bytes from the host copy of {:#x}+{:#x} (last {src:#x})", from.0, from.1);
            } else {
                tracing::info!(
                    "done on the card, per frame: {n:.2} copies of {len:#x} bytes from the host copy of {:#x}+{:#x} (last {src:#x}) \
                     to that of {:#x}+{:#x} (last {dst:#x})",
                    from.0,
                    from.1,
                    to.0,
                    to.1
                );
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The learned pages are the process's ([`late`]): the tests that learn
    /// some, one at a time, each from none (their memory may lie where the
    /// one before learned).
    pub(in crate::host) static LEARNING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn copy(dst: usize, src: usize, len: usize, asked: bool) -> Does {
        Does::Copy { dst, src, len, asked }
    }

    fn fill(src: usize, len: usize, asked: bool) -> Does {
        Does::Fill { src, len, asked, to: true }
    }

    fn stuck(src: usize, len: usize) -> Does {
        Does::Fill { src, len, asked: false, to: false }
    }

    /// What is done on the card, as (place, level), in stage 2.
    fn planned(does: &[Does]) -> Vec<(usize, u32)> {
        plan(does, 2, true, &mut None).unwrap()
    }

    /// A place written between sending and landing is learned, page by page;
    /// one left alone is not.
    #[test]
    fn places_written_after_sending_are_learned() {
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        late::forget();
        // Two pages of memory of our own, page-aligned, as title memory.
        let memory = vec![0u8; 4 * 4096];
        let page = (memory.as_ptr() as usize).next_multiple_of(4096);
        let (kept, changed) = (page, page + 4096 + 64);
        // What the card read: the bytes as they were, at 0 and 256 of the
        // buffer between.
        let sent = [(kept, 32, 0), (changed, 240, 256)];
        let card = vec![0u8; 512];
        // SAFETY: inside `memory`.
        unsafe { *(changed as *mut u8).add(88) = 1 };
        assert!(!late::written(kept, kept + 32) && !late::written(changed, changed + 240));
        late::compare(&sent, &card, &alone(&|_, _, _, _, _| late::Seen::title()));
        assert!(!late::written(kept, kept + 32));
        assert!(late::written(changed, changed + 240));
        // The whole page: another constant buffer in it waits too.
        assert!(late::written(page + 4096, page + 4096 + 16));
        drop(memory);
    }

    /// A fill the CPU did into upload memory, whose place the title wrote
    /// again before landing, is learned; one that still matches is not.
    #[test]
    fn fills_done_on_the_cpu_are_learned_too() {
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        late::forget();
        let memory = vec![0u8; 4 * 4096];
        let page = (memory.as_ptr() as usize).next_multiple_of(4096);
        let (kept, changed) = (page + 16, page + 4096 + 0xbd0);
        // The upload memory each was filled into: the bytes as they were.
        let upload = vec![0u8; 1024];
        let up = upload.as_ptr() as usize;
        let cpu = [(up, kept, 32), (up + 512, changed, 0x220)];
        // SAFETY: inside `memory`.
        unsafe { *(changed as *mut u8).add(0x100) = 7 };
        late::landed_cpu(&cpu, 0, &alone(&|_, _, _, _, _| late::Seen::title()));
        assert!(!late::written(kept, kept + 32));
        assert!(late::written(changed, changed + 0x220));
        drop((memory, upload));
    }

    /// What wrote a fill again is told by what title memory held there when
    /// its landing began: the landing alone (own), copies of ours done on the
    /// CPU and the landing (copy), something else before it (title) or while
    /// it was under way (meanwhile); with a flight landed ahead in the same
    /// landing, what it put in is not taken for its own (ahead).
    #[test]
    fn what_wrote_a_fill_again_is_told_apart() {
        use late::Class::{Ahead, Copy, Meanwhile, Own, Title};
        let src = 0x1000;
        let read = [7u8; 64];
        // What the landing put into title memory over the fill, and what a
        // copy of ours put there on the CPU.
        let put = [(0x1000, 0x1020), (0x1030, 0x1038)];
        let copies = [(0x1028, 0x102a)];
        let with = |changes: &[(usize, u8)]| {
            let mut bytes = read;
            for &(at, value) in changes {
                bytes[at] = value;
            }
            bytes
        };
        let class = |before: Option<&[u8]>, now: &[u8], copies: &[(usize, usize)], ahead: bool| {
            late::class(src, &read, before, now, &put, &Over { own: copies.to_vec(), ..Over::default() }, ahead)
        };
        // The landing changed bytes it put in: own.
        let landed = with(&[(3, 1), (0x31, 2)]);
        assert_eq!(class(Some(&read), &landed, &[], false), Own);
        // So, but a flight landed ahead of it in the same landing: ahead.
        assert_eq!(class(Some(&read), &landed, &[], true), Ahead);
        // A byte it did not put in changed while it was under way: meanwhile.
        let beside = with(&[(3, 1), (0x2c, 2)]);
        assert_eq!(class(Some(&read), &beside, &copies, false), Meanwhile);
        // A run of changed bytes only partly in what it put: meanwhile.
        let across = with(&[(0x1f, 1), (0x20, 1)]);
        assert_eq!(class(Some(&read), &across, &copies, false), Meanwhile);
        // Changed before the landing, which then did nothing there: title.
        let before = with(&[(0x2c, 9)]);
        assert_eq!(class(Some(&before), &before, &copies, false), Title);
        // Both: changed before the landing, and by it after: title.
        let (first, then) = (with(&[(3, 9)]), with(&[(3, 1)]));
        assert_eq!(class(Some(&first), &then, &copies, false), Title);
        // Not readable when the landing began: title.
        assert_eq!(class(None, &landed, &copies, false), Title);
        // A copy of ours wrote it before the landing (Fill then Placed), and
        // the landing what it put in: copy.
        let copied = with(&[(0x28, 5)]);
        assert_eq!(class(Some(&copied), &copied, &copies, false), Copy);
        assert_eq!(class(Some(&copied), &with(&[(0x28, 5), (3, 1)]), &copies, false), Copy);
        // A copy during the landing: copy.
        assert_eq!(class(Some(&read), &with(&[(0x29, 5)]), &copies, false), Copy);
        // A byte beside the copy before the landing: title.
        assert_eq!(class(Some(&with(&[(0x28, 5), (0x2a, 5)])), &copied, &copies, false), Title);
        // With a flight ahead: what the landing put in, after a copy, is
        // ahead; a copy alone still copy; a byte beside all still meanwhile.
        assert_eq!(class(Some(&copied), &with(&[(0x28, 5), (3, 1)]), &copies, true), Ahead);
        assert_eq!(class(Some(&read), &with(&[(0x29, 5)]), &copies, true), Copy);
        assert_eq!(class(Some(&read), &beside, &copies, true), Meanwhile);
        assert_eq!(class(Some(&read), &across, &copies, true), Meanwhile);
        assert_eq!((late::differing(&read, &landed), late::differing(&landed, &landed)), (2, 0));
    }

    /// What copies of submissions sent after a fill's put there, and its
    /// landing, are told apart (later) from what the submission's own copies
    /// put there (copy), from what anything else wrote before the landing
    /// (title) or while it was under way (meanwhile), from the landing alone
    /// (own) and from a landing with a flight ahead (ahead). A byte counts
    /// for later copies only if they changed it from what the fill read, one
    /// after another, and not where a copy of the submission itself writes.
    #[test]
    fn copies_of_later_submissions_are_told_apart() {
        use late::Class::{Ahead, Copy, Later, Meanwhile, Own, Title};
        let src = 0x1000;
        let read = [7u8; 64];
        // What the landing put in over the fill.
        let put = [(0x1000, 0x1020)];
        let with = |changes: &[(usize, u8)]| {
            let mut bytes = read;
            for &(at, value) in changes {
                bytes[at] = value;
            }
            bytes
        };
        // A later submission's copy found sevens at 0x28..0x30 and put fives;
        // the same place as a copy of the submission itself; two later copies
        // over 0x38, the first a five, the second a six.
        let later = Over { later: vec![(0x1028, 0x1030)], put: vec![(0x1028, vec![7; 8].into(), vec![5; 8].into())], ..Over::default() };
        let own = Over { own: vec![(0x1028, 0x1030)], ..Over::default() };
        let twice = Over {
            later: vec![(0x1038, 0x1039)],
            put: vec![(0x1038, vec![7].into(), vec![5].into()), (0x1038, vec![5].into(), vec![6].into())],
            ..Over::default()
        };
        let class = |before: Option<&[u8]>, now: &[u8], copies: &Over, ahead: bool| late::class(src, &read, before, now, &put, copies, ahead);
        let copied: Vec<(usize, u8)> = (0x28..0x30).map(|i| (i, 5)).collect();
        let fives = with(&copied);
        // Before the landing began (the t18s case of 11 bytes before it).
        assert_eq!(class(Some(&fives), &fives, &later, false), Later);
        // The submission's own copy there: copy.
        assert_eq!(class(Some(&fives), &fives, &own, false), Copy);
        // While the landing was under way, and with what it put in.
        assert_eq!(class(Some(&read), &fives, &later, false), Later);
        let landed = with(&[copied.as_slice(), &[(3, 1)]].concat());
        assert_eq!(class(Some(&read), &landed, &later, false), Later);
        assert_eq!(class(Some(&fives), &landed, &later, false), Later);
        // What the landing alone put in stays own; with a flight ahead what
        // the landing put in does not count (it may be that flight's), but a
        // later copy alone does.
        let only_landed = with(&[(3, 1)]);
        assert_eq!(class(Some(&read), &only_landed, &later, false), Own);
        assert_eq!(class(Some(&fives), &landed, &later, true), Ahead);
        assert_eq!(class(Some(&fives), &fives, &later, true), Later);
        assert_eq!(class(Some(&read), &fives, &later, true), Later);
        assert_eq!(class(Some(&read), &landed, &later, true), Ahead);
        // What the landing put in over a later copy's bytes: with a flight
        // ahead not later (it may be that flight's), without one later.
        let put_over = [(0x1000, 0x1030)];
        let over_copy = with(&[copied.as_slice(), &[(0x2a, 9)]].concat());
        assert_ne!(late::class(src, &read, Some(&fives), &over_copy, &put_over, &later, true), Later);
        assert_eq!(late::class(src, &read, Some(&fives), &over_copy, &put_over, &later, false), Later);
        // And the log asks the same chain as the class (a break, not
        // "nowhere", with a flight ahead).
        assert!(late::chain_put(&put_over, true).is_empty());
        assert_eq!(late::chain_put(&put_over, false), &put_over);
        // A byte beside the later copy changed before the landing: title.
        let beside = with(&[copied.as_slice(), &[(0x34, 9)]].concat());
        assert_eq!(class(Some(&beside), &beside, &later, false), Title);
        assert_eq!(class(Some(&with(&[(0x34, 9)])), &with(&[(0x34, 9)]), &later, false), Title);
        // And while the landing was under way: meanwhile.
        assert_eq!(class(Some(&fives), &beside, &later, false), Meanwhile);
        // Where the later copy writes, but not what it put there (written
        // over after it): not later, where before or while the landing was
        // under way.
        let over = with(&[copied.as_slice(), &[(0x29, 9)]].concat());
        assert_eq!(class(Some(&over), &over, &later, false), Copy);
        assert_eq!(class(Some(&read), &over, &later, false), Copy);
        assert_eq!(class(Some(&fives), &over, &later, false), Copy);
        // Of two later copies over a byte: before the landing either one's
        // bytes, now the last one's (the first one's now: something wrote it
        // after the last).
        assert_eq!(class(Some(&with(&[(0x38, 5)])), &with(&[(0x38, 6)]), &twice, false), Later);
        assert_eq!(class(Some(&with(&[(0x38, 6)])), &with(&[(0x38, 6)]), &twice, false), Later);
        assert_eq!(class(Some(&with(&[(0x38, 5)])), &with(&[(0x38, 5)]), &twice, false), Copy);
        assert_eq!(class(Some(&read), &with(&[(0x38, 5)]), &twice, false), Copy);
        // The same, but the second copy found something else than the first
        // left (a write of the title in between): not later.
        let broken = Over { put: vec![(0x1038, vec![7].into(), vec![5].into()), (0x1038, vec![9].into(), vec![6].into())], ..twice };
        assert_eq!(class(Some(&with(&[(0x38, 6)])), &with(&[(0x38, 6)]), &broken, false), Copy);
        assert_eq!(class(Some(&read), &with(&[(0x38, 6)]), &broken, false), Copy);
        // A copy of the submission itself writes there too: copy, before the
        // landing and while it was under way; one of its own beside the
        // bytes that changed does not stand in the way.
        let both = Over { own: vec![(0x1028, 0x1030)], ..later.clone() };
        assert_eq!(class(Some(&read), &fives, &both, false), Copy);
        assert_eq!(class(Some(&fives), &fives, &both, false), Copy);
        let beside_own = Over { own: vec![(0x1030, 0x1038)], ..later.clone() };
        assert_eq!(class(Some(&read), &fives, &beside_own, false), Later);
        assert_eq!(class(Some(&fives), &fives, &beside_own, false), Later);
        // The title wrote there between the fill and the later copy, which
        // found its nines: not later, before the landing or while it was
        // under way; nor where the copy put back what the fill read.
        let found_title = Over { put: vec![(0x1028, vec![9; 8].into(), vec![5; 8].into())], ..later.clone() };
        assert_eq!(class(Some(&fives), &fives, &found_title, false), Copy);
        assert_eq!(class(Some(&read), &fives, &found_title, false), Copy);
        let back = |found: u8| Over {
            later: vec![(0x1028, 0x1030), (0x103a, 0x103b)],
            put: vec![(0x1028, vec![7; 8].into(), vec![5; 8].into()), (0x103a, vec![found].into(), vec![7].into())],
            ..Over::default()
        };
        assert_eq!(class(Some(&fives), &fives, &back(9), false), Copy);
        assert_eq!(class(Some(&fives), &fives, &back(7), false), Later);
        // Where the landing puts something in, a later copy may find what it
        // put; elsewhere not; and before the landing only copies change it.
        // (With the fives too, so that the landing alone does not explain it.)
        let after_landing = |at: usize| Over {
            later: vec![(at.min(0x1028), (at + 1).max(0x1030))],
            put: vec![(0x1028, vec![7; 8].into(), vec![5; 8].into()), (at, vec![1].into(), vec![4].into())],
            ..Over::default()
        };
        let and_fives = |at: usize| with(&[copied.as_slice(), &[(at, 4)]].concat());
        assert_eq!(class(Some(&read), &and_fives(3), &after_landing(0x1003), false), Later);
        assert_eq!(class(Some(&read), &and_fives(0x34), &after_landing(0x1034), false), Copy);
        assert_eq!(class(Some(&with(&[(3, 9)])), &and_fives(3), &after_landing(0x1003), false), Copy);
        // Not readable when the landing began: title.
        assert_eq!(class(None, &fives, &later, false), Title);
    }

    /// What a submission's copies find in title memory and leave there is
    /// kept, as it is there right before and after each, in order, with
    /// where it stands, and cut to a place; a copy that is too long, or whose
    /// destination is not all there, is not kept, nor one not told of before
    /// it is done, nor anything over the bound of one list's prepare (the
    /// next list starts again).
    #[test]
    fn what_later_copies_put_is_kept() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        // SAFETY: plain allocations of our own: a page there, one not.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 8192, MEM_RESERVE, PAGE_READWRITE) };
        assert!(!base.is_null());
        // SAFETY: as above, inside the reservation.
        assert!(!unsafe { VirtualAlloc(base, 4096, MEM_COMMIT, PAGE_READWRITE) }.is_null());
        // SAFETY: the committed page.
        let title = unsafe { std::slice::from_raw_parts_mut(base.cast::<u8>(), 4096) };
        let at = base as usize;
        let mut copied = Copied::default();
        title[16..32].fill(2);
        copied.found((0, 1), at + 16, 16);
        title[16..32].fill(3);
        copied.wrote(at + 16, 16);
        // Written over afterwards: what was there after the copy is kept.
        title[16..32].fill(4);
        copied.found((1, 0), at + 24, 8);
        copied.put(at + 24, &[8; 8], None);
        // Told of another copy than the one done, or of none: not kept.
        copied.found((0, 0), at + 40, 8);
        copied.wrote(at + 48, 8);
        copied.wrote(at + 56, 8);
        copied.put(at + 56, &[1; 8], None);
        // Told of, then not done: what it found is dropped at the next.
        copied.found((0, 0), at + 64, 8);
        copied.found((0, 0), at + 4090, 16);
        copied.wrote(at + 4090, 16);
        copied.found((0, 0), at + 100, COPIED_ONE + 1);
        copied.wrote(at + 100, COPIED_ONE + 1);
        // And at the next list.
        copied.found((0, 0), at + 64, 8);
        copied.list();
        let mut over = Over::default();
        copied.over(at + 20, at + 28, &|_| true, 5, &mut over);
        assert_eq!(over.put, [(at + 20, vec![2; 8].into(), vec![3; 8].into()), (at + 24, vec![4; 4].into(), vec![8; 4].into())]);
        assert_eq!(over.by, [(5, (0, 1)), (5, (1, 0))], "whose each is");
        // Each with where it stands: only those asked for.
        let mut over = Over::default();
        copied.over(at + 20, at + 28, &|stands| stands > (0, 1), 5, &mut over);
        assert_eq!(over.put, [(at + 24, vec![4; 4].into(), vec![8; 4].into())]);
        assert_eq!(copied.at.iter().map(|c| c.3).collect::<Vec<_>>(), [(0, 1), (1, 0)]);
        let mut over = Over::default();
        copied.over(at, at + 16, &|_| true, 5, &mut over);
        assert!(over.put.is_empty() && over.by.is_empty());
        assert_eq!(copied.at.len(), 2, "only the two copies told of first and in the page that is there are kept");
        assert_eq!(copied.bytes.len(), 2 * (16 + 8), "nothing of the others is left");
        let mut full = Copied::default();
        for _ in 0..COPIED_MOST / 4096 {
            full.found((0, 0), at, 4096);
            full.wrote(at, 4096);
        }
        full.found((0, 1), at, 1);
        full.wrote(at, 1);
        full.found((0, 1), at, 1);
        full.put(at, &[1], None);
        assert_eq!((full.at.len(), full.bytes.len()), (COPIED_MOST / 4096, 2 * COPIED_MOST));
        // The next list has a bound of its own.
        full.list();
        full.found((1, 0), at, 1);
        full.wrote(at, 1);
        assert_eq!((full.at.len(), full.bytes.len()), (COPIED_MOST / 4096 + 1, 2 * COPIED_MOST + 2));
        // Cleared for another submission: nothing kept, the bound anew.
        full.clear();
        full.found((0, 0), at, 4096);
        full.wrote(at, 4096);
        assert_eq!((full.at.len(), full.bytes.len()), (1, 2 * 4096));
        // SAFETY: our reservation.
        unsafe { VirtualFree(base, 0, MEM_RELEASE) };
    }

    /// A prepare kept ([`Prepared`]) of `copies`: destination, length, where
    /// it stands, and what it found and left (of `len` bytes each), in the
    /// order done.
    fn did(copies: &[(usize, usize, InOrder, &[u8], &[u8])]) -> Prepared {
        let mut did = Prepared { kept: true, ..Prepared::default() };
        for &(dst, len, at, found, left) in copies {
            did.copies.push((dst, len, at));
            did.copied.at.push((dst, len, did.copied.bytes.len(), at));
            did.copied.from.push(None);
            did.copied.bytes.extend_from_slice(&found[..len]);
            did.copied.bytes.extend_from_slice(&left[..len]);
        }
        did
    }

    /// A flight in the line of submission `number` that did `did`, with
    /// `lists` (none: a flight's lists are not looked at).
    fn flight_of(number: u64, lists: Vec<HostList>, did: Prepared) -> Late {
        let order = (0..lists.len()).collect();
        Late::Run(Flight {
            number,
            fence: 0,
            lists: lists.into_iter().map(crate::list::Detached::of).collect(),
            order,
            card: None,
            back: Vec::new(),
            own: None,
            texture_back_ranges: Vec::new(),
            did: Arc::new(did),
            known: None,
            later: None,
        })
    }

    /// A compare with no prepare beside it; `see` tells what wrote a fill.
    fn alone<'a>(see: &'a late::See<'a, ()>) -> late::Beside<'a, ()> {
        late::Beside {
            quiet: &|_, _, read| {
                read();
                true
            },
            hold: &|_, _, _| (),
            see,
        }
    }

    /// [`Taken::copied_over`] as the compare asks it, the sources as they
    /// are now.
    #[allow(clippy::too_many_arguments)]
    fn over_now<'a>(
        taken: &Taken,
        did: &'a Prepared,
        number: u64,
        behind: &'a [Late],
        line: &'a [(u64, Arc<Prepared>)],
        preparing: Option<&'a UnderWay>,
        from: usize,
        to: usize,
        at: Option<InOrder>,
    ) -> Over<'a> {
        let mut sources = taken.sources(did, from, to, at);
        for source in &mut sources {
            source.read();
        }
        taken.copied_over(did, number, behind, line, preparing, from, to, at, &sources)
    }

    /// What card steps took off a submission whose fills on the CPU stand
    /// at `cpu_at`, for the tests of the compare.
    fn taken_with(host: &Host, cpu_at: Vec<InOrder>) -> Taken {
        Taken {
            own: host.own_list().unwrap(),
            steps: Default::default(),
            copied: Vec::new(),
            sent: Vec::new(),
            cpu: Vec::new(),
            sent_at: Vec::new(),
            cpu_at,
        }
    }

    /// As a landing does: the list of ours goes back, closed.
    fn landed(taken: Taken) {
        taken.own.list.close();
        taken.landed(None, &Prepared::default(), false, 0, &[]);
    }

    /// The copies over a fill's place are told apart by whose they are: the
    /// submission's own, and flights not sent after it, count as its own;
    /// flights sent after it as later, with what they put there as kept
    /// when they were prepared. A prepare not kept, its own or a flight's,
    /// makes it not known.
    #[test]
    fn copies_over_a_place_are_told_by_whose_they_are() {
        let Some(host) = host() else {
            return; // no host GPU
        };
        let mine = did(&[(0x1000, 16, (0, 0), &[0; 16], &[1; 16])]);
        let flight = |number: u64, dst: usize| flight_of(number, Vec::new(), did(&[(dst, 16, (0, 0), &[0; 16], &[number as u8; 16])]));
        // Sent after it: 8; and, not as the line goes, one before it: 6.
        let behind = [flight(8, 0x1020), flight(6, 0x1040)];
        let taken = taken_with(host, Vec::new());
        let over = over_now(&taken, &mine, 7, &behind, &[], None, 0x1000, 0x1100, None);
        assert_eq!(over.own, [(0x1000, 0x1010), (0x1040, 0x1050)]);
        assert_eq!(over.later, [(0x1020, 0x1030)]);
        assert_eq!(over.put, [(0x1020, vec![0; 16].into(), vec![8; 16].into())]);
        assert!(!over.unknown);
        let over = over_now(&taken, &mine, 7, &behind, &[], None, 0x1028, 0x102c, None);
        assert_eq!((over.own, over.later, over.put), (vec![], vec![(0x1020, 0x1030)], vec![(0x1028, vec![0; 4].into(), vec![8; 4].into())]));
        assert!(over_now(&taken, &Prepared::default(), 7, &behind, &[], None, 0x1028, 0x102c, None).unknown, "its own not kept");
        let behind = [flight(8, 0x1020), flight_of(9, Vec::new(), Prepared::default())];
        assert!(over_now(&taken, &mine, 7, &behind, &[], None, 0x1028, 0x102c, None).unknown, "a flight's not kept");
        landed(taken);
    }

    /// The submission's own copies over a fill's place are told apart by
    /// where they stand in its order: one after the fill (later in its list,
    /// or in a later list of the submission) counts with the later copies and
    /// gives later; the same copy ahead of the fill is its own and gives
    /// copy; one ahead and one after over the same bytes give copy, as a
    /// change under one ahead does. Where it is not known where the fill
    /// stands, all count as ahead (copy); so does a copy of a list named
    /// twice that stands ahead of the fill's last place.
    #[test]
    fn own_copies_after_a_fill_count_as_later() {
        use late::Class::{Copy, Later};
        let Some(host) = host() else {
            return; // no host GPU
        };
        let dst = 0x7000usize;
        // What the fill read, what an own copy left there (all before the
        // landing, which puts nothing in), and what one ahead found there.
        let (read, left, was) = ([7u8; 16], [5u8; 16], [1u8; 16]);
        enum S {
            Fill,
            Copy([u8; 16], [u8; 16]),
        }
        // A submission of lists of fills of the place and copies into it,
        // in this order; what each copy found and left, as its prepare kept
        // it.
        let prepared = |runs: &[&[S]]| {
            let mut copies: Vec<(usize, usize, InOrder, &[u8], &[u8])> = Vec::new();
            for (k, steps) in runs.iter().enumerate() {
                for (i, step) in steps.iter().enumerate() {
                    if let S::Copy(found, left) = step {
                        copies.push((dst, 16, (k, i), found, left));
                    }
                }
            }
            did(&copies)
        };
        let mut taken = taken_with(host, vec![(1, 2)]);
        taken.sent = vec![(0x100, 16, 0)];
        taken.sent_at = vec![(0, 3)];
        assert_eq!((taken.stands(0), taken.stands(1), taken.stands(2)), (Some((0, 3)), Some((1, 2)), None), "those on the card first");
        let class = |runs: &[&[S]], at: Option<InOrder>| {
            let mine = prepared(runs);
            let over = over_now(&taken, &mine, 7, &[], &[], None, dst, dst + 16, at);
            late::class(dst, &read, Some(&left), &left, &[], &over, false)
        };
        // In one list: after the fill, ahead of it, one ahead and one after.
        let after: &[S] = &[S::Fill, S::Copy(read, left)];
        assert_eq!(class(&[after], Some((0, 0))), Later, "a copy after the fill");
        assert_eq!(class(&[&[S::Copy(read, left), S::Fill]], Some((0, 1))), Copy, "the same copy ahead of the fill");
        let both: &[S] = &[S::Copy(was, read), S::Fill, S::Copy(read, left)];
        assert_eq!(class(&[both], Some((0, 1))), Copy, "one ahead and one after over the same bytes");
        // Not known where the fill stands: copy.
        assert_eq!(class(&[after], None), Copy);
        // Across two lists: a copy in the second after a fill in the first;
        // a copy in the first ahead of a fill in the second.
        let (fill, copy): (&[S], &[S]) = (&[S::Fill], &[S::Copy(read, left)]);
        assert_eq!(class(&[fill, copy], Some((0, 0))), Later, "a copy in a later list");
        assert_eq!(class(&[copy, fill], Some((1, 0))), Copy, "a copy in an earlier list");
        // A list named twice: the fill at its last place, the copy of its
        // first place ahead of it.
        assert_eq!(class(&[after, after], Some((1, 0))), Copy, "a list named twice");
        landed(taken);
    }

    /// A page found written again by copies of submissions sent after it is
    /// learned as any other with the switch off. With it on it is counted
    /// apart and its fills do not wait, until it is found so with the switch
    /// off (the other half of an A/B) or something else writes it too; the
    /// own switch does not spare it, nor it a page our own writes wrote too.
    #[test]
    fn later_copies_are_learned_only_with_the_switch_off() {
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        use late::Class;
        let off: &dyn Fn(Class) -> bool = &|_| false;
        let later_on: &dyn Fn(Class) -> bool = &|c| c == Class::Later;
        let own_on: &dyn Fn(Class) -> bool = &|c| c == Class::Own;
        let both: &dyn Fn(Class) -> bool = &|_| true;
        let later = late::Seen { class: Class::Later, before: Some(11), landed: Some(0) };
        let own = late::Seen { class: Class::Own, before: Some(0), landed: Some(4) };
        let title = late::Seen { class: Class::Title, before: Some(4), landed: Some(0) };
        let (from, to) = (0x20_0000, 0x20_0100);
        let page = |spare: &dyn Fn(Class) -> bool| late::page_with(from + 16, from + 32, spare);
        let ways = || (page(off), page(later_on), page(own_on), page(both), late::spared());
        // Off: learned, and waited for while off.
        late::forget();
        late::learn(from, to, "on the CPU", later, off);
        assert_eq!(ways(), (Some(0x200), None, Some(0x200), None, 0));
        // On: counted apart; nothing waits for it.
        late::forget();
        late::learn(from, to, "on the CPU", later, later_on);
        assert_eq!(ways(), (None, None, None, None, 1));
        // Found so again with it off: learned, and waited for while off.
        late::learn(from, to, "on the CPU", later, off);
        assert_eq!(ways(), (Some(0x200), None, Some(0x200), None, 0));
        // The own switch alone does not spare it.
        late::forget();
        late::learn(from, to, "on the CPU", later, own_on);
        assert_eq!(ways(), (Some(0x200), None, Some(0x200), None, 0));
        // Our own writes and later copies, both spared: neither learns it;
        // then found with only the own switch on, it waits while the later
        // one is off.
        late::forget();
        late::learn(from, to, "on the CPU", own, both);
        late::learn(from, to, "on the CPU", later, both);
        assert_eq!(ways(), (None, None, None, None, 1));
        late::learn(from, to, "on the CPU", later, own_on);
        assert_eq!(ways(), (Some(0x200), Some(0x200), Some(0x200), None, 0));
        // Written by something else too, in either order: waited for always.
        for order in [[later, title], [title, later]] {
            late::forget();
            for seen in order {
                late::learn(from, to, "on the CPU", seen, both);
            }
            assert_eq!(ways(), (Some(0x200), Some(0x200), Some(0x200), Some(0x200), 0));
        }
        late::forget();
    }

    /// A page found written again by our own writes alone is learned as any
    /// other with the switch off. With it on it is counted apart and its fills
    /// do not wait, until it is found so with the switch off (the other half
    /// of an A/B) or something else writes it too.
    #[test]
    fn our_own_writes_are_learned_only_with_the_switch_off() {
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        let (off, on): (&dyn Fn(late::Class) -> bool, &dyn Fn(late::Class) -> bool) = (&|_| false, &|_| true);
        let own = late::Seen { class: late::Class::Own, before: Some(0), landed: Some(4) };
        let title = late::Seen { class: late::Class::Title, before: Some(4), landed: Some(0) };
        let ahead = late::Seen { class: late::Class::Ahead, before: Some(0), landed: Some(4) };
        let (from, to) = (0x10_0000, 0x10_0100);
        let page = |spare: &dyn Fn(late::Class) -> bool| late::page_with(from + 16, from + 32, spare);
        // Off: learned, and waited for while off.
        late::forget();
        late::learn(from, to, "on the CPU", own, off);
        assert_eq!((page(off), page(on), late::spared()), (Some(0x100), None, 0));
        // On: counted apart; nothing waits for it.
        late::forget();
        late::learn(from, to, "on the CPU", own, on);
        assert_eq!((page(off), page(on), late::spared()), (None, None, 1));
        // Found so again with it off: learned.
        late::learn(from, to, "on the CPU", own, off);
        assert_eq!((page(off), page(on), late::spared()), (Some(0x100), None, 0));
        // Written by something else too, in either order: waited for both ways.
        for order in [[own, title], [title, own]] {
            late::forget();
            for seen in order {
                late::learn(from, to, "on the CPU", seen, on);
            }
            assert_eq!((page(off), page(on), late::spared()), (Some(0x100), Some(0x100), 0));
        }
        // With a flight landed ahead: learned with it on too.
        late::forget();
        late::learn(from, to, "on the CPU", ahead, on);
        assert_eq!((page(off), page(on), late::spared()), (Some(0x100), Some(0x100), 0));
        late::forget();
    }

    /// Through the compare, with the switch as the tests have it (off): each
    /// class is counted, and every one is learned.
    #[test]
    fn every_class_is_counted_and_learned_with_the_switch_off() {
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        late::forget();
        assert!(!late::spares_own());
        // (A page more than the fills: the first starts where one does.)
        let memory = vec![0u8; 7 * 4096];
        let page = (memory.as_ptr() as usize).next_multiple_of(4096);
        // Upload memory as filled: zeros; title memory written again since.
        let upload = vec![0u8; 6 * 64];
        let up = upload.as_ptr() as usize;
        let cpu: Vec<(usize, usize, usize)> = (0..6).map(|i| (up + i * 64, page + i * 4096, 64)).collect();
        for &(_, src, _) in &cpu {
            // SAFETY: inside `memory`.
            unsafe { *(src as *mut u8) = 1 };
        }
        assert!(!late::spares_later());
        use late::Class::{Ahead, Copy, Later, Meanwhile, Own, Title};
        let classes = [Own, Title, Meanwhile, Copy, Ahead, Later];
        let was: Vec<u64> = late::CLASSES.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        late::landed_cpu(&cpu, 0, &alone(&|_, i, _, _, _| late::Seen { class: classes[i], before: None, landed: None }));
        let now: Vec<u64> = late::CLASSES.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        assert_eq!(now.iter().zip(&was).map(|(n, w)| n - w).collect::<Vec<_>>(), [1, 1, 1, 1, 1, 1]);
        assert_eq!(classes.map(late::Class::name), ["own", "title", "meanwhile", "copy", "ahead", "later"]);
        for &(_, src, len) in &cpu {
            assert!(late::written(src, src + len), "{src:#x}");
        }
        late::forget();
        drop((memory, upload));
    }

    /// A submission's wait for a learned page is named once a page.
    #[test]
    fn a_wait_for_a_learned_page_is_named_once_a_page() {
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        late::forget();
        assert!(late::first_refusal(7));
        assert!(!late::first_refusal(7));
        assert!(late::first_refusal(8));
        late::forget();
        assert!(late::first_refusal(7), "named again after the pages are forgotten");
        late::forget();
    }

    /// What title memory held where the fills read is kept fill by fill, once
    /// for the fills of one place, and is not there for memory that could
    /// not be read; a new snapshot drops the old.
    #[test]
    fn the_bytes_before_a_landing_are_kept_fill_by_fill() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        // A page of title memory and one reserved behind it, not there.
        // SAFETY: plain allocations of our own.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 8192, MEM_RESERVE, PAGE_READWRITE) };
        assert!(!base.is_null());
        // SAFETY: as above, inside the reservation.
        assert!(!unsafe { VirtualAlloc(base, 4096, MEM_COMMIT, PAGE_READWRITE) }.is_null());
        // SAFETY: the committed page.
        let title = unsafe { std::slice::from_raw_parts_mut(base.cast::<u8>(), 4096) };
        for (i, b) in title.iter_mut().enumerate() {
            *b = i as u8;
        }
        let at = base as usize;
        let mut before = Before::default();
        before.take([(at + 16, 32), (at + 100, 8), (at + 16, 32), (at + 4000, 200)].into_iter());
        // The landing writes afterwards.
        title[16] = 0xff;
        title[100] = 0xff;
        let was: Vec<u8> = (16..48).collect();
        assert_eq!(before.of(0, 32), Some(&was[..]));
        assert_eq!(before.of(2, 32), Some(&was[..]));
        assert_eq!(before.of(1, 8), Some(&[100u8, 101, 102, 103, 104, 105, 106, 107][..]));
        assert_eq!(before.of(3, 200), None, "runs into the page that is not there");
        assert_eq!(before.of(4, 1), None);
        assert_eq!(before.bytes.len(), 40, "each place once");
        before.take([(at, 4)].into_iter());
        assert_eq!(before.of(0, 4), Some(&[0u8, 1, 2, 3][..]));
        assert_eq!(before.of(1, 8), None);
        // SAFETY: our reservation.
        unsafe { VirtualFree(base, 0, MEM_RELEASE) };
    }

    /// A landing keeps what it writes over its fills' places, and only that.
    #[test]
    fn a_landing_keeps_what_it_writes_over_its_fills() {
        let mut landing = Landing { fills: vec![(100, 200), (300, 400)], put: Vec::new() };
        for (from, to) in [(0, 50), (150, 160), (190, 310), (400, 500), (155, 170)] {
            landing.wrote(from, to);
        }
        assert_eq!(landing.over(100, 200), [(150, 170), (190, 310)]);
        assert_eq!(landing.over(300, 400), [(190, 310)]);
        assert_eq!(landing.over(0, 100), []);
        assert_eq!(landing.over(400, 600), []);
    }

    /// Prepares `runs` as a submission does on the CPU, what it does kept
    /// (each list at its place among them), with the steps `taken` (list's
    /// place, step) left out as those done on the card are.
    fn prepare(runs: &[&HostList], taken: &[InOrder]) -> Prepared {
        prepare_kept(runs, taken, false)
    }

    /// [`prepare`], and what the copies read from their sources is kept if
    /// `sources` ([`keeps_sources`]).
    fn prepare_kept(runs: &[&HostList], taken: &[InOrder], sources: bool) -> Prepared {
        // (One of its own: the tests run beside one another.)
        let preparing = Preparing::default();
        preparing.begin(0, Prepared::take(true, if sources { vec![(0, usize::MAX)] } else { Vec::new() }));
        let mut batch = Batch::default();
        for (k, list) in runs.iter().enumerate() {
            list.run_deferred(&mut batch, &[], Some((&preparing, k)), |i| taken.contains(&(k, i)));
        }
        batch.fill();
        batch.flush();
        preparing.join_line(0, |did| did)
    }

    /// The copies a submission does in title memory on the CPU are kept as
    /// its prepare does them, each where it stands (a list named twice at
    /// both places), and found over a fill's place; not one card steps took
    /// off it, nor anything of a prepare not kept. What each found and left
    /// is kept beside.
    #[test]
    fn copies_of_ours_on_the_cpu_are_found_over_a_place() {
        let Some(host) = host() else {
            return; // no host GPU
        };
        let mut title = vec![0u8; 0x400];
        let at = title.as_mut_ptr() as usize;
        title[0x300..0x340].fill(3);
        title[0x340..0x380].fill(4);
        let mut upload = vec![0u8; 0x200];
        let list = host.new_list().unwrap();
        // Two copies (apart, so not joined into one) and a fill.
        list.defer_copy(at as *mut u8, (at + 0x300) as *const u8, 64);
        list.defer_copy((at + 0x100) as *mut u8, (at + 0x340) as *const u8, 64);
        list.defer_fill(upload.as_mut_ptr(), at as *const u8, 0x200);
        list.close();
        let found = |did: &Prepared, from: usize, to: usize| {
            let mut found = Vec::new();
            did.over(from, to, &mut |stands, range| found.push((stands, range)));
            found
        };
        let did = prepare(&[&list], &[]);
        assert_eq!(found(&did, at, at + 0x200), [((0, 0), (at, at + 64)), ((0, 1), (at + 0x100, at + 0x140))]);
        assert_eq!(found(&did, at + 0x40, at + 0x100), []);
        let mut over = Over::default();
        did.copied.over(at, at + 0x200, &|_| true, 0, &mut over);
        assert_eq!(over.put, [(at, vec![0; 64].into(), vec![3; 64].into()), (at + 0x100, vec![0; 64].into(), vec![4; 64].into())]);
        assert_eq!(upload[..0x40], [3; 0x40], "the fill came after the copy");
        let did = prepare(&[&list], &[(0, 0)]);
        assert_eq!(found(&did, at, at + 0x200), [((0, 1), (at + 0x100, at + 0x140))], "the first is done on the card");
        let did = prepare(&[&list, &list], &[]);
        let places: Vec<InOrder> = found(&did, at, at + 0x200).iter().map(|f| f.0).collect();
        assert_eq!(places, [(0, 0), (0, 1), (1, 0), (1, 1)], "a list named twice");
        let mut batch = Batch::default();
        let mut none = Prepared::take(false, Vec::new());
        assert!(!none.kept);
        list.run_deferred(&mut batch, &[], None, |_| false);
        assert!(found(&none, at, at + 0x200).is_empty());
        none.list();
        drop((title, upload));
    }

    /// A list of the submission that is reset and recorded again for a
    /// later one, as the title does with its lists frame after frame, whose
    /// copy writes the place the first one's fill read: later, as the
    /// submission's prepare did no copy there and the later one's did. (At
    /// 7977f3ac, which read the list as it is at the landing, copy: the
    /// later copy was taken for one of its own, at the fill's place.) And
    /// the same list in two later flights, each copying over the place in
    /// turn: later only with both, in their order.
    #[test]
    fn a_list_used_again_is_read_as_each_prepare_did() {
        use late::Class::{Copy, Later};
        let Some(host) = host() else {
            return; // no host GPU
        };
        let mut title = vec![0u8; 256];
        let place = title.as_mut_ptr() as usize;
        title[..16].fill(7);
        title[64..80].fill(5);
        title[96..112].fill(9);
        let (five, nine) = (place + 64, place + 96);
        let mut upload = [0u8; 16];
        let list = host.new_list().unwrap();
        list.defer_fill(upload.as_mut_ptr(), place as *const u8, 16);
        list.close();
        let mine = prepare(&[&list], &[]);
        assert_eq!(upload, [7; 16]);
        // Used again by a later submission: a copy over what the fill read.
        list.reset();
        list.defer_copy(place as *mut u8, five as *const u8, 16);
        list.close();
        let second = prepare(&[&list], &[]);
        assert_eq!(title[..16], [5; 16]);
        let taken = taken_with(host, vec![(0, 0)]);
        let class = |behind: &[Late], now: u8| {
            let over = over_now(&taken, &mine, 7, behind, &[], None, place, place + 16, taken.stands(0));
            late::class(place, &[7; 16], Some(&[now; 16]), &[now; 16], &[], &over, false)
        };
        let behind = [flight_of(8, vec![list], second.clone())];
        assert_eq!(class(&behind, 5), Later, "used again by a later submission");
        // And again by the one after it, from the other source, while the
        // flight before still holds it.
        let Late::Run(f) = &behind[0] else { unreachable!() };
        let list = f.lists[0].host();
        list.reset();
        list.defer_copy(place as *mut u8, nine as *const u8, 16);
        list.close();
        let third = prepare(&[list], &[]);
        assert_eq!(title[..16], [9; 16]);
        let both = [flight_of(8, Vec::new(), second.clone()), flight_of(9, Vec::new(), third.clone())];
        assert_eq!(class(&both, 9), Later, "in two later flights");
        // The second alone, or both the other way round: copy.
        assert_eq!(class(&both[1..], 9), Copy);
        let swapped = [flight_of(8, Vec::new(), third), flight_of(9, Vec::new(), second)];
        assert_eq!(class(&swapped, 9), Copy, "in the other order");
        drop(behind);
        landed(taken);
        drop((title, upload));
    }
    /// A later submission that names its list twice does the list's copy
    /// twice: the first time over what the fill read, the second over what
    /// the first left. Kept as its prepare did both, that is later. As
    /// 7977f3ac read it, the list's last prepare once for each time it was
    /// named (what the second time found and left, twice), copy.
    #[test]
    fn a_list_named_twice_by_a_later_submission_gives_both_runs() {
        use late::Class::{Copy, Later};
        let Some(host) = host() else {
            return; // no host GPU
        };
        let mut title = vec![0u8; 128];
        let place = title.as_mut_ptr() as usize;
        title[..16].fill(7);
        title[64..80].fill(5);
        let list = host.new_list().unwrap();
        list.defer_copy(place as *mut u8, (place + 64) as *const u8, 16);
        list.close();
        let twice = prepare(&[&list, &list], &[]);
        assert_eq!(title[..16], [5; 16]);
        let taken = taken_with(host, vec![(0, 0)]);
        let class = |did: Prepared| {
            let behind = [flight_of(8, Vec::new(), did)];
            let mine = Prepared { kept: true, ..Prepared::default() };
            let over = over_now(&taken, &mine, 7, &behind, &[], None, place, place + 16, taken.stands(0));
            late::class(place, &[7; 16], Some(&[5; 16]), &[5; 16], &[], &over, false)
        };
        assert_eq!(class(twice), Later);
        let last = (place, 16, (1, 0), &[5u8; 16][..], &[5u8; 16][..]);
        assert_eq!(class(did(&[last, last])), Copy, "as 7977f3ac read it");
        landed(taken);
        drop((list, title));
    }

    /// For the tests of a landing beside a prepare: title memory with the
    /// place of a fill (16 bytes of 7, what it read) and two sources (5s and
    /// 9s); submission A (number 7), whose fill on the CPU read the place,
    /// its landing begun (title memory still holds what the fill read);
    /// and B's list, which copies over the place from the one source and
    /// then from the other.
    fn beside_a_prepare(host: &Host) -> (Vec<u8>, Box<[u8; 16]>, Taken, Landing, HostList) {
        let mut title = vec![0u8; 256];
        let place = title.as_mut_ptr() as usize;
        title[..16].fill(7);
        title[64..80].fill(5);
        title[96..112].fill(9);
        let upload = Box::new([7u8; 16]);
        let mut a = taken_with(host, vec![(0, 0)]);
        a.cpu = vec![(upload.as_ptr() as usize, place, 16)];
        a.before_landing();
        // As a landing does: the list of ours goes back, closed.
        a.own.list.close();
        let landing = Landing { fills: vec![(place, place + 16)], put: Vec::new() };
        let b = host.new_list().unwrap();
        b.defer_copy(place as *mut u8, (place + 64) as *const u8, 16);
        b.defer_copy(place as *mut u8, (place + 96) as *const u8, 16);
        b.close();
        (title, upload, a, landing, b)
    }

    /// The fills found written again by class since `before`.
    fn classes_since(before: &[u64]) -> Vec<u64> {
        late::CLASSES.iter().zip(before).map(|(n, b)| n.load(Ordering::Relaxed) - b).collect()
    }

    fn classes_now() -> Vec<u64> {
        late::CLASSES.iter().map(|n| n.load(Ordering::Relaxed)).collect()
    }

    /// The race of run t18u: submission A lands while B, sent after it, is
    /// part way through its prepare, between its two copies; the first wrote
    /// over what a fill of A read, after A's landing began. The compare reads
    /// B's prepare where it is being built ([`UNDER_WAY`]), its number (8)
    /// above A's: later. (At 240d05da, which looked at the flights alone, B's
    /// copy was nobody's: meanwhile, and learned.)
    #[test]
    fn a_copy_of_a_submission_being_prepared_is_seen_by_a_landing() {
        use std::sync::mpsc;
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(host) = host() else {
            return; // no host GPU
        };
        late::forget();
        let (title, upload, a, landing, b) = beside_a_prepare(host);
        let before = classes_now();
        // B's first copy is done: A lands, and B goes on when it has.
        let (copied, copied_rx) = mpsc::channel::<()>();
        let (landed, landed_rx) = mpsc::channel::<()>();
        let landed_rx = Mutex::new(landed_rx);
        let (me, first) = (std::thread::current().id(), std::sync::atomic::AtomicBool::new(true));
        hook::set(Some(Arc::new(move |at| {
            if at == hook::At::Copied && std::thread::current().id() == me && first.swap(false, Ordering::Relaxed) {
                copied.send(()).unwrap();
                let landed = landed_rx.lock().unwrap().recv_timeout(std::time::Duration::from_secs(20));
                landed.expect("A landed");
            }
        })));
        let lander = std::thread::spawn(move || {
            copied_rx.recv_timeout(std::time::Duration::from_secs(20)).expect("B's first copy");
            a.landed(Some(&landing), &Prepared { kept: true, ..Prepared::default() }, false, 7, &[]);
            landed.send(()).unwrap();
        });
        UNDER_WAY.begin(8, Prepared::take(true, Vec::new()));
        let mut batch = Batch::default();
        b.run_deferred(&mut batch, &[], Some((&UNDER_WAY, 0)), |_| false);
        let did = UNDER_WAY.join_line(8, |did| did);
        hook::set(None);
        lander.join().unwrap();
        assert_eq!(title[..16], [9; 16], "both of B's copies were done");
        assert_eq!(did.copies.len(), 2, "and kept");
        let found = classes_since(&before);
        assert_eq!((found[late::Class::Meanwhile as usize], found[late::Class::Later as usize]), (0, 1), "later, not meanwhile: {found:?}");
        assert!(late::written(title.as_ptr() as usize, title.as_ptr() as usize + 16), "learned with the switch off");
        late::forget();
        drop((title, upload, b));
    }

    /// A copy that the submission being prepared does after a compare read
    /// title memory at a fill is not needed by that compare, nor taken by it:
    /// it waits until the compare is done with the fill (the lock is held
    /// from the read on), and the fill is later from B's first copy alone,
    /// though the second copies over the place again before the landing is
    /// over. Taken, the chain would end in what the second left, which title
    /// memory did not hold when it was read: copy.
    #[test]
    fn a_copy_after_the_compare_read_is_not_taken() {
        use std::sync::atomic::{AtomicBool, AtomicU32};
        use std::sync::mpsc;
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(host) = host() else {
            return; // no host GPU
        };
        late::forget();
        let (title, upload, a, landing, b) = beside_a_prepare(host);
        let before = classes_now();
        // B's copies done so far, and how many of them the compare had
        // seen done when it was let go.
        let done = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(AtomicU32::new(u32::MAX));
        let (copied, copied_rx) = mpsc::channel::<()>();
        let (seeing, seeing_rx) = mpsc::channel::<()>();
        let seeing_rx = Mutex::new(seeing_rx);
        let (me, told) = (std::thread::current().id(), AtomicBool::new(false));
        let (d, s) = (done.clone(), seen.clone());
        hook::set(Some(Arc::new(move |at| match at {
            hook::At::Copied if std::thread::current().id() == me => {
                if d.fetch_add(1, Ordering::SeqCst) == 0 {
                    // The second copy is tried once the compare has read.
                    copied.send(()).unwrap();
                    seeing_rx.lock().unwrap().recv_timeout(std::time::Duration::from_secs(20)).expect("the compare read");
                }
            }
            hook::At::Read if std::thread::current().id() != me && !told.swap(true, Ordering::SeqCst) => {
                seeing.send(()).unwrap();
                // Time for the second copy, if it could come now.
                let waited = std::time::Instant::now();
                while d.load(Ordering::SeqCst) < 2 && waited.elapsed() < std::time::Duration::from_millis(300) {
                    std::thread::yield_now();
                }
                s.store(d.load(Ordering::SeqCst), Ordering::SeqCst);
            }
            _ => {}
        })));
        let lander = std::thread::spawn(move || {
            copied_rx.recv_timeout(std::time::Duration::from_secs(20)).expect("B's first copy");
            a.landed(Some(&landing), &Prepared { kept: true, ..Prepared::default() }, false, 7, &[]);
        });
        UNDER_WAY.begin(8, Prepared::take(true, Vec::new()));
        let mut batch = Batch::default();
        b.run_deferred(&mut batch, &[], Some((&UNDER_WAY, 0)), |_| false);
        let did = UNDER_WAY.join_line(8, |did| did);
        hook::set(None);
        lander.join().unwrap();
        assert_eq!((&title[..16], did.copies.len()), (&[9u8; 16][..], 2), "both of B's copies were done and kept");
        let found = classes_since(&before);
        assert_eq!(found[late::Class::Later as usize], 1, "later from the first copy alone: {found:?}");
        assert_eq!(seen.load(Ordering::SeqCst), 1, "the second copy waited for the compare");
        late::forget();
        drop((title, upload, b));
    }

    /// A fill that still holds what it read is found so without a lock, a
    /// copy of a submission being prepared under way elsewhere or not; one
    /// that differs takes it once.
    #[test]
    fn an_unchanged_fill_takes_no_lock() {
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(host) = host() else {
            return; // no host GPU
        };
        late::forget();
        let locked_landing = |changed: bool| {
            let (mut title, upload, a, landing, b) = beside_a_prepare(host);
            if changed {
                title[3] = 8;
            }
            let before = LOCKED.get();
            a.landed(Some(&landing), &Prepared { kept: true, ..Prepared::default() }, false, 7, &[]);
            drop((title, upload, b));
            LOCKED.get() - before
        };
        assert_eq!((locked_landing(false), locked_landing(true)), (0, 1));
        // With a copy noted elsewhere.
        let other = [0u8; 16];
        UNDER_WAY.begin(8, Prepared::take(true, Vec::new()));
        let busy = UNDER_WAY.note(other.as_ptr() as usize, 16).expect("a prepare is kept");
        assert_eq!((locked_landing(false), locked_landing(true)), (0, 1));
        drop(busy);
        UNDER_WAY.end(8);
        late::forget();
    }

    /// A read counts as quiet only if no copy over it was under way at any
    /// moment of it: one over it keeps it from being done, one that begins
    /// or is done meanwhile makes it not known (it may have been over the
    /// fill), one elsewhere all the while does not matter.
    #[test]
    fn a_read_is_quiet_only_with_no_copy_over_it() {
        let p = Preparing::default();
        p.begin(8, Prepared::take(true, Vec::new()));
        let mut reads = 0;
        assert!(p.quiet(0x1000, 0x1010, &mut || reads += 1), "none under way");
        let over = p.note(0x100c, 16).unwrap();
        assert!(!p.quiet(0x1000, 0x1010, &mut || reads += 1), "one over it");
        assert_eq!(reads, 1, "and not read");
        assert!(p.quiet(0x1020, 0x1030, &mut || reads += 1), "beside it");
        drop(over);
        assert!(p.quiet(0x1000, 0x1010, &mut || reads += 1), "that one done");
        let again = p.note(0x1000, 4).unwrap();
        assert!(!p.quiet(0x1000, 0x1010, &mut || reads += 1), "another over it");
        drop(again);
        assert_eq!(reads, 3);
        // Begun and done during the read, over it or not.
        for place in [0x1000, 0x2000] {
            assert!(!p.quiet(0x1000, 0x1010, &mut || drop(p.note(place, 16))), "a copy at {place:#x} during the read");
        }
        // One elsewhere done during the read, and one over it begun.
        let mut elsewhere = Some(p.note(0x2000, 16).unwrap());
        let mut then = None;
        assert!(!p.quiet(0x1000, 0x1010, &mut || {
            drop(elsewhere.take());
            then = p.note(0x1000, 16);
        }));
        drop(then);
        assert!(p.lock().busy.is_none());
        p.end(8);
    }

    /// A compare whose fill a copy of the submission being prepared is under
    /// way over waits for that one, though title memory still holds what the
    /// fill read (it stands still before its first byte): what the copy puts
    /// is then in what is read, and in the record. Later, and nothing else.
    #[test]
    fn a_compare_waits_for_a_copy_under_way_over_its_fill() {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc;
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(host) = host() else {
            return; // no host GPU
        };
        late::forget();
        let (title, upload, a, landing, b) = beside_a_prepare(host);
        let before = classes_now();
        let (noted, noted_rx) = mpsc::channel::<()>();
        let (waits, waits_rx) = mpsc::channel::<()>();
        let waits_rx = Mutex::new(waits_rx);
        let waited = Arc::new(AtomicBool::new(false));
        let (me, first, w) = (std::thread::current().id(), AtomicBool::new(true), waited.clone());
        hook::set(Some(Arc::new(move |at| match at {
            hook::At::Noted if std::thread::current().id() == me && first.swap(false, Ordering::SeqCst) => {
                noted.send(()).unwrap();
                let came = waits_rx.lock().unwrap().recv_timeout(std::time::Duration::from_secs(2));
                w.store(came.is_ok(), Ordering::SeqCst);
            }
            hook::At::Waits if std::thread::current().id() != me => _ = waits.send(()),
            _ => {}
        })));
        let lander = std::thread::spawn(move || {
            noted_rx.recv_timeout(std::time::Duration::from_secs(20)).expect("B's first copy noted");
            a.landed(Some(&landing), &Prepared { kept: true, ..Prepared::default() }, false, 7, &[]);
        });
        UNDER_WAY.begin(8, Prepared::take(true, Vec::new()));
        let mut batch = Batch::default();
        b.run_deferred(&mut batch, &[], Some((&UNDER_WAY, 0)), |_| false);
        // (B joins the line when A has landed: its record stays to be read.)
        lander.join().unwrap();
        let did = UNDER_WAY.join_line(8, |did| did);
        hook::set(None);
        assert_eq!((&title[..16], did.copies.len()), (&[9u8; 16][..], 2), "both of B's copies were done and kept");
        assert!(waited.load(Ordering::SeqCst), "the compare waited for the copy under way");
        let found = classes_since(&before);
        assert_eq!((found.iter().sum::<u64>(), found[late::Class::Later as usize]), (1, 1), "later: {found:?}");
        late::forget();
        drop((title, upload, b));
    }

    /// What counts of a fill is what it holds when it is read under the
    /// lock, with the record of that moment: B's second copy, done between
    /// the look without the lock and the one with it, is in both. Later.
    /// (Were the first look's bytes kept, the chain would end in what the
    /// second copy left: copy.)
    #[test]
    fn a_fill_that_differs_is_read_again_under_the_lock() {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc;
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(host) = host() else {
            return; // no host GPU
        };
        late::forget();
        let (title, upload, a, landing, b) = beside_a_prepare(host);
        let before = classes_now();
        let (copied, copied_rx) = mpsc::channel::<()>();
        let (differs, differs_rx) = mpsc::channel::<()>();
        let (again, again_rx) = mpsc::channel::<()>();
        let (differs_rx, again_rx) = (Mutex::new(differs_rx), Mutex::new(again_rx));
        let (me, first, told) = (std::thread::current().id(), AtomicBool::new(true), AtomicBool::new(false));
        hook::set(Some(Arc::new(move |at| match at {
            hook::At::Copied if std::thread::current().id() == me => {
                if first.swap(false, Ordering::SeqCst) {
                    copied.send(()).unwrap();
                    differs_rx.lock().unwrap().recv_timeout(std::time::Duration::from_secs(20)).expect("the first look");
                } else {
                    _ = again.send(());
                }
            }
            hook::At::Differs if std::thread::current().id() != me && !told.swap(true, Ordering::SeqCst) => {
                differs.send(()).unwrap();
                again_rx.lock().unwrap().recv_timeout(std::time::Duration::from_secs(20)).expect("B's second copy");
            }
            _ => {}
        })));
        let lander = std::thread::spawn(move || {
            copied_rx.recv_timeout(std::time::Duration::from_secs(20)).expect("B's first copy");
            a.landed(Some(&landing), &Prepared { kept: true, ..Prepared::default() }, false, 7, &[]);
        });
        UNDER_WAY.begin(8, Prepared::take(true, Vec::new()));
        let mut batch = Batch::default();
        b.run_deferred(&mut batch, &[], Some((&UNDER_WAY, 0)), |_| false);
        lander.join().unwrap();
        let did = UNDER_WAY.join_line(8, |did| did);
        hook::set(None);
        assert_eq!((&title[..16], did.copies.len()), (&[9u8; 16][..], 2), "both of B's copies were done and kept");
        let found = classes_since(&before);
        assert_eq!((found.iter().sum::<u64>(), found[late::Class::Later as usize]), (1, 1), "later: {found:?}");
        late::forget();
        drop((title, upload, b));
    }

    /// A copy of the submission being prepared that is under way elsewhere
    /// (it may wait for a change of mapping, up to seconds) holds up no
    /// compare: A lands while it stands still, a fill of it that a copy
    /// before that one changed later.
    #[test]
    fn a_copy_under_way_elsewhere_holds_up_no_compare() {
        use std::sync::atomic::AtomicU32;
        use std::sync::mpsc;
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(host) = host() else {
            return; // no host GPU
        };
        late::forget();
        let (title, upload, a, landing, b) = beside_a_prepare(host);
        let place = title.as_ptr() as usize;
        drop(b);
        let b = host.new_list().unwrap();
        b.defer_copy(place as *mut u8, (place + 64) as *const u8, 16);
        b.defer_copy((place + 192) as *mut u8, (place + 96) as *const u8, 16);
        b.close();
        let before = classes_now();
        let (noted, noted_rx) = mpsc::channel::<()>();
        let (landed, landed_rx) = mpsc::channel::<()>();
        let landed_rx = Mutex::new(landed_rx);
        let (me, copies) = (std::thread::current().id(), AtomicU32::new(0));
        let beside = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let went = beside.clone();
        hook::set(Some(Arc::new(move |at| {
            if at == hook::At::Noted && std::thread::current().id() == me && copies.fetch_add(1, Ordering::SeqCst) == 1 {
                noted.send(()).unwrap();
                let came = landed_rx.lock().unwrap().recv_timeout(std::time::Duration::from_secs(5));
                went.store(came.is_ok(), Ordering::SeqCst);
            }
        })));
        let lander = std::thread::spawn(move || {
            noted_rx.recv_timeout(std::time::Duration::from_secs(20)).expect("B's second copy noted");
            a.landed(Some(&landing), &Prepared { kept: true, ..Prepared::default() }, false, 7, &[]);
            _ = landed.send(());
        });
        UNDER_WAY.begin(8, Prepared::take(true, Vec::new()));
        let mut batch = Batch::default();
        b.run_deferred(&mut batch, &[], Some((&UNDER_WAY, 0)), |_| false);
        lander.join().unwrap();
        let did = UNDER_WAY.join_line(8, |did| did);
        hook::set(None);
        assert_eq!((title[0], title[192], did.copies.len()), (5, 9, 2), "both of B's copies were done and kept");
        assert!(beside.load(Ordering::SeqCst), "A landed while B's second copy stood still");
        let found = classes_since(&before);
        assert_eq!((found.iter().sum::<u64>(), found[late::Class::Later as usize]), (1, 1), "later: {found:?}");
        late::forget();
        drop((title, upload, b));
    }

    /// Of the line a compare looks at the flights that had joined when it
    /// read the fill; and what it cut from the one being prepared is what
    /// that one did over the fill alone.
    #[test]
    fn a_compare_takes_what_was_there_when_it_read() {
        let bytes: Vec<u8> = (0..96).collect();
        let kept = |i: usize| (&bytes[32 * i..][..16], &bytes[32 * i + 16..][..16]);
        let copies = [(0x1000, 0), (0x1008, 1), (0x1020, 2)].map(|(dst, i)| (dst, 16, (0, i), kept(i).0, kept(i).1));
        let line = [flight_of(8, Vec::new(), did(&copies[..1])), flight_of(9, Vec::new(), did(&copies[1..]))];
        let numbers = |joined: u64| in_line(&line, joined).iter().map(|f| f.0).collect::<Vec<_>>();
        assert_eq!((numbers(7), numbers(8), numbers(9)), (vec![], vec![8], vec![8, 9]));
        let cut = UnderWay { number: 10, did: did(&copies) }.cut(0x100c, 0x1014);
        assert_eq!(cut.did.copies, [(0x1000, 16, (0, 0)), (0x1008, 16, (0, 1))]);
        let (mut whole, mut of_cut) = (Over::default(), Over::default());
        let all = did(&copies);
        all.copied.over(0x100c, 0x1014, &|_| true, 10, &mut whole);
        cut.did.copied.over(0x100c, 0x1014, &|_| true, 10, &mut of_cut);
        assert_eq!((&of_cut.put, &of_cut.by), (&whole.put, &whole.by));
        let (first, second) = ((&bytes[12..16], &bytes[28..32]), (&bytes[36..44], &bytes[52..60]));
        assert_eq!(of_cut.put, [(0x100c, first.0.into(), first.1.into()), (0x100c, second.0.into(), second.1.into())]);
        assert!(cut.did.kept && cut.number == 10);
    }

    /// What copies read from their sources is kept only of those over a
    /// place it may be asked for, in part or whole, copies at their place
    /// too; what they found and left is kept of all.
    #[test]
    fn sources_are_kept_only_over_the_fills() {
        let mut title = vec![0u8; 512];
        let at = title.as_mut_ptr() as usize;
        for (i, b) in title[256..].iter_mut().enumerate() {
            *b = i as u8;
        }
        let p = Preparing::default();
        p.begin(8, Prepared::take(true, vec![(at + 16, at + 32)]));
        // (To, out of, bytes; the last two at their place.)
        let steps = [(8usize, 256usize, 16usize), (24, 300, 4), (32, 320, 16), (0, 340, 16), (28, 360, 8), (64, 380, 8)];
        for (i, &(to, from, len)) in steps.iter().enumerate() {
            let (dst, src) = (at + to, at + from);
            let copy = || copy_mapped(dst as *mut u8, src as *const u8, len, false);
            if i < 4 {
                p.copy((0, i), dst, src, len, copy);
            } else {
                let bytes: Vec<u8> = (from - 256..).take(len).map(|b| b as u8).collect();
                let put = p.placed((0, i), dst, src, len, true, || {
                    copy();
                    Some(bytes.clone())
                });
                assert_eq!(put, Some(bytes));
            }
        }
        // (One left to its landing.)
        assert_eq!(p.placed((0, 6), at + 16, at + 256, 8, false, || None), None);
        let did = p.join_line(8, |did| did);
        assert_eq!((did.copies.len(), did.copied.at.len()), (7, 6));
        let kept: Vec<bool> = did.copied.from.iter().map(Option::is_some).collect();
        assert_eq!(kept, [true, true, false, false, true, false]);
        for i in [0, 1, 4] {
            let (to, from, len) = steps[i];
            assert_eq!(did.copied.source_of((0, i), at + to, len), Some((at + from, &title[from..from + len])), "copy {i}");
        }
        drop(title);
    }

    /// The first byte where the chain of later breaks, asked copy by copy, is
    /// the one that asking byte by byte gives: random chains over a fill,
    /// with and without bytes out of them, and what the landing put in.
    #[test]
    fn the_chain_asked_copy_by_copy_breaks_where_it_does_byte_by_byte() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let (src, len) = (0x1000usize, 200usize);
        let mut broke = [0usize; 2];
        let mut whys = std::collections::HashSet::new();
        for _ in 0..20_000 {
            let read: Vec<u8> = (0..len).map(|_| random(3) as u8).collect();
            let (mut held, mut before) = (read.clone(), read.clone());
            let ranges = |random: &mut dyn FnMut(usize) -> usize, n: usize| {
                let mut ranges = Vec::new();
                let more: Vec<_> = (0..n).map(|_| (src + random(len), random(40))).map(|(a, n)| (a, a + n)).collect();
                join_ranges(&mut ranges, more);
                ranges
            };
            let (n, m, k) = (random(3), random(2), random(2));
            let put = ranges(&mut random, n);
            let mut over = Over { own: ranges(&mut random, m), held: ranges(&mut random, k), ..Over::default() };
            let (copies, begins) = (random(8), random(8));
            for j in 0..copies {
                let a = random(len);
                let n = 1 + random(len - a);
                let mut found = held[a..a + n].to_vec();
                // Now and then what it found is not what was left.
                if random(8) == 0 {
                    found[random(n)] ^= 1;
                }
                let mut left = found.clone();
                if random(4) > 0 {
                    left.iter_mut().for_each(|b| *b = random(3) as u8);
                }
                held[a..a + n].copy_from_slice(&left);
                over.put.push((src + a, found.into(), left.into()));
                over.by.push((9, (0, j)));
                if j == begins {
                    before = held.clone();
                }
            }
            let mut now = held;
            for bytes in [&mut before, &mut now] {
                if random(4) == 0 {
                    bytes[random(len)] ^= 1;
                }
            }
            let bytewise = (0..len).find(|&i| late::broke_at(i, src, &read, &before, &now, &put, &over).is_some());
            assert_eq!(late::first_break(src, &read, &before, &now, &put, &over), bytewise, "{:x?} {put:x?}", over.put);
            broke[usize::from(bytewise.is_some())] += 1;
            whys.extend(late::refusal(src, &read, &before, &now, &put, &over).map(|r| format!("{:?}", r.why)));
        }
        assert!(broke.iter().all(|&n| n > 500), "chains that hold and chains that break: {broke:?}");
        assert_eq!(whys.len(), 4, "a break of each kind: {whys:?}");
    }

    /// Bench (run t18ac): what the compare of a landing costs a fill of 32
    /// KiB that copies of its own after it changed and those of the flights
    /// behind it are over too. Run alone, as the one below.
    #[test]
    #[ignore = "a bench"]
    fn bench_compare_of_a_fill_under_many_copies() {
        use std::time::{Duration, Instant};
        let Some(host) = host() else {
            return; // no host GPU
        };
        const FILL: usize = 32 << 10;
        for (n, len, flights) in [(64usize, 64usize, 17u64), (64, 512, 17), (256, 256, 17), (16, 8192, 17)] {
            let title = vec![2u8; FILL];
            let upload = vec![1u8; FILL];
            let (place, up) = (title.as_ptr() as usize, upload.as_ptr() as usize);
            // Its own copies after it change all of it; the flights' find and
            // leave what those left.
            let copies = |step: usize, len: usize, was: u8| {
                let (was, is) = (vec![was; len], vec![2u8; len]);
                let all: Vec<_> = (0..n).map(|i| (place + i * step, len, (0, 1 + i), &was[..], &is[..])).collect();
                did(&all)
            };
            let (first, rest) = (copies(FILL / n, FILL / n, 1), copies((FILL - len) / (n - 1), len, 2));
            let behind: Vec<Late> = (0..flights).map(|k| flight_of(8 + k, Vec::new(), rest.clone())).collect();
            let landing = Landing { fills: vec![(place, place + FILL)], put: Vec::new() };
            let (started, mut fills) = (Instant::now(), 0u32);
            late::forget();
            let was = classes_now();
            while started.elapsed() < Duration::from_secs(2) {
                let mut a = taken_with(host, vec![(0, 0); 8]);
                a.cpu = vec![(up, place, FILL); 8];
                a.before_landing();
                a.own.list.close();
                a.landed(Some(&landing), &first, false, 7, &behind);
                fills += 8;
            }
            let took = started.elapsed() / fills;
            let found = classes_since(&was);
            assert_eq!(found[late::Class::Later as usize], u64::from(fills), "{found:?}");
            eprintln!("bench: compare of a changed fill of 32 KiB under {flights} flights' {n} copies of {len} bytes each: {took:?}");
            late::forget();
            drop((title, upload));
        }
    }

    /// Bench (run t18ac): what the compare of a landing costs a fill that did
    /// not change, alone, beside copies that another thread does as the
    /// submitting one does those of a submission being prepared
    /// ([`Preparing::copy`]; elsewhere than the fills), and beside the same
    /// copies bare, without lock or record; and how many copies that thread
    /// does meanwhile, beside its rate with no compare. The copies back to
    /// back, and with some work between them. Run alone: `-- --ignored
    /// bench_compare_beside_copies --nocapture`.
    #[test]
    #[ignore = "a bench"]
    fn bench_compare_beside_copies() {
        use std::sync::atomic::{AtomicBool, AtomicU64};
        use std::time::{Duration, Instant};
        let Some(host) = host() else {
            return; // no host GPU
        };
        const FILLS: usize = 256;
        const FILL: usize = 256;
        const COPY: usize = 16 << 10;
        const FOR: Duration = Duration::from_secs(2);
        let title = vec![3u8; FILLS * FILL + 2 * COPY];
        let upload = vec![3u8; FILLS * FILL];
        let (place, up) = (title.as_ptr() as usize, upload.as_ptr() as usize);
        let (dst, src) = (place + FILLS * FILL, place + FILLS * FILL + COPY);
        // ns a fill compared, and the longest a landing's worth of them took.
        let compare = || {
            let (started, mut fills, mut most) = (Instant::now(), 0, Duration::ZERO);
            while started.elapsed() < FOR {
                let mut a = taken_with(host, vec![(0, 0); FILLS]);
                a.cpu = (0..FILLS).map(|i| (up + i * FILL, place + i * FILL, FILL)).collect();
                let landing = Instant::now();
                landed(a);
                most = most.max(landing.elapsed());
                fills += FILLS;
            }
            (started.elapsed().as_nanos() as f64 / fills as f64, most)
        };
        // `beside` while a thread copies, and the copies a second it did.
        let copying = |recorded: bool, between: Duration, beside: &dyn Fn() -> (f64, Duration)| {
            let (stop, copies) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
            let (s, c) = (stop.clone(), copies.clone());
            let copier = std::thread::spawn(move || {
                let copy = || copy_mapped(dst as *mut u8, src as *const u8, COPY, false);
                if recorded {
                    UNDER_WAY.begin(99, Prepared::take(true, Vec::new()));
                }
                let mut i = 0;
                while !s.load(Ordering::Relaxed) {
                    if recorded {
                        UNDER_WAY.copy((0, i), dst, src, COPY, copy);
                    } else {
                        copy();
                    }
                    c.fetch_add(1, Ordering::Relaxed);
                    i += 1;
                    let at = Instant::now();
                    while at.elapsed() < between {
                        std::hint::spin_loop();
                    }
                    // (A submission's worth: its buffers serve the next one.)
                    if recorded && i % 32 == 0 {
                        UNDER_WAY.end(99);
                        UNDER_WAY.begin(99, Prepared::take(true, Vec::new()));
                    }
                }
                UNDER_WAY.end(99);
            });
            std::thread::sleep(Duration::from_millis(50));
            let (was, started) = (copies.load(Ordering::Relaxed), Instant::now());
            let found = beside();
            let rate = (copies.load(Ordering::Relaxed) - was) as f64 / started.elapsed().as_secs_f64();
            stop.store(true, Ordering::Relaxed);
            copier.join().unwrap();
            (found, rate)
        };
        let nothing = || {
            std::thread::sleep(FOR);
            (0.0, Duration::ZERO)
        };
        let (alone, most) = compare();
        eprintln!("bench: compare of an unchanged fill of {FILL} bytes alone: {alone:.0} ns, a landing of {FILLS} at most {most:?}");
        for between in [Duration::ZERO, Duration::from_micros(2), Duration::from_micros(10)] {
            let ((bare, bare_most), bare_rate) = copying(false, between, &compare);
            let (_, alone_rate) = copying(true, between, &nothing);
            let ((beside, beside_most), rate) = copying(true, between, &compare);
            eprintln!(
                "bench: copies of {COPY} bytes, {between:?} between: compare {bare:.0} ns a fill (most {bare_most:?}) beside bare ones ({bare_rate:.0}/s), \
                 {beside:.0} ns (most {beside_most:?}) beside recorded ones ({rate:.0}/s, {alone_rate:.0}/s with no compare)"
            );
        }
        drop((title, upload));
    }

    /// What a copy reads from its source is kept when sources are kept, if
    /// the source holds the same after the copy (else it may have read
    /// something else), within the bound of what it found; a copy at its
    /// place keeps what it put, which it read. With sources not kept, the copy is kept
    /// all the same, its source not.
    #[test]
    fn what_a_copy_reads_from_its_source_is_kept_if_it_holds() {
        let mut title = vec![0u8; 8192];
        let at = title.as_mut_ptr() as usize;
        title[..16].fill(1);
        title[32..40].fill(5);
        let mut copied = Copied { sources: true, ..Copied::default() };
        // (As a copy does: under the lock, between what it finds and leaves.)
        let copy = |title: &mut [u8], to: usize, from: usize, len: usize| title.copy_within(from..from + len, to);
        copied.found((0, 0), at + 64, 16);
        copied.reads(at);
        copy(&mut title, 64, 0, 16);
        copied.wrote(at + 64, 16);
        // The source written while the copy is done.
        copied.found((0, 1), at + 96, 16);
        copied.reads(at);
        copy(&mut title, 96, 0, 16);
        title[3] = 9;
        copied.wrote(at + 96, 16);
        title[3] = 1;
        // Told of, then not done: what it read is dropped at the next.
        copied.found((0, 2), at + 200, 16);
        copied.reads(at);
        // A copy at its place, which read what it put.
        copied.found((0, 3), at + 128, 8);
        copy(&mut title, 128, 32, 8);
        copied.put(at + 128, &[5; 8], Some(at + 32));
        assert_eq!(copied.at.len(), 3, "the copies are kept");
        assert_eq!(copied.source_of((0, 0), at + 64, 16), Some((at, &[1u8; 16][..])));
        assert_eq!(copied.source_of((0, 1), at + 96, 16), None, "its source changed during the copy");
        assert_eq!(copied.source_of((0, 3), at + 128, 8), Some((at + 32, &[5u8; 8][..])));
        assert_eq!(copied.source_of((0, 3), at + 128, 4), None, "another copy");
        assert_eq!(copied.read.len(), 16 + 8, "nothing of the others is left");
        // Not kept.
        let mut off = Copied::default();
        off.found((0, 0), at + 64, 16);
        off.reads(at);
        off.wrote(at + 64, 16);
        off.found((0, 1), at + 128, 8);
        off.put(at + 128, &[5; 8], Some(at + 32));
        assert_eq!((off.at.len(), off.source_of((0, 0), at + 64, 16), off.source_of((0, 1), at + 128, 8)), (2, None, None));
        // The bound of a list, and the next list's own.
        let mut full = Copied { sources: true, ..Copied::default() };
        for _ in 0..COPIED_MOST / 4096 {
            full.found((0, 0), at + 4096, 4096);
            full.reads(at);
            full.wrote(at + 4096, 4096);
        }
        full.found((0, 1), at + 4096, 1);
        full.reads(at);
        full.wrote(at + 4096, 1);
        assert_eq!(full.source_of((0, 1), at + 4096, 1), None, "past the bound");
        assert_eq!((full.at.len(), full.read.len()), (COPIED_MOST / 4096, COPIED_MOST), "nor the copy");
        full.list();
        full.found((1, 0), at + 4096, 1);
        full.reads(at);
        full.wrote(at + 4096, 1);
        assert_eq!(full.source_of((1, 0), at + 4096, 1), Some((at, &[1u8][..])), "the next list");
        assert_eq!(full.read.len(), COPIED_MOST + 1);
        drop(title);
    }

    /// The shape of run t18aa: a copy of the submission's own ahead of a
    /// fill on the CPU, out of a source, and one after the fill (out of
    /// other bytes of the same source) that changes what the fill read. The
    /// source holding what the copy ahead read there, what it put was final:
    /// later, by the chain. The source written since (by the title, or a
    /// copy of ours: the same bytes there): copy, its source changed. What
    /// the copies read not kept, a flight not sent after it copying there
    /// too, or the source not readable at the compare: copy, as before. Only
    /// the bytes of the source that the copy ahead put over the fill count,
    /// all of them: a change of the source under a byte of the fill that
    /// did not change keeps it from later too (the fill on the console read
    /// it), one apart from what the copy put over the fill does not.
    #[test]
    fn a_copy_ahead_of_a_fill_counts_only_where_its_source_changed() {
        use late::Broke::{SourceChanged, UnderOwn};
        use late::Class::{Copy, Later};
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        let Some(host) = host() else {
            return; // no host GPU
        };
        // Two pages of title memory: the source in the second, to be taken
        // away at the end.
        // SAFETY: plain allocations of our own.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 8192, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        assert!(!base.is_null());
        // SAFETY: the two pages just committed.
        let title = unsafe { std::slice::from_raw_parts_mut(base.cast::<u8>(), 8192) };
        let at = base as usize;
        let (place, other, source) = (at, at + 0x100, at + 4096);
        for (i, b) in title[4096..4096 + 64].iter_mut().enumerate() {
            *b = 0x40 + i as u8;
        }
        title[0x100..0x104].fill(0x99);
        // The fill reads the place from its byte 8 on: the copy ahead puts
        // more than it reads.
        let (fill, len) = (place + 8, 24);
        let mut upload = vec![0u8; len];
        let up = upload.as_mut_ptr();
        // The copy after the fill: all of the place out of the source's
        // other bytes, or 4 bytes out of other memory.
        let list = |whole: bool| {
            let list = host.new_list().unwrap();
            list.defer_copy(place as *mut u8, source as *const u8, 32);
            list.defer_fill(up, fill as *const u8, len);
            if whole {
                list.defer_copy(place as *mut u8, (source + 32) as *const u8, 32);
            } else {
                list.defer_copy(fill as *mut u8, other as *const u8, 4);
            }
            list.close();
            list
        };
        let taken = taken_with(host, vec![(0, 1)]);
        // What the compare makes of it now, and where the chain broke.
        let seen = |did: &Prepared, behind: &[Late]| {
            let mut now = vec![0u8; len];
            assert!(read_into(fill as *const u8, &mut now));
            // SAFETY: the fill's upload memory, of `len` bytes.
            let read = unsafe { std::slice::from_raw_parts(up, len) };
            let over = over_now(&taken, did, 7, behind, &[], None, fill, fill + len, taken.stands(0));
            let refusal = late::refusal(fill, read, &now, &now, &[], &over).map(|r| (r.at - place, r.why));
            (late::class(fill, read, Some(&now), &now, &[], &over, false), refusal)
        };
        let whole = list(true);
        let mine = prepare_kept(&[&whole], &[], true);
        assert_eq!(upload[..], title[4096 + 8..4096 + 32], "the fill read what the copy ahead put");
        assert_eq!(seen(&mine, &[]), (Later, None), "the source as the copy read it");
        // Written since, under a changed byte of the fill.
        title[4096 + 13] ^= 0xff;
        assert_eq!(seen(&mine, &[]), (Copy, Some((8, SourceChanged))), "the source written since");
        title[4096 + 13] ^= 0xff;
        // Not known.
        let unkept = prepare_kept(&[&whole], &[], false);
        assert_eq!(seen(&unkept, &[]), (Copy, Some((8, UnderOwn))), "what it read not kept");
        // That of the copy ahead alone (as one past the bound, or whose
        // source could not be read at its prepare), the one after kept.
        let mut alone = prepare_kept(&[&whole], &[], true);
        assert_eq!(alone.copied.at[0].3, (0, 0), "the copy ahead first");
        alone.copied.from[0] = None;
        assert_eq!(seen(&alone, &[]), (Copy, Some((8, UnderOwn))), "what the copy ahead read not kept");
        let mine = prepare_kept(&[&whole], &[], true);
        let six = [flight_of(6, Vec::new(), did(&[(place + 16, 8, (0, 0), &[0; 8], &[0; 8])]))];
        assert_eq!(seen(&mine, &six), (Copy, Some((8, UnderOwn))), "a flight not sent after it copies there too");
        // Only the bytes that changed: the 4 the copy after puts.
        let part = list(false);
        let mine = prepare_kept(&[&part], &[], true);
        assert_eq!(seen(&mine, &[]), (Later, None));
        title[4096 + 40] ^= 0xff;
        assert_eq!(seen(&mine, &[]), (Later, None), "written apart from what the copy put over the fill");
        title[4096 + 20] ^= 0xff;
        assert_eq!(seen(&mine, &[]), (Copy, Some((8, SourceChanged))), "written under a byte that did not change");
        let over = over_now(&taken, &mine, 7, &[], &[], None, fill, fill + len, taken.stands(0));
        assert_eq!((over.held.len(), &over.moved[..]), (0, &[(place + 20, place + 21)][..]), "none held, where it moved");
        let mut now = vec![0u8; len];
        assert!(read_into(fill as *const u8, &mut now));
        // SAFETY: the fill's upload memory, of `len` bytes.
        let read = unsafe { std::slice::from_raw_parts(up, len) };
        let told = late::refusal(fill, read, &now, &now, &[], &over).unwrap().describe(fill);
        assert!(told.contains("byte 0 of the fill") && told.contains("first where it put byte 12 of the fill"), "{told}");
        title[4096 + 20] ^= 0xff;
        title[4096 + 9] ^= 0xff;
        assert_eq!(seen(&mine, &[]), (Copy, Some((8, SourceChanged))), "written under a byte that changed");
        // Not readable at the compare.
        let mine = prepare_kept(&[&whole], &[], true);
        assert_eq!(seen(&mine, &[]).0, Later);
        // SAFETY: the second page of our allocation; nothing of it is read
        // through `title` after this.
        assert!(unsafe { VirtualFree(base.cast::<u8>().add(4096).cast(), 4096, MEM_DECOMMIT) } != 0);
        assert_eq!(seen(&mine, &[]), (Copy, Some((8, SourceChanged))), "the source not readable");
        landed(taken);
        drop((whole, part, upload));
        // SAFETY: our allocation.
        unsafe { VirtualFree(base, 0, MEM_RELEASE) };
    }

    /// A copy ahead of a fill out of a source that a copy standing before
    /// it writes into: on the console that copy runs on the card first, and
    /// a late write of the title to its own source comes through both into
    /// what the fill reads; ours did the two at the prepare. What the second
    /// read still holds, but its source is not known: copy, as before. So
    /// with a flight not sent after it copying into that source. A copy
    /// into it standing after it, or apart from what it read, does not count.
    #[test]
    fn a_copy_ahead_out_of_what_a_copy_before_it_put_is_not_known() {
        use late::Broke::UnderOwn;
        use late::Class::{Copy, Later};
        let Some(host) = host() else {
            return; // no host GPU
        };
        let mut title = vec![0u8; 8192];
        let at = title.as_mut_ptr() as usize;
        let (place, between, other, source) = (at, at + 0x200, at + 0x100, at + 4096);
        for (i, b) in title[4096..4096 + 64].iter_mut().enumerate() {
            *b = 0x40 + i as u8;
        }
        title[0x100..0x104].fill(0x99);
        let (fill, len) = (place + 8, 24);
        let mut upload = vec![0u8; len];
        let up = upload.as_mut_ptr();
        // The source into `first`, the place out of the place between, the
        // fill, and 4 bytes over the fill after it; `into`: a copy of 4 bytes
        // (to, from) after the place's copy, if any.
        let list = |first: usize, into: Option<(usize, usize)>| {
            let list = host.new_list().unwrap();
            list.defer_copy(first as *mut u8, source as *const u8, 32);
            list.defer_copy(place as *mut u8, between as *const u8, 32);
            if let Some((to, from)) = into {
                list.defer_copy(to as *mut u8, from as *const u8, 4);
            }
            list.defer_fill(up, fill as *const u8, len);
            list.defer_copy(fill as *mut u8, other as *const u8, 4);
            list.close();
            list
        };
        let seen = |taken: &Taken, mine: &Prepared, behind: &[Late]| {
            let mut now = vec![0u8; len];
            assert!(read_into(fill as *const u8, &mut now));
            // SAFETY: the fill's upload memory, of `len` bytes.
            let read = unsafe { std::slice::from_raw_parts(up, len) };
            let over = over_now(taken, mine, 7, behind, &[], None, fill, fill + len, taken.stands(0));
            let refusal = late::refusal(fill, read, &now, &now, &[], &over).map(|r| (r.at - place, r.why));
            (late::class(fill, read, Some(&now), &now, &[], &over, false), refusal)
        };
        // Through the place between.
        let through = list(between, None);
        let taken = taken_with(host, vec![(0, 2)]);
        let mine = prepare_kept(&[&through], &[], true);
        assert_eq!(upload[..], title[4096 + 8..4096 + 32], "the fill read what came through");
        assert_eq!(seen(&taken, &mine, &[]), (Copy, Some((8, UnderOwn))), "a copy before it into its source");
        // Apart: the first copy elsewhere, the place between as it left it.
        let apart = list(at + 0x300, None);
        let mine = prepare_kept(&[&apart], &[], true);
        assert_eq!(seen(&taken, &mine, &[]), (Later, None), "nothing before it into its source");
        // A flight not sent after it into the place between.
        let six = [flight_of(6, Vec::new(), did(&[(between + 12, 4, (0, 0), &[0; 4], &[0; 4])]))];
        assert_eq!(seen(&taken, &mine, &six), (Copy, Some((8, UnderOwn))), "a flight not sent after it into its source");
        let six = [flight_of(6, Vec::new(), did(&[(between + 32, 4, (0, 0), &[0; 4], &[0; 4])]))];
        assert_eq!(seen(&taken, &mine, &six), (Later, None), "a flight not sent after it beside its source");
        landed(taken);
        // Into what the copy out of the place between read, after it (the
        // same bytes, so its source holds): not before it on the card.
        let after = list(at + 0x300, Some((between + 8, source + 8)));
        let taken = taken_with(host, vec![(0, 3)]);
        let mine = prepare_kept(&[&after], &[], true);
        assert_eq!(seen(&taken, &mine, &[]), (Later, None), "a copy into its source after it");
        landed(taken);
        drop((through, apart, after, upload, title));
    }

    /// What tells a fill learned as copy names the copies over the bytes
    /// that changed, each with its submission's number, its place and whose
    /// it is (one apart from them is not named), and the first byte where
    /// the chain broke: there the copy of submission 9 found 0x06 where the
    /// one of 8 had left 0x05.
    #[test]
    fn what_keeps_a_fill_from_later_is_named() {
        let Some(host) = host() else {
            return; // no host GPU
        };
        let place = 0x9000usize;
        let (read, before, now) = ([7u8; 16], [7u8; 16], [9u8; 16]);
        let mut found9 = [5u8; 16];
        found9[3..].fill(6);
        // Its own copy ahead of the fill, apart from the place's bytes that
        // changed; a flight of 6 (not sent after it); 8 and 9, after it.
        let mine = did(&[(place + 16, 16, (0, 0), &[1; 16], &[2; 16])]);
        let behind = [
            flight_of(6, Vec::new(), did(&[(place + 32, 16, (0, 1), &[0; 16], &[0; 16])])),
            flight_of(8, Vec::new(), did(&[(place, 16, (0, 2), &read, &[5; 16])])),
            flight_of(9, Vec::new(), did(&[(place, 16, (1, 0), &found9, &now)])),
        ];
        let taken = taken_with(host, Vec::new());
        let over = over_now(&taken, &mine, 7, &behind, &[], None, place, place + 48, Some((0, 1)));
        assert_eq!(late::class(place, &read, Some(&before), &now, &[], &over, false), late::Class::Copy);
        let fill = late::Fill { src: place, read: &read, before: &before, now: &now, number: 7, at: Some((0, 1)) };
        let (named, broke) = late::told(&fill, &[], &over);
        let named: Vec<String> = named.iter().map(ToString::to_string).collect();
        assert_eq!(
            named,
            [
                format!("#8 (0, 2) a later flight {place:#x}+0x10 on the chain"),
                format!("#9 (1, 0) a later flight {place:#x}+0x10 on the chain"),
            ]
        );
        let broke = broke.expect("the chain broke");
        assert_eq!(
            broke,
            late::Refusal {
                at: place + 3,
                why: late::Broke::Found,
                by: Some((9, (1, 0))),
                held: 5,
                found: Some(6),
                left: Some(9),
                before: 7,
                now: 9,
                moved: None,
            }
        );
        assert!(broke.describe(place).contains("byte 3 of the fill"));
        landed(taken);
    }

    /// Only what is asked for is taken, all of it, and a step that stands
    /// in none of their ways stays where it is.
    #[test]
    fn steps_apart_from_one_another_are_taken() {
        let does = [
            copy(1000, 5000, 100, false),
            fill(2000, 64, true),
            Does::Refresh { shadow: 1, from: 0, to: 9000 },
            copy(3000, 6000, 100, true),
            fill(1000, 64, false),
            Does::Read { from: 3100, to: 4000, asked: false },
            stuck(3100, 5),
        ];
        assert_eq!(planned(&does), [(1, 0), (3, 0)]);
        // Two fills of the same bytes.
        assert_eq!(plan(&[fill(0, 64, true), fill(32, 64, true)], 1, true, &mut None), Ok(vec![(0, 0), (1, 0)]));
        assert_eq!(plan(&[fill(0, 64, false)], 1, true, &mut None), Ok(vec![]));
        // Ends that touch are apart.
        let does = [
            copy(1000, 5000, 100, true),
            copy(900, 9000, 100, false),
            copy(1100, 9000, 5, false),
            copy(4900, 9000, 100, false),
        ];
        assert_eq!(planned(&does), [(0, 0)]);
    }

    /// What depends on a taken step, or it on it, is taken too, on the level
    /// the order of the steps asks for.
    #[test]
    fn steps_that_depend_on_one_another_are_taken_in_order() {
        let taken = copy(1000, 5000, 100, true);
        // Reads what it writes, behind and ahead of it.
        assert_eq!(planned(&[taken, fill(1099, 64, false)]), [(0, 0), (1, 1)]);
        assert_eq!(planned(&[fill(1099, 64, false), taken]), [(0, 0), (1, 1)]);
        assert_eq!(planned(&[taken, copy(7000, 1050, 10, false)]), [(0, 0), (1, 1)]);
        // Writes what it reads, and what it writes.
        assert_eq!(planned(&[copy(5099, 9000, 1, false), taken]), [(0, 0), (1, 1)]);
        assert_eq!(planned(&[taken, copy(5099, 9000, 1, false)]), [(0, 0), (1, 1)]);
        assert_eq!(planned(&[taken, copy(999, 9000, 2, false)]), [(0, 0), (1, 1)]);
        // The same list twice.
        assert_eq!(planned(&[taken, taken]), [(0, 0), (1, 1)]);
        // A chain, with steps apart from it in between, and two fills of one
        // copy on one level.
        let does = [
            copy(8000, 7000, 50, false),
            taken,
            copy(2000, 1010, 20, false),
            fill(90_000, 10, false),
            fill(2000, 20, false),
            fill(2010, 20, true),
            copy(1000, 2005, 5, false),
            fill(1000, 100, false),
        ];
        assert_eq!(planned(&does), [(1, 0), (2, 1), (4, 2), (5, 2), (6, 2), (7, 3)]);
        // A fill is in nobody's way.
        assert_eq!(planned(&[taken, fill(5000, 100, false)]), [(0, 0)]);
        // A copy ahead that a taken one only shares its source with.
        assert_eq!(planned(&[copy(7000, 5000, 10, false), taken]), [(1, 0)]);
    }

    /// A copy at its place in a list is in the way of what reads or writes its
    /// bytes behind it, not of what did ahead of it.
    #[test]
    fn copies_at_their_place_stand_in_the_way_of_what_is_behind_them() {
        let placed = Does::Placed { dst: 2000, src: 3000, len: 64, waits: place::Waits::No, takes: false };
        let behind = |does: &[Does]| {
            let mut found = None;
            let refused = plan(does, 2, true, &mut found);
            assert!(refused.is_ok() || found.is_some() && refused == Err(BEHIND_PLACED));
            assert_eq!(plan(does, 2, false, &mut None).is_err(), does.len() > 1 && !matches!(does, [_, Does::Fill { src: 5000, .. }]));
            found
        };
        assert_eq!(behind(&[fill(2032, 64, true), placed]), None);
        assert_eq!(behind(&[placed, fill(2032, 64, true)]), Some((0, 1)));
        assert_eq!(behind(&[placed, fill(5000, 64, true)]), None);
        assert_eq!(behind(&[fill(2000, 8, true), placed, fill(2000, 8, true)]), Some((1, 2)));
        // One that writes what it copies from, and one that writes over it.
        assert_eq!(behind(&[copy(3000, 5000, 8, true), placed]), None);
        assert_eq!(behind(&[placed, copy(3000, 5000, 8, true)]), Some((0, 1)));
        assert_eq!(behind(&[copy(2060, 5000, 8, true), placed]), None);
        assert_eq!(behind(&[placed, copy(2060, 5000, 8, true)]), Some((0, 1)));
    }

    /// A copy at its place left to its landing (flights write its source)
    /// puts its bytes into title memory only when the submission lands:
    /// what stays on the CPU behind it and reads them refuses the lot, as
    /// the submission waited without card steps (a fill, one that cannot be
    /// taken, a copy out of them, a texture, a copy at its place that takes
    /// its source there). Ahead of it, of bytes beside it, behind a copy at
    /// its place done in title memory, or a copy at its place that reads on
    /// the card: not. One that takes on the CPU a source flights write
    /// refuses wherever it stands. With nothing taken nothing is refused:
    /// the old wait comes all the same.
    #[test]
    fn what_reads_a_copy_left_to_its_landing_on_the_cpu_refuses() {
        use place::Waits;
        let placed = |dst, src, waits, takes| Does::Placed { dst, src, len: 64, waits, takes };
        let landing = placed(2000, 3000, Waits::ForReaders, false);
        let asked = copy(9000, 8000, 16, true);
        let refused = |does: &[Does]| plan(does, 2, true, &mut None).err();
        let readers = [
            fill(2032, 64, false),
            stuck(2063, 1),
            copy(7000, 1990, 11, false),
            Does::Read { from: 1990, to: 2001, asked: false },
            placed(5000, 2010, Waits::No, true),
        ];
        for reader in readers {
            assert_eq!(refused(&[asked, landing, reader]), Some(READ_EARLY), "{reader:?} behind");
            assert_eq!(refused(&[asked, reader, landing]), None, "{reader:?} ahead");
            assert_eq!(refused(&[asked, placed(2000, 3000, Waits::No, true), reader]), None, "{reader:?} behind one done here");
            assert_eq!(refused(&[landing, reader]), None, "{reader:?} with nothing taken");
        }
        // Beside it, and a copy at its place that reads it on the card.
        let beside = [fill(2064, 8, false), fill(1990, 10, false), placed(5000, 2010, Waits::No, false)];
        assert_eq!(planned(&[asked, landing, beside[0], beside[1], beside[2]]), [(0, 0)]);
        // That copy at its place out of it is done in title memory with the
        // bytes from before the first: what reads its destination on the CPU
        // behind it refuses, as does what reads a third out of the second;
        // ahead of it, or of other bytes, not.
        let chain = beside[2];
        for reader in [fill(5032, 8, false), stuck(5063, 1), copy(7000, 4990, 11, false)] {
            assert_eq!(refused(&[asked, landing, chain, reader]), Some(READ_EARLY), "{reader:?} behind the second");
            assert_eq!(refused(&[asked, landing, reader, chain]), None, "{reader:?} ahead of the second");
        }
        let third = placed(6000, 5000, Waits::No, false);
        assert_eq!(refused(&[asked, landing, chain, third, fill(6000, 8, false)]), Some(READ_EARLY));
        assert_eq!(refused(&[asked, landing, chain, third, fill(6064, 8, false), fill(5064, 8, false)]), None);
        // Taken behind it, as before.
        assert_eq!(refused(&[landing, fill(2032, 64, true)]), Some(BEHIND_PLACED));
        // Its source taken on the CPU.
        for at in [0, 1] {
            let mut does = vec![asked, fill(9000, 4, false)];
            does.insert(at, placed(2000, 3000, Waits::Yes, true));
            assert_eq!(refused(&does), Some(TAKEN_EARLY), "{does:?}");
        }
        assert_eq!(planned(&[placed(2000, 3000, Waits::Yes, true)]), []);
    }

    /// A fill that takes bytes held reads and writes nothing: it is in
    /// nobody's way and nobody in its. But its submission goes at once, also
    /// with nothing for the card: what else reads early refuses it.
    #[test]
    fn a_fill_that_takes_bytes_held_is_in_no_ones_way_and_still_goes_early() {
        use place::Waits;
        let placed = |dst, src, waits, takes| Does::Placed { dst, src, len: 64, waits, takes };
        let refused = |does: &[Does]| plan(does, 2, true, &mut None).err();
        // Behind a copy at its place over its bytes: taken onto the card it
        // was refused, answered not.
        let over = placed(2000, 3000, Waits::ForReaders, true);
        assert_eq!(refused(&[over, fill(2000, 64, true)]), Some(BEHIND_PLACED));
        assert_eq!(planned(&[over, Does::Known]), []);
        assert_eq!(planned(&[Does::Known, copy(9000, 8000, 16, true), Does::Known]), [(1, 0)]);
        // A taken one beside it still is.
        assert_eq!(refused(&[over, Does::Known, fill(2000, 64, true)]), Some(BEHIND_PLACED));
        // What else reads early, with nothing for the card.
        let landing = placed(2000, 3000, Waits::ForReaders, false);
        let readers = [
            fill(2032, 64, false),
            stuck(2063, 1),
            copy(7000, 1990, 11, false),
            Does::Read { from: 1990, to: 2001, asked: false },
            placed(5000, 2010, Waits::No, true),
        ];
        for reader in readers {
            assert_eq!(refused(&[landing, reader]), None, "{reader:?}: waits as ever");
            for does in [[Does::Known, landing, reader], [landing, Does::Known, reader], [landing, reader, Does::Known]] {
                assert_eq!(refused(&does), Some(READ_EARLY), "{does:?}");
            }
            assert_eq!(refused(&[Does::Known, reader, landing]), None, "{reader:?} ahead");
        }
        for does in [[Does::Known, placed(2000, 3000, Waits::Yes, true)], [placed(2000, 3000, Waits::Yes, true), Does::Known]] {
            assert_eq!(refused(&does), Some(TAKEN_EARLY));
        }
        assert!(refused(&[Does::Known, Does::Run]).is_some());
        assert!(refused(&[Does::Known, Does::Read { from: 1, to: 2, asked: true }]).is_some());
        assert!(refused(&[Does::Known, stuck(100, 8)]).is_none());
        assert!(refused(&[Does::Known, Does::Fill { src: 100, len: 8, asked: true, to: false }]).is_some());
    }

    /// With fills answered, a plan that passes leaves nothing the wait would
    /// have been for but those fills: of random submissions, every step on the
    /// CPU that the old looks name (`blocked_by`, `place::read_by`) refuses.
    #[test]
    fn a_plan_with_answered_fills_leaves_nothing_the_wait_was_for() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut roll = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 9) % n
        };
        let (mut passed, mut refused) = (0, 0);
        for case in 0..200_000 {
            // What flights write.
            let written = [(40usize, 60usize)];
            let over = |a: usize, b: usize| touches(&written, a, b);
            let mut does = vec![Does::Known];
            for _ in 0..roll(6) {
                let (a, b, n) = (roll(100) as usize, roll(100) as usize, 1 + roll(12) as usize);
                does.push(match roll(6) {
                    0 => Does::Copy { dst: a, src: b, len: n, asked: over(a, a + n) || over(b, b + n) },
                    1 => Does::Fill { src: a, len: n, asked: over(a, a + n), to: roll(2) == 0 },
                    2 => Does::Read { from: a, to: a + n, asked: over(a, a + n) },
                    3 => Does::Known,
                    _ => {
                        let takes = roll(2) == 0;
                        let source = over(b, b + n);
                        let waits = match (source && takes, source || over(a, a + n)) {
                            (true, _) => place::Waits::Yes,
                            (_, true) => place::Waits::ForReaders,
                            _ => place::Waits::No,
                        };
                        Does::Placed { dst: a, src: b, len: n, waits, takes }
                    }
                });
            }
            let Ok(chosen) = plan(&does, 2, true, &mut None) else {
                refused += 1;
                continue;
            };
            passed += 1;
            let taken = |i: usize| chosen.iter().any(|c| c.0 == i);
            let mut late: Vec<(usize, usize)> = Vec::new();
            for (i, d) in does.iter().enumerate() {
                let read = match *d {
                    _ if taken(i) => None,
                    Does::Copy { dst, src, len, .. } => {
                        assert!(!over(dst, dst + len), "case {case}: {does:?}");
                        Some((src, src + len))
                    }
                    Does::Fill { src, len, .. } => Some((src, src + len)),
                    Does::Read { from, to, .. } => Some((from, to)),
                    Does::Placed { src, len, takes: true, .. } => Some((src, src + len)),
                    _ => None,
                };
                if let Some((from, to)) = read {
                    assert!(!over(from, to), "case {case}, step {i} reads what flights write: {does:?}");
                    assert!(!late.iter().any(|&l| meet(l, (from, to))), "case {case}, step {i} reads what lands later: {does:?}");
                }
                match *d {
                    Does::Placed { dst, src, len, waits, .. }
                        if waits != place::Waits::No || late.iter().any(|&l| meet(l, (src, src + len))) =>
                    {
                        late.push((dst, dst + len));
                    }
                    Does::Copy { dst, len, .. } if taken(i) => late.push((dst, dst + len)),
                    _ => {}
                }
            }
        }
        assert!(passed > 20_000 && refused > 20_000, "{passed} passed, {refused} refused");
    }

    /// What a taken copy writes is in title memory only at the landing. A
    /// copy at its place behind it that copies out of those bytes takes the
    /// old ones on the CPU (refused), or copies on the card and puts the old
    /// ones into its destination in title memory at submission (what reads
    /// that on the CPU behind it refuses). Out of other bytes, ahead of the
    /// reader, or read by nothing: not.
    #[test]
    fn what_a_copy_at_its_place_copies_out_of_a_taken_copy_is_late_on_the_cpu() {
        use place::Waits;
        let taken = copy(3000, 8000, 64, true);
        let placed = |src, takes| Does::Placed { dst: 2000, src, len: 64, waits: Waits::No, takes };
        let refused = |does: &[Does]| plan(does, 2, true, &mut None).err();
        let readers = [
            fill(2000, 64, false),
            stuck(2063, 1),
            copy(7000, 1990, 11, false),
            Does::Read { from: 1990, to: 2001, asked: false },
            Does::Placed { dst: 5000, src: 2010, len: 8, waits: Waits::No, takes: true },
        ];
        for reader in readers {
            assert_eq!(refused(&[taken, placed(3000, false), reader]), Some(READ_EARLY), "{reader:?} behind");
            assert_eq!(refused(&[taken, reader, placed(3000, false)]), None, "{reader:?} ahead");
            assert_eq!(refused(&[taken, placed(3064, false), reader]), None, "{reader:?} behind one out of other bytes");
            assert_eq!(refused(&[placed(3000, false), reader]), None, "{reader:?} with nothing taken");
        }
        // It takes them on the CPU, whatever reads.
        assert_eq!(refused(&[taken, placed(3063, true)]), Some(READ_EARLY));
        assert_eq!(planned(&[taken, placed(3064, true)]), [(0, 0)]);
        // Nothing reads what it puts; a fill of other bytes.
        assert_eq!(planned(&[taken, placed(3000, false), fill(2064, 8, false), fill(1990, 10, false)]), [(0, 0)]);
        // Taken behind it, as before.
        assert_eq!(refused(&[placed(3000, false), taken]), Some(BEHIND_PLACED));
    }

    /// A copy into a place left to its landing and a fill of that place behind
    /// it, as the title's lists hold them (a copy at its place out of a buffer
    /// that shaders in the air write). Sent behind the flights as card steps
    /// had it at 704a935e (the copy that reads what they write taken onto the
    /// card, the rest on the CPU), the fill reads the place as it was before
    /// the copy; after the old wait it reads what the copy put there, as on
    /// the console. So it is refused.
    #[test]
    fn a_fill_behind_a_copy_left_to_its_landing_waits() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const HALF: usize = 1 << 20;
        let Some(host) = host() else {
            return; // no host GPU
        };
        if !place::on() {
            return; // VICTORY_COPIES_IN_PLACE=0
        }
        let (title, start) = {
            // SAFETY: memory of our own, never freed.
            let base = unsafe { VirtualAlloc(std::ptr::null(), 2 * HALF, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) }.cast::<u8>();
            assert!(!base.is_null());
            // SAFETY: `2 * HALF` bytes just committed.
            (unsafe { std::slice::from_raw_parts_mut(base, 2 * HALF) }, base as usize)
        };
        crate::shadow::register(0x9a9a, start as u64, HALF as u64);
        crate::shadow::register(0x9b9b, (start + HALF) as u64, HALF as u64);
        let first = crate::shadow::find(start as u64, 64).unwrap();
        // (A copy at its place goes only into a host copy that is made.)
        let _second = crate::shadow::find((start + HALF) as u64, 64).unwrap();
        // Shaders write the first buffer (a flight in the air, as far as the
        // steps are concerned).
        let flight = host.new_list().unwrap();
        first.refresh(&flight, start as u64, HALF as u64);
        first.gpu_writes(&flight, start as u64, HALF as u64);
        flight.close();
        let written = [(start, start + HALF)];
        let (source, place) = (start + 0x1000, start + HALF + 0x1000);
        title[source - start..source - start + 32].fill(0x11);
        title[place - start..place - start + 32].fill(0x33);
        let list = host.new_list().unwrap();
        list.defer_copy((start + HALF + 0x8000) as *mut u8, (start + 0x100) as *const u8, 16);
        assert!(list.place_copy(place, source, 32), "done at its place");
        let (_staging, staged) = list.upload(host, 4096).unwrap();
        list.defer_fill(staged, place as *const u8, 32);
        list.close();
        let (does, steps) = does_of(&written, &[&list]);
        assert!(
            does.iter().any(|d| matches!(d, Does::Placed { waits: place::Waits::ForReaders, takes: false, .. })),
            "left to its landing: {does:?}"
        );
        assert_eq!(plan(&does, 2, true, &mut None), Err(READ_EARLY));
        // What the fill read when the copy that reads what the flights write
        // was taken and the rest done on the CPU with them in the air.
        let taken = steps[does.iter().position(|d| matches!(d, Does::Copy { asked: true, .. })).unwrap()].1;
        let mut batch = Batch::default();
        list.run_deferred(&mut batch, &written, None, |i| i == taken);
        batch.fill();
        // SAFETY: the list's upload memory, 4096 bytes.
        let read = |n: usize| unsafe { std::slice::from_raw_parts(staged, n) }.to_vec();
        assert_eq!(read(32), [0x33; 32], "sent: the bytes from before the copy");
        // After the old wait: what the flights wrote is in title memory, and
        // the copy is done there at its place.
        title[source - start..source - start + 32].fill(0x22);
        let mut batch = Batch::default();
        list.run_deferred(&mut batch, &[], None, |_| false);
        batch.fill();
        assert_eq!(read(32), [0x22; 32], "after the wait: what the copy put");
        assert!(title[place - start..place - start + 32].iter().all(|&x| x == 0x22));
        drop(flight);
    }

    /// Title memory of our own (watched for writes, as the title's), and
    /// where it starts; never freed.
    fn title_memory(len: usize) -> (&'static mut [u8], usize) {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        // SAFETY: memory of our own, never freed.
        let base = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) }.cast::<u8>();
        assert!(!base.is_null());
        // SAFETY: `len` bytes just committed.
        (unsafe { std::slice::from_raw_parts_mut(base, len) }, base as usize)
    }

    /// A copy taken onto the card (it reads what shaders in the air write),
    /// a copy at its place out of its destination, and a fill of that one's
    /// destination, as the title's lists hold them: once with the copy at its
    /// place taking its source on the CPU, once copying it on the card (out
    /// of a host copy shaders wrote). Sent as card steps had it before (the
    /// first copy taken, the rest on the CPU), the fill reads the bytes from
    /// before the first copy; after the old wait what it put, as on the
    /// console. So it is refused.
    #[test]
    fn a_fill_behind_a_copy_at_its_place_out_of_a_taken_copy_waits() {
        const HALF: usize = 1 << 20;
        let Some(host) = host() else {
            return; // no host GPU
        };
        if !place::on() {
            return; // VICTORY_COPIES_IN_PLACE=0
        }
        for (takes, ids) in [(true, (0xa1a1, 0xa2a2)), (false, (0xa3a3, 0xa4a4))] {
            let (title, start) = title_memory(2 * HALF);
            crate::shadow::register(ids.0, start as u64, HALF as u64);
            crate::shadow::register(ids.1, (start + HALF) as u64, HALF as u64);
            let first = crate::shadow::find(start as u64, 64).unwrap();
            let second = crate::shadow::find((start + HALF) as u64, 64).unwrap();
            // Shaders write the first buffer (a flight in the air).
            let flight = host.new_list().unwrap();
            first.refresh(&flight, start as u64, HALF as u64);
            first.gpu_writes(&flight, start as u64, HALF as u64);
            flight.close();
            // And wrote the second once (a flight that has landed): a copy
            // out of it is done out of its host copy.
            let landed = host.new_list().unwrap();
            if !takes {
                second.gpu_writes(&landed, (start + HALF) as u64, 64);
            }
            landed.close();
            let written = [(start, start + HALF)];
            let (source, between, place) = (start + 0x1000, start + HALF + 0x1000, start + HALF + 0x2000);
            title[source - start..source - start + 32].fill(0x11);
            title[between - start..between - start + 32].fill(0x44);
            title[place - start..place - start + 32].fill(0x33);
            let list = host.new_list().unwrap();
            list.defer_copy(between as *mut u8, source as *const u8, 32);
            assert!(list.place_copy(place, between, 32), "done at its place");
            let (_staging, staged) = list.upload(host, 4096).unwrap();
            list.defer_fill(staged, place as *const u8, 32);
            list.close();
            let (does, steps) = does_of(&written, &[&list]);
            assert!(
                does.iter().any(|d| matches!(*d, Does::Placed { waits: place::Waits::No, takes: t, .. } if t == takes)),
                "done at submission, takes {takes}: {does:?}"
            );
            assert_eq!(plan(&does, 2, true, &mut None), Err(READ_EARLY), "takes {takes}");
            let taken = steps[does.iter().position(|d| matches!(d, Does::Copy { asked: true, .. })).unwrap()].1;
            let mut batch = Batch::default();
            list.run_deferred(&mut batch, &written, None, |i| i == taken);
            batch.fill();
            // SAFETY: the list's upload memory, 4096 bytes.
            let read = || unsafe { std::slice::from_raw_parts(staged, 32) }.to_vec();
            assert_eq!(read(), [0x44; 32], "sent (takes {takes}): the bytes from before the taken copy");
            // After the old wait: what the flights wrote is in title memory,
            // and both copies are done there.
            title[source - start..source - start + 32].fill(0x22);
            let mut batch = Batch::default();
            list.run_deferred(&mut batch, &[], None, |_| false);
            batch.fill();
            assert_eq!(read(), [0x22; 32], "after the wait (takes {takes}): what the copies put");
            drop((flight, landed));
        }
    }

    /// A copy at its place left to its landing, a second out of its
    /// destination (done at submission, on the card), and a fill of the
    /// second's destination. Done in title memory at submission the second
    /// copies the bytes from before the first, and the fill reads them: with
    /// card steps (the first copy of the list taken) and without (no wait).
    /// So both wait now. With nothing reading the second's destination,
    /// neither.
    #[test]
    fn a_fill_behind_a_copy_out_of_one_left_to_its_landing_waits() {
        const HALF: usize = 1 << 20;
        let Some(host) = host() else {
            return; // no host GPU
        };
        if !place::on() {
            return; // VICTORY_COPIES_IN_PLACE=0
        }
        for (filled, ids) in [(true, (0xa5a5, 0xa6a6)), (false, (0xa7a7, 0xa8a8))] {
            let (title, start) = title_memory(2 * HALF);
            crate::shadow::register(ids.0, start as u64, HALF as u64);
            crate::shadow::register(ids.1, (start + HALF) as u64, HALF as u64);
            let first = crate::shadow::find(start as u64, 64).unwrap();
            let _second = crate::shadow::find((start + HALF) as u64, 64).unwrap();
            let flight = host.new_list().unwrap();
            first.refresh(&flight, start as u64, HALF as u64);
            first.gpu_writes(&flight, start as u64, HALF as u64);
            flight.close();
            let written = [(start, start + HALF)];
            let (source, between, place) = (start + 0x1000, start + HALF + 0x1000, start + HALF + 0x2000);
            title[source - start..source - start + 32].fill(0x11);
            title[between - start..between - start + 32].fill(0x44);
            title[place - start..place - start + 32].fill(0x33);
            let list = host.new_list().unwrap();
            list.defer_copy((start + HALF + 0x8000) as *mut u8, (start + 0x100) as *const u8, 16);
            assert!(list.place_copy(between, source, 32), "the first at its place");
            assert!(list.place_copy(place, between, 32), "the second");
            let (_staging, staged) = list.upload(host, 4096).unwrap();
            if filled {
                list.defer_fill(staged, place as *const u8, 32);
            }
            list.close();
            let (does, steps) = does_of(&written, &[&list]);
            let placed: Vec<_> = does
                .iter()
                .filter_map(|d| if let Does::Placed { waits, takes, .. } = *d { Some((waits, takes)) } else { None })
                .collect();
            assert_eq!(placed, [(place::Waits::ForReaders, false), (place::Waits::No, false)]);
            assert_eq!(place::read_by(&[&list], &written), filled, "without card steps it waits");
            assert_eq!(plan(&does, 2, true, &mut None).err(), filled.then_some(READ_EARLY), "card steps refuse");
            if !filled {
                continue;
            }
            let taken = steps[does.iter().position(|d| matches!(d, Does::Copy { asked: true, .. })).unwrap()].1;
            // SAFETY: the list's upload memory, 4096 bytes.
            let read = || unsafe { std::slice::from_raw_parts(staged, 32) }.to_vec();
            for (why, taken) in [("card steps", Some(taken)), ("no card steps, no wait", None)] {
                let mut batch = Batch::default();
                list.run_deferred(&mut batch, &written, None, |i| Some(i) == taken);
                batch.fill();
                assert_eq!(read(), [0x44; 32], "sent ({why}): the bytes from before the first copy");
            }
            title[source - start..source - start + 32].fill(0x22);
            let mut batch = Batch::default();
            list.run_deferred(&mut batch, &[], None, |_| false);
            batch.fill();
            assert_eq!(read(), [0x22; 32], "after the wait: what the copies put");
            drop(flight);
        }
    }

    /// Whatever the steps, done level by level (in a level every read
    /// before every write) they read and leave what they read and leave one
    /// after the other, the CPU's steps ahead of all of them.
    #[test]
    fn levels_do_what_the_order_does() {
        let mut seed = 12345u32;
        let mut random = move |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        let (mut done, mut refused) = (0, 0);
        for _ in 0..4000 {
            let does: Vec<Does> = (0..2 + random(9))
                .map(|_| {
                    let (at, other, len) = (random(60) as usize, random(60) as usize, 1 + random(8) as usize);
                    let asked = random(4) == 0;
                    match random(8) {
                        0..4 => copy(at, other, len, asked),
                        4..6 => fill(at, len, asked),
                        6 => stuck(at, len),
                        _ => Does::Read { from: at, to: at + len, asked: false },
                    }
                })
                .collect();
            let Ok(chosen) = plan(&does, 2, true, &mut None) else {
                refused += 1;
                continue;
            };
            done += 1;
            let start: Vec<u32> = (0..80).collect();
            // One after the other: what each reads, and what is left.
            let mut memory = start.clone();
            let mut wanted = Vec::new();
            for d in &does {
                let (from, to) = match *d {
                    Does::Read { from, to, .. } => (from, to),
                    _ => reads_writes(d).unwrap().0,
                };
                wanted.push(memory[from..to].to_vec());
                if let Does::Copy { dst, src, len, .. } = *d {
                    memory.copy_within(src..src + len, dst);
                }
            }
            // The CPU's, then the card's.
            let mut cpu = start.clone();
            let taken = |i: usize| chosen.iter().any(|c| c.0 == i);
            for (i, d) in does.iter().enumerate().filter(|&(i, _)| !taken(i)) {
                let (from, to) = match *d {
                    Does::Read { from, to, .. } => (from, to),
                    _ => reads_writes(d).unwrap().0,
                };
                assert_eq!(cpu[from..to], wanted[i][..], "step {i} of {does:?}");
                if let Does::Copy { dst, src, len, .. } = *d {
                    cpu.copy_within(src..src + len, dst);
                }
            }
            let mut card = cpu.clone();
            for level in 0..=chosen.iter().map(|c| c.1).max().unwrap_or(0) {
                let of: Vec<usize> = chosen.iter().filter(|c| c.1 == level).map(|c| c.0).collect();
                let before = card.clone();
                for i in of {
                    let ((from, to), (dst, _)) = reads_writes(&does[i]).unwrap();
                    assert_eq!(before[from..to], wanted[i][..], "step {i} of {does:?}: {chosen:?}");
                    if matches!(does[i], Does::Copy { .. }) {
                        card[dst..dst + to - from].copy_from_slice(&before[from..to]);
                    }
                }
            }
            assert_eq!(card, memory, "{does:?}: {chosen:?}");
        }
        assert!(done > 500 && refused > 100, "{done} {refused}");
    }

    /// What cannot be done on the card refuses the lot, where it stands in
    /// the way.
    #[test]
    fn steps_in_the_way_are_refused() {
        let taken = copy(1000, 5000, 100, true);
        assert!(plan(&[taken, Does::Run], 2, true, &mut None).is_err());
        // A texture that itself waits for flights; a fill that cannot be
        // taken but waits.
        assert!(plan(&[taken, Does::Read { from: 1, to: 2, asked: true }], 2, true, &mut None).is_err());
        assert!(plan(&[Does::Fill { src: 1, len: 1, asked: true, to: false }], 2, true, &mut None).is_err());
        // Reads on the CPU of what it writes: behind it, not ahead of it.
        for read in [Does::Read { from: 900, to: 1001, asked: false }, stuck(1050, 3)] {
            assert!(plan(&[taken, read], 2, true, &mut None).is_err(), "{read:?} behind");
            assert_eq!(planned(&[read, taken]), [(1, 0)], "{read:?} ahead");
        }
        // Also of what is taken along.
        assert!(plan(&[taken, copy(3000, 1000, 10, false), stuck(3005, 1)], 2, true, &mut None).is_err());
        // Into itself, and copies without stage 2.
        assert!(plan(&[copy(1000, 1050, 100, true)], 2, true, &mut None).is_err());
        assert!(plan(&[taken], 1, true, &mut None).is_err());
        assert!(plan(&[fill(1000, 4, true), copy(1000, 5000, 100, false)], 1, true, &mut None).is_err());
    }

    #[test]
    fn a_refresh_of_another_host_copy_is_seen() {
        let does = [Does::Refresh { shadow: 7, from: 100, to: 200 }];
        assert!(!elsewhere(&does, 7, 100, 200));
        assert!(elsewhere(&does, 8, 199, 300));
        assert!(!elsewhere(&does, 8, 200, 300));
    }

    /// A value written behind a flight, or a read-back, is in no host copy
    /// before it lands.
    #[test]
    fn what_no_host_copy_holds_is_refused() {
        let writers = [Writer { shadow: None, from: 100, to: 108, copy: false }];
        assert!(holder(&writers, 104, 120).is_err());
    }

    /// Texture copy-back ranges in a flight (`texture_back_ranges`) land in
    /// title memory rather than a host copy, so `writers()` marks them without
    /// a shadow and `holder()` refuses overlapping reads while leaving
    /// disjoint or touching reads unaffected.
    #[test]
    fn texture_copy_back_writers_refuse_overlapping_reads() {
        let flight = Flight {
            number: 1,
            fence: 1,
            lists: Vec::new(),
            order: Vec::new(),
            card: None,
            back: Vec::new(),
            own: None,
            texture_back_ranges: vec![(100, 108)],
            did: Arc::default(),
            known: None,
            later: None,
        };
        let writers = writers(&[Late::Run(flight)]);
        assert_eq!(writers.len(), 1);
        assert!(writers[0].shadow.is_none());
        assert!(!writers[0].copy);
        assert_eq!((writers[0].from, writers[0].to), (100, 108));
        for (from, to) in [(96, 101), (100, 108), (104, 120)] {
            assert_eq!(
                holder(&writers, from, to).err(),
                Some("a read-back or a value behind a flight is written there"),
                "overlapping range [{from}, {to}) should be refused"
            );
        }
        for (from, to) in [(90, 100), (108, 120)] {
            assert_ne!(
                holder(&writers, from, to).err(),
                Some("a read-back or a value behind a flight is written there"),
                "disjoint range [{from}, {to}) should not hit the texture copy-back writer"
            );
        }
    }

    /// Reads are all before writes, between two buffers and within one, and
    /// the buffers are usable in the lists that follow in the same call.
    #[test]
    fn the_card_copies_what_is_recorded() {
        let Some(host) = host() else {
            return; // no host GPU
        };
        let (a, a_data) = host.shared_buffer(1 << 16).unwrap();
        let (b, b_data) = host.shared_buffer(1 << 16).unwrap();
        // SAFETY: mappings of 64 KiB.
        let (a_bytes, b_bytes) =
            unsafe { (std::slice::from_raw_parts_mut(a_data, 1 << 16), std::slice::from_raw_parts_mut(b_data, 1 << 16)) };
        for (i, (x, y)) in a_bytes.iter_mut().zip(b_bytes.iter_mut()).enumerate() {
            (*x, *y) = (i as u8 ^ (i >> 8) as u8, 0xee);
        }
        let was = a_bytes.to_vec();
        let own = host.own_list().unwrap();
        // Within `a` (there and back), from `a` to `b`, and a read alone.
        record(
            true,
            &own.list.list,
            &own.between,
            &[(&a, 33, 0, 100), (&a, 2000, 256, 100), (&a, 5001, 512, 7), (&a, 9, 1024, 4)],
            &[(&a, 2000, 0, 100), (&a, 33, 256, 100), (&b, 77, 512, 7)],
        );
        // A level behind it, of what it wrote.
        record(false, &own.list.list, &own.between, &[(&b, 77, 2048, 7)], &[(&b, 1077, 2048, 7)]);
        own.list.close();
        // A list behind it that uses the buffers in other ways.
        let next = host.new_list().unwrap();
        let (out, out_data) = host.shared_buffer(1 << 16).unwrap();
        // SAFETY: an open list; live buffers.
        unsafe {
            next.list.CopyBufferRegion(&out, 0, &own.between, 1024, 4);
            next.list.CopyBufferRegion(&b, 4096, &a, 33, 100);
        }
        next.close();
        host.execute(&[&own.list, &next]);
        // With the debug layer (`VICTORY_D3D12_DEBUG=1`, diagnostics).
        assert_eq!(host.log_messages(), None);
        assert_eq!(a_bytes[2000..2100], was[33..133]);
        assert_eq!(a_bytes[33..133], was[2000..2100]);
        assert_eq!(b_bytes[77..84], was[5001..5008]);
        assert_eq!(b_bytes[1077..1084], was[5001..5008]);
        assert_eq!(b_bytes[4096..4196], was[2000..2100]);
        // SAFETY: a mapping of 64 KiB.
        assert_eq!(unsafe { std::slice::from_raw_parts(out_data, 4) }, &was[9..13]);
        assert!(b_bytes[..77].iter().all(|&x| x == 0xee));
        a_bytes[2000..2100].copy_from_slice(&was[2000..2100]);
        a_bytes[33..133].copy_from_slice(&was[33..133]);
        assert_eq!(a_bytes, &was[..]);
        // As the landing does: its next use records anew.
        POOL.lock().unwrap().push(own);
        let own = host.own_list().unwrap();
        own.list.close();
    }

    /// The whole way, in a process of its own with the relay on:
    /// `VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 cargo test -p victory-gpu --lib
    /// card_steps -- --ignored --test-threads=1`. A flight's list writes
    /// part of what the next submission's copy reads, the title wrote the
    /// rest; the copy is done on the card behind the flight, and a second
    /// one reads what the first wrote. Title memory ends as on the CPU.
    #[test]
    #[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
    fn a_copy_behind_a_flight_reads_what_the_flight_wrote() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const LEN: usize = 4 << 20;
        // Without it (`TEST_UNWATCHED=1`) the title's bytes cannot be put in
        // under a flight's writes: the flights that declared them are waited
        // for.
        let write_watch = if std::env::var_os("TEST_UNWATCHED").is_some() { 0 } else { 0x20_0000 };
        let Some(host) = host() else {
            return;
        };
        assert!(relay_exact() && stage() == 2, "set VICTORY_RELAY=2 VICTORY_CARD_STEPS=2");
        // Two title buffers: in the first a copy within it, from it into the
        // second, and back.
        let (title, start) = {
            // SAFETY: memory of our own, never freed.
            let base = unsafe { VirtualAlloc(std::ptr::null(), LEN, MEM_RESERVE | MEM_COMMIT | write_watch, PAGE_READWRITE) }.cast::<u8>();
            assert!(!base.is_null());
            // SAFETY: `LEN` bytes just committed.
            (unsafe { std::slice::from_raw_parts_mut(base, LEN) }, base as usize)
        };
        const HALF: usize = LEN / 2;
        crate::shadow::register(0x1111, start as u64, HALF as u64);
        crate::shadow::register(0x2222, (start + HALF) as u64, HALF as u64);
        let first = crate::shadow::find(start as u64, 64).unwrap();
        let (slow_from, slow_to) = (host.uav_buffer(64 << 20).unwrap(), host.uav_buffer(64 << 20).unwrap());
        let before = DONE[1].load(Ordering::Relaxed);
        let mut lists = Vec::new();
        for round in 0..8usize {
            // The title writes; then a "shader" of a flight writes 300 bytes
            // of what the copy reads, behind some work.
            let seed = |i: usize| (i * 7 + round * 13 + i / 251) as u8;
            for (i, b) in title[4000..6000].iter_mut().enumerate() {
                *b = seed(i);
            }
            let (upload, data) = host.upload_buffer(4096).unwrap();
            for i in 0..300 {
                // SAFETY: inside the mapping.
                unsafe { data.add(i).write(0x80 | (round * 31 + i) as u8) };
            }
            let a = host.new_list().unwrap();
            first.refresh(&a, start as u64, HALF as u64);
            first.gpu_writes(&a, start as u64, HALF as u64);
            // SAFETY: an open list; live buffers.
            unsafe {
                for _ in 0..24 {
                    a.list.CopyBufferRegion(&slow_to, 0, &slow_from, 0, 64 << 20);
                }
                a.list.CopyBufferRegion(&first.buffer, 4500, &upload, 0, 300);
                a.list
                    .ResourceBarrier(&[transition(&first.buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
            }
            a.close();
            host.execute_own(&a);
            // With the flight in the air, beside what it writes.
            for (i, b) in title[5300..5400].iter_mut().enumerate() {
                *b = seed(1300 + i) ^ 0x5c;
            }
            // Thousands of runs of bytes of its own.
            for b in title[1_700_000..1_708_000].iter_mut().step_by(2) {
                *b = 1 + round as u8;
            }
            // Into the second buffer, and within the first.
            let b = host.new_list().unwrap();
            b.defer_copy((start + HALF + 100) as *mut u8, (start + 4001) as *const u8, 1500);
            b.defer_copy((start + 900_001) as *mut u8, (start + 4400) as *const u8, 777);
            b.defer_copy((start + HALF + 10_000) as *mut u8, (start + 1_700_000) as *const u8, 8000);
            // What depends on them: a copy of the first copy, upload memory
            // filled from that, and the first one's bytes copied over.
            b.defer_copy((start + 1_500_000) as *mut u8, (start + HALF + 600) as *const u8, 700);
            let (staging, staged) = b.upload(host, 4096).unwrap();
            b.defer_fill_buffer(&staging, staged, (start + 1_500_100) as *const u8, 500);
            b.defer_copy((start + HALF + 300) as *mut u8, (start + 8000) as *const u8, 64);
            b.close();
            host.execute_own(&b);
            // What the first wrote, read by the next submission.
            let c = host.new_list().unwrap();
            c.defer_copy((start + 1_200_000) as *mut u8, (start + HALF + 100) as *const u8, 1500);
            c.close();
            let number = host.execute_own(&c);
            settle_now(WHY_SYNC);
            assert!(FINISHED.load(Ordering::Acquire) >= number);
            let wanted: Vec<u8> = (0..2000)
                .map(|i| match i {
                    500..800 => 0x80 | (round * 31 + i - 500) as u8,
                    1300..1400 => seed(i) ^ 0x5c,
                    _ => seed(i),
                })
                .collect();
            assert!(title[4000..6000] == wanted[..], "what the flight wrote, round {round}");
            // (The copy over the first one's bytes came last.)
            let mut over = wanted[1..1501].to_vec();
            over[200..264].fill(0);
            assert!(title[HALF + 100..HALF + 1600] == over[..], "the copy to the other buffer, round {round}");
            assert!(title[1_500_000..1_500_700] == wanted[501..1201], "the copy behind a copy, round {round}");
            // SAFETY: the mapping, which the flight wrote and has landed.
            let staged = unsafe { std::slice::from_raw_parts(staged, 500) };
            assert!(staged == &wanted[601..1101], "the fill behind it, round {round}");
            assert!(title[900_001..900_778] == wanted[400..1177], "the copy within the buffer, round {round}");
            assert!(title[1_200_000..1_201_500] == over[..], "the copy of the copy, round {round}");
            assert!(title[HALF..HALF + 100].iter().all(|&x| x == 0));
            assert!(title[HALF + 1600..HALF + 10_000].iter().all(|&x| x == 0));
            assert!(title[HALF + 18_000..].iter().all(|&x| x == 0));
            let runs = &title[HALF + 10_000..HALF + 18_000];
            assert!(runs.chunks(2).all(|b| b == [1 + round as u8, 0]), "the runs, round {round}");
            a.keep(&upload);
            lists.extend([a, b, c]);
        }
        assert_eq!(host.log_messages(), None);
        let done = DONE[1].load(Ordering::Relaxed) - before;
        eprintln!("{done} of 48 copies were done on the card, {} submissions waited", DONE[3].load(Ordering::Relaxed));
        eprintln!("settles for title memory under shader writes: {}", LATE_STATS[WHY_STALE].load(Ordering::Relaxed));
        assert!(done >= 20, "only {done} copies were done on the card");
    }

    /// The whole way, as the test above (`VICTORY_RELAY=2 VICTORY_CARD_STEPS=2
    /// cargo test -p victory-gpu --lib told_by_their_landing -- --ignored
    /// --test-threads=1`). A flight writes what the next submission's copy
    /// reads, so card steps take that submission; three of its fills are done
    /// on the CPU. Its own list writes the place of the first on the card, the
    /// test, as the title, writes the second's while it is in the air, a copy
    /// of the submission behind the third, done on the CPU, writes the
    /// third's, and a copy of a submission sent after it, done on the CPU
    /// when that one is prepared, writes the place of a fourth: at its
    /// landing all four are found written again, the first by the landing's
    /// own writes (the compare comes after them), the second before it, the
    /// third by our copy after the fill (later: on the console it runs after
    /// the draw), the fourth by the later one's. A fifth the title writes in
    /// the air too, and the later submission then copies over it: what that
    /// copy found tells the title's write, which is gone at the compare
    /// (copy, not later). A sixth our list copies into ahead of its fill,
    /// and the later submission copies over it again: under a copy of its
    /// own ahead of the fill it stays copy with the switch off (as here; on,
    /// its source unchanged, it would be later), though that copy
    /// leaves what it found (the place of each list in the order submit
    /// keeps is what tells it ahead). A seventh the second
    /// list of the later submission copies into: later, from what that
    /// submission's prepare kept of each of its lists, at its place (the
    /// compare reads what the prepare did, not the lists). Whether the
    /// submission came out own and later or ahead is told by what its
    /// landing held (alone in it, or behind a flight), not by what it came
    /// out. Here the copy its own list writes is in the PC's memory: its
    /// write comes back with the merge of those.
    #[test]
    #[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
    fn fills_written_again_are_told_by_their_landing() {
        told_by_their_landing(false);
    }

    /// As the test above, but the copy its own list writes is in the card's
    /// memory: its write comes back with the fetch of those
    /// (`Host::relay_card_back`), which the landing must be told of too. The
    /// later submission holds the card a while: more often it is still in
    /// the line at the compare than behind in the same landing.
    #[test]
    #[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
    fn fills_written_again_through_the_card_are_told_by_their_landing() {
        told_by_their_landing(true);
    }

    /// The two tests above; `carded`: the copy the submission writes is in
    /// the card's memory (16 MiB, over the least size of every card), else in
    /// the PC's (2 MiB, under it on cards up to 20 GiB).
    fn told_by_their_landing(carded: bool) {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const HALF: usize = 2 << 20;
        let second_len = if carded { 16 << 20 } else { HALF };
        let len = HALF + second_len;
        let Some(host) = host() else {
            return;
        };
        assert!(relay_exact() && stage() == 2, "set VICTORY_RELAY=2 VICTORY_CARD_STEPS=2");
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        late::forget();
        let (title, start) = {
            // SAFETY: memory of our own, never freed.
            let base = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) }.cast::<u8>();
            assert!(!base.is_null());
            // SAFETY: `len` bytes just committed.
            (unsafe { std::slice::from_raw_parts_mut(base, len) }, base as usize)
        };
        // (Ids of their own: both tests may run in one process.)
        let ids = if carded { (0x5555, 0x6666) } else { (0x3333, 0x4444) };
        crate::shadow::register(ids.0, start as u64, HALF as u64);
        crate::shadow::register(ids.1, (start + HALF) as u64, second_len as u64);
        let first = crate::shadow::find(start as u64, 64).unwrap();
        let second = crate::shadow::find((start + HALF) as u64, 64).unwrap();
        assert_eq!(
            (first.carded(), second.carded()),
            (false, carded),
            "where the copies are (on a card of more than 20 GiB set VICTORY_CARD_BUFFERS_MIN_MB=4)"
        );
        let (slow_from, slow_to) = (host.uav_buffer(64 << 20).unwrap(), host.uav_buffer(64 << 20).unwrap());
        // Work that holds the card on a list some milliseconds: the flight
        // lands on its own, before the submission behind it has run.
        let slow = |list: &HostList| {
            for _ in 0..24 {
                // SAFETY: an open list; live buffers.
                unsafe { list.list.CopyBufferRegion(&slow_to, 0, &slow_from, 0, 64 << 20) };
            }
        };
        // The places of the fills, apart from what the flights write,
        // and what the copies over the third and the fourth copy there.
        let (own, titles, copied, source) = (start + HALF + 0x1_0000, start + HALF + 0x2_0000, start + HALF + 0x3_0000, start + HALF + 0x4_0000);
        let (later, later_source, between) = (start + HALF + 0x5_0000, start + HALF + 0x6_0000, start + HALF + 0x7_0000);
        let (ahead_of_it, twice) = (start + HALF + 0x8_0000, start + HALF + 0x9_0000);
        title[source - start..source - start + 64].fill(0x33);
        title[later_source - start..later_source - start + 64].fill(0x44);
        // What our copy ahead of the sixth's fill copies there already: it
        // leaves what it found, so the chain holds and only the rule of an
        // own copy ahead of the fill keeps it copy. That pins the place
        // submit gives each of its runs (ours ahead of the title's lists
        // takes none) to the order the steps are taken in: one off, and the
        // copy ahead of the fill stands after it, later.
        title[ahead_of_it - start..ahead_of_it - start + 64].fill(0x33);
        let (bytes, data) = host.upload_buffer(4096).unwrap();
        for i in 0..256 {
            // SAFETY: inside the mapping.
            unsafe { data.add(i).write(0x80 | i as u8) };
        }
        let classes = || late::CLASSES.iter().map(|c| c.load(Ordering::Relaxed)).collect::<Vec<u64>>();
        let (classes_before, landings_before, taken_before) = (classes(), RELAY_STATS[0].load(Ordering::Relaxed), DONE[1].load(Ordering::Relaxed));
        let told_before = late::told_count();
        let a = host.new_list().unwrap();
        first.refresh(&a, start as u64, HALF as u64);
        first.gpu_writes(&a, start as u64, HALF as u64);
        slow(&a);
        a.close();
        host.execute_own(&a);
        let b = host.new_list().unwrap();
        b.defer_copy((start + HALF + 100) as *mut u8, (start + 4001) as *const u8, 1500);
        let (_staging, staged) = b.upload(host, 4096).unwrap();
        b.defer_fill(staged, own as *const u8, 256);
        // SAFETY: inside the upload memory of 4096 bytes.
        b.defer_fill(unsafe { staged.add(512) }, titles as *const u8, 256);
        // SAFETY: as above.
        b.defer_fill(unsafe { staged.add(1024) }, copied as *const u8, 64);
        // SAFETY: as above.
        b.defer_fill(unsafe { staged.add(1536) }, later as *const u8, 64);
        // SAFETY: as above.
        b.defer_fill(unsafe { staged.add(2048) }, between as *const u8, 64);
        // SAFETY: as above.
        b.defer_fill(unsafe { staged.add(3072) }, twice as *const u8, 64);
        // The sixth: our copy ahead of its fill. (Not joined: a fill between
        // each of these copies.)
        b.defer_copy(ahead_of_it as *mut u8, source as *const u8, 64);
        // SAFETY: as above.
        b.defer_fill(unsafe { staged.add(2560) }, ahead_of_it as *const u8, 64);
        // The third's copy, after its fill.
        b.defer_copy(copied as *mut u8, source as *const u8, 64);
        second.refresh(&b, own as u64, 256);
        second.gpu_writes(&b, own as u64, 256);
        slow(&b);
        // SAFETY: an open list; live buffers.
        unsafe {
            b.list.CopyBufferRegion(&second.buffer, second.offset(own as u64), &bytes, 0, 256);
            b.list.ResourceBarrier(&[transition(&second.buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
        }
        b.close();
        // As the title's lists go: its flight keeps the list, where the
        // landing looks for its copies.
        host.execute_late(vec![crate::list::Detached::of(b)], vec![0]);
        // The title writes the other place with the submission in the air,
        // and the fifth.
        title[titles - start..titles - start + 4].fill(0x5c);
        title[between - start..between - start + 4].fill(0x5d);
        // A submission sent after it copies into the fourth place, on the
        // CPU when it is prepared (nothing in the air writes either end).
        // Through the card it holds the card too, so that it is more often
        // still in the line when this one lands (else it lands behind it in
        // the same landing; runs show both, both ways).
        let c = host.new_list().unwrap();
        c.defer_copy(later as *mut u8, later_source as *const u8, 64);
        c.defer_copy(between as *mut u8, later_source as *const u8, 64);
        c.defer_copy(ahead_of_it as *mut u8, later_source as *const u8, 64);
        if carded {
            slow(&c);
        }
        c.close();
        // Its second list copies into the seventh. (Not named twice: with
        // a list named twice this test does not end, at 7977f3ac too.)
        let d = host.new_list().unwrap();
        d.defer_copy(twice as *mut u8, later_source as *const u8, 64);
        d.close();
        host.execute_late(vec![crate::list::Detached::of(c), crate::list::Detached::of(d)], vec![0, 1]);
        assert!(title[later - start..later - start + 64].iter().all(|&x| x == 0x44), "the later copy was done when it was prepared");
        assert!(title[between - start..between - start + 64].iter().all(|&x| x == 0x44), "and the one over the title's write");
        assert!(title[ahead_of_it - start..ahead_of_it - start + 64].iter().all(|&x| x == 0x44), "and the one over our copy");
        assert!(title[twice - start..twice - start + 64].iter().all(|&x| x == 0x44), "and the second list's");
        settle_now(WHY_SYNC);
        assert_eq!(host.log_messages(), None);
        assert!(DONE[1].load(Ordering::Relaxed) > taken_before, "card steps did not take the submission");
        assert!(title[own - start..own - start + 256].iter().enumerate().all(|(i, &x)| x == 0x80 | i as u8), "its own write landed");
        let found: Vec<u64> = classes().iter().zip(&classes_before).map(|(n, w)| n - w).collect();
        let landings = RELAY_STATS[0].load(Ordering::Relaxed) - landings_before;
        eprintln!(
            "found written again: {} own, {} title, {} meanwhile, {} copy, {} ahead, {} later, in {landings} landings",
            found[0], found[1], found[2], found[3], found[4], found[5]
        );
        assert_eq!(found[1], 1, "the place the title wrote");
        assert_eq!(found[2], 0, "nothing while the landing was under way");
        // Whether it was the first flight of its landing, as the landing's
        // items had it.
        let alone = {
            let landings = LANDINGS.lock().unwrap_or_else(|e| e.into_inner());
            let mine = landings.iter().rev().find(|(places, _)| places.iter().any(|&(from, _)| from == own));
            mine.expect("its landing was told").1
        };
        // Alone in its landings as there were three, behind the flight ahead
        // as there was one.
        assert!(landings != 3 || alone, "alone in 3 landings");
        assert!(landings != 1 || !alone, "behind in 1 landing");
        // Landed together with the flight ahead (the own place comes out
        // ahead): not taken for its own, but still told by what the landing
        // put in; and the later copy is not told apart, as the old wait
        // would have read what the flight ahead put in, nor is our copy after
        // the fill, nor the later one's second list. The copy over the title's
        // write is copy both ways, and so is the place our copy ahead of its
        // fill wrote.
        let wanted = if alone { [1, 2, 0, 3] } else { [0, 5, 1, 0] };
        assert_eq!([found[0], found[3], found[4], found[5]], wanted, "own, copy, ahead, later (alone: {alone}, {landings} landings)");
        // Each fill learned as copy is named with what kept it from later
        // (each on a page of its own, fewer than the most named).
        assert_eq!((late::told_count() - told_before) as u64, found[3], "the fills learned as copy were named");
        for (at, len) in [(own, 256), (titles, 4), (copied, 64), (later, 64), (between, 64), (ahead_of_it, 64), (twice, 64)] {
            assert!(late::written(at, at + len), "{at:#x} learned with the switch off");
        }
        late::forget();
        drop((a, bytes));
    }

    /// The whole way, as the tests above (`VICTORY_RELAY=2
    /// VICTORY_CARD_STEPS=2 cargo test -p victory-gpu --lib card_steps --
    /// --ignored --test-threads=1`), the race of run t18u through submit. A
    /// flight writes what submission B's copy reads, so card steps take B; a
    /// fill of B on the CPU reads a place. Submission C, sent after it,
    /// copies over that place on the CPU when it is prepared, and stands
    /// still after that copy until B has landed (a test hook), its flight not
    /// in the line. The number submit gave C is above B's and every flight's
    /// in the air or being landed, and B's compare reads C's prepare where it
    /// is being built: the fill is later (alone in its landing; behind the
    /// flight ahead, copy as ever). At 240d05da the copy was nobody's: title,
    /// or meanwhile where it came after the landing began.
    #[test]
    #[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
    fn a_landing_sees_the_copies_of_a_submission_being_prepared() {
        lands_beside_a_prepare(false);
    }

    /// The same, but B's compare stands still when it has taken what it needs
    /// under the lock, with C's copy, until C has joined the line: C's copy
    /// counts once, from where it was when the fill was read, and not from
    /// the line too, which the compare looks at after that.
    #[test]
    #[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
    fn a_flight_that_joins_the_line_after_the_compare_read_counts_once() {
        lands_beside_a_prepare(true);
    }

    /// The two above: `joins`, C joins the line while B's compare stands
    /// still between the lock and the line.
    fn lands_beside_a_prepare(joins: bool) {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const HALF: usize = 2 << 20;
        let Some(host) = host() else {
            return;
        };
        assert!(relay_exact() && stage() == 2, "set VICTORY_RELAY=2 VICTORY_CARD_STEPS=2");
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        late::forget();
        let (title, start) = {
            // SAFETY: memory of our own, never freed.
            let base = unsafe { VirtualAlloc(std::ptr::null(), 2 * HALF, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) }.cast::<u8>();
            assert!(!base.is_null());
            // SAFETY: `2 * HALF` bytes just committed.
            (unsafe { std::slice::from_raw_parts_mut(base, 2 * HALF) }, base as usize)
        };
        crate::shadow::register(0x7777, start as u64, HALF as u64);
        crate::shadow::register(0x8888, (start + HALF) as u64, HALF as u64);
        let first = crate::shadow::find(start as u64, 64).unwrap();
        let (slow_from, slow_to) = (host.uav_buffer(64 << 20).unwrap(), host.uav_buffer(64 << 20).unwrap());
        let slow = |list: &HostList| {
            for _ in 0..24 {
                // SAFETY: an open list; live buffers.
                unsafe { list.list.CopyBufferRegion(&slow_to, 0, &slow_from, 0, 64 << 20) };
            }
        };
        let (place, source) = (start + HALF + 0x1_0000, start + HALF + 0x2_0000);
        title[place - start..place - start + 64].fill(7);
        title[source - start..source - start + 64].fill(0x44);
        let classes_before = classes_now();
        let a = host.new_list().unwrap();
        first.refresh(&a, start as u64, HALF as u64);
        first.gpu_writes(&a, start as u64, HALF as u64);
        slow(&a);
        a.close();
        let first_number = host.execute_own(&a);
        let b = host.new_list().unwrap();
        b.defer_copy((start + HALF + 100) as *mut u8, (start + 4001) as *const u8, 1500);
        let (_staging, staged) = b.upload(host, 4096).unwrap();
        b.defer_fill(staged, place as *const u8, 64);
        // (Long on the card: still in the air when C is prepared.)
        slow(&b);
        slow(&b);
        b.close();
        host.execute_late(vec![crate::list::Detached::of(b)], vec![0]);
        // At C's first copy: its number as a landing reads it, the highest
        // flight's in the line and being landed; then until B has landed.
        let seen: Arc<Mutex<Option<(Option<u64>, u64, bool)>>> = Arc::default();
        let (me, at_copy) = (std::thread::current().id(), seen.clone());
        // B's compare took what it needs; C had joined the line when it went
        // on.
        let (told, joined) = (Arc::new(std::sync::atomic::AtomicBool::new(false)), Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let (to_tell, to_tell_c, to_join) = (told.clone(), told.clone(), joined.clone());
        hook::set(Some(Arc::new(move |at| {
            let waited = std::time::Instant::now();
            let long = || waited.elapsed() > std::time::Duration::from_secs(20);
            if joins && at == hook::At::Told && std::thread::current().id() != me {
                to_tell.store(true, Ordering::SeqCst);
                while UNDER_WAY.lock().under_way.is_some() && !long() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let ours = |l: &Late| matches!(l, Late::Run(f) if f.did.copies.iter().any(|c| c.0 == place));
                to_join.store(line().line.iter().any(ours), Ordering::SeqCst);
                return;
            }
            if at != hook::At::Copied || std::thread::current().id() != me || at_copy.lock().unwrap().is_some() {
                return;
            }
            let number = UNDER_WAY.lock().under_way.as_ref().map(|u| u.number);
            let flights = {
                let line = line();
                let flying = line.line.iter().filter_map(|l| if let Late::Run(f) = l { Some(f.number) } else { None }).max();
                flying.unwrap_or(0).max(DRAINED.load(Ordering::Acquire))
            };
            let landed = || FINISHED.load(Ordering::Acquire) >= flights || joins && to_tell_c.load(Ordering::SeqCst);
            while !landed() && !long() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            *at_copy.lock().unwrap() = Some((number, flights, landed()));
        })));
        let c = host.new_list().unwrap();
        c.defer_copy(place as *mut u8, source as *const u8, 64);
        c.close();
        host.execute_late(vec![crate::list::Detached::of(c)], vec![0]);
        if joins {
            settle_now(WHY_SYNC);
            assert!(told.load(Ordering::SeqCst) && joined.load(Ordering::SeqCst), "C joined the line while B's compare stood still");
        }
        hook::set(None);
        assert!(UNDER_WAY.lock().under_way.is_none(), "C's prepare joined the line with its flight");
        settle_now(WHY_SYNC);
        assert_eq!(host.log_messages(), None);
        let (number, flights, landed) = seen.lock().unwrap().expect("C's copy was done");
        let number = number.expect("C's prepare was there to be read");
        assert!(number > flights && flights > first_number, "C ({number}) above B and every flight ({flights}), B above A ({first_number})");
        assert!(landed, "B landed while C stood still");
        assert!(title[place - start..place - start + 64].iter().all(|&x| x == 0x44), "C's copy was done");
        let alone = {
            let landings = LANDINGS.lock().unwrap_or_else(|e| e.into_inner());
            let mine = landings.iter().rev().find(|(places, _)| places.iter().any(|&(from, _)| from == place));
            mine.expect("B's landing was told").1
        };
        let found = classes_since(&classes_before);
        eprintln!("found written again: {found:?} (own, title, meanwhile, copy, ahead, later), alone in its landing: {alone}");
        assert_eq!((found[late::Class::Title as usize], found[late::Class::Meanwhile as usize]), (0, 0), "{found:?}");
        let wanted = if alone { late::Class::Later } else { late::Class::Copy };
        assert_eq!(found[wanted as usize], 1, "{wanted:?} (alone: {alone}): {found:?}");
        late::forget();
        drop(a);
    }

    /// The whole way, as the tests above (`VICTORY_RELAY=2
    /// VICTORY_CARD_STEPS=2 cargo test -p victory-gpu --lib card_steps --
    /// --ignored --test-threads=1`), the shape of runs t18t to t18y. A
    /// flight's shader writes a source; the next submission copies it at its
    /// place into a constant buffer, fills upload memory from that buffer,
    /// and copies another value over it at its place after the fill. It
    /// also copies what the flight writes elsewhere, so card steps would
    /// take it. On the console the draw reads what the first copy put. At
    /// 704a935e the submission was taken, the first copy left to its
    /// landing, and the fill read the buffer from before it; the second copy
    /// put its bytes in at the prepare, nothing changed at the landing, and
    /// the fill was learned as copy, "changed under a copy of its own ahead
    /// of the fill". Now the submission waits, the fill reads what the
    /// flight wrote, and nothing is learned.
    #[test]
    #[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
    fn a_fill_behind_a_copy_left_to_its_landing_reads_what_the_flight_wrote() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const HALF: usize = 2 << 20;
        let Some(host) = host() else {
            return;
        };
        assert!(relay_exact() && stage() == 2, "set VICTORY_RELAY=2 VICTORY_CARD_STEPS=2");
        assert!(place::on(), "copies at their place (VICTORY_COPIES_IN_PLACE)");
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        late::forget();
        let (title, start) = {
            // SAFETY: memory of our own, never freed.
            let base = unsafe { VirtualAlloc(std::ptr::null(), 2 * HALF, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) }.cast::<u8>();
            assert!(!base.is_null());
            // SAFETY: `2 * HALF` bytes just committed.
            (unsafe { std::slice::from_raw_parts_mut(base, 2 * HALF) }, base as usize)
        };
        crate::shadow::register(0x9c9c, start as u64, HALF as u64);
        crate::shadow::register(0x9d9d, (start + HALF) as u64, HALF as u64);
        let first = crate::shadow::find(start as u64, 64).unwrap();
        // (A copy at its place goes only into a host copy that is made.)
        let _second = crate::shadow::find((start + HALF) as u64, 64).unwrap();
        let (slow_from, slow_to) = (host.uav_buffer(64 << 20).unwrap(), host.uav_buffer(64 << 20).unwrap());
        let (source, place, other) = (start + 0x1000, start + HALF + 0x1_0000, start + HALF + 0x2_0000);
        title[source - start..source - start + 32].fill(0x11);
        title[place - start..place - start + 32].fill(0x33);
        title[other - start..other - start + 32].fill(0x55);
        let (bytes, data) = host.upload_buffer(4096).unwrap();
        for i in 0..32 {
            // SAFETY: inside the mapping.
            unsafe { data.add(i).write(0x80 | i as u8) };
        }
        let (classes_before, taken_before, told_before) = (classes_now(), DONE[1].load(Ordering::Relaxed), late::told_count());
        let a = host.new_list().unwrap();
        first.refresh(&a, start as u64, HALF as u64);
        first.gpu_writes(&a, start as u64, HALF as u64);
        // SAFETY: an open list; live buffers.
        unsafe {
            for _ in 0..24 {
                a.list.CopyBufferRegion(&slow_to, 0, &slow_from, 0, 64 << 20);
            }
            a.list.CopyBufferRegion(&first.buffer, first.offset(source as u64), &bytes, 0, 32);
            a.list.ResourceBarrier(&[transition(&first.buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
        }
        a.close();
        host.execute_own(&a);
        let b = host.new_list().unwrap();
        b.defer_copy((start + HALF + 100) as *mut u8, (start + 4001) as *const u8, 1500);
        assert!(b.place_copy(place, source, 32), "the first copy at its place");
        let (_staging, staged) = b.upload(host, 4096).unwrap();
        b.defer_fill(staged, place as *const u8, 32);
        assert!(b.place_copy(place, other, 32), "the second");
        b.close();
        host.execute_late(vec![crate::list::Detached::of(b)], vec![0]);
        settle_now(WHY_SYNC);
        assert_eq!(host.log_messages(), None);
        let found = classes_since(&classes_before);
        let taken = DONE[1].load(Ordering::Relaxed) - taken_before;
        eprintln!("found written again: {found:?} (own, title, meanwhile, copy, ahead, later); copies taken onto the card: {taken}");
        // SAFETY: the list's upload memory; its submission has landed.
        let read = unsafe { std::slice::from_raw_parts(staged, 32) };
        assert!(read.iter().enumerate().all(|(i, &x)| x == 0x80 | i as u8), "the fill read what the first copy put: {read:x?}");
        assert!(title[place - start..place - start + 32].iter().all(|&x| x == 0x55), "the second copy came last");
        assert!(title[source - start..source - start + 32].iter().enumerate().all(|(i, &x)| x == 0x80 | i as u8), "the flight's write");
        assert_eq!(taken, 0, "the submission waited");
        assert!(found.iter().all(|&n| n == 0) && late::told_count() == told_before, "nothing found written again: {found:?}");
        assert!(!late::written(place, place + 32), "nothing learned");
        late::forget();
        drop((a, bytes));
    }

    /// The whole way, as the tests above (`VICTORY_RELAY=2
    /// VICTORY_CARD_STEPS=2 cargo test -p victory-gpu --lib card_steps --
    /// --ignored --test-threads=1`; and alone with
    /// `VICTORY_CARD_STEPS_LEARN_LATER=1`), the shape of run t18aa. A flight
    /// writes what submission B's copy reads, so card steps take B. B copies
    /// a source into a place, fills upload memory on the CPU from the place,
    /// and after the fill copies other bytes of the same source over it;
    /// three times, at three places out of three sources, the third copy
    /// after a fill over 4 bytes of it only. While B is in the air the test,
    /// as the title, writes the second source where the copy ahead of the
    /// second fill read it, and the third where the copy ahead of the third
    /// put bytes of the fill that the copy after does not change (the fill
    /// on the console read that write too). With the switch on, the first
    /// fill is later (its source holds what the copy ahead read: what it put
    /// was final) and not learned, the second and third copy (their sources
    /// changed since) and learned. With it off all three are copy and
    /// learned, as before.
    #[test]
    #[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
    fn a_fill_under_a_copy_ahead_out_of_a_source_that_holds_is_later() {
        const HALF: usize = 2 << 20;
        let Some(host) = host() else {
            return;
        };
        assert!(relay_exact() && stage() == 2, "set VICTORY_RELAY=2 VICTORY_CARD_STEPS=2");
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        late::forget();
        let (title, start) = title_memory(2 * HALF);
        crate::shadow::register(0xadad, start as u64, HALF as u64);
        crate::shadow::register(0xaeae, (start + HALF) as u64, HALF as u64);
        let first = crate::shadow::find(start as u64, 64).unwrap();
        let (slow_from, slow_to) = (host.uav_buffer(64 << 20).unwrap(), host.uav_buffer(64 << 20).unwrap());
        let slow = |list: &HostList| {
            for _ in 0..24 {
                // SAFETY: an open list; live buffers.
                unsafe { list.list.CopyBufferRegion(&slow_to, 0, &slow_from, 0, 64 << 20) };
            }
        };
        // The places and their sources, apart from what the flight writes.
        let (holds, written) = ((start + HALF + 0x1_0000, start + HALF + 0x2_0000), (start + HALF + 0x3_0000, start + HALF + 0x4_0000));
        let beside = (start + HALF + 0x5_0000, start + HALF + 0x6_0000);
        for (_, source) in [holds, written, beside] {
            for (i, b) in title[source - start..source - start + 64].iter_mut().enumerate() {
                *b = 0x40 + i as u8;
            }
        }
        let (classes_before, taken_before, told_before) = (classes_now(), DONE[1].load(Ordering::Relaxed), late::told_count());
        let a = host.new_list().unwrap();
        first.refresh(&a, start as u64, HALF as u64);
        first.gpu_writes(&a, start as u64, HALF as u64);
        slow(&a);
        a.close();
        host.execute_own(&a);
        let b = host.new_list().unwrap();
        b.defer_copy((start + HALF + 100) as *mut u8, (start + 4001) as *const u8, 1500);
        let (_staging, staged) = b.upload(host, 4096).unwrap();
        for (k, (place, source)) in [holds, written, beside].into_iter().enumerate() {
            b.defer_copy(place as *mut u8, source as *const u8, 32);
            // SAFETY: inside the upload memory of 4096 bytes.
            b.defer_fill(unsafe { staged.add(512 * k) }, place as *const u8, 32);
            b.defer_copy(place as *mut u8, (source + 32) as *const u8, if k == 2 { 4 } else { 32 });
        }
        // (Long on the card: still in the air when the test writes.)
        slow(&b);
        slow(&b);
        b.close();
        host.execute_late(vec![crate::list::Detached::of(b)], vec![0]);
        let source = written.1 - start;
        title[source + 3..source + 7].fill(0x5c);
        let source = beside.1 - start;
        title[source + 20..source + 24].fill(0x5c);
        settle_now(WHY_SYNC);
        assert_eq!(host.log_messages(), None);
        assert!(DONE[1].load(Ordering::Relaxed) > taken_before, "card steps did not take the submission");
        let found = classes_since(&classes_before);
        let on = late::spares_later();
        eprintln!("found written again: {found:?} (own, title, meanwhile, copy, ahead, later), the switch on: {on}");
        for (k, (place, source)) in [holds, written, beside].into_iter().enumerate() {
            // SAFETY: the list's upload memory; its submission has landed.
            let read = unsafe { std::slice::from_raw_parts(staged.add(512 * k), 32) };
            assert!(read.iter().enumerate().all(|(i, &x)| x == 0x40 + i as u8), "fill {k} read what the copy ahead put: {read:x?}");
            let n = if k == 2 { 4 } else { 32 };
            let now = &title[place - start..place - start + n];
            assert!(now == &title[source + 32 - start..source + 32 + n - start], "the copy after it came last at {k}");
        }
        let (copy, later) = (found[late::Class::Copy as usize], found[late::Class::Later as usize]);
        assert_eq!(found.iter().sum::<u64>(), 3, "the three fills, and nothing else: {found:?}");
        assert_eq!((copy, later), if on { (2, 1) } else { (3, 0) }, "copy and later (the switch on: {on}): {found:?}");
        assert_eq!((late::told_count() - told_before) as u64, copy, "the fills learned as copy were named");
        assert_eq!(late::written(holds.0, holds.0 + 32), !on, "the first learned only with the switch off");
        assert!(late::written(written.0, written.0 + 32), "the second learned");
        assert!(late::written(beside.0, beside.0 + 32), "the third learned");
        late::forget();
        drop(a);
    }

    /// The whole way, as the one above, for the two shapes that read a copy
    /// at its place too early: one out of a copy taken onto the card, and one
    /// out of a copy at its place left to its landing. A flight's shader
    /// writes a source; the next submission copies it into a place (taken,
    /// or at its place), copies that place at its place into a constant
    /// buffer, and fills upload memory from that buffer. On the console the
    /// fill reads what the flight wrote. Before, the submission was taken and
    /// the fill read the place as it was; now it waits, and nothing is
    /// learned. (The first shape is taken at all only with
    /// `VICTORY_PLACED_ORDER=1`, else the copy at its place refuses it
    /// ([`BEHIND_PLACED`]): run it both ways.)
    #[test]
    #[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
    fn a_fill_behind_a_copy_at_its_place_out_of_a_late_copy_reads_what_the_flight_wrote() {
        const HALF: usize = 2 << 20;
        let Some(host) = host() else {
            return;
        };
        assert!(relay_exact() && stage() == 2, "set VICTORY_RELAY=2 VICTORY_CARD_STEPS=2");
        assert!(place::on(), "copies at their place (VICTORY_COPIES_IN_PLACE)");
        let _one = LEARNING.lock().unwrap_or_else(|e| e.into_inner());
        for (shape, ids) in [("out of a taken copy", (0xa9a9, 0xaaa9)), ("out of a copy left to its landing", (0xabab, 0xacac))] {
            late::forget();
            let (title, start) = title_memory(2 * HALF);
            crate::shadow::register(ids.0, start as u64, HALF as u64);
            crate::shadow::register(ids.1, (start + HALF) as u64, HALF as u64);
            let first = crate::shadow::find(start as u64, 64).unwrap();
            let _second = crate::shadow::find((start + HALF) as u64, 64).unwrap();
            let (slow_from, slow_to) = (host.uav_buffer(64 << 20).unwrap(), host.uav_buffer(64 << 20).unwrap());
            let (source, between, place) = (start + 0x1000, start + HALF + 0x1_0000, start + HALF + 0x2_0000);
            title[source - start..source - start + 32].fill(0x11);
            title[between - start..between - start + 32].fill(0x44);
            title[place - start..place - start + 32].fill(0x33);
            let (bytes, data) = host.upload_buffer(4096).unwrap();
            for i in 0..32 {
                // SAFETY: inside the mapping.
                unsafe { data.add(i).write(0x80 | i as u8) };
            }
            let (classes_before, taken_before, told_before) = (classes_now(), DONE[1].load(Ordering::Relaxed), late::told_count());
            let a = host.new_list().unwrap();
            first.refresh(&a, start as u64, HALF as u64);
            first.gpu_writes(&a, start as u64, HALF as u64);
            // SAFETY: an open list; live buffers.
            unsafe {
                for _ in 0..24 {
                    a.list.CopyBufferRegion(&slow_to, 0, &slow_from, 0, 64 << 20);
                }
                a.list.CopyBufferRegion(&first.buffer, first.offset(source as u64), &bytes, 0, 32);
                a.list.ResourceBarrier(&[transition(&first.buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
            }
            a.close();
            host.execute_own(&a);
            let b = host.new_list().unwrap();
            if shape.contains("taken") {
                b.defer_copy(between as *mut u8, source as *const u8, 32);
            } else {
                // (Taken: it copies what the flight writes.)
                b.defer_copy((start + HALF + 100) as *mut u8, (start + 4001) as *const u8, 1500);
                assert!(b.place_copy(between, source, 32), "the first copy at its place");
            }
            assert!(b.place_copy(place, between, 32), "the copy out of it");
            let (_staging, staged) = b.upload(host, 4096).unwrap();
            b.defer_fill(staged, place as *const u8, 32);
            b.close();
            host.execute_late(vec![crate::list::Detached::of(b)], vec![0]);
            settle_now(WHY_SYNC);
            assert_eq!(host.log_messages(), None);
            let found = classes_since(&classes_before);
            let taken = DONE[1].load(Ordering::Relaxed) - taken_before;
            eprintln!("{shape}: found written again: {found:?} (own, title, meanwhile, copy, ahead, later); copies taken onto the card: {taken}");
            // SAFETY: the list's upload memory; its submission has landed.
            let read = unsafe { std::slice::from_raw_parts(staged, 32) };
            assert!(read.iter().enumerate().all(|(i, &x)| x == 0x80 | i as u8), "{shape}: the fill read what the flight wrote: {read:x?}");
            for (what, at) in [("between", between), ("place", place)] {
                let held = &title[at - start..at - start + 32];
                assert!(held.iter().enumerate().all(|(i, &x)| x == 0x80 | i as u8), "{shape}: {what} holds the flight's write: {held:x?}");
            }
            assert_eq!(taken, 0, "{shape}: the submission waited");
            assert!(found.iter().all(|&n| n == 0) && late::told_count() == told_before, "{shape}: nothing found written again: {found:?}");
            assert!(!late::written(place, place + 32), "{shape}: nothing learned");
            late::forget();
            drop((a, bytes));
        }
    }
}
