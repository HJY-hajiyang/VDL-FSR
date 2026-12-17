//! Shared shader-pack audit/repair and save-source discovery helpers.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;
use serde::Serialize;

use crate::config::Config;

pub(crate) mod shaders;
mod sources;
pub(crate) use shaders::{audit_shader_replace, resolve_shader_replace_dir};
pub(crate) use sources::{SaveSource, find_saves};
include!(concat!(env!("OUT_DIR"), "/shipped_shaders.rs"));

// The v0.7.1 updater copied the new DXIL but skipped these declarations.
// Keep this migration limited to the files that updater could have missed.
macro_rules! promoted_sidecars {
    (@file $name:expr) => {
        ($name, include_bytes!(concat!("../../../shaders/replace/", $name)))
    };
    ($($stem:literal),+ $(,)?) => {
        &[$(
            promoted_sidecars!(@file concat!($stem, ".cbvs")),
            promoted_sidecars!(@file concat!($stem, ".srvs")),
            promoted_sidecars!(@file concat!($stem, ".tsrvs")),
            promoted_sidecars!(@file concat!($stem, ".tuavs")),
        )+]
    };
}

const PROMOTED_SIDECARS: &[(&str, &[u8])] = promoted_sidecars!(
    "2dc364df5d3278b8.compute",
    "34fb51b8a0312e82.compute",
    "940c2635dc1312f4.compute",
    "f0c91b4d2578f5bf.compute",
);

fn unlinked_metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return None; // Includes directory junctions.
        }
    }
    (!meta.is_symlink()).then_some(meta)
}

fn restore_promoted_sidecars(dir: &Path) {
    use std::io::{ErrorKind, Write};

    if !unlinked_metadata(dir).is_some_and(|m| m.is_dir()) {
        return;
    }
    for &(name, bytes) in PROMOTED_SIDECARS {
        let dest = dir.join(name);
        if RELEASE_SHADERS.binary_search(&name).is_err()
            || !fs::symlink_metadata(&dest).is_err_and(|e| e.kind() == ErrorKind::NotFound)
            || !unlinked_metadata(&dest.with_extension("dxil")).is_some_and(|m| m.is_file())
        {
            continue;
        }
        // Publish complete bytes only, without replacing a concurrently created
        // file or link. The normal audit below reports any remaining omissions.
        if let Ok(mut file) = tempfile::NamedTempFile::new_in(dir)
            && file.write_all(bytes).is_ok()
        {
            let _ = file.persist_noclobber(dest);
        }
    }
}

pub(crate) fn repair_bundled_promoted_sidecars(config: &Config, root: &Path) {
    let bundled = root.join("shader-replace");
    if config.paths.shader_replace.as_os_str().is_empty() || config.paths.shader_replace == bundled {
        restore_promoted_sidecars(&bundled);
    }
}
