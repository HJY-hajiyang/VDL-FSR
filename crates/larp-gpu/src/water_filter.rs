//! Water reflection filter, adapted from WingVIn's `external/water.comp`
//! (whole mode: one ray per pixel). The title's temporal resolve blends the
//! last frames over the rays it sends from water; this pass runs after it and
//! takes the place of its output: a pixel gathers the rays around that fit the
//! slope of its own wave, keeps a temporal history of the filtered light, and
//! can brighten the result.
//!
//! Our history (filtered light, surfaces) lives in textures of our own; the
//! title's inputs (rays, distances, radiance, surfaces, depths) and outputs
//! (two packed R32_UINT targets) come from its resolve's descriptor table,
//! which `draw::water` reads before calling [`run`].

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::HostList;

/// Threads per group side (8x8 = 64).
const GROUP: u32 = 8;
/// Descriptor slots: a few frames in flight, each with its own views.
const SLOTS: u32 = 8;
/// Views per slot: 7 SRVs (t0..t6) and 4 UAVs (u0..u3).
const VIEWS: u32 = 11;

/// 0 off, 1 light, 2 standard.
static MODE: AtomicU8 = AtomicU8::new(2);
static STRONGER: AtomicBool = AtomicBool::new(false);

/// Sets the water filter's mode (`larp_hle::settings`): 0 off, 1 light,
/// 2 standard. Turning the filter off also turns the brighter reflections
/// off: they are made by the filter's pass.
pub fn ask_mode(mode: u8) {
    let mode = mode.min(2);
    MODE.store(mode, Ordering::Relaxed);
    if mode == 0 {
        STRONGER.store(false, Ordering::Relaxed);
    }
}

/// Turns the water filter on or off (`larp_hle::settings`).
pub fn ask_filter(on: bool) {
    ask_mode(if on { 2 } else { 0 });
}

/// Turns brighter water reflections on or off (`larp_hle::settings`); only
/// while the filter runs.
pub fn ask_stronger(on: bool) {
    STRONGER.store(on && enabled(), Ordering::Relaxed);
}

/// Whether the filter runs at all.
pub fn enabled() -> bool {
    MODE.load(Ordering::Relaxed) != 0
}

/// Whether the light mode runs: less averaging, more grain, sharper far water.
pub(crate) fn light() -> bool {
    MODE.load(Ordering::Relaxed) == 1
}

/// Set while the filter is off: its history is stale when it comes back.
static RESTART: AtomicBool = AtomicBool::new(false);

/// Called for a water resolve dispatch the filter left alone.
pub(crate) fn note_disabled() {
    RESTART.store(true, Ordering::Relaxed);
}

/// Whether the filtered light is brightened.
pub(crate) fn stronger() -> bool {
    STRONGER.load(Ordering::Relaxed) && enabled()
}

/// How much brighter, when [`stronger`] is on (`LARP_STRONGER_WATER_MUL`,
/// default 2.0).
pub(crate) fn boost() -> f32 {
    static BOOST: OnceLock<f32> = OnceLock::new();
    *BOOST.get_or_init(|| {
        std::env::var("LARP_STRONGER_WATER_MUL")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v > 0.0 && *v < 64.0)
            .unwrap_or(2.0)
    })
}

/// The scale the filtered light is written with (`LARP_WATER_FILTER_GAIN`,
/// default 1.0): the title's own output scale, for tuning.
pub(crate) fn gain() -> f32 {
    static GAIN: OnceLock<f32> = OnceLock::new();
    *GAIN.get_or_init(|| {
        std::env::var("LARP_WATER_FILTER_GAIN")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v > 0.0 && *v < 64.0)
            .unwrap_or(1.0)
    })
}

/// The camera constants the title's water resolve has bound (its constant
/// buffer at table slot 1, dword 152): rows 0..2 of the first block are the
/// view rotation (its columns are the camera's right, up and back axes), the
/// block at word 16 is the projection matrix, and words 48..50 the position.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cam {
    pub rotation: [[f32; 4]; 3],
    pub projection: [[f32; 4]; 4],
    pub position: [f32; 3],
}

impl Cam {
    /// Reads a camera from the constant buffer's bytes; none if the matrices
    /// are not a camera's.
    pub(crate) fn parse(bytes: &[u8]) -> Option<Cam> {
        if bytes.len() < 52 * 4 {
            return None;
        }
        let w = |i: usize| f32::from_le_bytes([bytes[i * 4], bytes[i * 4 + 1], bytes[i * 4 + 2], bytes[i * 4 + 3]]);
        let rotation = std::array::from_fn(|r| [w(r * 4), w(r * 4 + 1), w(r * 4 + 2), w(r * 4 + 3)]);
        let projection = std::array::from_fn(|r| [w(16 + r * 4), w(16 + r * 4 + 1), w(16 + r * 4 + 2), w(16 + r * 4 + 3)]);
        let position = [w(48), w(49), w(50)];
        let dot = |a: &[f32; 4], b: &[f32; 4]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let rotation_ok = (0..3).all(|i| {
            (0..3).all(|j| (dot(&rotation[i], &rotation[j]) - f32::from(u8::from(i == j))).abs() < 1e-3) && rotation[i][3] == 0.0
        });
        let projection_ok = projection[0][0] > 0.0
            && projection[1][1] > 0.0
            && projection[2][2].is_finite()
            && projection[3][2].is_finite()
            && projection[2][3] != 0.0;
        let position_ok = position.iter().all(|p| p.is_finite());
        (rotation_ok && projection_ok && position_ok).then_some(Cam { rotation, projection, position })
    }

    /// The camera's world-space axes: right, up, forward (the view's -z).
    fn axes(&self) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let col = |c: usize| [self.rotation[0][c], self.rotation[1][c], self.rotation[2][c]];
        let (right, up, back) = (col(0), col(1), col(2));
        (right, up, [-back[0], -back[1], -back[2]])
    }

    /// The previous camera's world-to-clip matrix (row-vector: `clip = [world,
    /// 1] * M`).
    fn prev_matrix(prev: &Cam) -> [[f32; 4]; 4] {
        let r = &prev.rotation;
        let p = prev.position;
        let mut wtv = [[0.0f32; 4]; 4];
        for i in 0..3 {
            wtv[i] = r[i];
        }
        for j in 0..3 {
            wtv[3][j] = -(p[0] * r[0][j] + p[1] * r[1][j] + p[2] * r[2][j]);
        }
        wtv[3][3] = 1.0;
        let mut m = [[0.0f32; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                m[i][j] = (0..4).map(|k| wtv[i][k] * prev.projection[k][j]).sum();
            }
        }
        m
    }
}

/// What [`run`] needs of the title's resolve dispatch.
pub(crate) struct Inputs<'a> {
    pub size: [u32; 2],
    pub rays: &'a ID3D12Resource,
    pub distances: &'a ID3D12Resource,
    pub radiance: &'a ID3D12Resource,
    pub surfaces: &'a ID3D12Resource,
    pub depths: &'a ID3D12Resource,
    pub out0: &'a ID3D12Resource,
    pub out1: &'a ID3D12Resource,
    pub cam: Cam,
    pub stronger: bool,
    pub boost: f32,
    pub light: bool,
}

struct Frame {
    size: [u32; 2],
    /// Filtered light (rgb) and confidence (a), RGBA16F, ping-pong.
    history: [ID3D12Resource; 2],
    /// Water surfaces, RGBA8, ping-pong.
    surfaces: [ID3D12Resource; 2],
    /// Current states: 0/1 history, 2/3 surfaces.
    states: [D3D12_RESOURCE_STATES; 4],
    prev: usize,
    frames: u64,
    last_frame: u64,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    heap: ID3D12DescriptorHeap,
    /// One token per descriptor slot: held by the list that names its views
    /// until the list has run and been reset.
    tokens: Vec<std::sync::Arc<()>>,
    next: usize,
    last_cam: Option<Cam>,
}

// SAFETY: D3D12 objects are reached only under `FRAME`'s lock.
unsafe impl Send for Frame {}

static FRAME: Mutex<Option<Frame>> = Mutex::new(None);
static FAILED: Mutex<Option<String>> = Mutex::new(None);
/// Set while a background thread builds the pass for the first water frame.
static BUILDING: AtomicBool = AtomicBool::new(false);

fn texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT) -> Result<ID3D12Resource, String> {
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
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut t,
            )
            .map_err(|e| format!("water filter texture {format:?}: {e}"))?;
    }
    t.ok_or_else(|| format!("water filter texture {format:?}: none"))
}

/// The pass's root signature: 40 root constants at `b0`, then a descriptor
/// table with 7 SRVs at `t0` and 4 UAVs at `u0`.
fn root_signature(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    let ranges = [
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 7,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        },
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
            NumDescriptors: 4,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 7,
        },
    ];
    let params = [
        crate::host::root_param_constants(0, 44),
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 2, pDescriptorRanges: ranges.as_ptr() },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    crate::host::root_signature_from_params(device, &params)
}

impl Frame {
    fn new(device: &ID3D12Device, size: [u32; 2]) -> Result<Frame, String> {
        let code = crate::host::compile(SHADER, s!("main"), s!("cs_5_1")).map_err(|e| format!("water filter HLSL: {e}"))?;
        // SAFETY: valid compiled DXBC and a root signature of our own.
        let (root, pso, heap) = unsafe {
            let root: ID3D12RootSignature = root_signature(device).map_err(|e| format!("water filter root signature: {e}"))?;
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
                .map_err(|e| format!("water filter pipeline: {e}"))?;
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: SLOTS * VIEWS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                })
                .map_err(|e| format!("water filter descriptor heap: {e}"))?;
            (root, pso, heap)
        };
        let fmt = DXGI_FORMAT_R16G16B16A16_FLOAT;
        let water = DXGI_FORMAT_R8G8B8A8_UNORM;
        Ok(Frame {
            size,
            history: [texture(device, size, fmt)?, texture(device, size, fmt)?],
            surfaces: [texture(device, size, water)?, texture(device, size, water)?],
            states: [D3D12_RESOURCE_STATE_COMMON; 4],
            prev: 1,
            frames: 0,
            last_frame: 0,
            root,
            pso,
            heap,
            tokens: (0..SLOTS).map(|_| std::sync::Arc::new(())).collect(),
            next: 0,
            last_cam: None,
        })
    }

    fn res_at(&self, idx: usize) -> &ID3D12Resource {
        match idx {
            0 => &self.history[0],
            1 => &self.history[1],
            2 => &self.surfaces[0],
            _ => &self.surfaces[1],
        }
    }

    fn want(&mut self, idx: usize, to: D3D12_RESOURCE_STATES, barriers: &mut Vec<D3D12_RESOURCE_BARRIER>) {
        if self.states[idx] != to {
            let from = self.states[idx];
            barriers.push(crate::host::transition(self.res_at(idx), from, to));
            self.states[idx] = to;
        }
    }

    fn record(&mut self, list: &HostList, input: &Inputs) -> Result<(), String> {
        let device = &crate::host::host().ok_or("no host device")?.device;
        let render = self.size;
        let cur = 1 - self.prev;
        let prev = self.prev;
        let hcur = cur;
        let hprev = prev;
        let scur = 2 + cur;
        let sprev = 2 + prev;

        // A camera cut, a missed frame (filter off or water not drawn), or a
        // large jump in position invalidates the history.
        let frame = crate::frame::current();
        let skipped = frame.saturating_sub(self.last_frame) > 2;
        let restarted = RESTART.swap(false, Ordering::Relaxed)
            || skipped
            || match self.last_cam {
                Some(p) => {
                    let (dx, dy, dz) = (
                        p.position[0] - input.cam.position[0],
                        p.position[1] - input.cam.position[1],
                        p.position[2] - input.cam.position[2],
                    );
                    self.frames == 0 || dx * dx + dy * dy + dz * dz > 25.0 * 25.0
                }
                None => true,
            };
        self.last_frame = frame;
        let prev_cam = self.last_cam.unwrap_or(input.cam);

        let mut barriers: Vec<D3D12_RESOURCE_BARRIER> = Vec::with_capacity(4);
        self.want(hcur, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, &mut barriers);
        self.want(scur, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, &mut barriers);
        self.want(hprev, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, &mut barriers);
        self.want(sprev, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, &mut barriers);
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
        // SAFETY: views of live resources into a slot no list on the card names.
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
            device.CreateShaderResourceView(input.rays, Some(&srv(DXGI_FORMAT_R32_UINT)), at(0));
            device.CreateShaderResourceView(input.distances, Some(&srv(DXGI_FORMAT_R16G16_FLOAT)), at(1));
            device.CreateShaderResourceView(input.radiance, Some(&srv(DXGI_FORMAT_R11G11B10_FLOAT)), at(2));
            device.CreateShaderResourceView(input.surfaces, Some(&srv(DXGI_FORMAT_R8G8B8A8_UNORM)), at(3));
            device.CreateShaderResourceView(input.depths, Some(&srv(DXGI_FORMAT_R32_FLOAT)), at(4));
            device.CreateShaderResourceView(&self.history[prev], Some(&srv(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(5));
            device.CreateShaderResourceView(&self.surfaces[prev], Some(&srv(DXGI_FORMAT_R8G8B8A8_UNORM)), at(6));
            device.CreateUnorderedAccessView(&self.history[cur], None, Some(&uav(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(7));
            device.CreateUnorderedAccessView(input.out0, None, Some(&uav(DXGI_FORMAT_R32_UINT)), at(8));
            device.CreateUnorderedAccessView(input.out1, None, Some(&uav(DXGI_FORMAT_R32_UINT)), at(9));
            device.CreateUnorderedAccessView(&self.surfaces[cur], None, Some(&uav(DXGI_FORMAT_R8G8B8A8_UNORM)), at(10));
            let gstep = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as u64;
            let gbase = self.heap.GetGPUDescriptorHandleForHeapStart().ptr + base as u64 * gstep;
            (gstep, gbase)
        };
        let table_at = |off: u32| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu_base + off as u64 * gpu_step };

        let (right, up, forward) = input.cam.axes();
        let tan_x = 1.0 / input.cam.projection[0][0];
        let tan_y = 1.0 / input.cam.projection[1][1];
        let proj_w = input.cam.projection[3][2];
        let proj_z = -input.cam.projection[2][2];
        let pm = Cam::prev_matrix(&prev_cam);
        let words: [u32; 44] = [
            render[0],
            render[1],
            proj_z.to_bits(),
            proj_w.to_bits(),
            (tan_x * right[0]).to_bits(),
            (tan_x * right[1]).to_bits(),
            (tan_x * right[2]).to_bits(),
            0,
            (tan_y * up[0]).to_bits(),
            (tan_y * up[1]).to_bits(),
            (tan_y * up[2]).to_bits(),
            0,
            forward[0].to_bits(),
            forward[1].to_bits(),
            forward[2].to_bits(),
            0,
            input.cam.position[0].to_bits(),
            input.cam.position[1].to_bits(),
            input.cam.position[2].to_bits(),
            1.0f32.to_bits(),
            pm[0][0].to_bits(),
            pm[0][1].to_bits(),
            pm[0][2].to_bits(),
            pm[0][3].to_bits(),
            pm[1][0].to_bits(),
            pm[1][1].to_bits(),
            pm[1][2].to_bits(),
            pm[1][3].to_bits(),
            pm[2][0].to_bits(),
            pm[2][1].to_bits(),
            pm[2][2].to_bits(),
            pm[2][3].to_bits(),
            pm[3][0].to_bits(),
            pm[3][1].to_bits(),
            pm[3][2].to_bits(),
            pm[3][3].to_bits(),
            0.0f32.to_bits(), // k: holdDown factor (title's scale buffers are zero)
            input.boost.to_bits(),
            gain().to_bits(),
            u32::from(input.light),
            u32::from(restarted),
            u32::from(input.stronger),
            0,
            0,
        ];
        let groups = (render[0].div_ceil(GROUP), render[1].div_ceil(GROUP), 1);
        // SAFETY: open list, our heap and compiled root signature/PSO.
        unsafe {
            list.list.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            list.list.SetComputeRootSignature(&self.root);
            list.list.SetPipelineState(&self.pso);
            list.list.SetComputeRoot32BitConstants(0, 44, words.as_ptr().cast(), 0);
            list.list.SetComputeRootDescriptorTable(1, table_at(0));
            list.list.Dispatch(groups.0, groups.1, 1);
        }
        self.prev = cur;
        self.frames += 1;
        self.last_cam = Some(input.cam);
        list.keep(&self.heap);
        for r in [
            &self.history[0],
            &self.history[1],
            &self.surfaces[0],
            &self.surfaces[1],
            input.rays,
            input.distances,
            input.radiance,
            input.surfaces,
            input.depths,
            input.out0,
            input.out1,
        ] {
            list.keep(r);
        }
        Ok(())
    }
}

/// Runs the filter over the title's water resolve dispatch; false if it could
/// not run (the title's own output stays).
pub(crate) fn run(list: &HostList, input: &Inputs) -> bool {
    if FAILED.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return false;
    }
    let Some(host) = crate::host::host() else { return false };
    let mut held = FRAME.lock().unwrap_or_else(|e| e.into_inner());
    if held.as_ref().is_none_or(|f| f.size != input.size) {
        // The pass's shader, pipeline and targets take seconds to make the
        // first time; make them on a thread of their own, so the title's
        // list translation (and the frame) does not wait for them. Until the
        // pass is ready the title's own output stands.
        if !BUILDING.load(Ordering::Acquire) {
            BUILDING.store(true, Ordering::Release);
            let device = host.device.clone();
            let size = input.size;
            let spawned = std::thread::Builder::new().name("water-filter-setup".into()).spawn(move || {
                match Frame::new(&device, size) {
                    Ok(f) => {
                        tracing::info!(size = ?size, stronger = stronger(), boost = boost(), "water filter: pass ready");
                        *FRAME.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
                    }
                    Err(why) => {
                        tracing::warn!(%why, "water filter: not used");
                        *FAILED.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
                    }
                }
                BUILDING.store(false, Ordering::Release);
            });
            if spawned.is_err() {
                BUILDING.store(false, Ordering::Release);
            }
        }
        return false;
    }
    let frame = held.as_mut().unwrap();
    let first = frame.frames == 0;
    let result = frame.record(list, input);
    match &result {
        Ok(()) => {
            if first || frame.frames % 600 == 0 {
                tracing::info!(frame = frame.frames, size = ?frame.size, "water filter: dispatch ok");
            }
        }
        Err(why) => {
            static ONCE: AtomicBool = AtomicBool::new(false);
            if !ONCE.swap(true, Ordering::Relaxed) {
                tracing::warn!(%why, "water filter: dispatch failed");
            }
        }
    }
    result.is_ok()
}

/// HLSL: WingVIn's `water.comp` (whole mode) with the title's camera from
/// [`Cam`] and the title's inputs and outputs on our root signature.
const SHADER: &str = r#"
cbuffer Constants : register(b0) {
    uint2 size;
    float proj_z;
    float proj_w;
    float4 ray_right;
    float4 ray_up;
    float4 ray_forward;
    float4 cam_pos;
    float4 prev0;
    float4 prev1;
    float4 prev2;
    float4 prev3;
    float k;
    float boost;
    float gain;
    uint light_mode;
    uint restarted;
    uint stronger;
    uint pad1;
    uint pad2;
};
Texture2D<uint> rays : register(t0);
Texture2D<float2> distances : register(t1);
Texture2D<float4> radiance : register(t2);
Texture2D<float4> surfaces : register(t3);
Texture2D<float> depths : register(t4);
Texture2D<float4> before : register(t5);
Texture2D<float4> surfaces_before : register(t6);
RWTexture2D<float4> after_out : register(u0);
RWTexture2D<uint> lit0 : register(u1);
RWTexture2D<uint> lit1 : register(u2);
RWTexture2D<float4> surfaces_after : register(u3);

static const uint UNTRACED = 1u << 29;
static const uint NONE_RAY = 0xffffffffu;
static const float FAR = 65504.0;
static const float SKY = 20000.0;
static const float3 LUMA = float3(0.2125, 0.7154, 0.0721);
static const int REACH_X = 4;
static const int REACH_Y = 3;
static const float NEAR_D = 0.9;
static const float AROUND_D = 2.0;
static const float MOST = 12.0;
static const float LEAN = 0.2;
static const int GROUP = 8;
static const int SIDE_X = 16;
static const int SIDE_Y = 14;
static const int COUNT = 224;
static const float FLATTEST = 2.5;
static const float ANY = 0.003;
static const float FASTEST = 6.0;

groupshared uint wet;
groupshared float4 hits[224];
groupshared float4 lights[224];

struct Surface {
    float3 place;
    float3 normal;
    float alpha;
};

float3 viewRay(float2 uv) {
    float2 clip = (uv * 2.0 - 1.0) * float2(1.0, -1.0);
    return clip.x * ray_right.xyz + clip.y * ray_up.xyz + ray_forward.xyz;
}

float linearDepth(float depth) { return proj_w / (depth - proj_z); }

float3 octahedral(uint bits) {
    float2 xy = float2(float(bits & 4095u), float((bits >> 12) & 4095u)) * (2.0 / 4095.0) - 1.0;
    float3 n = float3(xy, 1.0 - abs(xy.x) - abs(xy.y));
    float2 m = float2(xy.x >= 0.0 ? -1.0 : 1.0, xy.y >= 0.0 ? -1.0 : 1.0);
    n.xy += m * max(-n.z, 0.0);
    return normalize(n);
}

uint bytes3(float3 e) {
    uint3 b = uint3(round(e * 255.0));
    return b.x | (b.y << 8) | (b.z << 16);
}

uint rgb9e5(float3 c) {
    c = clamp(c, float3(0.0, 0.0, 0.0), float3(65408.0, 65408.0, 65408.0));
    float peak = max(asfloat(0x37800000u), max(c.r, max(c.g, c.b)));
    uint bias = (asuint(peak) + 0x07804000u) & 0x7f800000u;
    float3 mantissa = c + asfloat(bias);
    uint3 m = asuint(mantissa) & 511u;
    return m.x | (m.y << 9) | (m.z << 18) | ((bias << 4) + 0x10000000u);
}

bool surfaceAt(int2 q, out Surface s) {
    s.place = float3(0.0, 0.0, 0.0);
    s.normal = float3(0.0, 0.0, 0.0);
    s.alpha = 0.0;
    float4 packed = surfaces.Load(int3(q, 0));
    float depth = depths.Load(int3(q, 0));
    if (all(packed == float4(0.0, 0.0, 0.0, 0.0)) || depth <= 0.0) return false;
    float roughness = float(uint(round(packed.a * 255.0)) & 63u) / 63.0;
    s.place = viewRay((float2(q) + 0.5) / float2(size)) * linearDepth(depth);
    s.normal = octahedral(bytes3(packed.rgb));
    s.alpha = max(roughness * roughness, 0.001);
    return true;
}

float unlikely(Surface s, float3 to) {
    float3 middle = normalize(to - s.place) - normalize(s.place);
    float along = dot(middle, s.normal);
    float square = along * along;
    return along <= 0.0 ? 1e3 : 1.0 + (dot(middle, middle) - square) / (square * s.alpha * s.alpha);
}

float3 normalAt(Texture2D<float4> from, int2 q, float3 other) {
    int2 lim = int2(size) - 1;
    float4 packed = from.Load(int3(clamp(q, int2(0, 0), lim), 0));
    return all(packed == float4(0.0, 0.0, 0.0, 0.0)) ? other : octahedral(bytes3(packed.rgb));
}

float turning(Texture2D<float4> from, int2 q, float3 n, out float3 across, out float3 down) {
    float3 l = normalAt(from, q - int2(1, 0), n), r = normalAt(from, q + int2(1, 0), n);
    float3 u = normalAt(from, q - int2(0, 1), n), d = normalAt(from, q + int2(0, 1), n);
    across = (r - l) * 0.5;
    down = (d - u) * 0.5;
    float3 x = r + l - 2.0 * n, y = d + u - 2.0 * n;
    return max(max(dot(across, across) - dot(x, x) / 12.0, dot(down, down) - dot(y, y) / 12.0), 0.0);
}

float3 holdDown(float3 c, float kk) { return c / (1.0 + kk * dot(c, LUMA)); }
float3 letGo(float3 c, float kk) { return c / max(1.0 - kk * dot(c, LUMA), 0.001); }

void loadRay(int at, int2 p, float kk) {
    hits[at] = float4(0.0, 0.0, 0.0, -1.0);
    lights[at] = float4(0.0, 0.0, 0.0, 0.0);
    if (any(p < int2(0, 0)) || any(p >= int2(size))) return;
    uint ray = rays.Load(int3(p, 0));
    if (ray == NONE_RAY || (ray & UNTRACED) != 0u) return;
    float3 color = radiance.Load(int3(p, 0)).rgb;
    Surface s;
    if (all(color == float3(0.0, 0.0, 0.0)) || any(isnan(color)) || any(isinf(color)) || !surfaceAt(p, s)) return;
    float far = distances.Load(int3(p, 0)).x;
    float3 to = s.place + octahedral(ray) * ((far > 0.0 && far < SKY) ? far : SKY);
    hits[at] = float4(to, 0.0);
    lights[at] = float4(holdDown(max(color, float3(0.0, 0.0, 0.0)), kk), unlikely(s, to));
}

float2 followed(float2 at, float3 normal, float slack) {
    int2 q = int2(round(at));
    float3 then = normalAt(surfaces_before, q, normal);
    float3 across, down;
    turning(surfaces_before, q, then, across, down);
    float3 miss = normal - then;
    float a = dot(across, across) + slack;
    float b = dot(across, down);
    float c = dot(down, down) + slack;
    float2 to = float2(dot(across, miss), dot(down, miss));
    float2 moved = float2(c * to.x - b * to.y, a * to.y - b * to.x) / (a * c - b * b);
    return float2(q) + moved * min(FASTEST / max(length(moved), 1e-6), 1.0);
}

[numthreads(8, 8, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint lid : SV_GroupIndex, uint3 did : SV_DispatchThreadID) {
    int2 q = int2(did.xy);
    int2 sizei = int2(size);
    Surface s;
    bool water = all(q < sizei) && surfaceAt(q, s);
    if (lid == 0u) wet = 0u;
    GroupMemoryBarrierWithGroupSync();
    if (water) InterlockedOr(wet, 1u);
    GroupMemoryBarrierWithGroupSync();
    if (wet != 0u) {
        int2 corner = int2(gid.xy) * GROUP - int2(REACH_X, REACH_Y);
        for (int i = int(lid); i < COUNT; i += 64) {
            loadRay(i, corner + int2(i % SIDE_X, i / SIDE_X), k);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (all(q < sizei)) surfaces_after[q] = surfaces.Load(int3(q, 0));
    if (!water) {
        if (all(q < sizei)) {
            after_out[q] = float4(0.0, 0.0, 0.0, 0.0);
            lit0[q] = 0u;
            lit1[q] = 0u;
        }
        return;
    }
    float3 across, down;
    float rough = s.alpha * s.alpha;
    float turns = turning(surfaces, q, s.normal, across, down);
    s.alpha = sqrt(rough + turns);
    float flatness = clamp(length(s.place) / max(abs(s.place.z), 1e-3), 1.0, FLATTEST);
    float2 shape = float2(1.0 / flatness, flatness) * -0.5;
    // Light mode: a narrower gather and a shorter history, so far water keeps
    // more of its detail at the cost of a little more grain.
    bool light = light_mode != 0u;
    float near_d = light ? 0.55 : NEAR_D;
    float around_d = light ? 1.1 : AROUND_D;
    float most = light ? 3.0 : MOST;
    int2 own = int2(gtid.xy);
    int2 middle = own + int2(REACH_X, REACH_Y);
    float2 spot = float2(-0.25, -0.25);
    float4 sum = float4(0.0, 0.0, 0.0, 0.0), mean = float4(0.0, 0.0, 0.0, 0.0);
    float3 square = float3(0.0, 0.0, 0.0);
    [unroll] for (int y = -REACH_Y; y <= REACH_Y; ++y) {
        if (abs(y) == REACH_Y && flatness == FLATTEST) continue;
        [unroll] for (int x = -REACH_X; x <= REACH_X; ++x) {
            int at = (middle.y + y) * SIDE_X + middle.x + x;
            float4 hit = hits[at], lightv = lights[at];
            if (hit.w < 0.0) continue;
            float2 away = float2(float(x), float(y)) + float2(float(int(hit.w) & 1), float(int(hit.w) >> 1)) * 0.5 - 0.25 - spot;
            float part = min(lightv.a / unlikely(s, hit.xyz), 1.0);
            if (light) part *= part;
            float fits = part * part + ANY;
            float far = dot(away * away, shape);
            if (abs(y) < REACH_Y && abs(x) < REACH_X) sum += float4(lightv.rgb, 1.0) * fits * exp(far / (near_d * near_d));
            float w = fits * exp(far / (around_d * around_d));
            mean += float4(lightv.rgb, 1.0) * w;
            square += lightv.rgb * lightv.rgb * w;
        }
    }
    mean.rgb /= max(mean.a, 1e-20);
    float sure = sum.a + LEAN;
    float3 now = (sum.rgb + mean.rgb * LEAN) / sure;
    if (restarted == 0u && mean.a > 0.0) {
        float3 world = cam_pos.xyz + s.place;
        float4x4 prevm = float4x4(prev0, prev1, prev2, prev3);
        float4 clip = mul(float4(world, 1.0), prevm);
        float2 at = (clip.xy / clip.w * float2(0.5, -0.5) + 0.5) * float2(size) - 0.5;
        at = followed(at, s.normal, rough + 1e-7);
        int2 corner = int2(floor(at));
        float2 part = at - float2(corner);
        float slack = max(rough * 0.25 + turns, 1e-6);
        float4 old = float4(0.0, 0.0, 0.0, 0.0);
        float total = 0.0, alike = 0.0;
        [unroll] for (int i = 0; i < 4; ++i) {
            int2 next = int2(i & 1, i >> 1);
            int2 from = corner + next;
            if (any(from < int2(0, 0)) || any(from >= sizei)) continue;
            float4 then = before.Load(int3(from, 0));
            if (then.a <= 0.0) continue;
            float4 sb = surfaces_before.Load(int3(from, 0));
            float3 turned = octahedral(bytes3(sb.rgb)) - s.normal;
            float2 share = lerp(1.0 - part, part, float2(next));
            float same = exp(-dot(turned, turned) / slack);
            float w = (same + 1e-4) * share.x * share.y;
            old += float4(holdDown(then.rgb, k), then.a) * w;
            total += w;
            alike = max(alike, same);
        }
        if (total > 0.0) {
            old /= total;
            float3 loose = 2.0 * sqrt(max(square / max(mean.a, 1e-20) - mean.rgb * mean.rgb, float3(0.0, 0.0, 0.0))) + 0.1 * mean.rgb;
            float kept = min(old.a, most) * alike;
            now = (clamp(old.rgb, mean.rgb - loose, mean.rgb + loose) * kept + now * sure) / (kept + sure);
            sure += kept;
        }
    }
    float3 color = letGo(now, k);
    after_out[q] = float4(min(color, float3(FAR, FAR, FAR)), sure);
    if (stronger != 0u) color *= boost;
    color *= gain;
    lit0[q] = rgb9e5(color);
    lit1[q] = rgb9e5(color);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_compiles() {
        let code = crate::host::compile(SHADER, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .expect("water filter HLSL compiles");
        assert!(!code.is_empty());
    }

    #[test]
    fn camera_parse_accepts_a_rotation_and_projection() {
        fn put(bytes: &mut [u8], i: usize, v: f32) {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut bytes = vec![0u8; 52 * 4];
        // identity rotation
        put(&mut bytes, 0, 1.0);
        put(&mut bytes, 5, 1.0);
        put(&mut bytes, 10, 1.0);
        put(&mut bytes, 15, 1.0);
        // projection: 1.5, 2.0 scale, reverse z with near 0.15
        put(&mut bytes, 16, 1.5);
        put(&mut bytes, 21, 2.0);
        put(&mut bytes, 26, 0.00002);
        put(&mut bytes, 27, -1.0);
        put(&mut bytes, 30, 0.15);
        put(&mut bytes, 48, 1.0);
        put(&mut bytes, 49, 2.0);
        put(&mut bytes, 50, 3.0);
        put(&mut bytes, 51, 1.0);
        let cam = Cam::parse(&bytes).expect("camera parses");
        assert_eq!(cam.position, [1.0, 2.0, 3.0]);
        let (right, up, forward) = cam.axes();
        assert_eq!(right, [1.0, 0.0, 0.0]);
        assert_eq!(up, [0.0, 1.0, 0.0]);
        assert_eq!(forward, [0.0, 0.0, -1.0]);
    }
}
