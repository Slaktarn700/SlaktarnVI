//! The depth frame generation is given: that of what stands still in the
//! world, as it was a frame ago where that was farther.
//!
//! The generator tells what was covered in the frame before (its color there
//! is then left out) by the depths of the present frame alone, moved along
//! their motion: what is nearer now than the thing that covered it then counts
//! as never covered (`computeDisocclusionMask` of AMD's published frame
//! interpolation, SDK 2.4.0). The road behind a car the camera follows is: in
//! one frame at speed (2 m and more at 15 to 20 frames a second) it comes from
//! behind the car's rear to nearer than it, and the car's rear was painted on
//! it, half seen through, in each generated frame. With the depth such points
//! had a frame ago they are behind the car in both frames, and are found. A
//! point that is farther now keeps its depth: the other frame's test has the
//! same want. Both tests compare depths given here with depths given here, so
//! the ones that stand still may all be moved back alike.
//!
//! What stands still is known by its motion: that the camera's own movement
//! gives it, to a pixel and a tenth. The camera's is the title's own, the
//! matrices its velocity pass has ([`super::camera`]); one that does not fit
//! the motion moves nothing.
//!
//! `VICTORY_FG_DEPTH_BEFORE=0`: the title's depth as it is (A/B-able).

use std::sync::{Arc, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use super::camera::Pose;
use crate::external::FrameInputs;
use crate::host::{HostList, host, transition};
use crate::resource::HostTexture;

/// Motion vectors at the display's size; inverted depth; infinite depth.
const MOTION_AT_DISPLAY: u32 = 1 << 1;
const INVERTED: u32 = 1 << 3;
const INFINITE: u32 = 1 << 4;

/// The camera moved this far in a frame (metres): it was cut.
const CUT: f32 = 50.0;

/// Whether the depth is given so (with [`super::enabled`]).
pub(crate) fn on() -> bool {
    crate::toggled!("VICTORY_FG_DEPTH_BEFORE")
}

const RS: &str = "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, numDescriptors=2), UAV(u0)), UAV(u1)";

const SOURCE: &str = r#"
cbuffer Set : register(b0) {
    float4 rows[3];
    float2 plane;
    float2 motion_scale;
    uint2 size;
    uint2 unused;
};
Texture2D<float> depth : register(t0);
Texture2D<float2> motion : register(t1);
RWTexture2D<float> given : register(u0);
RWByteAddressBuffer counts : register(u1);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (any(id.xy >= size)) return;
    float d = depth.Load(int3(id.xy, 0));
    float result = d;
    float denominator = d - plane.x;
    float z = plane.y / denominator;
    bool stands = false, back = false;
    if (abs(denominator) > 1e-9 && z > 0 && z < 5000) {
        float2 uv = (id.xy + 0.5) / size;
        float4 at = float4(float2(uv.x * 2 - 1, 1 - uv.y * 2) * z, z, 1);
        float3 was = float3(dot(rows[0], at), dot(rows[1], at), dot(rows[2], at));
        if (was.z > 0.01) {
            float2 ndc = was.xy / was.z;
            float2 moved = (float2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) - uv) * size;
            float2 told = motion.Load(int3(id.xy, 0)) * motion_scale;
            stands = length(moved - told) <= 1 + 0.1 * length(moved);
            back = stands && was.z > z;
            if (back) result = plane.x + plane.y / was.z;
        }
    }
    given[id.xy] = result;
    if (all((id.xy & 15) == 7)) {
        uint before;
        counts.InterlockedAdd(0, 1, before);
        if (stands) counts.InterlockedAdd(4, 1, before);
        if (back) counts.InterlockedAdd(8, 1, before);
    }
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    heap: ID3D12DescriptorHeap,
    step: u32,
    counts: ID3D12Resource,
    counted: usize,
}
// SAFETY: D3D12 objects are free-threaded; the mapping lives as the buffer.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

/// Frames the views of one are left alone for (the presents in flight are
/// fewer).
const FRAMES: u32 = 16;

fn make(device: &ID3D12Device) -> windows::core::Result<Pass> {
    let source = format!("#define RS \"{RS}\"\n{SOURCE}");
    let code = crate::host::compile(&source, s!("main"), s!("cs_5_1"))?;
    let (counts, counted) = host().and_then(|h| h.shared_buffer(256)).ok_or_else(windows::core::Error::empty)?;
    // SAFETY: plain creations; the mapping holds the buffer. The root
    // signature is made from the source's, as in `crate::lightprobe`.
    unsafe {
        std::ptr::write_bytes(counted, 0, 256);
        let root: ID3D12RootSignature = crate::rootstring::make(device, &source)?;
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        let pso = device.CreateComputePipelineState(&desc)?;
        let heap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: FRAMES * 3,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })?;
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        Ok(Pass { root, pso, heap, step, counts, counted: counted as usize })
    }
}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        make(device)
            .inspect_err(|e| tracing::warn!(error = %e, "FidelityFX frame generation: the title's depth is given as it is (no pass)"))
            .ok()
    })
    .as_ref()
}

/// Of every 256th pixel so far: all, those that stand still, those moved back.
pub(super) fn counted() -> [u32; 3] {
    let Some(pass) = host().and_then(|h| pass(&h.device)) else { return [0; 3] };
    // SAFETY: the buffer's mapping, as long as the pass.
    unsafe { (pass.counted as *const [u32; 3]).read_volatile() }
}

/// View depth is `[1] / (device depth - [0])` (as the generator has it).
fn planes(near: f32, far: f32, flags: u32) -> [f32; 2] {
    let (mut least, mut most) = (near.min(far), near.max(far));
    if flags & INVERTED != 0 {
        (least, most) = (most, least);
    }
    let q = most / (least - most);
    match (flags & INVERTED != 0, flags & INFINITE != 0) {
        (_, false) => [-q, q * least],
        (false, true) => [1.0 + f32::EPSILON, -least - f32::EPSILON],
        (true, true) => [-f32::EPSILON, most],
    }
}

/// The pass's constants. `None` after a cut.
fn constants(frame: &FrameInputs, pose: &Pose, size: [u32; 2]) -> Option<[u32; 20]> {
    let [near, far, ..] = frame.camera;
    let before = pose.before;
    let fits = before.moved <= CUT && before.rows.as_flattened().iter().all(|v| v.is_finite());
    if !fits || frame.flags & MOTION_AT_DISPLAY != 0 || frame.render != size {
        return None;
    }
    let values = before.rows.into_iter().flatten().chain(planes(near, far, frame.flags)).chain(frame.motion_scale);
    let mut words = [0; 20];
    for (word, value) in words.iter_mut().zip(values) {
        *word = value.to_bits();
    }
    words[16..18].copy_from_slice(&size);
    Some(words)
}

/// A depth texture's plane as a shader reads it.
fn depth_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS),
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_FLOAT => Some(DXGI_FORMAT_R32_FLOAT),
        _ => None,
    }
}

/// The depth given, for one generator.
#[derive(Default)]
pub(super) struct Before {
    texture: Option<(ID3D12Resource, [u32; 2])>,
    frames: u32,
}

impl Before {
    /// The depth to give for `frame` in place of `depth` (both it and
    /// `motion` compute-readable in `list`), left compute-readable. `None`:
    /// the title's as it is.
    pub(super) fn record(
        &mut self,
        device: &ID3D12Device,
        list: &HostList,
        [depth, motion]: [&Arc<HostTexture>; 2],
        frame: &FrameInputs,
        pose: Option<Pose>,
        reset: bool,
    ) -> Option<ID3D12Resource> {
        let pose = pose?;
        if reset {
            return None;
        }
        // SAFETY: live textures.
        let [d, m] = [depth, motion].map(|t| unsafe { t.texture.GetDesc() });
        let size = [d.Width as u32, d.Height];
        let view = depth_view(d.Format)?;
        if (m.Width as u32, m.Height) != (size[0], size[1]) || m.Format != DXGI_FORMAT_R16G16_FLOAT {
            return None;
        }
        let words = constants(frame, &pose, size)?;
        let pass = pass(device)?;
        let new = self.texture.as_ref().is_none_or(|(_, s)| *s != size);
        if new {
            self.texture = texture(device, size).map(|t| (t, size));
        }
        let (texture, _) = self.texture.as_ref()?;
        let at = self.frames % FRAMES * 3;
        self.frames = self.frames.wrapping_add(1);
        list.keep(texture);
        list.keep(&pass.counts);
        let l = &list.list;
        // SAFETY: an open list; live resources it keeps (the caller the
        // title's); views no frame in flight reads; the heap lives on.
        unsafe {
            let (cpu, gpu) = (pass.heap.GetCPUDescriptorHandleForHeapStart(), pass.heap.GetGPUDescriptorHandleForHeapStart());
            let slot = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + ((at + i) * pass.step) as usize };
            for (i, (resource, format)) in [(&depth.texture, view), (&motion.texture, DXGI_FORMAT_R16G16_FLOAT)].into_iter().enumerate() {
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: format,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
                };
                device.CreateShaderResourceView(resource, Some(&desc), slot(i as u32));
            }
            device.CreateUnorderedAccessView(texture, None, None, slot(2));
            if !new {
                l.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            }
            l.SetDescriptorHeaps(&[Some(pass.heap.clone())]);
            l.SetComputeRootSignature(&pass.root);
            l.SetPipelineState(&pass.pso);
            l.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + u64::from(at * pass.step) });
            l.SetComputeRootUnorderedAccessView(2, pass.counts.GetGPUVirtualAddress());
            l.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
            l.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)]);
        }
        Some(texture.clone())
    }
}

fn texture(device: &ID3D12Device, size: [u32; 2]) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R32_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a card texture.
    let made = unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            crate::host::not_resident(),
            &desc,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            None,
            &mut texture,
        )
    }
    .and_then(|()| texture.as_ref().map_or(Ok(()), |t| crate::host::resident(device, t)));
    if let Err(e) = made {
        tracing::warn!(error = %e, ?size, "FidelityFX frame generation: no texture for the depth it is given");
        return None;
    }
    let texture = texture?;
    crate::host::name(&texture, || "frame generation's depth".to_owned());
    Some(texture)
}

#[cfg(all(test, feature = "diagnostics"))]
mod tests;
