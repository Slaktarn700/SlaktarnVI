//! Words of a view of placed memory that mean nothing: the filler of both
//! descriptions, the words of the view's union that its dimension does not
//! have, and what follows the address (the console's image format, memory
//! type and tuning words, an unordered view's counter), which nothing here
//! reads. The title builds the descriptions on its stack, so these words are
//! whatever lay there, and each garbage is a view shape of its own: 1.02 to
//! 1.08 million shapes after 6 minutes of play. Past the 2^22 that have
//! numbers every view is an entry of the table for good (`super::Views`).
//!
//! Off by default. What the host makes of a view does not change (counted:
//! [`Counts::differ`]), but a slot written again with the view it shows and
//! other garbage is then seen as not written: it is neither made nor looked at
//! again for that write alone (counted where that is decided, in
//! `HostHeap::mirror`: [`Counts::again`], [`Counts::remade`]). Not so a slot
//! that was written with another view meanwhile and went on showing the old
//! one: it is looked at and made again as without the switch
//! (`HostHeap::behind`).

use super::View;

/// `VICTORY_VIEW_FILLER`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    /// Not set, `1`: the words are kept.
    Keep,
    /// `0`: they are blanked before the view is named in its record.
    Blank,
    /// `check`: kept, and the counts say what blanking them would do.
    Check,
}

#[cfg(test)]
thread_local! {
    /// This thread's mode, for tests.
    pub(super) static MODE_IN_TEST: std::cell::Cell<Option<Mode>> = const { std::cell::Cell::new(None) };
}

pub(super) fn mode() -> Mode {
    #[cfg(test)]
    if let Some(mode) = MODE_IN_TEST.get() {
        return mode;
    }
    static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| mode_of(std::env::var("VICTORY_VIEW_FILLER").ok().as_deref()))
}

fn mode_of(value: Option<&str>) -> Mode {
    match value {
        Some("0") => Mode::Blank,
        Some("check") => Mode::Check,
        _ => Mode::Keep,
    }
}

/// Words `from..to`, a bit each.
const fn bits(from: u32, to: u32) -> u16 {
    ((1u32 << to) - (1u32 << from)) as u16
}

/// The words of a placed view's resource description that mean something, a
/// bit each: dimension, (filler), alignment (2), width (2), height, depth and
/// levels, format, samples (2), layout, flags, (filler).
const RESOURCE: u16 = bits(0, 1) | bits(2, 13);
/// The memory address in a placed view's description.
const ADDRESS: u16 = bits(10, 12);

/// The words of a placed view's description that mean something, a bit each:
/// format, dimension, then (a shader view) the component mapping and a filler
/// word before the union, which is at word 4 (an unordered view's: at 2), and
/// the address. A dimension not known here, and one the resource does not have
/// (a buffer's union is read whatever the dimension says), keep their words.
fn view_words(unordered: bool, resource: u32, dimension: u32) -> u16 {
    let fits = match dimension {
        1 => resource == 1,
        2 | 3 => resource == 2,
        4..=7 => resource == 3,
        8 => resource == 4,
        9 | 10 => resource == 3 && !unordered,
        _ => false,
    };
    let union = match (unordered, dimension) {
        _ if !fits => return bits(0, 12),
        // Buffer: first element (2), elements, stride, flags.
        (false, 1) => bits(4, 9),
        // Levels and the clamp; a 2D texture's plane besides.
        (false, 2 | 8 | 9) => bits(4, 7),
        (false, 4) => bits(4, 8),
        // Arrays: levels, first slice and slices, the clamp; a 2D one's plane
        // besides. Cube arrays: first face and cubes.
        (false, 3 | 10) => bits(4, 9),
        (false, 5) => bits(4, 10),
        // Multisampled: none, but word 4 is taken for the first level
        // (`HostHeap::note_buffer`). Arrays: first slice and slices.
        (false, 6) => bits(4, 5),
        (false, 7) => bits(4, 6),
        // Buffer: first element (2), elements, stride, counter offset (2),
        // flags.
        (true, 1) => bits(2, 9),
        // Level; arrays: first slice and slices; a 2D one's plane; 3D: first
        // slice and slices.
        (true, 2) => bits(2, 3),
        (true, 3 | 8) => bits(2, 5),
        (true, 4) => bits(2, 4),
        (true, 5) => bits(2, 6),
        _ => return bits(0, 12),
    };
    bits(0, if unordered { 2 } else { 3 }) | union | ADDRESS
}

fn keep<const N: usize>(words: &[u32; N], kept: u16) -> [u32; N] {
    std::array::from_fn(|k| if kept >> k & 1 != 0 { words[k] } else { 0 })
}

/// The placed view without the words that mean nothing.
pub(super) fn meaningful(unordered: bool, resource: &[u32; 14], desc: &[u32; 16]) -> ([u32; 14], [u32; 16]) {
    (keep(resource, RESOURCE), keep(desc, view_words(unordered, resource[0], desc[1])))
}

/// Whether the placed views `a` and `b` differ, but only in words that mean
/// nothing.
pub(super) fn only_filler(a: &View, b: &View) -> bool {
    matches!((a, b), (View::Placed(u, r, d), View::Placed(v, s, e))
        if u == v && (r, d) != (s, e) && meaningful(*u, r, d) == meaningful(*v, s, e))
}

/// `view` as its record names it.
pub(super) fn named(view: View, mode: Mode) -> View {
    let View::Placed(unordered, resource, desc) = &view else {
        return view;
    };
    if mode == Mode::Keep {
        return view;
    }
    let (r, d) = meaningful(*unordered, resource, desc);
    if r == *resource && d == *desc {
        return view;
    }
    let blank = View::Placed(*unordered, r, d);
    #[cfg(all(windows, any(test, feature = "diagnostics")))]
    counts::COUNTS.look(&view, &blank, mode);
    if mode == Mode::Check { view } else { blank }
}

/// The words of a placed view as the host takes them.
#[cfg(all(windows, any(test, feature = "diagnostics")))]
mod seen {
    use super::View;
    use crate::descriptor::host::{srv_desc, uav_desc};
    use windows::Win32::Graphics::Direct3D12::*;

    /// All the host takes of a placed view, read through the layouts its
    /// views are made from and not through the masks that blank words: the
    /// resource description, the address, the view by its dimension, and what
    /// is read of it whatever the dimension says. Two views alike here are one
    /// view on the card.
    #[derive(Debug, PartialEq)]
    pub(in crate::descriptor) struct Seen {
        unordered: bool,
        resource: [u64; 10],
        address: u64,
        format: i32,
        dimension: i32,
        mapping: u32,
        union: [u64; 6],
        /// The format before it is the host's (`half_format`).
        own_format: u32,
        /// `first_mip`, and the word `note_buffer` takes for the first level.
        first: [u32; 2],
        /// What ranges, extents, strides and twins of buffer views come from
        /// (with the format, the width and the address).
        buffer: Option<[u64; 5]>,
    }

    pub(in crate::descriptor) fn seen(view: &View) -> Option<Seen> {
        let View::Placed(unordered, resource, desc) = view else {
            return None;
        };
        // SAFETY: 56 bytes in the host's layout.
        let r = unsafe { std::ptr::from_ref(resource).cast::<D3D12_RESOURCE_DESC>().read_unaligned() };
        let words: [u32; 10] = std::array::from_fn(|k| desc[k]);
        let is_buffer = resource[0] == 1;
        let (format, dimension, mapping, union, buffer);
        // SAFETY: the union members the dimensions say, and a buffer's for
        // every view of a buffer, as `make` takes it.
        unsafe {
            if *unordered {
                let d = uav_desc(&words);
                let a = d.Anonymous;
                (format, dimension, mapping) = (d.Format.0, d.ViewDimension.0, 0);
                let b = a.Buffer;
                buffer = [b.FirstElement, b.NumElements.into(), b.StructureByteStride.into(), b.CounterOffsetInBytes, b.Flags.0 as u64];
                union = match d.ViewDimension {
                    D3D12_UAV_DIMENSION_TEXTURE1D => [a.Texture1D.MipSlice.into(), 0, 0, 0, 0, 0],
                    D3D12_UAV_DIMENSION_TEXTURE1DARRAY => {
                        let t = a.Texture1DArray;
                        [t.MipSlice, t.FirstArraySlice, t.ArraySize, 0, 0, 0].map(u64::from)
                    }
                    D3D12_UAV_DIMENSION_TEXTURE2D => {
                        let t = a.Texture2D;
                        [t.MipSlice, t.PlaneSlice, 0, 0, 0, 0].map(u64::from)
                    }
                    D3D12_UAV_DIMENSION_TEXTURE2DARRAY => {
                        let t = a.Texture2DArray;
                        [t.MipSlice, t.FirstArraySlice, t.ArraySize, t.PlaneSlice, 0, 0].map(u64::from)
                    }
                    D3D12_UAV_DIMENSION_TEXTURE3D => {
                        let t = a.Texture3D;
                        [t.MipSlice, t.FirstWSlice, t.WSize, 0, 0, 0].map(u64::from)
                    }
                    D3D12_UAV_DIMENSION_BUFFER => [0; 6],
                    _ => std::array::from_fn(|k| words.get(k + 2).copied().unwrap_or(0).into()),
                };
            } else {
                let d = srv_desc(&words);
                let a = d.Anonymous;
                (format, dimension, mapping) = (d.Format.0, d.ViewDimension.0, d.Shader4ComponentMapping);
                let b = a.Buffer;
                buffer = [b.FirstElement, b.NumElements.into(), b.StructureByteStride.into(), b.Flags.0 as u64, 0];
                let clamp = |c: f32| u64::from(c.to_bits());
                union = match d.ViewDimension {
                    D3D12_SRV_DIMENSION_TEXTURE1D => {
                        let t = a.Texture1D;
                        [t.MostDetailedMip.into(), t.MipLevels.into(), clamp(t.ResourceMinLODClamp), 0, 0, 0]
                    }
                    D3D12_SRV_DIMENSION_TEXTURE1DARRAY => {
                        let t = a.Texture1DArray;
                        [t.MostDetailedMip.into(), t.MipLevels.into(), t.FirstArraySlice.into(), t.ArraySize.into(), clamp(t.ResourceMinLODClamp), 0]
                    }
                    D3D12_SRV_DIMENSION_TEXTURE2D => {
                        let t = a.Texture2D;
                        [t.MostDetailedMip.into(), t.MipLevels.into(), t.PlaneSlice.into(), clamp(t.ResourceMinLODClamp), 0, 0]
                    }
                    D3D12_SRV_DIMENSION_TEXTURE2DARRAY => {
                        let t = a.Texture2DArray;
                        [
                            t.MostDetailedMip.into(),
                            t.MipLevels.into(),
                            t.FirstArraySlice.into(),
                            t.ArraySize.into(),
                            t.PlaneSlice.into(),
                            clamp(t.ResourceMinLODClamp),
                        ]
                    }
                    D3D12_SRV_DIMENSION_TEXTURE2DMS | D3D12_SRV_DIMENSION_BUFFER => [0; 6],
                    D3D12_SRV_DIMENSION_TEXTURE2DMSARRAY => {
                        let t = a.Texture2DMSArray;
                        [t.FirstArraySlice, t.ArraySize, 0, 0, 0, 0].map(u64::from)
                    }
                    D3D12_SRV_DIMENSION_TEXTURE3D => {
                        let t = a.Texture3D;
                        [t.MostDetailedMip.into(), t.MipLevels.into(), clamp(t.ResourceMinLODClamp), 0, 0, 0]
                    }
                    D3D12_SRV_DIMENSION_TEXTURECUBE => {
                        let t = a.TextureCube;
                        [t.MostDetailedMip.into(), t.MipLevels.into(), clamp(t.ResourceMinLODClamp), 0, 0, 0]
                    }
                    D3D12_SRV_DIMENSION_TEXTURECUBEARRAY => {
                        let t = a.TextureCubeArray;
                        [
                            t.MostDetailedMip.into(),
                            t.MipLevels.into(),
                            t.First2DArrayFace.into(),
                            t.NumCubes.into(),
                            clamp(t.ResourceMinLODClamp),
                            0,
                        ]
                    }
                    _ => std::array::from_fn(|k| words[k + 4].into()),
                };
            }
        }
        Some(Seen {
            unordered: *unordered,
            resource: [
                r.Dimension.0 as u64,
                r.Alignment,
                r.Width,
                r.Height.into(),
                r.DepthOrArraySize.into(),
                r.MipLevels.into(),
                r.Format.0 as u64,
                u64::from(r.SampleDesc.Count) | u64::from(r.SampleDesc.Quality) << 32,
                r.Layout.0 as u64,
                r.Flags.0 as u64,
            ],
            address: u64::from(desc[10]) | u64::from(desc[11]) << 32,
            format,
            dimension,
            mapping,
            union,
            own_format: desc[0],
            first: [
                if *unordered { 0 } else { crate::resource::first_mip(desc) },
                if *unordered || is_buffer { 0 } else { desc[4] },
            ],
            buffer: (is_buffer || dimension == 1).then_some(buffer),
        })
    }
}

#[cfg(all(windows, any(test, feature = "diagnostics")))]
pub(super) mod counts {
    use super::{Mode, View};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    /// Placed views written whose words that mean nothing were not 0: how
    /// many, how many of them were compared, the ones the host would have made
    /// another view of (must be 0); and (`check`) what blanking the words would
    /// leave out: writes of a slot with the view it shows but for them, and
    /// makings of such a slot for a draw or a pass. (A slot's write is seen
    /// here or, copied in as bytes, only by the draw.)
    pub(in crate::descriptor) struct Counts {
        pub had: AtomicU64,
        pub compared: AtomicU64,
        pub differ: AtomicU64,
        pub again: AtomicU64,
        pub remade: AtomicU64,
    }

    impl Counts {
        pub(in crate::descriptor) const fn new() -> Self {
            Counts { had: AtomicU64::new(0), compared: AtomicU64::new(0), differ: AtomicU64::new(0), again: AtomicU64::new(0), remade: AtomicU64::new(0) }
        }

        /// `view` has garbage, `blank` is it without. Compared always when
        /// checking, else one in 16 of them.
        pub(in crate::descriptor) fn look(&self, view: &View, blank: &View, mode: Mode) {
            let n = self.had.fetch_add(1, Relaxed);
            if mode == Mode::Blank && !n.is_multiple_of(16) {
                return;
            }
            self.compared.fetch_add(1, Relaxed);
            if super::seen::seen(view) != super::seen::seen(blank) {
                let n = self.differ.fetch_add(1, Relaxed);
                if n < 16 {
                    tracing::warn!(?view, ?blank, "a placed view differs without the words that should mean nothing");
                }
            }
        }

        pub(in crate::descriptor) fn line(&self, mode: Mode) -> String {
            format!(
                "views of placed memory with words that mean nothing (VICTORY_VIEW_FILLER: 0 blanks them, check only looks; now {mode:?}): \
                 {} written, {} compared, {} of which the host would make another view (must be 0); counted with check, what 0 \
                 leaves out: {} writes of a slot with the view it shows but for these words, {} makings of such a slot for a draw or a pass",
                self.had.load(Relaxed),
                self.compared.load(Relaxed),
                self.differ.load(Relaxed),
                self.again.load(Relaxed),
                self.remade.load(Relaxed)
            )
        }
    }

    pub(in crate::descriptor) static COUNTS: Counts = Counts::new();
}

/// What `shapes` differ in: how many are of buffers and of textures, shader
/// and unordered views, how many there would be without the words that mean
/// nothing, and how many values each word takes.
#[cfg(any(test, all(windows, feature = "diagnostics")))]
fn differ_in(shapes: &[super::Shape]) -> String {
    use std::collections::HashSet;
    let mut kinds = [0usize; 4];
    for (unordered, resource, _) in shapes {
        kinds[usize::from(*unordered) * 2 + usize::from(resource[0] != 1)] += 1;
    }
    let values = |of: &dyn Fn(&super::Shape) -> u32| shapes.iter().map(of).collect::<HashSet<u32>>().len();
    let resource: Vec<usize> = (0..14).map(|k| values(&|s| s.1[k])).collect();
    let view: Vec<usize> = (0..14).map(|k| values(&|s| s.2[k])).collect();
    let blank: HashSet<_> = shapes
        .iter()
        .map(|(unordered, resource, rest)| {
            let mut desc = [0u32; 16];
            desc[..10].copy_from_slice(&rest[..10]);
            (*unordered, meaningful(*unordered, resource, &desc))
        })
        .collect();
    format!(
        "of {} looked at: shader views {} of buffers, {} of textures, unordered {} and {}; without the words that mean nothing {}; \
         values each word takes: resource {resource:?}, view (without the address) {view:?}",
        shapes.len(),
        kinds[0],
        kinds[1],
        kinds[2],
        kinds[3],
        blank.len()
    )
}

/// With the variable set, says the counts, and what the shapes differ in when
/// there are twice as many as when it last did (from 1,024 on). Not set:
/// nothing.
#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn say() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static NEXT: AtomicUsize = AtomicUsize::new(1024);
    let mode = mode();
    if mode == Mode::Keep {
        return;
    }
    tracing::info!("memory, {}", counts::COUNTS.line(mode));
    let n = super::views_read().shapes.len();
    if n < NEXT.load(Relaxed) {
        return;
    }
    NEXT.store(n * 2, Relaxed);
    // On a thread of its own: up to a million values are put in sets.
    let count = move || {
        tracing::info!("memory, shapes of placed views: {n} (VICTORY_VIEW_FILLER {mode:?}); {}", differ_in(&sample(n)));
    };
    if let Err(e) = std::thread::Builder::new().name("view shapes".into()).spawn(count) {
        tracing::warn!(error = %e, "view shapes not counted");
    }
}

/// About 16,384 to 32,768 of the first `n` shapes (all, if fewer), evenly
/// spread; some at a time, as threads that name new views wait for the table.
#[cfg(any(test, all(windows, feature = "diagnostics")))]
fn sample(n: usize) -> Vec<super::Shape> {
    let of: Vec<usize> = (0..n).rev().step_by((n / 16_384).max(1)).collect();
    let mut shapes = Vec::with_capacity(of.len());
    for some in of.chunks(512) {
        let views = super::views_read();
        shapes.extend(some.iter().filter_map(|&k| views.shapes.get(k).copied()));
    }
    shapes
}

#[cfg(test)]
mod tests;
