use anyhow::{ anyhow, bail, Context, Result };
use rusqlite::{params, OptionalExtension};
use serde::{ Deserialize, Serialize };
use std::{
    collections::{ HashMap, HashSet },
    fs,
    io::{ Cursor, Read },
    net::{ TcpStream, ToSocketAddrs },
    path::{ Path, PathBuf },
    sync::{ Mutex, OnceLock },
    time::{ Duration, Instant },
};

use crate::mangacon::database::{open_mangacon_readonly, read_config_value_if_exists};
pub use crate::mangacon::crypto_utils::{
    aes128_cbc_decrypt_pkcs7, decrypt_copymanga_results, decrypt_mangacon_package_entry,
    lz_string_decompress_from_base64, unpack_dean_edwards_from_html,
};
pub use crate::mangacon::sources::{
    bz::{parse_mangabz_chapter_meta, parse_mangabz_manga_html},
    cp::{
        fetch_copymanga_recent_updates_feed, parse_copymanga_chapter_html,
        parse_copymanga_html_and_chapters, parse_copymanga_recent_updates_html,
    },
    dm5::{parse_dm5_chapter_meta, parse_dm5_manga_html},
    mhg::{
        fetch_manhuagui_recent_updates_feed, manhuagui_feed_tt_matches_existing,
        parse_manhuagui_chapter_html, parse_manhuagui_html, parse_manhuagui_recent_updates_html,
        try_fetch_manhuagui_recent_updates_feed,
    },
};

const DESKTOP_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedMangaVolume {
    pub key: String,
    pub title: String,
    pub already_downloaded: bool,
    pub already_queued: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedMangaSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub volumes: Vec<ParsedMangaVolume>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedMangaUrlResult {
    pub uri: String,
    pub source_key: String,
    pub source_label: String,
    pub manga_key: String,
    pub domain: Option<String>,
    pub canonical_url: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub location: String,
    pub authors: Vec<String>,
    pub finished: Option<bool>,
    pub cover_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_data_url: Option<String>,
    pub last_update: Option<String>,
    pub already_in_favorites: bool,
    pub existing_manga_id: Option<i64>,
    pub total_chapters: usize,
    pub downloaded_chapters: usize,
    pub sections: Vec<ParsedMangaSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedupe_match: Option<crate::mangacon::dedup_index::DedupeMatchInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub similar_matches: Vec<crate::mangacon::dedup_index::SimilarLibraryMatch>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MangaUrlTarget {
    pub source_key: String,
    pub manga_key: String,
    pub user_host: Option<String>,
    pub path_hint: Option<String>,
}

pub use crate::matcher::{default_domain_for_source, sanitize_windows_folder_name};
use crate::mangacon::sources::{
    detect_retired_source_url, dispatch_fetch_manga, dispatch_resolve_chapter_images,
    find_source_by_key, is_retired_source_key, match_url_across_sources, RETIRED_SOURCE_MESSAGE,
};

/// Extracts and identifies a supported manga source (`cp`, `mhg`, `dm5`, `bz`)
/// from a raw URL, text containing a URL, or `<prefix>:<key>` shorthand.
pub fn recognize_manga_url(input: &str) -> Result<MangaUrlTarget> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!("请输入漫画详情页网址（例如拷贝漫画、漫画柜、动漫屋、包子漫画）");
    }

    // Check `<prefix>:<key>` shorthand first (when not starting with http/https)
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        if let Some((prefix, rest)) = trimmed.split_once(':') {
            let prefix_lower = prefix.trim().to_ascii_lowercase();
            let key = rest.trim().trim_matches('/');
            if !key.is_empty() {
                if is_retired_source_key(&prefix_lower) {
                    bail!("{RETIRED_SOURCE_MESSAGE}");
                }
                if find_source_by_key(&prefix_lower).is_some() {
                    return Ok(MangaUrlTarget {
                        source_key: prefix_lower,
                        manga_key: key.to_string(),
                        user_host: None,
                        path_hint: None,
                    });
                }
            }
        }
    }

    let url_str = extract_url_token(trimmed).unwrap_or(trimmed);
    let normalized_url = if url_str.starts_with("http://") || url_str.starts_with("https://") {
        url_str.to_string()
    } else {
        format!("https://{url_str}")
    };

    let (host, path) = split_url_host_and_path(&normalized_url)
        .ok_or_else(|| anyhow!("无法解析输入的网址格式：{trimmed}"))?;

    if let Some(target) = match_url_across_sources(&host, &path) {
        return Ok(target);
    }

    if detect_retired_source_url(&host.to_ascii_lowercase(), &path).is_some() {
        bail!("{RETIRED_SOURCE_MESSAGE}");
    }

    bail!(
        "暂不支持该漫画网址或链接不是漫画详情页：{normalized_url}\n目前已支持：拷贝漫画 (copy20/copy4000)、漫画柜 (manhuagui)、动漫屋 (dm5)、包子漫画 (mangabz)"
    )
}

pub fn fetch_remote_manga_by_uri(
    uri: &str,
    custom_domain: Option<&str>,
    package_domains: &HashMap<String, String>,
) -> Result<ParsedMangaUrlResult> {
    let mut target = recognize_manga_url(uri)?;
    if let Some(d) = custom_domain.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        target.user_host = Some(d.to_string());
    }
    let canonical_domain = package_domains
        .get(&target.source_key)
        .cloned()
        .unwrap_or_else(|| default_domain_for_source(&target.source_key).to_string());

    dispatch_fetch_manga(&target, &canonical_domain)
}

pub fn fetch_and_parse_manga_url(
    url_input: &str,
    mangacon_database_path: Option<&Path>,
    library_database_path: Option<&Path>,
) -> Result<ParsedMangaUrlResult> {
    let active_extras = crate::mangacon::worker_state::get_active_extra_bookshelf_roots();
    fetch_and_parse_manga_url_with_extras(
        url_input,
        mangacon_database_path,
        library_database_path,
        &active_extras,
    )
}

pub fn fetch_and_parse_manga_url_with_extras(
    url_input: &str,
    mangacon_database_path: Option<&Path>,
    library_database_path: Option<&Path>,
    extra_roots: &[PathBuf],
) -> Result<ParsedMangaUrlResult> {
    let package_domains = mangacon_database_path
        .and_then(|path| read_package_domains_from_mangacon_db(path).ok())
        .unwrap_or_default();

    let mut parsed = fetch_remote_manga_by_uri(url_input, None, &package_domains)?;
    enrich_with_local_state_with_extras(
        &mut parsed,
        mangacon_database_path,
        library_database_path,
        extra_roots,
    );
    if parsed.cover_data_url.is_none() {
        if let Some(cover_url) = parsed.cover_url.as_deref() {
            parsed.cover_data_url =
                fetch_cover_data_url(cover_url, Some(parsed.canonical_url.as_str()));
        }
    }
    Ok(parsed)
}

/// Reads `<source>.meta` JSON files from `mc3_blobs WHERE name = 'package'` in `MangaCon.dat`
/// by decrypting each entry with MangaCon's 3-LFSR stream cipher.
pub fn read_package_domains_from_mangacon_db(
    database_path: &Path,
) -> Result<HashMap<String, String>> {
    if !database_path.is_file() {
        return Ok(HashMap::new());
    }
    let conn = open_mangacon_readonly(database_path)?;
    let blob: Option<Vec<u8>> = conn
        .query_row(
            "SELECT data FROM mc3_blobs WHERE name = 'package'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(blob) = blob else {
        return Ok(HashMap::new());
    };

    let mut archive = zip::ZipArchive::new(Cursor::new(blob))?;
    let mut domains = HashMap::new();
    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx)?;
        let name = entry.name().to_string();
        if !name.ends_with(".meta") {
            continue;
        }
        let prefix = name.trim_end_matches(".meta").to_string();
        let mut encrypted = Vec::new();
        entry.read_to_end(&mut encrypted)?;
        let decrypted = decrypt_mangacon_package_entry(&encrypted);
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&decrypted) {
            if let Some(domain) = val.get("domain").and_then(|v| v.as_str()) {
                let trimmed = domain.trim();
                if !trimmed.is_empty() {
                    domains.insert(prefix, trimmed.to_string());
                }
            }
        }
    }
    Ok(domains)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkProxyConfig {
    /// `"system"` (default), `"custom"`, or `"direct"`
    pub mode: String,
    /// Used when `mode == "custom"` (e.g. `"http://127.0.0.1:7897"` or `"socks5://127.0.0.1:10808"`)
    pub custom_url: String,
}

impl Default for NetworkProxyConfig {
    fn default() -> Self {
        Self {
            mode: "system".to_string(),
            custom_url: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProbeItem {
    pub key: String,
    pub label: String,
    pub host: String,
    pub reachable: bool,
    pub latency_ms: Option<u64>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkConnectivityReport {
    pub proxy_mode: String,
    pub custom_proxy_url: String,
    pub effective_proxy_url: Option<String>,
    pub egress_ip: Option<String>,
    pub egress_region: Option<String>,
    pub sources: Vec<SourceProbeItem>,
    pub diagnostic_hint: Option<String>,
}

type ProxyCacheSlot = Mutex<Option<(Instant, Option<String>)>>;
type SharedAgentSlot = Mutex<Option<(Option<String>, ureq::Agent)>>;
type ProxyConfigSlot = Mutex<Option<NetworkProxyConfig>>;

static SYSTEM_PROXY_CACHE: OnceLock<ProxyCacheSlot> = OnceLock::new();
static SHARED_HTTP_AGENT: OnceLock<SharedAgentSlot> = OnceLock::new();
static NETWORK_PROXY_CONFIG: OnceLock<ProxyConfigSlot> = OnceLock::new();

fn proxy_config_file_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("MangaShelf").join("network-proxy.json")
}

pub(crate) fn load_proxy_config_from_db_path(db_path: &Path) -> Option<NetworkProxyConfig> {
    if !db_path.is_file() {
        return None;
    }
    let conn = open_mangacon_readonly(db_path).ok()?;
    let raw_mode = read_config_value_if_exists(&conn, "network_proxy_mode")
        .ok()
        .flatten()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let raw_url = read_config_value_if_exists(&conn, "network_proxy_url")
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if raw_mode.is_none() && raw_url.is_none() {
        return None;
    }

    match raw_mode.as_deref() {
        Some("direct") => Some(NetworkProxyConfig {
            mode: "direct".to_string(),
            custom_url: String::new(),
        }),
        Some("custom") => {
            let cleaned = raw_url
                .as_deref()
                .and_then(normalize_proxy_url_string)
                .unwrap_or_default();
            if cleaned.is_empty() {
                None
            } else {
                Some(NetworkProxyConfig {
                    mode: "custom".to_string(),
                    custom_url: cleaned,
                })
            }
        }
        Some("system") => Some(NetworkProxyConfig {
            mode: "system".to_string(),
            custom_url: raw_url
                .as_deref()
                .and_then(normalize_proxy_url_string)
                .unwrap_or_default(),
        }),
        _ => {
            let cleaned = raw_url.as_deref().and_then(normalize_proxy_url_string)?;
            Some(NetworkProxyConfig {
                mode: "custom".to_string(),
                custom_url: cleaned,
            })
        }
    }
}

fn active_db_path_for_proxy_fallback() -> Option<PathBuf> {
    crate::mangacon::worker_state::get_active_library_database_path().or_else(|| {
        crate::mangacon::worker_state::get_active_bookshelf_root()
            .map(|root| crate::config::resolve_database_path(&root, None))
    })
}

pub fn get_network_proxy_config() -> NetworkProxyConfig {
    let slot = NETWORK_PROXY_CONFIG.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        if let Some(ref cfg) = *guard {
            return cfg.clone();
        }
        let path = proxy_config_file_path();
        if let Some(file_cfg) = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<NetworkProxyConfig>(&raw).ok())
        {
            *guard = Some(file_cfg.clone());
            return file_cfg;
        }
        // Fallback: inherit migrated legacy proxy settings from active bookshelf's `mc3_config`
        if let Some(db_path) = active_db_path_for_proxy_fallback() {
            if let Some(db_cfg) = load_proxy_config_from_db_path(&db_path) {
                return db_cfg;
            }
        }
        return NetworkProxyConfig::default();
    }
    NetworkProxyConfig::default()
}

pub fn normalize_proxy_url_string(raw: &str) -> Option<String> {
    let mut candidate = raw.trim();
    if candidate.is_empty() {
        return None;
    }
    if candidate.contains(';') || candidate.contains('=') {
        let mut chosen = None;
        for part in candidate.split(';') {
            let p = part.trim();
            if let Some(rest) = p.strip_prefix("https=").or_else(|| p.strip_prefix("http=")) {
                chosen = Some(("http", rest.trim()));
                break;
            } else if let Some(rest) = p.strip_prefix("socks=").or_else(|| p.strip_prefix("socks5=")) {
                chosen = Some(("socks5", rest.trim()));
                break;
            } else if chosen.is_none() && !p.is_empty() {
                chosen = Some(("http", p.split('=').next_back().unwrap_or(p).trim()));
            }
        }
        let (scheme, rest) = chosen?;
        let clean = rest
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .trim_start_matches("socks5h://")
            .trim_start_matches("socks5://")
            .trim_start_matches("socks://")
            .trim_matches('/');
        if clean.is_empty() {
            return None;
        }
        return Some(format!("{scheme}://{clean}"));
    }

    let mut scheme = "http";
    if let Some(rest) = candidate
        .strip_prefix("socks5h://")
        .or_else(|| candidate.strip_prefix("socks5://"))
        .or_else(|| candidate.strip_prefix("socks://"))
    {
        scheme = "socks5";
        candidate = rest.trim();
    } else if let Some(rest) = candidate
        .strip_prefix("http://")
        .or_else(|| candidate.strip_prefix("https://"))
    {
        scheme = "http";
        candidate = rest.trim();
    }
    let host_port = candidate.trim_matches('/');
    if host_port.is_empty() || !host_port.contains(':') {
        return None;
    }
    Some(format!("{scheme}://{host_port}"))
}

pub fn save_network_proxy_config(mode: &str, custom_url: &str) -> Result<NetworkProxyConfig> {
    let normalized_mode = match mode.trim().to_ascii_lowercase().as_str() {
        "custom" => "custom",
        "direct" => "direct",
        _ => "system",
    }
    .to_string();

    let cleaned_custom = if custom_url.trim().is_empty() {
        String::new()
    } else {
        normalize_proxy_url_string(custom_url).ok_or_else(|| {
            anyhow!(
                "代理地址格式无效，请输入如 http://127.0.0.1:7897 或 socks5://127.0.0.1:10808（包含主机与端口号）"
            )
        })?
    };

    if normalized_mode == "custom" && cleaned_custom.is_empty() {
        bail!("启用自定义代理时请填写本地代理地址（例如 http://127.0.0.1:7897）");
    }

    let next = NetworkProxyConfig {
        mode: normalized_mode,
        custom_url: cleaned_custom,
    };

    let path = proxy_config_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, serde_json::to_string_pretty(&next)?)?;

    let slot = NETWORK_PROXY_CONFIG.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(next.clone());
    }
    invalidate_http_proxy_cache();
    Ok(next)
}

pub fn invalidate_http_proxy_cache() {
    if let Some(slot) = NETWORK_PROXY_CONFIG.get() {
        if let Ok(mut guard) = slot.lock() {
            *guard = None;
        }
    }
    if let Some(slot) = SYSTEM_PROXY_CACHE.get() {
        if let Ok(mut guard) = slot.lock() {
            *guard = None;
        }
    }
    if let Some(slot) = SHARED_HTTP_AGENT.get() {
        if let Ok(mut guard) = slot.lock() {
            *guard = None;
        }
    }
    if let Some(slot) = FAST_SEARCH_HTTP_AGENT.get() {
        if let Ok(mut guard) = slot.lock() {
            *guard = None;
        }
    }
    if let Some(slot) = PAGE_METADATA_HTTP_AGENT.get() {
        if let Ok(mut guard) = slot.lock() {
            *guard = None;
        }
    }
    if let Some(slot) = IMAGE_DOWNLOAD_HTTP_AGENT.get() {
        if let Ok(mut guard) = slot.lock() {
            *guard = None;
        }
    }
}

pub fn resolve_system_proxy_url() -> Option<String> {
    let slot = SYSTEM_PROXY_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = slot.lock() {
        if let Some((checked_at, ref cached)) = *guard {
            if checked_at.elapsed() < Duration::from_secs(12) {
                return cached.clone();
            }
        }
    }
    let resolved = detect_effective_proxy_url_uncached();
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((Instant::now(), resolved.clone()));
    }
    resolved
}

fn detect_effective_proxy_url_uncached() -> Option<String> {
    let cfg = get_network_proxy_config();
    match cfg.mode.as_str() {
        "direct" => return None,
        "custom" => {
            return normalize_and_probe_proxy(&cfg.custom_url);
        }
        _ => {}
    }

    // In "system" mode on Windows, query HKCU Internet Settings in-process via RegGetValueW so toggling
    // Windows System Proxy (or switching to Clash TUN mode with ProxyEnable=0) takes microseconds and
    // spawns zero child processes while never being overridden by stale HTTPS_PROXY env vars.
    #[cfg(target_os = "windows")]
    {
        if let Some(reg_decision) = query_windows_system_proxy_in_process() {
            return reg_decision.and_then(|raw| normalize_and_probe_proxy(&raw));
        }
    }

    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(val) = std::env::var(key) {
            if let Some(normalized) = normalize_and_probe_proxy(&val) {
                return Some(normalized);
            }
        }
    }

    None
}

#[cfg(target_os = "windows")]
fn query_windows_system_proxy_in_process() -> Option<Option<String>> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };

    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\0"
        .encode_utf16()
        .collect();
    let enable_name: Vec<u16> = "ProxyEnable\0".encode_utf16().collect();
    let mut enable_val: u32 = 0;
    let mut enable_size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            enable_name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut enable_val as *mut u32 as *mut std::ffi::c_void,
            &mut enable_size,
        )
    };
    if status != 0 {
        return None;
    }
    if enable_val == 0 {
        // ProxyEnable is explicitly 0 -> respect Windows System Proxy being OFF (e.g. TUN mode)
        return Some(None);
    }

    let server_name: Vec<u16> = "ProxyServer\0".encode_utf16().collect();
    let mut buf = [0u16; 512];
    let mut buf_bytes = (buf.len() * std::mem::size_of::<u16>()) as u32;
    let server_status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            server_name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut buf_bytes,
        )
    };
    if server_status != 0 {
        return Some(None);
    }
    let u16_len = (buf_bytes as usize / 2).min(buf.len());
    let slice = &buf[..u16_len];
    let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let server_str = String::from_utf16_lossy(&slice[..nul_pos]).trim().to_string();
    if server_str.is_empty() {
        Some(None)
    } else {
        Some(Some(server_str))
    }
}

fn normalize_and_probe_proxy(raw: &str) -> Option<String> {
    let normalized = normalize_proxy_url_string(raw)?;
    let host_port = normalized
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(&normalized);
    let addr = host_port.to_socket_addrs().ok()?.next()?;
    TcpStream::connect_timeout(&addr, Duration::from_millis(250)).ok()?;
    Some(normalized)
}

pub(crate) fn is_healthy_http_probe_status(status: u16) -> bool {
    (200..400).contains(&status)
}

pub fn probe_manga_network_connectivity() -> NetworkConnectivityReport {
    invalidate_http_proxy_cache();
    let cfg = get_network_proxy_config();
    let effective_proxy = resolve_system_proxy_url();

    let build_probe_agent = || -> ureq::Agent {
        let mut b = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_millis(3200))
            .timeout_read(Duration::from_millis(4200))
            .user_agent(DESKTOP_USER_AGENT);
        if let Some(ref p) = effective_proxy {
            if let Ok(px) = ureq::Proxy::new(p) {
                b = b.proxy(px);
            }
        }
        b.build()
    };

    let mut egress_ip: Option<String> = None;
    let mut egress_region: Option<String> = None;
    let mut cp_item: Option<SourceProbeItem> = None;
    let mut mhg_web_item: Option<SourceProbeItem> = None;
    let mut mhg_cdn_item: Option<SourceProbeItem> = None;

    std::thread::scope(|scope| {
        let trace_h = scope.spawn(|| -> Option<(Option<String>, Option<String>)> {
            let agent = build_probe_agent();
            let resp = agent.get("https://1.1.1.1/cdn-cgi/trace").call().ok()?;
            let text = resp.into_string().ok()?;
            let mut ip = None;
            let mut loc = None;
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("ip=") {
                    ip = Some(v.trim().to_string());
                } else if let Some(v) = line.strip_prefix("loc=") {
                    loc = Some(v.trim().to_string());
                }
            }
            Some((ip, loc))
        });

        let cp_h = scope.spawn(|| -> SourceProbeItem {
            let agent = build_probe_agent();
            let mut last_detail = "连接超时".to_string();
            for host in ["www.copy20.com", "www.copy4000.com"] {
                let started = Instant::now();
                let url = format!("https://{host}/");
                match agent
                    .get(&url)
                    .set("Accept", "text/html,*/*;q=0.8")
                    .call()
                {
                    Ok(resp) if is_healthy_http_probe_status(resp.status()) => {
                        let ms = started.elapsed().as_millis() as u64;
                        return SourceProbeItem {
                            key: "cp".to_string(),
                            label: "拷贝漫画".to_string(),
                            host: host.to_string(),
                            reachable: true,
                            latency_ms: Some(ms),
                            detail: format!("连接正常 ({ms}ms)"),
                        };
                    }
                    Ok(resp) => {
                        last_detail = format!("HTTP {}", resp.status());
                    }
                    Err(ureq::Error::Status(code, _)) => {
                        last_detail = format!("HTTP {code}");
                    }
                    Err(ureq::Error::Transport(_)) => {
                        last_detail = "连接超时或握手失败".to_string();
                    }
                }
            }
            SourceProbeItem {
                key: "cp".to_string(),
                label: "拷贝漫画".to_string(),
                host: "www.copy20.com".to_string(),
                reachable: false,
                latency_ms: None,
                detail: last_detail,
            }
        });

        let mhg_web_h = scope.spawn(|| -> SourceProbeItem {
            let agent = build_probe_agent();
            let mut last_detail = "连接超时".to_string();
            for host in ["www.manhuagui.com", "tw.manhuagui.com"] {
                let started = Instant::now();
                let url = format!("https://{host}/update/d30.html");
                match agent
                    .get(&url)
                    .set("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
                    .set("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
                    .set("Referer", &format!("https://{host}/"))
                    .call()
                {
                    Ok(resp) => {
                        let ms = started.elapsed().as_millis() as u64;
                        let ok_body = resp
                            .into_string()
                            .map(|b| b.contains("/comic/"))
                            .unwrap_or(true);
                        if ok_body {
                            return SourceProbeItem {
                                key: "mhg_web".to_string(),
                                label: "漫画柜网页".to_string(),
                                host: host.to_string(),
                                reachable: true,
                                latency_ms: Some(ms),
                                detail: format!("连接正常 ({ms}ms)"),
                            };
                        }
                        last_detail = "返回页面异常（可能触发盾墙）".to_string();
                    }
                    Err(ureq::Error::Status(code, _)) => {
                        last_detail = format!("HTTP {code}");
                    }
                    Err(ureq::Error::Transport(_)) => {
                        // Both www.manhuagui.com and tw.manhuagui.com resolve to 107.189.8.124;
                        // if TLS handshake timed out on first host, don't double-wait on the same IP
                        last_detail = "TLS 握手超时（出口 IP 被拦截或未走代理）".to_string();
                        break;
                    }
                }
            }
            SourceProbeItem {
                key: "mhg_web".to_string(),
                label: "漫画柜网页".to_string(),
                host: "www.manhuagui.com".to_string(),
                reachable: false,
                latency_ms: None,
                detail: last_detail,
            }
        });

        let mhg_cdn_h = scope.spawn(|| -> SourceProbeItem {
            let agent = build_probe_agent();
            for host in ["i.hamreus.com", "eu.hamreus.com", "us.hamreus.com"] {
                let started = Instant::now();
                let url = format!("https://{host}/");
                match agent
                    .get(&url)
                    .set("Referer", "https://www.manhuagui.com/")
                    .call()
                {
                    // Root of hamreus CDN normally returns HTTP 403/404 once TLS handshake succeeds
                    Ok(_) | Err(ureq::Error::Status(_, _)) => {
                        let ms = started.elapsed().as_millis() as u64;
                        record_fastest_hamreus_host_from_url(&url);
                        return SourceProbeItem {
                            key: "mhg_cdn".to_string(),
                            label: "漫画柜图床".to_string(),
                            host: host.to_string(),
                            reachable: true,
                            latency_ms: Some(ms),
                            detail: format!("连接正常 ({ms}ms)"),
                        };
                    }
                    Err(ureq::Error::Transport(_)) => continue,
                }
            }
            SourceProbeItem {
                key: "mhg_cdn".to_string(),
                label: "漫画柜图床".to_string(),
                host: "i.hamreus.com".to_string(),
                reachable: false,
                latency_ms: None,
                detail: "TLS 握手超时".to_string(),
            }
        });

        if let Ok(Some((ip, loc))) = trace_h.join() {
            egress_ip = ip;
            egress_region = loc;
        }
        cp_item = cp_h.join().ok();
        mhg_web_item = mhg_web_h.join().ok();
        mhg_cdn_item = mhg_cdn_h.join().ok();
    });

    let mut sources = Vec::new();
    let cp_ok = cp_item.as_ref().is_some_and(|s| s.reachable);
    let mhg_web_ok = mhg_web_item.as_ref().is_some_and(|s| s.reachable);
    let mhg_cdn_ok = mhg_cdn_item.as_ref().is_some_and(|s| s.reachable);
    if let Some(s) = cp_item {
        sources.push(s);
    }
    if let Some(s) = mhg_web_item {
        sources.push(s);
    }
    if let Some(s) = mhg_cdn_item {
        sources.push(s);
    }

    if cp_ok {
        crate::mangacon::worker_state::remove_tripped_download_source("cp");
    }
    if mhg_web_ok {
        crate::mangacon::worker_state::remove_tripped_download_source("mhg");
        crate::mangacon::batch_bind::clear_batch_bind_site_warning();
        if crate::mangacon::worker_state::get_tripped_download_sources().is_empty() {
            if let Some(err) = crate::mangacon::worker_state::get_last_native_download_error() {
                if err.contains("漫画柜") {
                    crate::mangacon::worker_state::set_last_native_download_error(None);
                }
            }
        }
    }

    let diagnostic_hint = if mhg_web_ok && mhg_cdn_ok {
        None
    } else if cfg.mode == "custom" && effective_proxy.is_none() {
        Some(format!(
            "自定义代理地址 {} 当前端口未监听或无法连接，请检查代理软件本地端口是否正确开启。",
            cfg.custom_url
        ))
    } else if effective_proxy.is_none() {
        Some(
            "当前软件处于直连状态（未检测到开启的 Windows 系统代理）。若您的浏览器是通过代理扩展（如 SwitchyOmega / 浏览器插件）访问漫画柜，请在上方切为「自定义代理」并填入扩展使用的本地端口，或在 Clash 中开启「系统代理」。"
                .to_string(),
        )
    } else {
        let proxy_str = effective_proxy.as_deref().unwrap_or("");
        let ip_info = match (&egress_ip, &egress_region) {
            (Some(ip), Some(loc)) => format!("当前出口 IP：{ip} [{loc}]"),
            (Some(ip), None) => format!("当前出口 IP：{ip}"),
            _ => "未能获取出口 IP".to_string(),
        };
        Some(format!(
            "当前软件走代理 {proxy_str}（{ip_info}），但该线路连接漫画柜超时。浏览器能打开而软件失败通常有两种原因：① 浏览器装有独立科学上网/分流扩展（只接管浏览器自身，未走 {proxy_str}）——可将该工具的本地端口填到上方「自定义代理」；② 当前 Clash 节点（{ip_info}）被漫画柜防火墙屏蔽，或 Clash「规则」模式未将 manhuagui.com / hamreus.com 分流到可用节点——请在 Clash 中切换台湾/香港/日本/新加坡节点（或切为「全局」模式）后再点「检测连通性」。"
        ))
    };

    NetworkConnectivityReport {
        proxy_mode: cfg.mode,
        custom_proxy_url: cfg.custom_url,
        effective_proxy_url: effective_proxy,
        egress_ip,
        egress_region,
        sources,
        diagnostic_hint,
    }
}

pub fn build_proxy_aware_agent(connect_timeout: Duration, read_timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(connect_timeout)
        .timeout_read(read_timeout)
        .user_agent(DESKTOP_USER_AGENT);
    if let Some(proxy_url) = resolve_system_proxy_url() {
        if let Ok(proxy) = ureq::Proxy::new(&proxy_url) {
            builder = builder.proxy(proxy);
        }
    }
    builder.build()
}

pub fn shared_http_agent() -> ureq::Agent {
    let current_proxy = resolve_system_proxy_url();
    let slot = SHARED_HTTP_AGENT.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        if let Some((ref cached_proxy, ref agent)) = *guard {
            if *cached_proxy == current_proxy {
                return agent.clone();
            }
        }
        let agent = build_proxy_aware_agent(Duration::from_secs(8), Duration::from_secs(15));
        *guard = Some((current_proxy, agent.clone()));
        return agent;
    }
    build_proxy_aware_agent(Duration::from_secs(8), Duration::from_secs(15))
}

pub(crate) fn http_get_text(
    url: &str,
    referer: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> Result<String> {
    let agent = shared_http_agent();
    let mut req = agent
        .get(url)
        .set("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .set("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8");
    if let Some(r) = referer {
        req = req.set("Referer", r);
    }
    for &(k, v) in extra_headers {
        req = req.set(k, v);
    }
    let resp = req
        .call()
        .with_context(|| format!("请求漫画页面失败: {url}"))?;
    let body = resp
        .into_string()
        .with_context(|| format!("读取漫画页面内容失败: {url}"))?;
    Ok(body)
}

type CachedSearchAgent = Option<(Option<String>, ureq::Agent)>;

static FAST_SEARCH_HTTP_AGENT: OnceLock<Mutex<CachedSearchAgent>> = OnceLock::new();
static PAGE_METADATA_HTTP_AGENT: OnceLock<Mutex<CachedSearchAgent>> = OnceLock::new();
static IMAGE_DOWNLOAD_HTTP_AGENT: OnceLock<Mutex<CachedSearchAgent>> = OnceLock::new();

pub(crate) fn shared_image_http_agent() -> ureq::Agent {
    let current_proxy = resolve_system_proxy_url();
    let slot = IMAGE_DOWNLOAD_HTTP_AGENT.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        if let Some((ref cached_proxy, ref agent)) = *guard {
            if *cached_proxy == current_proxy {
                return agent.clone();
            }
        }
        let agent = build_proxy_aware_agent(Duration::from_secs(10), Duration::from_secs(25));
        *guard = Some((current_proxy, agent.clone()));
        return agent;
    }
    build_proxy_aware_agent(Duration::from_secs(10), Duration::from_secs(25))
}

pub fn fast_search_http_agent() -> ureq::Agent {
    let current_proxy = resolve_system_proxy_url();
    let slot = FAST_SEARCH_HTTP_AGENT.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        if let Some((ref cached_proxy, ref agent)) = *guard {
            if *cached_proxy == current_proxy {
                return agent.clone();
            }
        }
        let agent =
            build_proxy_aware_agent(Duration::from_millis(3000), Duration::from_millis(4500));
        *guard = Some((current_proxy, agent.clone()));
        return agent;
    }
    build_proxy_aware_agent(Duration::from_millis(3000), Duration::from_millis(4500))
}

pub fn page_metadata_http_agent() -> ureq::Agent {
    let current_proxy = resolve_system_proxy_url();
    let slot = PAGE_METADATA_HTTP_AGENT.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        if let Some((ref cached_proxy, ref agent)) = *guard {
            if *cached_proxy == current_proxy {
                return agent.clone();
            }
        }
        let agent =
            build_proxy_aware_agent(Duration::from_millis(6000), Duration::from_millis(10_000));
        *guard = Some((current_proxy, agent.clone()));
        return agent;
    }
    build_proxy_aware_agent(Duration::from_millis(6000), Duration::from_millis(10_000))
}

pub(crate) fn page_http_get_text_with_retry(
    url: &str,
    referer: Option<&str>,
    extra_headers: &[(&str, &str)],
    max_attempts: usize,
) -> Result<String> {
    let attempts = max_attempts.max(1);
    let mut last_err = None;
    for attempt in 0..attempts {
        match page_http_get_text(url, referer, extra_headers) {
            Ok(body) => return Ok(body),
            Err(err) => {
                let msg = format!("{err:#}");
                // Do not retry deterministic client errors (400/401/403/404/410)
                let non_retryable = msg.contains("status code 400")
                    || msg.contains("status code 401")
                    || msg.contains("status code 403")
                    || msg.contains("status code 404")
                    || msg.contains("status code 410");
                last_err = Some(err);
                if non_retryable || attempt + 1 >= attempts {
                    break;
                }
                std::thread::sleep(Duration::from_millis(450 * (attempt as u64 + 1)));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("请求漫画页面失败: {url}")))
}

pub(crate) fn page_http_get_text(
    url: &str,
    referer: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> Result<String> {
    let agent = page_metadata_http_agent();
    let mut req = agent
        .get(url)
        .set("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .set("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        .set("Upgrade-Insecure-Requests", "1")
        .set("Sec-Fetch-Dest", "document")
        .set("Sec-Fetch-Mode", "navigate")
        .set("Sec-Fetch-Site", if referer.is_some() { "same-origin" } else { "none" });
    if let Some(r) = referer {
        req = req.set("Referer", r);
    }
    for &(k, v) in extra_headers {
        req = req.set(k, v);
    }
    let resp = req
        .call()
        .with_context(|| format!("请求漫画页面超时或失败: {url}"))?;
    let body = resp
        .into_string()
        .with_context(|| format!("读取漫画页面内容失败: {url}"))?;
    Ok(body)
}

pub(crate) fn fast_http_get_text(
    url: &str,
    referer: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> Result<String> {
    let agent = fast_search_http_agent();
    let mut req = agent
        .get(url)
        .set("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .set("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8");
    if let Some(r) = referer {
        req = req.set("Referer", r);
    }
    for &(k, v) in extra_headers {
        req = req.set(k, v);
    }
    let resp = req
        .call()
        .with_context(|| format!("检索接口超时或连接失败: {url}"))?;
    let body = resp
        .into_string()
        .with_context(|| format!("读取检索响应失败: {url}"))?;
    Ok(body)
}

pub fn fetch_cover_bytes(cover_url: &str, referer: Option<&str>) -> Result<Vec<u8>> {
    let agent = shared_http_agent();
    let mut req = agent
        .get(cover_url)
        .set("Accept", "image/webp,image/apng,image/png,image/jpeg,*/*;q=0.8");
    if let Some(r) = referer {
        req = req.set("Referer", r);
    }
    let resp = req.call()?;
    let mut bytes = Vec::new();
    resp.into_reader().take(8 * 1024 * 1024).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn fetch_cover_data_url(cover_url: &str, referer: Option<&str>) -> Option<String> {
    let trimmed = cover_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let agent = fast_search_http_agent();
    let mut req = agent
        .get(trimmed)
        .set("Accept", "image/avif,image/webp,image/apng,image/*,*/*;q=0.8");
    if let Some(r) = referer {
        req = req.set("Referer", r);
    }
    let resp = req.call().ok()?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(4 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let ext = detect_valid_image_extension(&bytes)?;
    let mime = match ext {
        "webp" => "image/webp",
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        _ => return None,
    };
    Some(format!("data:{mime};base64,{}", encode_base64(&bytes)))
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

// Site-specific metadata, catalog, and recent-update parsers now live in `mangacon/sources/`.

// ============================================================================
// Dynamic Domain Helper & Hamreus Fastest CDN Node Memory
// ============================================================================

pub const HAMREUS_CDN_HOSTS: [&str; 3] = ["eu.hamreus.com", "i.hamreus.com", "us.hamreus.com"];
static PREFERRED_HAMREUS_HOST_IDX: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

pub fn preferred_hamreus_host_index() -> usize {
    PREFERRED_HAMREUS_HOST_IDX
        .load(std::sync::atomic::Ordering::Relaxed)
        .min(HAMREUS_CDN_HOSTS.len() - 1)
}

pub fn set_preferred_hamreus_host_index(idx: usize) {
    if idx < HAMREUS_CDN_HOSTS.len() {
        PREFERRED_HAMREUS_HOST_IDX.store(idx, std::sync::atomic::Ordering::Relaxed);
    }
}

pub fn record_fastest_hamreus_host_from_url(url: &str) {
    for (idx, host) in HAMREUS_CDN_HOSTS.iter().enumerate() {
        let prefix = format!("https://{host}/");
        if url.starts_with(&prefix) {
            set_preferred_hamreus_host_index(idx);
            return;
        }
    }
}

pub fn ordered_hamreus_candidate_urls(img_url: &str) -> Vec<(Option<usize>, String)> {
    let mut matched_rest: Option<&str> = None;
    for host in HAMREUS_CDN_HOSTS {
        let prefix = format!("https://{host}/");
        if let Some(rest) = img_url.strip_prefix(&prefix) {
            matched_rest = Some(rest);
            break;
        }
    }
    let Some(rest) = matched_rest else {
        return vec![(None, img_url.to_string())];
    };
    let pref = preferred_hamreus_host_index();
    let mut out = Vec::with_capacity(HAMREUS_CDN_HOSTS.len());
    for offset in 0..HAMREUS_CDN_HOSTS.len() {
        let idx = (pref + offset) % HAMREUS_CDN_HOSTS.len();
        out.push((Some(idx), format!("https://{}/{rest}", HAMREUS_CDN_HOSTS[idx])));
    }
    out
}

pub(crate) fn effective_site_domain(target: &MangaUrlTarget, canonical_domain: &str) -> String {
    target
        .user_host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let c = canonical_domain.trim();
            (!c.is_empty()).then_some(c)
        })
        .unwrap_or_else(|| default_domain_for_source(&target.source_key))
        .to_string()
}

// ============================================================================
// Local State Enrichment
// ============================================================================

#[cfg(test)]
fn enrich_with_local_state(
    parsed: &mut ParsedMangaUrlResult,
    mangacon_database_path: Option<&Path>,
    library_database_path: Option<&Path>,
) {
    enrich_with_local_state_with_extras(parsed, mangacon_database_path, library_database_path, &[]);
}

fn enrich_with_local_state_with_extras(
    parsed: &mut ParsedMangaUrlResult,
    mangacon_database_path: Option<&Path>,
    library_database_path: Option<&Path>,
    extra_roots: &[PathBuf],
) {
    let mut queued_keys = HashSet::new();
    let mut downloaded_titles = HashSet::new();
    let mut download_folder: Option<PathBuf> = None;

    if let Some(mc_path) = mangacon_database_path {
        if mc_path.is_file() {
            if let Ok(conn) = open_mangacon_readonly(mc_path) {
                download_folder = conn
                    .query_row(
                        "SELECT value FROM mc3_config WHERE key = 'download_folder'",
                        [],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    .map(PathBuf::from);

                if let Ok(Some((mid, existing_loc))) = conn
                    .query_row(
                        "SELECT rowid, location FROM mc3_mangas WHERE uri = ?1 OR location = ?2 LIMIT 1",
                        params![parsed.uri, parsed.location],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                    )
                    .optional()
                {
                    parsed.already_in_favorites = true;
                    parsed.existing_manga_id = Some(mid);
                    if !existing_loc.trim().is_empty() {
                        parsed.location = existing_loc;
                    }
                }

                if let Ok(mut stmt) = conn.prepare(
                    "SELECT vk FROM mc3_tasks WHERE mu = ?1 AND finished_tick IS NULL",
                ) {
                    if let Ok(rows) = stmt.query_map(params![parsed.uri], |row| row.get::<_, String>(0)) {
                        for vk in rows.flatten() {
                            queued_keys.insert(vk);
                        }
                    }
                }
            }
        }
    }

    // Check downloaded chapter folders and archive files on disk under `download_folder\<location>`
    if let Some(root) = download_folder {
        let manga_dir = root.join(&parsed.location);
        if let Ok(entries) = fs::read_dir(&manga_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let raw_name = entry.file_name().to_string_lossy().trim().to_string();
                if raw_name.is_empty()
                    || raw_name.starts_with('.')
                    || crate::bookshelf::is_transient_dir_name(&raw_name)
                {
                    continue;
                }
                if path.is_dir() {
                    if crate::mangacon::database::directory_contains_image(&path).unwrap_or(false) {
                        downloaded_titles.insert(raw_name.clone());
                        downloaded_titles.insert(sanitize_windows_folder_name(&raw_name));
                    }
                } else if crate::mangacon::chapter_units::is_valid_chapter_archive(&path) {
                    if let Some(stem) = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        downloaded_titles.insert(stem.to_string());
                        downloaded_titles.insert(sanitize_windows_folder_name(stem));
                    }
                }
            }
        }
    }

    // Also check library SQLite DB `chapters` if provided
    if let Some(lib_path) = library_database_path {
        if lib_path.is_file() {
            if let Ok(conn) = open_mangacon_readonly(lib_path) {
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT ch.title FROM chapters ch JOIN comics c ON c.id = ch.comic_id WHERE c.id = ?1 OR c.location = ?2",
                ) {
                    if let Ok(rows) = stmt.query_map(params![parsed.uri, parsed.location], |row| {
                        row.get::<_, String>(0)
                    }) {
                        for title in rows.flatten() {
                            downloaded_titles.insert(title.trim().to_string());
                        }
                    }
                }
            }
        }
    }

    let mut downloaded_count = 0usize;
    for section in &mut parsed.sections {
        for vol in &mut section.volumes {
            let sanitized_title = sanitize_windows_folder_name(&vol.title);
            if downloaded_titles.contains(vol.title.trim())
                || downloaded_titles.contains(&sanitized_title)
            {
                vol.already_downloaded = true;
                downloaded_count += 1;
            }
            if queued_keys.contains(&vol.key) {
                vol.already_queued = true;
            }
        }
    }
    parsed.downloaded_chapters = downloaded_count;

    let bookshelf_root = crate::mangacon::worker_state::get_active_bookshelf_root().or_else(|| {
        library_database_path.and_then(crate::mangacon::worker_state::infer_bookshelf_root_from_db_path)
    });
    let dedupe_index =
        crate::mangacon::dedup_index::LibraryDedupeIndex::get_or_load_cached_with_extras(
            mangacon_database_path,
            library_database_path,
            bookshelf_root.as_deref(),
            extra_roots,
        );
    let dedupe = dedupe_index.check(&parsed.uri, &parsed.name, &parsed.aliases, &parsed.authors);
    if dedupe.status != crate::mangacon::dedup_index::DedupeStatus::New {
        parsed.dedupe_match = Some(dedupe);
    }
    parsed.similar_matches = dedupe_index.find_similar_matches(
        &parsed.uri,
        &parsed.name,
        &parsed.aliases,
        &parsed.authors,
        5,
    );
}

// ============================================================================
// HTML & URL String Utilities
// ============================================================================

fn extract_url_token(input: &str) -> Option<&str> {
    if let Some(idx) = input.find("https://").or_else(|| input.find("http://")) {
        let rest = &input[idx..];
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '）' | ')'))
            .unwrap_or(rest.len());
        return Some(&rest[..end]);
    }
    None
}

fn split_url_host_and_path(url: &str) -> Option<(String, String)> {
    let without_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let without_frag = without_scheme.split('#').next().unwrap_or(without_scheme);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    if let Some((host, path)) = without_query.split_once('/') {
        if host.is_empty() {
            return None;
        }
        Some((host.to_string(), format!("/{path}")))
    } else {
        Some((without_query.to_string(), "/".to_string()))
    }
}

pub(crate) fn extract_between(haystack: &str, start_pat: &str, end_pat: &str) -> Option<String> {
    let start = haystack.find(start_pat)? + start_pat.len();
    let rest = &haystack[start..];
    let end = rest.find(end_pat)?;
    Some(rest[..end].to_string())
}

pub(crate) fn extract_tag_inner(html: &str, tag: &str) -> Option<String> {
    let open_prefix = format!("<{tag}");
    let start_tag = html.find(&open_prefix)?;
    let rest = &html[start_tag + open_prefix.len()..];
    let gt = rest.find('>')?;
    let content_start = &rest[gt + 1..];
    let close_tag = format!("</{tag}>");
    let end = content_start.find(&close_tag)?;
    Some(content_start[..end].to_string())
}

pub(crate) fn extract_input_value_by_id(html: &str, id: &str) -> Option<String> {
    let marker = format!("id=\"{id}\"");
    let pos = html.find(&marker)?;
    let tag_start = html[..pos].rfind('<')?;
    let tag_end = html[pos..].find('>')? + pos;
    let tag = &html[tag_start..=tag_end];
    extract_between(tag, "value=\"", "\"")
}

pub(crate) fn normalize_asset_url(raw: &str, page_url: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else if let Some((host, _)) = split_url_host_and_path(page_url) {
        if trimmed.starts_with('/') {
            format!("https://{host}{trimmed}")
        } else {
            format!("https://{host}/{trimmed}")
        }
    } else {
        trimmed.to_string()
    }
}

pub fn clean_html_text(raw: &str) -> String {
    let mut no_tags = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => no_tags.push(ch),
            _ => {}
        }
    }
    let decoded = decode_html_entities(&no_tags);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        if let Some(semi) = after_amp.find(';') {
            let entity = &after_amp[..semi];
            if entity.len() <= 12 {
                if let Some(decoded_ch) = resolve_html_entity(entity) {
                    out.push(decoded_ch);
                    rest = &after_amp[semi + 1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn resolve_html_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" | "#39" | "#039" => Some('\''),
        "nbsp" => Some(' '),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
        }
        _ if entity.starts_with('#') => entity[1..]
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32),
        _ => None,
    }
}

// ============================================================================
// Native Chapter Image Resolver & Parallel Downloader
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterImageBatch {
    pub images: Vec<String>,
    pub referer: String,
}

pub fn resolve_chapter_images(
    uri: &str,
    domain: Option<&str>,
    volume_key: &str,
    package_domains: &HashMap<String, String>,
) -> Result<ChapterImageBatch> {
    let (source_key, manga_key) = uri
        .split_once(':')
        .ok_or_else(|| anyhow!("无效的漫画 URI: {uri}"))?;
    let source_key = source_key.trim();
    let manga_key = manga_key.trim();
    let vk = volume_key.trim();

    let host = domain
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.contains("2025copy.com"))
        .map(|s| s.to_string())
        .or_else(|| package_domains.get(source_key).cloned())
        .unwrap_or_else(|| default_domain_for_source(source_key).to_string());

    dispatch_resolve_chapter_images(source_key, manga_key, &host, vk)
}

pub(crate) fn extract_js_var(html: &str, var_name: &str) -> Option<String> {
    for pat in [
        format!("var {var_name} = "),
        format!("var {var_name}="),
        format!("{var_name} = "),
        format!("{var_name}="),
    ] {
        if let Some(pos) = html.find(&pat) {
            let rest = html[pos + pat.len()..].trim_start();
            let end = rest.find([';', '\r', '\n'])?;
            let val = rest[..end].trim().trim_matches('\'').trim_matches('"');
            return Some(val.to_string());
        }
    }
    None
}

pub(crate) fn parse_eval_image_array(js: &str) -> Result<Vec<String>> {
    let unpacked = unpack_dean_edwards_from_html(js)?;
    let pix = extract_between(&unpacked, "var pix=\"", "\"")
        .or_else(|| extract_between(&unpacked, "var pix='", "'"))
        .unwrap_or_default();
    let cid = extract_between(&unpacked, "cid=", "&").unwrap_or_default();
    let key = extract_between(&unpacked, "key=", "'")
        .or_else(|| extract_between(&unpacked, "key=", "\""))
        .unwrap_or_default();

    let arr_block = extract_between(&unpacked, "[", "]").unwrap_or_default();
    let mut urls = Vec::new();
    for item in arr_block.split(',') {
        let clean = item.trim().trim_matches('"').trim_matches('\'').replace("\\/", "/");
        if clean.is_empty() {
            continue;
        }
        if clean.starts_with("http://") || clean.starts_with("https://") {
            urls.push(clean);
        } else if !pix.is_empty() {
            if !cid.is_empty() && !clean.contains('?') {
                urls.push(format!("{pix}{clean}?cid={cid}&key={key}"));
            } else {
                urls.push(format!("{pix}{clean}"));
            }
        }
    }
    Ok(urls)
}

pub(crate) fn encode_uri_preserve_slashes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len() + 16);
    let mut idx = 0usize;
    while idx < bytes.len() {
        let b = bytes[idx];
        // Preserve already percent-encoded sequences (`%XX`) so filenames from SMH.imgData.files
        // like `%E5%B0%BE%E9%A1%B5.jpg.webp` are never double-encoded into `%25E5...` (HTTP 404).
        if b == b'%'
            && idx + 2 < bytes.len()
            && bytes[idx + 1].is_ascii_hexdigit()
            && bytes[idx + 2].is_ascii_hexdigit()
        {
            out.push('%');
            out.push(bytes[idx + 1] as char);
            out.push(bytes[idx + 2] as char);
            idx += 3;
            continue;
        }
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'/' | b'-'
                    | b'_'
                    | b'.'
                    | b'~'
                    | b':'
                    | b'@'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
            )
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
        idx += 1;
    }
    out
}

pub(crate) fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub const CHAPTER_DOWNLOADING_SUFFIX: &str = ".downloading";

/// Computes the same-volume staging directory `<manga_dir>/<chapter>.downloading` for atomic
/// chapter downloads without mangling chapter names that contain dots (e.g. `第12.5话`).
pub fn chapter_staging_dir(target_dir: &Path) -> PathBuf {
    let Some(file_name) = target_dir.file_name() else {
        let mut os = target_dir.as_os_str().to_os_string();
        os.push(CHAPTER_DOWNLOADING_SUFFIX);
        return PathBuf::from(os);
    };
    let mut staged_name = file_name.to_os_string();
    staged_name.push(CHAPTER_DOWNLOADING_SUFFIX);
    match target_dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(staged_name),
        _ => PathBuf::from(staged_name),
    }
}

static MERGE_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Atomically promotes a fully completed `<chapter>.downloading` staging folder to the final
/// `<chapter>` folder (or merges newly downloaded pages into an existing folder and cleans up staging).
pub fn finalize_chapter_staging_dir(staging_dir: &Path, target_dir: &Path) -> Result<()> {
    if !staging_dir.is_dir() {
        return Ok(());
    }

    // Remove any leftover `.tmp` files from staging before promotion
    if let Ok(entries) = fs::read_dir(staging_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("tmp"))
            {
                let _ = fs::remove_file(path);
            }
        }
    }

    if !target_dir.exists() {
        fs::rename(staging_dir, target_dir).with_context(|| {
            format!(
                "原子重命名章节目录失败: {} -> {}",
                staging_dir.display(),
                target_dir.display()
            )
        })?;
        return Ok(());
    }

    if target_dir.is_dir() {
        let target_is_empty = fs::read_dir(target_dir)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if target_is_empty {
            let _ = fs::remove_dir(target_dir);
            if !target_dir.exists() {
                fs::rename(staging_dir, target_dir).with_context(|| {
                    format!(
                        "原子重命名章节目录失败: {} -> {}",
                        staging_dir.display(),
                        target_dir.display()
                    )
                })?;
                return Ok(());
            }
        }

        for entry in fs::read_dir(staging_dir)? {
            let entry = entry?;
            let src = entry.path();
            if !src.is_file() {
                continue;
            }
            let file_name = entry.file_name();
            let dst = target_dir.join(&file_name);
            // Prefer atomic direct rename (Windows MoveFileExW MOVEFILE_REPLACE_EXISTING) without
            // pre-deleting `dst`; only fall back to unique temp copy + atomic rename on failure.
            if fs::rename(&src, &dst).is_err() {
                let seq = MERGE_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let tmp_dst = target_dir.join(format!(
                    ".{}.{}.{seq}.tmp",
                    file_name.to_string_lossy(),
                    std::process::id()
                ));
                if let Err(err) = fs::copy(&src, &tmp_dst) {
                    let _ = fs::remove_file(&tmp_dst);
                    return Err(err.into());
                }
                if let Err(err) = fs::rename(&tmp_dst, &dst) {
                    let _ = fs::remove_file(&tmp_dst);
                    return Err(err.into());
                }
                let _ = fs::remove_file(&src);
            }
        }
        let _ = fs::remove_dir_all(staging_dir);
        return Ok(());
    }

    bail!("目标章节路径已被非目录文件占用: {}", target_dir.display())
}

/// Downloads all images in `batch` into `<target_dir>.downloading/` as `0001.{ext}`, `0002.{ext}`,
/// supporting resume from previously downloaded valid pages in the staging directory.
/// Atomically promotes `<target_dir>.downloading/` to `target_dir` ONLY when the entire chapter
/// succeeds (`failed_count == 0 && completed_count == total && completed_count > 0 && !should_stop()`).
/// Returns the number of failed images (`0` if the entire chapter succeeded).
pub fn download_chapter_images_to_folder(
    batch: &ChapterImageBatch,
    target_dir: &Path,
    webp_to_png: bool,
    should_stop: &(dyn Fn() -> bool + Sync),
    on_progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<usize> {
    download_chapter_images_to_folder_with_pack(
        batch,
        target_dir,
        webp_to_png,
        None,
        should_stop,
        on_progress,
    )
}

/// Same as `download_chapter_images_to_folder`, with optional lossless `.cbz` packing (`Stored` +
/// embedded `ComicInfo.xml`) when `pack_cbz_info` is `Some(...)`.
pub fn download_chapter_images_to_folder_with_pack(
    batch: &ChapterImageBatch,
    target_dir: &Path,
    webp_to_png: bool,
    pack_cbz_info: Option<&crate::comic_info::ComicInfoMetadata>,
    should_stop: &(dyn Fn() -> bool + Sync),
    on_progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<usize> {
    let active_db = crate::mangacon::worker_state::get_active_library_database_path();
    download_chapter_images_to_folder_with_pack_and_db(
        batch,
        target_dir,
        webp_to_png,
        pack_cbz_info,
        active_db.as_deref(),
        should_stop,
        on_progress,
    )
}

/// Variant of `download_chapter_images_to_folder_with_pack` that accepts an explicit `library_db_path`
/// so when `auto_pack_cbz` upgrades/repairs an existing loose-image directory `target_dir` into
/// `<chapter>.cbz`, the old loose directory is safely retired and `chapters.id` is migrated in SQLite.
pub fn download_chapter_images_to_folder_with_pack_and_db(
    batch: &ChapterImageBatch,
    target_dir: &Path,
    webp_to_png: bool,
    pack_cbz_info: Option<&crate::comic_info::ComicInfoMetadata>,
    library_db_path: Option<&Path>,
    should_stop: &(dyn Fn() -> bool + Sync),
    on_progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<usize> {
    download_chapter_images_with_fetcher_and_pack(
        batch,
        target_dir,
        webp_to_png,
        pack_cbz_info,
        library_db_path,
        should_stop,
        on_progress,
        &|img_url, referer, staging_dir, page_num, convert_webp| {
            let agent = shared_image_http_agent();
            fetch_and_save_single_page(&agent, img_url, referer, staging_dir, page_num, convert_webp)
        },
    )
}

#[cfg(test)]
fn download_chapter_images_with_fetcher<F>(
    batch: &ChapterImageBatch,
    target_dir: &Path,
    webp_to_png: bool,
    should_stop: &(dyn Fn() -> bool + Sync),
    on_progress: &(dyn Fn(usize, usize) + Sync),
    fetch_page: &F,
) -> Result<usize>
where
    F: Fn(&str, &str, &Path, usize, bool) -> Result<()> + Sync,
{
    download_chapter_images_with_fetcher_and_pack(
        batch,
        target_dir,
        webp_to_png,
        None,
        None,
        should_stop,
        on_progress,
        fetch_page,
    )
}

fn archive_repaired_loose_dir(target_dir: &Path, cbz_path: &Path) -> Result<()> {
    crate::archive_stream::evict_cached_zip_archives_under(target_dir);
    let root = crate::mangacon::worker_state::get_active_bookshelf_root()
        .filter(|root| crate::domain::path_is_under(target_dir, root))
        .or_else(|| target_dir.parent().and_then(Path::parent).map(Path::to_path_buf))
        .ok_or_else(|| anyhow!("无法确定回收目录所属书架"))?;
    let packed_trash = crate::mangacon::dedup_bind::resolve_dedup_trash_dir(&root)
        .join("packed-loose");
    fs::create_dir_all(&packed_trash)?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
    let seq = MERGE_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let recovery = packed_trash.join(format!("{stamp}-{}-{seq}", std::process::id()));
    // Reserve an exclusive destination and write the recovery record before moving any pages.
    fs::create_dir(&recovery)?;
    let dst = recovery.join("original");
    let manifest = recovery.join("manifest.json");
    let entry = serde_json::json!({
        "timestamp": stamp,
        "originalPath": target_dir.to_string_lossy(),
        "trashPath": dst.to_string_lossy(),
        "packedPath": cbz_path.to_string_lossy(),
    });
    let result = (|| -> Result<()> {
        let file = fs::File::create_new(&manifest)?;
        serde_json::to_writer(&file, &entry)?;
        file.sync_all()?;
        fs::rename(target_dir, &dst)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&manifest);
        let _ = fs::remove_dir(&recovery);
    }
    result
}

/// Migrates `chapters.id` (e.g. `<comic_id>::<rel>/<chapter>` -> `<comic_id>::<rel>/<chapter>.cbz`)
/// plus `comics.last_read_chapter_id`, `bookmarks.chapter_id`, and `reading_history.chapter_id`
/// inside an `IMMEDIATE` transaction when `auto_pack_cbz` replaces an existing loose directory.
pub(crate) fn migrate_packed_chapter_record_on_db(
    library_db_path: &Path,
    target_dir: &Path,
    cbz_path: &Path,
) -> Result<bool> {
    if !library_db_path.is_file() {
        bail!("书库数据库不可用 {}", library_db_path.display());
    }
    crate::mangacon::database::with_library_write_tx(library_db_path, |tx| {
        if !crate::mangacon::database::table_exists(tx, "chapters")? {
            return Ok(false);
        }
        let matches: Vec<(String, String, String)> = {
            let mut stmt = tx.prepare("SELECT id, comic_id, path FROM chapters")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut matching = Vec::new();
            for row in rows {
                let row = row?;
                if crate::domain::same_path(Path::new(&row.2), target_dir) {
                    matching.push(row);
                }
            }
            matching
        };

        if matches.is_empty() {
            return Ok(false);
        }

        let cbz_path_str = cbz_path.to_string_lossy().into_owned();
        let has_comics = crate::mangacon::database::table_exists(tx, "comics")?;
        let has_bookmarks = crate::mangacon::database::table_exists(tx, "bookmarks")?;
        let has_history = crate::mangacon::database::table_exists(tx, "reading_history")?;

        for (old_id, comic_id, _) in &matches {
            let new_id = if old_id.to_ascii_lowercase().ends_with(".cbz") {
                old_id.clone()
            } else {
                format!("{old_id}.cbz")
            };
            if new_id == *old_id {
                tx.execute(
                    "UPDATE chapters SET path = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2 AND comic_id = ?3",
                    params![cbz_path_str, old_id, comic_id],
                )?;
                continue;
            }
            // A conflicting chapter, bookmark or history row must abort the migration.
            tx.execute(
                "UPDATE chapters SET id = ?1, path = ?2, updated_at = CURRENT_TIMESTAMP WHERE id = ?3 AND comic_id = ?4",
                params![new_id, cbz_path_str, old_id, comic_id],
            )?;
            if has_comics {
                tx.execute(
                    "UPDATE comics SET last_read_chapter_id = ?1 WHERE id = ?2 AND last_read_chapter_id = ?3",
                    params![new_id, comic_id, old_id],
                )?;
            }
            if has_bookmarks {
                tx.execute(
                    "UPDATE bookmarks SET chapter_id = ?1 WHERE comic_id = ?2 AND chapter_id = ?3",
                    params![new_id, comic_id, old_id],
                )?;
            }
            if has_history {
                tx.execute(
                    "UPDATE reading_history SET chapter_id = ?1 WHERE comic_id = ?2 AND chapter_id = ?3",
                    params![new_id, comic_id, old_id],
                )?;
            }
        }

        Ok(true)
    })
}

fn pack_repaired_chapter(
    target_dir: &Path,
    staging_dir: &Path,
    total: usize,
    comic_info: &crate::comic_info::ComicInfoMetadata,
    library_db_path: Option<&Path>,
) -> Result<()> {
    let cbz_path = crate::archive_stream::chapter_cbz_path(target_dir);
    if cbz_path.try_exists()? {
        bail!("已保留同名文件 {}，未覆盖或清理原目录 {}", cbz_path.display(), target_dir.display());
    }
    let original = if target_dir.try_exists()? {
        let Some(pages) = crate::bookshelf::loose_page_snapshot(target_dir)? else {
            bail!("原章节含附件、子目录或链接，已保留 {}，补下载文件位于 {}",
                target_dir.display(), staging_dir.display());
        };
        for page in &pages {
            let dst = staging_dir.join(page.path.file_name().unwrap_or_default());
            if !dst.try_exists()? {
                fs::copy(&page.path, &dst)?;
            }
        }
        Some(pages)
    } else {
        None
    };
    let Some(staged) = crate::bookshelf::loose_page_snapshot(staging_dir)? else {
        bail!("暂存目录含附件、子目录或链接，已保留 {}", staging_dir.display());
    };
    if staged.len() < total || !(1..=total).all(|page| page_already_exists(staging_dir, page)) {
        bail!("暂存目录缺少完整章节图片，已保留 {}", staging_dir.display());
    }
    let packed = crate::archive_stream::pack_chapter_dir_to_cbz_atomic(
        staging_dir, &cbz_path, comic_info,
    )?;
    if packed != staged.len() || !crate::mangacon::chapter_units::is_valid_chapter_archive(&cbz_path) {
        bail!("封包校验异常，源文件和暂存目录均已保留 {}", cbz_path.display());
    }
    if let Some(pages) = original {
        if crate::bookshelf::loose_page_snapshot(target_dir)?.as_ref() != Some(&pages) {
            bail!("封包已完成，源目录有变化，已保留 {} 和 {}", cbz_path.display(), target_dir.display());
        }
        if let Some(db) = library_db_path {
            migrate_packed_chapter_record_on_db(db, target_dir, &cbz_path).with_context(|| {
                format!("封包已完成，阅读记录迁移待重试。已保留原目录 {} 和目标包 {}",
                    target_dir.display(), cbz_path.display())
            })?;
        }
        archive_repaired_loose_dir(target_dir, &cbz_path).with_context(|| {
            format!("封包已完成，原目录未移入回收区，待整理。已保留 {} 和 {}",
                target_dir.display(), cbz_path.display())
        })?;
    }

    // Never recursively delete an unexpected file added during a concurrent download.
    if crate::bookshelf::loose_page_snapshot(staging_dir)?.as_ref() != Some(&staged) {
        bail!("封包已完成，暂存目录有变化，待整理 {}", staging_dir.display());
    }
    for page in staged {
        fs::remove_file(page.path)?;
    }
    fs::remove_dir(staging_dir)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn download_chapter_images_with_fetcher_and_pack<F>(
    batch: &ChapterImageBatch,
    target_dir: &Path,
    webp_to_png: bool,
    pack_cbz_info: Option<&crate::comic_info::ComicInfoMetadata>,
    library_db_path: Option<&Path>,
    should_stop: &(dyn Fn() -> bool + Sync),
    on_progress: &(dyn Fn(usize, usize) + Sync),
    fetch_page: &F,
) -> Result<usize>
where
    F: Fn(&str, &str, &Path, usize, bool) -> Result<()> + Sync,
{
    use std::sync::atomic::{AtomicUsize, Ordering};

    if should_stop() {
        return Ok(0);
    }
    if batch.images.is_empty() {
        bail!("章节图片列表为空");
    }
    let staging_dir = chapter_staging_dir(target_dir);
    fs::create_dir_all(&staging_dir)
        .with_context(|| format!("创建章节暂存目录失败: {}", staging_dir.display()))?;

    let total = batch.images.len();
    let next_idx = AtomicUsize::new(0);
    let completed_count = AtomicUsize::new(0);
    let failed_count = AtomicUsize::new(0);
    let worker_count = total.clamp(1, 4);

    on_progress(0, total);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    if should_stop() {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::SeqCst);
                    if idx >= total {
                        break;
                    }
                    let page_num = idx + 1;
                    let img_url = &batch.images[idx];

                    if page_already_exists(&staging_dir, page_num)
                        || page_already_exists(target_dir, page_num)
                    {
                        let done = completed_count.fetch_add(1, Ordering::SeqCst) + 1;
                        on_progress(done, total);
                        continue;
                    }

                    let mut success = false;
                    let candidate_urls = ordered_hamreus_candidate_urls(img_url);
                    for attempt in 0..3 {
                        if should_stop() {
                            break;
                        }
                        if attempt > 0 {
                            std::thread::sleep(Duration::from_millis(350 * (attempt as u64)));
                        }
                        let (hamreus_idx, candidate_img_url) = candidate_urls
                            .get(attempt)
                            .or_else(|| candidate_urls.first())
                            .map(|(i, u)| (*i, u.as_str()))
                            .unwrap_or((None, img_url.as_str()));
                        match fetch_page(
                            candidate_img_url,
                            &batch.referer,
                            &staging_dir,
                            page_num,
                            webp_to_png,
                        ) {
                            Ok(()) => {
                                if let Some(host_idx) = hamreus_idx {
                                    set_preferred_hamreus_host_index(host_idx);
                                }
                                success = true;
                                break;
                            }
                            Err(_) => continue,
                        }
                    }

                    if success || page_already_exists(&staging_dir, page_num) {
                        let done = completed_count.fetch_add(1, Ordering::SeqCst) + 1;
                        on_progress(done, total);
                    } else if !should_stop() {
                        failed_count.fetch_add(1, Ordering::SeqCst);
                    }
                }
            });
        }
    });

    let failed = failed_count.load(Ordering::SeqCst);
    let completed = completed_count.load(Ordering::SeqCst);
    if !should_stop() && failed == 0 && completed == total && completed > 0 {
        if let Some(comic_info) = pack_cbz_info {
            pack_repaired_chapter(target_dir, &staging_dir, total, comic_info, library_db_path)?;
        } else {
            finalize_chapter_staging_dir(&staging_dir, target_dir)?;
        }
    }

    Ok(failed)
}

pub fn detect_valid_image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("png");
    }
    if bytes.len() >= 4 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpg");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some("gif");
    }
    if bytes.len() >= 26 && bytes.starts_with(b"BM") {
        return Some("bmp");
    }
    if bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis")
    {
        return Some("avif");
    }
    None
}

pub fn validate_downloaded_image_bytes(bytes: &[u8]) -> Result<&'static str> {
    let Some(ext) = detect_valid_image_extension(bytes) else {
        bail!(
            "远端返回的不是有效图片数据（可能触发图床防盗链或风控拦截，共 {} bytes）",
            bytes.len()
        );
    };
    if ext != "avif" {
        let reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .context("无法识别下载图片的编码格式")?;
        let (w, h) = reader
            .into_dimensions()
            .context("下载的图片帧头损坏或不完整")?;
        if w == 0 || h == 0 {
            bail!("下载的图片宽高异常 (0x0)");
        }
    }
    Ok(ext)
}

fn page_already_exists(target_dir: &Path, page_num: usize) -> bool {
    for ext in ["webp", "png", "jpg", "jpeg", "gif", "bmp", "avif"] {
        for stem in [format!("{page_num:04}"), format!("{page_num:03}")] {
            let p = target_dir.join(format!("{stem}.{ext}"));
            if let Ok(mut file) = fs::File::open(&p) {
                let mut head = [0u8; 32];
                if let Ok(read_len) = file.read(&mut head) {
                    if detect_valid_image_extension(&head[..read_len]).is_some() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn fetch_and_save_single_page(
    agent: &ureq::Agent,
    img_url: &str,
    referer: &str,
    target_dir: &Path,
    page_num: usize,
    webp_to_png: bool,
) -> Result<()> {
    let resp = agent
        .get(img_url)
        .set("Referer", referer)
        .set("Accept", "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8")
        .set("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        .call()?;

    let mut bytes = Vec::with_capacity(128 * 1024);
    resp.into_reader()
        .take(32 * 1024 * 1024)
        .read_to_end(&mut bytes)?;

    let ext = validate_downloaded_image_bytes(&bytes)?;

    if webp_to_png && ext == "webp" {
        let decoded = image::load_from_memory(&bytes)?;
        let final_path = target_dir.join(format!("{page_num:04}.png"));
        let tmp_path = target_dir.join(format!("{page_num:04}.png.tmp"));
        if let Err(err) = decoded.save_with_format(&tmp_path, image::ImageFormat::Png) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        if let Err(err) = fs::rename(&tmp_path, &final_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        return Ok(());
    }

    let final_path = target_dir.join(format!("{page_num:04}.{ext}"));
    let tmp_path = target_dir.join(format!("{page_num:04}.{ext}.tmp"));
    if let Err(err) = fs::write(&tmp_path, &bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_supported_urls_and_shorthands() {
        let cp = recognize_manga_url(
            "【推荐】https://www.2025copy.com/comic/duotianshijiangzuobudaowa 快看",
        )
        .expect("cp url");
        assert_eq!(cp.source_key, "cp");
        assert_eq!(cp.manga_key, "duotianshijiangzuobudaowa");

        let mhg = recognize_manga_url("https://www.manhuagui.com/comic/42335/").expect("mhg url");
        assert_eq!(mhg.source_key, "mhg");
        assert_eq!(mhg.manga_key, "42335");

        let dm5 =
            recognize_manga_url("https://www.dm5.com/manhua-wangzhedejidian/").expect("dm5 url");
        assert_eq!(dm5.source_key, "dm5");
        assert_eq!(dm5.manga_key, "wangzhedejidian");

        let bz = recognize_manga_url("https://www.mangabz.com/366bz/").expect("bz url");
        assert_eq!(bz.source_key, "bz");
        assert_eq!(bz.manga_key, "366");

        let short = recognize_manga_url("cp:haizeiwang").expect("shorthand");
        assert_eq!(short.source_key, "cp");
        assert_eq!(short.manga_key, "haizeiwang");
    }

    #[test]
    fn decompresses_lz_string_base64_correctly() {
        // Basic LZString.compressToBase64("<h4><span>单话</span></h4>")
        let encoded = "DwCwLAfMDOAOCGA7ChVZULvRwD0clU+CIA==";
        let decoded = lz_string_decompress_from_base64(encoded.trim()).expect("lzstring");
        assert_eq!(decoded, "<h4><span>单话</span></h4>");
    }

    #[test]
    fn parses_manhuagui_html_with_sections() {
        let html = r#"
            <html>
            <body>
                <div class="book-title"><h1>隐秘洞窟的深处</h1></div>
                <div class="hcover"><img src="//cf.mhgui.com/cpic/b/42335.jpg" /></div>
                <ul class="detail-list">
                    <li><span>漫画作者：<a href="/author/1">作者A</a></span></li>
                    <li><span>漫画状态：<span>连载中</span></span></li>
                </ul>
                <h4><span>单话</span></h4>
                <div class="chapter-list">
                    <ul>
                        <li><a href="/comic/42335/916268.html" title="第52.2话"><span>第52.2话</span></a></li>
                        <li><a href="/comic/42335/604705.html" title="第01话"><span>第01话</span></a></li>
                    </ul>
                </div>
            </body>
            </html>
        "#;
        let parsed =
            parse_manhuagui_html("42335", "https://www.manhuagui.com/comic/42335/", html)
                .expect("parse mhg");
        assert_eq!(parsed.uri, "mhg:42335");
        assert_eq!(parsed.name, "隐秘洞窟的深处");
        assert_eq!(parsed.authors, vec!["作者A"]);
        assert_eq!(parsed.finished, Some(false));
        assert_eq!(parsed.total_chapters, 2);
        assert_eq!(parsed.sections[0].name.as_deref(), Some("单话"));
        assert_eq!(parsed.sections[0].volumes[0].key, "916268");
        assert_eq!(parsed.sections[0].volumes[0].title, "第52.2话");
    }

    #[test]
    fn unpacks_dean_edwards_and_parses_manhuagui_chapter_html() {
        let html = r#"
            <script type="text/javascript">
            window["\x65\x76\x61\x6c"](function(p,a,c,k,e,d){return p;}('0.1({"2":"/3/4/5/","6":["7.8.9","%E5%B0%BE%E9%A1%B5.8.9"],"b":{"c":d,"e":"f"}}).g()',17,17,'SMH|imgData|path|ps3|61644|第01话|files|pic_1|jpg|webp|pic_2|sl|e|1794656860|m|token123|preInit'.split('|'),0,{}))
            </script>
        "#;
        let batch = parse_manhuagui_chapter_html(html, "https://www.manhuagui.com/comic/61644/")
            .expect("parse chapter html");
        assert_eq!(batch.images.len(), 2);
        assert_eq!(
            batch.images[0],
            "https://eu.hamreus.com/ps3/61644/%E7%AC%AC01%E8%AF%9D/pic_1.jpg.webp?e=1794656860&m=token123"
        );
        assert_eq!(
            batch.images[1],
            "https://eu.hamreus.com/ps3/61644/%E7%AC%AC01%E8%AF%9D/%E5%B0%BE%E9%A1%B5.jpg.webp?e=1794656860&m=token123"
        );
    }

    #[test]
    fn parses_manhuagui_and_copymanga_recent_updates_feeds() {
        let mhg_html = r#"
            <div class="latest-list">
                <ul>
                    <li>
                        <a class="cover" href="/comic/58932/" title="当代忍者">
                            <img src="//cf.mhgui.com/cpic/m/58932.jpg" alt="当代忍者" />
                            <span class="tt">更新至第07话</span>
                        </a>
                    </li>
                    <li>
                        <a class="cover" href="/comic/55243/" title="老鼠的初恋">
                            <span class="tt">更新至第120话 [完]</span>
                        </a>
                    </li>
                </ul>
            </div>
        "#;
        let mhg_map = parse_manhuagui_recent_updates_html(mhg_html);
        assert_eq!(
            mhg_map.get("mhg:58932").map(String::as_str),
            Some("更新至第07话")
        );
        assert_eq!(
            mhg_map.get("mhg:55243").map(String::as_str),
            Some("更新至第120话 [完]")
        );
        assert!(!manhuagui_feed_tt_matches_existing(
            "更新至第07话",
            &["第01话".to_string(), "第06话".to_string()]
        ));
        assert!(manhuagui_feed_tt_matches_existing(
            "更新至第07话",
            &["第01话".to_string(), "第07话".to_string()]
        ));
        assert!(manhuagui_feed_tt_matches_existing(
            "更新至第120话 [完]",
            &["第120话".to_string()]
        ));

        let cp_html = r#"
            <div class="exemptComic-box" list="[{&quot;path_word&quot;:&quot;wodexiaugui&quot;},{&quot;path_word&quot;:&quot;haizeiwang&quot;}]">
                <a href="/comic/duotianshijiangzuobudaowa">1</a>
            </div>
        "#;
        let cp_out = parse_copymanga_recent_updates_html(cp_html);
        assert!(cp_out.contains("cp:wodexiaugui"));
        assert!(cp_out.contains("cp:haizeiwang"));
        assert!(cp_out.contains("cp:duotianshijiangzuobudaowa"));

        let dnt_html = r#"<span id="dnt" style="display:none;" value="9"></span>"#;
        assert_eq!(crate::mangacon::sources::cp::extract_copymanga_dnt(dnt_html), "9");
    }

    #[test]
    fn normalizes_http_and_socks5_proxy_urls() {
        assert_eq!(
            normalize_proxy_url_string("127.0.0.1:7897").as_deref(),
            Some("http://127.0.0.1:7897")
        );
        assert_eq!(
            normalize_proxy_url_string("http://127.0.0.1:7897/").as_deref(),
            Some("http://127.0.0.1:7897")
        );
        assert_eq!(
            normalize_proxy_url_string("socks5://127.0.0.1:10808").as_deref(),
            Some("socks5://127.0.0.1:10808")
        );
        assert_eq!(
            normalize_proxy_url_string("socks5h://127.0.0.1:10808/").as_deref(),
            Some("socks5://127.0.0.1:10808")
        );
        assert_eq!(
            normalize_proxy_url_string("http=127.0.0.1:7897;https=127.0.0.1:7897").as_deref(),
            Some("http://127.0.0.1:7897")
        );
        assert_eq!(
            normalize_proxy_url_string("socks=127.0.0.1:1080").as_deref(),
            Some("socks5://127.0.0.1:1080")
        );
        assert_eq!(normalize_proxy_url_string("invalid_no_port"), None);
    }

    #[test]
    fn rejects_html_soft_blocks_and_accepts_tiny_valid_images() {
        let fake_html = b"<!DOCTYPE html><html><head><title>Just a moment...</title></head><body>Cloudflare WAF block padding....................................................................................................................................................................................................................................................................................................................................................................................................................................................</body></html>";
        assert!(fake_html.len() > 512);
        assert!(validate_downloaded_image_bytes(fake_html).is_err());

        // Create a tiny 1x1 lossless PNG (< 128 bytes) and verify it passes validation
        let mut tiny_png = Vec::new();
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut tiny_png), image::ImageFormat::Png)
            .expect("encode 1x1 png");
        assert!(tiny_png.len() < 128);
        assert_eq!(validate_downloaded_image_bytes(&tiny_png).unwrap(), "png");
    }

    #[test]
    fn feed_tt_matching_avoids_digit_and_split_chapter_false_positives() {
        let existing = vec![
            "第10话".to_string(),
            "第12话 前篇".to_string(),
            "第15话 决战开始".to_string(),
        ];
        assert!(!manhuagui_feed_tt_matches_existing("更新至1", &existing));
        assert!(!manhuagui_feed_tt_matches_existing("更新至：第12话", &existing));
        assert!(manhuagui_feed_tt_matches_existing("更新至：第15话", &existing));
        assert!(manhuagui_feed_tt_matches_existing("更新至：第10话", &existing));
    }

    #[test]
    fn decrypt_copymanga_handles_multibyte_utf8_without_panic() {
        let multibyte = "中文字符边界测试中文字符边界测试中文字符";
        assert!(decrypt_copymanga_results(multibyte, "0123456789abcdef").is_err());
    }

    #[test]
    fn atomic_chapter_download_stages_resumes_and_promotes_only_when_complete() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let temp = tempfile::tempdir().expect("tempdir");
        let manga_dir = temp.path().join("测试连载");
        let target_dir = manga_dir.join("第12.5话");
        let staging_dir = chapter_staging_dir(&target_dir);
        assert_eq!(
            staging_dir.file_name().and_then(|n| n.to_str()),
            Some("第12.5话.downloading")
        );

        let mut png_bytes = Vec::new();
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([20, 40, 60, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .expect("encode png");

        let batch = ChapterImageBatch {
            referer: "https://example.invalid/".to_string(),
            images: vec![
                "https://img.invalid/1.png".to_string(),
                "https://img.invalid/2.png".to_string(),
            ],
        };

        // 1. Partial failure: page 1 succeeds, page 2 fails -> MUST remain in `.downloading`, NOT promote
        let calls_p1 = AtomicUsize::new(0);
        let failed = download_chapter_images_with_fetcher(
            &batch,
            &target_dir,
            false,
            &|| false,
            &|_, _| {},
            &|_url, _ref, dir, page_num, _| {
                if page_num == 1 {
                    calls_p1.fetch_add(1, Ordering::SeqCst);
                    fs::write(dir.join("0001.png"), &png_bytes)?;
                    Ok(())
                } else {
                    bail!("simulated network failure on page 2")
                }
            },
        )
        .expect("partial download result");
        assert_eq!(failed, 1);
        assert!(
            !target_dir.exists(),
            "incomplete chapter must NOT be promoted to final chapter directory"
        );
        assert!(staging_dir.join("0001.png").is_file());
        assert!(
            !crate::mangacon::database::directory_contains_image(&staging_dir)
                .expect("check staging"),
            "directory_contains_image must NOT count `.downloading` as a complete chapter"
        );

        // 2. Resume after partial failure: page 1 is reused (0 fetch calls), page 2 succeeds -> atomic promote
        calls_p1.store(0, Ordering::SeqCst);
        let resumed_failed = download_chapter_images_with_fetcher(
            &batch,
            &target_dir,
            false,
            &|| false,
            &|_, _| {},
            &|_url, _ref, dir, page_num, _| {
                if page_num == 1 {
                    calls_p1.fetch_add(1, Ordering::SeqCst);
                }
                fs::write(dir.join(format!("{page_num:04}.png")), &png_bytes)?;
                Ok(())
            },
        )
        .expect("resumed download");
        assert_eq!(resumed_failed, 0);
        assert_eq!(
            calls_p1.load(Ordering::SeqCst),
            0,
            "page 1 already valid in .downloading must be reused on resume"
        );
        assert!(!staging_dir.exists(), "staging dir must be atomically renamed away");
        assert!(target_dir.join("0001.png").is_file());
        assert!(target_dir.join("0002.png").is_file());
        assert!(
            crate::mangacon::database::directory_contains_image(&target_dir)
                .expect("check final")
        );

        // 3. Stop/cancel mid-download MUST NOT promote partial `.downloading`
        let stop_target = manga_dir.join("第13话");
        let stop_staging = chapter_staging_dir(&stop_target);
        let stop_flag = AtomicBool::new(false);
        let stop_batch = ChapterImageBatch {
            referer: "https://example.invalid/".to_string(),
            images: vec![
                "https://img.invalid/1.png".to_string(),
                "https://img.invalid/2.png".to_string(),
                "https://img.invalid/3.png".to_string(),
            ],
        };
        let _ = download_chapter_images_with_fetcher(
            &stop_batch,
            &stop_target,
            false,
            &|| stop_flag.load(Ordering::SeqCst),
            &|_, _| {},
            &|_url, _ref, dir, page_num, _| {
                if page_num == 1 {
                    fs::write(dir.join("0001.png"), &png_bytes)?;
                    stop_flag.store(true, Ordering::SeqCst);
                    Ok(())
                } else {
                    stop_flag.store(true, Ordering::SeqCst);
                    bail!("stopped")
                }
            },
        )
        .expect("stopped download");
        assert!(
            !stop_target.exists(),
            "cancelled download must NOT promote partial chapter"
        );
        assert!(stop_staging.is_dir());

        // 4. Repair/merge into an already-existing legacy partial chapter directory
        let repair_target = manga_dir.join("第14话");
        fs::create_dir_all(&repair_target).expect("mkdir repair");
        fs::write(repair_target.join("0001.png"), &png_bytes).expect("seed p1");
        let repair_failed = download_chapter_images_with_fetcher(
            &batch,
            &repair_target,
            false,
            &|| false,
            &|_, _| {},
            &|_url, _ref, dir, page_num, _| {
                fs::write(dir.join(format!("{page_num:04}.png")), &png_bytes)?;
                Ok(())
            },
        )
        .expect("repair download");
        assert_eq!(repair_failed, 0);
        assert!(!chapter_staging_dir(&repair_target).exists());
        assert!(repair_target.join("0001.png").is_file());
        assert!(repair_target.join("0002.png").is_file());

        // 5. Already-stopped signal before start MUST NOT create staging directory
        let prestops_target = manga_dir.join("第15话");
        let prestops_staging = chapter_staging_dir(&prestops_target);
        let prestops_res = download_chapter_images_with_fetcher(
            &batch,
            &prestops_target,
            false,
            &|| true,
            &|_, _| {},
            &|_url, _ref, _dir, _page_num, _| bail!("must never be invoked when stopped"),
        )
        .expect("pre-stopped download");
        assert_eq!(prestops_res, 0);
        assert!(
            !prestops_staging.exists(),
            "must NOT create .downloading directory when stop is already requested"
        );
        assert!(!prestops_target.exists());

        // 6. finalize_chapter_staging_dir atomically replaces existing pages without removing untouched pages
        let merge_target = manga_dir.join("第16话");
        let merge_staging = chapter_staging_dir(&merge_target);
        fs::create_dir_all(&merge_target).expect("mkdir merge_target");
        fs::create_dir_all(&merge_staging).expect("mkdir merge_staging");
        fs::write(merge_target.join("0001.png"), b"old-p1").expect("old p1");
        fs::write(merge_target.join("0002.png"), b"keep-p2").expect("keep p2");
        fs::write(merge_staging.join("0001.png"), b"new-p1").expect("new p1");
        fs::write(merge_staging.join("0003.png"), b"new-p3").expect("new p3");

        finalize_chapter_staging_dir(&merge_staging, &merge_target).expect("merge finalize");
        assert!(!merge_staging.exists());
        assert_eq!(fs::read(merge_target.join("0001.png")).expect("r1"), b"new-p1");
        assert_eq!(fs::read(merge_target.join("0002.png")).expect("r2"), b"keep-p2");
        assert_eq!(fs::read(merge_target.join("0003.png")).expect("r3"), b"new-p3");
    }

    #[test]
    fn auto_pack_cbz_packs_completed_chapter_losslessly_and_skips_partial() {
        let temp = tempfile::tempdir().expect("tempdir");
        let manga_dir = temp.path().join("封包测试漫");
        let target_dir = manga_dir.join("第12.5话");
        let staging_dir = chapter_staging_dir(&target_dir);
        let expected_cbz = manga_dir.join("第12.5话.cbz");

        let png1 = b"\x89PNG\r\n\x1a\n0000000000000001".to_vec();
        let png2 = b"\x89PNG\r\n\x1a\n0000000000000002".to_vec();
        let batch = ChapterImageBatch {
            referer: "https://example.test/".to_string(),
            images: vec![
                "https://img.test/01.png".to_string(),
                "https://img.test/02.png".to_string(),
            ],
        };
        let meta = crate::comic_info::ComicInfoMetadata {
            series: Some("封包测试漫".to_string()),
            title: Some("第12.5话".to_string()),
            number: Some(12.5),
            writer: Some("测试作者".to_string()),
            tags: vec!["奇幻".to_string()],
            web: Some("cp:packtest".to_string()),
            page_count: None,
            manga_rtl: Some(true),
            status: None,
        };

        // 1. Partial failure MUST NOT pack CBZ; keeps `.downloading`
        let failed = download_chapter_images_with_fetcher_and_pack(
            &batch,
            &target_dir,
            false,
            Some(&meta),
            None,
            &|| false,
            &|_, _| {},
            &|_url, _ref, dir, page_num, _| {
                if page_num == 1 {
                    fs::write(dir.join("0001.png"), &png1)?;
                    Ok(())
                } else {
                    bail!("network fail on p2")
                }
            },
        )
        .expect("partial");
        assert_eq!(failed, 1);
        assert!(staging_dir.is_dir());
        assert!(!expected_cbz.exists(), "partial download must NOT create .cbz");

        // 2. Resume completion packs `<chapter>.cbz` atomically with Stored + ComicInfo.xml and removes `.downloading`
        let resumed = download_chapter_images_with_fetcher_and_pack(
            &batch,
            &target_dir,
            false,
            Some(&meta),
            None,
            &|| false,
            &|_, _| {},
            &|_url, _ref, dir, page_num, _| {
                if page_num == 2 {
                    fs::write(dir.join("0002.png"), &png2)?;
                    Ok(())
                } else {
                    bail!("page 1 already staged")
                }
            },
        )
        .expect("resumed pack");
        assert_eq!(resumed, 0);
        assert!(expected_cbz.is_file(), "completed chapter must create 第12.5话.cbz");
        assert!(!staging_dir.exists(), ".downloading must be removed after CBZ pack");
        assert!(!target_dir.exists(), "loose target dir must not be created when auto_pack_cbz is on");

        // Verify Stored compression, exact lossless bytes, and embedded ComicInfo.xml
        {
            let file = fs::File::open(&expected_cbz).expect("open cbz");
            let mut archive = zip::ZipArchive::new(file).expect("zip");
            let mut e1 = archive.by_name("0001.png").expect("e1");
            assert_eq!(e1.compression(), zip::CompressionMethod::Stored);
            let mut b1 = Vec::new();
            std::io::Read::read_to_end(&mut e1, &mut b1).expect("read e1");
            assert_eq!(b1, png1);
            drop(e1);

            let mut e2 = archive.by_name("0002.png").expect("e2");
            assert_eq!(e2.compression(), zip::CompressionMethod::Stored);
            let mut b2 = Vec::new();
            std::io::Read::read_to_end(&mut e2, &mut b2).expect("read e2");
            assert_eq!(b2, png2);
        }
        let info = crate::comic_info::read_comic_info_from_zip(&expected_cbz).expect("info");
        assert_eq!(info.series.as_deref(), Some("封包测试漫"));
        assert_eq!(info.title.as_deref(), Some("第12.5话"));
        assert_eq!(info.number, Some(12.5));
        assert_eq!(info.web.as_deref(), Some("cp:packtest"));
        assert_eq!(info.page_count, Some(2));
        assert_eq!(info.manga_rtl, Some(true));
    }

    #[test]
    fn enrich_with_local_state_recognizes_cbz_and_other_archive_chapters() {
        let temp = tempfile::tempdir().expect("tempdir");
        let shelf = temp.path().join("shelf");
        let manga_dir = shelf.join("测试作品");
        let valid_png = b"\x89PNG\r\n\x1a\n0000000000000001";
        fs::create_dir_all(manga_dir.join("第04话.downloading")).expect("mkdir dl");
        fs::write(manga_dir.join("第04话.downloading").join("0001.jpg"), b"img").expect("dl img");
        fs::create_dir_all(manga_dir.join("第05话")).expect("mkdir loose");
        fs::write(manga_dir.join("第05话").join("0001.jpg"), b"img").expect("loose img");
        crate::mangacon::chapter_units::write_test_zip_archive(
            &manga_dir.join("第01话.cbz"),
            &[("0001.png", valid_png)],
        );
        crate::mangacon::chapter_units::write_test_zip_archive(
            &manga_dir.join("第02话.epub"),
            &[("OEBPS/0001.png", valid_png)],
        );
        fs::write(manga_dir.join("第03话.cb7"), b"7z\xbc\xaf\x27\x1c\x00\x04").expect("cb7");
        // Truncated/corrupted CBZ must NOT be recognized as downloaded
        fs::write(manga_dir.join("第06话.cbz"), b"PK\x03\x04truncated").expect("bad cbz");

        let mc_db = temp.path().join("MangaCon.dat");
        {
            let conn = crate::mangacon::database::open_mangacon_write(&mc_db).expect("mc");
            conn.execute(
                "INSERT OR REPLACE INTO mc3_config(key, value) VALUES ('download_folder', ?1)",
                params![shelf.to_string_lossy().as_ref()],
            )
            .expect("cfg");
        }

        let mut parsed = ParsedMangaUrlResult {
            uri: "cp:test".to_string(),
            source_key: "cp".to_string(),
            source_label: "拷贝漫画".to_string(),
            manga_key: "test".to_string(),
            domain: None,
            canonical_url: "https://www.copy20.com/comic/test".to_string(),
            name: "测试作品".to_string(),
            aliases: Vec::new(),
            location: "测试作品".to_string(),
            authors: Vec::new(),
            finished: Some(false),
            cover_url: None,
            cover_data_url: None,
            last_update: None,
            already_in_favorites: false,
            existing_manga_id: None,
            total_chapters: 6,
            downloaded_chapters: 0,
            sections: vec![ParsedMangaSection {
                name: Some("默认".to_string()),
                volumes: (1..=6)
                    .map(|n| ParsedMangaVolume {
                        key: format!("v{n}"),
                        title: format!("第{n:02}话"),
                        already_downloaded: false,
                        already_queued: false,
                    })
                    .collect(),
            }],
            dedupe_match: None,
            similar_matches: Vec::new(),
        };

        enrich_with_local_state(&mut parsed, Some(&mc_db), None);
        let vols = &parsed.sections[0].volumes;
        assert!(vols[0].already_downloaded, "第01话.cbz must be recognized");
        assert!(vols[1].already_downloaded, "第02话.epub must be recognized");
        assert!(vols[2].already_downloaded, "第03话.cb7 must be recognized");
        assert!(!vols[3].already_downloaded, "第04话.downloading must NOT be recognized");
        assert!(vols[4].already_downloaded, "第05话/ loose folder must be recognized");
        assert!(!vols[5].already_downloaded, "第06话 missing must NOT be recognized");
        assert_eq!(parsed.downloaded_chapters, 4);
    }

    #[test]
    fn hamreus_fastest_node_memory_remembers_working_mirror_across_pages() {
        let temp = tempfile::tempdir().expect("tempdir");
        let target_dir = temp.path().join("mhg_chapter");
        set_preferred_hamreus_host_index(0); // Start with eu.hamreus.com

        let batch = ChapterImageBatch {
            referer: "https://www.manhuagui.com/comic/123/".to_string(),
            images: vec![
                "https://eu.hamreus.com/ps1/001.jpg.webp?e=1&m=a".to_string(),
                "https://eu.hamreus.com/ps1/002.jpg.webp?e=1&m=a".to_string(),
            ],
        };

        let seen_urls = std::sync::Mutex::new(Vec::<(usize, String)>::new());
        let failed = download_chapter_images_with_fetcher_and_pack(
            &batch,
            &target_dir,
            false,
            None,
            None,
            &|| false,
            &|_, _| {},
            &|url, _ref, dir, page_num, _| {
                seen_urls.lock().unwrap().push((page_num, url.to_string()));
                if url.starts_with("https://eu.hamreus.com/") {
                    bail!("simulated eu.hamreus.com timeout");
                }
                fs::write(dir.join(format!("{page_num:04}.jpg")), b"\xFF\xD8\xFF\xE0ok")?;
                Ok(())
            },
        )
        .expect("download with hamreus fallback");

        assert_eq!(failed, 0);
        assert_eq!(
            preferred_hamreus_host_index(),
            1,
            "working i.hamreus.com mirror (index 1) must be remembered"
        );
        let ordered = ordered_hamreus_candidate_urls("https://eu.hamreus.com/ps1/003.jpg");
        assert!(ordered[0].1.starts_with("https://i.hamreus.com/"));

        // Reset global preference for test isolation
        set_preferred_hamreus_host_index(0);
    }

    #[test]
    fn offline_fixtures_parse_core_sites_and_reject_retired_outer_sites_gracefully() {
        // 1. DM5 (`dm5`) with mirror domain `www.dm5.cn`
        let dm5_target =
            recognize_manga_url("https://www.dm5.cn/manhua-jinjidejuren/").expect("dm5 url");
        assert_eq!(effective_site_domain(&dm5_target, "www.dm5.com"), "www.dm5.cn");
        let dm5_html = r#"
            <div class="banner_detail_form">
              <img src="//cdn.dm5.cn/cover.jpg" />
              <div class="info"><p class="title">进击的巨人<span>完结</span></p><span class="tip">已完结</span></div>
            </div>
            <div>>已完结<</div>
            <ul id="detail-list-select-1">
              <li><a href="/m100234/">第01话<span>(45P)</span></a></li>
              <li><a href="/m100235/">第02话<span>(40P)</span></a></li>
            </ul>
        "#;
        let dm5 =
            parse_dm5_manga_html(dm5_html, &dm5_target.manga_key, "www.dm5.cn").expect("dm5 parse");
        assert_eq!(dm5.domain.as_deref(), Some("www.dm5.cn"));
        assert_eq!(dm5.canonical_url, "https://www.dm5.cn/manhua-jinjidejuren/");
        assert_eq!(dm5.name, "进击的巨人");
        assert_eq!(dm5.finished, Some(true));
        assert_eq!(dm5.total_chapters, 2);

        // 2. Mangabz (`bz`) with custom mirror `m.mangabz.com`
        let bz_target = recognize_manga_url("https://m.mangabz.com/9876bz/").expect("bz url");
        assert_eq!(
            effective_site_domain(&bz_target, "www.mangabz.com"),
            "m.mangabz.com"
        );
        let bz_html = r#"
            <img class="detail-info-cover" src="https://img.mangabz.com/9876.jpg" />
            <p class="detail-info-title">迷宫饭</p>
            <span>>连载中<</span>
            <a class="detail-list-form-item" href="/m55501/">第10话<span>(22P)</span></a>
            <a class="detail-list-form-item" href="/m55500/">第09话<span>(24P)</span></a>
        "#;
        let bz = parse_mangabz_manga_html(bz_html, &bz_target.manga_key, "m.mangabz.com")
            .expect("bz parse");
        assert_eq!(bz.domain.as_deref(), Some("m.mangabz.com"));
        assert_eq!(bz.name, "迷宫饭");
        assert_eq!(bz.finished, Some(false));
        assert_eq!(bz.total_chapters, 2);

        // 3. Retired outer sites (`1234`, `bato`, `nt`, `park`) return clear retirement notice
        for retired_input in [
            "https://www.wmh1234.com/comic/15892.html",
            "https://bato.si/title/123456/frieren",
            "https://www.natomanga.com/manga-oa952283",
            "https://mangapark.io/title/74763-en-chainsaw-man",
            "nt:oa952283",
            "park:74763-en-chainsaw-man",
            "bato:123456",
            "1234:15892",
        ] {
            let err = recognize_manga_url(retired_input).unwrap_err().to_string();
            assert_eq!(
                err, RETIRED_SOURCE_MESSAGE,
                "retired input `{retired_input}` must return friendly retirement notice"
            );
        }
    }

    #[test]
    fn copymanga_probe_only_accepts_2xx_and_3xx_statuses() {
        assert!(is_healthy_http_probe_status(200));
        assert!(is_healthy_http_probe_status(301));
        assert!(is_healthy_http_probe_status(302));
        assert!(!is_healthy_http_probe_status(403));
        assert!(!is_healthy_http_probe_status(404));
        assert!(!is_healthy_http_probe_status(500));
        assert!(!is_healthy_http_probe_status(522));
    }

    #[test]
    fn proxy_config_falls_back_to_mc3_config_in_library_db() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db_path = tmp.path().join("manga-library.sqlite");
        {
            let conn = crate::mangacon::database::open_mangacon_write(&db_path).expect("open db");
            conn.execute(
                "INSERT OR REPLACE INTO mc3_config(key, value) VALUES ('network_proxy_mode', 'custom')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO mc3_config(key, value) VALUES ('network_proxy_url', '127.0.0.1:7890')",
                [],
            )
            .unwrap();
        }
        let cfg = load_proxy_config_from_db_path(&db_path).expect("fallback proxy");
        assert_eq!(cfg.mode, "custom");
        assert_eq!(cfg.custom_url, "http://127.0.0.1:7890");
    }

    #[test]
    fn auto_pack_cbz_preserves_attachments_conflicting_archives_and_unmovable_originals() {
        let temp = tempfile::tempdir().unwrap();
        let shelf = temp.path().join("shelf");
        let dir = shelf.join("manga/01");
        let stage = chapter_staging_dir(&dir);
        let cbz = crate::archive_stream::chapter_cbz_path(&dir);
        let meta = crate::comic_info::ComicInfoMetadata::default();
        let png = b"\x89PNG\r\n\x1a\n0000000000000001";
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&stage).unwrap();
        fs::write(dir.join("0001.png"), png).unwrap();
        fs::write(dir.join("notes.txt"), b"preserve").unwrap();
        let err = pack_repaired_chapter(&dir, &stage, 1, &meta, None).unwrap_err();
        assert!(err.to_string().contains("附件"));
        assert_eq!(fs::read(dir.join("notes.txt")).unwrap(), b"preserve");
        assert!(!cbz.exists());
        fs::remove_file(dir.join("notes.txt")).unwrap();
        fs::write(&cbz, b"existing").unwrap();
        assert!(pack_repaired_chapter(&dir, &stage, 1, &meta, None).is_err());
        assert!(crate::archive_stream::pack_chapter_dir_to_cbz_atomic(&dir, &cbz, &meta).is_err());
        assert_eq!(fs::read(&cbz).unwrap(), b"existing");
        fs::remove_file(&cbz).unwrap();
        // A regular file prevents creating the recovery directory on any platform.
        fs::write(shelf.join(".manga-library"), b"blocked").unwrap();
        let err = pack_repaired_chapter(&dir, &stage, 1, &meta, None).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("待整理") && message.contains("01.cbz"));
        assert_eq!(fs::read(dir.join("0001.png")).unwrap(), png);
        assert!(crate::mangacon::chapter_units::is_valid_chapter_archive(&cbz));
    }

    #[test]
    fn auto_pack_cbz_rolls_back_all_db_changes_and_keeps_original_on_bookmark_failure() {
        let temp = tempfile::tempdir().unwrap();
        let shelf = temp.path().join("shelf");
        let db_path = temp.path().join("library.sqlite");
        let dir = shelf.join("manga/01");
        let stage = chapter_staging_dir(&dir);
        let cbz = crate::archive_stream::chapter_cbz_path(&dir);
        let png = b"\x89PNG\r\n\x1a\n0000000000000001";
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&stage).unwrap();
        fs::write(dir.join("0001.png"), png).unwrap();
        let scan = crate::library::scan_library(&shelf, Some(&db_path)).unwrap();
        let comic = &scan.comics[0].id;
        let old_id = format!("{comic}::01");
        let db = crate::db::LibraryDatabase::open(&db_path).unwrap();
        db.toggle_bookmark(comic, &old_id, "01", 0, Some("keep")).unwrap();
        db.connection().execute_batch(
            "CREATE TRIGGER block_update BEFORE UPDATE ON bookmarks
             BEGIN SELECT RAISE(ABORT, 'bookmark migration failed'); END;"
        ).unwrap();
        let err = pack_repaired_chapter(
            &dir, &stage, 1, &crate::comic_info::ComicInfoMetadata::default(), Some(&db_path),
        ).unwrap_err();
        assert!(err.to_string().contains("阅读记录迁移待重试"));
        assert_eq!(fs::read(dir.join("0001.png")).unwrap(), png);
        assert!(crate::mangacon::chapter_units::is_valid_chapter_archive(&cbz));
        assert_eq!(db.list_chapters_for_comic(comic).unwrap()[0].id, old_id);
        let bookmark: String = db.connection().query_row(
            "SELECT chapter_id FROM bookmarks WHERE note = 'keep'", [], |r| r.get(0)
        ).unwrap();
        assert_eq!(bookmark, old_id);
        crate::db::UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn auto_pack_cbz_repair_cleans_old_loose_dir_and_migrates_chapter_id() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let shelf = tmp.path().join("shelf");
        let manga_dir = shelf.join("补全封包测试");
        let target_dir = manga_dir.join("第05话");
        let expected_cbz = manga_dir.join("第05话.cbz");
        fs::create_dir_all(&target_dir).unwrap();

        let png1 = b"\x89PNG\r\n\x1a\n0000000000000001".to_vec();
        let png2 = b"\x89PNG\r\n\x1a\n0000000000000002".to_vec();
        // Existing partial loose chapter dir with page 1
        fs::write(target_dir.join("0001.png"), &png1).unwrap();

        let db_path = shelf.join("manga-library.sqlite");
        let db = crate::db::LibraryDatabase::open(&db_path).expect("open lib db");
        db.migrate().expect("migrate");
        let comic_id = "cp:repair_pack";
        let old_ch_id = format!("{comic_id}::第05话");
        db.connection()
            .execute(
                "INSERT INTO comics(id, name, location, source_uri, local_path, last_read_chapter_id) VALUES (?1, '补全封包测试', '补全封包测试', ?1, ?2, ?3)",
                params![comic_id, manga_dir.to_string_lossy().as_ref(), old_ch_id],
            )
            .unwrap();
        db.connection()
            .execute(
                "INSERT INTO chapters(id, comic_id, title, path, ordinal, page_count) VALUES (?1, ?2, '第05话', ?3, 5.0, 1)",
                params![old_ch_id, comic_id, target_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
        drop(db);

        let batch = ChapterImageBatch {
            referer: "https://example.test/".to_string(),
            images: vec![
                "https://img.test/1.png".to_string(),
                "https://img.test/2.png".to_string(),
            ],
        };
        let meta = crate::comic_info::ComicInfoMetadata {
            series: Some("补全封包测试".to_string()),
            title: Some("第05话".to_string()),
            number: Some(5.0),
            writer: None,
            tags: vec![],
            web: Some(comic_id.to_string()),
            page_count: None,
            manga_rtl: None,
            status: None,
        };

        let failed = download_chapter_images_with_fetcher_and_pack(
            &batch,
            &target_dir,
            false,
            Some(&meta),
            Some(&db_path),
            &|| false,
            &|_, _| {},
            &|_url, _ref, dir, page_num, _| {
                if page_num == 2 {
                    fs::write(dir.join("0002.png"), &png2)?;
                }
                Ok(())
            },
        )
        .expect("repair pack");
        assert_eq!(failed, 0);
        assert!(expected_cbz.is_file(), "packed CBZ must exist");
        assert!(
            !target_dir.exists(),
            "old loose target_dir must be archived after auto_pack_cbz"
        );
        let recovery_root = shelf.join(".manga-library/dedup-trash/packed-loose");
        let recovery = fs::read_dir(recovery_root).unwrap().next().unwrap().unwrap().path();
        assert_eq!(fs::read(recovery.join("original/0001.png")).unwrap(), png1);
        let manifest: serde_json::Value = serde_json::from_slice(
            &fs::read(recovery.join("manifest.json")).unwrap()
        ).unwrap();
        assert_eq!(manifest["originalPath"], target_dir.to_string_lossy().as_ref());
        assert_eq!(manifest["packedPath"], expected_cbz.to_string_lossy().as_ref());

        let conn = open_mangacon_readonly(&db_path).unwrap();
        let expected_new_id = format!("{comic_id}::第05话.cbz");
        let (ch_id, ch_path): (String, String) = conn
            .query_row(
                "SELECT id, path FROM chapters WHERE comic_id = ?1",
                params![comic_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(ch_id, expected_new_id);
        assert!(crate::domain::same_path(Path::new(&ch_path), &expected_cbz));
        let last_read: Option<String> = conn
            .query_row(
                "SELECT last_read_chapter_id FROM comics WHERE id = ?1",
                params![comic_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(last_read.as_deref(), Some(expected_new_id.as_str()));
    }
}
