//! Ray-traced sun shadows from a ray for every pixel, adapted from WingVIn's
//! `pengvin-gpu/src/d3d12x/sun_rays.rs`.
//!
//! The title sorts the screen's 16x16 tiles into three classes and traces a
//! ray for every 2, 4 or 8 pixels in them. It ships the same program with a
//! ray for every pixel, with the same inputs and outputs, and has no setting
//! that picks it. A group of that program covers 32 pixels instead of 64, 128
//! or 256, so a tile always takes eight groups.
//!
//! With the option on, the two reduced trace programs a container names are
//! replaced by the shipped full-res ones ([`configure`]d from the title's
//! pipeline database, `larp-gpu::sun_rays`), and the program that counts the
//! groups of every class writes 8 for each. The far trace takes leaves for
//! solid cards, whose shadows look pixelated with a small sun, so the near
//! trace gets the small sun ([`small_sun`]).

use std::cell::Cell;
use std::sync::OnceLock;

use crate::native::{HwStage, NativeProgram};

thread_local! {
    /// Whether this thread's translations apply the configured sun trace swap;
    /// off to retry a program that did not translate with it.
    static ENABLED: Cell<bool> = const { Cell::new(true) };
}

/// Runs `f` with the sun trace patch applied when `on` (and configured); the
/// previous value is put back when `f` returns or unwinds.
pub fn with_sun_rays<R>(on: bool, f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ENABLED.set(self.0);
        }
    }
    let _restore = Restore(ENABLED.replace(on));
    f()
}

/// `CS_CopyShadowTileCounts`, which writes the groups of every class.
const COUNTS: (u32, usize) = (0xc3fb_d613, 1536);

struct Programs {
    traces: [NativeProgram; 2],
}

static PROGRAMS: OnceLock<Programs> = OnceLock::new();

/// FNV-1a of the code, as WingVIn's `program_id`.
pub fn program_id(code: &[u8]) -> u32 {
    code.iter().fold(0x811c_9dc5u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// Which full-res trace (near, far) stands in for a program, by its size and id.
fn stand_in(len: usize, id: impl FnOnce() -> u32) -> Option<usize> {
    let (reduced, at) = match len {
        239_464 => (0xcb27_e24b, 0),
        138_344 => (0xf382_4cb5, 0),
        165_608 => (0xc62f_8300, 0),
        139_368 => (0x9471_e6d4, 1),
        89_000 => (0x596b_22d4, 1),
        115_112 => (0xb520_9f3b, 1),
        _ => return None,
    };
    (id() == reduced).then_some(at)
}

/// The two full-res trace programs from the title's pipeline database (near,
/// far), with the near trace's small sun patched in. `Err` when the near
/// trace's two suns are not where they were.
pub fn configure(mut traces: [NativeProgram; 2]) -> Result<(), &'static str> {
    if !small_sun(&mut traces[0].code) {
        return Err("the trace's two suns are not where they were");
    }
    PROGRAMS
        .set(Programs { traces })
        .map_err(|_| "the sun's shadows are already configured")
}

/// Whether `code` is the tile-counts program the patch knows: its size, id
/// and the six loads it replaces.
pub fn counts_known(code: &[u8]) -> bool {
    if code.len() != COUNTS.1 || program_id(code) != COUNTS.0 {
        return false;
    }
    let Some(words) = code.get(0x170..0x170 + LOADS.len() * 4) else { return false };
    words
        .as_chunks::<4>()
        .0
        .iter()
        .zip(LOADS)
        .all(|(word, load)| u32::from_le_bytes(*word) == load)
}

/// Whether `native` is a program the patch would change.
fn would_patch(native: &NativeProgram) -> bool {
    if native.stage != HwStage::Cs {
        return false;
    }
    let len = native.code.len();
    counts_known(&native.code) || stand_in(len, || program_id(&native.code)).is_some()
}

/// Patches `native` with the full-res sun trace or the eight-group tile
/// counts when [`configure`]d and [`with_sun_rays`] allows; other programs
/// are left as they are.
pub(super) fn apply(native: &mut NativeProgram) {
    if !ENABLED.get() {
        return;
    }
    let Some(programs) = PROGRAMS.get() else { return };
    let len = native.code.len();
    if counts_known(&native.code) {
        eight_groups(&mut native.code);
    } else if let Some(at) = stand_in(len, || program_id(&native.code)) {
        let layout = std::mem::take(&mut native.layout);
        *native = NativeProgram { layout, ..programs.traces[at].clone() };
    }
}

/// The six loads of the constants the title uses for the groups of a tile in
/// the three classes: `s8` to `s10`, here 8.0.
const LOADS: [u32; 6] = [0xf420_0206, 0xfa00_0010, 0xf420_0246, 0xfa00_0014, 0xf420_0286, 0xfa00_0018];

fn eight_groups(code: &mut [u8]) -> bool {
    let mov = |sgpr: u32| [0xbe80_03ff | sgpr << 16, 8f32.to_bits()];
    let [a, b, c] = [mov(8), mov(9), mov(10)];
    swap(code, 0x170, &LOADS, &[a[0], a[1], b[0], b[1], c[0], c[1]])
}

/// Replaces the words at `at` where they are `from`.
fn swap(code: &mut [u8], at: usize, from: &[u32], to: &[u32]) -> bool {
    let Some(words) = code.get_mut(at..at + from.len() * 4) else { return false };
    let words = words.as_chunks_mut::<4>().0;
    if !words.iter().zip(from).all(|(word, from)| *word == from.to_le_bytes()) {
        return false;
    }
    for (word, to) in words.iter_mut().zip(to) {
        *word = to.to_le_bytes();
    }
    true
}

/// The title has two sizes of the sun and blends them by a mark of the pixel:
/// `v_max_f32 vA` of two marks, then `base + vA * (small - base)`. Here every
/// pixel takes the small one, which clouds still widen.
fn small_sun(code: &mut [u8]) -> bool {
    const NEAR: usize = 32;
    let words = code.as_chunks_mut::<4>().0;
    let mut found = 0;
    for at in 0..words.len() {
        let word = |i: usize| words.get(at + i).map_or(0, |&word| u32::from_le_bytes(word));
        if word(0) >> 25 != 0x10 || word(0) & 0x100 == 0 {
            continue;
        }
        let mark = word(0) >> 17 & 0xff;
        // v_cmp_lt_f32 sN, 0, vA and v_mac_f32 vB, vA, vC
        let asked = (1..NEAR).any(|i| word(i) >> 16 == 0xd401 && word(i + 1) == (0x100 | mark) << 9 | 0x80);
        let blended = (1..NEAR).any(|i| word(i) >> 25 == 0x1f && word(i) & 0x1ff == 0x100 | mark);
        if asked && blended {
            // v_mov_b32 vA, 1.0
            words[at] = (0x7e00_02f2 | mark << 17).to_le_bytes();
            found += 1;
        }
    }
    found == 6
}

/// Whether `container`'s program would be patched when the sun shadows are
/// configured: `shader_cache` keys those programs apart.
pub fn sun_rays_for(container: &[u8]) -> bool {
    if PROGRAMS.get().is_none() {
        return false;
    }
    let Ok(c) = super::Container::parse(container) else { return false };
    let Some(dxil) = c.part(crate::dxbc::FourCC::DXIL) else { return false };
    let Ok(programs) = crate::native_programs(dxil.data) else { return false };
    programs.iter().any(would_patch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_program_is_not_a_sun_trace() {
        assert_eq!(stand_in(16, || 0xcb27_e24b), None);
        assert!(!counts_known(&[0; 16]));
    }

    #[test]
    fn the_counts_program_has_the_six_loads() {
        let mut words = vec![0xbf80_0000u32; 0x180];
        for (i, load) in LOADS.into_iter().enumerate() {
            words[0x170 / 4 + i] = load;
        }
        let mut code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(code.len(), 0x180 * 4);
        assert!(eight_groups(&mut code));
        assert!(!eight_groups(&mut code));
    }
}
