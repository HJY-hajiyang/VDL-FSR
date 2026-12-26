//! Samplers as the host describes them, from the console's sampler
//! description (`CreateSamplerX`), which names the hardware's sampler
//! fields. (Immediate samplers in shader code come decoded with the
//! translation.)

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;

fn mip_bias_offset() -> f32 {
    static AUTO: OnceLock<bool> = OnceLock::new();
    // When `LARP_MIP_BIAS` is explicitly set, `crate::mip_bias::adjust` applies
    // it to all samplers (DLSS/FSR/XeSS); return 0.0 here so DLSS never gets
    // double-biased. When unset, keep DLSS's automatic `log2(ratio) - 1.0`.
    let auto = *AUTO.get_or_init(|| {
        std::env::var("LARP_MIP_BIAS")
            .ok()
            .is_none_or(|v| v.trim().is_empty())
    });
    if !auto {
        return 0.0;
    }
    let Some(ratio) = crate::dlss::render_ratio() else { return 0.0 };
    ratio.log2() - 1.0
}

/// The fields both forms share.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fields {
    /// Point 0, bilinear 1, anisotropic point 2, anisotropic bilinear 3.
    mag: u32,
    min: u32,
    /// None 0, point 1, linear 2.
    mip: u32,
    /// Plain 0, minimum 1, maximum 2.
    mode: u32,
    /// Host address modes.
    address: [u32; 3],
    anisotropy: u32,
    /// Host comparison function.
    compare: u32,
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    border: [f32; 4],
}

impl Fields {
    fn host(&self, mip_bias_offset: impl FnOnce() -> f32) -> D3D12_SAMPLER_DESC {
        let linear = |f: u32| u32::from(f == 1 || f == 3);
        let aniso = self.mag >= 2 || self.min >= 2;
        // The console compares when the instruction says so, with the
        // sampler's function; the host needs a comparison sampler for that.
        // A sampler given a real test (less ... greater-or-equal) is one;
        // never, always and none are plain samplers.
        const LESS: u32 = 2;
        const GREATER_EQUAL: u32 = 7;
        let compares = (LESS..=GREATER_EQUAL).contains(&self.compare);
        let reduction = match self.mode {
            1 => 2,
            2 => 3,
            _ => u32::from(compares),
        };
        let filter = if aniso {
            0x55
        } else {
            linear(self.min) << 4 | linear(self.mag) << 2 | u32::from(self.mip == 2)
        };
        let mut bias = self.bias;
        if reduction == 0
            && self.compare < LESS
            && self.mip != 0
            && self.min_lod < self.max_lod
            && (aniso || linear(self.min) != 0 || linear(self.mag) != 0)
        {
            let offset = mip_bias_offset();
            if offset != 0.0 {
                bias = (bias + offset).clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX);
            }
        }
        D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER((reduction << 7 | filter) as i32),
            AddressU: D3D12_TEXTURE_ADDRESS_MODE(self.address[0] as i32),
            AddressV: D3D12_TEXTURE_ADDRESS_MODE(self.address[1] as i32),
            AddressW: D3D12_TEXTURE_ADDRESS_MODE(self.address[2] as i32),
            MipLODBias: bias,
            MaxAnisotropy: if aniso {
                raised(self.anisotropy.clamp(1, 16), true, anisotropy_floor())
            } else {
                1
            },
            ComparisonFunc: D3D12_COMPARISON_FUNC(self.compare.max(1) as i32),
            BorderColor: self.border,
            MinLOD: self.min_lod,
            // Without a mip filter the console samples mip 0 only.
            MaxLOD: if self.mip == 0 {
                self.min_lod
            } else {
                self.max_lod
            },
        }
    }
}

/// What becomes of the bias the title sets for its upscaler: the second LOD
/// bias word of its samplers (word 12), chosen with the option
/// `texture_sharpness` or `LARP_SECONDARY_MIP_BIAS`.
///
/// The title leaves the primary bias (word 11) at 0 and writes
/// `log2(render / output) - 1` into word 12 of its numbered material
/// samplers. That is NVIDIA's recommended bias for DLSS, and the title uses it
/// with every upscaler, its own included. The samplers its code makes for
/// post-processing carry 0. A `manual_mip_bias` other than 0 takes the place
/// of the formula, in the same word. So word 12 does not stack on another
/// bias: without it, materials are sampled for the render size and look
/// blurry once upscaled.
///
/// When the render scale changes, the title makes these samplers again with
/// the new value, so nothing here has to rewrite descriptors.
///
/// The numbers are the option's (`larp_game::settings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum UpscalerBias {
    /// Word 12 as the title gives it: textures one level sharper than the
    /// output size alone calls for.
    Sharp = 0,
    /// One level softer and never above 0, which is `log2(render / output)`:
    /// the level the output size calls for. Fine repeating textures (metal
    /// grating, woven fabric) shimmer less (#3849, #3960).
    Soft = 1,
    /// Word 12 ignored, as in the 0.9.0 pre-releases and before 0.7.7.
    Off = 2,
}

/// The mode unless another is asked for.
const DEFAULT_UPSCALER_BIAS: UpscalerBias = UpscalerBias::Sharp;

/// The mode [`ask_texture_sharpness`] was given last.
static ASKED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(DEFAULT_UPSCALER_BIAS as u8);

/// Chooses how much of the title's upscaler bias its textures get: 0 all of
/// it, 1 one level less, 2 none. Given by `larp_hle::settings` when it loads,
/// before the title runs. Read once, with the first sampler, so a later call
/// changes nothing until the next start.
pub fn ask_texture_sharpness(mode: u32) {
    ASKED.store(UpscalerBias::from_number(mode) as u8, std::sync::atomic::Ordering::Relaxed);
}

/// The number [`ask_texture_sharpness`] takes for a word of
/// `LARP_SECONDARY_MIP_BIAS`. `None`: it names no mode.
pub fn parse_texture_sharpness(word: &str) -> Option<u32> {
    UpscalerBias::parse(word).map(|mode| mode as u32)
}

impl UpscalerBias {
    /// The mode a value names, with the words the switch took when it was on
    /// or off only. `None`: a value that names no mode.
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "sharp" | "1" | "on" | "true" | "yes" => Some(Self::Sharp),
            "soft" => Some(Self::Soft),
            "off" | "0" | "false" | "no" => Some(Self::Off),
            _ => None,
        }
    }

    /// The mode of a number, the default for one that is none.
    fn from_number(mode: u32) -> Self {
        match mode {
            0 => Self::Sharp,
            1 => Self::Soft,
            2 => Self::Off,
            _ => DEFAULT_UPSCALER_BIAS,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Sharp => "sharp",
            Self::Soft => "soft",
            Self::Off => "off",
        }
    }

    /// What this mode makes of word 12, within the console field's signed 1.4
    /// range. Only a negative value is the upscaler's: a positive one (none
    /// was seen) is a sampler's own blur and is added whole unless off.
    fn of(self, secondary: f32) -> f32 {
        let given = if secondary.is_finite() { secondary } else { 0.0 };
        let taken = match self {
            Self::Off => return 0.0,
            // Before the clamp, so that Ultra Performance (-2.585) gives
            // log2(1/3) and not -1.
            Self::Soft if given < 0.0 => (given + 1.0).min(0.0),
            Self::Sharp | Self::Soft => given,
        };
        taken.clamp(-2.0, 31.0 / 16.0)
    }

    /// Whether this mode takes an upscaler bias from `words`.
    #[cfg_attr(not(test), allow(dead_code))]
    fn takes(self, words: &[u32; 27]) -> bool {
        let secondary = f32::from_bits(words[12]);
        self != Self::Off && secondary.is_finite() && secondary < 0.0
    }
}

/// The mode for this run, logged once, when the first sampler is made.
fn upscaler_bias() -> UpscalerBias {
    static MODE: OnceLock<UpscalerBias> = OnceLock::new();
    *MODE.get_or_init(|| {
        // The older switch, kept for direct launches: 0/off leaves word 12 out.
        let off = std::env::var("LARP_SECONDARY_BIAS")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
        let mode = if off { UpscalerBias::Off } else { UpscalerBias::from_number(ASKED.load(std::sync::atomic::Ordering::Relaxed).into()) };
        tracing::info!(mode = mode.name(), "sampler: the title's upscaler LOD bias (texture_sharpness, LARP_SECONDARY_MIP_BIAS)");
        mode
    })
}

/// Whether the title's `manual_mip_bias` was other than 0 at the start.
static MANUAL_BIAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Says what the title's `manual_mip_bias` is at the start of the run (`None`:
/// its default, 0). Given by `larp_hle::settings` like
/// [`ask_texture_sharpness`]. A change in the menu while the title runs is not
/// told: programs are chosen once.
pub fn ask_manual_mip_bias(bias: Option<f64>) {
    MANUAL_BIAS.store(bias.is_some_and(|b| b != 0.0), std::sync::atomic::Ordering::Relaxed);
}

/// Whether the title's material samplers carry its upscaler bias whole: Sharp,
/// with no level bias of the player's own (`manual_mip_bias`, a number in
/// `LARP_MIP_BIAS`). A bundled replacement that takes that bias back for some of
/// its reads is right only then (`crate::shader_replace`). Fixes the mode for
/// the run, like a first sampler, but not the anisotropy.
pub fn upscaler_bias_is_whole() -> bool {
    whole(
        upscaler_bias(),
        MANUAL_BIAS.load(std::sync::atomic::Ordering::Relaxed),
        crate::mip_bias::by_hand() || mip_bias_offset() != 0.0,
    )
}

fn whole(mode: UpscalerBias, manual: bool, offset: bool) -> bool {
    mode == UpscalerBias::Sharp && !manual && !offset
}

/// Says each new pair of the title's two biases with what the host takes for
/// them (the first 16): the upscaler's is the second (`level_bias`).
fn note_bias(first: f32, second: f32, bias: f32) {
    use std::sync::Mutex;
    static SEEN: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
    let key = (first.to_bits(), second.to_bits());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < 16 && !seen.contains(&key) {
        seen.push(key);
        tracing::info!(first, second, host = bias, "samplers: the title's level bias (its upscaler's is the second)");
    }
}

/// The title's level bias as the host takes it: words 11 and 12 (see
/// [`level_bias`]) with the upscaler's mode.
pub(crate) fn title_bias(words: &[u32; 27]) -> f32 {
    level_bias(f32::from_bits(words[11]), f32::from_bits(words[12]), upscaler_bias())
}

/// The host's level bias for the console description's two, its LOD bias
/// (word 11) and its secondary LOD bias (word 12): their sum, within what
/// the host takes.
///
/// The console's sampler has both: `LOD_BIAS` (signed 5.8) and
/// `LOD_BIAS_SEC` (signed 1.4), each added to the computed level. The
/// second holds no more than -2 to 1.9375, so a larger one stops there as
/// the hardware's field does. A word that is no number is no bias.
///
/// The second is where the title puts the bias of its upscaler (-1.58 at
/// two thirds, -2 at half). Left out, every texture is sampled as the
/// render size would sample it, not the output's. From SousaTrashBin/larp
/// 6827d49.
fn level_bias(primary: f32, secondary: f32, mode: UpscalerBias) -> f32 {
    let primary = if primary.is_finite() { primary } else { 0.0 };
    let secondary = mode.of(secondary);
    let sum = if secondary == 0.0 { primary } else { primary + secondary };
    sum.clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX)
}

/// The console's sampler description (27 words): flags, magnification,
/// minification, mip and depth filters, filter mode, three address modes,
/// minimum and maximum LOD, LOD bias, secondary bias, anisotropy, its bias
/// and threshold, comparison, border color, then tuning words.
pub(crate) fn console(words: &[u32; 27]) -> D3D12_SAMPLER_DESC {
    console_with(words, upscaler_bias())
}

/// [`console`] with the upscaler bias mode given, so tests don't depend on the
/// environment they run in.
fn console_with(words: &[u32; 27], mode: UpscalerBias) -> D3D12_SAMPLER_DESC {
    let f = |i: usize| f32::from_bits(words[i]);
    Fields {
        mag: words[1],
        min: words[2],
        mip: words[3],
        mode: words[5],
        address: [words[6], words[7], words[8]],
        min_lod: f(9),
        max_lod: f(10),
        bias: {
            note_bias(f(11), f(12), level_bias(f(11), f(12), mode));
            level_bias(f(11), f(12), mode)
        },
        anisotropy: words[13],
        compare: words[16],
        border: [f(17), f(18), f(19), f(20)],
    }
    .host(mip_bias_offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bias_only_changes_mipmapped_texture_filters() {
        let linear = Fields {
            mag: 1,
            min: 1,
            mip: 2,
            mode: 0,
            address: [1; 3],
            anisotropy: 8,
            compare: 1,
            min_lod: 0.0,
            max_lod: 8.0,
            bias: 0.5,
            border: [0.0; 4],
        };
        let offset = || -1.5;
        assert_eq!(linear.host(offset).MipLODBias, -1.0);
        assert_eq!(Fields { min: 3, ..linear }.host(offset).MipLODBias, -1.0);
        for excluded in [
            Fields { compare: 2, ..linear },
            Fields { mode: 1, ..linear },
            Fields { mode: 2, ..linear },
            Fields { mip: 0, ..linear },
            Fields { max_lod: 0.0, ..linear },
            Fields { mag: 0, min: 0, ..linear },
        ] {
            assert_eq!(excluded.host(offset).MipLODBias, linear.bias);
        }
    }

    const MODES: [UpscalerBias; 3] = [UpscalerBias::Sharp, UpscalerBias::Soft, UpscalerBias::Off];

    #[test]
    fn upscaler_bias_is_whole_only_in_sharp_without_a_bias_by_hand() {
        for mode in MODES {
            for (manual, offset) in [(false, false), (true, false), (false, true), (true, true)] {
                assert_eq!(whole(mode, manual, offset), mode == UpscalerBias::Sharp && !manual && !offset);
            }
        }
    }

    /// Sharp takes both words before the shared host policy, off keeps the
    /// primary bias alone.
    #[test]
    fn combine_bias_words_before_host_policy() {
        let mut words = [0; 27];
        for (primary, secondary, sharp, soft, off) in [
            (0.0f32, -1.5f32, -1.5f32, -0.5f32, 0.0f32),
            (-0.25, -2.0, -2.25, -1.25, -0.25),
            (-0.0, -0.0, -0.0, -0.0, -0.0),
            (-0.0, -1.0, -1.0, -0.0, -0.0),
            // A positive secondary bias is not the upscaler's.
            (1.0, 31.0 / 16.0, 2.9375, 2.9375, 1.0),
            (1.0, 3.0, 2.9375, 2.9375, 1.0),
            (f32::NAN, -4.0, -2.0, -2.0, 0.0),
            (0.5, f32::INFINITY, 0.5, 0.5, 0.5),
            (0.5, f32::NEG_INFINITY, 0.5, 0.5, 0.5),
            (f32::NEG_INFINITY, f32::NAN, 0.0, 0.0, 0.0),
            (15.0, 1.0, D3D12_MIP_LOD_BIAS_MAX, D3D12_MIP_LOD_BIAS_MAX, 15.0),
            (-15.0, -2.0, D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MIN, -15.0),
            (f32::MAX, 0.0, D3D12_MIP_LOD_BIAS_MAX, D3D12_MIP_LOD_BIAS_MAX, D3D12_MIP_LOD_BIAS_MAX),
        ] {
            words[11] = primary.to_bits();
            words[12] = secondary.to_bits();
            for (mode, expected) in MODES.into_iter().zip([sharp, soft, off]) {
                // The host's automatic offset is zero in tests (no upscaler ratio).
                assert_eq!(
                    console_with(&words, mode).MipLODBias.to_bits(),
                    expected.to_bits(),
                    "{mode:?} {primary} {secondary}"
                );
            }
        }
    }

    /// The bias of each mode at each DLSS mode, from the word 12 the title
    /// writes there.
    #[test]
    fn each_mode_follows_the_render_scale() {
        for (scale, sharp, soft) in [
            (1.0f32, -1.0f32, 0.0f32),    // DLAA
            (2.0 / 3.0, -1.585, -0.585),  // Quality
            (0.58, -1.786, -0.786),       // Balanced
            (0.5, -2.0, -1.0),            // Performance
            (1.0 / 3.0, -2.0, -1.585),    // Ultra Performance, at the field's end
        ] {
            let title = scale.log2() - 1.0;
            for (mode, expected) in MODES.into_iter().zip([sharp, soft, 0.0]) {
                let bias = level_bias(0.0, title, mode);
                assert!((bias - expected).abs() < 1e-3, "{mode:?} at {scale}: {bias}");
            }
            assert!((level_bias(0.0, title, UpscalerBias::Soft) - scale.log2()).abs() < 1e-3);
        }
    }

    #[test]
    fn the_switch_takes_its_modes_and_the_old_words() {
        for (words, mode) in [
            (&["sharp", "1", "on", "true", "yes", " Sharp ", "1 ", "Yes\r\n"][..], Some(UpscalerBias::Sharp)),
            (&["soft", "SOFT", " soft\t"][..], Some(UpscalerBias::Soft)),
            (&["off", "0", "false", "no", "OFF", " 0 "][..], Some(UpscalerBias::Off)),
            (&["", "  ", "2", "-0.5", "auto", "softer"][..], None),
        ] {
            for word in words {
                assert_eq!(UpscalerBias::parse(word), mode, "{word:?}");
            }
        }
        for mode in MODES {
            assert_eq!(UpscalerBias::parse(mode.name()), Some(mode));
            assert_eq!(UpscalerBias::from_number(mode as u32), mode);
            assert_eq!(parse_texture_sharpness(mode.name()), Some(mode as u32));
        }
    }

    #[test]
    fn textures_are_sharp_unless_asked() {
        assert_eq!(DEFAULT_UPSCALER_BIAS, UpscalerBias::Sharp);
        assert_eq!(UpscalerBias::from_number(u32::MAX), UpscalerBias::Sharp);
    }

    #[test]
    fn only_a_negative_word_12_in_use_is_the_upscalers() {
        let mut words = [0; 27];
        for (secondary, upscaler) in [
            (-1.5f32, true),
            (-4.0, true),
            (0.0, false),
            (-0.0, false),
            (0.5, false),
            (f32::NAN, false),
            (f32::NEG_INFINITY, false),
        ] {
            words[12] = secondary.to_bits();
            for mode in MODES {
                assert_eq!(mode.takes(&words), upscaler && mode != UpscalerBias::Off, "{mode:?} {secondary}");
            }
        }
    }

    #[test]
    fn console_passes_title_bias_to_the_shared_policy_unchanged() {
        let mut words = [0; 27];
        words[10] = 8.0f32.to_bits();
        for filters in [[1, 1, 2], [3, 3, 2], [0, 0, 1], [1, 1, 0]] {
            words[1..=3].copy_from_slice(&filters);
            for bias in [-1.5f32, -0.0, 0.5] {
                words[11] = bias.to_bits();
                for mode in MODES {
                    assert_eq!(console_with(&words, mode).MipLODBias.to_bits(), words[11]);
                }
            }
        }
    }
}

/// `LARP_ANISOTROPY=<2..16>`: samplers the title made anisotropic filter at
/// this level at least (the console build asks for 2x to 8x): sharper ground
/// and road textures at flat angles; other samplers stay as they are. Unset:
/// 16 on an AMD host, the title's levels elsewhere; `0` or `off` keeps the
/// title's levels. From SousaTrashBin/larp a46b0a1 (larp-winner b615502).
pub(crate) fn anisotropy_floor() -> Option<u32> {
    static FLOOR: OnceLock<Option<u32>> = OnceLock::new();
    *FLOOR.get_or_init(|| {
        let text = std::env::var("LARP_ANISOTROPY").ok();
        let floor = match text.as_deref() {
            None => larp_shader::emit::host_is_amd().then_some(16),
            text => parse_floor(text),
        };
        if let Some(n) = floor {
            tracing::info!("samplers: anisotropic ones filter at {n}x at least (LARP_ANISOTROPY)");
        }
        floor
    })
}

fn parse_floor(text: Option<&str>) -> Option<u32> {
    let n: u32 = text?.trim().trim_end_matches(['x', 'X']).parse().ok()?;
    (2..=16).contains(&n).then_some(n)
}

/// The level a sampler filters at on the host: the title's `level`, raised
/// to `floor` when the sampler is anisotropic (its filter says so and its
/// level is over 1).
pub(crate) fn raised(level: u32, anisotropic: bool, floor: Option<u32>) -> u32 {
    match floor {
        Some(n) if anisotropic && level > 1 => level.max(n).min(16),
        _ => level,
    }
}

#[cfg(test)]
mod anisotropy_tests {
    use super::{parse_floor, raised};

    #[test]
    fn the_switch_reads_a_level_from_2_to_16() {
        assert_eq!(parse_floor(None), None);
        assert_eq!(parse_floor(Some("16")), Some(16));
        assert_eq!(parse_floor(Some(" 8x ")), Some(8));
        for bad in ["", "0", "1", "17", "on", "off", "-4"] {
            assert_eq!(parse_floor(Some(bad)), None, "{bad}");
        }
    }

    #[test]
    fn only_anisotropic_samplers_are_raised_and_never_lowered() {
        assert_eq!(raised(4, true, None), 4);
        assert_eq!(raised(4, true, Some(16)), 16);
        assert_eq!(raised(2, true, Some(8)), 8);
        assert_eq!(raised(16, true, Some(8)), 16);
        assert_eq!(raised(1, true, Some(16)), 1);
        assert_eq!(raised(4, false, Some(16)), 4);
    }
}
