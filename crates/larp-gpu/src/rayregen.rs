//! AMD FSR Ray Regeneration: the FidelityFX denoiser
//! (`amd_fidelityfx_denoiser_dx12.dll`, FSR SDK 2.4.0, Ray Regeneration
//! 1.2.1), the AMD counterpart of DLSS Ray Reconstruction ([`crate::rr`]).
//!
//! Asked for by `LARP_RAYREGEN=1`. The library sits beside the FidelityFX
//! loader in `LARP_FSR_PATH` and is reached through the same five calls
//! ([`crate::ffx`]); its descriptions are those of the SDK's
//! `denoisers/include/ffx_denoiser.h`.
//!
//! It runs on RDNA 4 (Radeon RX 9000) and later only: every one of its
//! programs is built on FP8 matrix instructions (`wmma_fp8`), which earlier
//! cards do not have. On other devices the loader does not list it (seen on
//! an RX 7900 XTX: no versions, and a context's creation answers "no
//! provider"), and the library itself refuses them ("Device is not
//! supported for provider."). [`prepare`] makes one small context to learn
//! whether this device is one it runs on, and destroys it.
//!
//! Unlike DLSS Ray Reconstruction it neither upscales nor takes the
//! composed colour: it denoises each lighting signal (here: the title's
//! ray-traced reflections, its indirect specular) at render resolution,
//! before the title composes it. Wiring it into the title's reflection
//! chain is not done yet; until then [`prepare`] only says whether the
//! device can run it.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::ffx::{self, Header};

/// Description types (`ffx_denoiser.h`: `FFX_API_EFFECT_ID_DENOISER` is
/// `0x0005_0000`, its sub ids are `FFX_API_MAKE_EFFECT_SUB_ID`).
pub const CREATE_DENOISER: u64 = 0x0005_0001;
pub const QUERY_DENOISER_GPU_MEMORY: u64 = 0x0005_0082;

/// `FFX_DENOISER_VERSION`: the header version the descriptions' layout is
/// from, `(major << 22) | (minor << 12) | patch`, 1.2.1.
pub const VERSION: u32 = (1 << 22) | (2 << 12) | 1;

/// `FfxApiDenoiserSignalFlags`.
pub const SIGNAL_INDIRECT_SPECULAR: u32 = 1 << 5;

/// `FFX_API_DISPATCH_DESC_TYPE_DENOISER` / `..._INDIRECT_SPECULAR`.
pub const DISPATCH_DENOISER: u64 = 0x0005_0041;
pub const DISPATCH_DENOISER_INDIRECT_SPECULAR: u64 = 0x0005_0048;

/// `FfxApiDimensions2D`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct Dimensions2D {
    width: u32,
    height: u32,
}

/// `FfxApiFloat4`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct Float4 {
    x: f32,
    y: f32,
    z: f32,
    w: f32,
}

/// `FfxApiMatrix4x4` (rows stored contiguously, row vectors: `v * M`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Matrix4x4 {
    rows: [Float4; 4],
}

/// `FfxApiFloatCoords2D`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct FloatCoords2D {
    x: f32,
    y: f32,
}

/// `FfxApiFloatCoords3D`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct FloatCoords3D {
    x: f32,
    y: f32,
    z: f32,
}

/// `FfxApiFloatBounds`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct FloatBounds {
    min: f32,
    max: f32,
}

/// `FfxApiDenoiserSignal`.
#[repr(C)]
#[derive(Clone, Copy)]
struct DenoiserSignal {
    input: ffx::Resource,
    output: ffx::Resource,
    checkerboard_origin: u32,
}

/// `ffxDispatchDescDenoiser`.
#[repr(C)]
struct DispatchDenoiser {
    header: Header,
    command_list: *mut c_void,
    linear_depth: ffx::Resource,
    motion_vectors: ffx::Resource,
    normals: ffx::Resource,
    specular_albedo: ffx::Resource,
    diffuse_albedo: ffx::Resource,
    motion_vector_scale: FloatCoords3D,
    jitter_offsets: FloatCoords2D,
    camera_position_delta: FloatCoords3D,
    view: Matrix4x4,
    projection: Matrix4x4,
    linear_depth_bounds: FloatBounds,
    render_size: Dimensions2D,
    frame_index: u32,
    flags: u32,
}

/// `ffxDispatchDescDenoiserIndirectSpecular`.
#[repr(C)]
struct DispatchIndirectSpecular {
    header: Header,
    signal: DenoiserSignal,
}

const _: () = {
    assert!(std::mem::size_of::<ffx::Resource>() == 0x30);
    assert!(std::mem::size_of::<DenoiserSignal>() == 0x68);
    assert!(std::mem::offset_of!(DispatchDenoiser, command_list) == 0x10);
    assert!(std::mem::offset_of!(DispatchDenoiser, linear_depth) == 0x18);
    assert!(std::mem::offset_of!(DispatchDenoiser, motion_vectors) == 0x48);
    assert!(std::mem::offset_of!(DispatchDenoiser, normals) == 0x78);
    assert!(std::mem::offset_of!(DispatchDenoiser, specular_albedo) == 0xA8);
    assert!(std::mem::offset_of!(DispatchDenoiser, diffuse_albedo) == 0xD8);
    assert!(std::mem::offset_of!(DispatchDenoiser, motion_vector_scale) == 0x108);
    assert!(std::mem::offset_of!(DispatchDenoiser, jitter_offsets) == 0x114);
    assert!(std::mem::offset_of!(DispatchDenoiser, camera_position_delta) == 0x11C);
    assert!(std::mem::offset_of!(DispatchDenoiser, view) == 0x128);
    assert!(std::mem::offset_of!(DispatchDenoiser, projection) == 0x168);
    assert!(std::mem::offset_of!(DispatchDenoiser, linear_depth_bounds) == 0x1A8);
    assert!(std::mem::offset_of!(DispatchDenoiser, render_size) == 0x1B0);
    assert!(std::mem::offset_of!(DispatchDenoiser, frame_index) == 0x1B8);
    assert!(std::mem::offset_of!(DispatchDenoiser, flags) == 0x1BC);
    assert!(std::mem::size_of::<DispatchDenoiser>() == 0x1C0);
    assert!(std::mem::offset_of!(DispatchIndirectSpecular, signal) == 0x10);
    assert!(std::mem::size_of::<DispatchIndirectSpecular>() == 0x78);
};

fn identity() -> Matrix4x4 {
    Matrix4x4 {
        rows: [
            Float4 { x: 1.0, y: 0.0, z: 0.0, w: 0.0 },
            Float4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 },
            Float4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 },
            Float4 { x: 0.0, y: 0.0, z: 0.0, w: 1.0 },
        ],
    }
}

/// The title's latest FidelityFX upscaler inputs, for the denoiser's guides
/// (motion vectors, jitter) and the render size.
#[derive(Clone, Copy)]
pub(crate) struct UpscalerSnapshot {
    pub resources: [usize; 6],
    pub render: [u32; 2],
    pub jitter: [f32; 2],
    pub scale: [f32; 2],
}

static SNAPSHOT: std::sync::Mutex<Option<UpscalerSnapshot>> = std::sync::Mutex::new(None);

/// The title's second reflection radiance input (the compute-trace pass's t1[120],
/// a dense R11G11B10 source the spatial filters combine with the sparse samples).
static ALT: std::sync::Mutex<Option<(usize, Option<u32>)>> = std::sync::Mutex::new(None);

pub(crate) fn note_reflection_alt(resource: usize, format: Option<u32>) {
    *ALT.lock().unwrap_or_else(|e| e.into_inner()) = Some((resource, format));
}

pub(crate) fn reflection_alt() -> Option<(usize, Option<u32>)> {
    *ALT.lock().unwrap_or_else(|e| e.into_inner())
}

/// The latest upscaler inputs seen (render size, vectors object address,
/// jitter, motion-vector scale), once the title has dispatched its upscaler.
pub(crate) fn upscaler_state() -> Option<([u32; 2], usize, [f32; 2], [f32; 2])> {
    let s = (*SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()))?;
    Some((s.render, s.resources[2], s.jitter, s.scale))
}

/// The title's upscaler depth object address (the guide for water reflections).
pub(crate) fn upscaler_depth_addr() -> Option<usize> {
    let s = (*SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()))?;
    (s.resources[1] != 0).then_some(s.resources[1])
}

/// Probe: logs the title's FidelityFX upscaler inputs once, so the
/// denoiser's guides (depth, motion vectors, render size) are known.
pub(crate) fn probe_upscaler(
    resources: [usize; 6],
    render: [u32; 2],
    upscale: [u32; 2],
    jitter: [f32; 2],
    scale: [f32; 2],
    pre_exposure: f32,
    flags: u32,
) {
    *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(UpscalerSnapshot { resources, render, jitter, scale });
    static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if SAID.swap(1, std::sync::atomic::Ordering::Relaxed) != 0 {
        return;
    }
    let desc = |r: usize| -> String {
        if r == 0 {
            return "none".to_owned();
        }
        let Some(tex) = crate::resource::host_resource(r as crate::object::This) else {
            return format!("{r:#x} (no host copy)");
        };
        // SAFETY: a live host texture.
        let d = unsafe { tex.GetDesc() };
        format!("{r:#x} {}x{} fmt {} mips {} array {}", d.Width, d.Height, d.Format.0, d.MipLevels, d.DepthOrArraySize)
    };
    tracing::info!(
        color = %desc(resources[0]),
        depth = %desc(resources[1]),
        vectors = %desc(resources[2]),
        exposure = %desc(resources[3]),
        reactive = %desc(resources[4]),
        output = %desc(resources[5]),
        render = format_args!("{}x{}", render[0], render[1]),
        upscale = format_args!("{}x{}", upscale[0], upscale[1]),
        jitter = format_args!("{:.3},{:.3}", jitter[0], jitter[1]),
        motion_scale = format_args!("{:.3},{:.3}", scale[0], scale[1]),
        pre_exposure,
        flags = format_args!("{flags:#x}"),
        "FSR Ray Regeneration probe: title upscaler inputs"
    );
}

/// `ffxCreateContextDescDenoiser`.
#[repr(C)]
struct CreateDenoiser {
    header: Header,
    version: u32,
    max_render: [u32; 2],
    signal_flags: u32,
    checkerboard_signal_flags: u32,
    flags: u32,
}

/// `FfxApiEffectMemoryUsage`.
#[repr(C)]
#[derive(Default)]
struct MemoryUsage {
    total: u64,
    _aliasable: u64,
}

/// `ffxQueryDescDenoiserGetGPUMemoryUsage`.
#[repr(C)]
struct QueryGpuMemory {
    header: Header,
    device: *mut c_void,
    max_render: [u32; 2],
    signal_flags: u32,
    checkerboard_signal_flags: u32,
    flags: u32,
    usage: *mut MemoryUsage,
}

const _: () = {
    assert!(std::mem::size_of::<CreateDenoiser>() == 40);
    assert!(std::mem::offset_of!(CreateDenoiser, max_render) == 20);
    assert!(std::mem::offset_of!(CreateDenoiser, flags) == 36);
    assert!(std::mem::offset_of!(QueryGpuMemory, max_render) == 24);
    assert!(std::mem::offset_of!(QueryGpuMemory, usage) == 48);
    assert!(std::mem::size_of::<QueryGpuMemory>() == 56);
};

/// The denoiser's library, beside the FidelityFX loader.
const LIBRARY: &str = "amd_fidelityfx_denoiser_dx12.dll";
const NEEDS: &str = "FSR Ray Regeneration needs an AMD Radeon RX 9000 (RDNA 4) or later";

/// The probe's context size: as small as the runtime takes, to learn
/// whether the device is refused without allocating for a screen.
const PROBE_SIZE: [u32; 2] = [64, 64];

fn env_on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
}

fn env_f32(name: &str, default: f32) -> f32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn env_f32_once(cell: &OnceLock<f32>, name: &str, default: f32) -> f32 {
    *cell.get_or_init(|| env_f32(name, default))
}

fn marker_on() -> bool {
    std::env::var_os("APPDATA")
        .map(|dir| std::path::PathBuf::from(dir).join("app.skuza.vodka").join("larp-rayregen.on").is_file())
        .unwrap_or(false)
}

/// Whether Ray Regeneration is asked for (`LARP_RAYREGEN=1`, or the marker
/// `%APPDATA%\app.skuza.vodka\larp-rayregen.on` when the variable is unset).
pub fn asked() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| match std::env::var("LARP_RAYREGEN") {
        Ok(_) => env_on("LARP_RAYREGEN"),
        Err(_) => marker_on(),
    })
}

static PREPARED: OnceLock<Result<String, String>> = OnceLock::new();

/// Loads the FidelityFX runtime ([`ffx::prepare`]) and finds whether it has
/// a denoiser this device runs: Ok, the line to print; Err, why not. Asked
/// once; later calls return the first answer.
pub fn prepare() -> Result<String, String> {
    PREPARED.get_or_init(probe).clone()
}

/// [`prepare`] answered Ok.
pub fn ready() -> bool {
    PREPARED.get().is_some_and(Result::is_ok)
}

fn probe() -> Result<String, String> {
    ffx::prepare().map_err(|why| format!("AMD's FidelityFX runtime is not there: {why}"))?;
    if ffx::device_removed() {
        return Err("the host device is removed".to_owned());
    }
    let api = ffx::api().ok_or("AMD's FidelityFX runtime is not loaded")?;
    // The loader lists a denoiser only where its library is and the device
    // is one it runs on: on an RX 7900 XTX, with the library there, the list
    // is empty. Which of the two is told by the file.
    let library = std::env::var("LARP_FSR_PATH")
        .map(|folder| std::path::Path::new(folder.trim()).join(LIBRARY))
        .ok()
        .filter(|path| path.is_file());
    let versions = ffx::versions(CREATE_DENOISER);
    let Some((_, newest)) = versions.first() else {
        return Err(match library {
            Some(_) => format!("{LIBRARY} does not run on this device; {NEEDS}"),
            None => format!("no {LIBRARY} beside the FidelityFX loader in LARP_FSR_PATH"),
        });
    };
    let mut backend = ffx::backend().ok_or("no host D3D12 device")?;
    let mut create = CreateDenoiser {
        header: Header::new(CREATE_DENOISER),
        version: VERSION,
        max_render: PROBE_SIZE,
        signal_flags: SIGNAL_INDIRECT_SPECULAR,
        checkerboard_signal_flags: 0,
        flags: 0,
    };
    create.header.next = &mut backend.header;
    let mut context: ffx::Context = std::ptr::null_mut();
    // SAFETY: a chain of descriptions of the SDK's layout (asserted above),
    // alive for the call; no allocator (the runtime's own).
    let made = unsafe { (api.create)(&mut context, &mut create.header, std::ptr::null()) };
    if made != ffx::OK || context.is_null() {
        return Err(format!("{newest} refused this device ({}); {NEEDS}", code_name(made)));
    }
    let provider = ffx::provider(&mut context).unwrap_or_else(|| newest.clone());
    // SAFETY: the context made above, not used after.
    let destroyed = unsafe { (api.destroy)(&mut context, std::ptr::null()) };
    if destroyed != ffx::OK {
        tracing::warn!(code = destroyed, "FSR Ray Regeneration: the probe context was not destroyed");
    }
    let memory = match gpu_memory([3840, 2160]) {
        Some(bytes) => format!("; {} MiB at 3840x2160", bytes.div_ceil(1 << 20)),
        None => String::new(),
    };
    let test = if asked() {
        match self_test() {
            Ok(line) => format!("; self-test: {line}"),
            Err(why) => {
                tracing::warn!(%why, "FSR Ray Regeneration: self-test failed");
                format!("; self-test failed: {why}")
            }
        }
    } else {
        String::new()
    };
    Ok(format!("{provider} runs on this device{memory}{test} (reflections not wired yet: nothing is denoised)"))
}

/// Phase-1a closed loop: a 64x64 denoiser context, one indirect-specular
/// dispatch on a command list of our own, and a readback of the output.
/// Does not touch the title's frames.
fn self_test() -> Result<String, String> {
    let host = crate::host::host().ok_or("no host D3D12 device")?;
    let device = &host.device;
    let api = ffx::api().ok_or("no FidelityFX runtime")?;
    let size = [64u32, 64];
    let mut backend = ffx::backend().ok_or("no host backend")?;
    let mut create = CreateDenoiser {
        header: Header::new(CREATE_DENOISER),
        version: VERSION,
        max_render: size,
        signal_flags: SIGNAL_INDIRECT_SPECULAR,
        checkerboard_signal_flags: 0,
        flags: 0,
    };
    create.header.next = &mut backend.header;
    let mut ctx: ffx::Context = std::ptr::null_mut();
    // SAFETY: a chain of descriptions of the SDK's layout (asserted above),
    // alive for the call; no allocator (the runtime's own).
    let made = unsafe { (api.create)(&mut ctx, &mut create.header, std::ptr::null()) };
    if made != ffx::OK || ctx.is_null() {
        return Err(format!("denoiser context refused ({})", code_name(made)));
    }
    let result = run_self_test(device, api, ctx, size);
    // SAFETY: the context made above, not used after.
    let destroyed = unsafe { (api.destroy)(&mut ctx, std::ptr::null()) };
    if destroyed != ffx::OK {
        tracing::warn!(code = destroyed, "FSR Ray Regeneration: the self-test context was not destroyed");
    }
    result
}

fn run_self_test(
    device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
    api: &ffx::Api,
    mut ctx: ffx::Context,
    size: [u32; 2],
) -> Result<String, String> {
    use std::mem::ManuallyDrop;
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    let tex = |format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES| -> Result<ID3D12Resource, String> {
        let mut t: Option<ID3D12Resource> = None;
        // SAFETY: plain committed texture creation.
        unsafe {
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: u64::from(size[0]),
                        Height: size[1],
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: format,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                        ..Default::default()
                    },
                    state,
                    None,
                    &mut t,
                )
                .map_err(|e| format!("texture {format:?}: {e}"))?;
        }
        t.ok_or_else(|| format!("texture {format:?}: none"))
    };
    let depth = tex(DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)?;
    let motion = tex(DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)?;
    let normals = tex(DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)?;
    let specular_albedo = tex(DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)?;
    let input = tex(DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)?;
    let output = tex(DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
    let row_pitch = size[0] * 8;
    let bytes = row_pitch * size[1];
    let mut rb: Option<ID3D12Resource> = None;
    // SAFETY: plain committed read-back buffer creation.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: u64::from(bytes),
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_UNKNOWN,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut rb,
            )
            .map_err(|e| format!("readback: {e}"))?;
    }
    let rb = rb.ok_or("readback: none")?;
    // SAFETY: plain object creation.
    let (queue, allocator, list, fence) = unsafe {
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .map_err(|e| format!("queue: {e}"))?;
        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .map_err(|e| format!("allocator: {e}"))?;
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
            .map_err(|e| format!("list: {e}"))?;
        let fence: ID3D12Fence = device
            .CreateFence(0, D3D12_FENCE_FLAG_NONE)
            .map_err(|e| format!("fence: {e}"))?;
        (queue, allocator, list, fence)
    };
    let _ = &allocator;
    let mut signal = DispatchIndirectSpecular {
        header: Header::new(DISPATCH_DENOISER_INDIRECT_SPECULAR),
        signal: DenoiserSignal {
            input: ffx::resource(&input, ffx::STATE_COMPUTE_READ),
            output: ffx::resource(&output, ffx::STATE_UNORDERED_ACCESS),
            checkerboard_origin: 0,
        },
    };
    let mut dispatch = DispatchDenoiser {
        header: Header::new(DISPATCH_DENOISER),
        command_list: list.as_raw(),
        linear_depth: ffx::resource(&depth, ffx::STATE_COMPUTE_READ),
        motion_vectors: ffx::resource(&motion, ffx::STATE_COMPUTE_READ),
        normals: ffx::resource(&normals, ffx::STATE_COMPUTE_READ),
        specular_albedo: ffx::resource(&specular_albedo, ffx::STATE_COMPUTE_READ),
        diffuse_albedo: ffx::Resource::NONE,
        motion_vector_scale: FloatCoords3D { x: 1.0, y: 1.0, z: 1.0 },
        jitter_offsets: FloatCoords2D { x: 0.0, y: 0.0 },
        camera_position_delta: FloatCoords3D { x: 0.0, y: 0.0, z: 0.0 },
        view: identity(),
        projection: identity(),
        linear_depth_bounds: FloatBounds { min: 0.0, max: 10000.0 },
        render_size: Dimensions2D { width: size[0], height: size[1] },
        frame_index: 1,
        flags: 0,
    };
    dispatch.header.next = &mut signal.header;
    // SAFETY: the chained descriptions above, alive for the call; the list is
    // open and belongs to the device the context was made on.
    let code = unsafe { (api.dispatch)(&mut ctx, &mut dispatch.header) };
    if code != ffx::OK {
        return Err(format!("dispatch refused ({})", code_name(code)));
    }
    // SAFETY: the list's recorded commands; the output is read back after a fence wait.
    unsafe {
        list.ResourceBarrier(&[crate::host::transition(
            &output,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(rb.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                        Width: size[0],
                        Height: size[1],
                        Depth: 1,
                        RowPitch: row_pitch,
                    },
                },
            },
        };
        let src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(output.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &src, None);
        drop(ManuallyDrop::into_inner(to.pResource));
        drop(ManuallyDrop::into_inner(src.pResource));
        list.Close().map_err(|e| format!("close: {e}"))?;
        let command: ID3D12CommandList = list.cast().map_err(|e| format!("cast: {e}"))?;
        queue.ExecuteCommandLists(&[Some(command)]);
        queue.Signal(&fence, 1).map_err(|e| format!("signal: {e}"))?;
        // A null event makes the fence wait synchronously.
        fence
            .SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default())
            .map_err(|e| format!("wait: {e}"))?;
        let mut data = std::ptr::null_mut();
        rb.Map(0, None, Some(&mut data)).map_err(|e| format!("map: {e}"))?;
        let first: [f32; 4] = *(data as *const [f32; 4]);
        let center = {
            let at = (size[1] / 2 * row_pitch + size[0] / 2 * 8) as usize;
            *(data.cast::<u8>().add(at).cast::<[f32; 4]>())
        };
        rb.Unmap(0, None);
        let finite = first.iter().chain(center.iter()).all(|v| v.is_finite());
        Ok(format!("dispatch ok, texel(0,0)={first:?} center={center:?} finite={finite}"))
    }
}

/// The card memory a context of this render size would take, as the
/// runtime expects it before one is made.
fn gpu_memory(max_render: [u32; 2]) -> Option<u64> {
    let api = ffx::api()?;
    let backend = ffx::backend()?;
    let mut usage = MemoryUsage::default();
    let mut q = QueryGpuMemory {
        header: Header::new(QUERY_DENOISER_GPU_MEMORY),
        device: backend.device,
        max_render,
        signal_flags: SIGNAL_INDIRECT_SPECULAR,
        checkerboard_signal_flags: 0,
        flags: 0,
        usage: &mut usage,
    };
    // SAFETY: the query with no context, of the SDK's layout; it writes `usage`.
    (unsafe { (api.query)(std::ptr::null_mut(), &mut q.header) } == ffx::OK).then_some(usage.total)
}

/// `FfxApiReturnCodes` by name.
fn code_name(code: u32) -> String {
    match code {
        ffx::OK => "ok".to_owned(),
        ffx::ERROR => "error".to_owned(),
        ffx::UNKNOWN_DESCTYPE => "unknown description type".to_owned(),
        3 => "runtime error".to_owned(),
        4 => "no provider".to_owned(),
        ffx::PARAMETER => "bad parameter".to_owned(),
        other => format!("code {other}"),
    }
}

/// A real-frame denoiser pass. After the title's spatial filter
/// (`ac0a990d1e4100f9`, before its temporal resolve reads the result) it
/// reads the title's raw reflection radiance (R11G11B10), builds the guides,
/// runs the spatial and temporal passes of our own, and writes the denoised
/// radiance over the title's filtered reflection target (`LARP_RAYREGEN_WRITE=0`
/// or F12 toggles the write-back for A/B comparison).
pub(crate) mod real {
    use std::sync::Mutex;

    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    use super::{env_f32_once, env_on};
    use crate::host::HostList;

    const GROUP: u32 = 8;
    const SLOTS: u32 = 8;
    /// Descriptor views per slot: prepare 14 (0..13), spatial 5 (14..18),
    /// temporal 8 (19..26), write-back 3 (27..29).
    const VIEWS: u32 = 30;

    /// Guide construction: demodulated radiance + hit distance, octahedral
    /// normals + roughness, sqrt specular, linear depth, UV motion + depth delta.
    pub(super) const PREPARE_HLSL: &str = r#"
#ifndef DEMOD
#define DEMOD 1
#endif
#define RS "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0, numDescriptors=9), UAV(u0, numDescriptors=5))"
cbuffer Constants : register(b0) {
    uint width;
    uint height;
    float depth_a;
    float depth_b;
    float inv_w;
    float inv_h;
    uint has_hit;
    uint src_mode;
    uint alt_mode;
    uint water_mode;
    uint pad1;
    uint pad2;
    float4 pad3;
};
float hit_distance(float v) {
    return v <= 0.0 || !isfinite(v) ? 65504.0 : v;
}
Texture2D<float4> radiance : register(t0);
Texture2D<float> depth : register(t1);
Texture2D<float2> vectors : register(t2);
Texture2D<float4> normals : register(t3);
Texture2D<float> hit : register(t4);
Texture2D<float> prev_depth : register(t5);
Texture2D<float4> specular_in : register(t6);
Texture2D<float4> filtered_in : register(t7);
Texture2D<float4> alt_in : register(t8);
RWTexture2D<float4> signal_out : register(u0);
RWTexture2D<float4> normals_out : register(u1);
RWTexture2D<float4> specular_out : register(u2);
RWTexture2D<float> depth_out : register(u3);
RWTexture2D<float4> motion_out : register(u4);

float2 oct_encode(float3 n) {
    n /= max(abs(n.x) + abs(n.y) + abs(n.z), 1e-6);
    float2 e = n.z >= 0.0 ? n.xy : (1.0 - abs(n.yx)) * float2(n.x >= 0.0 ? 1.0 : -1.0, n.y >= 0.0 ? 1.0 : -1.0);
    return e * 0.5 + 0.5;
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    float d = depth[id.xy];
    float lin = d > 0.0 && d <= 1.0 ? depth_b / max(d + depth_a, 1e-6) : 0.0;
    if (water_mode != 0u) {
        // Water reflection radiance is already final colour (no albedo demodulation),
        // and water has no G-buffer guides: only the signal and linear depth are kept.
        signal_out[id.xy] = float4(radiance[id.xy].rgb, 0.0);
        depth_out[id.xy] = lin;
        return;
    }
    float4 rad = radiance[id.xy];
    // The title's motion vectors are in render pixels (its upscaler scale is {1,1});
    // the temporal pass takes UV-space motion (previousUV - currentUV).
    float2 mv_px = vectors[id.xy];
    if (!all(isfinite(mv_px)) || any(abs(mv_px) > 65504.0)) mv_px = 0.0;
    float2 mv = mv_px * float2(inv_w, inv_h);
    float2 prev_px = float2(id.xy) + 0.5 + mv_px;
    int2 p = clamp(int2(prev_px), int2(0, 0), int2((int)width - 1, (int)height - 1));
    float prev_lin = prev_depth.Load(int3(p, 0));
    float hitv = 0.0;
    if (has_hit != 0u) hitv = hit_distance(hit[id.xy]);
    float4 nr = normals[id.xy];
    float3 n = nr.rgb;
    float3 spec = saturate(specular_in[id.xy].rgb);
    float3 src_rad = rad.rgb;
    if (src_mode == 1u) {
        src_rad = filtered_in[id.xy].rgb;
    } else if (!any(rad.rgb > 0.0)) {
        if ((src_mode == 2u || src_mode == 4u)) {
            src_rad = filtered_in[id.xy].rgb;
        }
        if (alt_mode != 0u && (src_mode == 3u || src_mode == 4u)) {
            float3 a = alt_in[id.xy].rgb;
            if (any(a > 0.0)) src_rad = a;
        }
    }
#if DEMOD
    float3 signal = min(src_rad / max(spec, 0.01), float3(65504.0, 65504.0, 65504.0));
#else
    float3 signal = src_rad;
#endif
    signal_out[id.xy] = float4(signal, hitv);
    normals_out[id.xy] = float4(oct_encode(n), nr.a, 0.0);
    specular_out[id.xy] = float4(sqrt(spec), 1.0);
    depth_out[id.xy] = lin;
    motion_out[id.xy] = float4(mv, prev_lin - lin, 0.0);
}
"#;

    /// Spatial pass: 5x5 edge-stopping bilateral filter over the demodulated
    /// reflection signal, weighted by depth, normal, roughness, specular
    /// colour, luminance and hit distance.
    pub(super) const SPATIAL_HLSL: &str = r#"
#define RS "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0, numDescriptors=4), UAV(u0, numDescriptors=1))"
cbuffer Constants : register(b0) {
    uint width;
    uint height;
    float inv_w;
    float inv_h;
    float depth_sigma;
    float normal_power;
    float luma_sigma;
    float hit_sigma;
    float spec_sigma;
    float use_guides;
    float pad1;
    float pad2;
    float pad3;
    float pad4;
    float pad5;
    float pad6;
};
Texture2D<float4> signal_in : register(t0);
Texture2D<float> depth : register(t1);
Texture2D<float4> normals : register(t2);
Texture2D<float4> specular : register(t3);
RWTexture2D<float4> out_sig : register(u0);

float3 oct_decode(float2 e) {
    e = e * 2.0 - 1.0;
    float3 n = float3(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) {
        float2 t = (1.0 - abs(n.yx)) * float2(n.x >= 0.0 ? 1.0 : -1.0, n.y >= 0.0 ? 1.0 : -1.0);
        n.xy = t;
    }
    return normalize(n);
}
float lum(float3 c) {
    return dot(c, float3(0.2126, 0.7152, 0.0722));
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    int2 c = int2(id.xy);
    float4 s0 = signal_in[c];
    float d0 = depth[c];
    if (!(d0 > 0.0) || !isfinite(d0)) {
        out_sig[c] = s0;
        return;
    }
    bool guides = use_guides > 0.5;
    float3 n0 = oct_decode(normals[c].xy);
    float r0 = normals[c].a;
    float3 sp0 = specular[c].rgb;
    float l0 = lum(s0.rgb);
    float h0 = s0.a;
    int2 maxp = int2((int)width - 1, (int)height - 1);
    float3 sum = 0.0;
    float wsum = 0.0;
    [unroll]
    for (int dy = -2; dy <= 2; dy++) {
        [unroll]
        for (int dx = -2; dx <= 2; dx++) {
            int2 p = clamp(c + int2(dx, dy), int2(0, 0), maxp);
            float4 s1 = signal_in[p];
            float d1 = depth[p];
            if (!(d1 > 0.0) || !isfinite(d1)) continue;
            float r2 = float(dx * dx + dy * dy);
            float w = exp(-r2 * 0.3);
            float dd = abs(d1 - d0) / max(min(d1, d0) * depth_sigma, 1e-4);
            w *= 1.0 / (1.0 + dd * dd);
            if (guides) {
                float3 n1 = oct_decode(normals[p].xy);
                float r1 = normals[p].a;
                float3 sp1 = specular[p].rgb;
                float nd = saturate(dot(n0, n1));
                w *= pow(max(nd, 1e-4), normal_power);
                float rd = abs(r0 - r1);
                w *= exp(-rd * rd * 64.0);
                float sd = length(sp1 - sp0);
                w *= exp(-sd * sd * spec_sigma);
                float hd = abs(s1.a - h0) / max(h0 * hit_sigma, 1e-4);
                w *= 1.0 / (1.0 + hd * hd);
            }
            float l1 = lum(s1.rgb);
            float ld = abs(l1 - l0) / max(max(l1, l0) * luma_sigma, 1e-4);
            w *= 1.0 / (1.0 + ld * ld);
            sum += s1.rgb * w;
            wsum += w;
        }
    }
    out_sig[c] = float4(sum / max(wsum, 1e-5), s0.a);
}
"#;

    /// Temporal pass: motion-reprojected accumulation of the spatially filtered
    /// signal with depth disocclusion rejection and a 3x3 variance-clipped
    /// history, writing RGBA16F history (alpha 1 marks a valid texel).
    pub(super) const TEMPORAL_HLSL: &str = r#"
#define RS "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0, numDescriptors=7), UAV(u0, numDescriptors=1))"
cbuffer Constants : register(b0) {
    uint width;
    uint height;
    float inv_w;
    float inv_h;
    float history_weight;
    float clamp_k;
    float depth_threshold;
    float motion_limit;
    uint history_valid;
    float use_guides;
    uint pad1;
    uint pad2;
    uint pad3;
    uint pad4;
    uint pad5;
    uint pad6;
};
Texture2D<float4> current : register(t0);
Texture2D<float4> history : register(t1);
Texture2D<float4> motion : register(t2);
Texture2D<float> depth : register(t3);
Texture2D<float4> normals : register(t4);
Texture2D<float4> specular : register(t5);
Texture2D<float> prev_depth : register(t6);
RWTexture2D<float4> out_hist : register(u0);

float3 oct_decode(float2 e) {
    e = e * 2.0 - 1.0;
    float3 n = float3(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) {
        float2 t = (1.0 - abs(n.yx)) * float2(n.x >= 0.0 ? 1.0 : -1.0, n.y >= 0.0 ? 1.0 : -1.0);
        n.xy = t;
    }
    return normalize(n);
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    int2 c = int2(id.xy);
    float4 cur = current[c];
    float d = depth[c];
    if (!(d > 0.0) || !isfinite(d)) {
        out_hist[c] = float4(cur.rgb, 1.0);
        return;
    }
    bool guides = use_guides > 0.5;
    float3 n0 = oct_decode(normals[c].xy);
    int2 maxp = int2((int)width - 1, (int)height - 1);
    // 3x3 neighborhood statistics over similar surfaces for variance clipping.
    float3 sum = cur.rgb;
    float3 sum2 = cur.rgb * cur.rgb;
    float wsum = 1.0;
    [unroll]
    for (int dy = -1; dy <= 1; dy++) {
        [unroll]
        for (int dx = -1; dx <= 1; dx++) {
            if (dx == 0 && dy == 0) continue;
            int2 p = clamp(c + int2(dx, dy), int2(0, 0), maxp);
            float dp = depth[p];
            if (!(dp > 0.0) || !isfinite(dp)) continue;
            if (guides) {
                float3 np = oct_decode(normals[p].xy);
                if (dot(n0, np) < 0.85) continue;
            }
            if (abs(dp - d) > d * 0.05) continue;
            float3 col = current[p].rgb;
            sum += col;
            sum2 += col * col;
            wsum += 1.0;
        }
    }
    float3 mean = sum / wsum;
    float3 var = max(sum2 / wsum - mean * mean, 0.0);
    float3 std = sqrt(var);
    float3 lo = max(mean - clamp_k * std, 0.0);
    float3 hi = mean + clamp_k * std;

    float2 mv = motion[c].xy;
    float2 uv = (float2(id.xy) + 0.5) * float2(inv_w, inv_h);
    float2 prev_uv = uv + mv;
    bool valid = history_valid != 0u
        && all(isfinite(mv))
        && abs(mv.x) <= motion_limit * inv_w
        && abs(mv.y) <= motion_limit * inv_h
        && prev_uv.x >= 0.0 && prev_uv.x <= 1.0
        && prev_uv.y >= 0.0 && prev_uv.y <= 1.0;
    float3 hist = 0.0;
    if (valid) {
        float2 prev_px = prev_uv * float2(width, height) - 0.5;
        float2 fl = floor(prev_px);
        float2 f = prev_px - fl;
        int2 b0 = clamp(int2(fl), int2(0, 0), maxp);
        int2 b1 = clamp(int2(fl) + int2(1, 0), int2(0, 0), maxp);
        int2 b2 = clamp(int2(fl) + int2(0, 1), int2(0, 0), maxp);
        int2 b3 = clamp(int2(fl) + int2(1, 1), int2(0, 0), maxp);
        float4 h00 = history.Load(int3(b0, 0));
        float4 h10 = history.Load(int3(b1, 0));
        float4 h01 = history.Load(int3(b2, 0));
        float4 h11 = history.Load(int3(b3, 0));
        float w00 = (1.0 - f.x) * (1.0 - f.y);
        float w10 = f.x * (1.0 - f.y);
        float w01 = (1.0 - f.x) * f.y;
        float w11 = f.x * f.y;
        float hv = h00.a * w00 + h10.a * w10 + h01.a * w01 + h11.a * w11;
        hist = (h00.rgb * w00 + h10.rgb * w10 + h01.rgb * w01 + h11.rgb * w11) / max(hv, 1e-4);
        float pd00 = prev_depth.Load(int3(b0, 0));
        float pd10 = prev_depth.Load(int3(b1, 0));
        float pd01 = prev_depth.Load(int3(b2, 0));
        float pd11 = prev_depth.Load(int3(b3, 0));
        float pd = pd00 * w00 + pd10 * w10 + pd01 * w01 + pd11 * w11;
        if (hv < 0.5) valid = false;
        if (!(pd > 0.0) || !isfinite(pd)) {
            valid = false;
        } else {
            float dd = abs(pd - d) / max(d, 1e-4);
            if (dd > depth_threshold) valid = false;
        }
    }
    float3 result;
    if (!valid) {
        result = cur.rgb;
    } else {
        float3 hc = clamp(hist, lo, hi);
        float hw = saturate(history_weight);
        float3 diff = abs(hc - cur.rgb);
        float3 scale = max(abs(mean) + std, float3(1e-3, 1e-3, 1e-3));
        float rel = max(diff.x / scale.x, max(diff.y / scale.y, diff.z / scale.z));
        hw *= 1.0 / (1.0 + rel * rel * 0.5);
        result = lerp(cur.rgb, hc, hw);
    }
    out_hist[c] = float4(max(result, 0.0), 1.0);
}
"#;

    /// Copies the denoiser's output (RGBA16F) into the title's reflection radiance
    /// (R11G11B10), clamping negatives and replacing non-finite values.
    pub(super) const WRITEBACK_HLSL: &str = r#"
#ifndef DEMOD
#define DEMOD 1
#endif
#ifndef MAGENTA
#define MAGENTA 0
#endif
#define RS "RootConstants(num32BitConstants=4, b0), DescriptorTable(SRV(t0, numDescriptors=1), UAV(u0, numDescriptors=1), SRV(t1, numDescriptors=1))"
cbuffer Constants : register(b0) {
    uint width;
    uint height;
    uint demod_flag;
    uint pad1;
};
Texture2D<float4> src : register(t0);
RWTexture2D<float3> dst : register(u0);
Texture2D<float4> albedo : register(t1);

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    float3 c = src[id.xy].rgb;
    c = all(isfinite(c)) ? max(c, 0.0) : float3(0.0, 0.0, 0.0);
#if DEMOD
    if (demod_flag != 0u) c *= saturate(albedo[id.xy].rgb);
#endif
#if MAGENTA
    c = float3(8.0, 0.0, 8.0);
#endif
    dst[id.xy] = c;
}
"#;

    fn demod_enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| match std::env::var("LARP_RAYREGEN_DEMOD") {
            Ok(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"),
            Err(_) => true,
        })
    }

    fn marker_file(name: &str) -> bool {
        std::env::var_os("APPDATA")
            .map(|dir| std::path::PathBuf::from(dir).join("app.skuza.vodka").join(name).is_file())
            .unwrap_or(false)
    }

    /// Debug: write solid magenta over the reflection target instead of the
    /// denoised result, to see where the target lands on screen.
    fn magenta_on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| env_on("LARP_RAYREGEN_MAGENTA") || marker_file("larp-rayregen-magenta.on"))
    }

    /// Debug: dump the frame's buffers at one frame into `%APPDATA%\app.skuza.vodka\rayregen_dump`
    /// (or `LARP_RAYREGEN_DUMP`), when `LARP_RAYREGEN_DUMP=1` or the marker
    /// `larp-rayregen-dump.on` is present.
    fn dump_requested() -> Option<(std::path::PathBuf, u64)> {
        static REQ: std::sync::OnceLock<Option<(std::path::PathBuf, u64)>> = std::sync::OnceLock::new();
        REQ.get_or_init(|| {
            let env = std::env::var("LARP_RAYREGEN_DUMP").ok();
            let on = match env.as_deref().map(str::trim) {
                Some(v) => !matches!(v.to_ascii_lowercase().as_str(), "" | "0" | "off" | "false" | "no"),
                None => marker_file("larp-rayregen-dump.on"),
            };
            if !on {
                return None;
            }
            let dir = match env.as_deref().map(str::trim) {
                Some(v) if !matches!(v.to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes") => {
                    std::path::PathBuf::from(v)
                }
                _ => std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("app.skuza.vodka").join("rayregen_dump"),
            };
            let frame = std::env::var("LARP_RAYREGEN_DUMP_FRAME").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(180);
            Some((dir, frame))
        })
        .clone()
    }

    fn bytes_per_pixel(format: u32) -> usize {
        match format {
            26 => 4, // R11G11B10_FLOAT
            10 => 8, // R16G16B16A16_FLOAT
            54 => 2, // R16_FLOAT
            41 => 4, // R32_FLOAT
            _ => 4,
        }
    }

    struct Dumped {
        path: std::path::PathBuf,
        meta: String,
        data: Vec<u8>,
    }

    impl Drop for Dumped {
        fn drop(&mut self) {
            if let Some(dir) = self.path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&self.path, &self.data);
            let _ = std::fs::write(self.path.with_extension("txt"), &self.meta);
        }
    }

    pub(crate) fn dump_texture(list: &HostList, device: &ID3D12Device, texture: &ID3D12Resource, name: &str, dir: &std::path::Path) {
        // SAFETY: live texture.
        let desc = unsafe { texture.GetDesc() };
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        let format = desc.Format.0 as u32;
        let row = w * bytes_per_pixel(format);
        // SAFETY: open list; live texture.
        let Some((buffer, _)) = crate::capture::read_back(device, &list.list, texture) else { return };
        let mut holder = Box::new(Dumped {
            path: dir.join(format!("{name}.bin")),
            meta: format!("{w} {h} {row} {format}\n"),
            data: vec![0u8; row * h],
        });
        let ptr = holder.data.as_mut_ptr();
        list.hold(holder);
        list.defer_read_back(buffer, ptr, [row, h, row]);
    }

    pub(crate) fn dump_own(list: &HostList, device: &ID3D12Device, texture: &ID3D12Resource, from: D3D12_RESOURCE_STATES, name: &str, dir: &std::path::Path) {
        // SAFETY: open list; live texture.
        unsafe { list.list.ResourceBarrier(&[crate::host::transition(texture, from, D3D12_RESOURCE_STATE_COPY_SOURCE)]) };
        dump_texture(list, device, texture, name, dir);
        // SAFETY: open list; live texture.
        unsafe { list.list.ResourceBarrier(&[crate::host::transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, from)]) };
    }

    pub(crate) fn dump_title(list: &HostList, device: &ID3D12Device, texture: &ID3D12Resource, title: usize, from: u32, name: &str, dir: &std::path::Path) {
        crate::barriers::title_transition(list, title, u32::MAX, from, 0x800);
        dump_texture(list, device, texture, name, dir);
        crate::barriers::title_transition(list, title, u32::MAX, 0x800, from);
    }

    /// Where the denoiser's signal comes from: 0 = the title's sparse raw reflection
    /// samples, 1 = its dense filtered radiance, 2 = raw where present else filtered,
    /// 3 = raw where present else the second radiance input, 4 = that then filtered.
    fn src_mode() -> u32 {
        static MODE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *MODE.get_or_init(|| match std::env::var("LARP_RAYREGEN_SRC") {
            Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
                "raw" => 0,
                "filtered" => 1,
                "hybrid" => 2,
                "alt" => 3,
                _ => 4,
            },
            Err(_) => 4,
        })
    }

    fn src_mode_name() -> &'static str {
        match src_mode() {
            0 => "raw",
            1 => "filtered",
            2 => "hybrid",
            3 => "alt",
            _ => "alt-hybrid",
        }
    }

    fn depth_sigma() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_DEPTH_SIGMA", 0.02)
    }

    fn normal_power() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_NORMAL_POWER", 32.0)
    }

    fn luma_sigma() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_LUMA_SIGMA", 0.5)
    }

    fn hit_sigma() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_HIT_SIGMA", 0.1)
    }

    fn spec_sigma() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_SPEC_SIGMA", 16.0)
    }

    fn history_weight() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_HISTORY", 0.85).clamp(0.0, 0.98)
    }

    fn clamp_k() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_CLAMP", 2.0).max(0.0)
    }

    fn depth_reject() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_DEPTH_REJECT", 0.03).max(0.0)
    }

    fn motion_limit() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_MOTION_LIMIT", 64.0).max(0.0)
    }

    fn cut_distance() -> f32 {
        static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        env_f32_once(&V, "LARP_RAYREGEN_CUT", 1.0).max(0.0)
    }

    static WRITE_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static WRITE_INIT: std::sync::OnceLock<()> = std::sync::OnceLock::new();

    fn write_enabled() -> bool {
        WRITE_INIT.get_or_init(|| {
            // Off unless asked for: until the denoised reflections beat the title's own,
            // the game keeps its original picture (F12 toggles it live for experiments).
            let on = match std::env::var("LARP_RAYREGEN_WRITE") {
                Ok(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"),
                Err(_) => false,
            };
            WRITE_ON.store(on, std::sync::atomic::Ordering::Relaxed);
        });
        WRITE_ON.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// F12 toggles the write-back live for A/B comparison (title reflections
    /// against the denoised ones) without restarting.
    fn poll_write_toggle() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static DOWN: AtomicBool = AtomicBool::new(false);
        // SAFETY: plain Win32 keyboard state query.
        let down = unsafe {
            (windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x7B) as u16 & 0x8000) != 0
        };
        let was = DOWN.swap(down, Ordering::Relaxed);
        if down && !was {
            let _ = write_enabled();
            let on = !WRITE_ON.fetch_xor(true, Ordering::Relaxed);
            tracing::info!(write_back = on, "Ray Regeneration (custom): write-back toggled (F12)");
            crate::overlay::show_note_at(
                crate::overlay::NotePlace::Top,
                crate::overlay::NoteCard {
                    title: crate::ui_lang::t("FSR 光线重建", "FSR Ray Regeneration").to_string(),
                    detail: if on {
                        crate::ui_lang::t("降噪写回：开", "Denoised write-back: ON").to_string()
                    } else {
                        crate::ui_lang::t("降噪写回：关（原版反射）", "Denoised write-back: OFF (title reflections)").to_string()
                    },
                    tag: "F12".to_string(),
                    accent: if on { crate::overlay::NoteAccent::On } else { crate::overlay::NoteAccent::Brand },
                },
            );
        }
    }

    pub(crate) struct FrameInput<'a> {
        pub render: [u32; 2],
        /// The title's raw (unfiltered) reflection radiance, read as a shader resource.
        pub radiance: &'a ID3D12Resource,
        /// The title resource behind `radiance` (for diagnostics transitions).
        pub radiance_title: usize,
        /// The title's second reflection radiance input (compute-trace t1[120]), if present.
        pub radiance_alt: Option<(&'a ID3D12Resource, usize)>,
        /// The title's filtered reflection radiance target (written back as unordered access).
        pub radiance_out: &'a ID3D12Resource,
        /// The title resource behind `radiance_out` (for diagnostics transitions).
        pub radiance_out_title: usize,
        pub depth: &'a ID3D12Resource,
        /// The format the title's depth view uses (e.g. R32_FLOAT_X8X24_TYPELESS on an R32G8X24_TYPELESS texture).
        pub depth_format: u32,
        pub vectors: &'a ID3D12Resource,
        /// The format the title's vectors view uses (R16G16_FLOAT or R32G32_FLOAT).
        pub vectors_format: u32,
        /// The title's G-buffer guides (opaque reflections only; none for water).
        pub guides: Option<&'a crate::rr::Guides>,
        pub view: crate::rr::View,
        pub jitter: [f32; 2],
        /// Water reflection mode: radiance as-is, no albedo demodulation or guides.
        pub water: bool,
    }

    struct Frame {
        size: [u32; 2],
        water: bool,
        signal_in: ID3D12Resource,
        normals: ID3D12Resource,
        specular: ID3D12Resource,
        motion: ID3D12Resource,
        spatial: ID3D12Resource,
        depth: [ID3D12Resource; 2],
        history: [ID3D12Resource; 2],
        /// Bound in the hit slot when the title has no hit-distance guide (never read then).
        dummy_hit: ID3D12Resource,
        /// Current states of the nine resources above: 0 signal, 1 normals,
        /// 2 specular, 3 motion, 4 spatial, 5/6 depth, 7/8 history.
        states: [D3D12_RESOURCE_STATES; 9],
        prev: usize,
        root_prepare: ID3D12RootSignature,
        pso_prepare: ID3D12PipelineState,
        root_spatial: ID3D12RootSignature,
        pso_spatial: ID3D12PipelineState,
        root_temporal: ID3D12RootSignature,
        pso_temporal: ID3D12PipelineState,
        root_write: ID3D12RootSignature,
        pso_write: ID3D12PipelineState,
        heap: ID3D12DescriptorHeap,
        /// One token per descriptor slot: held by the list that names the slot's views
        /// until the list has run and been reset, so a slot is rewritten only once free.
        tokens: Vec<std::sync::Arc<()>>,
        next: usize,
        frames: u64,
        last_position: Option<[f32; 3]>,
    }

    // SAFETY: D3D12 objects are reached only under `FRAMES`'s lock.
    unsafe impl Send for Frame {}

    /// Two independent denoiser states: index 0 opaque reflections, 1 water.
    static FRAMES: Mutex<[Option<Frame>; 2]> = Mutex::new([None, None]);
    static FAILED: Mutex<[Option<String>; 2]> = Mutex::new([None, None]);

    pub(crate) fn active() -> bool {
        super::asked()
    }

    fn texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> Result<ID3D12Resource, String> {
        let mut t: Option<ID3D12Resource> = None;
        // SAFETY: plain committed texture creation.
        unsafe {
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: u64::from(size[0]),
                        Height: size[1],
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: format,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                        ..Default::default()
                    },
                    state,
                    None,
                    &mut t,
                )
                .map_err(|e| format!("texture {format:?}: {e}"))?;
        }
        t.ok_or_else(|| format!("texture {format:?}: none"))
    }

    impl Frame {
        fn new(device: &ID3D12Device, size: [u32; 2], water: bool) -> Result<Frame, String> {
            let demod = u32::from(demod_enabled());
            let magenta = u32::from(magenta_on());
            let prepare_src = format!("#define DEMOD {demod}\n{PREPARE_HLSL}");
            let write_src = format!("#define DEMOD {demod}\n#define MAGENTA {magenta}\n{WRITEBACK_HLSL}");
            let compile = |name: &str, src: &str| -> Result<Vec<u8>, String> {
                crate::host::compile(src, windows::core::s!("main"), windows::core::s!("cs_5_1"))
                    .map_err(|e| format!("{name} HLSL compile: {e}"))
            };
            let prepare_code = compile("prepare", &prepare_src)?;
            let spatial_code = compile("spatial", SPATIAL_HLSL)?;
            let temporal_code = compile("temporal", TEMPORAL_HLSL)?;
            let write_code = compile("write-back", &write_src)?;
            // SAFETY: valid compiled DXBC with `[RootSignature(RS)]`.
            let (root_prepare, pso_prepare, root_spatial, pso_spatial, root_temporal, pso_temporal, root_write, pso_write, heap) = unsafe {
                let make = |code: &[u8]| -> Result<(ID3D12RootSignature, ID3D12PipelineState), String> {
                    let root: ID3D12RootSignature = device.CreateRootSignature(0, code).map_err(|e| format!("CreateRootSignature: {e}"))?;
                    let pso: ID3D12PipelineState = device
                        .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                            pRootSignature: std::mem::transmute_copy(&root),
                            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                            ..Default::default()
                        })
                        .map_err(|e| format!("CreateComputePipelineState: {e}"))?;
                    Ok((root, pso))
                };
                let (rp, pp) = make(&prepare_code)?;
                let (rs, ps) = make(&spatial_code)?;
                let (rt, pt) = make(&temporal_code)?;
                let (rw, pw) = make(&write_code)?;
                let heap: ID3D12DescriptorHeap = device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: SLOTS * VIEWS,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        ..Default::default()
                    })
                    .map_err(|e| format!("descriptor heap: {e}"))?;
                (rp, pp, rs, ps, rt, pt, rw, pw, heap)
            };
            let fmt = DXGI_FORMAT_R16G16B16A16_FLOAT;
            let common = D3D12_RESOURCE_STATE_COMMON;
            // Water mode has no G-buffer guides: its guide slots are never read or written.
            let guide_size = if water { [1, 1] } else { size };
            Ok(Frame {
                size,
                water,
                signal_in: texture(device, size, fmt, common)?,
                normals: texture(device, guide_size, fmt, common)?,
                specular: texture(device, guide_size, fmt, common)?,
                motion: texture(device, guide_size, fmt, common)?,
                spatial: texture(device, size, fmt, common)?,
                depth: [texture(device, size, DXGI_FORMAT_R32_FLOAT, common)?, texture(device, size, DXGI_FORMAT_R32_FLOAT, common)?],
                history: [texture(device, size, fmt, common)?, texture(device, size, fmt, common)?],
                dummy_hit: texture(device, [1, 1], DXGI_FORMAT_R16_FLOAT, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)?,
                states: [common; 9],
                prev: 1,
                root_prepare,
                pso_prepare,
                root_spatial,
                pso_spatial,
                root_temporal,
                pso_temporal,
                root_write,
                pso_write,
                heap,
                tokens: (0..SLOTS).map(|_| std::sync::Arc::new(())).collect(),
                next: 0,
                frames: 0,
                last_position: None,
            })
        }

        fn res_at(&self, idx: usize) -> &ID3D12Resource {
            match idx {
                0 => &self.signal_in,
                1 => &self.normals,
                2 => &self.specular,
                3 => &self.motion,
                4 => &self.spatial,
                5 => &self.depth[0],
                6 => &self.depth[1],
                7 => &self.history[0],
                _ => &self.history[1],
            }
        }

        fn want(&mut self, idx: usize, to: D3D12_RESOURCE_STATES, barriers: &mut Vec<D3D12_RESOURCE_BARRIER>) {
            if self.states[idx] != to {
                let from = self.states[idx];
                barriers.push(crate::host::transition(self.res_at(idx), from, to));
                self.states[idx] = to;
            }
        }

        fn record(&mut self, list: &HostList, input: &FrameInput) -> Result<(), String> {
            let device = &crate::host::host().ok_or("no host device")?.device;
            let render = self.size;
            let cur = 1 - self.prev;
            let prev = self.prev;
            let dcur = 5 + cur;
            let dprev = 5 + prev;
            let hcur = 7 + cur;
            let hprev = 7 + prev;

            // Camera cut: a large jump in camera position invalidates the history.
            let cut = match self.last_position {
                Some(p) => {
                    let dx = p[0] - input.view.position[0];
                    let dy = p[1] - input.view.position[1];
                    let dz = p[2] - input.view.position[2];
                    dx * dx + dy * dy + dz * dz > cut_distance() * cut_distance()
                }
                None => true,
            };
            self.last_position = Some(input.view.position);
            let history_valid = self.frames > 0 && !cut;
            let dump = dump_requested().filter(|(_, f)| *f == self.frames);
            let do_write = write_enabled() || magenta_on() || dump.is_some();
            if cut && self.frames > 0 {
                static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tracing::info!(frame = self.frames, "Ray Regeneration (custom): camera cut, history reset");
                }
            }

            // The title's filtered radiance is unordered access; make it readable for
            // the prepare pass (dense signal / alt fill), restored before write-back.
            // Water's traced buffer is already bound as a shader resource.
            if !self.water {
                crate::barriers::title_transition(list, input.radiance_out_title, u32::MAX, 0x8, 0x40);
            }
            let mut barriers: Vec<D3D12_RESOURCE_BARRIER> = Vec::with_capacity(16);
            for i in [0usize, 1, 2, 3, 4, dcur, hcur] {
                self.want(i, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, &mut barriers);
            }
            for i in [dprev, hprev] {
                self.want(i, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, &mut barriers);
            }
            list.note_gpu_work();
            // SAFETY: an open list; the barriers name live resources.
            if !barriers.is_empty() {
                unsafe { list.list.ResourceBarrier(&barriers) };
            }

            // A slot of views no list on the card names, held by this list until it has run.
            let slot = {
                let len = self.tokens.len();
                let free = (0..len)
                    .map(|i| (self.next + i) % len)
                    .find(|&s| std::sync::Arc::strong_count(&self.tokens[s]) == 1);
                match free {
                    Some(s) => {
                        self.next = (s + 1) % len;
                        list.hold(Box::new(self.tokens[s].clone()));
                        s as u32
                    }
                    None => (self.frames % u64::from(SLOTS)) as u32,
                }
            };
            let base = slot * VIEWS;
            let hit_tex = input.guides.and_then(|g| g.hit.as_ref());
            let normals_tex = input.guides.map_or(&self.normals, |g| &g.normals);
            let specular_tex = input.guides.map_or(&self.specular, |g| &g.specular);
            // SAFETY: views of live resources into a slot no list on the card names (8 slots).
            let (gpu_step, gpu_base) = unsafe {
                let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
                let start = self.heap.GetCPUDescriptorHandleForHeapStart().ptr + base as usize * step;
                let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i as usize * step };
                let srv = |format: DXGI_FORMAT| D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: format,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
                };
                let uav = |format: DXGI_FORMAT| D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: format,
                    ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV::default() },
                };
                // Prepare pass (views 0..13).
                device.CreateShaderResourceView(input.radiance, Some(&srv(DXGI_FORMAT_R11G11B10_FLOAT)), at(0));
                device.CreateShaderResourceView(input.depth, Some(&srv(DXGI_FORMAT(input.depth_format as i32))), at(1));
                device.CreateShaderResourceView(input.vectors, Some(&srv(DXGI_FORMAT(input.vectors_format as i32))), at(2));
                device.CreateShaderResourceView(normals_tex, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(3));
                device.CreateShaderResourceView(hit_tex.unwrap_or(&self.dummy_hit), Some(&srv(DXGI_FORMAT_R16_FLOAT)), at(4));
                device.CreateShaderResourceView(&self.depth[prev], Some(&srv(DXGI_FORMAT_R32_FLOAT)), at(5));
                device.CreateShaderResourceView(specular_tex, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(6));
                device.CreateShaderResourceView(input.radiance_out, Some(&srv(DXGI_FORMAT_R11G11B10_FLOAT)), at(7));
                device.CreateShaderResourceView(input.radiance_alt.map_or(input.radiance_out, |(t, _)| t), Some(&srv(DXGI_FORMAT_R11G11B10_FLOAT)), at(8));
                device.CreateUnorderedAccessView(&self.signal_in, None, Some(&uav(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(9));
                device.CreateUnorderedAccessView(&self.normals, None, Some(&uav(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(10));
                device.CreateUnorderedAccessView(&self.specular, None, Some(&uav(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(11));
                device.CreateUnorderedAccessView(&self.depth[cur], None, Some(&uav(DXGI_FORMAT_R32_FLOAT)), at(12));
                device.CreateUnorderedAccessView(&self.motion, None, Some(&uav(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(13));
                // Spatial pass (views 14..18).
                device.CreateShaderResourceView(&self.signal_in, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(14));
                device.CreateShaderResourceView(&self.depth[cur], Some(&srv(DXGI_FORMAT_R32_FLOAT)), at(15));
                device.CreateShaderResourceView(&self.normals, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(16));
                device.CreateShaderResourceView(&self.specular, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(17));
                device.CreateUnorderedAccessView(&self.spatial, None, Some(&uav(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(18));
                // Temporal pass (views 19..26).
                device.CreateShaderResourceView(&self.spatial, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(19));
                device.CreateShaderResourceView(&self.history[prev], Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(20));
                device.CreateShaderResourceView(&self.motion, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(21));
                device.CreateShaderResourceView(&self.depth[cur], Some(&srv(DXGI_FORMAT_R32_FLOAT)), at(22));
                device.CreateShaderResourceView(&self.normals, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(23));
                device.CreateShaderResourceView(&self.specular, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(24));
                device.CreateShaderResourceView(&self.depth[prev], Some(&srv(DXGI_FORMAT_R32_FLOAT)), at(25));
                device.CreateUnorderedAccessView(&self.history[cur], None, Some(&uav(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(26));
                // Write-back pass (views 27..29).
                device.CreateShaderResourceView(&self.history[cur], Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(27));
                device.CreateUnorderedAccessView(input.radiance_out, None, Some(&uav(DXGI_FORMAT_R11G11B10_FLOAT)), at(28));
                device.CreateShaderResourceView(specular_tex, Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(29));
                let gstep = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as u64;
                let gbase = self.heap.GetGPUDescriptorHandleForHeapStart().ptr + base as u64 * gstep;
                (gstep, gbase)
            };
            let table_at = |off: u32| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu_base + off as u64 * gpu_step };

            let inv_w = 1.0 / render[0] as f32;
            let inv_h = 1.0 / render[1] as f32;
            let groups = (render[0].div_ceil(GROUP), render[1].div_ceil(GROUP), 1);
            let proj = input.view.projection;

            // Pass 0: guides and demodulated signal.
            let water = self.water;
            let prepare_words: [u32; 16] = [
                render[0],
                render[1],
                proj[2][2].to_bits(),
                proj[3][2].to_bits(),
                inv_w.to_bits(),
                inv_h.to_bits(),
                u32::from(!water && hit_tex.is_some()),
                if water { 0 } else { src_mode() },
                u32::from(!water && input.radiance_alt.is_some()),
                u32::from(water),
                0,
                0,
                0,
                0,
                0,
                0,
            ];
            // SAFETY: open list, our heap and compiled root signature/PSO.
            unsafe {
                list.list.SetDescriptorHeaps(&[Some(self.heap.clone())]);
                list.list.SetComputeRootSignature(&self.root_prepare);
                list.list.SetPipelineState(&self.pso_prepare);
                list.list.SetComputeRoot32BitConstants(0, 16, prepare_words.as_ptr().cast(), 0);
                list.list.SetComputeRootDescriptorTable(1, table_at(0));
                list.list.Dispatch(groups.0, groups.1, 1);
            }
            // The guide outputs become shader resources for the next passes; the title's
            // filtered radiance goes back to unordered access for the write-back.
            let mut after: Vec<D3D12_RESOURCE_BARRIER> = Vec::with_capacity(8);
            for i in [0usize, 1, 2, 3, dcur] {
                self.want(i, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, &mut after);
            }
            // SAFETY: open list; live resources.
            if !after.is_empty() {
                unsafe { list.list.ResourceBarrier(&after) };
            }
            crate::barriers::title_transition(list, input.radiance_out_title, u32::MAX, 0x40, 0x8);
            if let Some((dir, _)) = &dump {
                tracing::info!(frame = self.frames, dir = %dir.display(), water, "Ray Regeneration (custom): dumping real-frame buffers");
                if water {
                    dump_title(list, device, input.radiance, input.radiance_title, 0x8, "water_in", dir);
                } else {
                    dump_title(list, device, input.radiance, input.radiance_title, 0x40, "raw", dir);
                    if let Some((alt, alt_title)) = input.radiance_alt {
                        dump_title(list, device, alt, alt_title, 0x40, "alt", dir);
                    }
                }
                dump_own(list, device, &self.signal_in, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, "signal_in", dir);
                if !water {
                    dump_own(list, device, &self.motion, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, "motion", dir);
                }
                dump_own(list, device, &self.depth[cur], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, "linear_depth", dir);
            }

            // Pass 1: spatial bilateral filter.
            let spatial_words: [u32; 16] = [
                render[0],
                render[1],
                inv_w.to_bits(),
                inv_h.to_bits(),
                depth_sigma().to_bits(),
                normal_power().to_bits(),
                luma_sigma().to_bits(),
                hit_sigma().to_bits(),
                spec_sigma().to_bits(),
                f32::from(!water).to_bits(),
                0,
                0,
                0,
                0,
                0,
                0,
            ];
            // SAFETY: open list; our heap, root signature/PSO and views 14..18.
            unsafe {
                list.list.SetComputeRootSignature(&self.root_spatial);
                list.list.SetPipelineState(&self.pso_spatial);
                list.list.SetComputeRoot32BitConstants(0, 16, spatial_words.as_ptr().cast(), 0);
                list.list.SetComputeRootDescriptorTable(1, table_at(14));
                list.list.Dispatch(groups.0, groups.1, 1);
            }
            let mut to_srv: Vec<D3D12_RESOURCE_BARRIER> = Vec::with_capacity(2);
            self.want(4, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, &mut to_srv);
            // SAFETY: open list; live resource.
            if !to_srv.is_empty() {
                unsafe { list.list.ResourceBarrier(&to_srv) };
            }
            if let Some((dir, _)) = &dump {
                dump_own(list, device, &self.spatial, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, "spatial", dir);
            }

            // Pass 2: temporal accumulation.
            let temporal_words: [u32; 16] = [
                render[0],
                render[1],
                inv_w.to_bits(),
                inv_h.to_bits(),
                history_weight().to_bits(),
                clamp_k().to_bits(),
                depth_reject().to_bits(),
                motion_limit().to_bits(),
                u32::from(history_valid),
                f32::from(!water).to_bits(),
                0,
                0,
                0,
                0,
                0,
                0,
            ];
            // SAFETY: open list; our heap, root signature/PSO and views 19..26.
            unsafe {
                list.list.SetComputeRootSignature(&self.root_temporal);
                list.list.SetPipelineState(&self.pso_temporal);
                list.list.SetComputeRoot32BitConstants(0, 16, temporal_words.as_ptr().cast(), 0);
                list.list.SetComputeRootDescriptorTable(1, table_at(19));
                list.list.Dispatch(groups.0, groups.1, 1);
            }
            let mut to_srv: Vec<D3D12_RESOURCE_BARRIER> = Vec::with_capacity(2);
            self.want(hcur, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, &mut to_srv);
            // SAFETY: open list; live resource.
            if !to_srv.is_empty() {
                unsafe { list.list.ResourceBarrier(&to_srv) };
            }

            if let Some((dir, _)) = &dump {
                if !water {
                    dump_title(list, device, input.radiance_out, input.radiance_out_title, 0x8, "filtered_pre", dir);
                }
                dump_own(list, device, &self.history[cur], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, "history", dir);
            }
            if do_write {
                let write_words = [render[0], render[1], u32::from(!water), 0];
                // SAFETY: open list; our heap, root signature/PSO and views 27..29.
                unsafe {
                    list.list.SetComputeRootSignature(&self.root_write);
                    list.list.SetPipelineState(&self.pso_write);
                    list.list.SetComputeRoot32BitConstants(0, 4, write_words.as_ptr().cast(), 0);
                    list.list.SetComputeRootDescriptorTable(1, table_at(27));
                    list.list.Dispatch(groups.0, groups.1, 1);
                }
            }
            if let Some((dir, _)) = &dump {
                dump_title(list, device, input.radiance_out, input.radiance_out_title, 0x8, if water { "water_output" } else { "output" }, dir);
            }
            if water {
                // Hand the traced buffer back to the title's water resolve as a shader resource.
                crate::barriers::title_transition(list, input.radiance_out_title, u32::MAX, 0x8, 0x40);
            }
            self.prev = cur;
            self.frames += 1;
            list.keep(&self.heap);
            Ok(())
        }
    }

    pub(crate) fn record_frame(list: &HostList, input: &FrameInput) -> Result<(), String> {
        poll_write_toggle();
        let mode = usize::from(input.water);
        if let Some(why) = FAILED.lock().unwrap_or_else(|e| e.into_inner())[mode].as_ref() {
            return Err(why.clone());
        }
        let device = &crate::host::host().ok_or("no host device")?.device;
        let mut held = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
        if held[mode].is_none() {
            match Frame::new(device, input.render, input.water) {
                Ok(f) => {
                    tracing::info!(
                        size = ?input.render,
                        water = input.water,
                        src = src_mode_name(),
                        demod = demod_enabled(),
                        write = write_enabled(),
                        magenta = magenta_on(),
                        dump = dump_requested().is_some(),
                        spatial = format_args!(
                            "depth_sigma {:.4}, normal_power {:.1}, luma_sigma {:.2}, hit_sigma {:.2}, spec_sigma {:.1}",
                            depth_sigma(),
                            normal_power(),
                            luma_sigma(),
                            hit_sigma(),
                            spec_sigma()
                        ),
                        temporal = format_args!(
                            "history {:.2}, clamp_k {:.2}, depth_reject {:.3}, motion_limit {:.1}, cut {:.1}",
                            history_weight(),
                            clamp_k(),
                            depth_reject(),
                            motion_limit(),
                            cut_distance()
                        ),
                        "Ray Regeneration (custom): real-frame denoiser ready"
                    );
                    held[mode] = Some(f);
                }
                Err(why) => {
                    FAILED.lock().unwrap_or_else(|e| e.into_inner())[mode] = Some(why.clone());
                    return Err(why);
                }
            }
        }
        let frame = held[mode].as_mut().ok_or("no frame")?;
        if frame.size != input.render {
            return Err(format!("render size changed to {}x{}", input.render[0], input.render[1]));
        }
        let first = frame.frames == 0;
        if first {
            let proj = input.view.projection;
            tracing::info!(
                water = input.water,
                jitter = ?input.jitter,
                position = ?input.view.position,
                depth_ab = format_args!("{:.6},{:.6}", proj[2][2], proj[3][2]),
                scale = ?input.view.scale,
                "Ray Regeneration (custom): real-frame denoiser guides"
            );
        }
        let result = frame.record(list, input);
        match &result {
            Ok(()) => {
                if first || frame.frames % 600 == 0 {
                    tracing::info!(frame = frame.frames, size = ?frame.size, water = input.water, "Ray Regeneration (custom): real-frame denoiser dispatch ok");
                }
                if write_enabled() {
                    static WROTE: [std::sync::atomic::AtomicBool; 2] =
                        [std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicBool::new(false)];
                    if !WROTE[mode].swap(true, std::sync::atomic::Ordering::Relaxed) {
                        tracing::info!(water = input.water, "Ray Regeneration (custom): denoised radiance written back to the title's reflection buffer");
                    }
                }
            }
            Err(why) => {
                static ONCE: [std::sync::atomic::AtomicBool; 2] =
                    [std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicBool::new(false)];
                if !ONCE[mode].swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tracing::warn!(%why, water = input.water, "Ray Regeneration (custom): real-frame denoiser dispatch failed");
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_1_2_1() {
        assert_eq!(VERSION >> 22, 1);
        assert_eq!((VERSION >> 12) & 0x3ff, 2);
        assert_eq!(VERSION & 0xfff, 1);
    }

    #[test]
    fn real_frame_shaders_compile() {
        for (name, source) in [
            ("prepare", real::PREPARE_HLSL),
            ("spatial", real::SPATIAL_HLSL),
            ("temporal", real::TEMPORAL_HLSL),
            ("write-back", real::WRITEBACK_HLSL),
        ] {
            let code = crate::host::compile(source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("{name} HLSL: {e}"));
            assert!(!code.is_empty(), "{name} HLSL compiled empty");
        }
    }

    #[test]
    fn description_types_are_the_denoiser_effects() {
        assert_eq!(CREATE_DENOISER & 0xffff_0000, 0x0005_0000);
        assert_eq!(CREATE_DENOISER & 0xffff, 0x01);
        assert_eq!(QUERY_DENOISER_GPU_MEMORY & 0xffff, 0x82);
    }
}
