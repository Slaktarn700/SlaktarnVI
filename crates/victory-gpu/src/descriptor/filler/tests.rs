use super::*;

/// The resource dimension that has views of `dimension`.
#[cfg(windows)]
fn of_dimension(dimension: u32) -> u32 {
    match dimension {
        1 => 1,
        2 | 3 => 2,
        8 => 4,
        _ => 3,
    }
}

/// Every view dimension: shader views, then unordered ones.
#[cfg(windows)]
const DIMENSIONS: [(bool, u32); 16] = [
    (false, 1),
    (false, 2),
    (false, 3),
    (false, 4),
    (false, 5),
    (false, 6),
    (false, 7),
    (false, 8),
    (false, 9),
    (false, 10),
    (true, 1),
    (true, 2),
    (true, 3),
    (true, 4),
    (true, 5),
    (true, 8),
];

/// What the variable says: only `0` blanks, only `check` looks.
#[test]
fn only_0_blanks() {
    assert_eq!(mode_of(None), Mode::Keep);
    assert_eq!(mode_of(Some("1")), Mode::Keep);
    assert_eq!(mode_of(Some("")), Mode::Keep);
    assert_eq!(mode_of(Some("0")), Mode::Blank);
    assert_eq!(mode_of(Some("check")), Mode::Check);
}

/// The word positions are the host's layouts'.
#[cfg(windows)]
#[test]
fn words_are_where_the_layouts_say() {
    use std::mem::offset_of;
    use windows::Win32::Graphics::Direct3D12::*;
    assert_eq!(offset_of!(D3D12_SHADER_RESOURCE_VIEW_DESC, Anonymous), 16);
    assert_eq!(offset_of!(D3D12_UNORDERED_ACCESS_VIEW_DESC, Anonymous), 8);
    assert_eq!(size_of::<D3D12_SHADER_RESOURCE_VIEW_DESC>(), 40);
    assert_eq!(size_of::<D3D12_UNORDERED_ACCESS_VIEW_DESC>(), 40);
    assert_eq!(offset_of!(D3D12_RESOURCE_DESC, Alignment), 8);
    assert_eq!((offset_of!(D3D12_RESOURCE_DESC, Flags), size_of::<D3D12_RESOURCE_DESC>()), (48, 56));
    // The words each union member has are the ones kept, for every dimension
    // (buffers: to the end of their flags; a multisampled view has none).
    let shader = [
        (1, 20),
        (2, size_of::<D3D12_TEX1D_SRV>()),
        (3, size_of::<D3D12_TEX1D_ARRAY_SRV>()),
        (4, size_of::<D3D12_TEX2D_SRV>()),
        (5, size_of::<D3D12_TEX2D_ARRAY_SRV>()),
        (6, size_of::<D3D12_TEX2DMS_SRV>()),
        (7, size_of::<D3D12_TEX2DMS_ARRAY_SRV>()),
        (8, size_of::<D3D12_TEX3D_SRV>()),
        (9, size_of::<D3D12_TEXCUBE_SRV>()),
        (10, size_of::<D3D12_TEXCUBE_ARRAY_SRV>()),
    ];
    assert_eq!(offset_of!(D3D12_BUFFER_SRV, Flags), 16);
    for (dimension, bytes) in shader {
        let words = bits(0, 3) | bits(4, 4 + bytes as u32 / 4) | ADDRESS;
        assert_eq!(view_words(false, of_dimension(dimension), dimension), words, "shader view, dimension {dimension}");
    }
    let unordered = [
        (1, 28),
        (2, size_of::<D3D12_TEX1D_UAV>()),
        (3, size_of::<D3D12_TEX1D_ARRAY_UAV>()),
        (4, size_of::<D3D12_TEX2D_UAV>()),
        (5, size_of::<D3D12_TEX2D_ARRAY_UAV>()),
        (8, size_of::<D3D12_TEX3D_UAV>()),
    ];
    assert_eq!(offset_of!(D3D12_BUFFER_UAV, Flags), 24);
    for (dimension, bytes) in unordered {
        let words = bits(0, 2) | bits(2, 2 + bytes as u32 / 4) | ADDRESS;
        assert_eq!(view_words(true, of_dimension(dimension), dimension), words, "unordered view, dimension {dimension}");
    }
    // Not known, or not a dimension of that resource: all words but those
    // after the address.
    for resource in 0..6 {
        for dimension in [0, 11, 12, 0x7a70_0001] {
            assert_eq!(view_words(false, resource, dimension), bits(0, 12));
            assert_eq!(view_words(true, resource, dimension), bits(0, 12));
        }
    }
    for dimension in 2..=10 {
        assert_eq!(view_words(false, 1, dimension), bits(0, 12), "a buffer's union is read whatever the dimension says");
    }
    for (unordered, resource, dimension) in [(false, 3, 1), (false, 3, 8), (false, 2, 4), (true, 3, 9), (true, 3, 6), (true, 4, 5)] {
        assert_eq!(view_words(unordered, resource, dimension), bits(0, 12));
    }
}

#[cfg(windows)]
fn view_of(unordered: bool, dimension: u32, resource: u32, word: impl Fn(usize) -> u32) -> View {
    let mut r: [u32; 14] = std::array::from_fn(&word);
    let mut d: [u32; 16] = std::array::from_fn(|k| word(16 + k));
    r[0] = resource;
    (d[0], d[1]) = (41, dimension);
    View::Placed(unordered, r, d)
}

/// A simple run of numbers (xorshift).
#[cfg(windows)]
fn garbage(seed: u64) -> impl FnMut() -> u32 {
    let mut x = seed | 1;
    move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 16) as u32
    }
}

/// Blanking changes nothing the host takes, for every dimension on every
/// resource, with garbage in every word.
#[cfg(windows)]
#[test]
fn nothing_the_host_takes_is_blanked() {
    let mut next = garbage(0x1234_5678_9abc);
    let (mut looked, mut blanked) = (0, 0);
    for _ in 0..200 {
        for unordered in [false, true] {
            for dimension in 0..13 {
                for resource in 0..6 {
                    let words: [u32; 32] = std::array::from_fn(|_| next());
                    let view = view_of(unordered, dimension, resource, |k| words[k]);
                    let blank = named(view.clone(), Mode::Blank);
                    looked += 1;
                    blanked += u32::from(blank != view);
                    assert_eq!(seen::seen(&view), seen::seen(&blank), "{view:?}");
                    // Blanked once is blanked for good, and the rest is as it was.
                    assert_eq!(named(blank.clone(), Mode::Blank), blank);
                    assert_eq!(named(view.clone(), Mode::Check), view);
                    assert_eq!(named(view.clone(), Mode::Keep), view);
                }
            }
        }
    }
    assert_eq!(looked, blanked, "garbage is blanked in every one");
}

/// The bug planted: any one word that is kept, blanked too, is found by what
/// the count goes by.
#[cfg(windows)]
#[test]
fn a_word_blanked_by_mistake_is_found() {
    let mut planted = 0;
    let counts = counts::Counts::new();
    for (unordered, dimension) in DIMENSIONS {
        let resource = of_dimension(dimension);
        let view = view_of(unordered, dimension, resource, |k| 0x3f80_0001 + k as u32);
        let good = named(view.clone(), Mode::Blank);
        let View::Placed(_, r, d) = &good else { unreachable!() };
        let kept = view_words(unordered, resource, dimension);
        for k in 0..16 {
            if kept >> k & 1 == 0 {
                continue;
            }
            let mut d = *d;
            // (Format and dimension are never 0 in a title's view.)
            d[k] = if k < 2 { d[k] ^ 3 } else { 0 };
            let bad = View::Placed(unordered, *r, d);
            assert_ne!(seen::seen(&view), seen::seen(&bad), "unordered {unordered}, dimension {dimension}, word {k}");
            counts.look(&view, &bad, Mode::Check);
            planted += 1;
        }
        for k in (0..14).filter(|&k| RESOURCE >> k & 1 != 0) {
            let mut r = *r;
            r[k] = 0;
            let bad = View::Placed(unordered, r, *d);
            assert_ne!(seen::seen(&view), seen::seen(&bad), "resource word {k}");
            counts.look(&view, &bad, Mode::Check);
            planted += 1;
        }
        counts.look(&view, &good, Mode::Check);
    }
    use std::sync::atomic::Ordering::Relaxed;
    assert_eq!(counts.differ.load(Relaxed), planted, "every planted one is counted, no other");
    assert_eq!(counts.compared.load(Relaxed), planted + 16);
    // Another planted one: a buffer's view whose dimension says 2D, blanked as
    // a 2D one (its flags and its stride's neighbours go).
    let view = view_of(false, 4, 1, |k| 0x100 + k as u32);
    let View::Placed(_, r, d) = &view else { unreachable!() };
    let bad = View::Placed(false, *r, keep(d, view_words(false, 3, 4)));
    assert_ne!(seen::seen(&view), seen::seen(&bad));
}

/// In a run that blanks, one in 16 is compared. Views that differ only in
/// words that mean nothing are told from others.
#[cfg(windows)]
#[test]
fn the_counts_count() {
    use std::sync::atomic::Ordering::Relaxed;
    let view = |g: u32, level: u32| {
        View::Placed(false, [3, g, 0, 0, 64, 0, 64, 0x1_0001, 98, 1, 0, 0x105, 0, g], [98, 4, 0x1688, g, level, 5, 0, 0, g, g, 0x1000, 13, g, g, g, g])
    };
    let counts = counts::Counts::new();
    for g in 1..=32 {
        counts.look(&view(g, 0), &view(0, 0), Mode::Blank);
    }
    assert_eq!((counts.had.load(Relaxed), counts.compared.load(Relaxed), counts.differ.load(Relaxed)), (32, 2, 0));
    assert!(!only_filler(&view(1, 0), &view(1, 0)), "the same");
    assert!(!only_filler(&view(1, 0), &view(2, 1)), "another level");
    assert!(!only_filler(&View::Constant(1, 2), &view(2, 1)));
    let View::Placed(_, r, d) = view(2, 0) else { unreachable!() };
    assert!(!only_filler(&view(1, 0), &View::Placed(true, r, d)), "unordered");
    assert!(only_filler(&view(1, 0), &view(2, 0)));
    assert!(counts.line(Mode::Check).contains("32 written, 2 compared, 0 of which"));
}

/// Descriptions with other garbage each time are one shape; kept, they are as
/// many as garbage (the leak, and that the switch is what stops it).
#[test]
fn garbage_makes_no_shapes() {
    // (`VICTORY_VIEW_INLINE=0`: each view is an entry of the table, the shapes
    // are not used; one name for one view all the same.)
    let inline = super::super::inline();
    // Widths no other test uses.
    let of = |width: u32, g: u32, level: u32| {
        View::Placed(
            false,
            [3, g, 0, 0, width, 0, 64, 0x1_0001, 98, 1, 0, 0x105, 0, g],
            [98, 4, 0x1688, g, level, 5, 0, 0, g, g, 0x1000, 13, g, g, g, g],
        )
    };
    let unordered = |width: u32, g: u32| {
        View::Placed(
            true,
            [3, g, 0, 0, width, 0, 64, 0x1_0001, 28, 1, 0, 0x105, 4, g],
            [28, 4, 1, 0, g, g, g, g, g, g, 0x1000, 13, g, g, g, g],
        )
    };
    let shapes = |width: u32| super::super::views_read().shapes.iter().filter(|s| s.1[4] == width).count();
    let mut words = None;
    for g in 1..2_000 {
        let w = super::super::words_as(of(7877, g, 0), Mode::Blank);
        assert_eq!(*words.get_or_insert(w), w, "one name for one view");
        super::super::words_as(unordered(7877, g), Mode::Blank);
        super::super::words_as(of(7879, g, 0), Mode::Keep);
        super::super::words_as(of(7883, g, 0), Mode::Check);
    }
    if !inline {
        eprintln!("views are not named whole: their shapes are not looked at");
        return;
    }
    assert_eq!(shapes(7877), 2, "a shader view's shape, an unordered one's");
    assert_eq!((shapes(7879), shapes(7883)), (1_999, 1_999), "kept");
    let [i, generation] = super::super::words_as(of(7877, 9, 3), Mode::Blank);
    assert_eq!(shapes(7877), 3, "another level is another shape");
    assert_eq!(super::super::view_at(i, generation), Some(of(7877, 0, 3)));
    let summary = {
        let views = super::super::views_read();
        let mine: Vec<super::super::Shape> = views.shapes.iter().filter(|s| s.1[4] == 7879).copied().collect();
        differ_in(&mine)
    };
    assert!(summary.contains("without the words that mean nothing 1;"), "{summary}");
    assert!(summary.contains("resource [1, 1999, 1,"), "{summary}");
}

/// The way of the device's methods: a placed view created with other garbage
/// each time is one record with `0`, and comes back without it; kept (not set,
/// `check`), it comes back as written. Garbage is counted on the way.
#[cfg(windows)]
#[test]
fn created_views_are_named_by_the_mode() {
    use std::sync::atomic::Ordering::Relaxed;
    let slot = [0u64; 4];
    let at = slot.as_ptr() as u64;
    let of = |g: u32| {
        (
            [3, g, 0, 0, 7901, 0, 64, 0x1_0001, 28, 1, 0, 0x105, 0, g],
            [28, 4, 0x1688, g, 0, 5, 0, 0, g, g, 0x1000, 13, g, g, g, g],
            [28, 4, 1, 0, g, g, g, g, g, g, 0x1000, 13, g, g, g, g],
        )
    };
    for mode in [Mode::Blank, Mode::Check, Mode::Keep] {
        MODE_IN_TEST.set(Some(mode));
        for unordered in [false, true] {
            let create = |g: u32| {
                let (resource, shader, uav) = of(g);
                let desc = if unordered { uav } else { shader };
                if unordered {
                    super::super::create_placed_uav(std::ptr::null(), &resource, &desc, at);
                } else {
                    super::super::create_placed_srv(std::ptr::null(), &resource, &desc, at);
                }
                (super::super::record_at(at).unwrap(), super::super::view(at).unwrap(), View::Placed(unordered, resource, desc))
            };
            let had = counts::COUNTS.had.load(Relaxed);
            let (first, seen, _) = create(0x77);
            let (second, again, written) = create(0x78);
            match mode {
                Mode::Blank => {
                    assert_eq!((first, &seen), (second, &again));
                    assert_eq!(again, create(0).2);
                }
                _ => {
                    assert_ne!(first, second);
                    assert_eq!(again, written);
                }
            }
            if mode != Mode::Keep {
                assert!(counts::COUNTS.had.load(Relaxed) >= had + 2, "looked at");
            }
        }
    }
    MODE_IN_TEST.set(None);
}

/// The shapes looked at for the log: all of them, or an even part.
#[test]
fn a_sample_is_spread_over_all() {
    for g in 0..600 {
        super::super::words_as(View::Placed(false, [3, g, 0, 0, 7907, 0, 64, 0x1_0001, 98, 1, 0, 0, 0, 0], [0; 16]), Mode::Keep);
    }
    let n = super::super::views_read().shapes.len();
    let all = sample(n);
    assert_eq!(all.len(), n.div_ceil((n / 16_384).max(1)));
    if super::super::inline() && n < 32_768 {
        assert!(all.iter().filter(|s| s.1[4] == 7907).count() >= 600, "each of them");
    }
    // Shapes that are not there are left out.
    assert!(sample(0).is_empty());
}

/// On the card (and the software adapter, if there is one): the descriptor the
/// host makes of a view with garbage and of the same view blanked are the same
/// bytes in the heap shaders read, for every texture and buffer dimension;
/// a view of another level or place is not (so the bytes say something).
#[cfg(windows)]
#[test]
fn the_card_gets_the_same_descriptors() {
    use crate::descriptor::host::{srv_desc, uav_desc};
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    let mut ran = [0, 0];
    for software in [true, false] {
        let Some(gpu) = crate::indirect::tests::WarpHarness::on(software) else {
            eprintln!("no {} adapter: not run on it", if software { "software" } else { "hardware" });
            continue;
        };
        let device = &gpu.device;
        // SAFETY: plain creation.
        let (heap, start, step) = unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 8,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                })
                .unwrap();
            let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            (heap, start, device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize)
        };
        let mut next = garbage(0xfeed_0007);
        let (mut same, mut told, mut raw_differs) = (0, 0, 0);
        for (unordered, dimension) in DIMENSIONS {
            let resource = of_dimension(dimension);
            let samples = if matches!(dimension, 6 | 7) { 4 } else { 1 };
            let layers: u16 = match resource {
                1 | 4 => 1,
                _ => 12,
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION(resource as i32),
                Width: if resource == 1 { 65536 } else { 64 },
                Height: if resource >= 3 { 64 } else { 1 },
                DepthOrArraySize: if resource == 4 { 8 } else { layers },
                MipLevels: if resource == 1 || samples > 1 { 1 } else { 4 },
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(if resource == 1 { 0 } else { 28 }),
                SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
                Layout: if resource == 1 { D3D12_TEXTURE_LAYOUT_ROW_MAJOR } else { D3D12_TEXTURE_LAYOUT_UNKNOWN },
                Flags: if samples > 1 { D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET } else { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS },
                ..Default::default()
            };
            let heap_of = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain creation.
            unsafe {
                device
                    .CreateCommittedResource(&heap_of, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)
                    .unwrap();
            }
            let made = made.unwrap();
            // The union of two views that are not one: the second is of other
            // elements, levels or layers.
            let union = |other: u32| -> Vec<u32> {
                let o = other;
                match (unordered, dimension) {
                    (false, 1) => vec![16 * o, 0, 64, 0, 0],
                    (false, 2 | 8) => vec![o, 2, 0],
                    (false, 3) => vec![0, 2, o, 3, 0],
                    (false, 4) => vec![o, 2, 0, 0],
                    (false, 5) => vec![0, 2, o, 3, 0, 0],
                    (false, 6) => vec![o],
                    (false, 7) => vec![o, 3],
                    (false, 9) => vec![o, 2, 0],
                    (false, 10) => vec![0, 2, 0, 1 + o, 0],
                    (true, 1) => vec![16 * o, 0, 64, 0, 0, 0, 0],
                    (true, 2) => vec![o],
                    (true, 3) => vec![0, o, 3],
                    (true, 4) => vec![o, 0],
                    (true, 5) => vec![0, o, 3, 0],
                    _ => vec![o, 0, 8 >> o],
                }
            };
            let mut view = |other: u32| -> [u32; 16] {
                let mut d: [u32; 16] = std::array::from_fn(|_| next());
                (d[0], d[1]) = (if resource == 1 { 42 } else { 28 }, dimension);
                let at = if unordered {
                    2
                } else {
                    d[2] = 5768;
                    4
                };
                for (k, word) in union(other).into_iter().enumerate() {
                    d[at + k] = word;
                }
                d
            };
            let put = |slot: usize, d: &[u32; 16]| -> Vec<u8> {
                let words: [u32; 10] = std::array::from_fn(|k| d[k]);
                let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + slot * step };
                // SAFETY: a live resource and a slot of the heap.
                unsafe {
                    if unordered {
                        device.CreateUnorderedAccessView(&made, None::<&ID3D12Resource>, Some(&uav_desc(&words)), at);
                    } else {
                        device.CreateShaderResourceView(&made, Some(&srv_desc(&words)), at);
                    }
                }
                let mut bytes = vec![0; step];
                assert!(crate::host::read_into(at.ptr as *const u8, &mut bytes), "a descriptor that can be read back");
                bytes
            };
            let mut r = [0u32; 14];
            r[0] = resource;
            let first = view(1);
            let raw = put(0, &first);
            assert_ne!(raw, vec![0; step], "unordered {unordered}, dimension {dimension}: something is there");
            for n in 0..8 {
                let garbage = view(1);
                let blank = meaningful(unordered, &r, &garbage).1;
                assert_ne!(garbage, blank);
                raw_differs += u32::from(garbage[..10] != first[..10]);
                assert_eq!(put(1, &garbage), raw, "garbage {n}, unordered {unordered}, dimension {dimension}");
                assert_eq!(put(2, &blank), raw, "blanked {n}, unordered {unordered}, dimension {dimension}");
                same += 1;
            }
            // (A multisampled view is all of its texture: there is no other.)
            if (unordered, dimension) != (false, 6) {
                let other = meaningful(unordered, &r, &view(0)).1;
                assert_ne!(put(3, &other), raw, "another view, unordered {unordered}, dimension {dimension}");
                told += 1;
            }
            // SAFETY: the device is asked why it is gone, if it is.
            unsafe { device.GetDeviceRemovedReason() }.unwrap();
        }
        drop(heap);
        assert_eq!((same, told), (8 * DIMENSIONS.len(), DIMENSIONS.len() - 1));
        assert!(raw_differs > 0);
        ran[usize::from(!software)] += 1;
    }
    eprintln!("the same descriptors: ran on {} adapter(s)", ran[0] + ran[1]);
    // SAFETY: a plain query.
    let first = unsafe {
        use windows::Win32::Graphics::Dxgi::*;
        CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)).and_then(|f| f.EnumAdapters1(0)).and_then(|a| a.GetDesc1())
    };
    if first.is_ok_and(|d| d.Flags & windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0) {
        assert_eq!(ran[1], 1, "there is a card: it ran there");
    }
}

/// What a comparison costs (`--ignored --nocapture`).
#[cfg(windows)]
#[test]
#[ignore = "a measurement"]
fn what_a_look_costs() {
    let view = view_of(false, 4, 3, |k| 0x3f80_0001 + k as u32);
    let n = 2_000_000u32;
    let t = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(named(std::hint::black_box(view.clone()), Mode::Keep));
    }
    let keep = t.elapsed();
    let t = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(named(std::hint::black_box(view.clone()), Mode::Blank));
    }
    let blank = t.elapsed();
    let t = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(named(std::hint::black_box(view.clone()), Mode::Check));
    }
    eprintln!("ns a view: kept {}, blanked {}, checked {}", keep.as_nanos() / u128::from(n), blank.as_nanos() / u128::from(n), t.elapsed().as_nanos() / u128::from(n));
}
