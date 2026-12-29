//! The Colour Filter: natural-light colour correction of the scene, adapted
//! from WingVIn's `vk/compose/grade.rs` and `plane.frag` ("takes the title's
//! warm yellow-green tint out").
//!
//! Applied to the upscaler's output (the scene picture), before the title's
//! UI: a luminance-keeping white balance that fades out toward white, then
//! saturation and vibrance (muted colours lifted more than vivid ones), then
//! on the sRGB-encoded value a contrast S-curve that keeps black, middle grey
//! and white in place. Linear HDR output is corrected relative to white (1.0)
//! as WingVIn's HDR path does: a colour with a channel brighter than white is
//! corrected scaled down to it and then scaled back.
//!
//! For the FSR path the upscaler writes into our scratch texture (same size
//! and format as the title's output), then this compute pass reads that and
//! writes the graded picture straight into the title's output.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::barriers::{ACCESS_SHADER_RESOURCE, LAYOUT_UNORDERED_ACCESS};
use crate::host::HostList;

/// Rec. 709 luminance weights.
const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];
/// Stops a channel moves per unit of `temperature` (red, green, blue).
const WARMTH: [f32; 3] = [-0.396, 0.0, 0.465];
/// Stops green moves per unit of `tint`.
const TINT: f32 = -0.4;

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Turns the Colour Filter on or off (`larp_hle::settings`).
pub fn ask(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// Whether the Colour Filter is on.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// WingVIn's `Asked::DEFAULT` (chosen from measured asphalt, road paint and
/// sky): temperature 1.0, tint 0.0, saturation 1.0, vibrance 0.35,
/// contrast 1.12, highlights 0.7. Each may be overridden for tuning by
/// `LARP_COLOUR_<KEY>`.
fn asked() -> [f32; 6] {
    let var = |name: &str, default: f32, low: f32, high: f32| -> f32 {
        std::env::var(name)
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= low && *v <= high)
            .unwrap_or(default)
    };
    [
        var("LARP_COLOUR_TEMPERATURE", 1.0, -2.0, 2.0),
        var("LARP_COLOUR_TINT", 0.0, -1.0, 1.0),
        var("LARP_COLOUR_SATURATION", 1.0, 0.0, 2.0),
        var("LARP_COLOUR_VIBRANCE", 0.35, -1.0, 1.0),
        var("LARP_COLOUR_CONTRAST", 1.12, 0.5, 1.5),
        var("LARP_COLOUR_HIGHLIGHTS", 0.7, 0.0, 1.0),
    ]
}

/// The grade constants `[r, g, b, highlights, saturation, vibrance,
/// contrast]`: white-balance gains with luminance 1, and the rest as asked.
fn grade() -> [f32; 7] {
    static GRADE: OnceLock<[f32; 7]> = OnceLock::new();
    *GRADE.get_or_init(|| {
        let [temperature, tint, saturation, vibrance, contrast, highlights] = asked();
        let stops = [
            temperature * WARMTH[0],
            temperature * WARMTH[1] + tint * TINT,
            temperature * WARMTH[2],
        ];
        let raw = stops.map(f32::exp2);
        let luma: f32 = (0..3).map(|k| raw[k] * LUMA[k]).sum();
        let gains = raw.map(|g| g / luma);
        [gains[0], gains[1], gains[2], highlights, saturation, vibrance, contrast]
    })
}

const GROUP_DIM: u32 = 8;

/// Views in our heap, used as a ring: a pass writes two (our scratch
/// texture's SRV, the title output's UAV), which last until its list has run.
const VIEWS: u32 = 64;

const FIRST: [u32; 6] = [0; 6];

/// Why the filter was given up for the run.
static GIVEN_UP: OnceLock<String> = OnceLock::new();

fn give_up(why: String) {
    if GIVEN_UP.set(why.clone()).is_ok() {
        tracing::warn!("colour filter: given up for the run; the picture keeps the title's colours: {why}");
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    width: u32,
    height: u32,
    r: f32,
    g: f32,
    b: f32,
    highlights: f32,
    saturation: f32,
    vibrance: f32,
    contrast: f32,
    _pad: [u32; 3],
}

const CONSTANTS: u32 = (size_of::<Params>() / 4) as u32;
const _: () = assert!(CONSTANTS == 12);

const SHADER_BODY: &str = r#"
cbuffer Params : register(b0) {
    uint g_width;
    uint g_height;
    float g_r;
    float g_g;
    float g_b;
    float g_highlights;
    float g_saturation;
    float g_vibrance;
    float g_contrast;
    uint g_pad0;
    uint g_pad1;
    uint g_pad2;
};

Texture2D<float4> g_src : register(t0);
RWTexture2D<float4> g_dst : register(u0);

static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

float encode_srgb(float l) {
    l = saturate(l);
    return l > 0.0031308 ? 1.055 * pow(l, 1.0 / 2.4) - 0.055 : l * 12.92;
}

float decode_srgb(float e) {
    e = saturate(e);
    return e > 0.04045 ? pow((e + 0.055) / 1.055, 2.4) : e / 12.92;
}

float3 encode3(float3 c) { return float3(encode_srgb(c.r), encode_srgb(c.g), encode_srgb(c.b)); }
float3 decode3(float3 c) { return float3(decode_srgb(c.r), decode_srgb(c.g), decode_srgb(c.b)); }

// WingVIn's `correct`: linear light in [0, 1] in, sRGB-encoded out.
float3 correct(float3 v) {
    float energy = pow(max(dot(v, LUMA), 0.0), 1.0 / 2.2);
    float fade = clamp((energy - 0.6) * 2.5, 0.0, 1.0);
    v *= lerp(float3(1.0, 1.0, 1.0), float3(g_r, g_g, g_b), 1.0 - g_highlights * fade);
    float brightest = max(max(v.r, v.g), v.b);
    float darkest = min(min(v.r, v.g), v.b);
    float strength = (brightest - darkest) / max(brightest, 1e-6);
    float factor = g_saturation * (1.0 + g_vibrance * (1.0 - strength));
    float grey = dot(v, LUMA);
    float3 encoded = clamp(encode3(clamp(grey + (v - grey) * factor, 0.0, 1.0)), 0.0, 1.0);
    float3 a = pow(encoded, g_contrast);
    return a / (a + pow(1.0 - encoded, g_contrast));
}

[numthreads(8, 8, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= g_width || tid.y >= g_height) {
        return;
    }
    int2 pos = int2(tid.xy);
    float4 c = g_src.Load(int3(pos, 0));
#if COLOUR_HDR
    // Linear HDR light relative to white (1.0): brighter channels scale down
    // to white, get corrected and scale back, keeping their brightness.
    float3 light = max(c.rgb, 0.0);
    float scale = max(max(max(light.r, light.g), light.b), 1.0);
    float3 graded = decode3(correct(light / scale)) * scale;
    g_dst[pos] = float4(graded, c.a);
#else
    // SDR encoded picture: decode to linear, correct, encoded out.
    float3 graded = correct(clamp(decode3(clamp(c.rgb, 0.0, 1.0)), 0.0, 1.0));
    g_dst[pos] = float4(graded, c.a);
#endif
}
"#;

/// What the pass records with: the heap of its views, the root signature,
/// pipelines for SDR and HDR and our scratch texture.
struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: std::sync::atomic::AtomicU32,
    root: ID3D12RootSignature,
    pipelines: [OnceLock<Option<ID3D12PipelineState>>; 2],
    copy: Mutex<Option<ID3D12Resource>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| Pass::new(device).map_err(|e| give_up(format!("its heap or root signature ({e})"))).ok())
        .as_ref()
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let range = |kind, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        // t0, then u0.
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)];
        let params = [
            crate::host::root_param_constants(0, CONSTANTS),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: ranges.len() as u32,
                        pDescriptorRanges: ranges.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        // SAFETY: the description points at the live parameters and ranges;
        // the blob's bytes are used before it is dropped; plain heap creation.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            Ok(Pass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: std::sync::atomic::AtomicU32::new(0),
                root,
                pipelines: [OnceLock::new(), OnceLock::new()],
                copy: Mutex::new(None),
            })
        }
    }

    /// The pipeline for HDR (`true`) or SDR output.
    fn pipeline(&self, device: &ID3D12Device, hdr: bool) -> Option<&ID3D12PipelineState> {
        self.pipelines[usize::from(hdr)]
            .get_or_init(|| {
                let made = self.make(device, hdr);
                made.map_err(|e| give_up(format!("pipeline (HDR {hdr}): {e}"))).ok()
            })
            .as_ref()
    }

    fn make(&self, device: &ID3D12Device, hdr: bool) -> windows::core::Result<ID3D12PipelineState> {
        use windows::core::s;
        let source = format!("#define COLOUR_HDR {}\n{SHADER_BODY}", u8::from(hdr));
        let code = crate::host::compile(&source, s!("main"), s!("cs_5_1"))?;
        // SAFETY: the description points at the live code and root signature.
        unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
        }
    }

    /// Our scratch UAV texture matching `desc`'s size and format.
    fn copy(&self, device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, hdr: bool) -> Option<ID3D12Resource> {
        let mut copy = self.copy.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = copy.as_ref() {
            // SAFETY: a live resource.
            let d = unsafe { c.GetDesc() };
            if (d.Width, d.Height, d.Format) == (desc.Width, desc.Height, desc.Format) {
                return Some(c.clone());
            }
        }
        if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || desc.DepthOrArraySize != 1 || desc.SampleDesc.Count != 1 {
            give_up(format!("the output is no plain 2D texture ({desc:?})"));
            return None;
        }
        if !usable(device, desc.Format) {
            give_up(format!("the output's format {} cannot be loaded and stored by shaders on this host", desc.Format.0));
            return None;
        }
        let made_desc = D3D12_RESOURCE_DESC {
            MipLevels: 1,
            Alignment: 0,
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..*desc
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a texture; starts in UAV layout so FSR
        // writes directly into it before the filter writes the title's output.
        let result = unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &made_desc,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                None,
                &mut made,
            )
        };
        let made = match (result, made) {
            (Ok(()), Some(t)) => t,
            (result, _) => {
                give_up(format!("a scratch target ({}x{}, format {}: {result:?})", desc.Width, desc.Height, desc.Format.0));
                return None;
            }
        };
        crate::hostmem::committed(crate::hostmem::Pool::Sharpen, &heap, &made);
        crate::residency_priority::set_resource(device, &made, crate::residency_priority::Priority::Critical);
        tracing::info!(
            size = format_args!("{}x{}", desc.Width, desc.Height),
            format = desc.Format.0,
            space = if hdr { "linear HDR" } else { "SDR" },
            "colour filter: scratch target made for the upscaler's output",
        );
        *copy = Some(made.clone());
        Some(made)
    }
}

/// Whether shaders on the host can load from `format` and store to it through
/// a typed unordered access view.
fn usable(device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32)
    };
    asked.is_ok()
        && support.Support1.0 & D3D12_FORMAT_SUPPORT1_SHADER_LOAD.0 != 0
        && support.Support1.0 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0 != 0
        && support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 != 0
}

/// Whether the output's format is an encoded 8-bit picture (SDR) rather than
/// linear HDR light.
fn is_sdr(format: DXGI_FORMAT) -> bool {
    matches!(format.0 as u32, 28 | 29 | 87 | 91)
}

/// Prepares our scratch texture for the upscaler to write into when the
/// filter is on; None leaves the title's output as the upscaler's target.
pub(crate) fn target(output: &ID3D12Resource) -> Option<ID3D12Resource> {
    if !enabled() || GIVEN_UP.get().is_some() {
        return None;
    }
    let host = crate::host::host()?;
    let pass = pass(&host.device)?;
    // SAFETY: a live resource.
    let desc = unsafe { output.GetDesc() };
    let hdr = !is_sdr(desc.Format);
    let _pipeline = pass.pipeline(&host.device, hdr)?;
    pass.copy(&host.device, &desc, hdr)
}

/// Runs the colour filter reading `src` (which the upscaler just wrote in
/// UAV layout) and writing the graded picture into the title's `output`;
/// `title_from` is the state the title's output is in before the pass and is
/// restored after it.
pub(crate) fn record(
    list: &HostList,
    state: &mut crate::draw::State,
    src: &ID3D12Resource,
    output: &ID3D12Resource,
    title_out: usize,
    title_from: u32,
) {
    record_into(list, state, src, output, Some((title_out, title_from)));
}

/// Runs the colour filter for the DLSS and XeSS paths: `src` is our scratch
/// texture (which the upscaler, or sharpening before it, just wrote in UAV
/// layout) and `output` is the title's output (already declared in UAV layout
/// as the upscaler's target), so no title transition is needed.
pub(crate) fn record_upscaled(
    list: &HostList,
    state: &mut crate::draw::State,
    src: &ID3D12Resource,
    output: &ID3D12Resource,
) {
    record_into(list, state, src, output, None);
}

fn record_into(
    list: &HostList,
    state: &mut crate::draw::State,
    src: &ID3D12Resource,
    output: &ID3D12Resource,
    title: Option<(usize, u32)>,
) {
    if GIVEN_UP.get().is_some() {
        return;
    }
    let Some(host) = crate::host::host() else { return };
    let Some(pass) = pass(&host.device) else { return };
    // SAFETY: a live resource.
    let desc = unsafe { output.GetDesc() };
    let hdr = !is_sdr(desc.Format);
    let Some(pipeline) = pass.pipeline(&host.device, hdr) else { return };
    let (width, height) = (desc.Width as u32, desc.Height);
    let [r, g, b, highlights, saturation, vibrance, contrast] = grade();
    let params = Params {
        width,
        height,
        r,
        g,
        b,
        highlights,
        saturation,
        vibrance,
        contrast,
        _pad: [0; 3],
    };
    let slot = pass.next.fetch_add(1, Ordering::Relaxed) % (VIEWS / 2) * 2;
    let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + ((slot + at) * pass.step) as usize };
    let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: desc.Format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: desc.Format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
    };
    let [src_to_srv, src_to_uav] = crate::barriers::around(src, FIRST, LAYOUT_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE);
    const UNORDERED_ACCESS: u32 = 0x8;
    crate::cardzones::own(list, "layer: Colour filter");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| "colour filter (ours): graded the upscaler's picture into the title's output".to_owned());
    let l = &list.list;
    // SAFETY: an open list; slots of our heap; `src` kept alive on the list and
    // `output` live; our heap, root signature and pipeline live for the process.
    unsafe {
        host.device.CreateShaderResourceView(src, Some(&read), cpu(0));
        host.device.CreateUnorderedAccessView(output, None::<&ID3D12Resource>, Some(&write), cpu(1));
        let transition = title.filter(|(_, from)| *from != UNORDERED_ACCESS);
        if let Some((title_out, title_from)) = transition {
            crate::barriers::title_transition(list, title_out, u32::MAX, title_from, UNORDERED_ACCESS);
        }
        crate::barriers::record_textures(l, &[src_to_srv]);
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetPipelineState(pipeline);
        l.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const params).cast(), 0);
        l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) });
        l.Dispatch(width.div_ceil(GROUP_DIM), height.div_ceil(GROUP_DIM), 1);
        crate::barriers::record_textures(l, &[src_to_uav]);
        if let Some((title_out, title_from)) = transition {
            crate::barriers::title_transition(list, title_out, u32::MAX, UNORDERED_ACCESS, title_from);
        }
    }
    list.keep(src);
    state.after_foreign(list);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_compiles() {
        for hdr in [false, true] {
            let source = format!("#define COLOUR_HDR {}\n{SHADER_BODY}", u8::from(hdr));
            let code = crate::host::compile(&source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
                .expect("colour filter HLSL compiles");
            assert!(!code.is_empty());
        }
    }

    #[test]
    fn default_grade_removes_warm_tint_with_neutral_luminance() {
        let [r, g, b, ..] = grade();
        assert!(r < 1.0 && b > 1.0, "red down, blue up: {r} {g} {b}");
        let luma = r * LUMA[0] + g * LUMA[1] + b * LUMA[2];
        assert!((luma - 1.0).abs() < 1e-4, "luminance kept: {luma}");
    }
}
