//! What the waits for new memory cost, and whether one wait can stand for
//! many buffers: a measurement, not a check. Two questions, for buffers of
//! 64 KiB of the two kinds a small copy is made of (shared write-back memory
//! of the PC's, the card's own memory), made as `Host::shared_buffer` and
//! `Host::uav_buffer_for` make them:
//!
//! 1. One [`mapped`] after 0, 1, 16 and 64 new buffers of a kind. If it grows
//!    with the buffers, batches gain nothing.
//! 2. 3,400 pairs from 1 and 4 threads: the makers as they are, the same calls
//!    here, and batches of 1, 16 and 64 pairs with one wait each, 64 of
//!    each side with a wait per side, and what small copies get their buffers
//!    from (`super::stock`), off and on.
//!
//! Every case has fresh buffers that live to its end. The cases' order turns
//! each round, so that none always comes first. Ignored by default; alone in
//! its process:
//! `cargo test -p victory-gpu --lib host::stockbench -- --ignored --nocapture`.

use super::*;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

const SIZE: u64 = 1 << 16;
const PAIRS: usize = 3400;
/// Trials of each kind and count of question 1.
const TRIALS: usize = 40;
/// Rounds of question 2.
const ROUNDS: usize = 5;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Side {
    Shared,
    Card,
}

/// A buffer as the makers make it, resident, not waited for.
fn make(device: &ID3D12Device, side: Side) -> ID3D12Resource {
    let heap = match side {
        Side::Shared => D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        },
        Side::Card => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: SIZE,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a buffer.
    unsafe {
        device
            .CreateCommittedResource(&heap, not_resident(), &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)
            .expect("a buffer");
    }
    let buffer = buffer.expect("a buffer");
    resident(device, &buffer).expect("resident");
    buffer
}

fn map(buffer: &ID3D12Resource) {
    let mut data = std::ptr::null_mut();
    // SAFETY: a CPU-visible buffer, mapped until it goes.
    unsafe { buffer.Map(0, None, Some(&mut data)).expect("mapped") };
    assert!(!data.is_null());
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Way {
    /// `Host::shared_buffer` and `Host::uav_buffer_for`.
    Makers,
    /// The same calls here, a wait for each buffer.
    Single,
    /// So many pairs, one wait.
    Pairs(usize),
    /// So many of one side and a wait, then of the other and a wait.
    Sides(usize),
    /// `Host::small_shared` and `Host::small_uav`, the switch off.
    Off,
    /// The same, on (`VICTORY_BATCH_BUFFERS=1`).
    On,
}

/// One batch of `n` pairs; the microseconds its waits took.
fn batch(host: &Host, way: Way, n: usize, kept: &mut Vec<ID3D12Resource>) -> f64 {
    let device = &host.device;
    let mut waited = 0.0;
    let mut wait = || {
        let t = Instant::now();
        mapped(device).expect("waited for");
        waited += t.elapsed().as_secs_f64() * 1e6;
    };
    match way {
        Way::Makers => {
            for _ in 0..n {
                kept.push(host.shared_buffer(SIZE).expect("a shared buffer").0);
                kept.push(host.uav_buffer_for(SIZE, crate::cardmem::Kind::Copies).expect("a card buffer"));
            }
            waited = f64::NAN;
        }
        Way::Off | Way::On => {
            super::stock::forced(way == Way::On, || {
                for _ in 0..n {
                    kept.push(host.small_shared(SIZE).expect("a shared buffer").0);
                    kept.push(host.small_uav(SIZE, crate::cardmem::Kind::Copies).expect("a card buffer"));
                }
            });
            waited = f64::NAN;
        }
        Way::Single => {
            for _ in 0..n {
                let b = make(device, Side::Shared);
                wait();
                map(&b);
                let c = make(device, Side::Card);
                wait();
                kept.extend([b, c]);
            }
        }
        Way::Pairs(_) => {
            let shared: Vec<_> = (0..n)
                .map(|_| {
                    let b = make(device, Side::Shared);
                    kept.push(make(device, Side::Card));
                    b
                })
                .collect();
            wait();
            shared.iter().for_each(map);
            kept.extend(shared);
        }
        Way::Sides(_) => {
            let shared: Vec<_> = (0..n).map(|_| make(device, Side::Shared)).collect();
            wait();
            shared.iter().for_each(map);
            kept.extend(shared);
            kept.extend((0..n).map(|_| make(device, Side::Card)));
            wait();
        }
    }
    waited
}

/// All pairs from `threads` threads: milliseconds in all, and the waits' ms
/// summed over the threads, and how many waits there were.
fn pairs(host: &Host, way: Way, threads: usize) -> (f64, f64, u64) {
    let step = match way {
        Way::Makers | Way::Single | Way::Off | Way::On => 1,
        Way::Pairs(n) | Way::Sides(n) => n,
    };
    host.stock_cleared();
    let calls = MAPPED[0].load(Ordering::Relaxed);
    let next = AtomicUsize::new(0);
    let started = Instant::now();
    let done: Vec<(Vec<ID3D12Resource>, f64)> = std::thread::scope(|s| {
        let all: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut kept = Vec::with_capacity(2 * PAIRS);
                    let mut waited = 0.0;
                    loop {
                        let from = next.fetch_add(step, Ordering::Relaxed);
                        if from >= PAIRS {
                            return (kept, waited);
                        }
                        waited += batch(host, way, step.min(PAIRS - from), &mut kept);
                    }
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().expect("a thread")).collect()
    });
    let ms = started.elapsed().as_secs_f64() * 1e3;
    assert_eq!(done.iter().map(|d| d.0.len()).sum::<usize>(), 2 * PAIRS);
    let calls = MAPPED[0].load(Ordering::Relaxed) - calls;
    (ms, done.iter().map(|d| d.1).sum::<f64>() / 1e3, calls)
}

/// Sorted values: median, tenth and ninetieth hundredth, mean, longest.
fn spread(mut v: Vec<f64>) -> [f64; 5] {
    v.sort_by(f64::total_cmp);
    let at = |h: usize| v[(v.len() - 1) * h / 100];
    [at(50), at(10), at(90), v.iter().sum::<f64>() / v.len() as f64, at(100)]
}

/// The figures of question 1.
fn waits(host: &Host) {
    let device = &host.device;
    let kinds = [("shared", Some(Side::Shared)), ("card", Some(Side::Card)), ("none", None)];
    let cases: Vec<(usize, usize)> =
        (0..2).flat_map(|k| [1, 16, 64].map(|n| (k, n))).chain([(2, 0)]).collect();
    let mut made = vec![Vec::new(); cases.len()];
    let mut waited = vec![Vec::new(); cases.len()];
    let mut kept = Vec::new();
    for trial in 0..TRIALS {
        for i in 0..cases.len() {
            // Each case comes after each other one in turn.
            let c = (i * (1 + trial % (cases.len() - 1)) + trial) % cases.len();
            let (kind, n) = cases[c];
            let t = Instant::now();
            kept.extend((0..n).filter_map(|_| kinds[kind].1.map(|s| make(device, s))));
            made[c].push(t.elapsed().as_secs_f64() * 1e6 / n.max(1) as f64);
            let t = Instant::now();
            mapped(device).expect("waited for");
            waited[c].push(t.elapsed().as_secs_f64() * 1e6);
        }
    }
    let mut one = [[0.0; 5]; 3];
    for (c, &(kind, n)) in cases.iter().enumerate() {
        let w = spread(std::mem::take(&mut waited[c]));
        let m = spread(std::mem::take(&mut made[c]));
        if n == 1 {
            one[kind] = w;
        }
        let against = match kind {
            2 => String::new(),
            _ => format!("; to after 1: median x{:.2}, mean x{:.2}", w[0] / one[kind][0], w[3] / one[kind][3]),
        };
        eprintln!(
            "wait after {n:2} {:6}: median {:7.1} us (p10 {:.1}, p90 {:.1}, mean {:.1}, longest {:.1}){against}; making one: median {:.1} us, mean {:.1}, longest {:.1}",
            kinds[kind].0, w[0], w[1], w[2], w[3], w[4], m[0], m[3], m[4]
        );
    }
}

#[test]
#[ignore = "benchmark of the card, alone in its process"]
fn bench_waits_for_new_buffers() {
    let Some(host) = super::host() else {
        eprintln!("no host GPU");
        return;
    };
    assert!(wait_resident(), "VICTORY_WAIT_RESIDENT=0 leaves nothing to measure");
    // SAFETY: plain queries of the device and its adapter.
    let card = unsafe {
        let luid = host.device.GetAdapterLuid();
        CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
            .and_then(|f| f.EnumAdapterByLuid::<IDXGIAdapter1>(luid))
            .and_then(|a| a.GetDesc1())
            .map(|d| String::from_utf16_lossy(&d.Description).trim_end_matches('\0').to_owned())
    };
    eprintln!("card: {card:?}");
    eprintln!("build: {}", if cfg!(debug_assertions) { "debug" } else { "optimized" });
    // The wait's own queue is made by the first one.
    for _ in 0..20 {
        mapped(&host.device).expect("waited for");
    }
    waits(host);
    let ways = [Way::Makers, Way::Single, Way::Pairs(1), Way::Pairs(16), Way::Pairs(64), Way::Sides(64), Way::Off, Way::On];
    let cases: Vec<(Way, usize)> = [1, 4].into_iter().flat_map(|t| ways.map(|w| (w, t))).collect();
    let mut times = vec![Vec::new(); cases.len()];
    let mut waited = vec![Vec::new(); cases.len()];
    let mut calls = vec![0; cases.len()];
    for round in 0..ROUNDS {
        for i in 0..cases.len() {
            let c = (i + round * 5) % cases.len();
            let (ms, w, n) = pairs(host, cases[c].0, cases[c].1);
            times[c].push(ms);
            waited[c].push(w);
            calls[c] = n;
        }
    }
    let mut single = 0.0;
    for (c, &(way, threads)) in cases.iter().enumerate() {
        let rounds: Vec<String> = times[c].iter().map(|t| format!("{t:.0}")).collect();
        let t = spread(std::mem::take(&mut times[c]));
        let w = spread(std::mem::take(&mut waited[c]));
        if way == Way::Single {
            single = t[0];
        }
        let against = match way {
            Way::Makers => String::new(),
            Way::Off | Way::On => format!(", single is x{:.2} of it", single / t[0]),
            _ => format!(", waits summed {:.1} ms, single is x{:.2} of it", w[0], single / t[0]),
        };
        eprintln!("{PAIRS} pairs, {threads} threads, {way:?}: median {:.1} ms (rounds {}), {} waits{against}", t[0], rounds.join(" "), calls[c]);
    }
}
