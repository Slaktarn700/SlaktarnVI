use super::super::{Inputs, record_as, take_inputs};
use super::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

const SIZE: [u32; 2] = [96, 40];
/// The upscale's formats: depth with stencil (two planes), two half floats.
const DEPTH: DXGI_FORMAT = DXGI_FORMAT_R32G8X24_TYPELESS;
const MOTION: DXGI_FORMAT = DXGI_FORMAT_R16G16_FLOAT;

fn texture(device: &ID3D12Device, format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> Arc<HostTexture> {
    texture_of(device, SIZE, format, flags)
}

fn texture_of(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> Arc<HostTexture> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: flags,
        ..Default::default()
    };
    make(device, &desc).unwrap()
}

fn title(device: &ID3D12Device) -> Pair {
    [
        texture(device, DEPTH, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL),
        texture(device, MOTION, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET),
    ]
}

fn to(list: &HostList, texture: &Arc<HostTexture>, state: u32) {
    if let Some(barrier) = list.move_texture(texture, state) {
        // SAFETY: an open list and a texture its states hold.
        unsafe { list.list.ResourceBarrier(&[barrier]) };
    }
}

/// Puts `value` in every texel of the pair (the stencil: its low byte), and
/// leaves both readable.
fn put(list: &HostList, pair: &Pair, value: u32) {
    let host = crate::host::host().unwrap();
    for (texture, sub) in [(&pair[0], 0), (&pair[0], 1), (&pair[1], 0)] {
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut total = 0;
        // SAFETY: a live texture; outputs for one subresource.
        unsafe { host.device.GetCopyableFootprints(&texture.texture.GetDesc(), sub, 1, 0, Some(&mut footprint), None, None, Some(&mut total)) };
        let (buffer, data) = host.upload_buffer(total).unwrap();
        // The stencil has a byte a texel, the others four.
        let bytes: Vec<u8> = (0..total as usize).map(|i| if sub == 1 { value as u8 } else { value.to_le_bytes()[i % 4] }).collect();
        // SAFETY: `total` mapped bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()) };
        to(list, texture, COPY_DEST);
        // SAFETY: locations naming live resources (borrowed pointers), an
        // open list that keeps the buffer.
        unsafe {
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            let into = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&texture.texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: sub },
            };
            list.list.CopyTextureRegion(&into, 0, 0, 0, &from, None);
        }
        list.keep(&buffer);
    }
    pair.iter().for_each(|t| to(list, t, HOST_NON_PIXEL_SHADER_RESOURCE));
}

type Read = Vec<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u32)>;

/// As the present reads them (`read` there), and into read-back buffers.
fn fetch(list: &HostList, pair: [&Arc<HostTexture>; 2]) -> Read {
    let mut barriers = Vec::new();
    for t in pair {
        let _ = super::super::read(list, t, [0; 8], &mut barriers);
    }
    if !barriers.is_empty() {
        // SAFETY: an open list and textures its states hold.
        unsafe { list.list.ResourceBarrier(&barriers) };
    }
    let host = crate::host::host().unwrap();
    pair.iter().for_each(|t| to(list, t, COPY_SOURCE));
    [(pair[0], 0), (pair[0], 1), (pair[1], 0)]
        .into_iter()
        .map(|(t, sub)| {
            let (buffer, footprint) = crate::capture::read_back_of(&host.device, &list.list, &t.texture, sub).unwrap();
            list.keep(&buffer);
            (buffer, footprint, sub)
        })
        .collect()
}

/// The one value in each of them.
fn values(read: &Read) -> Vec<u32> {
    read.iter()
        .map(|(buffer, footprint, sub)| {
            let f = footprint.Footprint;
            let texel = if *sub == 1 { 1 } else { 4 };
            let mut data = std::ptr::null_mut();
            let mut texels = Vec::new();
            // SAFETY: a finished read-back buffer that holds the footprint.
            unsafe {
                buffer.Map(0, None, Some(&mut data)).unwrap();
                for y in 0..f.Height {
                    for x in 0..f.Width {
                        let at = data.cast::<u8>().add((y * f.RowPitch + x * texel) as usize);
                        texels.push(if texel == 1 { u32::from(*at) } else { at.cast::<u32>().read_unaligned() });
                    }
                }
                buffer.Unmap(0, None);
            }
            assert_eq!(texels.len(), (SIZE[0] * SIZE[1]) as usize);
            assert!(texels.iter().all(|t| *t == texels[0]), "a texel of its own");
            texels[0]
        })
        .collect()
}

// Depth 0.5 and 0.25 as floats, which motion takes as half floats.
const A: u32 = 0x3f00_0011;
const B: u32 = 0x3e80_0022;
const ALL_A: [u32; 3] = [A, 0x11, A];
const ALL_B: [u32; 3] = [B, 0x22, B];

fn inputs(pair: &Pair) -> Inputs {
    Inputs { depth: pair[0].clone(), motion: pair[1].clone(), frame: Default::default(), pose: None }
}

/// The next frame's lists, submitted before the present, write the textures
/// the upscale read: kept, the present reads the upscale's; as they are, it
/// reads the next frame's (the counters see those lists either way).
#[test]
fn the_present_reads_the_upscales_depth_and_motion() {
    let Some(host) = crate::host::host() else { return };
    let _alone = super::super::tests::alone();
    for (keep, expected) in [(true, ALL_A), (false, ALL_B)] {
        let title = title(&host.device);
        let [upscale, next, present] = [(); 3].map(|()| host.new_list().unwrap());
        put(&upscale, &title, A);
        record_as(&upscale, inputs(&title), keep);
        for t in &title {
            assert_eq!(upscale.states_of(t).unwrap().1, HOST_NON_PIXEL_SHADER_RESOURCE, "left as the upscale had it");
        }
        put(&next, &title, B);
        upscale.close();
        next.close();
        let before = [&NAMED, &BOUND].map(|c| c.load(Ordering::Relaxed));
        host.execute(&[&upscale, &next]);
        let taken = take_inputs().expect("the list ran");
        assert_eq!([&NAMED, &BOUND].map(|c| c.load(Ordering::Relaxed)), before.map(|n| n + 1));
        let read = fetch(&present, [&taken.depth, &taken.motion]);
        present.close();
        host.execute(&[&present]);
        assert_eq!(values(&read), expected, "kept: {keep}");
        // Nothing between it and its present: not counted.
        let before = [&NAMED, &BOUND].map(|c| c.load(Ordering::Relaxed));
        host.execute(&[&upscale]);
        take_inputs().expect("the list ran again");
        assert_eq!([&NAMED, &BOUND].map(|c| c.load(Ordering::Relaxed)), before);
        [&upscale, &next, &present].iter().for_each(|l| l.reset());
    }
}

/// The states the barriers around the copies name, for sources as a list may
/// have them (no debug layer runs here: they are looked at, not validated).
#[test]
fn the_sources_go_back_to_where_they_were() {
    let Some(host) = crate::host::host() else { return };
    let named = |barriers: &[D3D12_RESOURCE_BARRIER], of: &Arc<HostTexture>| -> Vec<(u32, u32)> {
        barriers
            .iter()
            // SAFETY: `move_texture` makes transitions of live textures.
            .map(|b| unsafe { &*b.Anonymous.Transition })
            .filter(|t| t.pResource.as_ref().is_some_and(|r| r.as_raw() == of.texture.as_raw()))
            .map(|t| (t.StateBefore.0 as u32, t.StateAfter.0 as u32))
            .collect()
    };
    // Depth read by a pass and shaders, depth bound for writing; a target.
    for (depth, motion) in [(0x20 | 0x40 | 0x80, 0x4), (0x10, 0x40), (0x40, 0xc0)] {
        let title = title(&host.device);
        let mut pool = Pool::new();
        let [first, list] = [(); 2].map(|()| host.new_list().unwrap());
        let pair = pool.keep(&host.device, &first, &title[0], &title[1]).unwrap();
        first.close();
        to(&list, &title[0], depth);
        to(&list, &title[1], motion);
        let [before, after] = moves(&list, [&title[0], &title[1]], &pair);
        assert_eq!((named(&before, &title[0]), named(&after, &title[0])), (vec![(depth, COPY_SOURCE)], vec![(COPY_SOURCE, depth)]));
        assert_eq!((named(&before, &title[1]), named(&after, &title[1])), (vec![(motion, COPY_SOURCE)], vec![(COPY_SOURCE, motion)]));
        for ours in &pair {
            // The list's first use: its prelude brings it to the copy.
            assert_eq!((named(&before, ours), named(&after, ours)), (vec![], vec![(COPY_DEST, HOST_NON_PIXEL_SHADER_RESOURCE)]));
            assert_eq!(list.states_of(ours), Some((COPY_DEST, HOST_NON_PIXEL_SHADER_RESOURCE)));
        }
        assert_eq!([before.len(), after.len()], [2, 4]);
        list.close();
    }
}

/// Present lists left over by a stall hold pairs until they are emptied,
/// when their last flight has finished.
#[test]
fn idle_present_lists_let_their_pairs_go() {
    let Some(host) = crate::host::host() else { return };
    let title = title(&host.device);
    let mut pool = Pool::new();
    let recording = host.new_list().unwrap();
    let mut lists: Vec<(HostList, u64)> = (0..MOST as u64)
        .map(|n| {
            let [depth, motion] = pool.keep(&host.device, &recording, &title[0], &title[1]).unwrap();
            let list = host.new_list().unwrap();
            let _ = fetch(&list, [&depth, &motion]);
            list.close();
            (list, n + 1)
        })
        .collect();
    recording.close();
    recording.reset();
    let free = |pool: &mut Pool| pool.pairs.iter_mut().map(|p| p.iter_mut().all(|t| Arc::get_mut(t).is_some())).collect::<Vec<_>>();
    assert!(pool.keep(&host.device, &recording, &title[0], &title[1]).is_none(), "all are held");
    // Flights 1 to 6 have finished; the second list is in use.
    empty(&mut lists, Some(1), 6);
    assert_eq!(free(&mut pool), [true, false, true, true, true, true, false, false]);
    assert_eq!(lists.iter().map(|l| l.1).collect::<Vec<_>>(), [0, 2, 0, 0, 0, 0, 7, 8]);
    empty(&mut lists, None, 8);
    assert_eq!(free(&mut pool), [true; MOST]);
    assert!(pool.keep(&host.device, &recording, &title[0], &title[1]).is_some());
    recording.close();
}

/// A texture that cannot be made is asked for once.
#[test]
fn a_refused_texture_is_not_asked_for_again() {
    let Some(host) = crate::host::host() else { return };
    let title = title(&host.device);
    let list = host.new_list().unwrap();
    let mut pool = Pool::new();
    pool.refused = Some([like(&title[0].texture), like(&title[1].texture)]);
    assert!(pool.keep(&host.device, &list, &title[0], &title[1]).is_none());
    // Of another size it is.
    let large = texture_of(&host.device, [128, 64], MOTION, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    assert!(pool.keep(&host.device, &list, &title[0], &large).is_some());
    list.close();
}

/// An upscale's pair is another's only when its inputs are let go and its
/// lists are reset; over the most there is none.
#[test]
fn a_pair_is_used_again_only_when_free() {
    let Some(host) = crate::host::host() else { return };
    let title = title(&host.device);
    let mut pool = Pool::new();
    let keep = |pool: &mut Pool, list: &HostList| pool.keep(&host.device, list, &title[0], &title[1]);
    let same = |a: &Pair, b: &Pair| Arc::ptr_eq(&a[0], &b[0]) && Arc::ptr_eq(&a[1], &b[1]);
    let [one, two, present] = [(); 3].map(|()| host.new_list().unwrap());
    put(&one, &title, A);
    let first = keep(&mut pool, &one).unwrap();
    put(&two, &title, B);
    let second = keep(&mut pool, &two).unwrap();
    assert!(!same(&first, &second));
    one.close();
    two.close();
    host.execute(&[&one, &two]);
    // The lists are reset, the inputs are not presented: still held.
    one.reset();
    two.reset();
    let third = keep(&mut pool, &one).unwrap();
    assert!(!same(&third, &first) && !same(&third, &second));
    let [a, b] = [fetch(&present, [&first[0], &first[1]]), fetch(&present, [&second[0], &second[1]])];
    present.close();
    host.execute(&[&present]);
    assert_eq!(values(&a), ALL_A);
    assert_eq!(values(&b), ALL_B);
    // Let go, and still named by the present's list.
    drop((third, second));
    let address = Arc::as_ptr(&first[0]);
    drop(first);
    assert!(keep(&mut pool, &two).is_some_and(|p| Arc::as_ptr(&p[0]) != address));
    present.reset();
    let again = keep(&mut pool, &two).unwrap();
    assert_eq!(Arc::as_ptr(&again[0]), address, "the first pair is free again");
    // The most, then none.
    let mut held = vec![again];
    while let Some(pair) = keep(&mut pool, &two) {
        held.push(pair);
        assert!(held.len() <= MOST);
    }
    assert_eq!(pool.pairs.len(), MOST);
    // A title texture of another size: the pool begins again with its own.
    let large = texture_of(&host.device, [128, 64], MOTION, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    let pair = pool.keep(&host.device, &two, &title[0], &large).unwrap();
    assert_eq!((pool.pairs.len(), like(&pair[1].texture) == like(&large.texture)), (1, true));
    two.close();
    one.close();
}

#[test]
fn a_later_list_counts_as_bound_for_writing_by_its_states() {
    const READ: u32 = HOST_NON_PIXEL_SHADER_RESOURCE;
    let after = |uses| {
        let mut later = Later::default();
        later.list(uses);
        (later.named, later.bound)
    };
    assert_eq!(after([None, None]), (false, false));
    assert_eq!(after([Some((READ, COPY_SOURCE)), None]), (true, false));
    // Found written (a target at the list's start), left written, the other.
    assert_eq!(after([Some((0x10, READ)), None]), (true, true));
    assert_eq!(after([None, Some((READ, 0x4))]), (true, true));
    assert_eq!(after([None, Some((0x8, 0x8))]), (true, true));
}

#[test]
fn a_span_says_least_mean_and_most_once() {
    let mut span = Span::new();
    [30.0, 100.0, 50.0].into_iter().for_each(|ms| span.add(ms));
    assert_eq!(span.take(), [30.0, 60.0, 100.0]);
    assert_eq!(span.take(), [0.0; 3]);
}
