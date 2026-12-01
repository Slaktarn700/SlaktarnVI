use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize};

/// Batches whose steps are noted: a made thing is its batch and number.
struct Fake<'a> {
    log: &'a Log,
    batch: usize,
    /// The make, wait or finish (counted in the batch) that fails.
    fail: (Option<usize>, bool, Option<usize>),
    n: usize,
}

#[derive(Default)]
struct Log {
    batches: AtomicUsize,
    /// Batches whose wait has returned.
    waited: Mutex<std::collections::HashSet<usize>>,
    shelf: OnceLock<std::sync::Arc<Shelf<(usize, usize)>>>,
}

impl Log {
    fn maker(&self) -> Fake<'_> {
        Fake { log: self, batch: usize::MAX, fail: (None, false, None), n: 0 }
    }
}

impl Maker for Fake<'_> {
    type Made = (usize, usize);
    type Ready = (usize, usize);
    type Error = &'static str;

    fn make(&mut self) -> Result<(usize, usize), &'static str> {
        if self.batch == usize::MAX {
            self.batch = self.log.batches.fetch_add(1, Ordering::SeqCst);
        }
        if self.fail.0 == Some(self.n) {
            return Err("make");
        }
        self.n += 1;
        Ok((self.batch, self.n - 1))
    }

    fn wait(&mut self) -> Result<(), &'static str> {
        // Nothing of this batch is to be had yet, for as long as it takes.
        for _ in 0..3 {
            if let Some(shelf) = self.log.shelf.get() {
                assert!(shelf.ready().iter().all(|one| one.0 != self.batch), "on the list before its wait returned");
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        if self.fail.1 {
            return Err("wait");
        }
        self.log.waited.lock().unwrap().insert(self.batch);
        (self.batch, self.n) = (usize::MAX, 0);
        Ok(())
    }

    fn finish(&mut self, made: (usize, usize)) -> Result<(usize, usize), &'static str> {
        assert!(self.log.waited.lock().unwrap().contains(&made.0), "finished before its wait");
        if self.fail.2.is_none_or(|k| k != made.1) { Ok(made) } else { Err("finish") }
    }
}

/// Eight threads: nothing is handed out before its batch's wait returned,
/// each thing once, all of a batch before the next (one thread).
#[test]
fn nothing_is_handed_out_before_its_wait() {
    let log = Log::default();
    let shelf = std::sync::Arc::new(Shelf::new());
    assert!(log.shelf.set(shelf.clone()).is_ok());
    let all: Mutex<Vec<(usize, usize)>> = Mutex::default();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                let mut maker = log.maker();
                for _ in 0..400 {
                    let one = shelf.take(&mut maker).unwrap();
                    assert!(log.waited.lock().unwrap().contains(&one.0), "handed out before its wait");
                    all.lock().unwrap().push(one);
                }
            });
        }
    });
    let all = all.into_inner().unwrap();
    let once: std::collections::HashSet<_> = all.iter().collect();
    assert_eq!((all.len(), once.len()), (3200, 3200), "each once");
    // None is both handed out and ready.
    assert!(shelf.ready().iter().all(|one| !once.contains(one)));
    // Alone: one wait to 64.
    let log = Log::default();
    let shelf = Shelf::new();
    let mut maker = log.maker();
    for i in 0..3 * BATCH {
        shelf.take(&mut maker).unwrap();
        assert_eq!(log.waited.lock().unwrap().len(), i / BATCH + 1);
    }
    assert!(shelf.ready().is_empty());
}

/// A batch that fails fails its taker only; a short one serves.
#[test]
fn a_failing_batch_leaves_the_list_sound() {
    let log = Log::default();
    let shelf = Shelf::new();
    let mut none = Fake { fail: (Some(0), false, None), ..log.maker() };
    assert_eq!(shelf.take(&mut none), Err("make"));
    assert!(log.waited.lock().unwrap().is_empty(), "nothing to wait for");
    assert!(shelf.ready().is_empty());
    let mut wait = Fake { fail: (None, true, None), ..log.maker() };
    assert_eq!(shelf.take(&mut wait), Err("wait"));
    assert!(shelf.ready().is_empty(), "not waited for, not used");
    assert_eq!(shelf.fill(1, &mut Fake { fail: (None, true, None), ..log.maker() }), Err("wait"));
    assert!(shelf.ready().is_empty());
    // Memory for ten.
    let mut short = Fake { fail: (Some(10), false, None), ..log.maker() };
    assert!(shelf.take(&mut short).is_ok());
    assert_eq!(shelf.ready().len(), 9);
    // Others take what is ready while one's batch fails.
    for _ in 0..9 {
        assert!(shelf.take(&mut none).is_ok());
    }
    assert_eq!(shelf.take(&mut none), Err("make"));
    // One of a batch cannot be finished.
    let mut one = Fake { fail: (None, false, Some(5)), ..log.maker() };
    let got = shelf.take(&mut one).unwrap();
    assert_eq!(shelf.ready().len(), BATCH - 2);
    assert!(got.1 != 5 && shelf.ready().iter().all(|o| o.1 != 5));
    shelf.ready().clear();
    let mut sole = Fake { fail: (Some(1), false, Some(0)), ..log.maker() };
    assert_eq!(shelf.take(&mut sole), Err("finish"));
    assert!(shelf.take(&mut log.maker()).is_ok());
}

/// No more than [`CAP`] are made ahead; a short batch ends it.
#[test]
fn what_is_made_ahead_has_an_end() {
    let shelf = Shelf::new();
    let log = Log::default();
    assert_eq!(shelf.fill(0, &mut log.maker()), Ok(true));
    assert!(shelf.ready().is_empty(), "none asked for, none made");
    assert_eq!(shelf.fill(BATCH + 1, &mut log.maker()), Ok(true));
    assert_eq!(shelf.ready().len(), 2 * BATCH);
    assert_eq!(shelf.fill(2 * CAP, &mut log.maker()), Ok(true));
    assert_eq!(shelf.ready().len(), CAP);
    let made = log.batches.load(Ordering::SeqCst);
    assert_eq!(shelf.fill(2 * CAP, &mut log.maker()), Ok(true));
    assert_eq!(log.batches.load(Ordering::SeqCst), made, "full already");
    // Memory for ten: they are ready, and no other batch is tried.
    shelf.ready().clear();
    let mut short = Fake { fail: (Some(10), false, None), ..log.maker() };
    assert_eq!(shelf.fill(CAP, &mut short), Ok(false));
    assert_eq!(shelf.ready().len(), 10);
    assert_eq!(log.batches.load(Ordering::SeqCst), made + 1);
}

/// Eight threads that miss together make a batch each, and all that was made
/// is handed out or ready: none is let go.
#[test]
fn none_made_is_let_go() {
    use std::sync::{Arc, Barrier};
    struct Counted(Arc<AtomicUsize>);
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    /// (All have missed when the first wait returns.)
    struct Together<'a>(&'a Barrier, Arc<AtomicUsize>);
    impl Maker for Together<'_> {
        type Made = Counted;
        type Ready = Counted;
        type Error = ();
        fn make(&mut self) -> Result<Counted, ()> {
            Ok(Counted(self.1.clone()))
        }
        fn wait(&mut self) -> Result<(), ()> {
            self.0.wait();
            Ok(())
        }
        fn finish(&mut self, made: Counted) -> Result<Counted, ()> {
            Ok(made)
        }
    }
    let (shelf, barrier, gone) = (Shelf::new(), Barrier::new(8), Arc::new(AtomicUsize::new(0)));
    let out: Vec<Counted> = std::thread::scope(|s| {
        let takers: Vec<_> = (0..8).map(|_| s.spawn(|| shelf.take(&mut Together(&barrier, gone.clone())).unwrap())).collect();
        takers.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!((out.len(), shelf.ready().len()), (8, 8 * (BATCH - 1)));
    assert_eq!(gone.load(Ordering::SeqCst), 0);
}

/// Off unless asked for, and without waits there is nothing to batch.
#[test]
fn off_unless_asked_for_and_waited_for() {
    let set = |v: &str| Some(std::ffi::OsString::from(v));
    let wanted = |v: Option<std::ffi::OsString>, waits| super::wanted(v.as_deref(), waits);
    assert!(!wanted(None, true) && !wanted(set("0"), true) && !wanted(set(""), true));
    assert!(wanted(set("1"), true));
    assert!(!wanted(set("1"), false), "VICTORY_WAIT_RESIDENT=0: as before");
    assert!(fits(0) && fits(48) && fits(SIZE) && !fits(SIZE + 1));
}

/// Same description and heap as a new one's, but the width.
fn like(taken: &ID3D12Resource, fresh: &ID3D12Resource, width: u64) {
    // SAFETY: plain queries of live buffers.
    unsafe {
        let (a, b) = (taken.GetDesc(), fresh.GetDesc());
        assert_eq!(a.Width, width);
        assert_eq!(D3D12_RESOURCE_DESC { Width: b.Width, ..a }, b);
        let heap = |r: &ID3D12Resource| {
            let (mut props, mut flags) = (D3D12_HEAP_PROPERTIES::default(), D3D12_HEAP_FLAGS::default());
            r.GetHeapProperties(Some(&mut props), Some(&mut flags)).unwrap();
            (props, flags)
        };
        assert_eq!(heap(taken), heap(fresh));
    }
}

const COPIES: crate::cardmem::Kind = crate::cardmem::Kind::Copies;

/// What is handed out is what a new buffer is, once each, and a size above
/// 64 KiB or the switch off is the old way.
#[test]
fn a_taken_buffer_is_as_a_new_one() {
    let Some(host) = super::host() else {
        return;
    };
    let stock = Stock::new();
    let (before, waits) = (MINE.get(), seam::WAITS.get());
    let (fresh, _) = host.shared_buffer(SIZE).unwrap();
    let fresh_card = host.uav_buffer_for(SIZE, COPIES).unwrap();
    let mut seen = std::collections::HashSet::new();
    let mut kept = Vec::new();
    forced(true, || {
        for i in 0..2 * BATCH + 2 {
            let size = [SIZE, 48, 256][i % 3];
            let (b, data) = stock.shared(host, size).unwrap();
            let c = stock.card(host, size, COPIES).unwrap();
            like(&b, &fresh, SIZE);
            like(&c, &fresh_card, SIZE);
            assert_eq!(seam::MADE.get(), 0, "handed out, and not all made is waited for");
            // SAFETY: a mapping of 64 KiB; live buffers.
            unsafe {
                assert!(std::slice::from_raw_parts(data, SIZE as usize).iter().all(|&x| x == 0));
                std::ptr::write_bytes(data, 0xa5, SIZE as usize);
                assert!(seen.insert(b.GetGPUVirtualAddress()) && seen.insert(c.GetGPUVirtualAddress()));
            }
            kept.push((b, c));
        }
        let handed = (2 * (2 * BATCH + 2)) as u64;
        assert_eq!(MINE.get(), [before[0] + handed, before[1] + 6], "a batch for 64 buffers");
        // (Two single ones, and the batches.)
        assert_eq!(seam::WAITS.get(), waits + if wait_resident() { 2 + 6 } else { 0 }, "a wait for a batch");
        // Let go: they do not come back.
        kept.clear();
        assert_eq!((stock.shared.ready().len(), stock.card.ready().len()), (BATCH - 2, BATCH - 2));
        // Too big: made alone.
        like(&stock.card(host, SIZE + 1, COPIES).unwrap(), &fresh_card, SIZE + 1);
        like(&stock.shared(host, SIZE + 1).unwrap().0, &fresh, SIZE + 1);
    });
    forced(false, || {
        like(&stock.card(host, 48, COPIES).unwrap(), &fresh_card, 48);
        like(&stock.card_held(host, 48, COPIES).unwrap(), &fresh_card, 48);
        like(&stock.shared(host, 256).unwrap().0, &fresh, 256);
    });
    assert_eq!((stock.shared.ready().len(), stock.card.ready().len()), (BATCH - 2, BATCH - 2));
}

/// Waits fail on this thread for as long as this lives.
struct NoWaits;

impl NoWaits {
    fn new() -> Self {
        seam::FAIL.set(true);
        Self
    }
}

impl Drop for NoWaits {
    fn drop(&mut self) {
        seam::FAIL.set(false);
    }
}

/// Nothing whose wait failed is handed out or kept, with the real makers;
/// the bytes counted for a copy's card side are taken back, and what is made
/// ahead rests after a failure.
#[test]
fn a_failed_wait_gives_nothing() {
    let Some(host) = super::host() else {
        return;
    };
    if !wait_resident() {
        return;
    }
    host.stock_cleared();
    let held = std::sync::atomic::AtomicU64::new(5);
    let stock = Stock::new();
    forced(true, || {
        let before = MINE.get();
        let failing = NoWaits::new();
        assert!(stock.shared(host, SIZE).is_none());
        assert!(stock.card(host, 48, COPIES).is_none());
        assert!(stock.card_held(host, 48, COPIES).is_none());
        assert!(waited(host, 0, None).is_err() && waited(host, 1, None).is_err());
        stock.ahead(host, 1);
        assert_eq!((stock.shared.ready().len(), stock.card.ready().len()), (0, 0));
        assert_eq!(MINE.get(), before, "none handed out, no batch");
        // (What other tests left ready is handed out first.)
        let mut got = 0;
        while crate::shadow::card_counted(host, SIZE, u64::MAX, &held).is_some() {
            got += 1;
        }
        assert_eq!(held.load(Ordering::Relaxed), 5 + got * SIZE);
        let before = [before[0] + got, before[1]];
        assert_eq!(MINE.get(), before);
        drop(failing);
        // Not again at once, then again.
        stock.ahead(host, 1);
        assert!(stock.card.ready().is_empty() && MINE.get() == before);
        *stock.rest.lock().unwrap() = Some(std::time::Instant::now());
        stock.ahead(host, 1);
        assert_eq!(stock.card.ready().len(), BATCH);
        // The others never rested.
        stock.shared(host, SIZE).unwrap();
        assert_eq!(stock.shared.ready().len(), BATCH - 1);
    });
}

/// A copy's card side comes from here, whatever sizes the settings give the
/// card, and is counted; with no bytes left there is none.
#[test]
fn a_copys_card_side_comes_from_here() {
    let Some(host) = super::host() else {
        return;
    };
    let held = std::sync::atomic::AtomicU64::new(0);
    let fresh = host.uav_buffer_for(SIZE, COPIES).unwrap();
    for on in [false, true] {
        forced(on, || {
            let before = MINE.get()[0];
            let side = crate::shadow::card_counted(host, SIZE, (1 + u64::from(on)) * SIZE, &held).unwrap();
            like(&side, &fresh, SIZE);
            assert_eq!(MINE.get()[0] - before, u64::from(on));
            assert_eq!(held.load(Ordering::Relaxed), (1 + u64::from(on)) * SIZE);
            let none = crate::shadow::card_counted(host, SIZE, (1 + u64::from(on)) * SIZE, &held);
            assert_eq!((none, held.load(Ordering::Relaxed)), (None, (1 + u64::from(on)) * SIZE));
            assert_eq!(MINE.get()[0] - before, u64::from(on));
        });
    }
}

/// A ready buffer that something wrote is told of when it is handed out.
#[cfg(feature = "diagnostics")]
#[test]
fn a_written_ready_buffer_is_told_of() {
    let Some(host) = super::host() else {
        return;
    };
    let stock = Stock::new();
    forced(true, || {
        let (_, data) = stock.shared(host, SIZE).unwrap();
        assert!(zeros(data as usize));
        // SAFETY: the last byte of a ready one's mapping.
        unsafe { (stock.shared.ready().last().unwrap().1 as *mut u8).add(SIZE as usize - 1).write(7) };
        let before = STRAY.load(Ordering::Relaxed);
        stock.shared(host, SIZE).unwrap();
        assert_eq!(STRAY.load(Ordering::Relaxed), before + 1);
        stock.shared(host, SIZE).unwrap();
        assert_eq!(STRAY.load(Ordering::Relaxed), before + 1);
    });
}

/// With a lock held: what is ready, else one alone; never a batch.
#[test]
fn no_batch_under_a_lock() {
    let Some(host) = super::host() else {
        return;
    };
    let stock = Stock::new();
    let fresh = host.uav_buffer_for(SIZE, COPIES).unwrap();
    forced(true, || {
        let before = MINE.get();
        like(&stock.card_held(host, 48, COPIES).unwrap(), &fresh, 48);
        assert_eq!(MINE.get(), before);
        assert!(stock.card.ready().is_empty());
        let _one = stock.card(host, SIZE, COPIES).unwrap();
        like(&stock.card_held(host, 48, COPIES).unwrap(), &fresh, SIZE);
        assert_eq!(MINE.get(), [before[0] + 2, before[1] + 1]);
        assert_eq!(stock.card.ready().len(), BATCH - 2);
    });
}

/// A compute pass of `source` (with an `RS`) on the host's device.
fn pass(host: &Host, source: &str) -> (ID3D12RootSignature, ID3D12PipelineState) {
    let code = compile(source, windows::core::s!("main"), windows::core::s!("cs_5_1")).expect("compiles");
    let root = crate::rootstring::make(&host.device, source).expect("a root signature");
    // SAFETY: plain creation; the bytes live through the call.
    let pso = unsafe {
        host.device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
            .expect("a pipeline")
    };
    (root, pso)
}

/// Through a root view the card reads zeros in all 64 KiB of a taken buffer
/// (one with bytes put in shows that the pass sees them).
#[test]
fn the_card_reads_zeros() {
    const ZEROS: &str = r#"
#define RS "RootConstants(num32BitConstants=1, b0), UAV(u0), UAV(u1)"
cbuffer At : register(b0) { uint at; };
RWByteAddressBuffer held : register(u0);
RWByteAddressBuffer found : register(u1);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint id : SV_DispatchThreadID) {
    uint x;
    found.InterlockedOr(at, held.Load(id * 4), x);
    found.InterlockedAdd(at + 4, 1, x);
}
"#;
    let Some(host) = super::host() else {
        return;
    };
    let stock = Stock::new();
    let (root, pso) = pass(host, ZEROS);
    let (found, words) = host.shared_buffer(SIZE).unwrap();
    let mut held: Vec<(ID3D12Resource, *mut u8)> = Vec::new();
    forced(true, || {
        for _ in 0..BATCH + 3 {
            held.push(stock.shared(host, SIZE).unwrap());
            held.push((stock.card(host, 48, COPIES).unwrap(), std::ptr::null_mut()));
        }
    });
    let last = held.len() - 2;
    // SAFETY: the last word of a shared one's mapping.
    unsafe { held[last].1.add(SIZE as usize - 4).write(0x40) };
    let list = host.new_list().unwrap();
    // SAFETY: an open list and live buffers.
    unsafe {
        let l: &ID3D12GraphicsCommandList = &list.list;
        l.SetComputeRootSignature(&root);
        l.SetPipelineState(&pso);
        l.SetComputeRootUnorderedAccessView(2, found.GetGPUVirtualAddress());
        for (i, (b, _)) in held.iter().enumerate() {
            l.SetComputeRoot32BitConstant(0, i as u32 * 8, 0);
            l.SetComputeRootUnorderedAccessView(1, b.GetGPUVirtualAddress());
            l.Dispatch(SIZE as u32 / 4 / 64, 1, 1);
        }
    }
    list.close();
    host.execute(&[&list]);
    // SAFETY: the mapping, the list has run.
    let words = unsafe { std::slice::from_raw_parts(words.cast::<u32>(), 2 * held.len()) };
    for (i, w) in words.chunks(2).enumerate() {
        assert_eq!(w, [if i == last { 0x40 } else { 0 }, SIZE as u32 / 4], "buffer {i}");
    }
}

/// Lists in the air read slots of a heap all the while threads take buffers
/// and show them there at once, as the title's lists read ours. Without
/// the wait this is page faults of the card and a lost device, four runs of
/// four with `VICTORY_WAIT_RESIDENT=0`, and a fault resets the ring the
/// desktop draws with too. So it is run on purpose only, and not before the
/// cheap look at the waits has passed (`a_taken_buffer_is_as_a_new_one`
/// looks in every run):
/// `cargo xwin test -p victory-gpu --lib -- --ignored buffers_made_under_readers`.
#[test]
#[ignore = "a page fault of the card where a wait is missing: run it on purpose"]
fn buffers_made_under_readers() {
    const READS: &str = r#"
#define RS "DescriptorTable(SRV(t0,numDescriptors=64,flags=DESCRIPTORS_VOLATILE|DATA_VOLATILE)), UAV(u0)"
ByteAddressBuffer t[64] : register(t0);
RWByteAddressBuffer o : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 g : SV_GroupID, uint i : SV_GroupIndex) {
    uint which = g.x & 63;
    uint c = 0;
    for (uint k = 0; k < 8; k++)
        c |= t[(which + k * 8) & 63].Load(((i * 67 + k * 1021 + g.y * 37) & 16383) * 4);
    if (c != 0) { uint x; o.InterlockedOr(0, c, x); }
}
"#;
    const SLOTS: usize = 64;
    const THREADS: usize = 4;
    const EACH: usize = 480;
    let Some(host) = super::host() else {
        return;
    };
    if !wait_resident() {
        return;
    }
    let device = &host.device;
    let (root, pso) = pass(host, READS);
    let (out, words) = host.shared_buffer(SIZE).unwrap();
    let raw = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_SRV {
                FirstElement: 0,
                NumElements: SIZE as u32 / 4,
                StructureByteStride: 0,
                Flags: D3D12_BUFFER_SRV_FLAG_RAW,
            },
        },
    };
    let first = host.uav_buffer(SIZE).unwrap();
    // SAFETY: plain creation and recording; everything outlives the lists.
    unsafe {
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: SLOTS as u32,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap();
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let show = |slot: usize, b: &ID3D12Resource| {
            device.CreateShaderResourceView(b, Some(&raw), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + slot * step });
        };
        (0..SLOTS).for_each(|i| show(i, &first));
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
            .unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let lists: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)> = (0..6)
            .map(|_| {
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
                list.SetDescriptorHeaps(&[Some(heap.clone())]);
                list.SetComputeRootSignature(&root);
                list.SetPipelineState(&pso);
                list.SetComputeRootDescriptorTable(0, heap.GetGPUDescriptorHandleForHeapStart());
                list.SetComputeRootUnorderedAccessView(1, out.GetGPUVirtualAddress());
                for _ in 0..8 {
                    list.Dispatch(1024, 64, 1);
                }
                list.Close().unwrap();
                (allocator, list)
            })
            .collect();
        let stock = Stock::new();
        // The cheap look: each side's batch is waited for.
        forced(true, || {
            let waits = seam::WAITS.get();
            let _both = (stock.shared(host, SIZE).unwrap(), stock.card(host, SIZE, COPIES).unwrap());
            assert_eq!((seam::WAITS.get() - waits, seam::MADE.get()), (2, 0), "not without its wait");
        });
        let stop = AtomicBool::new(false);
        let (kept, sent) = std::thread::scope(|s| {
            let sender = s.spawn(|| {
                let mut sent = 0;
                while !stop.load(Ordering::SeqCst) {
                    let done = fence.GetCompletedValue();
                    assert_ne!(done, u64::MAX, "the device is lost");
                    // Always five in the air.
                    while sent < done + 5 {
                        let l: ID3D12CommandList = lists[(sent % 6) as usize].1.cast().unwrap();
                        queue.ExecuteCommandLists(&[Some(l)]);
                        sent += 1;
                        queue.Signal(&fence, sent).unwrap();
                    }
                    std::thread::sleep(std::time::Duration::from_micros(300));
                }
                sent
            });
            let takers: Vec<_> = (0..THREADS)
                .map(|t| {
                    let (stock, show) = (&stock, &show);
                    s.spawn(move || {
                        forced(true, || {
                            (0..EACH)
                                .map(|n| {
                                    let b = match n % 4 {
                                        0 => stock.shared(host, SIZE).unwrap().0,
                                        _ => stock.card(host, SIZE, COPIES).unwrap(),
                                    };
                                    show(t * (SLOTS / THREADS) + n % (SLOTS / THREADS), &b);
                                    if n % 16 == 0 {
                                        std::thread::sleep(std::time::Duration::from_millis(1));
                                    }
                                    b
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                })
                .collect();
            let kept: Vec<_> = takers.into_iter().map(|t| t.join()).collect();
            stop.store(true, Ordering::SeqCst);
            (kept, sender.join().expect("the device lives"))
        });
        let event = CreateEventW(None, false, false, None).unwrap();
        fence.SetEventOnCompletion(sent, event).unwrap();
        let waited = WaitForSingleObject(event, 20_000);
        assert_eq!(waited.0, 0, "the lists ran");
        device.GetDeviceRemovedReason().expect("the device lives");
        assert!(sent > 5);
        assert_eq!(words.cast::<u32>().read_volatile(), 0, "zeros all the while");
        let kept: usize = kept.into_iter().map(|k| k.expect("a taker").len()).sum();
        assert_eq!(kept, THREADS * EACH);
    }
}

/// Title memory of our own (never freed), of `len` bytes.
fn title(len: usize) -> usize {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    // SAFETY: memory of our own.
    let base = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) };
    assert!(!base.is_null());
    base as usize
}

/// The listed callers take from here, and the others do not.
#[test]
fn the_callers() {
    let Some(host) = super::host() else {
        return;
    };
    let handed = |work: &mut dyn FnMut()| {
        let before = MINE.get()[0];
        work();
        MINE.get()[0] - before
    };
    // SAFETY: live buffers.
    let width = |b: &ID3D12Resource| unsafe { b.GetDesc() }.Width;
    for on in [false, true] {
        forced(on, || {
            let n = u64::from(on);
            let list = host.new_list().unwrap();
            let mut scratch = None;
            assert_eq!(handed(&mut || scratch = list.indirect_scratch(100)), n, "indirect scratch");
            assert_eq!(width(scratch.as_ref().unwrap()), SIZE);
            assert_eq!(handed(&mut || scratch = list.indirect_scratch(SIZE + 1)), 0, "more than 64 KiB");
            assert_eq!(width(scratch.as_ref().unwrap()), 2 * SIZE);
            assert_eq!(handed(&mut || scratch = list.batch_place().map(|p| p.0)), n, "indirect batches");
            assert_eq!(width(scratch.as_ref().unwrap()), SIZE);
            let cards = card_budget();
            assert_eq!(handed(&mut || assert!(list.budget().is_some())), n * (1 + u64::from(cards)), "the budgets");
            // Not upload buffers.
            assert_eq!(handed(&mut || assert!(list.upload(host, 4096).is_some())), 0, "uploads");
            list.close();
            // A small copy; its PC side is asked for even where it stays one.
            let start = title(1 << 20);
            crate::shadow::register(0x57_0c00 + on as usize, start as u64, 5000);
            let mut copy = None;
            let got = handed(&mut || copy = crate::shadow::find(start as u64, 64));
            let copy = copy.unwrap();
            if copy.width() == SIZE && !copy.in_place() {
                let sides = 1 + u64::from(copy.carded());
                // (`VICTORY_PLAIN_SIDES=1`: the PC side is no buffer.)
                let plain = copy.card_sides().is_some_and(|s| s.0.is_none());
                assert_eq!(got, n * (sides - u64::from(plain)), "a copy's sides");
                // SAFETY: a live buffer.
                assert_eq!(copy.width(), unsafe { copy.buffer.GetDesc() }.Width);
            }
            crate::shadow::unregister(0x57_0c00 + on as usize, start as u64);
            // Not windows outside buffers.
            assert_eq!(handed(&mut || drop(crate::shadow::find(start as u64 + (1 << 19), 64))), 0, "a window");
            // Nor sizes above.
            let big = title(8 << 20);
            crate::shadow::register(0x57_0d00 + on as usize, big as u64, 8 << 20);
            let mut copy = None;
            assert_eq!(handed(&mut || copy = crate::shadow::find(big as u64, 64)), 0, "a big copy");
            let copy = copy.unwrap();
            // Hashes, made under the locks: a batch before, none under them.
            if copy.carded() {
                host.stock_cleared();
                let before = MINE.get();
                let list = host.new_list().unwrap();
                copy.refresh(&list, big as u64, 8 << 20);
                copy.gpu_writes(&list, big as u64, 8 << 20);
                list.close();
                host.execute(&[&list]);
                let (_, hashes, _) = copy.card_sides().unwrap();
                let hashes = hashes.expect("its hashes");
                let now = MINE.get();
                assert_eq!(now[0] - before[0], n, "hashes");
                assert!(now[1] - before[1] <= n);
                if on {
                    assert_eq!(width(&hashes), SIZE);
                } else {
                    assert_eq!(width(&hashes), crate::shadow::card_hash_bytes(8 << 20));
                }
                // They are there: none asked for again.
                let stock = Stock::new();
                stock.hashes_ahead(host, std::iter::once(&copy));
                assert!(stock.card.ready().is_empty());
            }
            crate::shadow::unregister(0x57_0d00 + on as usize, big as u64);
        });
    }
}
