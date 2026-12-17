//! The overlay's font: our own glyphs for the printable ASCII characters,
//! five pixels wide and nine high (seven above the baseline, two below
//! it), drawn here by hand. `#` is a pixel set; rows top to bottom, split
//! by `/`. [`glyph`] smooths them to ten by eighteen (Scale2x), which
//! rounds the diagonals. Non-ASCII characters (CJK and symbols) come from a
//! generated 10x12 bitmap table in [`cjk`].

mod cjk;

/// Glyphs from 0x20 (space) to 0x7E (tilde).
const GLYPHS: [&str; 95] = [
    "...../...../...../...../...../...../...../...../.....", // space
    "..#../..#../..#../..#../..#../...../..#../...../.....", // !
    ".#.#./.#.#./...../...../...../...../...../...../.....", // "
    ".#.#./.#.#./#####/.#.#./#####/.#.#./.#.#./...../.....", // #
    "..#../.####/#.#../.###./..#.#/####./..#../...../.....", // $
    "##.../##..#/...#./..#../.#.../#..##/...##/...../.....", // %
    ".##../#..#./#.#../.#.../#.#.#/#..#./.##.#/...../.....", // &
    "..#../..#../...../...../...../...../...../...../.....", // '
    "...#./..#../.#.../.#.../.#.../..#../...#./...../.....", // (
    ".#.../..#../...#./...#./...#./..#../.#.../...../.....", // )
    "...../..#../#.#.#/.###./#.#.#/..#../...../...../.....", // *
    "...../..#../..#../#####/..#../..#../...../...../.....", // +
    "...../...../...../...../...../..#../..#../.#.../.....", // ,
    "...../...../...../#####/...../...../...../...../.....", // -
    "...../...../...../...../...../...../..#../...../.....", // .
    "...../....#/...#./..#../.#.../#..../...../...../.....", // /
    ".###./#...#/#..##/#.#.#/##..#/#...#/.###./...../.....", // 0
    "..#../.##../..#../..#../..#../..#../.###./...../.....", // 1
    ".###./#...#/....#/...#./..#../.#.../#####/...../.....", // 2
    "#####/...#./..#../...#./....#/#...#/.###./...../.....", // 3
    "...#./..##./.#.#./#..#./#####/...#./...#./...../.....", // 4
    "#####/#..../####./....#/....#/#...#/.###./...../.....", // 5
    "..##./.#.../#..../####./#...#/#...#/.###./...../.....", // 6
    "#####/....#/...#./..#../.#.../.#.../.#.../...../.....", // 7
    ".###./#...#/#...#/.###./#...#/#...#/.###./...../.....", // 8
    ".###./#...#/#...#/.####/....#/...#./.##../...../.....", // 9
    "...../...../..#../...../...../..#../...../...../.....", // :
    "...../...../..#../...../...../..#../.#.../...../.....", // ;
    "...#./..#../.#.../#..../.#.../..#../...#./...../.....", // <
    "...../...../#####/...../#####/...../...../...../.....", // =
    ".#.../..#../...#./....#/...#./..#../.#.../...../.....", // >
    ".###./#...#/....#/...#./..#../...../..#../...../.....", // ?
    ".###./#...#/....#/.##.#/#.#.#/#.#.#/.###./...../.....", // @
    ".###./#...#/#...#/#####/#...#/#...#/#...#/...../.....", // A
    "####./#...#/#...#/####./#...#/#...#/####./...../.....", // B
    ".###./#...#/#..../#..../#..../#...#/.###./...../.....", // C
    "###../#..#./#...#/#...#/#...#/#..#./###../...../.....", // D
    "#####/#..../#..../####./#..../#..../#####/...../.....", // E
    "#####/#..../#..../####./#..../#..../#..../...../.....", // F
    ".###./#...#/#..../#.###/#...#/#...#/.####/...../.....", // G
    "#...#/#...#/#...#/#####/#...#/#...#/#...#/...../.....", // H
    ".###./..#../..#../..#../..#../..#../.###./...../.....", // I
    "..###/...#./...#./...#./...#./#..#./.##../...../.....", // J
    "#...#/#..#./#.#../##.../#.#../#..#./#...#/...../.....", // K
    "#..../#..../#..../#..../#..../#..../#####/...../.....", // L
    "#...#/##.##/#.#.#/#.#.#/#...#/#...#/#...#/...../.....", // M
    "#...#/#...#/##..#/#.#.#/#..##/#...#/#...#/...../.....", // N
    ".###./#...#/#...#/#...#/#...#/#...#/.###./...../.....", // O
    "####./#...#/#...#/####./#..../#..../#..../...../.....", // P
    ".###./#...#/#...#/#...#/#.#.#/#..#./.##.#/...../.....", // Q
    "####./#...#/#...#/####./#.#../#..#./#...#/...../.....", // R
    ".####/#..../#..../.###./....#/....#/####./...../.....", // S
    "#####/..#../..#../..#../..#../..#../..#../...../.....", // T
    "#...#/#...#/#...#/#...#/#...#/#...#/.###./...../.....", // U
    "#...#/#...#/#...#/#...#/#...#/.#.#./..#../...../.....", // V
    "#...#/#...#/#...#/#.#.#/#.#.#/#.#.#/.#.#./...../.....", // W
    "#...#/#...#/.#.#./..#../.#.#./#...#/#...#/...../.....", // X
    "#...#/#...#/#...#/.#.#./..#../..#../..#../...../.....", // Y
    "#####/....#/...#./..#../.#.../#..../#####/...../.....", // Z
    ".###./.#.../.#.../.#.../.#.../.#.../.###./...../.....", // [
    "...../#..../.#.../..#../...#./....#/...../...../.....", // backslash
    ".###./...#./...#./...#./...#./...#./.###./...../.....", // ]
    "..#../.#.#./#...#/...../...../...../...../...../.....", // ^
    "...../...../...../...../...../...../#####/...../.....", // _
    ".#.../..#../...../...../...../...../...../...../.....", // `
    "...../...../.###./....#/.####/#...#/.####/...../.....", // a
    "#..../#..../#.##./##..#/#...#/#...#/####./...../.....", // b
    "...../...../.###./#..../#..../#...#/.###./...../.....", // c
    "....#/....#/.##.#/#..##/#...#/#...#/.####/...../.....", // d
    "...../...../.###./#...#/#####/#..../.###./...../.....", // e
    "..##./.#..#/.#.../###../.#.../.#.../.#.../...../.....", // f
    "...../...../.####/#...#/#...#/#...#/.####/....#/.###.", // g
    "#..../#..../#.##./##..#/#...#/#...#/#...#/...../.....", // h
    "..#../...../.##../..#../..#../..#../.###./...../.....", // i
    "...#./...../..##./...#./...#./...#./...#./#..#./.##..", // j
    "#..../#..../#..#./#.#../##.../#.#../#..#./...../.....", // k
    ".##../..#../..#../..#../..#../..#../.###./...../.....", // l
    "...../...../##.#./#.#.#/#.#.#/#.#.#/#.#.#/...../.....", // m
    "...../...../#.##./##..#/#...#/#...#/#...#/...../.....", // n
    "...../...../.###./#...#/#...#/#...#/.###./...../.....", // o
    "...../...../####./#...#/#...#/#...#/####./#..../#....", // p
    "...../...../.####/#...#/#...#/#...#/.####/....#/....#", // q
    "...../...../#.##./##..#/#..../#..../#..../...../.....", // r
    "...../...../.###./#..../.###./....#/####./...../.....", // s
    ".#.../.#.../###../.#.../.#.../.#..#/..##./...../.....", // t
    "...../...../#...#/#...#/#...#/#..##/.##.#/...../.....", // u
    "...../...../#...#/#...#/#...#/.#.#./..#../...../.....", // v
    "...../...../#...#/#...#/#.#.#/#.#.#/.#.#./...../.....", // w
    "...../...../#...#/.#.#./..#../.#.#./#...#/...../.....", // x
    "...../...../#...#/#...#/#...#/#...#/.####/....#/.###.", // y
    "...../...../#####/...#./..#../.#.../#####/...../.....", // z
    "...#./..#../..#../.#.../..#../..#../...#./...../.....", // {
    "..#../..#../..#../..#../..#../..#../..#../...../.....", // |
    ".#.../..#../..#../...#./..#../..#../.#.../...../.....", // }
    "...../...../.#.../#.#.#/...#./...../...../...../.....", // ~
];

/// A glyph's size before smoothing.
pub(crate) const WIDTH: usize = 5;
pub(crate) const HEIGHT: usize = 9;

/// The glyph of `c` as rows of bits (bit 4 the left column), a box for
/// what the font does not have.
fn rows(c: char) -> [u8; HEIGHT] {
    let code = c as u32;
    if !(0x20..0x7F).contains(&code) {
        return [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F, 0, 0];
    }
    let mut out = [0u8; HEIGHT];
    for (row, text) in GLYPHS[(code - 0x20) as usize]
        .split('/')
        .enumerate()
        .take(HEIGHT)
    {
        out[row] = text
            .bytes()
            .fold(0, |bits, b| (bits << 1) | u8::from(b == b'#'));
    }
    out
}

/// The glyph of `c` smoothed to twice its size: `2 * HEIGHT` rows of
/// `2 * WIDTH` pixels, true where set. Fallback when the host font cannot
/// be rasterized (tests, Wine without fonts).
fn legacy_glyph(c: char) -> [[bool; 2 * WIDTH]; 2 * HEIGHT] {
    if !c.is_ascii()
        && let Some(g) = cjk::glyph(c)
    {
        return g;
    }
    let rows = rows(c);
    let at = |x: isize, y: isize| {
        (0..WIDTH as isize).contains(&x)
            && (0..HEIGHT as isize).contains(&y)
            && rows[y as usize] >> (WIDTH as isize - 1 - x) & 1 != 0
    };
    let mut out = [[false; 2 * WIDTH]; 2 * HEIGHT];
    for y in 0..HEIGHT as isize {
        for x in 0..WIDTH as isize {
            // Scale2x: each pixel becomes four, a corner taking the colour
            // of the two neighbours beside it when those agree and the two
            // across disagree.
            let p = at(x, y);
            let (up, left, right, down) = (at(x, y - 1), at(x - 1, y), at(x + 1, y), at(x, y + 1));
            let e0 = if left == up && left != down && up != right {
                up
            } else {
                p
            };
            let e1 = if up == right && up != left && right != down {
                right
            } else {
                p
            };
            let e2 = if down == left && down != right && left != up {
                left
            } else {
                p
            };
            let e3 = if right == down && right != up && down != left {
                down
            } else {
                p
            };
            let (ox, oy) = (2 * x as usize, 2 * y as usize);
            out[oy][ox] = e0;
            out[oy][ox + 1] = e1;
            out[oy + 1][ox] = e2;
            out[oy + 1][ox + 1] = e3;
        }
    }
    out
}

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// One grid cell of the overlay in logical pixels: how wide a glyph may be
/// and how tall its box is.
pub(crate) const CELL_W: usize = 12;
pub(crate) const CELL_H: usize = 18;
/// Subpixels per logical pixel in cached glyph masks. The masks are
/// rasterized by the host at this size and sampled at the final overlay
/// scale, so text stays crisp both below and above 1x.
pub(crate) const SUPERSAMPLE: usize = 4;

/// A glyph rasterized into its cell box at [`SUPERSAMPLE`] resolution.
pub(crate) struct GlyphMask {
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// Coverage 0..=255, row-major.
    pub(crate) alpha: Vec<u8>,
}

fn masks() -> &'static Mutex<HashMap<(char, u32), Arc<GlyphMask>>> {
    static MASKS: OnceLock<Mutex<HashMap<(char, u32), Arc<GlyphMask>>>> = OnceLock::new();
    MASKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The cached mask of `c` in a box `big` columns wide (1 for normal text,
/// 2 for a head row's large first span). `big` is clamped to 1..=2.
pub(crate) fn glyph_mask(c: char, big: u32) -> Arc<GlyphMask> {
    let big = big.clamp(1, 2);
    cached(c, big, || host_mask(c, big).unwrap_or_else(|| legacy_mask(c, big)))
}

/// The text tiers the frosted panels use: each is a cell width and height
/// in logical pixels, with the host font's em chosen to sit well inside it.
/// Tier 0 is the original normal cell and tier 1 its double-size head cell.
pub(crate) const TIERS: [(usize, usize, usize, usize); 6] = [
    (12, 18, 15, 13),
    (24, 36, 30, 27),
    (10, 15, 12, 11),
    (14, 21, 18, 16),
    (20, 28, 25, 22),
    (24, 36, 40, 34),
];

/// The height of one character cell at `tier`, in logical pixels.
pub(crate) fn cell_height(tier: usize) -> usize {
    TIERS[tier.min(TIERS.len() - 1)].1
}

/// The cached mask of `c` at `tier` of [`TIERS`].
pub(crate) fn glyph_mask_tier(c: char, tier: usize) -> Arc<GlyphMask> {
    let tier = tier.min(TIERS.len() - 1);
    if tier == 0 {
        return glyph_mask(c, 1);
    }
    if tier == 1 {
        return glyph_mask(c, 2);
    }
    let key = 100 + tier as u32;
    cached(c, key, || {
        let (cw, ch, em_ascii, em_cjk) = TIERS[tier];
        host_mask_ex(c, cw as i32, ch as i32, em_ascii as i32, em_cjk as i32)
            .unwrap_or_else(|| legacy_mask_ex(c, cw, ch))
    })
}

fn cached(c: char, key: u32, make: impl FnOnce() -> GlyphMask) -> Arc<GlyphMask> {
    let key = (c, key);
    if let Some(mask) = masks().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Arc::clone(mask);
    }
    let mask = Arc::new(make());
    masks().lock().unwrap_or_else(|e| e.into_inner()).insert(key, Arc::clone(&mask));
    mask
}

/// Rasterizes `c` through the host's GDI font: a real, hinted, antialiased
/// face instead of upscaling a tiny bitmap. `big == 2` uses a larger em so
/// the head row's figure keeps its weight.
#[cfg(windows)]
fn host_mask(c: char, big: u32) -> Option<GlyphMask> {
    let (em_ascii, em_cjk) = if big == 1 { (15, 13) } else { (30, 27) };
    host_mask_ex(c, (CELL_W * big as usize) as i32, (CELL_H * big as usize) as i32, em_ascii, em_cjk)
}

#[cfg(windows)]
fn host_mask_ex(c: char, cell_w: i32, cell_h: i32, em_ascii: i32, em_cjk: i32) -> Option<GlyphMask> {
    use std::ptr;
    use windows_sys::Win32::Graphics::Gdi::{
        ANTIALIASED_QUALITY, BACKGROUND_MODE, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteDC, DeleteObject,
        DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DrawTextW, FF_DONTCARE, FW_NORMAL,
        OUT_TT_PRECIS, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    };
    use windows_sys::Win32::Foundation::RECT;
    let w = cell_w * SUPERSAMPLE as i32;
    let h = cell_h * SUPERSAMPLE as i32;
    // Latin uses a monospaced face at a slightly larger em so digits and
    // labels fill their cells; CJK uses the UI face.
    let (face_name, em_logical) = if c.is_ascii() {
        ("Consolas", em_ascii)
    } else {
        ("Microsoft YaHei UI", em_cjk)
    };
    let em = em_logical * SUPERSAMPLE as i32;
    // SAFETY: plain GDI calls on a memory DC and a DIB section of our own,
    // all handles released before returning.
    unsafe {
        let dc = CreateCompatibleDC(ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        // White background so black text leaves its coverage in the red byte.
        ptr::write_bytes(bits as *mut u8, 0xFF, (w * h * 4) as usize);
        let old_bmp = SelectObject(dc, bmp);
        let face: Vec<u16> = face_name.encode_utf16().chain([0]).collect();
        let font = CreateFontW(
            -em,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            u32::from(DEFAULT_CHARSET),
            u32::from(OUT_TT_PRECIS),
            u32::from(CLIP_DEFAULT_PRECIS),
            u32::from(ANTIALIASED_QUALITY),
            u32::from(DEFAULT_PITCH) | u32::from(FF_DONTCARE),
            face.as_ptr(),
        );
        if font.is_null() {
            SelectObject(dc, old_bmp);
            DeleteObject(bmp);
            DeleteDC(dc);
            return None;
        }
        let old_font = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as BACKGROUND_MODE as i32);
        SetTextColor(dc, 0);
        let mut units = [0u16; 2];
        let text = c.encode_utf16(&mut units);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let drawn = DrawTextW(
            dc,
            text.as_ptr(),
            text.len() as i32,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let mut alpha = vec![0u8; (w * h) as usize];
        if drawn > 0 {
            let bytes = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
            for (i, a) in alpha.iter_mut().enumerate() {
                *a = 255 - bytes[i * 4 + 2];
            }
        }
        SelectObject(dc, old_font);
        DeleteObject(font);
        SelectObject(dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(dc);
        Some(GlyphMask {
            width: w as usize,
            height: h as usize,
            alpha,
        })
    }
}

#[cfg(not(windows))]
fn host_mask(_c: char, _big: u32) -> Option<GlyphMask> {
    None
}

#[cfg(not(windows))]
fn host_mask_ex(_c: char, _cell_w: i32, _cell_h: i32, _em_ascii: i32, _em_cjk: i32) -> Option<GlyphMask> {
    None
}

/// Converts the built-in bitmap glyph into a mask laid out in a cell of
/// `cell_w` x `cell_h` logical pixels, for tiers without a host font.
fn legacy_mask_ex(c: char, cell_w: usize, cell_h: usize) -> GlyphMask {
    let glyph = legacy_glyph(c);
    let sup = SUPERSAMPLE;
    let w = cell_w * sup;
    let h = cell_h * sup;
    let mut alpha = vec![0u8; w * h];
    for y in 0..h {
        let gy = (y * 2 * HEIGHT / h).min(2 * HEIGHT - 1);
        for x in 0..w {
            let gx = (x * 2 * WIDTH / w).min(2 * WIDTH - 1);
            if glyph[gy][gx] {
                alpha[y * w + x] = 255;
            }
        }
    }
    GlyphMask {
        width: w,
        height: h,
        alpha,
    }
}

/// Converts the built-in bitmap glyph into the same mask layout, used when
/// the host font cannot be opened.
fn legacy_mask(c: char, big: u32) -> GlyphMask {
    let glyph = legacy_glyph(c);
    let w = CELL_W * big as usize * SUPERSAMPLE;
    let h = CELL_H * big as usize * SUPERSAMPLE;
    let mut alpha = vec![0u8; w * h];
    let block = big as usize * SUPERSAMPLE;
    let offset = big as usize * SUPERSAMPLE;
    for (gy, row) in glyph.iter().enumerate() {
        for (gx, &on) in row.iter().enumerate() {
            if !on {
                continue;
            }
            for dy in 0..block {
                let y = gy * block + dy;
                if y >= h {
                    continue;
                }
                for dx in 0..block {
                    let x = offset + gx * block + dx;
                    if x < w {
                        alpha[y * w + x] = 255;
                    }
                }
            }
        }
    }
    GlyphMask {
        width: w,
        height: h,
        alpha,
    }
}
