//! What frame generation is given of an upscale: its depth and motion
//! vectors as they were at the upscale.
//!
//! The present that reads them runs after all that was submitted before it,
//! and the title submits a part of its next frame between its upscale and
//! its present: the textures it names may hold the next frame's depth and
//! motion by then, or half of them. [`Pool`] keeps copies made in the
//! upscale's own list (`VICTORY_FG_INPUTS_KEPT=1`, or as an A/B switch; off
//! by default: what the generator reads is tested, what the picture gains
//! is not measured). [`Watch`] counts, with the switch on or off, the
//! presents whose textures were named again, or bound for writing, before
//! them (bound is not written: what the picture gains is for an A/B run).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATE_COPY_DEST,
    D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12Device, ID3D12Resource,
};

use super::HOST_NON_PIXEL_SHADER_RESOURCE;
use crate::host::HostList;
use crate::resource::HostTexture;

const COPY_DEST: u32 = 0x400;
const COPY_SOURCE: u32 = 0x800;

/// Whether depth and motion are kept at the upscale.
pub(super) fn kept() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_FG_INPUTS_KEPT") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FG_INPUTS_KEPT").is_some_and(|v| v == "1"))
}

/// A depth and a motion texture of ours.
pub(super) type Pair = [Arc<HostTexture>; 2];

/// The pairs at most (about 20 MB each): the upscales recorded and not
/// presented, and those whose lists are still on the card.
const MOST: usize = 8;

/// The pairs. One is free when nothing but the pool holds it: the inputs,
/// the list that copies into it and the present's list hold it, a list until
/// it is reset (which is after its last submission has run; those of presents
/// that are not used again: [`empty_idle`]).
pub(super) struct Pool {
    pairs: Vec<Pair>,
    /// What no texture could be made of: not tried again.
    refused: Option<[D3D12_RESOURCE_DESC; 2]>,
}

pub(super) static POOL: Mutex<Pool> = Mutex::new(Pool::new());

impl Pool {
    pub(super) const fn new() -> Self {
        Self { pairs: Vec::new(), refused: None }
    }

    /// Copies of `depth` and `motion` as the commands recorded so far in
    /// `list` (open) leave them, made in `list`. `None`, with nothing
    /// recorded, without a pair to copy into.
    pub(super) fn keep(&mut self, device: &ID3D12Device, list: &HostList, depth: &Arc<HostTexture>, motion: &Arc<HostTexture>) -> Option<Pair> {
        let sources = [depth, motion];
        let wanted = sources.map(|s| like(&s.texture));
        // Those of another size or format go (what holds one still keeps it).
        self.pairs.retain(|pair| pair.iter().zip(&wanted).all(|(t, w)| like(&t.texture) == *w));
        let free = self.pairs.iter_mut().position(|pair| pair.iter_mut().all(|t| Arc::get_mut(t).is_some()));
        let pair = match free {
            Some(i) => self.pairs[i].clone(),
            None if self.pairs.len() >= MOST => return None,
            None if self.refused == Some(wanted) => return None,
            None => {
                let Some(pair) = make(device, &wanted[0]).zip(make(device, &wanted[1])) else {
                    self.refused = Some(wanted);
                    return None;
                };
                let pair = [pair.0, pair.1];
                self.pairs.push(pair.clone());
                pair
            }
        };
        let [before, after] = moves(list, sources, &pair);
        // SAFETY: an open list and textures its states hold, of the same
        // description, in the copy states between the barriers.
        unsafe {
            if !before.is_empty() {
                list.list.ResourceBarrier(&before);
            }
            for (source, ours) in sources.into_iter().zip(&pair) {
                list.list.CopyResource(&ours.texture, &source.texture);
            }
            if !after.is_empty() {
                list.list.ResourceBarrier(&after);
            }
        }
        Some(pair)
    }
}

/// The barriers before and after the copies: the sources go back to where
/// the list had them, ours are left readable.
fn moves(list: &HostList, sources: [&Arc<HostTexture>; 2], pair: &Pair) -> [Vec<D3D12_RESOURCE_BARRIER>; 2] {
    let was = sources.map(|s| list.states_of(s).map(|(_, last)| last));
    let [mut before, mut after] = [Vec::new(), Vec::new()];
    for (source, ours) in sources.into_iter().zip(pair) {
        before.extend(list.move_texture(source, COPY_SOURCE));
        before.extend(list.move_texture(ours, COPY_DEST));
    }
    for ((source, ours), was) in sources.into_iter().zip(pair).zip(was) {
        after.extend(was.and_then(|was| list.move_texture(source, was)));
        after.extend(list.move_texture(ours, HOST_NON_PIXEL_SHADER_RESOURCE));
    }
    [before, after]
}

/// The present lists whose last flight has finished (all up to `finished`
/// have) and that are not the one in use, `used`: emptied, so that those a
/// stall left over do not hold pairs. A flight of 0: emptied already.
pub(crate) fn empty_idle(lists: &mut [(HostList, u64)], used: Option<usize>, finished: u64) {
    if !kept() {
        return;
    }
    empty(lists, used, finished);
}

fn empty(lists: &mut [(HostList, u64)], used: Option<usize>, finished: u64) {
    for (i, (list, flown)) in lists.iter_mut().enumerate() {
        if Some(i) != used && *flown != 0 && *flown <= finished {
            list.reset();
            list.close();
            *flown = 0;
        }
    }
}

/// The description a copy of `texture` is made with: the same size, format,
/// levels and flags, with memory of its own.
fn like(texture: &ID3D12Resource) -> D3D12_RESOURCE_DESC {
    // SAFETY: a live texture.
    let desc = unsafe { texture.GetDesc() };
    D3D12_RESOURCE_DESC { Alignment: 0, Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN, ..desc }
}

fn make(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC) -> Option<Arc<HostTexture>> {
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a card texture.
    let made = unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            crate::host::not_resident(),
            desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut texture,
        )
    }
    .and_then(|()| texture.as_ref().map_or(Ok(()), |t| crate::host::resident(device, t)));
    if let Err(e) = made {
        tracing::warn!(error = %e, ?desc, "FidelityFX frame generation: no texture to keep an upscale's inputs in");
        return None;
    }
    let texture = texture?;
    crate::host::name(&texture, || "frame generation's kept input".to_owned());
    Some(Arc::new(HostTexture::new(texture, COPY_DEST)))
}

/// States a list can write a texture in: render target, unordered access,
/// depth, copy and resolve destination. In them it may also write nothing
/// (depth that is only tested has this state unless bound read-only).
const WRITES: u32 = 0x4 | 0x8 | 0x10 | 0x400 | 0x1000;

/// Whether the last submitted upscale's own depth and motion were named by
/// lists submitted after it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Later {
    named: bool,
    bound: bool,
}

impl Later {
    /// A list that has the two in these states at its start and its end.
    /// (States in between are not kept, and a state is not a write: `bound`
    /// is neither the least nor the most that were written.)
    fn list(&mut self, uses: [Option<(u32, u32)>; 2]) {
        for (first, last) in uses.into_iter().flatten() {
            self.named = true;
            self.bound |= (first | last) & WRITES != 0;
        }
    }
}

struct Watch {
    sources: Pair,
    later: Later,
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
/// Whether there is one (asked for every list).
static WATCHING: AtomicBool = AtomicBool::new(false);

/// Presents whose upscale's textures a later list named, or had in a state
/// it can write them in; upscales
/// whose inputs were kept, or could not be.
pub(super) static NAMED: AtomicU64 = AtomicU64::new(0);
pub(super) static BOUND: AtomicU64 = AtomicU64::new(0);
pub(super) static KEPT: AtomicU64 = AtomicU64::new(0);
pub(super) static NOT_KEPT: AtomicU64 = AtomicU64::new(0);

/// An upscale that read `sources` was submitted.
pub(super) fn watch(sources: Pair) {
    *WATCH.lock().unwrap_or_else(|e| e.into_inner()) = Some(Watch { sources, later: Later::default() });
    WATCHING.store(true, Ordering::Release);
}

/// `list` is being submitted, before its steps run.
pub(crate) fn submitting(list: &HostList) {
    if !WATCHING.load(Ordering::Acquire) {
        return;
    }
    if let Some(w) = WATCH.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let uses = [list.states_of(&w.sources[0]), list.states_of(&w.sources[1])];
        w.later.list(uses);
    }
}

/// The present that takes the upscale.
pub(super) fn presenting() {
    WATCHING.store(false, Ordering::Release);
    if let Some(w) = WATCH.lock().unwrap_or_else(|e| e.into_inner()).take() {
        NAMED.fetch_add(u64::from(w.later.named), Ordering::Relaxed);
        BOUND.fetch_add(u64::from(w.later.bound), Ordering::Relaxed);
    }
}

/// Milliseconds over a report: the least, their sum, the most, how many.
pub(super) struct Span(f32, f32, f32, u32);

impl Span {
    pub(super) const fn new() -> Self {
        Self(f32::MAX, 0.0, 0.0, 0)
    }

    pub(super) fn add(&mut self, ms: f32) {
        *self = Self(self.0.min(ms), self.1 + ms, self.2.max(ms), self.3 + 1);
    }

    /// Least, mean, most; begins again.
    pub(super) fn take(&mut self) -> [f32; 3] {
        let Self(least, sum, most, n) = std::mem::replace(self, Self::new());
        if n == 0 { [0.0; 3] } else { [least, sum / n as f32, most] }
    }
}

#[cfg(all(test, feature = "diagnostics"))]
mod tests;
