//! Compile-time host boundary. Keep IPC and title policy in shared code.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;
#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("The launcher supports Windows and Linux only.");

// Exercise freedesktop quoting on both hosts.
#[cfg(all(windows, test))]
#[path = "linux/shortcut.rs"]
mod linux_shortcut_tests;

use crate::config::Config;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// The Linux shell owns the guest lifecycle, paths and preparation output.
pub(crate) const WRAPPED: bool = cfg!(target_os = "linux");
pub(crate) fn runtime_allowed(id: &str) -> bool {
    cfg!(windows) || id != "agility"
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Capabilities {
    agility: bool,
    shortcut: bool,
    runtime_dir: Option<PathBuf>,
    core: PathBuf,
    data_dir: PathBuf,
    pickers: Vec<(&'static str, &'static str)>,
    messages: Vec<(&'static str, String)>,
}
pub(crate) fn capabilities(base: &Path, c: &Config) -> Capabilities {
    let root = c.paths.larp_exe.parent().map(Path::to_owned);
    let facts = Capabilities {
        agility: true,
        shortcut: true,
        runtime_dir: root,
        core: c.paths.larp_exe.clone(),
        data_dir: c.paths.data_dir.clone(),
        pickers: vec![("gameDir", "directory"), ("larpExe", "exe")],
        messages: vec![],
    };
    host_facts(base, c, facts)
}
