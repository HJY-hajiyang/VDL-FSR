//! The sun's shadows traced with a ray for every pixel (`sharp_sun_shadows`),
//! reading the title's pipeline database in `shaders.rpf`. Adapted from
//! WingVIn's `pengvin-gpu/src/d3d12x/shipped.rs` (the database's tables and
//! streams) and `sun_rays.rs` (the programs it looks for).

use std::path::Path;

use larp_shader::NativeProgram;
use larp_shader::emit::sun_rays as patch;
use larp_shader::fspx_compute;

const MAGIC: &[u8; 4] = b"PS\0\x09";
const HEADER: usize = 0x80;
const GRAPHICS_ENTRY: usize = 0x70;
const COMPUTE_ENTRY: usize = 0x18;
const FIRST_ALIGN: usize = 4096;
const NEXT_ALIGN: usize = 16;
const CHUNK: usize = 64 << 10;

/// `CS_RTShadowTrace32TemporalHQ_Tiled` and its `TiledFarOnly` with a ray for
/// every pixel, by the id of their code.
const EVERY_PIXEL: [u32; 2] = [0x76bc_4f8e, 0xf080_b0cf];

/// Replaces the title's reduced sun trace programs with the shipped full-res
/// ones when the game's `shaders.rpf` holds them and `larp_shader`'s patch
/// accepts them. Call before the first translation.
pub fn configure(game: &Path) -> bool {
    match load(game) {
        Ok(()) => {
            tracing::info!("sharp sun shadows: the sun's shadows are traced with a ray for every pixel");
            true
        }
        Err(why) => {
            tracing::warn!(%why, "sharp sun shadows: the sun's shadows keep the title's rays");
            false
        }
    }
}

fn load(game: &Path) -> Result<(), String> {
    let path = game.join("shaders.rpf");
    let archive = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let start = find(&archive).ok_or_else(|| format!("{}: no pipeline database", path.display()))?;
    let size = decoded_size(&archive[start..])?;
    let data = inflate(size, start, |at, out| block(archive.get(at..).unwrap_or(&[]), at, out))?;
    drop(archive);
    let db = Db::parse(data)?;
    let mut found: [Option<NativeProgram>; 2] = [None, None];
    let mut counts = false;
    for k in 0..db.compute {
        let Ok(c) = db.compute(k) else { continue };
        let Ok(program) = fspx_compute(c.packet, c.code, c.meta) else { continue };
        let id = patch::program_id(&program.code);
        if let Some(at) = EVERY_PIXEL.iter().position(|&full| full == id) {
            found[at] = Some(program);
        } else if patch::counts_known(&program.code) {
            counts = true;
        }
    }
    let [Some(near), Some(far)] = found else {
        return Err("shaders.rpf has no program with a ray for every pixel".into());
    };
    if !counts {
        return Err("the program that counts the groups is not the known one".into());
    }
    patch::configure([near, far]).map_err(str::to_owned)
}

/// The pipeline database in `data`, its tables and sections.
struct Db {
    data: Vec<u8>,
    total: usize,
    graphics: usize,
    compute: usize,
    data_table: usize,
    code_table: usize,
    data_section: usize,
    code_section: usize,
    blobs: usize,
    codes: usize,
}

struct Compute<'a> {
    packet: &'a [u8],
    code: &'a [u8],
    meta: &'a [u8],
}

impl Db {
    fn parse(data: Vec<u8>) -> Result<Self, String> {
        if data.len() < HEADER || &data[..4] != MAGIC {
            return Err("pipeline database: unknown header".into());
        }
        let n = |at: usize| u32_at(&data, at) as usize;
        let (graphics, compute, blobs, codes, data_size, code_size) =
            (n(0x50), n(0x54), n(0x58), n(0x5c), n(0x60), n(0x64));
        let data_table = HEADER + graphics * GRAPHICS_ENTRY + compute * COMPUTE_ENTRY;
        let code_table = data_table + 8 * blobs;
        let data_section = code_table + 8 * codes;
        let code_section = data_section + data_size;
        if code_section + code_size != data.len() || data_section > data.len() {
            return Err(format!(
                "pipeline database: its tables end at {:#x}, the data at {:#x}",
                code_section + code_size,
                data.len()
            ));
        }
        Ok(Self {
            total: data.len(),
            data,
            graphics,
            compute,
            data_table,
            code_table,
            data_section,
            code_section,
            blobs,
            codes,
        })
    }

    fn table(&self, table: usize, section: usize, end: usize, count: usize, k: u32) -> Result<&[u8], String> {
        let k = k as usize;
        if k >= count {
            return Err(format!("pipeline database: blob {k} of {count}"));
        }
        let at = table + 8 * k;
        let (offset, size) = (u32_at(&self.data, at) as usize, u32_at(&self.data, at + 4) as usize);
        let (from, to) = (section + offset, section + offset + size);
        if to > end {
            return Err("pipeline database: blob past its section".into());
        }
        Ok(&self.data[from..to])
    }

    fn blob(&self, k: u32) -> Result<&[u8], String> {
        self.table(self.data_table, self.data_section, self.code_section, self.blobs, k)
    }

    fn code(&self, k: u32) -> Result<&[u8], String> {
        self.table(self.code_table, self.code_section, self.total, self.codes, k)
    }

    fn compute(&self, k: usize) -> Result<Compute<'_>, String> {
        if k >= self.compute {
            return Err(format!("pipeline database: compute entry {k} of {}", self.compute));
        }
        let at = HEADER + GRAPHICS_ENTRY * self.graphics + COMPUTE_ENTRY * k;
        let e = &self.data[at..at + COMPUTE_ENTRY];
        Ok(Compute {
            packet: self.blob(u32_at(e, 8))?,
            code: self.code(u32_at(e, 16))?,
            meta: self.blob(u32_at(e, 20))?,
        })
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn zlib_header(b: &[u8]) -> bool {
    b.len() >= 2 && b[0] == 0x78 && b[1] & 0x20 == 0 && (u16::from(b[0]) << 8 | u16::from(b[1])) % 31 == 0
}

fn find(archive: &[u8]) -> Option<usize> {
    (0..archive.len().saturating_sub(2))
        .step_by(FIRST_ALIGN)
        .filter(|&at| zlib_header(&archive[at..]))
        .find(|&at| {
            let mut head = [0u8; 4];
            stream(&archive[at..], &mut head).is_some_and(|(_, out)| out == head.len()) && &head == MAGIC
        })
}

fn stream(input: &[u8], out: &mut [u8]) -> Option<(usize, usize)> {
    let mut z = zlib_rs::Inflate::new(true, 15);
    let status = z.decompress(input, out, zlib_rs::InflateFlush::NoFlush).ok()?;
    let done = status == zlib_rs::Status::StreamEnd;
    (done || z.total_out() as usize == out.len()).then(|| (z.total_in() as usize, z.total_out() as usize))
}

fn block(input: &[u8], at: usize, out: &mut [u8]) -> Result<usize, String> {
    let want = out.len();
    let mut z = zlib_rs::Inflate::new(true, 15);
    let mut status = z
        .decompress(input, out, zlib_rs::InflateFlush::NoFlush)
        .map_err(|e| format!("pipeline database: stream at {at:#x}: {e:?}"))?;
    if status != zlib_rs::Status::StreamEnd && z.total_out() as usize == want {
        let used = z.total_in() as usize;
        status = z
            .decompress(&input[used..], &mut [0u8; 1], zlib_rs::InflateFlush::NoFlush)
            .map_err(|e| format!("pipeline database: stream at {at:#x}: {e:?}"))?;
    }
    if status != zlib_rs::Status::StreamEnd || z.total_out() as usize != want {
        return Err(format!("pipeline database: stream at {at:#x} gives {} of {want} bytes", z.total_out()));
    }
    Ok(z.total_in() as usize)
}

fn decoded_size(input: &[u8]) -> Result<usize, String> {
    let mut head = [0u8; HEADER];
    stream(input, &mut head).ok_or("pipeline database: its first stream does not inflate")?;
    let n = |at: usize| u32_at(&head, at) as usize;
    let total = HEADER
        + n(0x50) * GRAPHICS_ENTRY
        + n(0x54) * COMPUTE_ENTRY
        + 8 * (n(0x58) + n(0x5c))
        + n(0x60)
        + n(0x64);
    Ok(total)
}

fn inflate(total: usize, mut at: usize, mut read: impl FnMut(usize, &mut [u8]) -> Result<usize, String>) -> Result<Vec<u8>, String> {
    let mut data = vec![0u8; total];
    for out in data.chunks_mut(CHUNK) {
        at = (at + read(at, out)?).next_multiple_of(NEXT_ALIGN);
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_truncated_or_unknown_database_is_refused() {
        assert!(Db::parse(Vec::new()).is_err());
        assert!(Db::parse(b"not a database".to_vec()).is_err());
        let mut data = vec![0u8; HEADER];
        data[..4].copy_from_slice(MAGIC);
        assert!(Db::parse(data).is_ok());
        // A data section longer than the file.
        let mut short = vec![0u8; HEADER];
        short[..4].copy_from_slice(MAGIC);
        short[0x60..0x64].copy_from_slice(&1u32.to_le_bytes());
        assert!(Db::parse(short).is_err());
    }
}
