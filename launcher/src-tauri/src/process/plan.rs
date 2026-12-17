use super::*;

// Older runtimes accept these Full and Fast spellings too. Balanced needs
// a newer runtime and must never silently run a different preparation mode.
pub(super) fn prepare_args(mode: &str) -> &'static [&'static str] {
    match mode {
        "fast" => &[],
        "balanced" => &["--prepare-mode", "balanced"],
        _ => &["--pipelines"],
    }
}

pub(super) fn append_action_args(
    child: &mut Command,
    config: &Config,
    kind: Kind,
    translate: bool,
) {
    match kind {
        Kind::Play => {} // Already built by prepare_command.
        Kind::Shaders => {
            crate::platform::prepare(child, config, translate);
            child.args(prepare_args(&config.launch.prepare_mode));
        }
    }
}

pub(super) fn unsupported_preparation(lower: &str) -> bool {
    (lower.contains("--prepare-mode") && lower.contains("unexpected argument"))
        || (lower.contains("prepare-shaders")
            && (lower.contains("unrecognized subcommand")
                || lower.contains("unknown command")
                || lower.contains("unexpected argument")
                || lower.contains("unknown subcommand")))
}

pub(super) fn planned(
    ctx: &LaunchContext,
    config: &Config,
    root: &Path,
    kind: Kind,
    translate: bool,
) -> Result<Command> {
    let warp = ctx.warp();
    let create = |write| -> Result<Command> {
        let mut child = build(ctx, config, root, kind, warp.as_deref(), write)?;
        append_action_args(&mut child, config, kind, translate);
        Ok(child)
    };
    if crate::platform::WRAPPED {
        let dry = create(false)?;
        ctx.preflight(&dry, false)?;
        if kind == Kind::Shaders {
            return Ok(dry);
        }
    }
    create(true)
}
