use crate::{Reply, async_runtime, reply};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{sync::LazyLock, time::Duration};

const REPO: &str = "HJY-hajiyang/VDL-FSR";
const NOTES_LIMIT: usize = 4000;

static VERSION_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^v?(\d+)\.(\d+)\.(\d+)(?:[-._ ]?p(\d+))?").expect("valid version regex")
});
static ASSET_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^VDL-FSR-(.+)-win64\.zip$").expect("valid asset regex")
});

/// The release package the launcher can download and install itself.
#[derive(Clone, Debug, Serialize)]
pub struct UpdateDownload {
    name: String,
    url: String,
    size: u64,
    sha256: String,
    clear_cache: Vec<String>,
    prepare_shaders: bool,
}

#[derive(Debug, Serialize)]
pub struct UpdateInfo {
    has_update: bool,
    current: String,
    latest: String,
    tag: String,
    url: String,
    published_at: String,
    prerelease: bool,
    notes: String,
    download: Option<UpdateDownload>,
}

/// Optional `update-manifest.json` asset shipped with a release. Every field is
/// optional so a partial manifest still works; the launcher falls back to
/// built-in defaults for anything missing.
#[derive(Debug, Default, Deserialize)]
struct Manifest {
    #[serde(default)]
    version: String,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    clear_cache: Option<Vec<String>>,
    #[serde(default)]
    prepare_shaders: Option<bool>,
    #[serde(default)]
    min_from_version: Option<String>,
}

/// 排序键：主版本、次版本、修订、阶段（正式版 1 / 测试版 0）、p 号。
fn version_key(raw: &str) -> Option<(u64, u64, u64, u8, u64)> {
    let captures = VERSION_RE.captures(raw.trim())?;
    let major = captures.get(1)?.as_str().parse().ok()?;
    let minor = captures.get(2)?.as_str().parse().ok()?;
    let patch = captures.get(3)?.as_str().parse().ok()?;
    match captures.get(4) {
        Some(p) => Some((major, minor, patch, 0, p.as_str().parse().ok()?)),
        None => Some((major, minor, patch, 1, 0)),
    }
}

fn is_prerelease(raw: &str) -> bool {
    VERSION_RE
        .captures(raw.trim())
        .is_some_and(|captures| captures.get(4).is_some())
}

fn fetch_text(client: &reqwest::blocking::Client, url: &str, limit: usize) -> Option<String> {
    let mut response = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .ok()?
        .error_for_status()
        .ok()?;
    let mut body = String::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = std::io::Read::read(&mut response, &mut buffer).ok()?;
        if read == 0 {
            break;
        }
        if body.len() + read > limit {
            return None;
        }
        body.push_str(std::str::from_utf8(&buffer[..read]).ok()?);
    }
    Some(body)
}

/// `<sha256>  <name>` lines (also tolerates `*name` and mixed case).
fn sha_from_sums(text: &str, name: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(file) = parts.next() else { continue };
        let file = file.strip_prefix('*').unwrap_or(file);
        if hash.len() == 64
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            && file.eq_ignore_ascii_case(name)
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn build_download(
    client: &reqwest::blocking::Client,
    release: &serde_json::Value,
    latest: &str,
    current: &str,
) -> Option<UpdateDownload> {
    let latest_key = version_key(latest)?;
    let assets = release.get("assets")?.as_array()?;
    let mut package: Option<(&serde_json::Value, String)> = None;
    let mut manifest_asset: Option<&serde_json::Value> = None;
    let mut sums_asset: Option<&serde_json::Value> = None;
    for asset in assets {
        let name = asset.get("name").and_then(|value| value.as_str()).unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        if lower == "update-manifest.json" {
            manifest_asset = Some(asset);
            continue;
        }
        if lower == "sha256sums.txt" {
            sums_asset = Some(asset);
            continue;
        }
        if let Some(captures) = ASSET_RE.captures(name)
            && let Some(inner) = captures.get(1)
            && version_key(inner.as_str()) == Some(latest_key)
        {
            package = Some((asset, name.to_string()));
        }
    }
    let (asset, name) = package?;
    let url = asset.get("browser_download_url").and_then(|value| value.as_str())?.to_string();
    let size = asset.get("size").and_then(|value| value.as_u64()).unwrap_or(0);
    let digest = asset
        .get("digest")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .strip_prefix("sha256:")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();

    let manifest = manifest_asset
        .and_then(|asset| asset.get("browser_download_url").and_then(|value| value.as_str()))
        .and_then(|url| fetch_text(client, url, 64 * 1024))
        .and_then(|text| serde_json::from_str::<Manifest>(&text).ok())
        .filter(|manifest| {
            manifest.version.trim().is_empty() || version_key(&manifest.version) == Some(latest_key)
        });
    let sums = sums_asset
        .and_then(|asset| asset.get("browser_download_url").and_then(|value| value.as_str()))
        .and_then(|url| fetch_text(client, url, 64 * 1024));

    let manifest_sha = manifest
        .as_ref()
        .map(|manifest| manifest.sha256.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let sha256 = if !manifest_sha.is_empty() {
        manifest_sha
    } else if !digest.is_empty() {
        digest
    } else {
        sums.as_deref().and_then(|text| sha_from_sums(text, &name)).unwrap_or_default()
    };
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    if let Some(min) = manifest.as_ref().and_then(|manifest| manifest.min_from_version.as_deref())
        && let (Some(min_key), Some(current_key)) = (version_key(min), version_key(current))
        && current_key < min_key
    {
        // Too old to update in place; the release page is the way.
        return None;
    }
    let clear_cache: Vec<String> = match manifest.as_ref().and_then(|manifest| manifest.clear_cache.clone()) {
        Some(names) => names
            .into_iter()
            .map(|name| name.trim().to_ascii_lowercase())
            .filter(|name| matches!(name.as_str(), "shaders" | "pipelines"))
            .collect(),
        None => vec!["shaders".to_string(), "pipelines".to_string()],
    };
    let prepare_shaders = manifest.as_ref().and_then(|manifest| manifest.prepare_shaders).unwrap_or(true);
    Some(UpdateDownload { name, url, size, sha256, clear_cache, prepare_shaders })
}

/// reqwest only reads proxy environment variables; Windows tools (Clash and
/// friends) usually configure the system proxy in the registry instead.
pub(crate) fn configure_proxy(builder: reqwest::blocking::ClientBuilder) -> reqwest::blocking::ClientBuilder {
    let env_set = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .any(|name| std::env::var_os(name).is_some());
    if env_set {
        return builder;
    }
    #[cfg(windows)]
    if let Some(url) = windows_system_proxy()
        && let Ok(proxy) = reqwest::Proxy::all(&url)
    {
        return builder.proxy(proxy);
    }
    builder
}

#[cfg(windows)]
fn windows_system_proxy() -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::PCWSTR;
    let wide = |text: &str| text.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let enable_name = wide("ProxyEnable");
    let mut enable: u32 = 0;
    let mut enable_size = std::mem::size_of::<u32>() as u32;
    // SAFETY: reading a DWORD value from the current user's Internet Settings.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(enable_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut enable as *mut u32).cast()),
            Some(&mut enable_size),
        )
    };
    if status.0 != 0 || enable == 0 {
        return None;
    }
    let server_name = wide("ProxyServer");
    let mut buffer = vec![0u16; 1024];
    let mut bytes = (buffer.len() * std::mem::size_of::<u16>()) as u32;
    // SAFETY: reading a string value from the current user's Internet Settings.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(server_name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status.0 != 0 || bytes < 2 {
        return None;
    }
    let length = (bytes as usize / 2).saturating_sub(1).min(buffer.len());
    let server = String::from_utf16_lossy(&buffer[..length]).trim().to_string();
    if server.is_empty() {
        return None;
    }
    // "host:port" or "http=host:port;https=host:port".
    let chosen = if server.contains('=') {
        let mut http = None;
        let mut https = None;
        for part in server.split(';') {
            if let Some((key, value)) = part.split_once('=') {
                match key.trim().to_ascii_lowercase().as_str() {
                    "https" => https = Some(value.trim().to_string()),
                    "http" => http = Some(value.trim().to_string()),
                    _ => {}
                }
            }
        }
        https.or(http)?
    } else {
        server
    };
    if chosen.is_empty() {
        return None;
    }
    Some(if chosen.contains("://") { chosen } else { format!("http://{chosen}") })
}

/// One release of the repository's Atom feed: the tag, when it was published,
/// and its notes in plain text.
struct FeedRelease {
    tag: String,
    published: String,
    notes: String,
}

/// The link of a feed entry's release tag (`/releases/tag/<tag>`).
static FEED_TAG: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"href="https://github\.com/[^"]+/releases/tag/([^"]+)""#).expect("valid feed tag regex")
});
static FEED_UPDATED: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?s)<updated>([^<]+)</updated>").expect("valid feed updated regex"));
static FEED_CONTENT: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?s)<content[^>]*>(.*?)</content>").expect("valid feed content regex"));
static FEED_TAGS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"<[^>]*>").expect("valid tag stripper"));

/// The releases of `text`, an Atom feed (`releases.atom`), newest first.
fn feed_releases(text: &str) -> Vec<FeedRelease> {
    let mut releases = Vec::new();
    for entry in text.split("<entry>").skip(1) {
        let Some(tag) = FEED_TAG.captures(entry).and_then(|captures| captures.get(1).map(|tag| tag.as_str().to_string())) else {
            continue;
        };
        let published = FEED_UPDATED.captures(entry).map(|captures| captures[1].trim().to_string()).unwrap_or_default();
        let notes = FEED_CONTENT.captures(entry).map(|captures| feed_plain(&captures[1])).unwrap_or_default();
        releases.push(FeedRelease { tag, published, notes });
    }
    releases
}

/// A feed entry's notes as plain text: its HTML tags gone, the few entities
/// GitHub's markdown leaves decoded, and blank lines collapsed.
fn feed_plain(html: &str) -> String {
    let text = FEED_TAGS.replace_all(html, " ");
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let mut out = String::with_capacity(text.len().min(NOTES_LIMIT));
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            blank += 1;
            if blank > 1 || out.is_empty() {
                continue;
            }
        } else {
            blank = 0;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
        if out.len() >= NOTES_LIMIT {
            break;
        }
    }
    out.chars().take(NOTES_LIMIT).collect()
}

/// The update a release's own files give, without `api.github.com`: the
/// package its tag names, and the `update-manifest.json` uploaded beside it
/// for the hash and the cache steps.
fn feed_download(client: &reqwest::blocking::Client, tag: &str, current: &str) -> Option<UpdateDownload> {
    let version = tag.trim_start_matches(['v', 'V']);
    if version.is_empty() {
        return None;
    }
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");
    let name = format!("VDL-FSR-{version}-win64.zip");
    let url = format!("{base}/{name}");
    let manifest = fetch_text(client, &format!("{base}/update-manifest.json"), 64 * 1024)
        .and_then(|text| serde_json::from_str::<Manifest>(&text).ok())
        .filter(|manifest| {
            manifest.version.trim().is_empty() || version_key(&manifest.version) == version_key(tag)
        })?;
    let sha256 = manifest.sha256.trim().to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    if let Some(min) = manifest.min_from_version.as_deref()
        && let (Some(min_key), Some(current_key)) = (version_key(min), version_key(current))
        && current_key < min_key
    {
        return None;
    }
    let clear_cache: Vec<String> = match manifest.clear_cache {
        Some(names) => names
            .into_iter()
            .map(|name| name.trim().to_ascii_lowercase())
            .filter(|name| matches!(name.as_str(), "shaders" | "pipelines"))
            .collect(),
        None => vec!["shaders".to_string(), "pipelines".to_string()],
    };
    Some(UpdateDownload {
        name,
        url,
        // The feed gives no sizes: the download reads the length it serves.
        size: 0,
        sha256,
        clear_cache,
        prepare_shaders: manifest.prepare_shaders.unwrap_or(true),
    })
}

/// The update check against the repository's releases feed.
fn fetch_feed(client: &reqwest::blocking::Client, current: &str) -> Result<UpdateInfo> {
    let text = fetch_text(client, &format!("https://github.com/{REPO}/releases.atom"), 1 << 20)
        .context("could not read the releases feed")?;
    let releases = feed_releases(&text);
    let Some((release, latest_key)) = releases
        .iter()
        .filter_map(|release| version_key(&release.tag).map(|key| (release, key)))
        .max_by_key(|(_, key)| *key)
    else {
        bail!("the releases feed names no version");
    };
    let latest = release.tag.trim_start_matches(['v', 'V']).to_string();
    let has_update = version_key(current).is_none_or(|current_key| latest_key > current_key);
    Ok(UpdateInfo {
        has_update,
        current: current.to_string(),
        latest,
        tag: release.tag.clone(),
        url: format!("https://github.com/{REPO}/releases/tag/{}", release.tag),
        published_at: release.published.clone(),
        prerelease: is_prerelease(&release.tag),
        notes: release.notes.clone(),
        download: if has_update { feed_download(client, &release.tag, current) } else { None },
    })
}

fn fetch(current: &str) -> Result<UpdateInfo> {
    let client = configure_proxy(
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(12))
            .user_agent(format!("VDL-FSR-Launcher/{current}")),
    )
    .build()
    .context("could not build the update client")?;
    // The releases feed first: `api.github.com` allows 60 checks an hour for
    // every user of an IP, and a run of them left a whole address at HTTP 403
    // (the launcher said "Check failed" for hours). The API answers only where
    // the feed does not.
    match fetch_feed(&client, current) {
        Ok(info) => Ok(info),
        Err(error) => {
            eprintln!("[update] the releases feed failed ({error:#}); asking the API instead");
            fetch_api(&client, current)
        }
    }
}

fn fetch_api(client: &reqwest::blocking::Client, current: &str) -> Result<UpdateInfo> {
    let response = client
        .get(format!("https://api.github.com/repos/{REPO}/releases?per_page=20"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .context("could not reach GitHub")?;
    let status = response.status();
    if !status.is_success() {
        if status.as_u16() == 403 || status.as_u16() == 429 {
            bail!("GitHub is limiting update checks (HTTP {status}); try again in a few minutes");
        }
        bail!("GitHub returned HTTP {status}");
    }
    let body = response.text().context("could not read the GitHub response")?;
    let json: serde_json::Value = serde_json::from_str(&body).context("unexpected GitHub response")?;
    let releases = json.as_array().context("unexpected GitHub response")?;
    // Highest published version, prereleases included: the launcher shows the
    // channel and lets the player decide.
    let mut best: Option<((u64, u64, u64, u8, u64), &serde_json::Value)> = None;
    for release in releases {
        if release.get("draft").and_then(|value| value.as_bool()).unwrap_or(false) {
            continue;
        }
        let tag = release.get("tag_name").and_then(|value| value.as_str()).unwrap_or_default();
        let Some(key) = version_key(tag) else { continue };
        if best.as_ref().is_none_or(|(best_key, _)| key > *best_key) {
            best = Some((key, release));
        }
    }
    let Some((_, release)) = best else {
        return Ok(UpdateInfo {
            has_update: false,
            current: current.to_string(),
            latest: current.to_string(),
            tag: String::new(),
            url: String::new(),
            published_at: String::new(),
            prerelease: false,
            notes: String::new(),
            download: None,
        });
    };
    let text = |key: &str| {
        release
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let tag = text("tag_name");
    let url = text("html_url");
    let published_at = text("published_at");
    let latest = tag.trim_start_matches(['v', 'V']).to_string();
    if latest.is_empty() || url.is_empty() {
        bail!("the latest release has no tag");
    }
    let has_update = match (version_key(&latest), version_key(current)) {
        (Some(latest_key), Some(current_key)) => latest_key > current_key,
        _ => latest != *current,
    };
    let prerelease = is_prerelease(&tag)
        || release.get("prerelease").and_then(|value| value.as_bool()).unwrap_or(false);
    let notes: String = text("body").chars().take(NOTES_LIMIT).collect();
    let download = if has_update { build_download(&client, release, &latest, current) } else { None };
    Ok(UpdateInfo {
        has_update,
        current: current.to_string(),
        latest,
        tag,
        url,
        published_at,
        prerelease,
        notes,
        download,
    })
}

#[tauri::command]
pub async fn check_update(current: String) -> Reply<UpdateInfo> {
    async_runtime::spawn_blocking(move || fetch(&current))
        .await
        .map_err(|error| error.to_string())
        .and_then(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_order_keeps_prereleases_before_their_release() {
        assert!(version_key("0.6.3-p1") < version_key("0.6.3"));
        assert!(version_key("0.6.3-p1") < version_key("0.6.3p2"));
        assert!(version_key("v0.6.3-p2") == version_key("0.6.3p2"));
        assert!(version_key("0.6.3p2") < version_key("0.6.4"));
    }

    #[test]
    fn sums_parser_tolerates_case_and_star() {
        let digest = "AB".repeat(32);
        let sums = format!("{digest}  vdl-fsr-0.6.3p2-win64.zip\r\n");
        let hash = sha_from_sums(&sums, "VDL-FSR-0.6.3p2-win64.zip").unwrap();
        assert_eq!(hash, "ab".repeat(32));
        let starred = format!("{digest} *VDL-FSR-0.6.3p2-win64.zip\n");
        assert_eq!(sha_from_sums(&starred, "VDL-FSR-0.6.3p2-win64.zip").unwrap(), "ab".repeat(32));
        assert!(sha_from_sums("deadbeef  other.zip", "VDL-FSR-0.6.3p2-win64.zip").is_none());
    }
}
