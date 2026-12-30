//! Self-update: download the release package, verify it, replace the files it
//! ships, keep everything else (mods, runtimes, config, saves), restart through
//! `instance::restart`, and let the restarted launcher prepare the shaders.
//!
//! Every change to the installation is recorded in `.vdl-fsr-update/journal.json`
//! before it happens; an interrupted or failed update is rolled back from the
//! backup on the next start (or immediately on error). The backup stays until
//! the restarted launcher finishes preparing shaders and calls `finish_update`.

use crate::{Launcher, Reply, async_runtime, begin_operation, portable_directory, reply};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, State};
use zip::ZipArchive;

const WORK_DIR: &str = ".vdl-fsr-update";
const MAX_ZIP_BYTES: u64 = 256 * 1024 * 1024;
const MAX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRY_BYTES: u64 = 192 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const RESTART_DELAY: Duration = Duration::from_millis(500);

static CANCEL: AtomicBool = AtomicBool::new(false);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);

struct DownloadGuard;
impl Drop for DownloadGuard {
    fn drop(&mut self) {
        DOWNLOADING.store(false, Ordering::SeqCst);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingUpdate {
    pub version: String,
    #[serde(default)]
    pub prepare_shaders: bool,
    #[serde(default)]
    pub launcher_new: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct JournalEntry {
    dest: String,
    backup: String,
    had_old: bool,
    dir: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Journal {
    version: String,
    phase: String,
    root: String,
    launcher: String,
    launcher_old: String,
    #[serde(default)]
    launcher_swapped: bool,
    #[serde(default)]
    launcher_new: Option<String>,
    #[serde(default)]
    entries: Vec<JournalEntry>,
}

#[derive(Clone, Serialize)]
struct Progress {
    phase: &'static str,
    message: String,
    done: u64,
    total: Option<u64>,
}

fn emit_progress(app: &AppHandle, phase: &'static str, message: impl Into<String>, done: u64, total: Option<u64>) {
    let _ = app.emit("update-progress", Progress { phase, message: message.into(), done, total });
}

fn work_dir(root: &Path) -> PathBuf {
    root.join(WORK_DIR)
}

fn launcher_old_path(launcher: &Path) -> PathBuf {
    let name = launcher.file_name().and_then(|name| name.to_str()).unwrap_or("vdl-fsr-launcher.exe");
    launcher.with_file_name(format!("{name}.old"))
}

fn launcher_new_path(launcher: &Path) -> PathBuf {
    let name = launcher.file_name().and_then(|name| name.to_str()).unwrap_or("vdl-fsr-launcher.exe");
    launcher.with_file_name(format!("{name}.new"))
}

/// `0.6.3-p2`, `v0.6.3-p2`, `0.6.3p2` and `0.6.3_p2` are the same version.
fn normalized_version(raw: &str) -> String {
    raw.trim()
        .trim_start_matches(['v', 'V'])
        .chars()
        .filter(|ch| !matches!(ch, '-' | '_' | ' ' | '.'))
        .collect::<String>()
        .to_ascii_lowercase()
}

fn read_config(state: &Launcher) -> Result<crate::Config> {
    crate::Config::read_saved(&state.base)?.context("Choose the VDL-FSR core path first.")
}

fn install_root(config: &crate::Config) -> Result<PathBuf> {
    let exe = &config.paths.larp_exe;
    ensure!(!exe.as_os_str().is_empty(), "Choose the VDL-FSR core path first.");
    let root = exe.parent().context("The VDL-FSR core path has no folder.")?.to_owned();
    ensure!(root.is_dir(), "The VDL-FSR folder does not exist.");
    Ok(root)
}

fn shader_dir(config: &crate::Config, root: &Path) -> PathBuf {
    if config.paths.shader_replace.as_os_str().is_empty() {
        root.join("shader-replace")
    } else {
        config.paths.shader_replace.clone()
    }
}

fn cache_dir(config: &crate::Config, root: &Path) -> PathBuf {
    if config.paths.cache_dir.as_os_str().is_empty() {
        root.join("cache")
    } else {
        config.paths.cache_dir.clone()
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    crate::settings::atomic_write(path, &serde_json::to_vec_pretty(value)?)
}

fn hash_file(path: &Path, limit: u64) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        ensure!(total <= limit, "File exceeds the size limit");
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

fn transfer_problem(error: &(dyn std::error::Error + 'static)) -> String {
    let mut cause = Some(error);
    let mut connection = false;
    while let Some(err) = cause {
        if let Some(request) = err.downcast_ref::<reqwest::Error>() {
            if let Some(code) = request.status() {
                return format!("HTTP error {}.", code.as_u16());
            }
            if request.is_timeout() {
                return "Connection timed out.".into();
            }
            connection |= request.is_connect();
        } else {
            let text = err.to_string().to_ascii_lowercase();
            if text.contains("certificate") || text.contains("unknownissuer") {
                return "Certificate verification failed.".into();
            }
            if text.contains("dns") || text.contains("failed to lookup address") {
                return "DNS lookup failed.".into();
            }
            if err.downcast_ref::<io::Error>().is_some_and(|error| error.kind() == io::ErrorKind::TimedOut) {
                return "Connection timed out.".into();
            }
        }
        cause = err.source();
    }
    if connection { "Connection failed." } else { "Network request failed." }.into()
}

/// Top-level names the update never touches, even if a package contained them.
fn denied(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "mods"
            | "mods.ini"
            | "launcher-config.json"
            | "logs"
            | "data"
            | "cache"
            | ".vdl-fsr-update"
            | ".vodka-install.lock"
            | "plugins"
            | "packages"
            | "profiles"
            | "scripts"
            | "d3d12"
            | "fsr"
            | "xess"
            | "dlssnr-amd"
            | "optiscaler"
            | "optiscaler.ini"
            | "winmm.dll"
            | "winmm.dll.nr"
            | "xinput1_4.dll"
            | "intimacy-keys.ini"
            | "superman_settings.ini"
    ) || lower.starts_with("vise")
        || lower.starts_with("vicehook")
        || lower.starts_with("visf")
}

struct StagedEntry {
    index: usize,
    relative: String,
}

fn inspect_zip(path: &Path) -> Result<Vec<StagedEntry>> {
    let file = File::open(path).with_context(|| format!("Opening {}", path.display()))?;
    let mut archive = ZipArchive::new(file).context("Opening the update package")?;
    ensure!(archive.len() <= MAX_ENTRIES, "The update package contains too many files.");
    let mut raw: Vec<(usize, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut total = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).context("Reading the update package")?;
        if entry.is_dir() {
            continue;
        }
        let Some(relative) = entry.enclosed_name() else {
            bail!("The update package contains an unsafe path.");
        };
        let name = relative.to_string_lossy().replace('\\', "/");
        ensure!(!name.is_empty(), "The update package contains an empty path.");
        if let Some(mode) = entry.unix_mode()
            && mode & 0o170000 == 0o120000
        {
            bail!("The update package contains a symbolic link ({name}).");
        }
        ensure!(seen.insert(name.clone()), "The update package contains a duplicate file ({name}).");
        let size = entry.size();
        ensure!(size <= MAX_ENTRY_BYTES, "{name} exceeds the file size limit.");
        total = total.saturating_add(size);
        ensure!(total <= MAX_EXTRACTED_BYTES, "The update package is too large when extracted.");
        raw.push((index, name));
    }
    ensure!(!raw.is_empty(), "The update package is empty.");
    let top: Option<String> = if raw.iter().any(|(_, name)| name == "vdl-fsr.exe") {
        None
    } else {
        let mut head: Option<&str> = None;
        let mut single = true;
        for (_, name) in &raw {
            let first = name.split('/').next().unwrap_or_default();
            match head {
                None => head = Some(first),
                Some(existing) if existing != first => {
                    single = false;
                    break;
                }
                _ => {}
            }
        }
        match head {
            Some(first) if single && !first.is_empty() => {
                let probe = format!("{first}/vdl-fsr.exe");
                if raw.iter().any(|(_, name)| name == &probe) {
                    Some(first.to_string())
                } else {
                    bail!("The update package does not contain vdl-fsr.exe.");
                }
            }
            _ => bail!("The update package does not contain vdl-fsr.exe."),
        }
    };
    let mut entries = Vec::with_capacity(raw.len());
    for (index, name) in raw {
        let relative = match &top {
            Some(head) => name
                .strip_prefix(head.as_str())
                .and_then(|rest| rest.strip_prefix('/'))
                .unwrap_or_default()
                .to_string(),
            None => name,
        };
        ensure!(!relative.is_empty(), "The update package contains an unsafe path.");
        entries.push(StagedEntry { index, relative });
    }
    ensure!(
        entries.iter().any(|entry| entry.relative == "vdl-fsr.exe"),
        "The update package does not contain vdl-fsr.exe."
    );
    ensure!(
        entries.iter().any(|entry| entry.relative.eq_ignore_ascii_case("vdl-fsr-launcher.exe")),
        "The update package does not contain vdl-fsr-launcher.exe."
    );
    Ok(entries)
}

fn stage_zip(zip: &Path, staging: &Path) -> Result<Vec<String>> {
    let entries = inspect_zip(zip)?;
    fs::create_dir_all(staging)?;
    let mut archive = ZipArchive::new(File::open(zip)?).context("Opening the update package")?;
    let mut files = Vec::with_capacity(entries.len());
    for entry in &entries {
        let mut source = archive.by_index(entry.index).context("Reading the update package")?;
        let dest = staging.join(&entry.relative);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&dest).with_context(|| format!("Extracting {}", entry.relative))?;
        let copied = io::copy(&mut source.by_ref().take(MAX_ENTRY_BYTES + 1), &mut out)?;
        ensure!(copied <= MAX_ENTRY_BYTES, "{} exceeds the file size limit.", entry.relative);
        out.flush()?;
        files.push(entry.relative.clone());
    }
    Ok(files)
}

fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for item in fs::read_dir(src)? {
        let item = item?;
        let from = item.path();
        let to = dst.join(item.file_name());
        if item.file_type()?.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to).with_context(|| format!("Copying {} to {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

fn move_path(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let meta = fs::symlink_metadata(src)?;
    if meta.is_dir() {
        copy_dir(src, dst)?;
        fs::remove_dir_all(src)?;
    } else {
        fs::copy(src, dst).with_context(|| format!("Copying {} to {}", src.display(), dst.display()))?;
        fs::remove_file(src)?;
    }
    Ok(())
}

fn remove_path(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(meta) if meta.is_dir() => {
            fs::remove_dir_all(path)?;
            Ok(())
        }
        Ok(_) => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) => {
                // A running executable cannot be deleted but can be renamed aside.
                let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("file");
                let aside = path.with_file_name(format!("{name}.bad"));
                let _ = fs::remove_file(&aside);
                fs::rename(path, &aside).map_err(|_| error)?;
                Ok(())
            }
        },
    }
}

struct PlanItem {
    src: PathBuf,
    dest: PathBuf,
    backup: PathBuf,
    had_old: bool,
    dir: bool,
}

fn collect_files(dir: &Path, base: &Path, out: &mut Vec<(PathBuf, String)>) -> Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let path = item.path();
        if item.file_type()?.is_dir() {
            collect_files(&path, base, out)?;
        } else {
            let relative = path.strip_prefix(base)?.to_string_lossy().replace('\\', "/");
            out.push((path, relative));
        }
    }
    Ok(())
}

fn plan_items(
    staging: &Path,
    root: &Path,
    launcher: &Path,
    config: &crate::Config,
    work: &Path,
) -> Result<(Vec<PlanItem>, Option<PlanItem>)> {
    let backup_root = work.join("backup");
    let launcher_dir = launcher.parent().context("The launcher path has no folder.")?.to_owned();
    let shader_dest = shader_dir(config, root);
    let mut items: Vec<PlanItem> = Vec::new();
    let mut launcher_item: Option<PlanItem> = None;
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        let lower = name.to_ascii_lowercase();
        let src = entry.path();
        let is_dir = entry.file_type()?.is_dir();
        if lower == "vdl-fsr-launcher.exe" && !is_dir {
            let had_old = launcher.exists();
            launcher_item = Some(PlanItem {
                src,
                dest: launcher.to_owned(),
                backup: launcher_old_path(launcher),
                had_old,
                dir: false,
            });
            continue;
        }
        if denied(&lower) {
            eprintln!("[updater] skipping protected path from package: {name}");
            continue;
        }
        if (lower == "vdl-fsr-portable.txt" || lower == "vodka-portable.txt") && !is_dir {
            // Only keep the portable marker when the launcher folder is already portable,
            // so an AppData-configured installation never switches its config folder.
            if !portable_directory(&launcher_dir) {
                continue;
            }
            let dest = launcher_dir.join(&name);
            let had_old = dest.exists();
            items.push(PlanItem { src, dest, backup: backup_root.join(&name), had_old, dir: false });
            continue;
        }
        if lower == "shader-replace" && is_dir {
            let had_old = shader_dest.exists();
            items.push(PlanItem {
                src,
                dest: shader_dest.clone(),
                backup: backup_root.join("shader-replace"),
                had_old,
                dir: true,
            });
            continue;
        }
        if lower == "pipelines-list" && is_dir {
            let dest = root.join("pipelines-list");
            let had_old = dest.exists();
            items.push(PlanItem { src, dest, backup: backup_root.join("pipelines-list"), had_old, dir: true });
            continue;
        }
        if is_dir {
            let mut files = Vec::new();
            collect_files(&src, &src, &mut files)?;
            for (file_src, relative) in files {
                let dest = root.join(&relative);
                let had_old = dest.exists();
                items.push(PlanItem {
                    src: file_src,
                    dest,
                    backup: backup_root.join(&relative),
                    had_old,
                    dir: false,
                });
            }
            continue;
        }
        let dest = root.join(&name);
        let had_old = dest.exists();
        items.push(PlanItem { src, dest, backup: backup_root.join(&name), had_old, dir: false });
    }
    Ok((items, launcher_item))
}

fn rollback(root: &Path, journal: &Journal) -> Result<()> {
    let _ = root;
    for entry in journal.entries.iter().rev() {
        let dest = Path::new(&entry.dest);
        let backup = Path::new(&entry.backup);
        if backup.exists() {
            if let Err(error) = remove_path(dest) {
                eprintln!("[updater] rollback could not clear {}: {error}", dest.display());
            }
            if let Err(error) = move_path(backup, dest) {
                eprintln!("[updater] rollback could not restore {}: {error}", dest.display());
            }
        } else if !entry.had_old
            && let Err(error) = remove_path(dest)
        {
            eprintln!("[updater] rollback could not remove {}: {error}", dest.display());
        }
    }
    let launcher = Path::new(&journal.launcher);
    let old = Path::new(&journal.launcher_old);
    if journal.launcher_swapped {
        if let Err(error) = remove_path(launcher) {
            eprintln!("[updater] rollback could not clear the launcher: {error}");
        }
        if old.exists()
            && let Err(error) = move_path(old, launcher)
        {
            eprintln!("[updater] rollback could not restore the launcher: {error}");
        }
    }
    if let Some(new_path) = &journal.launcher_new {
        let _ = fs::remove_file(new_path);
    }
    Ok(())
}

fn cleanup_work(root: &Path) {
    let work = work_dir(root);
    for name in ["backup", "staging"] {
        let dir = work.join(name);
        if dir.exists()
            && let Err(error) = fs::remove_dir_all(&dir)
        {
            eprintln!("[updater] could not remove {}: {error}", dir.display());
        }
    }
    for name in ["package.zip", "package.zip.part", "journal.json", "pending.json"] {
        let _ = fs::remove_file(work.join(name));
    }
    let _ = fs::remove_dir(&work);
}

fn schedule_exit(app: AppHandle) {
    thread::spawn(move || {
        thread::sleep(RESTART_DELAY);
        app.exit(0);
    });
}

fn download(app: &AppHandle, state: &Launcher, version: &str, url: &str, name: &str, size: u64, sha256: &str) -> Result<()> {
    ensure!(
        url.starts_with("https://github.com/") && url.contains("/releases/download/"),
        "The update download address is not a GitHub release asset."
    );
    let expected = sha256.trim().to_ascii_lowercase();
    ensure!(
        expected.len() == 64 && expected.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "The update checksum is missing."
    );
    let config = read_config(state)?;
    let root = install_root(&config)?;
    let work = work_dir(&root);
    fs::create_dir_all(&work)?;
    let part = work.join("package.zip.part");
    let final_path = work.join("package.zip");
    if final_path.is_file() && hash_file(&final_path, MAX_ZIP_BYTES).is_ok_and(|hash| hash == expected) {
        emit_progress(app, "verify", "The update is already downloaded.", size, Some(size));
        return Ok(());
    }
    let _ = fs::remove_file(&final_path);
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        bail!("An update download is already running.");
    }
    let _guard = DownloadGuard;
    CANCEL.store(false, Ordering::SeqCst);
    let client = crate::update::configure_proxy(
        reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(900))
            .user_agent(format!("VDL-FSR-Launcher/{}", env!("CARGO_PKG_VERSION"))),
    )
    .build()
    .context("Could not build the update download client.")?;
    let mut resume = fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
    if size > 0 && resume >= size {
        let _ = fs::remove_file(&part);
        resume = 0;
    }
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let mut request = client.get(url);
        if resume > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={resume}-"));
        }
        let mut response = match request.send().and_then(reqwest::blocking::Response::error_for_status) {
            Ok(response) => response,
            Err(error) => {
                if attempt < 3 {
                    thread::sleep(Duration::from_millis(800 * u64::from(attempt)));
                    continue;
                }
                bail!("Could not download the update: {}", transfer_problem(&error));
            }
        };
        let appending = resume > 0 && response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        if resume > 0 && !appending {
            resume = 0;
        }
        let mut file = if appending {
            fs::OpenOptions::new().append(true).open(&part)?
        } else {
            File::create(&part)?
        };
        let mut done = resume;
        let total = if size > 0 { Some(size) } else { response.content_length().map(|len| len + done) };
        let mut buffer = vec![0u8; 128 * 1024];
        let mut last = Instant::now();
        emit_progress(app, "download", "Downloading the update…", done, total);
        let mut failed: Option<String> = None;
        loop {
            if CANCEL.load(Ordering::SeqCst) {
                let _ = fs::remove_file(&part);
                bail!("The update download was canceled.");
            }
            let read = match response.read(&mut buffer) {
                Ok(read) => read,
                Err(error) => {
                    failed = Some(transfer_problem(&error));
                    break;
                }
            };
            if read == 0 {
                break;
            }
            done = done.saturating_add(read as u64);
            if done > MAX_ZIP_BYTES {
                let _ = fs::remove_file(&part);
                bail!("The update package exceeds the download size limit.");
            }
            if let Err(error) = file.write_all(&buffer[..read]) {
                let _ = fs::remove_file(&part);
                return Err(error.into());
            }
            if last.elapsed() >= Duration::from_millis(120) {
                emit_progress(app, "download", "Downloading the update…", done, total);
                last = Instant::now();
            }
        }
        drop(file);
        if let Some(error) = failed {
            if attempt < 3 {
                resume = fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
                thread::sleep(Duration::from_millis(800 * u64::from(attempt)));
                continue;
            }
            bail!("Could not download the update: {error}");
        }
        if size > 0 && done < size {
            resume = fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
            if attempt < 3 && resume < size {
                thread::sleep(Duration::from_millis(800 * u64::from(attempt)));
                continue;
            }
            let _ = fs::remove_file(&part);
            bail!("The update download stopped before it finished.");
        }
        break;
    }
    emit_progress(app, "verify", "Verifying the update…", 0, None);
    if size > 0 {
        let actual_size = fs::metadata(&part)?.len();
        if actual_size != size {
            let _ = fs::remove_file(&part);
            bail!("The downloaded update size does not match the release.");
        }
    }
    let actual = hash_file(&part, MAX_ZIP_BYTES)?;
    if actual != expected {
        let _ = fs::remove_file(&part);
        bail!("The downloaded update failed verification (SHA-256 mismatch).");
    }
    emit_progress(app, "verify", "Checking the update package…", 0, None);
    let entries = inspect_zip(&part)?;
    eprintln!("[updater] downloaded {name} ({version}): {} file(s), sha256 verified", entries.len());
    let _ = fs::remove_file(&final_path);
    fs::rename(&part, &final_path)?;
    emit_progress(app, "download", "The update is ready to install.", size, Some(size));
    Ok(())
}

fn apply(app: AppHandle, state: &Launcher, version: &str, clear_cache: &[String], prepare_shaders: bool) -> Result<()> {
    let (_operation, _settings) =
        begin_operation(state, "Another installation or update is already in progress").map_err(anyhow::Error::msg)?;
    ensure!(!state.runner.busy(), "Close the game before updating.");
    let config = read_config(state)?;
    let root = install_root(&config)?;
    if let Err(error) = crate::save_import::before_update(&state.base, version) {
        eprintln!("[updater] could not back up saves before the update: {error:#}");
    }
    let launcher_exe = std::env::current_exe().context("Could not locate the launcher executable.")?;
    let work = work_dir(&root);
    let zip_path = work.join("package.zip");
    ensure!(zip_path.is_file(), "Download the update first.");
    let journal_path = work.join("journal.json");
    if let Some(journal) = read_json::<Journal>(&journal_path) {
        eprintln!("[updater] recovering an unfinished update before applying a new one");
        let _ = rollback(&root, &journal);
        cleanup_work(&root);
        fs::create_dir_all(&work)?;
    }
    let _install = crate::instance::lock_install_pair(&root, &launcher_exe)?;
    let staging = work.join("staging");
    let _ = fs::remove_dir_all(&staging);
    emit_progress(&app, "extract", "Extracting the update…", 0, None);
    let files = stage_zip(&zip_path, &staging)?;
    eprintln!("[updater] staged {} file(s) for {version}", files.len());
    let (items, launcher_item) = plan_items(&staging, &root, &launcher_exe, &config, &work)?;
    let mut journal = Journal {
        version: version.to_string(),
        phase: "applying".into(),
        root: root.display().to_string(),
        launcher: launcher_exe.display().to_string(),
        launcher_old: launcher_old_path(&launcher_exe).display().to_string(),
        launcher_swapped: false,
        launcher_new: None,
        entries: items
            .iter()
            .map(|item| JournalEntry {
                dest: item.dest.display().to_string(),
                backup: item.backup.display().to_string(),
                had_old: item.had_old,
                dir: item.dir,
            })
            .collect(),
    };
    write_json(&journal_path, &journal)?;

    let outcome: Result<()> = (|| {
        let total = items.len() as u64;
        for (index, item) in items.iter().enumerate() {
            emit_progress(&app, "replace", "Installing update files…", index as u64, Some(total.max(1)));
            if item.had_old {
                move_path(&item.dest, &item.backup)
                    .with_context(|| format!("Backing up {}", item.dest.display()))?;
            }
            move_path(&item.src, &item.dest).with_context(|| format!("Installing {}", item.dest.display()))?;
        }
        if let Some(item) = &launcher_item {
            emit_progress(&app, "replace", "Installing the launcher…", total, Some(total.max(1)));
            match fs::rename(&item.dest, &item.backup) {
                Ok(()) => {
                    journal.launcher_swapped = true;
                    write_json(&journal_path, &journal)?;
                    move_path(&item.src, &item.dest).context("Installing the launcher")?;
                }
                Err(error) => {
                    eprintln!("[updater] cannot move the running launcher aside ({error}); scheduling it for the next start");
                    let new_path = launcher_new_path(&item.dest);
                    let _ = fs::remove_file(&new_path);
                    move_path(&item.src, &new_path).context("Staging the launcher for the next start")?;
                    journal.launcher_new = Some(new_path.display().to_string());
                    write_json(&journal_path, &journal)?;
                }
            }
        }
        emit_progress(&app, "cache", "Clearing the shader caches…", 0, None);
        let cache = cache_dir(&config, &root);
        for name in clear_cache {
            let lower = name.to_ascii_lowercase();
            if !matches!(lower.as_str(), "shaders" | "pipelines") {
                continue;
            }
            let dir = cache.join(&lower);
            if dir.exists()
                && let Err(error) = fs::remove_dir_all(&dir)
            {
                eprintln!("[updater] could not clear {}: {error}", dir.display());
            }
        }
        let pending = PendingUpdate {
            version: version.to_string(),
            prepare_shaders,
            launcher_new: journal.launcher_new.clone(),
        };
        write_json(&work.join("pending.json"), &pending)?;
        journal.phase = "installed".into();
        write_json(&journal_path, &journal)?;
        Ok(())
    })();

    if let Err(error) = outcome {
        eprintln!("[updater] update failed, rolling back: {error:#}");
        let _ = rollback(&root, &journal);
        cleanup_work(&root);
        return Err(error);
    }
    emit_progress(&app, "restart", "Restarting the launcher…", 1, Some(1));
    crate::instance::restart(&app, &launcher_exe).context("Restarting the launcher")?;
    schedule_exit(app);
    Ok(())
}

fn pending(app: &AppHandle, state: &Launcher, current: &str) -> Result<Option<PendingUpdate>> {
    let config = read_config(state)?;
    let root = install_root(&config)?;
    let work = work_dir(&root);
    let journal_path = work.join("journal.json");
    let pending_path = work.join("pending.json");
    let launcher_exe = std::env::current_exe().context("Could not locate the launcher executable.")?;
    let Some(mut journal) = read_json::<Journal>(&journal_path) else {
        if pending_path.exists() {
            let _ = fs::remove_file(&pending_path);
        }
        return Ok(None);
    };
    if journal.phase != "installed" {
        eprintln!("[updater] recovering an interrupted update (phase={})", journal.phase);
        let _ = rollback(&root, &journal);
        cleanup_work(&root);
        return Ok(None);
    }
    let Some(mut pending) = read_json::<PendingUpdate>(&pending_path) else {
        let _ = rollback(&root, &journal);
        cleanup_work(&root);
        return Ok(None);
    };
    // The launcher this process runs is replaced first: the one `apply` could
    // not move into place while it ran waits at `launcher_new`, and the
    // version check below compares the running launcher's version — the old
    // one until this swap. (Checked after it, a deferred replacement could
    // never finish: the old launcher fails the check and the update rolls
    // back.)
    if let Some(new_path) = pending.launcher_new.clone() {
        let new_exe = PathBuf::from(&new_path);
        if new_exe.is_file() {
            eprintln!("[updater] completing the deferred launcher replacement");
            let old = PathBuf::from(&journal.launcher_old);
            let _ = fs::remove_file(&old);
            let moved = fs::rename(&launcher_exe, &old).and_then(|_| fs::rename(&new_exe, &launcher_exe));
            match moved {
                Ok(()) => {
                    journal.launcher_swapped = true;
                    journal.launcher_new = None;
                    let _ = write_json(&journal_path, &journal);
                    pending.launcher_new = None;
                    let _ = write_json(&pending_path, &pending);
                    let _ = crate::instance::restart(app, &launcher_exe);
                    schedule_exit(app.clone());
                    return Ok(None);
                }
                Err(error) => {
                    // Nothing of this update can be kept with the launcher
                    // that is not the release's: put it back if it moved, and
                    // roll the files back as an interrupted install is.
                    eprintln!("[updater] deferred launcher replacement failed ({error}); rolling the update back");
                    if old.is_file() && !launcher_exe.is_file() {
                        let _ = fs::rename(&old, &launcher_exe);
                    }
                    let _ = rollback(&root, &journal);
                    cleanup_work(&root);
                    return Ok(None);
                }
            }
        } else {
            pending.launcher_new = None;
            let _ = write_json(&pending_path, &pending);
        }
    }
    if normalized_version(&pending.version) != normalized_version(current) {
        eprintln!("[updater] running version {current} does not match the pending update {}; rolling back", pending.version);
        let _ = rollback(&root, &journal);
        cleanup_work(&root);
        let launcher = PathBuf::from(&journal.launcher);
        if launcher.is_file() {
            let _ = crate::instance::restart(app, &launcher);
            schedule_exit(app.clone());
        }
        return Ok(None);
    }
    Ok(Some(pending))
}

fn finish(state: &Launcher) -> Result<()> {
    let config = read_config(state)?;
    let root = install_root(&config)?;
    let work = work_dir(&root);
    let journal_path = work.join("journal.json");
    if let Some(mut journal) = read_json::<Journal>(&journal_path) {
        journal.phase = "committed".into();
        let _ = write_json(&journal_path, &journal);
        let _ = fs::remove_file(PathBuf::from(&journal.launcher_old));
        if let Some(new_path) = &journal.launcher_new {
            let _ = fs::remove_file(new_path);
        }
    }
    cleanup_work(&root);
    eprintln!("[updater] update committed and cleaned up");
    Ok(())
}

#[tauri::command]
pub async fn download_update(
    app: AppHandle,
    state: State<'_, Launcher>,
    version: String,
    url: String,
    name: String,
    size: u64,
    sha256: String,
) -> Reply<()> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || download(&app, &state, &version, &url, &name, size, &sha256))
        .await
        .map_err(|error| error.to_string())
        .and_then(reply)
}

#[tauri::command]
pub fn cancel_update_download() -> Reply<()> {
    CANCEL.store(true, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub async fn apply_update(
    app: AppHandle,
    state: State<'_, Launcher>,
    version: String,
    clear_cache: Vec<String>,
    prepare_shaders: bool,
) -> Reply<()> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || apply(app, &state, &version, &clear_cache, prepare_shaders))
        .await
        .map_err(|error| error.to_string())
        .and_then(reply)
}

#[tauri::command]
pub async fn pending_update(app: AppHandle, state: State<'_, Launcher>, current: String) -> Reply<Option<PendingUpdate>> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || pending(&app, &state, &current))
        .await
        .map_err(|error| error.to_string())
        .and_then(reply)
}

#[tauri::command]
pub async fn finish_update(state: State<'_, Launcher>) -> Reply<()> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || finish(&state))
        .await
        .map_err(|error| error.to_string())
        .and_then(reply)
}
