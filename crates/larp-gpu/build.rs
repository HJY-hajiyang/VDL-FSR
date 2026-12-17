//! Compiles D3D12 Memory Allocator and the layer's two C functions over it (`d3d12ma/`), for
//! `src/texheap.rs`. Only a Windows target has D3D12.
//!
//! Also hashes the sources that define shader translation and host pipeline descriptions
//! (`VDL_PIPELINE_CODE_HASH`), so UI-only changes keep the warm-manifest identity.

use std::path::{Path, PathBuf};

fn collect_sources(dir: &Path, base: &Path, skip_overlay: bool, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let rel = path.strip_prefix(base).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        if skip_overlay && (rel == "src/overlay.rs" || rel.starts_with("src/overlay/")) {
            continue;
        }
        if path.is_dir() {
            collect_sources(&path, base, skip_overlay, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push((rel, path));
        }
    }
}

fn pipeline_code_hash() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let Some(workspace) = manifest_dir.parent().and_then(Path::parent) else { return };
    let mut files = Vec::new();
    for (rel, path) in [
        ("crates/larp-gpu/Cargo.toml", manifest_dir.join("Cargo.toml")),
        (
            "crates/larp-shader/Cargo.toml",
            workspace.join("crates/larp-shader/Cargo.toml"),
        ),
    ] {
        if path.is_file() {
            files.push((rel.to_owned(), path));
        }
    }
    let shader_src = workspace.join("crates/larp-shader/src");
    let gpu_src = manifest_dir.join("src");
    collect_sources(&shader_src, workspace, false, &mut files);
    collect_sources(&gpu_src, workspace, true, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"VDL_PIPELINE_CODE_ID_v1");
    for (rel, path) in &files {
        let bytes = std::fs::read(path).unwrap_or_default();
        hasher.update(&(rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rerun-if-changed={}", shader_src.display());
    println!("cargo:rerun-if-changed={}", gpu_src.display());
    println!("cargo:rustc-env=VDL_PIPELINE_CODE_HASH={}", hasher.finalize().to_hex());
}

fn main() {
    pipeline_code_hash();
    println!("cargo:rerun-if-changed=d3d12ma");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        // Avoid MSVC 17.10+ constexpr std::mutex ABI break (0xc0000005 in MSVCP140.dll!_Mtx_lock
        // on machines with Visual C++ Redistributable < 14.40).
        .define("_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR", None)
        .include("d3d12ma")
        .file("d3d12ma/D3D12MemAlloc.cpp")
        .file("d3d12ma/shim.cpp")
        .warnings(false);
    // The shim catches what its counts throw (`d3d12ma/shim.cpp`); without
    // `/EHsc` MSVC catches it but runs no destructor on the way, so a lock
    // taken by a guard stays taken. GCC and Clang unwind by default.
    // (LarpCity PR #5691.)
    if build.get_compiler().is_like_msvc() {
        build.flag("/EHsc");
    }
    build.compile("larp_d3d12ma");
    // The SEH guard around the host's pipeline creation (`src/pipeline/blobs.rs`), in plain C
    // for MSVC's `__try`/`__except`. From larp-amd fdfe2bd.
    cc::Build::new()
        .file("d3d12ma/seh_guard.c")
        .warnings(false)
        .compile("larp_seh_guard");
}
