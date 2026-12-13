//! App version and GitHub Release update checks.

use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub const GITHUB_OWNER: &str = "qingyou0420";
pub const GITHUB_REPO: &str = "MangaShelf";
const GITHUB_API: &str = "https://api.github.com/repos/qingyou0420/MangaShelf/releases/latest";
const USER_AGENT: &str = concat!("MangaShelf/", env!("CARGO_PKG_VERSION"));
const MAX_INSTALLER_DOWNLOAD_BYTES: u64 = 300 * 1024 * 1024;
const MAX_LOCAL_SHA256SUMS_BYTES: u64 = 2 * 1024 * 1024;
const BLOCKED_OPEN_PATH_EXTENSIONS: &[&str] = &[
    "exe", "msi", "bat", "cmd", "ps1", "vbs", "js", "lnk", "scr", "com", "pif", "hta", "jse",
    "vbe", "wsf", "wsh", "msc", "reg", "msp", "cpl",
];

/// Current app version from Cargo package metadata (kept in sync with tauri.conf.json).
pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalInstallerPackage {
    pub path: String,
    pub file_name: String,
    pub version: String,
    pub is_newer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalUpdateCheckResult {
    pub current_version: String,
    pub has_update: bool,
    pub latest: Option<LocalInstallerPackage>,
    pub packages: Vec<LocalInstallerPackage>,
    pub searched_dirs: Vec<String>,
}

/// Returns true when the file name looks like a MangaShelf / Manga Library installer.
pub fn is_manga_library_installer(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    if !lower.ends_with(".exe") {
        return false;
    }
    if !(lower.contains("setup") || lower.contains("installer")) {
        return false;
    }
    lower.contains("mangashelf")
        || lower.contains("manga-shelf")
        || lower.contains("manga shelf")
        || lower.contains("manga library")
        || lower.contains("manga-library")
        || lower.contains("mangalibrary")
}

fn is_official_repo_release_url(url: &str) -> bool {
    let trimmed = url.trim();
    let repo_prefix = format!(
        "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/"
    );
    let Some(rest) = trimmed.strip_prefix(&repo_prefix) else {
        return false;
    };
    let path_only = rest.split(['?', '#']).next().unwrap_or("");
    let mut segments = path_only.split('/');
    let Some(tag) = segments.next() else {
        return false;
    };
    let Some(file) = segments.next() else {
        return false;
    };
    segments.next().is_none()
        && !tag.is_empty()
        && !file.is_empty()
        && tag != "."
        && tag != ".."
        && file != "."
        && file != ".."
}

fn is_github_release_cdn_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.starts_with("https://objects.githubusercontent.com/")
        || trimmed.starts_with("https://release-assets.githubusercontent.com/")
}

fn is_recorded_release_asset_url(url: &str) -> bool {
    KNOWN_RELEASE_ASSETS
        .get()
        .and_then(|slot| slot.lock().ok())
        .is_some_and(|guard| guard.contains_key(url.trim()))
}

/// Returns true when the download URL points to a trusted HTTPS GitHub Release asset for MangaShelf:
/// either directly under the official repository `/releases/download/<tag>/<file>` prefix,
/// or a GitHub CDN asset URL recorded from the official Release API response.
pub fn is_trusted_update_url(url: &str) -> bool {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") {
        return false;
    }
    is_official_repo_release_url(trimmed)
        || (is_github_release_cdn_url(trimmed) && is_recorded_release_asset_url(trimmed))
}

/// Extract a `major.minor.patch` (optional 4th) token from an installer file name.
/// Prefers underscore-delimited segments (e.g. `Manga Library_1.1.0_x64-setup.exe`).
pub fn extract_version_from_filename(file_name: &str) -> Option<String> {
    let stem = file_name
        .strip_suffix(".exe")
        .or_else(|| file_name.strip_suffix(".EXE"))
        .unwrap_or(file_name);

    for part in stem.split('_') {
        let token = part.trim();
        if is_version_token(token) {
            return Some(token.to_string());
        }
    }

    find_semver_substring(stem)
}

fn is_version_token(token: &str) -> bool {
    let parts: Vec<&str> = token.split('.').collect();
    (2..=4).contains(&parts.len())
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

fn find_semver_substring(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut dots = 0;
            let mut j = i;
            while j < bytes.len() {
                let c = bytes[j];
                if c.is_ascii_digit() {
                    j += 1;
                } else if c == b'.' {
                    if j + 1 >= bytes.len() || !bytes[j + 1].is_ascii_digit() {
                        break;
                    }
                    dots += 1;
                    j += 1;
                } else {
                    break;
                }
            }
            if (2..=3).contains(&dots) {
                let candidate = &s[start..j];
                if is_version_token(candidate) {
                    return Some(candidate.to_string());
                }
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    None
}

/// Compare dotted numeric versions. Missing trailing components are treated as 0.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let pa = version_parts(a);
    let pb = version_parts(b);
    let len = pa.len().max(pb.len());
    for i in 0..len {
        let left = pa.get(i).copied().unwrap_or(0);
        let right = pb.get(i).copied().unwrap_or(0);
        match left.cmp(&right) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

fn version_parts(version: &str) -> Vec<u32> {
    version
        .split('.')
        .filter_map(|part| part.parse::<u32>().ok())
        .collect()
}

pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Ordering::Greater
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(raw) = path.to_str() {
            if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{stripped}"));
            }
            if let Some(stripped) = raw.strip_prefix(r"\\?\") {
                return PathBuf::from(stripped);
            }
        }
    }
    path.to_path_buf()
}

/// Default directories to scan for local release/update staging folders.
/// Includes an optional user-configured directory, installed app staging folders,
/// `%LOCALAPPDATA%\MangaShelf\updates`, and the build-time workspace `release/` folder
/// (derived from `CARGO_MANIFEST_DIR` so it never hardcodes private paths and is silently
/// skipped on machines where the workspace does not exist).
pub fn default_search_dirs() -> Vec<PathBuf> {
    default_search_dirs_with_extra(None)
}

pub fn default_search_dirs_with_extra(extra_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();

    let mut push = |path: PathBuf| {
        if !path.is_dir() {
            return;
        }
        let key = path.canonicalize().unwrap_or_else(|_| path.clone());
        if seen.insert(key.clone()) {
            dirs.push(strip_verbatim_prefix(&key));
        }
    };

    if let Some(custom) = extra_dir {
        push(custom.to_path_buf());
        push(custom.join("release"));
        push(custom.join("update"));
    }

    if let Some(env_dir) = std::env::var_os("MANGASHELF_UPDATE_DIR") {
        let dir = PathBuf::from(env_dir);
        push(dir.clone());
        push(dir.join("release"));
        push(dir.join("update"));
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            push(exe_dir.join("release"));
            push(exe_dir.join("update"));
            push(exe_dir.join("updates"));
            if let Some(install_parent) = exe_dir.parent() {
                push(install_parent.join("MangaShelf-updates"));
            }
            push(exe_dir.to_path_buf());
            if cfg!(debug_assertions) {
                push_release_ancestors(&mut push, exe_dir.to_path_buf(), 4);
            }
        }
    }

    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        push(
            PathBuf::from(local_app_data)
                .join("MangaShelf")
                .join("updates"),
        );
    }

    // Include the local workspace `release/` and `target/release/bundle/nsis` folders for
    // local developer builds (both debug and `--release`), while excluding CI runner paths
    // on GitHub Actions / CI environments.
    let is_ci_build = option_env!("GITHUB_ACTIONS").is_some() || option_env!("CI").is_some();
    if cfg!(debug_assertions) || !is_ci_build {
        if let Some(manifest_dir) = option_env!("CARGO_MANIFEST_DIR") {
            let manifest_path = Path::new(manifest_dir);
            if let Some(project_root) = manifest_path.parent() {
                push(project_root.join("release"));
                push(project_root.join("update"));
            }
            push(
                manifest_path
                    .join("target")
                    .join("release")
                    .join("bundle")
                    .join("nsis"),
            );
        }
    }

    if cfg!(debug_assertions) {
        if let Ok(cwd) = std::env::current_dir() {
            push_release_ancestors(&mut push, cwd, 3);
        }
    }

    dirs
}

fn push_release_ancestors(
    push: &mut impl FnMut(PathBuf),
    start: PathBuf,
    max_up: usize,
) {
    let mut current = Some(start);
    for _ in 0..=max_up {
        let Some(dir) = current else {
            break;
        };
        push(dir.join("release"));
        push(dir.join("update"));
        current = dir.parent().map(Path::to_path_buf);
    }
}

/// Scan directories for Manga Library installers and report packages newer than `current_version`.
pub fn check_local_installer_updates(
    current_version: &str,
    search_dirs: &[PathBuf],
) -> LocalUpdateCheckResult {
    let mut packages = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut searched = Vec::new();

    for dir in search_dirs {
        let dir_display = dir.display().to_string();
        if !dir.is_dir() {
            continue;
        }
        searched.push(dir_display);

        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let file_name = match path.file_name().and_then(|n| n.to_str()) {
                Some(name) => name.to_string(),
                None => continue,
            };
            if !is_manga_library_installer(&file_name) {
                continue;
            }
            let Some(version) = extract_version_from_filename(&file_name) else {
                continue;
            };
            let path_string = path.display().to_string();
            if !seen_paths.insert(path_string.clone()) {
                continue;
            }
            packages.push(LocalInstallerPackage {
                path: path_string,
                file_name,
                is_newer: is_newer_version(&version, current_version),
                version,
                sha256: None,
            });
        }
    }

    packages.sort_by(|a, b| compare_versions(&b.version, &a.version));

    let has_update = packages.iter().any(|pkg| pkg.is_newer);
    let latest = if has_update {
        packages.iter().find(|pkg| pkg.is_newer).cloned()
    } else {
        None
    };

    LocalUpdateCheckResult {
        current_version: current_version.to_string(),
        has_update,
        latest,
        packages,
        searched_dirs: searched,
    }
}

pub fn is_blocked_open_path_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            let lower = ext.trim().to_ascii_lowercase();
            BLOCKED_OPEN_PATH_EXTENSIONS.contains(&lower.as_str())
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OpenPathAction {
    OpenDirectory(PathBuf),
    RevealFile(PathBuf),
}

fn resolve_open_path_action(path: &Path) -> Result<OpenPathAction, String> {
    if !path.exists() {
        return Err("路径不存在".to_string());
    }
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let clean = strip_verbatim_prefix(&canon);
    if clean.is_dir() {
        return Ok(OpenPathAction::OpenDirectory(clean));
    }
    if clean.is_file() {
        if is_blocked_open_path_extension(path) || is_blocked_open_path_extension(&clean) {
            return Err("安全策略拒绝直接打开可执行或脚本文件".to_string());
        }
        return Ok(OpenPathAction::RevealFile(clean));
    }
    Err("仅支持打开已存在的目录或定位文件".to_string())
}

fn execute_open_path_action(action: &OpenPathAction) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        match action {
            OpenPathAction::OpenDirectory(dir) => {
                Command::new("explorer.exe")
                    .arg(dir)
                    .spawn()
                    .map_err(|err| format!("无法打开目录: {err}"))?;
                Ok(())
            }
            OpenPathAction::RevealFile(file) => {
                let display = file
                    .to_str()
                    .ok_or_else(|| "文件路径包含不支持的字符".to_string())?;
                if display.contains(['"', '\0', '\r', '\n']) {
                    return Err("文件路径包含非法控制字符".to_string());
                }
                Command::new("explorer.exe")
                    .raw_arg(format!("/select,\"{display}\""))
                    .spawn()
                    .map_err(|err| format!("无法在资源管理器中定位文件: {err}"))?;
                Ok(())
            }
        }
    }
    #[cfg(not(windows))]
    {
        match action {
            OpenPathAction::OpenDirectory(dir) => {
                #[cfg(target_os = "macos")]
                let mut command = Command::new("open");
                #[cfg(not(target_os = "macos"))]
                let mut command = Command::new("xdg-open");
                command
                    .arg(dir)
                    .spawn()
                    .map_err(|err| format!("无法打开目录: {err}"))?;
                Ok(())
            }
            OpenPathAction::RevealFile(file) => {
                #[cfg(target_os = "macos")]
                {
                    Command::new("open")
                        .arg("-R")
                        .arg(file)
                        .spawn()
                        .map_err(|err| format!("无法定位文件: {err}"))?;
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let parent = file.parent().unwrap_or(file);
                    Command::new("xdg-open")
                        .arg(parent)
                        .spawn()
                        .map_err(|err| format!("无法打开文件所在目录: {err}"))?;
                }
                Ok(())
            }
        }
    }
}

/// Open an existing directory in Explorer or reveal a non-executable file via `explorer.exe /select,`.
/// Never invokes `ShellExecuteW` directly on arbitrary files; installers must use `open_local_installer`.
pub fn open_path(path: impl AsRef<Path>) -> Result<(), String> {
    let action = resolve_open_path_action(path.as_ref())?;
    execute_open_path_action(&action)
}

pub fn check_available_updates(current_version: &str) -> Result<LocalUpdateCheckResult, String> {
    check_available_updates_with_options(current_version, None)
}

pub fn check_available_updates_with_options(
    current_version: &str,
    search_path: Option<&str>,
) -> Result<LocalUpdateCheckResult, String> {
    let extra = search_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let local = check_local_installer_updates(
        current_version,
        &default_search_dirs_with_extra(extra.as_deref()),
    );
    // Return immediately when a newer local installer is already available so local builds
    // never stall waiting on GitHub, and respect pure offline mode.
    if local.has_update {
        return Ok(local);
    }
    let offline_mode = crate::mangacon::database::get_mangacon_update_policy(None)
        .map(|policy| policy.offline_mode)
        .unwrap_or(false);
    if offline_mode {
        return Ok(local);
    }
    match check_github_updates(current_version) {
        Ok(mut github) => {
            if github.has_update {
                Ok(github)
            } else if !local.packages.is_empty() {
                Ok(local)
            } else {
                for dir in local.searched_dirs {
                    if !github.searched_dirs.contains(&dir) {
                        github.searched_dirs.push(dir);
                    }
                }
                Ok(github)
            }
        }
        Err(err) => {
            if !local.packages.is_empty() {
                Ok(local)
            } else {
                Err(err)
            }
        }
    }
}

pub fn check_github_updates(current_version: &str) -> Result<LocalUpdateCheckResult, String> {
    let response = github_agent()
        .get(GITHUB_API)
        .call()
        .map_err(map_ureq_error)?;
    let status = response.status();
    if status == 404 {
        return Ok(empty_update_result(current_version));
    }
    if !(200..300).contains(&status) {
        return Err(format!("GitHub 返回 HTTP {status}"));
    }
    let body = response
        .into_string()
        .map_err(|err| format!("无法读取 GitHub 响应: {err}"))?;
    parse_github_release(&body, current_version)
}

#[derive(Debug, Clone)]
struct KnownReleaseAsset {
    sha256: Option<String>,
    sha256sums_url: Option<String>,
    tag_name: String,
}

static KNOWN_ASSET_DIGESTS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, String>>,
> = std::sync::OnceLock::new();

static KNOWN_RELEASE_ASSETS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, KnownReleaseAsset>>,
> = std::sync::OnceLock::new();

fn remember_asset_sha256(url: &str, sha256_hex: &str) {
    let slot =
        KNOWN_ASSET_DIGESTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(mut guard) = slot.lock() {
        guard.insert(url.trim().to_string(), sha256_hex.to_ascii_lowercase());
    }
}

fn lookup_asset_sha256(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if let Some(hex) = KNOWN_ASSET_DIGESTS
        .get()
        .and_then(|slot| slot.lock().ok())
        .and_then(|guard| guard.get(trimmed).cloned())
    {
        return Some(hex);
    }
    KNOWN_RELEASE_ASSETS
        .get()
        .and_then(|slot| slot.lock().ok())
        .and_then(|guard| guard.get(trimmed).and_then(|meta| meta.sha256.clone()))
}

fn remember_release_asset(url: &str, meta: KnownReleaseAsset) {
    let trimmed = url.trim();
    if !(is_official_repo_release_url(trimmed) || is_github_release_cdn_url(trimmed)) {
        return;
    }
    let slot = KNOWN_RELEASE_ASSETS
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(mut guard) = slot.lock() {
        guard.insert(trimmed.to_string(), meta);
    }
}

fn lookup_release_asset(url: &str) -> Option<KnownReleaseAsset> {
    KNOWN_RELEASE_ASSETS
        .get()
        .and_then(|slot| slot.lock().ok())
        .and_then(|guard| guard.get(url.trim()).cloned())
}

fn parse_sha256_digest_field(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed)
        .trim();
    if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parses a `SHA256SUMS.txt` manifest (`<64-hex>  <filename>` or `<64-hex> *<filename>`)
/// and returns the normalized lowercase SHA-256 hex digest matching `target_file_name`.
pub fn parse_sha256sums_for_file(content: &str, target_file_name: &str) -> Option<String> {
    let target_base = Path::new(target_file_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(target_file_name)
        .trim();
    if target_base.is_empty() {
        return None;
    }
    let target_decoded = target_base.replace("%20", " ");

    for raw_line in content.lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(ws_idx) = line.find(|c: char| c.is_ascii_whitespace()) else {
            continue;
        };
        let hash_part = &line[..ws_idx];
        let Some(valid_hex) = parse_sha256_digest_field(Some(hash_part)) else {
            continue;
        };
        let rest = line[ws_idx..].trim_start();
        let name_part = rest.strip_prefix('*').unwrap_or(rest).trim();
        if name_part.is_empty() {
            continue;
        }
        let entry_base = name_part
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(name_part)
            .trim();
        if entry_base.eq_ignore_ascii_case(target_base)
            || entry_base.eq_ignore_ascii_case(&target_decoded)
        {
            return Some(valid_hex);
        }
    }
    None
}

fn is_safe_release_tag(tag: &str) -> bool {
    let trimmed = tag.trim();
    !trimmed.is_empty()
        && trimmed != "."
        && trimmed != ".."
        && !trimmed.contains(['/', '\\', '?', '#', ' '])
}

/// Resolves the official `SHA256SUMS.txt` download URL for the same release tag as `download_url`.
pub fn derive_sha256sums_url(download_url: &str) -> Option<String> {
    let trimmed = download_url.trim();
    if let Some(meta) = lookup_release_asset(trimmed) {
        if let Some(sums_url) = meta.sha256sums_url {
            if is_official_repo_release_url(&sums_url) || is_github_release_cdn_url(&sums_url) {
                return Some(sums_url);
            }
        }
        if is_safe_release_tag(&meta.tag_name) {
            return Some(format!(
                "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{}/SHA256SUMS.txt",
                meta.tag_name.trim()
            ));
        }
    }

    if is_official_repo_release_url(trimmed) {
        let repo_prefix = format!(
            "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/"
        );
        let rest = trimmed.strip_prefix(&repo_prefix)?;
        let path_only = rest.split(['?', '#']).next().unwrap_or("");
        let tag = path_only.split('/').next()?;
        if is_safe_release_tag(tag) {
            return Some(format!("{repo_prefix}{tag}/SHA256SUMS.txt"));
        }
    }

    None
}

fn fetch_sha256_from_release_sums(download_url: &str, file_name: &str) -> Result<Option<String>, String> {
    let Some(sums_url) = derive_sha256sums_url(download_url) else {
        return Ok(None);
    };
    if !sums_url.starts_with("https://")
        || !(is_official_repo_release_url(&sums_url) || is_github_release_cdn_url(&sums_url))
    {
        return Err("SHA256SUMS.txt 地址不受信任".to_string());
    }
    let response = github_agent()
        .get(&sums_url)
        .call()
        .map_err(|err| format!("拉取官方 SHA256SUMS.txt 失败: {}", map_ureq_error(err)))?;
    if !(200..300).contains(&response.status()) {
        return Err(format!(
            "拉取官方 SHA256SUMS.txt 失败：HTTP {}",
            response.status()
        ));
    }
    let mut raw = Vec::new();
    response
        .into_reader()
        .take(1024 * 1024)
        .read_to_end(&mut raw)
        .map_err(|err| format!("读取官方 SHA256SUMS.txt 失败: {err}"))?;
    let body = String::from_utf8_lossy(&raw);
    let parsed = parse_sha256sums_for_file(&body, file_name);
    if let Some(ref hex) = parsed {
        remember_asset_sha256(download_url, hex);
    }
    Ok(parsed)
}

fn resolve_expected_asset_sha256(download_url: &str, file_name: &str) -> Result<String, String> {
    if let Some(cached) = lookup_asset_sha256(download_url) {
        return Ok(cached);
    }
    match fetch_sha256_from_release_sums(download_url, file_name)? {
        Some(hex) => Ok(hex),
        None => Err(
            "无法从官方 GitHub Release 或 SHA256SUMS.txt 获取有效 SHA-256 校验摘要，已拒绝安装"
                .to_string(),
        ),
    }
}

/// Fail-Closed SHA-256 verifier for downloaded installers.
/// Refuses execution and deletes `file_path` whenever `expected_hex` is missing/invalid or mismatched.
pub fn verify_installer_file_sha256_fail_closed(
    file_path: &Path,
    expected_hex: Option<&str>,
) -> Result<(), String> {
    let Some(expected) = parse_sha256_digest_field(expected_hex) else {
        let _ = fs::remove_file(file_path);
        return Err(
            "缺少有效的官方 SHA-256 校验摘要，已拒绝启动安装程序并清理临时下载文件".to_string(),
        );
    };
    let actual_hex = match sha256_file_hex(file_path) {
        Ok(hex) => hex,
        Err(err) => {
            let _ = fs::remove_file(file_path);
            return Err(format!("校验安装包完整性失败: {err}"));
        }
    };
    if actual_hex != expected {
        let _ = fs::remove_file(file_path);
        return Err(format!(
            "安装包 SHA-256 校验失败（期望 {}…，实际 {}…），已拒绝执行并清理临时下载文件",
            &expected[..12],
            &actual_hex[..12]
        ));
    }
    Ok(())
}

pub fn parse_github_release(
    body: &str,
    current_version: &str,
) -> Result<LocalUpdateCheckResult, String> {
    let payload: GitHubRelease = serde_json::from_str(body)
        .map_err(|err| format!("无法解析 GitHub 发布信息: {err}"))?;
    let raw_tag = payload.tag_name.trim().to_string();
    let version = raw_tag.trim_start_matches('v').trim().to_string();
    let sha256sums_url = payload
        .assets
        .iter()
        .find(|item| item.name.trim().eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|item| item.browser_download_url.trim().to_string())
        .filter(|url| is_official_repo_release_url(url) || is_github_release_cdn_url(url));
    let Some(asset) = payload
        .assets
        .into_iter()
        .find(|item| is_manga_library_installer(&item.name))
    else {
        return Ok(empty_update_result(current_version));
    };
    let asset_version =
        extract_version_from_filename(&asset.name).unwrap_or_else(|| version.clone());
    let is_newer = is_newer_version(&asset_version, current_version);
    let sha256 = parse_sha256_digest_field(asset.digest.as_deref());
    remember_release_asset(
        &asset.browser_download_url,
        KnownReleaseAsset {
            sha256: sha256.clone(),
            sha256sums_url,
            tag_name: raw_tag,
        },
    );
    if let Some(ref hex) = sha256 {
        remember_asset_sha256(&asset.browser_download_url, hex);
    }
    let latest = LocalInstallerPackage {
        path: asset.browser_download_url,
        file_name: asset.name,
        version: asset_version,
        is_newer,
        sha256,
    };
    Ok(LocalUpdateCheckResult {
        current_version: current_version.to_string(),
        has_update: is_newer,
        latest: is_newer.then(|| latest.clone()),
        packages: vec![latest],
        searched_dirs: vec![format!(
            "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases"
        )],
    })
}

pub fn download_and_install_update(download_url: &str, file_name: &str) -> Result<(), String> {
    if !is_trusted_update_url(download_url) {
        return Err("仅允许从官方 GitHub Releases 下载更新安装包".to_string());
    }
    if !is_manga_library_installer(file_name) {
        return Err("不是 MangaShelf 安装包".to_string());
    }
    let expected_hex = resolve_expected_asset_sha256(download_url, file_name)?;
    let dest = update_download_path(file_name)?;
    let safe_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("installer.exe");
    let tmp_dest = dest.with_file_name(format!(".{safe_name}.{}.part", std::process::id()));
    if tmp_dest.is_file() {
        let _ = fs::remove_file(&tmp_dest);
    }

    let response = github_agent()
        .get(download_url)
        .call()
        .map_err(map_ureq_error)?;
    if !(200..300).contains(&response.status()) {
        return Err(format!("下载失败：HTTP {}", response.status()));
    }
    if let Some(content_len) = response
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        if content_len > MAX_INSTALLER_DOWNLOAD_BYTES {
            return Err(format!(
                "安装包体积（{} MB）超过 300 MB 安全上限，已中止下载",
                content_len / (1024 * 1024)
            ));
        }
    }
    let mut reader = response.into_reader();
    let mut output =
        fs::File::create(&tmp_dest).map_err(|err| format!("无法保存安装包: {err}"))?;
    if let Err(err) = copy_stream_with_limit(&mut reader, &mut output, MAX_INSTALLER_DOWNLOAD_BYTES) {
        drop(output);
        let _ = fs::remove_file(&tmp_dest);
        return Err(err);
    }
    output.flush().ok();
    drop(output);

    verify_installer_file_sha256_fail_closed(&tmp_dest, Some(&expected_hex))?;

    if dest.is_file() {
        let _ = fs::remove_file(&dest);
    }
    if let Err(err) = fs::rename(&tmp_dest, &dest) {
        let _ = fs::remove_file(&tmp_dest);
        return Err(format!("保存校验后的安装包失败: {err}"));
    }

    // Persist verified SHA-256 entry beside the downloaded installer so subsequent local launches succeed
    if let Some(parent) = dest.parent() {
        let sums_path = parent.join("SHA256SUMS.txt");
        let existing = fs::read_to_string(&sums_path).unwrap_or_default();
        let mut lines: Vec<String> = existing
            .lines()
            .filter(|line| {
                !line
                    .to_ascii_lowercase()
                    .ends_with(&safe_name.to_ascii_lowercase())
            })
            .map(str::to_string)
            .collect();
        lines.push(format!("{expected_hex}  {safe_name}"));
        let _ = fs::write(&sums_path, format!("{}\n", lines.join("\n")));
    }

    launch_path(&dest)
}

fn copy_stream_with_limit<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    max_bytes: u64,
) -> Result<u64, String> {
    let mut total = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| format!("读取安装包下载流失败: {err}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err("安装包下载流超过 300 MB 安全上限，已中止下载并清理临时文件".to_string());
        }
        writer
            .write_all(&buf[..n])
            .map_err(|err| format!("写入安装包失败: {err}"))?;
    }
    Ok(total)
}

/// Pure-Rust FIPS 180-4 SHA-256 implementation for installer integrity verification.
pub fn sha256_bytes_hex(data: &[u8]) -> String {
    let mut state = Sha256State::new();
    state.update(data);
    state.finalize_hex()
}

fn sha256_file_hex(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut state = Sha256State::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        state.update(&buf[..n]);
    }
    Ok(state.finalize_hex())
}

struct Sha256State {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256State {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    fn compress_block(h: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for (&wi, &ki) in w.iter().zip(Self::K.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    fn update(&mut self, mut input: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((input.len() as u64) * 8);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if input.len() < need {
                self.buf[self.buf_len..self.buf_len + input.len()].copy_from_slice(input);
                self.buf_len += input.len();
                return;
            }
            self.buf[self.buf_len..64].copy_from_slice(&input[..need]);
            Self::compress_block(&mut self.h, &self.buf);
            self.buf_len = 0;
            input = &input[need..];
        }
        while input.len() >= 64 {
            let block: &[u8; 64] = input[..64].try_into().expect("64-byte slice");
            Self::compress_block(&mut self.h, block);
            input = &input[64..];
        }
        if !input.is_empty() {
            self.buf[..input.len()].copy_from_slice(input);
            self.buf_len = input.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bits;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            Self::compress_block(&mut self.h, &self.buf);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        Self::compress_block(&mut self.h, &self.buf);
        format!(
            "{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
            self.h[0], self.h[1], self.h[2], self.h[3], self.h[4], self.h[5], self.h[6], self.h[7]
        )
    }
}

fn empty_update_result(current_version: &str) -> LocalUpdateCheckResult {
    LocalUpdateCheckResult {
        current_version: current_version.to_string(),
        has_update: false,
        latest: None,
        packages: Vec::new(),
        searched_dirs: vec![format!(
            "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases"
        )],
    }
}

fn github_agent() -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(12))
        .timeout_read(Duration::from_secs(60))
        .user_agent(USER_AGENT);
    if let Some(proxy_url) = crate::mangacon::parser::resolve_system_proxy_url() {
        if let Ok(proxy) = ureq::Proxy::new(&proxy_url) {
            builder = builder.proxy(proxy);
        }
    }
    builder.build()
}

fn map_ureq_error(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(404, _) => "GitHub 上还没有发布版本".to_string(),
        ureq::Error::Status(code, _) => format!("GitHub 返回 HTTP {code}"),
        other => format!("无法连接 GitHub: {other}"),
    }
}

fn update_download_path(file_name: &str) -> Result<PathBuf, String> {
    let safe_name = Path::new(file_name)
        .file_name()
        .ok_or_else(|| "无效的安装包文件名".to_string())?;
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("MangaShelf").join("updates");
    fs::create_dir_all(&dir).map_err(|err| format!("无法创建更新目录: {err}"))?;
    Ok(dir.join(safe_name))
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

fn is_unc_or_device_installer_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let slash_norm = trimmed.replace('\\', "/");
    let lower = slash_norm.to_ascii_lowercase();
    if lower.starts_with("//?/unc/") || lower.starts_with("//./") {
        return true;
    }
    if lower.starts_with("//") && !lower.starts_with("//?/") {
        return true;
    }
    let stripped = strip_verbatim_prefix(path);
    if stripped.to_string_lossy().replace('\\', "/").starts_with("//") {
        return true;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            if matches!(
                prefix.kind(),
                Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_)
            ) {
                return true;
            }
        }
    }
    false
}

fn find_sibling_sha256sums_file(installer_path: &Path) -> Option<PathBuf> {
    let parent = installer_path.parent()?;
    let direct = parent.join("SHA256SUMS.txt");
    if direct.is_file() {
        return Some(direct);
    }
    let lower = parent.join("sha256sums.txt");
    if lower.is_file() {
        return Some(lower);
    }
    None
}

#[cfg(windows)]
fn verify_windows_authenticode_signature(path: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        "(Get-AuthenticodeSignature -LiteralPath $env:MANGASHELF_INSTALLER_PATH).Status.ToString()",
    ])
    .env("MANGASHELF_INSTALLER_PATH", path.as_os_str())
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .creation_flags(CREATE_NO_WINDOW);

    match cmd.output() {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout)
                .trim()
                .eq_ignore_ascii_case("Valid")
        }
        _ => false,
    }
}

#[cfg(not(windows))]
fn verify_windows_authenticode_signature(_path: &Path) -> bool {
    false
}

/// Validates a local installer before execution:
/// 1. Rejects UNC / device paths and `..` traversal before touching disk.
/// 2. Requires a matching MangaShelf installer filename with parseable version.
/// 3. Requires EITHER a matching sibling `SHA256SUMS.txt` checksum OR a valid Windows
///    Authenticode digital signature (`Get-AuthenticodeSignature`).
pub fn verify_local_installer_before_launch(path: &Path) -> Result<PathBuf, String> {
    if is_unc_or_device_installer_path(path) {
        return Err("安全策略拒绝执行网络共享 (UNC) 或设备路径上的安装包".to_string());
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("安全策略拒绝包含上级目录跳转 (..) 的安装包路径".to_string());
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "无效的安装包路径".to_string())?;
    if !is_manga_library_installer(file_name) {
        return Err("不是 MangaShelf 安装包".to_string());
    }
    if extract_version_from_filename(file_name).is_none() {
        return Err("无法从文件名解析版本号".to_string());
    }
    if !path.is_file() {
        return Err("安装包不存在".to_string());
    }

    let canon = fs::canonicalize(path)
        .map(|p| strip_verbatim_prefix(&p))
        .map_err(|_| "无法解析安装包路径".to_string())?;
    if is_unc_or_device_installer_path(&canon) || !canon.is_file() {
        return Err("安全策略拒绝执行无效或指向网络共享的安装包".to_string());
    }
    let canon_name = canon
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "无效的安装包文件名".to_string())?;
    if !is_manga_library_installer(canon_name) || extract_version_from_filename(canon_name).is_none()
    {
        return Err("不是合法的 MangaShelf 安装包".to_string());
    }

    if let Some(sums_file) = find_sibling_sha256sums_file(&canon) {
        let meta = fs::metadata(&sums_file)
            .map_err(|err| format!("无法读取 SHA256SUMS.txt: {err}"))?;
        if meta.len() > MAX_LOCAL_SHA256SUMS_BYTES {
            return Err("SHA256SUMS.txt 体积异常，已拒绝校验".to_string());
        }
        let content = fs::read_to_string(&sums_file)
            .map_err(|err| format!("读取 SHA256SUMS.txt 失败: {err}"))?;
        if let Some(expected_hex) = parse_sha256sums_for_file(&content, canon_name)
            .or_else(|| parse_sha256sums_for_file(&content, file_name))
        {
            let actual_hex = sha256_file_hex(&canon)
                .map_err(|err| format!("计算本地安装包 SHA-256 失败: {err}"))?;
            if actual_hex != expected_hex {
                return Err(format!(
                    "本地安装包 SHA-256 校验失败（期望 {}…，实际 {}…），已拒绝执行",
                    &expected_hex[..12],
                    &actual_hex[..12]
                ));
            }
            return Ok(canon);
        }
    }

    if verify_windows_authenticode_signature(&canon) {
        return Ok(canon);
    }

    Err("安全策略拒绝执行未经校验的本地安装包：请在同目录提供匹配的 SHA256SUMS.txt，或使用带有效 Authenticode 数字签名的安装包".to_string())
}

/// Launch a local installer executable after strict UNC, filename, and SHA-256 / Authenticode verification.
pub fn open_local_installer(path: impl AsRef<Path>) -> Result<(), String> {
    let verified = verify_local_installer_before_launch(path.as_ref())?;
    launch_path(&verified)
}

fn launch_path(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        launch_with_shell(path)
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "macos")]
        let mut command = Command::new("open");
        #[cfg(not(target_os = "macos"))]
        let mut command = Command::new("xdg-open");
        command
            .arg(path)
            .spawn()
            .map_err(|err| format!("无法打开路径: {err}"))?;
        Ok(())
    }
}

/// Use ShellExecute so Windows can show the UAC prompt.
/// `CreateProcess` (`Command::spawn`) fails with OS error 740 on elevated installers.
#[cfg(windows)]
fn launch_with_shell(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn to_wide(value: &std::ffi::OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    let file = to_wide(path.as_os_str());
    let operation = to_wide(std::ffi::OsStr::new("open"));
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;

    if code <= 32 {
        return Err(shell_execute_error(code));
    }
    Ok(())
}

fn shell_execute_error(code: isize) -> String {
    match code {
        0 | 8 => "无法启动安装包：内存不足".to_string(),
        2 => "无法启动安装包：找不到文件".to_string(),
        5 => "无法启动安装包：需要管理员权限。请在 UAC 提示中选择“是”，或右键安装包选择“以管理员身份运行”。".to_string(),
        31 => "无法启动安装包：系统无法打开该文件".to_string(),
        _ => format!("无法启动安装包（错误码 {code}）"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn extracts_version_from_tauri_nsis_name() {
        assert_eq!(
            extract_version_from_filename("Manga Library_1.1.0_x64-setup.exe"),
            Some("1.1.0".to_string())
        );
        assert_eq!(
            extract_version_from_filename("Manga Library_1.2.3_x64-setup.exe"),
            Some("1.2.3".to_string())
        );
        assert_eq!(
            extract_version_from_filename("MangaShelf_2.5.0_x64-setup.exe"),
            Some("2.5.0".to_string())
        );
    }

    #[test]
    fn rejects_legacy_companion_installer_name() {
        assert!(!is_manga_library_installer("婕敾鎺т即渚1.0.17_x64-setup.exe"));
    }

    #[test]
    fn accepts_manga_library_installer_names() {
        assert!(is_manga_library_installer("Manga Library_1.1.0_x64-setup.exe"));
        assert!(is_manga_library_installer("manga-library_2.0.0_x64-setup.exe"));
        assert!(is_manga_library_installer("MangaShelf_2.5.0_x64-setup.exe"));
    }

    #[test]
    fn validates_trusted_update_urls() {
        assert!(is_trusted_update_url(
            "https://github.com/qingyou0420/MangaShelf/releases/download/v2.5.4/MangaShelf_2.5.4_x64-setup.exe"
        ));
        // Unrecorded third-party CDN asset URL must be rejected
        assert!(!is_trusted_update_url(
            "https://objects.githubusercontent.com/github-production-release-asset-unrecorded/MangaShelf_2.5.4_x64-setup.exe"
        ));
        assert!(!is_trusted_update_url(
            "https://github.com/otheruser/OtherRepo/releases/download/v2.5.4/MangaShelf_2.5.4_x64-setup.exe"
        ));
        assert!(!is_trusted_update_url(
            "http://github.com/qingyou0420/MangaShelf/releases/download/v2.5.4/MangaShelf_2.5.4_x64-setup.exe"
        ));
        assert!(!is_trusted_update_url(
            "https://evil.example.com/MangaShelf_2.5.4_x64-setup.exe"
        ));
        assert!(download_and_install_update(
            "https://evil.example.com/MangaShelf_2.5.4_x64-setup.exe",
            "MangaShelf_2.5.4_x64-setup.exe"
        )
        .is_err());

        // CDN URL recorded from an official GitHub Release payload IS trusted
        let cdn_url = "https://release-assets.githubusercontent.com/recorded-asset-id/MangaShelf_4.0.1_x64-setup.exe";
        let release_json = format!(
            r#"{{
                "tag_name": "v4.0.1",
                "assets": [
                    {{
                        "name": "MangaShelf_4.0.1_x64-setup.exe",
                        "browser_download_url": "{cdn_url}"
                    }},
                    {{
                        "name": "SHA256SUMS.txt",
                        "browser_download_url": "https://github.com/qingyou0420/MangaShelf/releases/download/v4.0.1/SHA256SUMS.txt"
                    }}
                ]
            }}"#
        );
        let parsed = parse_github_release(&release_json, "4.0.0").expect("parse");
        assert!(parsed.has_update);
        assert!(is_trusted_update_url(cdn_url));
        assert_eq!(
            derive_sha256sums_url(cdn_url).as_deref(),
            Some("https://github.com/qingyou0420/MangaShelf/releases/download/v4.0.1/SHA256SUMS.txt")
        );
    }

    #[test]
    fn parses_github_release_payload() {
        let json = r#"{
            "tag_name": "v2.5.0",
            "html_url": "https://github.com/qingyou0420/MangaShelf/releases/tag/v2.5.0",
            "assets": [
                {
                    "name": "MangaShelf_2.5.0_x64-setup.exe",
                    "browser_download_url": "https://example.invalid/MangaShelf_2.5.0_x64-setup.exe"
                }
            ]
        }"#;
        let result = parse_github_release(json, "2.4.2").expect("parse");
        assert!(result.has_update);
        let latest = result.latest.expect("latest");
        assert_eq!(latest.version, "2.5.0");
        assert!(latest.is_newer);
        assert!(latest.path.contains("MangaShelf_2.5.0"));
    }

    #[test]
    fn compares_versions_numerically() {
        assert_eq!(compare_versions("1.1.0", "1.0.17"), Ordering::Greater);
        assert_eq!(compare_versions("1.1.0", "1.1.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.1.0", "1.2.0"), Ordering::Less);
        assert_eq!(compare_versions("1.10.0", "1.9.0"), Ordering::Greater);
        assert!(is_newer_version("1.2.0", "1.1.0"));
        assert!(!is_newer_version("1.1.0", "1.1.0"));
        assert!(!is_newer_version("1.0.9", "1.1.0"));
    }

    #[test]
    fn finds_newer_installer_in_directory() {
        let temp = tempfile::tempdir().expect("tempdir");
        let release = temp.path().join("release");
        fs::create_dir_all(&release).expect("mkdir");

        fs::write(
            release.join("Manga Library_1.0.0_x64-setup.exe"),
            b"old",
        )
        .expect("write old");
        fs::write(
            release.join("Manga Library_1.2.0_x64-setup.exe"),
            b"new",
        )
        .expect("write new");
        fs::write(
            release.join("婕敾鎺т即渚9.9.9_x64-setup.exe"),
            b"legacy",
        )
        .expect("write legacy");
        fs::write(release.join("readme.txt"), b"ignore").expect("write txt");

        let result = check_local_installer_updates("1.1.0", std::slice::from_ref(&release));
        assert!(result.has_update);
        assert_eq!(result.current_version, "1.1.0");
        assert_eq!(result.packages.len(), 2);
        let latest = result.latest.expect("latest");
        assert_eq!(latest.version, "1.2.0");
        assert!(latest.is_newer);
        assert!(latest.file_name.contains("1.2.0"));
        assert!(result
            .packages
            .iter()
            .any(|p| p.version == "1.0.0" && !p.is_newer));
    }

    #[test]
    fn no_update_when_only_same_or_older() {
        let temp = tempfile::tempdir().expect("tempdir");
        fs::write(
            temp.path().join("Manga Library_1.1.0_x64-setup.exe"),
            b"same",
        )
        .expect("write");
        fs::write(
            temp.path().join("Manga Library_1.0.5_x64-setup.exe"),
            b"older",
        )
        .expect("write older");

        let result = check_local_installer_updates("1.1.0", &[temp.path().to_path_buf()]);
        assert!(!result.has_update);
        assert!(result.latest.is_none());
        assert_eq!(result.packages.len(), 2);
    }

    #[test]
    fn ancestor_walk_finds_release_folder_above_exe_dir() {
        let temp = tempfile::tempdir().expect("tempdir");
        let release = temp.path().join("release");
        let nested = temp.path().join("src-tauri").join("target").join("release");
        fs::create_dir_all(&release).expect("release");
        fs::create_dir_all(&nested).expect("nested");
        fs::write(
            release.join("Manga Library_2.0.0_x64-setup.exe"),
            b"pkg",
        )
        .expect("write");

        let mut dirs = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |path: PathBuf| {
            if path.is_dir() && seen.insert(path.clone()) {
                dirs.push(path);
            }
        };
        push_release_ancestors(&mut push, nested, 6);

        let result = check_local_installer_updates("1.1.2", &dirs);
        assert!(result.has_update);
        assert_eq!(result.latest.expect("latest").version, "2.0.0");
    }

    #[test]
    fn shell_execute_error_explains_access_denied() {
        assert!(shell_execute_error(5).contains("管理员权限"));
        assert!(shell_execute_error(2).contains("找不到文件"));
    }

    #[test]
    fn open_rejects_non_installer() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("notes.txt");
        fs::write(&path, b"hi").expect("write");
        assert!(open_local_installer(&path).is_err());
    }

    #[test]
    fn sha256_matches_standard_nist_vectors_and_release_digest() {
        assert_eq!(
            sha256_bytes_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let json = r#"{
            "tag_name": "v3.2.0",
            "assets": [{
                "name": "MangaShelf_3.2.0_x64-setup.exe",
                "browser_download_url": "https://github.com/qingyou0420/MangaShelf/releases/download/v3.2.0/MangaShelf_3.2.0_x64-setup.exe",
                "digest": "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            }]
        }"#;
        let parsed = parse_github_release(json, "3.1.5").expect("parse");
        assert_eq!(
            parsed.latest.unwrap().sha256.as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
    }

    #[test]
    fn default_search_dirs_includes_custom_dir_and_strips_verbatim_prefix() {
        let temp = tempfile::tempdir().expect("tempdir");
        let custom = temp.path().join("my-updates");
        fs::create_dir_all(&custom).expect("mkdir");
        fs::write(
            custom.join("MangaShelf_9.9.9_x64-setup.exe"),
            b"pkg",
        )
        .expect("write");

        let dirs = default_search_dirs_with_extra(Some(&custom));
        assert!(dirs.iter().all(|dir| !dir.to_string_lossy().starts_with(r"\\?\")));
        let result = check_local_installer_updates("4.0.0", &dirs);
        assert!(result.has_update);
        assert_eq!(result.latest.expect("latest").version, "9.9.9");
    }

    #[test]
    fn parses_sha256sums_manifest_formats_and_derives_tag_url() {
        let valid_hash = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        let other_hash = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let manifest = format!(
            "\u{feff}# release checksums\r\n{other_hash}  ./nsis/Manga Library_4.0.0_x64-setup.exe\r\n{valid_hash}  *MangaShelf_4.0.1_x64-setup.exe\r\nnotahash  MangaShelf_9.9.9_x64-setup.exe\r\n"
        );

        assert_eq!(
            parse_sha256sums_for_file(&manifest, "MangaShelf_4.0.1_x64-setup.exe").as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(
            parse_sha256sums_for_file(&manifest, "Manga Library_4.0.0_x64-setup.exe").as_deref(),
            Some(other_hash)
        );
        assert_eq!(
            parse_sha256sums_for_file(&manifest, "Manga%20Library_4.0.0_x64-setup.exe").as_deref(),
            Some(other_hash)
        );
        assert_eq!(
            parse_sha256sums_for_file(&manifest, "MangaShelf_9.9.9_x64-setup.exe"),
            None
        );
        assert_eq!(
            parse_sha256sums_for_file(&manifest, "missing.exe"),
            None
        );

        assert_eq!(
            derive_sha256sums_url(
                "https://github.com/qingyou0420/MangaShelf/releases/download/v4.0.1/MangaShelf_4.0.1_x64-setup.exe"
            )
            .as_deref(),
            Some("https://github.com/qingyou0420/MangaShelf/releases/download/v4.0.1/SHA256SUMS.txt")
        );
        assert_eq!(
            derive_sha256sums_url("https://evil.example.com/v4.0.1/MangaShelf_4.0.1_x64-setup.exe"),
            None
        );
    }

    #[test]
    fn fail_closed_sha256_verification_rejects_missing_or_mismatched_and_cleans_file() {
        let temp = tempfile::tempdir().expect("tempdir");

        // 1. Missing digest MUST fail closed AND delete the downloaded temp file
        let missing_file = temp.path().join("missing_digest.exe.part");
        fs::write(&missing_file, b"abc").expect("write");
        let missing_err = verify_installer_file_sha256_fail_closed(&missing_file, None)
            .expect_err("missing digest must fail closed");
        assert!(missing_err.contains("SHA-256"), "{missing_err}");
        assert!(
            !missing_file.exists(),
            "temp download must be deleted when SHA-256 digest is missing"
        );

        // 2. Invalid/malformed digest MUST fail closed AND delete temp file
        let malformed_file = temp.path().join("malformed_digest.exe.part");
        fs::write(&malformed_file, b"abc").expect("write");
        assert!(verify_installer_file_sha256_fail_closed(&malformed_file, Some("short")).is_err());
        assert!(!malformed_file.exists());

        // 3. Mismatched digest MUST fail closed AND delete temp file
        let mismatch_file = temp.path().join("mismatch.exe.part");
        fs::write(&mismatch_file, b"tampered payload").expect("write");
        let expected_abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let mismatch_err =
            verify_installer_file_sha256_fail_closed(&mismatch_file, Some(expected_abc))
                .expect_err("mismatch must fail closed");
        assert!(mismatch_err.contains("校验失败"), "{mismatch_err}");
        assert!(
            !mismatch_file.exists(),
            "tampered temp download must be deleted immediately"
        );

        // 4. Matching digest succeeds and preserves file
        let valid_file = temp.path().join("valid.exe.part");
        fs::write(&valid_file, b"abc").expect("write");
        verify_installer_file_sha256_fail_closed(&valid_file, Some(expected_abc))
            .expect("matching digest should pass");
        assert!(valid_file.is_file());
    }

    #[test]
    fn open_path_rejects_executables_and_scripts_and_allows_dirs_or_safe_files() {
        let temp = tempfile::tempdir().expect("tempdir");

        // Directory resolves to OpenDirectory
        let dir = temp.path().join("bookshelf");
        fs::create_dir_all(&dir).expect("mkdir");
        let dir_action = resolve_open_path_action(&dir).expect("dir allowed");
        assert!(matches!(dir_action, OpenPathAction::OpenDirectory(_)));

        // Safe archive / image file resolves to RevealFile (explorer /select,)
        let cbz = dir.join("ch01.cbz");
        fs::write(&cbz, b"zip").expect("cbz");
        let file_action = resolve_open_path_action(&cbz).expect("cbz allowed");
        assert!(matches!(file_action, OpenPathAction::RevealFile(_)));

        // Blocked executable & script extensions must be rejected
        for ext in [
            "exe", "EXE", "msi", "bat", "cmd", "ps1", "PS1", "vbs", "js", "lnk", "scr", "com",
        ] {
            let dangerous = temp.path().join(format!("payload.{ext}"));
            fs::write(&dangerous, b"noop").expect("write dangerous");
            assert!(
                open_path(&dangerous).is_err(),
                "open_path MUST reject .{ext} files"
            );
        }

        // Missing path must be rejected
        assert!(open_path(temp.path().join("does-not-exist")).is_err());
    }

    #[test]
    fn local_installer_guard_blocks_unc_requires_sha256sums_and_enforces_download_cap() {
        let temp = tempfile::tempdir().expect("tempdir");

        // 1. UNC paths must be rejected BEFORE any filesystem touch
        for unc in [
            r"\\attacker\share\MangaShelf_4.1.0_x64-setup.exe",
            r"\\?\UNC\attacker\share\MangaShelf_4.1.0_x64-setup.exe",
            "//attacker/share/MangaShelf_4.1.0_x64-setup.exe",
        ] {
            let err = verify_local_installer_before_launch(Path::new(unc))
                .expect_err("UNC installer must be rejected");
            assert!(err.contains("UNC"), "{err}");
        }

        // 2. Unsigned local installer WITHOUT SHA256SUMS.txt must be rejected
        let installer = temp.path().join("MangaShelf_4.1.0_x64-setup.exe");
        let payload = b"fake-unsigned-installer-bytes";
        fs::write(&installer, payload).expect("write installer");
        assert!(
            verify_local_installer_before_launch(&installer).is_err(),
            "unsigned installer without SHA256SUMS.txt must fail closed"
        );

        // 3. Mismatched SHA256SUMS.txt must fail closed
        let wrong_hash = "0000000000000000000000000000000000000000000000000000000000000000";
        fs::write(
            temp.path().join("SHA256SUMS.txt"),
            format!("{wrong_hash}  MangaShelf_4.1.0_x64-setup.exe\n"),
        )
        .expect("write bad sums");
        let mismatch_err = verify_local_installer_before_launch(&installer)
            .expect_err("mismatched SHA256SUMS.txt must fail");
        assert!(mismatch_err.contains("SHA-256"), "{mismatch_err}");

        // 4. Matching SHA256SUMS.txt passes verification
        let good_hash = sha256_bytes_hex(payload);
        fs::write(
            temp.path().join("SHA256SUMS.txt"),
            format!("{good_hash}  MangaShelf_4.1.0_x64-setup.exe\n"),
        )
        .expect("write good sums");
        let verified =
            verify_local_installer_before_launch(&installer).expect("matching SHA256SUMS passes");
        assert_eq!(
            verified.file_name().and_then(|n| n.to_str()),
            Some("MangaShelf_4.1.0_x64-setup.exe")
        );

        // 5. Download stream cap enforces strict upper bound
        let big = vec![0xABu8; 1024];
        let mut cursor = std::io::Cursor::new(&big);
        let mut sink = Vec::new();
        assert!(copy_stream_with_limit(&mut cursor, &mut sink, 512).is_err());

        let mut ok_cursor = std::io::Cursor::new(&big);
        let mut ok_sink = Vec::new();
        assert_eq!(
            copy_stream_with_limit(&mut ok_cursor, &mut ok_sink, 1024).expect("within cap"),
            1024
        );
        assert_eq!(ok_sink.len(), 1024);
    }
}
