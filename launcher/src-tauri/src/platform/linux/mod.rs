pub(crate) mod lease;
pub(crate) mod instance;
pub(crate) mod shortcut;
mod desktop;
#[cfg(not(test))]
pub(crate) use desktop::check_desktop;
pub(crate) use desktop::{open, startup_error};
mod hardware;
mod launch;
pub(crate) use launch::RunningChild;
mod legacy_config;
mod paths;
mod runner;
pub(crate) use hardware::detect;
pub(crate) use legacy_config::{candidate, prior, ready};
pub(crate) use paths::*;
pub(crate) use runner::*;
use std::{path::Path, process::Command};
pub(crate) fn command(path: impl AsRef<std::ffi::OsStr>) -> Command {
    Command::new(path)
}

use crate::config::Config;
pub(crate) fn host_facts(
    base: &Path,
    c: &Config,
    mut f: super::Capabilities,
) -> super::Capabilities {
    f.agility = false;
    f.pickers = vec![("gameDir", "fileOrDirectory"), ("larpExe", "exe")];
    let env = Environment::capture();
    let mut effective = c.paths.clone();
    if let Err(error) = env.resolve_state(&mut effective) {
        f.messages.push(("repairPaths", error.to_string()));
    } else {
        f.data_dir = effective.data_dir;
    }
    if let Err(error) = prior(base) {
        f.messages.push(("repairConfig", format!("{error:#}")));
    }
    match Install::resolve(&env, &c.paths.shader_replace) {
        Ok(i) => {
            if let Err(error) = i.validate(&c.paths.larp_exe) {
                f.messages.push(("coreConflict", error.to_string()));
            }
            f.runtime_dir = i.core.parent().map(Path::to_owned);
            f.core = i.core;
        }
        Err(e) => {
            f.runtime_dir = None;
            f.messages.push(("repairInstall", format!("{e:#}")));
        }
    }
    f
}
pub(crate) fn dry_check(c: Config) -> anyhow::Result<String> {
    crate::process::dry_check(c)
}
