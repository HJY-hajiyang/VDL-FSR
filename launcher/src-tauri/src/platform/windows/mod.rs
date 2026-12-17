pub(crate) mod lease;
pub(crate) mod instance;
pub(crate) mod shortcut;
mod desktop;
pub(crate) use desktop::{open, startup_error};
mod launch;
mod paths;
pub(crate) use launch::*;
mod hardware;
pub(crate) use hardware::detect;
pub(crate) use paths::*;

use crate::config::Config;
use anyhow::Result;
use std::path::Path;
pub(crate) fn ready(_: &Path) -> Result<()> {
    Ok(())
}
pub(crate) fn host_facts(_: &Path, _: &Config, facts: super::Capabilities) -> super::Capabilities {
    facts
}
