//! A present's copy that goes to the card without waiting for a round of the
//! heaps' records (`VICTORY_PRESENT_ALONE=1`, off by default; `VICTORY_AB`),
//! after ReTerryDavis/ReVIctory 57aa7d10.
//!
//! A submission waits, before it is sent, until what the title copied into
//! its descriptor heaps as bytes is made for the card
//! (`descriptor::SyncedHeaps`): its lists read it there. The present's copy is
//! a list of ours: it copies the picture (or composes it through a heap of
//! ours), draws the panel and records frame generation, and reads nothing of
//! the title's heaps. Its round was asked for as it was prepared and waited
//! for all the same.
//!
//! The round is still asked for, at the same time (there: not at all). It is
//! not for the card alone: it notes the slots whose buffer views changed
//! (`HostHeap::buffer_changes`) and stamps the records that wait some frames
//! with the frame, which the next frame's lists go by as they are translated
//! (`draw::heap_buffer_pass`). Not asking would leave those notes to the next
//! round, perhaps behind the next frame's first picker. The next submission
//! waits for a round of its own behind this one, so what is left of this one
//! is waited for there.
//!
//! Told by the list, not by who sends it: a list notes that it bound a heap of
//! the title's ([`HostList::reads_title_heap`]; `HostHeap::bound_by` is the
//! only way to the heap to bind), and one that did waits for its round. The
//! title's own submissions wait for theirs, as before. Only the present's copy
//! sent ahead (`Host::execute_own`): a frame read back at once keeps its wait.
//! A round that the title's submit asked for (`port_journal`) is a mark the
//! present's copy names and does not wait for either.

use super::*;

/// Whether the present's copy does not wait.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = tests::FORCED.get() {
        return on;
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_PRESENT_ALONE") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_PRESENT_ALONE"))
}

/// Whether a submission need not wait for its round: a list of `ours` alone, with no steps
/// done on the card ahead of it, that bound no heap of the title's.
pub(super) fn goes(on: bool, ours: bool, steps: bool, title_heap: bool) -> bool {
    on && ours && !steps && !title_heap
}

/// Diagnostics, since the last frame line, with the switch off and on (a frame
/// line may hold both, `VICTORY_AB`): the present's copies that waited for
/// their round and the nanoseconds they did, those that did not wait, the other
/// submissions and what they waited.
#[cfg(feature = "diagnostics")]
static COUNTS: [Counts; 2] = [const { [const { std::sync::atomic::AtomicU64::new(0) }; 5] }; 2];
#[cfg(feature = "diagnostics")]
type Counts = [std::sync::atomic::AtomicU64; 5];

/// Diagnostics: a submission waited `ns` for its round (not at all if `alone`);
/// `on`: the switch, then.
#[cfg(feature = "diagnostics")]
pub(super) fn waited(ours: bool, alone: bool, on: bool, ns: u64) {
    tally(&COUNTS, ours, alone, on, ns);
}

#[cfg(feature = "diagnostics")]
fn tally(counts: &[Counts; 2], ours: bool, alone: bool, on: bool, ns: u64) {
    let add = |i: usize, n: u64| {
        counts[usize::from(on)][i].fetch_add(n, Ordering::Relaxed);
    };
    match (ours, alone) {
        (true, true) => add(2, 1),
        (true, false) => {
            add(0, 1);
            add(1, ns);
        }
        (false, _) => {
            add(3, 1);
            add(4, ns);
        }
    }
}

/// What the line says of the submissions with the switch off, or on: per
/// present's copy, of which there is one a frame. None if there were none.
#[cfg(feature = "diagnostics")]
fn said(c: [u64; 5]) -> Option<String> {
    let presents = c[0] + c[2];
    if presents + c[3] == 0 {
        return None;
    }
    let per = |n: u64| n as f64 / presents.max(1) as f64;
    Some(format!(
        "{presents} present's copies, {} waited ({:.2} ms a copy of all), {} did not; others {:.1} a copy, {:.2} ms waited a copy",
        c[0],
        per(c[1]) / 1e6,
        c[2],
        per(c[3]),
        per(c[4]) / 1e6,
    ))
}

/// For the frame line.
#[cfg(feature = "diagnostics")]
pub(super) fn log() {
    let parts: Vec<String> = ["off", "on"]
        .iter()
        .zip(&COUNTS)
        .filter_map(|(state, c)| Some(format!("{state}: {}", said(c.each_ref().map(|n| n.swap(0, Ordering::Relaxed)))?)))
        .collect();
    if !parts.is_empty() {
        tracing::info!("the waits for the heaps' records by the switch VICTORY_PRESENT_ALONE: {}", parts.join("; "));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::descriptor::{HeldHeap, Until};
    use std::cell::Cell;

    thread_local! {
        /// The switch, on this thread.
        pub(super) static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
        /// This thread's last submission: the round it waits for.
        pub(in super::super) static ROUND: Cell<Option<u64>> = const { Cell::new(None) };
        /// This thread's last submission that did not wait: the round it asked
        /// for.
        pub(in super::super) static ASKED: Cell<Option<u64>> = const { Cell::new(None) };
    }

    /// The card, for tests that mean nothing without it: none is a failure
    /// where one is asked for (`VICTORY_TEST_ANY_ADAPTER=1`, as the checks do).
    pub(in super::super) fn card() -> Option<&'static Host> {
        let host = host();
        let wanted = std::env::var_os("VICTORY_TEST_ANY_ADAPTER").is_some_and(|v| v == "1");
        assert!(host.is_some() || !wanted, "no host device: the test would check nothing");
        if let Some(host) = host {
            println!("on one adapter: {}", adapter(host));
        }
        host
    }

    struct Forced;
    impl Forced {
        fn to(on: bool) -> Self {
            FORCED.set(Some(on));
            Forced
        }
    }
    impl Drop for Forced {
        fn drop(&mut self) {
            FORCED.set(None);
        }
    }

    #[test]
    fn only_a_list_of_ours_that_names_no_title_heap_goes_alone() {
        for n in 0..16u32 {
            let [on, ours, steps, title_heap] = [1, 2, 4, 8].map(|bit| n & bit != 0);
            assert_eq!(goes(on, ours, steps, title_heap), n == 3, "{n:04b}");
        }
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn waits_are_counted_by_whose_they_are() {
        let counts = [const { [const { std::sync::atomic::AtomicU64::new(0) }; 5] }; 2];
        tally(&counts, true, true, true, 0);
        tally(&counts, true, false, false, 100);
        tally(&counts, true, false, true, 10);
        tally(&counts, false, false, true, 1000);
        tally(&counts, false, false, false, 2000);
        tally(&counts, false, false, false, 3000);
        let read = counts.each_ref().map(|c| c.each_ref().map(|n| n.load(Ordering::Relaxed)));
        // The switch off, and on, each its own.
        assert_eq!(read, [[1, 100, 0, 2, 5000], [1, 10, 1, 1, 1000]]);
        assert_eq!(said([0; 5]), None);
        let text = said([1, 4_000_000, 1, 6, 8_000_000]).expect("some");
        assert!(text.contains("2 present's copies, 1 waited (2.00 ms") && text.contains("3.0 a copy, 4.00 ms"), "{text}");
    }

    /// The title's bind marks the list, whatever it binds heaps for; a reset
    /// list is as new, and what we bind of our own marks none.
    #[test]
    fn a_list_that_binds_a_title_heap_says_so() {
        let Some(host) = card() else { return };
        let code = crate::host::compile(
            "[RootSignature(\"\")] [numthreads(1, 1, 1)] void main() {}",
            windows::core::s!("main"),
            windows::core::s!("cs_5_1"),
        )
        .expect("the test's shader");
        let root: ID3D12RootSignature = crate::rootstring::make(&host.device, "#define RS \"DescriptorTable(CBV(b0))\"").expect("a root signature");
        // SAFETY: the blob's bytes, alive through the call.
        let pso = unsafe {
            host.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
        }
        .expect("a pipeline");
        let pipeline = crate::pipeline::host::HostPipeline {
            compute: true,
            over: false,
            mesh: false,
            pso,
            root,
            stages: Vec::new(),
            slots: 0,
            inputs: Vec::new(),
            rects: false,
            name: "a test's".into(),
            state: String::new(),
        };
        let heap: *const crate::descriptor::Heap = crate::descriptor::heap_in_test(8);
        let list = host.new_list().expect("a host list");
        assert!(!list.title_heap());
        // SAFETY: an open list and a live pipeline.
        unsafe { list.list.SetPipelineState(&pipeline.pso) };
        assert!(!list.title_heap(), "marked by a pipeline");
        let mut state = crate::draw::State::default();
        state.set_heaps(&[heap.cast()]);
        assert!(state.bind(&list, &pipeline, true));
        assert!(list.title_heap(), "bound a title heap and did not say so");
        list.close();
        list.reset();
        assert!(!list.title_heap(), "kept by a reset list");
        list.close();
    }

    /// How a list is sent: what the round is for is told by the production
    /// code (but [`Way::Own`] without [`late`]).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Way {
        /// As the present's copy is.
        Own,
        /// As submissions of the title's are: waited for, sent ahead, and
        /// parts in one.
        Title,
        Late,
        Parts,
    }

    /// `list` is sent and has run; the round it waits for. (Sent ahead only
    /// where submissions are, [`the_ways_lists_are_really_sent`]: without, the
    /// present's copy is sent by the same call and waited for.)
    fn sent(host: &Host, list: HostList, way: Way) -> Option<u64> {
        ROUND.set(None);
        ASKED.set(None);
        let kept;
        match way {
            Way::Own if late() => {
                kept = list;
                assert_ne!(host.execute_own(&kept), 0);
            }
            Way::Own => {
                let _ = host.submit(&[&list], &[], false, true);
            }
            Way::Title => host.execute(&[&list]),
            Way::Late => host.execute_late(vec![crate::list::Detached::of(list)], vec![0]),
            Way::Parts => {
                let other = host.new_list().expect("a host list");
                other.close();
                host.execute_parts(vec![crate::list::Detached::of(list), crate::list::Detached::of(other)], vec![0, 1], &[1]);
            }
        }
        // (Of this thread's submission.)
        let round = ROUND.get();
        settle_now(WHY_SYNC);
        round
    }

    /// The card the tests run on.
    fn adapter(host: &Host) -> String {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4};
        // SAFETY: plain queries.
        unsafe {
            CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                .and_then(|f| f.EnumAdapterByLuid::<IDXGIAdapter1>(host.device.GetAdapterLuid()))
                .and_then(|a| a.GetDesc1())
                .map(|d| format!("{:#x}:{:#x}", d.VendorId, d.DeviceId))
        }
        .unwrap_or_default()
    }

    const SAMPLES: &str = r#"
#define RS "UAV(u0), DescriptorTable(SRV(t0)), DescriptorTable(Sampler(s0))"
Texture2D<float> two : register(t0);
SamplerState title : register(s0);
RWByteAddressBuffer to : register(u0);
[numthreads(1, 1, 1)]
void main() { to.Store(0, asuint(two.SampleLevel(title, float2(1.25, 0.5), 0))); }
"#;

    /// The control: a list that samples through a title heap whose record the
    /// title wrote as bytes. With its round it reads the new record; sent
    /// without one (its note taken away) it reads the old one.
    #[test]
    fn a_list_of_a_title_heap_without_its_round_reads_old_records() {
        let Some(host) = card() else { return };
        control(host, &[Way::Title]);
    }

    /// The ways lists are sent in the game, where submissions are sent ahead
    /// (`VICTORY_RELAY=2`; off in the tests, so in a process of its own): the
    /// present's copy by `execute_own`, the title's by `execute_late` and
    /// `execute_parts`.
    #[test]
    fn the_ways_lists_are_really_sent() {
        const CHILD: &str = "VICTORY_ALONE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(late() && relay_exact(), "submissions are not sent ahead");
            let host = card().expect("as the parent has");
            copies(host, &[Way::Title, Way::Late, Way::Parts]);
            control(host, &[Way::Title, Way::Late, Way::Parts]);
            println!("checked to the end");
            return;
        }
        if card().is_none() {
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["host::alone::tests::the_ways_lists_are_really_sent", "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env("VICTORY_RELAY", "2")
            .env_remove("VICTORY_LATE_WAIT")
            .env_remove("VICTORY_PRESENT_ALONE")
            .output()
            .expect("a child");
        let said = [out.stdout, out.stderr].map(|t| String::from_utf8_lossy(&t).into_owned()).concat();
        assert!(out.status.success() && said.contains("checked to the end"), "{said}");
    }

    fn control(host: &Host, ways: &[Way]) {
        use windows::Win32::Graphics::Dxgi::Common::*;
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const SLOT: u32 = 5;
        const WRITE_WATCH: u32 = 0x20_0000;
        // The title's sampler heap, in watched memory of its own (kept).
        // SAFETY: memory of our own.
        let memory = unsafe { VirtualAlloc(std::ptr::null(), crate::watch::PAGE, MEM_RESERVE | MEM_COMMIT | WRITE_WATCH, PAGE_READWRITE) } as u64;
        assert_ne!(memory, 0);
        let heap = crate::descriptor::placed_in_test(true, 64, memory);
        let title = heap.host().expect("a host heap").clone();
        // A pixel of 0 and one of 1: past the right end (1.25) a sampler that
        // clamps reads 1, one that wraps 0.
        const CLAMP: u32 = 3;
        const WRAP: u32 = 1;
        let record = |mode: u32| -> [u64; 2] {
            let mut words = [0u64; 2];
            let desc = [0, mode, mode, mode, 0, 1, 0, 0, 0, 0, 0, 0, 1000f32.to_bits()];
            crate::descriptor::create_sampler(std::ptr::null(), &desc, words.as_mut_ptr() as u64);
            words
        };
        let (clamp, wrap) = (record(CLAMP), record(WRAP));
        assert_ne!(clamp, wrap);
        let code = crate::host::compile(SAMPLES, windows::core::s!("main"), windows::core::s!("cs_5_1")).expect("the test's shader");
        let (out, read) = host.shared_buffer(256).expect("a buffer");
        let (from, filled) = host.upload_buffer(512).expect("a buffer");
        // SAFETY: a mapping of 512 bytes; plain creations; live objects.
        let (root, pso, views, texture) = unsafe {
            filled.cast::<[f32; 2]>().write([0.0, 1.0]);
            let root: ID3D12RootSignature = crate::rootstring::make(&host.device, SAMPLES).expect("a root signature");
            let pso: ID3D12PipelineState = host
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
                .expect("a pipeline");
            let views: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .expect("a view heap");
            let mut texture: Option<ID3D12Resource> = None;
            host.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: 2,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: DXGI_FORMAT_R32_FLOAT,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut texture,
                )
                .expect("a texture");
            let texture = texture.expect("a texture");
            host.device.CreateShaderResourceView(&texture, None, views.GetCPUDescriptorHandleForHeapStart());
            let filling = host.new_list().expect("a host list");
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                ..Default::default()
            };
            let source = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&from),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R32_FLOAT, Width: 2, Height: 1, Depth: 1, RowPitch: 256 },
                    },
                },
            };
            filling.list.CopyTextureRegion(&to, 0, 0, 0, &source, None);
            filling
                .list
                .ResourceBarrier(&[transition(&texture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)]);
            filling.close();
            host.execute(&[&filling]);
            (root, pso, views, texture)
        };
        let _kept = (&texture, &from);
        // The title writes a record as bytes, then a list samples through it:
        // what it read, and the round it waited for. `noted`: the list says
        // that it binds the heap.
        let run = |words: [u64; 2], noted: bool, way: Way| -> (f32, Option<u64>) {
            // No one's round looks at the heap but one this thread waits for.
            let held = HeldHeap::new(memory, Until::Waited);
            // SAFETY: the heap's slot and the mapping; an open list.
            unsafe {
                std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), (memory + u64::from(SLOT) * 16) as *mut u8, 16);
                read.cast::<f32>().write(7.0);
                let list = host.new_list().expect("a host list");
                list.list.SetDescriptorHeaps(&[Some(views.clone()), Some(title.bound_by(&list))]);
                if !noted {
                    list.forget_title_heap_in_test();
                }
                list.list.SetComputeRootSignature(&root);
                list.list.SetPipelineState(&pso);
                list.list.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
                list.list.SetComputeRootDescriptorTable(1, views.GetGPUDescriptorHandleForHeapStart());
                list.list.SetComputeRootDescriptorTable(2, title.gpu_handle(SLOT));
                list.list.Dispatch(1, 1, 1);
                list.close();
                let round = sent(host, list, way);
                drop(held);
                (read.cast::<f32>().read(), round)
            }
        };
        // Off, as before: every submission waits for its round.
        let (read_clamp, round) = run(clamp, true, Way::Own);
        assert_eq!(read_clamp, 1.0);
        assert!(round.is_some(), "no round with the switch off (VICTORY_HEAP_SYNC_ASIDE=0?)");
        let _on = Forced::to(true);
        // On, and the list says what it bound: its round, the new record.
        let (read_wrap, round) = run(wrap, true, Way::Own);
        assert_eq!((read_wrap, round.is_some()), (0.0, true), "the new record");
        // The planted bug: the list names the heap and does not wait.
        let (stale, round) = run(clamp, false, Way::Own);
        assert_eq!((stale, round), (0.0, None), "without its round it must read the old record");
        // The title's own submissions, with the switch on, wait whatever their
        // lists say (here nothing). The record is made anew first, so that
        // each reads one that nothing but its own round can have made.
        for &way in ways {
            let (read_clamp, round) = run(clamp, true, Way::Own);
            assert_eq!((read_clamp, round.is_some()), (1.0, true));
            let (read_wrap, round) = run(wrap, false, way);
            assert_eq!((read_wrap, round.is_some()), (0.0, true), "{way:?}");
        }
    }

    /// The present's copy as it is (a copy, no heap) does not wait with the
    /// switch, waits without it, and puts the same bytes; a title's
    /// submission of the same list waits either way.
    #[test]
    fn a_copy_without_heaps_goes_alone_and_copies_the_same() {
        let Some(host) = card() else { return };
        copies(host, &[Way::Title]);
    }

    fn copies(host: &Host, ways: &[Way]) {
        let (from, filled) = host.upload_buffer(4096).expect("a buffer");
        let (to, read) = host.shared_buffer(4096).expect("a buffer");
        let all = std::iter::once(&Way::Own).chain(ways);
        for (n, (on, &way)) in [false, true, false, true].into_iter().flat_map(|on| all.clone().map(move |way| (on, way))).enumerate() {
            let _forced = Forced::to(on);
            // SAFETY: mappings of 4096 bytes; an open list.
            unsafe {
                std::ptr::write_bytes(filled, 0x30 + n as u8, 4096);
                std::ptr::write_bytes(read, 0, 4096);
                let list = host.new_list().expect("a host list");
                list.list.CopyBufferRegion(&to, 0, &from, 0, 4096);
                list.close();
                let waited = sent(host, list, way).is_some();
                assert_eq!(waited, way != Way::Own || !on, "{way:?}, {on}");
                // It did not wait: it asked all the same.
                assert_eq!(ASKED.get().is_some(), !waited, "{way:?}, {on}");
                assert!(std::slice::from_raw_parts(read, 4096).iter().all(|&b| b == 0x30 + n as u8));
            }
        }
    }

    /// What the round notes for the lists translated next, the present's copy
    /// still brings about: a record the title copied into a view heap before
    /// the present is taken by the round that it asks for and does not wait
    /// for. (No other round looks at the heap until it asks.)
    #[test]
    fn the_round_not_waited_for_still_takes_the_records() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const SLOT: u32 = 3;
        const WRITE_WATCH: u32 = 0x20_0000;
        let Some(host) = card() else { return };
        // SAFETY: memory of our own, kept.
        let memory = unsafe { VirtualAlloc(std::ptr::null(), crate::watch::PAGE, MEM_RESERVE | MEM_COMMIT | WRITE_WATCH, PAGE_READWRITE) } as u64;
        assert_ne!(memory, 0);
        let heap = crate::descriptor::placed_in_test(false, 64, memory);
        let title = heap.host().expect("a host heap").clone();
        // SAFETY: one slot; the records held while it is read.
        let seen = || unsafe { title.copied_begin(32).seen(SLOT, 1).to_vec() };
        let _on = Forced::to(true);
        for size in [256u32, 512] {
            let mut record = [0u64; 4];
            crate::descriptor::create_cbv(std::ptr::null(), &[0x1000, 1, size, 0], record.as_mut_ptr() as u64);
            let held = HeldHeap::new(memory, Until::Asked);
            // SAFETY: the heap's slot.
            unsafe { std::ptr::copy_nonoverlapping(record.as_ptr().cast::<u8>(), (memory + u64::from(SLOT) * 32) as *mut u8, 32) };
            let bytes = record.map(u64::to_le_bytes).concat();
            assert_ne!(seen(), bytes, "taken before the present's copy");
            let list = host.new_list().expect("a host list");
            list.close();
            assert_eq!(sent(host, list, Way::Own), None);
            let asked = ASKED.get().expect("no round asked for");
            crate::descriptor::SyncedHeaps::wait_in_test(asked);
            assert_eq!(seen(), bytes, "the round asked for did not take the record");
            drop(held);
        }
        // One marked (`port_journal`): that round is asked for if nobody did,
        // and is done.
        let mark = crate::descriptor::round_mark();
        assert_ne!(mark, 0, "no thread makes rounds");
        assert_eq!(crate::descriptor::ask_sync_heaps(mark), Some(mark));
        crate::descriptor::SyncedHeaps::wait_in_test(mark);
    }
}
