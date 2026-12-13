//! Embedded LAN OPDS v1.2 catalog + responsive dark Web light-reader server.
//!
//! Zero external runtime dependencies: built directly on `std::net::TcpListener` with a
//! bounded worker pool, cooperative shutdown via `AtomicBool`, optional PIN authentication
//! (HTTP Basic Auth for OPDS clients + HttpOnly session cookie for mobile/tablet browsers),
//! and strict database-backed path authorization (zero arbitrary filesystem reads).

use crate::{
    archive_stream::{
        detect_image_mime_type, is_unc_or_device_path_str, list_chapter_page_metas_with_progress,
        parse_zip_page_token, percent_decode_uri_component, read_zip_entry_bytes,
    },
    bookshelf::{is_image_file, is_streaming_zip_archive},
    config::resolve_database_path,
    db::UnifiedDbPool,
    domain::{
        path_is_under, same_path, strip_windows_verbatim_path, Chapter, ChapterPageMeta, Comic, ComicCollection,
        LanServerConfig, LanServerStatus,
    },
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    hash::{Hash, Hasher},
    io::{BufWriter, Read, Seek, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const DEFAULT_LAN_PORT: u16 = 18765;
const LAN_WORKER_THREADS: usize = 8;
const LAN_QUEUE_CAPACITY: usize = 64;
const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 64 * 1024;
const MAX_INLINE_CBZ_STREAM_BYTES: u64 = 256 * 1024 * 1024;
const OPDS_PAGE_SIZE: usize = 50;
const AUTH_COOKIE_NAME: &str = "ms_lan_token";
const AUTH_SESSION_TTL_SECS: u64 = 90 * 24 * 60 * 60;
const AUTH_RATE_LIMIT_WINDOW_SECS: u64 = 60;
const AUTH_RATE_LIMIT_MAX_FAILURES: u32 = 5;
const AUTH_RATE_LIMIT_LOCKOUT_SECS: u64 = 60;
const AUTH_RATE_LIMIT_MAX_ENTRIES: usize = 2048;
const APP_ICON_PNG: &[u8] = include_bytes!("../icons/128x128@2x.png");

static GLOBAL_LAN_MANAGER: OnceLock<Mutex<GlobalLanState>> = OnceLock::new();
type LanProgressHook = Box<dyn Fn(&Path, &Comic, &str, u32) + Send + Sync>;
static LAN_PROGRESS_HOOK: OnceLock<LanProgressHook> = OnceLock::new();

pub fn register_lan_progress_hook(hook: impl Fn(&Path, &Comic, &str, u32) + Send + Sync + 'static) {
    let _ = LAN_PROGRESS_HOOK.set(Box::new(hook));
}

struct AuthFailureRecord {
    window_start: Instant,
    failures: u32,
    locked_until: Option<Instant>,
}

#[derive(Default)]
struct AuthRateLimiter {
    entries: Mutex<HashMap<IpAddr, AuthFailureRecord>>,
}

impl AuthRateLimiter {
    fn check_locked(&self, ip: IpAddr, now: Instant) -> Option<u64> {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let rec = guard.get(&ip)?;
        if let Some(until) = rec.locked_until {
            if until > now {
                return Some(until.saturating_duration_since(now).as_secs().max(1));
            }
            guard.remove(&ip);
        }
        None
    }

    fn record_failure(&self, ip: IpAddr, now: Instant) -> Option<u64> {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let window = Duration::from_secs(AUTH_RATE_LIMIT_WINDOW_SECS);
        let lockout = Duration::from_secs(AUTH_RATE_LIMIT_LOCKOUT_SECS);

        if guard.len() >= AUTH_RATE_LIMIT_MAX_ENTRIES && !guard.contains_key(&ip) {
            guard.retain(|_, rec| {
                rec.locked_until.is_some_and(|u| u > now)
                    || now.saturating_duration_since(rec.window_start) < window
            });
            if guard.len() >= AUTH_RATE_LIMIT_MAX_ENTRIES {
                if let Some(oldest_ip) = guard
                    .iter()
                    .min_by_key(|(_, rec)| rec.window_start)
                    .map(|(k, _)| *k)
                {
                    guard.remove(&oldest_ip);
                }
            }
        }

        let rec = guard.entry(ip).or_insert(AuthFailureRecord {
            window_start: now,
            failures: 0,
            locked_until: None,
        });

        if let Some(until) = rec.locked_until {
            if until > now {
                return Some(until.saturating_duration_since(now).as_secs().max(1));
            }
            rec.locked_until = None;
            rec.window_start = now;
            rec.failures = 0;
        } else if now.saturating_duration_since(rec.window_start) >= window {
            rec.window_start = now;
            rec.failures = 0;
        }

        rec.failures = rec.failures.saturating_add(1);
        if rec.failures >= AUTH_RATE_LIMIT_MAX_FAILURES {
            rec.locked_until = Some(now + lockout);
            return Some(AUTH_RATE_LIMIT_LOCKOUT_SECS);
        }
        None
    }

    fn record_success(&self, ip: IpAddr) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        guard.remove(&ip);
    }
}

#[derive(Default)]
struct GlobalLanState {
    instance: Option<LanServerInstance>,
    // Only an explicitly enabled server may resume after the new database is created.
    waiting_token: Option<String>,
    last_config: LanServerConfig,
    last_error: Option<String>,
    persisted_loaded: bool,
    configured_manually: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedLanServerState {
    config: LanServerConfig,
    #[serde(default)]
    bookshelf_root: Option<String>,
    #[serde(default)]
    extra_roots: Vec<String>,
    #[serde(default)]
    database_path: Option<String>,
    #[serde(default)]
    session_token: Option<String>,
    #[serde(default)]
    session_pin_digest: Option<String>,
    #[serde(default)]
    session_expires_at: Option<u64>,
}

fn lan_config_file_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("MangaShelf").join("lan-server.json")
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn pin_change_digest(pin: &str) -> String {
    format!("{:016x}:{}", crate::bookshelf::fnv1a64(pin.as_bytes()), pin.len())
}

fn is_valid_hex_session_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn load_persisted_lan_state_from(path: &Path) -> Option<PersistedLanServerState> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<PersistedLanServerState>(&raw).ok()
}

fn save_persisted_lan_state_to(path: &Path, state: &PersistedLanServerState) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(state) {
        let _ = fs::write(path, text);
    }
}

fn resolve_or_rotate_session_token(
    state: &mut PersistedLanServerState,
    clean_pin: Option<&str>,
    now_secs: u64,
) -> Result<String, String> {
    let desired_digest = clean_pin.map(pin_change_digest);
    let reusable = state
        .session_token
        .as_deref()
        .is_some_and(is_valid_hex_session_token)
        && state.session_pin_digest == desired_digest
        && state.session_expires_at.is_some_and(|exp| exp > now_secs);

    let token = if reusable {
        state.session_token.clone().unwrap_or_default()
    } else {
        generate_csprng_session_token()?
    };

    state.session_token = Some(token.clone());
    state.session_pin_digest = desired_digest;
    state.session_expires_at = Some(now_secs.saturating_add(AUTH_SESSION_TTL_SECS));
    Ok(token)
}

fn build_auth_cookie_header(session_token: &str) -> String {
    format!(
        "{AUTH_COOKIE_NAME}={session_token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={AUTH_SESSION_TTL_SECS}"
    )
}

fn discover_local_mdns_hostname() -> Option<String> {
    let raw = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let clean: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    if clean.is_empty() {
        None
    } else {
        Some(format!("{clean}.local"))
    }
}

fn global_lan_state() -> &'static Mutex<GlobalLanState> {
    GLOBAL_LAN_MANAGER.get_or_init(|| Mutex::new(GlobalLanState::default()))
}

#[derive(Clone)]
struct AuthorizedLanRoot {
    raw: PathBuf,
    canonical: PathBuf,
}

#[derive(Clone)]
struct LanRuntimeContext {
    db_path: PathBuf,
    bookshelf_root: PathBuf,
    allowed_roots: Vec<AuthorizedLanRoot>,
    pin: Option<String>,
    session_token: String,
    allow_progress_sync: bool,
    auth_rate_limiter: Arc<AuthRateLimiter>,
    catalog: Arc<Mutex<Option<Arc<LanCatalog>>>>,
    page_lists: Arc<Mutex<VecDeque<Arc<LanPageList>>>>,
}

// Index each sort order on demand. Queries and OPDS pages reuse the same
// immutable snapshot until a writer commits to this library.
#[derive(Default)]
struct LanCatalog {
    generation: u64,
    comics: Vec<Comic>,
    collections: Vec<ComicCollection>,
    updated: OnceLock<Vec<usize>>,
    recent: OnceLock<Vec<usize>>,
    title: OnceLock<Vec<usize>>,
    chapters: OnceLock<Vec<usize>>,
}

impl LanCatalog {
    fn order(&self, sort: &str) -> &[usize] {
        let cache = match sort {
            "recent" => &self.recent,
            "title" | "name" => &self.title,
            "chapters" => &self.chapters,
            _ => &self.updated,
        };
        cache.get_or_init(|| {
            let mut order: Vec<usize> = (0..self.comics.len()).collect();
            order.sort_by(|&i, &j| {
                let (a, b) = (&self.comics[i], &self.comics[j]);
                match sort {
                    "recent" => compare_comics_by_recent(a, b),
                    "title" | "name" => crate::bookshelf::natural_cmp_public(a.title(), b.title()),
                    "chapters" => b.chapter_count.cmp(&a.chapter_count)
                        .then_with(|| crate::bookshelf::natural_cmp_public(a.title(), b.title())),
                    _ => compare_comics_by_updated(a, b),
                }
            });
            order
        })
    }
}

struct LanChapter {
    title: String,
    path: PathBuf,
    read_progress_page: u32,
    fingerprint: Option<String>,
}

struct LanPageList {
    path: PathBuf,
    version: u64,
    metas: Vec<ChapterPageMeta>,
}

impl LanRuntimeContext {
    fn chapter(&self, comic_id: &str, chapter_id: &str) -> anyhow::Result<Option<LanChapter>> {
        self.pool().with_reader_conn(|db| {
            let mut stmt = db.prepare_cached(
                "SELECT title, path, read_progress_page, fingerprint FROM chapters
                    WHERE comic_id = ?1 AND id = ?2"
            )?;
            Ok(stmt.query_row([comic_id, chapter_id], |row| Ok(LanChapter {
                title: row.get(0)?,
                path: row.get::<_, String>(1)?.into(),
                read_progress_page: row.get(2)?,
                fingerprint: row.get(3)?,
            })).optional()?)
        })
    }

    fn page_list(&self, path: &Path, chapter: &LanChapter, opening: bool) -> anyhow::Result<Arc<LanPageList>> {
        let meta = fs::metadata(path)?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut hasher);
        chapter.fingerprint.hash(&mut hasher);
        meta.len().hash(&mut hasher);
        meta.modified().ok().hash(&mut hasher);
        let version = hasher.finish();
        // Revalidate loose files on chapter open, since editing a child in place
        // does not necessarily update its parent directory's timestamp.
        if !opening || meta.is_file() {
            let cache = self.page_lists.lock().unwrap_or_else(|err| err.into_inner());
            if let Some(hit) = cache.iter().find(|c| c.path == path && c.version == version) {
                return Ok(Arc::clone(hit));
            }
        }
        let metas = list_chapter_page_metas_with_progress(path, Some(&self.bookshelf_root), |_| {})?;
        let pages = Arc::new(LanPageList { path: path.to_owned(), version, metas });
        let mut cache = self.page_lists.lock().unwrap_or_else(|err| err.into_inner());
        cache.retain(|c| c.path != path);
        cache.push_front(Arc::clone(&pages));
        cache.truncate(12);
        Ok(pages)
    }

    fn catalog(&self) -> anyhow::Result<Arc<LanCatalog>> {
        let pool = self.pool();
        let mut slot = self.catalog.lock().unwrap_or_else(|err| err.into_inner());
        let generation = pool.generation();
        if let Some(cached) = slot.as_ref().filter(|c| c.generation == generation) {
            return Ok(Arc::clone(cached));
        }
        let catalog = pool.with_reader(|db| Ok(Arc::new(LanCatalog {
            generation,
            comics: db.list_comics()?,
            collections: db.list_collections()?,
            ..Default::default()
        })))?;
        *slot = Some(Arc::clone(&catalog));
        Ok(catalog)
    }

    fn is_pin_enabled(&self) -> bool {
        self.pin.as_deref().is_some_and(|p| !p.is_empty())
    }

    fn is_authorized(&self, req: &HttpRequest) -> bool {
        let Some(ref expected_pin) = self.pin else {
            return true;
        };
        if expected_pin.is_empty() {
            return true;
        }
        // 1. Cookie `ms_lan_token=<token>`
        if let Some(cookie_hdr) = req.header("cookie") {
            for part in cookie_hdr.split(';') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    if k.trim() == AUTH_COOKIE_NAME
                        && constant_time_eq(v.trim().as_bytes(), self.session_token.as_bytes())
                    {
                        return true;
                    }
                }
            }
        }
        // 2. Explicit PIN header `X-MangaShelf-Pin`
        if let Some(pin_hdr) = req.header("x-mangashelf-pin") {
            if constant_time_eq(pin_hdr.trim().as_bytes(), expected_pin.as_bytes()) {
                return true;
            }
        }
        // 3. Query `?token=<session_token>`
        if let Some(tok) = req.query_param("token") {
            if constant_time_eq(tok.trim().as_bytes(), self.session_token.as_bytes()) {
                return true;
            }
        }
        // 4. HTTP Basic Auth (standard for OPDS clients: Mihon / Panels / YACReader)
        if let Some(auth_hdr) = req.header("authorization") {
            if let Some(b64) = auth_hdr
                .trim()
                .strip_prefix("Basic ")
                .or_else(|| auth_hdr.trim().strip_prefix("basic "))
            {
                if let Some(decoded) = decode_base64(b64.trim()) {
                    if let Ok(cred) = String::from_utf8(decoded) {
                        if let Some((user, pass)) = cred.split_once(':') {
                            if constant_time_eq(pass.as_bytes(), expected_pin.as_bytes())
                                || (pass.is_empty()
                                    && constant_time_eq(user.as_bytes(), expected_pin.as_bytes()))
                            {
                                return true;
                            }
                        } else if constant_time_eq(cred.as_bytes(), expected_pin.as_bytes()) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn verify_path_under_allowed_roots(&self, candidate: &Path) -> Option<PathBuf> {
        let raw = candidate.to_string_lossy();
        let trimmed = raw.trim();
        if trimmed.is_empty() || is_unc_or_device_path_str(trimmed) {
            return None;
        }
        let stripped = strip_windows_verbatim_path(Path::new(trimmed));
        let lexically_ok = self.allowed_roots.iter().any(|root| {
            (path_is_under(&stripped, &root.raw) && !same_path(&stripped, &root.raw))
                || (path_is_under(&stripped, &root.canonical)
                    && !same_path(&stripped, &root.canonical))
        });
        if !lexically_ok {
            return None;
        }
        let canon = fs::canonicalize(&stripped)
            .ok()
            .map(|p| strip_windows_verbatim_path(&p))?;
        if is_unc_or_device_path_str(&canon.to_string_lossy()) {
            return None;
        }
        let canon_ok = self.allowed_roots.iter().any(|root| {
            path_is_under(&canon, &root.canonical) && !same_path(&canon, &root.canonical)
        });
        canon_ok.then_some(canon)
    }

    fn pool(&self) -> Arc<UnifiedDbPool> {
        UnifiedDbPool::for_db_path(&self.db_path)
    }
}

pub struct LanServerInstance {
    port: u16,
    pin: Option<String>,
    session_token: String,
    allow_progress_sync: bool,
    urls: Vec<String>,
    opds_urls: Vec<String>,
    db_path: PathBuf,
    allowed_roots: Vec<PathBuf>,
    stop_flag: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
    worker_threads: Vec<JoinHandle<()>>,
}

impl LanServerInstance {
    pub fn start(
        config: &LanServerConfig,
        bookshelf_root: &Path,
        extra_roots: &[PathBuf],
        database_path: Option<&Path>,
    ) -> Result<Self, String> {
        Self::start_with_session_token(
            "0.0.0.0",
            config,
            bookshelf_root,
            extra_roots,
            database_path,
            None,
        )
    }

    pub fn start_on_bind_addr(
        bind_ip: &str,
        config: &LanServerConfig,
        bookshelf_root: &Path,
        extra_roots: &[PathBuf],
        database_path: Option<&Path>,
    ) -> Result<Self, String> {
        Self::start_with_session_token(
            bind_ip,
            config,
            bookshelf_root,
            extra_roots,
            database_path,
            None,
        )
    }

    fn start_with_session_token(
        bind_ip: &str,
        config: &LanServerConfig,
        bookshelf_root: &Path,
        extra_roots: &[PathBuf],
        database_path: Option<&Path>,
        persisted_session_token: Option<String>,
    ) -> Result<Self, String> {
        if bookshelf_root.as_os_str().is_empty() || !bookshelf_root.is_dir() {
            return Err(format!("书架根目录不存在：{}", bookshelf_root.display()));
        }
        let db_path = resolve_database_path(bookshelf_root, database_path);
        if !db_path.is_file() {
            return Err(format!(
                "书库数据库尚未创建，请先扫描书架后再开启局域网服务：{}",
                db_path.display()
            ));
        }
        // Ensure DB schema is initialized before starting read pool
        let pool = UnifiedDbPool::for_db_path(&db_path);
        pool.ensure_migrated()
            .map_err(|err| format!("初始化书库数据库失败：{err}"))?;

        let mut allowed_roots: Vec<AuthorizedLanRoot> = Vec::new();
        for root in std::iter::once(bookshelf_root).chain(extra_roots.iter().map(PathBuf::as_path))
        {
            if !root.as_os_str().is_empty() && root.is_dir() {
                let raw_clean = strip_windows_verbatim_path(root);
                let canonical = fs::canonicalize(&raw_clean)
                    .map(|p| strip_windows_verbatim_path(&p))
                    .unwrap_or_else(|_| raw_clean.clone());
                if !allowed_roots
                    .iter()
                    .any(|r| same_path(&r.canonical, &canonical))
                {
                    allowed_roots.push(AuthorizedLanRoot {
                        raw: raw_clean,
                        canonical,
                    });
                }
            }
        }
        if allowed_roots.is_empty() {
            return Err("未找到有效的授权书架目录".to_string());
        }

        let bind_addr = format!("{bind_ip}:{}", config.port);
        let listener = TcpListener::bind(&bind_addr)
            .map_err(|err| format!("无法在 {bind_addr} 启动局域网服务（端口可能已被占用）：{err}"))?;
        let actual_port = listener
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(config.port);

        let clean_pin = config
            .pin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let session_token = match persisted_session_token {
            Some(tok) if is_valid_hex_session_token(&tok) => tok,
            _ => generate_csprng_session_token()?,
        };

        let instance_db_path = db_path.clone();
        let instance_allowed_roots: Vec<PathBuf> =
            allowed_roots.iter().map(|r| r.canonical.clone()).collect();
        let ctx = Arc::new(LanRuntimeContext {
            db_path,
            bookshelf_root: allowed_roots[0].canonical.clone(),
            allowed_roots,
            pin: clean_pin.clone(),
            session_token: session_token.clone(),
            allow_progress_sync: config.allow_progress_sync,
            auth_rate_limiter: Arc::new(AuthRateLimiter::default()),
            catalog: Arc::default(),
            page_lists: Arc::default(),
        });

        let stop_flag = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<TcpStream>(LAN_QUEUE_CAPACITY);
        let shared_rx = Arc::new(Mutex::new(rx));

        let mut worker_threads = Vec::with_capacity(LAN_WORKER_THREADS);
        for worker_idx in 0..LAN_WORKER_THREADS {
            let rx_clone = Arc::clone(&shared_rx);
            let ctx_clone = Arc::clone(&ctx);
            let stop_clone = Arc::clone(&stop_flag);
            let handle = std::thread::Builder::new()
                .name(format!("mangashelf-lan-{worker_idx}"))
                .spawn(move || loop {
                    if stop_clone.load(Ordering::Acquire) {
                        break;
                    }
                    let stream = {
                        let Ok(guard) = rx_clone.lock() else {
                            break;
                        };
                        match guard.recv() {
                            Ok(s) => s,
                            Err(_) => break,
                        }
                    };
                    if stop_clone.load(Ordering::Acquire) {
                        break;
                    }
                    handle_client_connection(stream, &ctx_clone);
                })
                .map_err(|err| format!("创建局域网服务工作线程失败：{err}"))?;
            worker_threads.push(handle);
        }

        let accept_stop = Arc::clone(&stop_flag);
        let accept_thread = std::thread::Builder::new()
            .name("mangashelf-lan-accept".to_string())
            .spawn(move || {
                let _ = listener.set_nonblocking(false);
                for incoming in listener.incoming() {
                    if accept_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(stream) = incoming else {
                        if accept_stop.load(Ordering::Acquire) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                        continue;
                    };
                    if accept_stop.load(Ordering::Acquire) {
                        break;
                    }
                    // Bounded try_send prevents thread/memory exhaustion under burst traffic
                    if tx.try_send(stream).is_err() {
                        // Queue full: drop connection cleanly
                    }
                }
                drop(tx);
            })
            .map_err(|err| format!("创建局域网服务监听线程失败：{err}"))?;

        let ips = if bind_ip == "127.0.0.1" {
            vec![Ipv4Addr::LOCALHOST]
        } else {
            discover_lan_ipv4_addresses()
        };
        let mut urls: Vec<String> = ips
            .iter()
            .map(|ip| format!("http://{ip}:{actual_port}"))
            .collect();
        let mut opds_urls: Vec<String> = ips
            .iter()
            .map(|ip| format!("http://{ip}:{actual_port}/opds"))
            .collect();
        if bind_ip != "127.0.0.1" {
            if let Some(mdns_host) = discover_local_mdns_hostname() {
                let web_url = format!("http://{mdns_host}:{actual_port}");
                let opds_url = format!("http://{mdns_host}:{actual_port}/opds");
                if !urls.contains(&web_url) {
                    urls.push(web_url);
                }
                if !opds_urls.contains(&opds_url) {
                    opds_urls.push(opds_url);
                }
            }
        }

        Ok(Self {
            port: actual_port,
            pin: clean_pin,
            session_token,
            allow_progress_sync: config.allow_progress_sync,
            urls,
            opds_urls,
            db_path: instance_db_path,
            allowed_roots: instance_allowed_roots,
            stop_flag,
            accept_thread: Some(accept_thread),
            worker_threads,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn status(&self) -> LanServerStatus {
        LanServerStatus {
            running: !self.stop_flag.load(Ordering::Acquire),
            waiting_for_library: false,
            port: self.port,
            pin_enabled: self.pin.is_some(),
            pin: self.pin.clone(),
            allow_progress_sync: self.allow_progress_sync,
            urls: self.urls.clone(),
            opds_urls: self.opds_urls.clone(),
            last_error: None,
        }
    }

    pub fn stop(&mut self) {
        if self.stop_flag.swap(true, Ordering::SeqCst) {
            return;
        }
        // Wake the blocking `TcpListener::accept` cleanly via a loopback connect
        let wake_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let _ = TcpStream::connect_timeout(&wake_addr, Duration::from_millis(200));
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        for worker in self.worker_threads.drain(..) {
            let _ = worker.join();
        }
    }
}

impl Drop for LanServerInstance {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn get_lan_server_status() -> LanServerStatus {
    let mut guard = global_lan_state()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if !guard.persisted_loaded && guard.instance.is_none() {
        guard.persisted_loaded = true;
        if let Some(saved) = load_persisted_lan_state_from(&lan_config_file_path()) {
            guard.last_config = saved.config;
        }
    }
    if let Some(ref instance) = guard.instance {
        return instance.status();
    }
    let pin = guard
        .last_config
        .pin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    LanServerStatus {
        running: false,
        waiting_for_library: guard.waiting_token.is_some(),
        port: if guard.last_config.port == 0 {
            DEFAULT_LAN_PORT
        } else {
            guard.last_config.port
        },
        pin_enabled: pin.is_some(),
        pin,
        allow_progress_sync: guard.last_config.allow_progress_sync,
        urls: Vec::new(),
        opds_urls: Vec::new(),
        last_error: guard.last_error.clone(),
    }
}

/// Stops the running LAN server during application shutdown WITHOUT clearing the persisted
/// `enabled` flag so the server automatically resumes on next launch / Windows boot.
pub fn shutdown_lan_server() {
    let mut guard = global_lan_state()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    guard.disable();
}

/// Restores persisted LAN server configuration on app startup and auto-starts the server
/// with its persisted 90-day session token when it was previously enabled.
pub fn auto_restore_lan_server_on_startup() {
    let config_path = lan_config_file_path();
    let mut guard = global_lan_state()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    // Startup runs on a background thread. A manual start/stop always wins.
    if guard.configured_manually {
        return;
    }
    guard.persisted_loaded = true;
    let Some(mut persisted) = load_persisted_lan_state_from(&config_path) else {
        return;
    };
    guard.last_config = persisted.config.clone();

    if !persisted.config.enabled || guard.instance.is_some() {
        return;
    }
    if persisted.config.port == 0 {
        persisted.config.port = DEFAULT_LAN_PORT;
    }

    let resolved_root = persisted
        .bookshelf_root
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(crate::mangacon::worker_state::get_active_bookshelf_root);
    let Some(root) = resolved_root else {
        return;
    };
    let extras: Vec<PathBuf> = persisted
        .extra_roots
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    let db_opt = persisted
        .database_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let clean_pin = persisted
        .config
        .pin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let token = match resolve_or_rotate_session_token(
        &mut persisted,
        clean_pin.as_deref(),
        unix_now_secs(),
    ) {
        Ok(tok) => tok,
        Err(err) => {
            guard.last_error = Some(err);
            return;
        }
    };
    save_persisted_lan_state_to(&config_path, &persisted);
    if !resolve_database_path(&root, db_opt.as_deref()).is_file() {
        guard.waiting_token = Some(token);
        guard.last_error = None;
        return;
    }

    match LanServerInstance::start_with_session_token(
        "0.0.0.0",
        &persisted.config,
        &root,
        &extras,
        db_opt.as_deref(),
        Some(token),
    ) {
        Ok(instance) => {
            guard.instance = Some(instance);
            guard.last_error = None;
        }
        Err(err) => {
            guard.last_error = Some(err);
        }
    }
}

pub fn stop_lan_server() -> LanServerStatus {
    let mut guard = global_lan_state()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    guard.disable();
    let config_path = lan_config_file_path();
    let mut persisted = load_persisted_lan_state_from(&config_path).unwrap_or(PersistedLanServerState {
        config: guard.last_config.clone(),
        bookshelf_root: None,
        extra_roots: Vec::new(),
        database_path: None,
        session_token: None,
        session_pin_digest: None,
        session_expires_at: None,
    });
    persisted.config = guard.last_config.clone();
    save_persisted_lan_state_to(&config_path, &persisted);

    let pin = guard
        .last_config
        .pin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    LanServerStatus {
        running: false,
        port: if guard.last_config.port == 0 {
            DEFAULT_LAN_PORT
        } else {
            guard.last_config.port
        },
        pin_enabled: pin.is_some(),
        pin,
        waiting_for_library: false,
        allow_progress_sync: guard.last_config.allow_progress_sync,
        urls: Vec::new(),
        opds_urls: Vec::new(),
        last_error: None,
    }
}

pub fn configure_lan_server(
    mut config: LanServerConfig,
    bookshelf_root: Option<&Path>,
    extra_roots: &[PathBuf],
    database_path: Option<&Path>,
) -> Result<LanServerStatus, String> {
    if config.port == 0 {
        config.port = DEFAULT_LAN_PORT;
    }
    let mut guard = global_lan_state()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    guard.persisted_loaded = true;

    guard.configured_manually = true;
    // Stop previous server before reconfiguring/restarting
    if let Some(mut prev) = guard.instance.take() {
        prev.stop();
    }
    guard.last_config = config.clone();
    guard.waiting_token = None;

    let config_path = lan_config_file_path();
    let mut persisted = load_persisted_lan_state_from(&config_path).unwrap_or(PersistedLanServerState {
        config: config.clone(),
        bookshelf_root: None,
        extra_roots: Vec::new(),
        database_path: None,
        session_token: None,
        session_pin_digest: None,
        session_expires_at: None,
    });
    persisted.config = config.clone();

    if !config.enabled {
        guard.last_error = None;
        save_persisted_lan_state_to(&config_path, &persisted);
        let pin = config
            .pin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Ok(LanServerStatus {
            running: false,
            port: config.port,
            waiting_for_library: false,
            pin_enabled: pin.is_some(),
            pin,
            allow_progress_sync: config.allow_progress_sync,
            urls: Vec::new(),
            opds_urls: Vec::new(),
            last_error: None,
        });
    }

    let resolved_root = bookshelf_root
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(crate::mangacon::worker_state::get_active_bookshelf_root)
        .or_else(|| {
            persisted
                .bookshelf_root
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .ok_or_else(|| "尚未打开书架，无法启动局域网服务".to_string())?;

    let clean_pin = config
        .pin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let session_token =
        resolve_or_rotate_session_token(&mut persisted, clean_pin.as_deref(), unix_now_secs())?;
    persisted.bookshelf_root = Some(resolved_root.to_string_lossy().to_string());
    persisted.extra_roots = extra_roots
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    persisted.database_path = database_path.map(|p| p.to_string_lossy().to_string());

    match LanServerInstance::start_with_session_token(
        "0.0.0.0",
        &config,
        &resolved_root,
        extra_roots,
        database_path,
        Some(session_token),
    ) {
        Ok(instance) => {
            let status = instance.status();
            guard.instance = Some(instance);
            guard.last_error = None;
            save_persisted_lan_state_to(&config_path, &persisted);
            Ok(status)
        }
        Err(err) => {
            guard.last_error = Some(err.clone());
            Err(err)
        }
    }
}

/// Hot-refreshes a running LAN OPDS/Web server when the active bookshelf root, `extra_roots`,
/// or library database path changes. No-op when the server is stopped or already serving the
/// exact same canonical roots and database.
pub fn refresh_lan_server_if_running(
    bookshelf_root: &Path,
    extra_roots: &[PathBuf],
    database_path: Option<&Path>,
) {
    if bookshelf_root.as_os_str().is_empty() || !bookshelf_root.is_dir() {
        return;
    }
    let next_db_path = resolve_database_path(bookshelf_root, database_path);
    let mut next_roots = Vec::new();
    for root in std::iter::once(bookshelf_root).chain(extra_roots.iter().map(PathBuf::as_path)) {
        if !root.as_os_str().is_empty() && root.is_dir() {
            let clean = fs::canonicalize(root)
                .map(|p| strip_windows_verbatim_path(&p))
                .unwrap_or_else(|_| strip_windows_verbatim_path(root));
            if !next_roots.iter().any(|existing: &PathBuf| same_path(existing, &clean)) {
                next_roots.push(clean);
            }
        }
    }

    let mut guard = global_lan_state()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    // A scan may finish after a later shelf switch. Never restore the old roots.
    use crate::mangacon::worker_state::{
        get_active_bookshelf_root, get_active_extra_bookshelf_roots, get_active_library_database_path,
    };
    if get_active_bookshelf_root().is_some_and(|root| !same_path(&root, bookshelf_root))
        || get_active_library_database_path().is_some_and(|db| !same_path(&db, &next_db_path))
        || get_active_extra_bookshelf_roots() != extra_roots
    {
        return;
    }
    guard.refresh(
        "0.0.0.0", &lan_config_file_path(), bookshelf_root, extra_roots, &next_db_path, &next_roots,
    );
}

impl GlobalLanState {
    fn disable(&mut self) {
        self.configured_manually = true;
        self.persisted_loaded = true;
        self.waiting_token = None;
        self.last_config.enabled = false;
        self.last_error = None;
        if let Some(mut instance) = self.instance.take() {
            instance.stop();
        }
    }

    fn refresh(
        &mut self,
        bind_ip: &str,
        config_path: &Path,
        bookshelf_root: &Path,
        extra_roots: &[PathBuf],
        next_db_path: &Path,
        next_roots: &[PathBuf],
    ) {
        if !self.last_config.enabled {
            return;
        }
        if let Some(active) = &self.instance {
            if same_path(&active.db_path, next_db_path)
                && active.allowed_roots.len() == next_roots.len()
                && active.allowed_roots.iter().zip(next_roots).all(|(a, b)| same_path(a, b))
                && next_db_path.is_file()
            {
                return;
            }
        }
        let token = if let Some(mut prev) = self.instance.take() {
            prev.stop();
            prev.session_token.clone()
        } else if let Some(token) = self.waiting_token.take() {
            token
        } else {
            return;
        };
        if let Some(mut saved) = load_persisted_lan_state_from(config_path) {
            saved.bookshelf_root = Some(bookshelf_root.to_string_lossy().into_owned());
            saved.extra_roots = extra_roots.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            saved.database_path = Some(next_db_path.to_string_lossy().into_owned());
            save_persisted_lan_state_to(config_path, &saved);
        }
        self.last_error = None;
        if !next_db_path.is_file() {
            self.waiting_token = Some(token);
            return;
        }
        match LanServerInstance::start_with_session_token(
            bind_ip,
            &self.last_config,
            bookshelf_root,
            extra_roots,
            Some(next_db_path),
            Some(token),
        ) {
            Ok(instance) => self.instance = Some(instance),
            Err(err) => self.last_error = Some(err),
        }
    }
}

/// Discovers local non-loopback IPv4 addresses via UDP route table lookup (zero packets sent).
pub fn discover_lan_ipv4_addresses() -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = Vec::new();
    for probe in [
        "192.168.1.1:80",
        "10.255.255.255:80",
        "172.16.0.1:80",
        "8.8.8.8:80",
    ] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                    let ip = *v4.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() && !ips.contains(&ip) {
                        ips.push(ip);
                    }
                }
            }
        }
    }
    // Prefer RFC1918 private LAN addresses first
    ips.sort_by_key(|ip| match ip.octets() {
        [192, 168, _, _] => 0u8,
        [10, _, _, _] => 1u8,
        [172, b, _, _] if (16..=31).contains(&b) => 2u8,
        _ => 3u8,
    });
    if ips.is_empty() {
        ips.push(Ipv4Addr::LOCALHOST);
    }
    ips
}

struct HttpRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl HttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }

    fn query_param(&self, key: &str) -> Option<&str> {
        self.query.get(key).map(String::as_str)
    }
}

enum HttpBody {
    Bytes(Vec<u8>),
    File(fs::File, u64),
    Head(Option<u64>),
}

struct HttpResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    extra_headers: Vec<(String, String)>,
    body: HttpBody,
}

impl HttpResponse {
    fn new(status: u16, reason: &'static str, content_type: &'static str, body: Vec<u8>) -> Self {
        Self {
            status,
            reason,
            content_type,
            extra_headers: Vec::new(),
            body: HttpBody::Bytes(body),
        }
    }

    fn download(content_type: &'static str, body: HttpBody) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type,
            extra_headers: Vec::new(),
            body,
        }.with_header("Cache-Control", "private, no-cache")
    }

    fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    fn ok_html(html: impl Into<Vec<u8>>) -> Self {
        Self::new(200, "OK", "text/html; charset=utf-8", html.into())
            .with_header("Cache-Control", "no-store")
    }

    fn ok_json<T: Serialize>(value: &T) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
        Self::new(200, "OK", "application/json; charset=utf-8", body)
            .with_header("Cache-Control", "no-store")
    }

    fn ok_opds(xml: String, kind: &str) -> Self {
        let ct = if kind == "navigation" {
            "application/atom+xml;profile=opds-catalog;kind=navigation;charset=utf-8"
        } else {
            "application/atom+xml;profile=opds-catalog;kind=acquisition;charset=utf-8"
        };
        Self::new(200, "OK", ct, xml.into_bytes()).with_header("Cache-Control", "no-cache")
    }

    fn error_json(status: u16, reason: &'static str, message: &str) -> Self {
        let body = serde_json::json!({ "error": message }).to_string();
        Self::new(status, reason, "application/json; charset=utf-8", body.into_bytes())
    }

    fn text(status: u16, reason: &'static str, msg: &str) -> Self {
        Self::new(status, reason, "text/plain; charset=utf-8", msg.as_bytes().to_vec())
    }
}

fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest, (u16, &'static str)> {
    let mut raw = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut chunk).map_err(|_| (400, "Bad Request"))?;
        if n == 0 {
            return Err((400, "Bad Request"));
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if raw.len() > MAX_HTTP_HEADER_BYTES {
            return Err((431, "Request Header Fields Too Large"));
        }
    };

    let header_str = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = header_str.split("\r\n");
    let request_line = lines.next().ok_or((400, "Bad Request"))?;
    let mut req_parts = request_line.split_whitespace();
    let method = req_parts.next().ok_or((400, "Bad Request"))?.to_uppercase();
    let raw_target = req_parts.next().ok_or((400, "Bad Request"))?;

    let (raw_path, raw_query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target, None),
    };
    let path = percent_decode_uri_component(raw_path);
    let mut query = HashMap::new();
    if let Some(q) = raw_query {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let key = percent_decode_uri_component(&k.replace('+', " "));
            let val = percent_decode_uri_component(&v.replace('+', " "));
            if !key.is_empty() {
                query.insert(key, val);
            }
        }
    }

    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY_BYTES {
        return Err((413, "Payload Too Large"));
    }

    let mut body = Vec::with_capacity(content_len);
    if raw.len() > header_end {
        let already = (raw.len() - header_end).min(content_len);
        body.extend_from_slice(&raw[header_end..header_end + already]);
    }
    while body.len() < content_len {
        let need = (content_len - body.len()).min(chunk.len());
        let n = stream
            .read(&mut chunk[..need])
            .map_err(|_| (400, "Bad Request"))?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }

    Ok(HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn write_http_response(stream: &mut TcpStream, resp: HttpResponse, head_only: bool) -> std::io::Result<()> {
    let size = match &resp.body {
        HttpBody::Bytes(bytes) => Some(bytes.len() as u64),
        HttpBody::File(_, len) => Some(*len),
        HttpBody::Head(len) => *len,
    };
    let mut header = Vec::with_capacity(384);
    write!(
        header,
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n",
        resp.status, resp.reason, resp.content_type
    )?;
    if let Some(len) = size {
        write!(header, "Content-Length: {len}\r\n")?;
    }
    for (k, v) in &resp.extra_headers {
        write!(header, "{k}: {v}\r\n")?;
    }
    header.extend_from_slice(b"\r\n");
    stream.write_all(&header)?;
    if !head_only {
        match resp.body {
            HttpBody::Bytes(bytes) => stream.write_all(&bytes)?,
            HttpBody::File(file, len) => {
                std::io::copy(&mut file.take(len), stream)?;
            }
            HttpBody::Head(_) => {}
        }
    }
    stream.flush()
}

fn handle_client_connection(mut stream: TcpStream, ctx: &LanRuntimeContext) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let peer_ip = stream
        .peer_addr()
        .map(|addr| addr.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

    let req = match read_http_request(&mut stream) {
        Ok(r) => r,
        Err((status, reason)) => {
            let resp = HttpResponse::text(status, reason, reason);
            let _ = write_http_response(&mut stream, resp, false);
            return;
        }
    };

    let head_only = req.method == "HEAD";
    let resp = dispatch_http_request(&req, ctx, peer_ip);
    let _ = write_http_response(&mut stream, resp, head_only);
}

fn req_has_auth_attempt(req: &HttpRequest) -> bool {
    if req
        .header("authorization")
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    if req
        .header("x-mangashelf-pin")
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    if req.query_param("token").is_some_and(|v| !v.trim().is_empty()) {
        return true;
    }
    if let Some(cookie_hdr) = req.header("cookie") {
        for part in cookie_hdr.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                if k.trim() == AUTH_COOKIE_NAME && !v.trim().is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

fn too_many_auth_requests_response(req: &HttpRequest, retry_after_secs: u64) -> HttpResponse {
    let retry_str = retry_after_secs.to_string();
    let msg = format!("认证失败次数过多，请等待 {retry_after_secs} 秒后重试");
    if req.path.starts_with("/api/")
        || req.path.starts_with("/media/")
        || req
            .header("accept")
            .is_some_and(|a| a.contains("application/json"))
    {
        return HttpResponse::error_json(429, "Too Many Requests", &msg)
            .with_header("Retry-After", retry_str);
    }
    if req.path == "/login" && req.method == "POST" {
        return HttpResponse::new(
            429,
            "Too Many Requests",
            "text/html; charset=utf-8",
            render_login_html(Some(&msg)).into_bytes(),
        )
        .with_header("Retry-After", retry_str);
    }
    HttpResponse::text(429, "Too Many Requests", "Too Many Requests")
        .with_header("Retry-After", retry_str)
}

fn dispatch_http_request(
    req: &HttpRequest,
    ctx: &LanRuntimeContext,
    peer_ip: IpAddr,
) -> HttpResponse {
    if !matches!(req.method.as_str(), "GET" | "HEAD" | "POST") {
        return HttpResponse::text(405, "Method Not Allowed", "Method Not Allowed");
    }

    // Public login/logout/manifest/icon routes
    if req.path == "/icon.png" || req.path == "/apple-touch-icon.png" || req.path == "/favicon.ico" {
        return HttpResponse::new(200, "OK", "image/png", APP_ICON_PNG.to_vec())
            .with_header("Cache-Control", "public, max-age=86400");
    }
    if req.path == "/manifest.json" {
        return HttpResponse::new(
            200,
            "OK",
            "application/manifest+json; charset=utf-8",
            r##"{"name":"MangaShelf 局域网书架","short_name":"MangaShelf","start_url":"/","display":"standalone","background_color":"#0d1016","theme_color":"#0d1016","icons":[{"src":"/icon.png","sizes":"256x256","type":"image/png","purpose":"any maskable"}]}"##
                .as_bytes()
                .to_vec(),
        )
        .with_header("Cache-Control", "public, max-age=3600");
    }
    if req.path == "/login" {
        return handle_login_route(req, ctx, peer_ip);
    }
    if req.path == "/logout" {
        return HttpResponse::new(302, "Found", "text/plain; charset=utf-8", Vec::new())
            .with_header(
                "Set-Cookie",
                format!("{AUTH_COOKIE_NAME}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
            )
            .with_header("Location", "/login");
    }

    // Enforce optional PIN auth + per-IP brute-force lockout on all catalog/API/media/SPA routes
    if ctx.is_pin_enabled() {
        let now = Instant::now();
        if let Some(retry_after) = ctx.auth_rate_limiter.check_locked(peer_ip, now) {
            return too_many_auth_requests_response(req, retry_after);
        }
        if ctx.is_authorized(req) {
            ctx.auth_rate_limiter.record_success(peer_ip);
        } else {
            if req_has_auth_attempt(req) {
                if let Some(retry_after) = ctx.auth_rate_limiter.record_failure(peer_ip, now) {
                    return too_many_auth_requests_response(req, retry_after);
                }
            }
            if req.path.starts_with("/opds") {
                return HttpResponse::text(401, "Unauthorized", "PIN required for MangaShelf OPDS")
                    .with_header(
                        "WWW-Authenticate",
                        "Basic realm=\"MangaShelf OPDS\", charset=\"UTF-8\"",
                    );
            }
            if req.path.starts_with("/api/") || req.path.starts_with("/media/") {
                return HttpResponse::error_json(401, "Unauthorized", "需要输入 PIN 码验证访问权限");
            }
            return HttpResponse::ok_html(render_login_html(None));
        }
    }

    // Web SPA
    if req.path == "/" || req.path == "/index.html" {
        let resp = HttpResponse::ok_html(render_web_reader_spa_html(ctx));
        return if ctx.is_pin_enabled() {
            resp.with_header("Set-Cookie", build_auth_cookie_header(&ctx.session_token))
        } else {
            resp
        };
    }

    // OPDS v1.2 endpoints
    if req.path == "/opds" || req.path == "/opds/" {
        return handle_opds_root();
    }
    if req.path == "/opds/opensearch.xml" {
        return handle_opds_opensearch();
    }
    if req.path == "/opds/recent" {
        return handle_opds_recent(ctx);
    }
    if req.path == "/opds/all" {
        return handle_opds_all(req, ctx);
    }
    if req.path == "/opds/collections" {
        return handle_opds_collections(ctx);
    }
    if let Some(col_id) = req.path.strip_prefix("/opds/collections/") {
        return handle_opds_collection_comics(col_id, ctx);
    }
    if let Some(comic_id) = req.path.strip_prefix("/opds/comics/") {
        return handle_opds_comic_chapters(comic_id, ctx);
    }
    if req.path == "/opds/search" {
        return handle_opds_search(req, ctx);
    }
    if req.path == "/opds/download" {
        return handle_opds_download_chapter(req, ctx);
    }

    // JSON API endpoints for the Web SPA
    if req.path == "/api/library" {
        let resp = handle_api_library(req, ctx);
        return if ctx.is_pin_enabled() {
            resp.with_header("Set-Cookie", build_auth_cookie_header(&ctx.session_token))
        } else {
            resp
        };
    }
    if req.path == "/api/comic" {
        return handle_api_comic_detail(req, ctx);
    }
    if req.path == "/api/chapter/pages" {
        return handle_api_chapter_pages(req, ctx);
    }
    if req.path == "/api/progress" && req.method == "POST" {
        return handle_api_save_progress(req, ctx);
    }

    // Secure media endpoints (DB-verified, zero arbitrary file reads)
    if req.path == "/media/cover" {
        return handle_media_cover(req, ctx);
    }
    if req.path == "/media/page" {
        return handle_media_page(req, ctx);
    }

    HttpResponse::text(404, "Not Found", "Not Found")
}

#[derive(Deserialize)]
struct LoginPayload {
    pin: String,
}

fn handle_login_route(
    req: &HttpRequest,
    ctx: &LanRuntimeContext,
    peer_ip: IpAddr,
) -> HttpResponse {
    if !ctx.is_pin_enabled() {
        return HttpResponse::new(302, "Found", "text/plain; charset=utf-8", Vec::new())
            .with_header("Location", "/");
    }
    if req.method == "GET" || req.method == "HEAD" {
        return HttpResponse::ok_html(render_login_html(None));
    }

    let now = Instant::now();
    if let Some(retry_after) = ctx.auth_rate_limiter.check_locked(peer_ip, now) {
        return too_many_auth_requests_response(req, retry_after);
    }

    let submitted_pin = if req
        .header("content-type")
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"))
    {
        serde_json::from_slice::<LoginPayload>(&req.body)
            .map(|p| p.pin.trim().to_string())
            .unwrap_or_default()
    } else {
        let form = String::from_utf8_lossy(&req.body);
        form.split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| *k == "pin")
            .map(|(_, v)| percent_decode_uri_component(&v.replace('+', " ")).trim().to_string())
            .unwrap_or_default()
    };

    let expected = ctx.pin.as_deref().unwrap_or("");
    if constant_time_eq(submitted_pin.as_bytes(), expected.as_bytes()) {
        ctx.auth_rate_limiter.record_success(peer_ip);
        let cookie = build_auth_cookie_header(&ctx.session_token);
        if req
            .header("accept")
            .is_some_and(|a| a.contains("application/json"))
        {
            return HttpResponse::ok_json(&serde_json::json!({ "ok": true }))
                .with_header("Set-Cookie", cookie);
        }
        return HttpResponse::new(302, "Found", "text/plain; charset=utf-8", Vec::new())
            .with_header("Set-Cookie", cookie)
            .with_header("Location", "/");
    }

    if let Some(retry_after) = ctx.auth_rate_limiter.record_failure(peer_ip, now) {
        return too_many_auth_requests_response(req, retry_after);
    }

    if req
        .header("accept")
        .is_some_and(|a| a.contains("application/json"))
    {
        return HttpResponse::error_json(401, "Unauthorized", "PIN 码错误，请重试");
    }
    HttpResponse::new(
        401,
        "Unauthorized",
        "text/html; charset=utf-8",
        render_login_html(Some("PIN 码错误，请重新输入")).into_bytes(),
    )
}

// ---------------------------------------------------------------------------
// OPDS v1.2 Feed Generators
// ---------------------------------------------------------------------------

fn handle_opds_root() -> HttpResponse {
    let updated = iso_now_utc();
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:opds="http://opds-spec.org/2010/catalog">
  <id>urn:mangashelf:opds:root</id>
  <title>MangaShelf 局域网书库</title>
  <updated>{updated}</updated>
  <link rel="self" href="/opds" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
  <link rel="start" href="/opds" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
  <link rel="search" href="/opds/opensearch.xml" type="application/opensearchdescription+xml"/>
  <entry>
    <id>urn:mangashelf:opds:recent</id>
    <title>最近阅读</title>
    <updated>{updated}</updated>
    <content type="text">按最近阅读时间排序的漫画</content>
    <link rel="subsection" href="/opds/recent" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
  </entry>
  <entry>
    <id>urn:mangashelf:opds:all</id>
    <title>全部书库</title>
    <updated>{updated}</updated>
    <content type="text">按最近更新排序浏览本地书架中的全部漫画</content>
    <link rel="subsection" href="/opds/all?page=1" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
  </entry>
  <entry>
    <id>urn:mangashelf:opds:collections</id>
    <title>自定义书单</title>
    <updated>{updated}</updated>
    <content type="text">按书单分类浏览漫画</content>
    <link rel="subsection" href="/opds/collections" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
  </entry>
</feed>"#
    );
    HttpResponse::ok_opds(xml, "navigation")
}

fn handle_opds_opensearch() -> HttpResponse {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
  <ShortName>MangaShelf</ShortName>
  <Description>Search local MangaShelf library</Description>
  <InputEncoding>UTF-8</InputEncoding>
  <OutputEncoding>UTF-8</OutputEncoding>
  <Url type="application/atom+xml;profile=opds-catalog;kind=navigation" template="/opds/search?q={searchTerms}"/>
</OpenSearchDescription>"#;
    HttpResponse::new(
        200,
        "OK",
        "application/opensearchdescription+xml; charset=utf-8",
        xml.as_bytes().to_vec(),
    )
}

fn handle_opds_recent(ctx: &LanRuntimeContext) -> HttpResponse {
    let Ok(catalog) = ctx.catalog() else {
        return HttpResponse::text(500, "Internal Server Error", "Database read error");
    };
    let comics = catalog.order("recent").iter().map(|&i| &catalog.comics[i])
        .filter(|c| c.last_read_at.is_some()).take(OPDS_PAGE_SIZE);
    let xml = build_opds_comics_feed(
        "urn:mangashelf:opds:recent",
        "最近阅读",
        "/opds/recent",
        comics,
        None,
        None,
    );
    HttpResponse::ok_opds(xml, "navigation")
}

fn handle_opds_all(req: &HttpRequest, ctx: &LanRuntimeContext) -> HttpResponse {
    let page = req
        .query_param("page")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let Ok(catalog) = ctx.catalog() else {
        return HttpResponse::text(500, "Internal Server Error", "Database read error");
    };
    let start = (page - 1).saturating_mul(OPDS_PAGE_SIZE);
    let slice = catalog.order("updated").iter().skip(start).take(OPDS_PAGE_SIZE)
        .map(|&i| &catalog.comics[i]);
    let prev = (page > 1).then(|| format!("/opds/all?page={}", page - 1));
    let next = (start.saturating_add(OPDS_PAGE_SIZE) < catalog.comics.len())
        .then(|| format!("/opds/all?page={}", page + 1));
    let xml = build_opds_comics_feed(
        &format!("urn:mangashelf:opds:all:page:{page}"),
        &format!("全部书库（第 {page} 页）"),
        &format!("/opds/all?page={page}"),
        slice,
        prev.as_deref(),
        next.as_deref(),
    );
    HttpResponse::ok_opds(xml, "navigation")
}

fn handle_opds_collections(ctx: &LanRuntimeContext) -> HttpResponse {
    let Ok(collections) = ctx.pool().with_reader(|db| db.list_collections()) else {
        return HttpResponse::text(500, "Internal Server Error", "Database read error");
    };
    let updated = iso_now_utc();
    let mut entries = String::new();
    for col in &collections {
        let enc_id = url_encode(&col.id);
        let _ = std::fmt::Write::write_fmt(
            &mut entries,
            format_args!(
                r#"  <entry>
    <id>urn:mangashelf:collection:{id}</id>
    <title>{title}</title>
    <updated>{updated}</updated>
    <content type="text">共 {count} 部漫画</content>
    <link rel="subsection" href="/opds/collections/{enc_id}" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
  </entry>
"#,
                id = xml_escape(&col.id),
                title = xml_escape(&col.name),
                count = col.comic_count,
                enc_id = xml_escape(&enc_id),
            ),
        );
    }
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:opds="http://opds-spec.org/2010/catalog">
  <id>urn:mangashelf:opds:collections</id>
  <title>自定义书单</title>
  <updated>{updated}</updated>
  <link rel="self" href="/opds/collections" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
  <link rel="start" href="/opds" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
{entries}</feed>"#
    );
    HttpResponse::ok_opds(xml, "navigation")
}

fn handle_opds_collection_comics(col_id: &str, ctx: &LanRuntimeContext) -> HttpResponse {
    let decoded_col_id = percent_decode_uri_component(col_id);
    let Ok(catalog) = ctx.catalog() else {
        return HttpResponse::text(500, "Internal Server Error", "Database read error");
    };
    let title = catalog.collections
        .iter()
        .find(|c| c.id == decoded_col_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| decoded_col_id.clone());
    let filtered = catalog.order("updated").iter().map(|&i| &catalog.comics[i])
        .filter(|c| c.collection_ids.contains(&decoded_col_id));
    let self_href = format!("/opds/collections/{}", url_encode(&decoded_col_id));
    let xml = build_opds_comics_feed(
        &format!("urn:mangashelf:opds:collection:{decoded_col_id}"),
        &title,
        &self_href,
        filtered,
        None,
        None,
    );
    HttpResponse::ok_opds(xml, "navigation")
}

fn handle_opds_search(req: &HttpRequest, ctx: &LanRuntimeContext) -> HttpResponse {
    let q = req.query_param("q").unwrap_or("").trim();
    let q_lower = q.to_ascii_lowercase();
    let Ok(catalog) = ctx.catalog() else {
        return HttpResponse::text(500, "Internal Server Error", "Database read error");
    };
    let filtered = catalog.order("updated").iter().map(|&i| &catalog.comics[i])
        .filter(|c| q_lower.is_empty() || comic_matches_query(c, &q_lower))
        .take(OPDS_PAGE_SIZE);
    let self_href = format!("/opds/search?q={}", url_encode(q));
    let xml = build_opds_comics_feed(
        &format!("urn:mangashelf:opds:search:{q}"),
        &format!("搜索结果：{q}"),
        &self_href,
        filtered,
        None,
        None,
    );
    HttpResponse::ok_opds(xml, "navigation")
}

fn handle_opds_comic_chapters(comic_id: &str, ctx: &LanRuntimeContext) -> HttpResponse {
    let decoded_id = percent_decode_uri_component(comic_id);
    let Ok((comic_opt, chapters)) = ctx.pool().with_reader(|db| {
        let comic = db.get_comic(&decoded_id)?;
        let chs = db.list_chapters_for_comic(&decoded_id)?;
        Ok((comic, chs))
    }) else {
        return HttpResponse::text(500, "Internal Server Error", "Database read error");
    };
    let Some(comic) = comic_opt else {
        return HttpResponse::text(404, "Not Found", "Comic not found");
    };
    let xml = build_opds_chapters_feed(&comic, &chapters);
    HttpResponse::ok_opds(xml, "acquisition")
}

pub fn build_opds_comics_feed<'a>(
    feed_id: &str,
    title: &str,
    self_href: &str,
    comics: impl IntoIterator<Item = &'a Comic>,
    prev_href: Option<&str>,
    next_href: Option<&str>,
) -> String {
    let updated = iso_now_utc();
    let mut nav_links = String::new();
    if let Some(prev) = prev_href {
        let _ = std::fmt::Write::write_fmt(
            &mut nav_links,
            format_args!(
                "  <link rel=\"previous\" href=\"{}\" type=\"application/atom+xml;profile=opds-catalog;kind=navigation\"/>\n",
                xml_escape(prev)
            ),
        );
    }
    if let Some(next) = next_href {
        let _ = std::fmt::Write::write_fmt(
            &mut nav_links,
            format_args!(
                "  <link rel=\"next\" href=\"{}\" type=\"application/atom+xml;profile=opds-catalog;kind=navigation\"/>\n",
                xml_escape(next)
            ),
        );
    }

    let mut entries = String::new();
    for comic in comics {
        let enc_id = url_encode(&comic.id);
        let author_xml = comic
            .author
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(|a| format!("    <author><name>{}</name></author>\n", xml_escape(a)))
            .unwrap_or_default();
        let cover_href = format!("/media/cover?comicId={enc_id}");
        let summary = format!(
            "{} 话 · {} 页{}",
            comic.chapter_count,
            comic.image_count,
            comic
                .latest_chapter_title
                .as_deref()
                .map(|t| format!(" · 最新：{t}"))
                .unwrap_or_default()
        );
        let _ = std::fmt::Write::write_fmt(
            &mut entries,
            format_args!(
                r#"  <entry>
    <id>urn:mangashelf:comic:{id}</id>
    <title>{name}</title>
{author_xml}    <updated>{updated}</updated>
    <summary>{summary}</summary>
    <link rel="http://opds-spec.org/image" href="{cover}" type="image/jpeg"/>
    <link rel="http://opds-spec.org/image/thumbnail" href="{cover}" type="image/jpeg"/>
    <link rel="subsection" href="/opds/comics/{enc_id}" type="application/atom+xml;profile=opds-catalog;kind=acquisition"/>
  </entry>
"#,
                id = xml_escape(&comic.id),
                name = xml_escape(comic.title()),
                summary = xml_escape(&summary),
                cover = xml_escape(&cover_href),
                enc_id = xml_escape(&enc_id),
            ),
        );
    }

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:opds="http://opds-spec.org/2010/catalog">
  <id>{feed_id}</id>
  <title>{title}</title>
  <updated>{updated}</updated>
  <link rel="self" href="{self_href}" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
  <link rel="start" href="/opds" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
  <link rel="search" href="/opds/opensearch.xml" type="application/opensearchdescription+xml"/>
{nav_links}{entries}</feed>"#,
        feed_id = xml_escape(feed_id),
        title = xml_escape(title),
        self_href = xml_escape(self_href),
    )
}

pub fn build_opds_chapters_feed(comic: &Comic, chapters: &[Chapter]) -> String {
    let updated = iso_now_utc();
    let enc_comic = url_encode(&comic.id);
    let cover_href = format!("/media/cover?comicId={enc_comic}");
    let author_xml = comic
        .author
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|a| format!("    <author><name>{}</name></author>\n", xml_escape(a)))
        .unwrap_or_default();

    let mut entries = String::new();
    for ch in chapters {
        let enc_ch = url_encode(&ch.id);
        let download_href = format!("/opds/download?comicId={enc_comic}&chapterId={enc_ch}");
        let pse_href = format!(
            "/media/page?comicId={enc_comic}&chapterId={enc_ch}&page={{pageNumber}}"
        );
        let download_mime = if ch
            .path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("epub"))
        {
            "application/epub+zip"
        } else {
            "application/vnd.comicbook+zip"
        };
        let _ = std::fmt::Write::write_fmt(
            &mut entries,
            format_args!(
                r#"  <entry>
    <id>urn:mangashelf:chapter:{ch_id}</id>
    <title>{ch_title}</title>
{author_xml}    <updated>{updated}</updated>
    <summary>共 {pages} 页</summary>
    <link rel="http://opds-spec.org/image" href="{cover}" type="image/jpeg"/>
    <link rel="http://opds-spec.org/image/thumbnail" href="{cover}" type="image/jpeg"/>
    <link rel="http://opds-spec.org/acquisition" href="{dl}" type="{dl_mime}"/>
    <link rel="http://vaemendis.net/opds-pse/stream" href="{pse}" type="image/jpeg" pse:count="{pages}" pse:lastRead="{last_read}"/>
  </entry>
"#,
                ch_id = xml_escape(&ch.id),
                ch_title = xml_escape(&ch.title),
                pages = ch.page_count,
                last_read = ch.read_progress_page,
                cover = xml_escape(&cover_href),
                dl = xml_escape(&download_href),
                dl_mime = download_mime,
                pse = xml_escape(&pse_href),
            ),
        );
    }

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:opds="http://opds-spec.org/2010/catalog" xmlns:pse="http://vaemendis.net/opds-pse/ns">
  <id>urn:mangashelf:comic:{id}</id>
  <title>{title}</title>
  <updated>{updated}</updated>
  <link rel="self" href="/opds/comics/{enc_comic}" type="application/atom+xml;profile=opds-catalog;kind=acquisition"/>
  <link rel="start" href="/opds" type="application/atom+xml;profile=opds-catalog;kind=navigation"/>
{entries}</feed>"#,
        id = xml_escape(&comic.id),
        title = xml_escape(comic.title()),
        enc_comic = xml_escape(&enc_comic),
    )
}

// Assemble loose pages on disk before sending 200. A changed, unreadable or
// truncated source must fail the entire download, never silently omit a page.
fn build_loose_cbz(images: &[(PathBuf, u64)]) -> anyhow::Result<HttpBody> {
    let mut writer = zip::ZipWriter::new(BufWriter::new(tempfile::tempfile()?));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    for (i, (path, size)) in images.iter().enumerate() {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("jpg");
        writer.start_file(format!("{:04}.{ext}", i + 1), opts)?;
        let mut file = fs::File::open(path)?.take(size + 1);
        anyhow::ensure!(std::io::copy(&mut file, &mut writer)? == *size, "Page changed");
    }
    let mut file = writer.finish()?.into_inner()?;
    let len = file.metadata()?.len();
    file.rewind()?;
    Ok(HttpBody::File(file, len))
}

fn handle_opds_download_chapter(req: &HttpRequest, ctx: &LanRuntimeContext) -> HttpResponse {
    let Some(comic_id) = req.query_param("comicId") else {
        return HttpResponse::text(400, "Bad Request", "Missing comicId");
    };
    let Some(chapter_id) = req.query_param("chapterId") else {
        return HttpResponse::text(400, "Bad Request", "Missing chapterId");
    };
    let Ok(chapter) = ctx.chapter(comic_id, chapter_id) else {
        return HttpResponse::text(500, "Internal Server Error", "Database read error");
    };
    let Some(chapter) = chapter else {
        return HttpResponse::text(404, "Not Found", "Chapter not found");
    };
    let Some(verified_path) = ctx.verify_path_under_allowed_roots(&chapter.path) else {
        return HttpResponse::text(403, "Forbidden", "Chapter path outside authorized bookshelf");
    };

    if verified_path.is_file() && is_streaming_zip_archive(&verified_path) {
        let Ok(meta) = fs::metadata(&verified_path) else {
            return HttpResponse::text(404, "Not Found", "Archive not found");
        };
        if meta.len() > MAX_INLINE_CBZ_STREAM_BYTES {
            return HttpResponse::text(413, "Payload Too Large", "Archive exceeds 256 MB stream cap");
        }
        let body = if req.method == "HEAD" {
            HttpBody::Head(Some(meta.len()))
        } else {
            let Ok(file) = fs::File::open(&verified_path) else {
                return HttpResponse::text(500, "Internal Server Error", "Failed to read archive");
            };
            HttpBody::File(file, meta.len())
        };
        let ct = if verified_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("epub"))
        {
            "application/epub+zip"
        } else {
            "application/vnd.comicbook+zip"
        };
        return HttpResponse::download(ct, body);
    }

    if verified_path.is_dir() {
        let mut images = Vec::new();
        if crate::bookshelf::collect_image_pages_public(&verified_path, &mut images).is_err() {
            return HttpResponse::text(500, "Internal Server Error", "Failed to enumerate chapter");
        }
        if images.is_empty() {
            return HttpResponse::text(404, "Not Found", "Chapter has no images");
        }
        images.sort_by(|a, b| crate::bookshelf::compare_page_paths_public(a, b));
        let mut total_size = 0u64;
        let mut sources = Vec::with_capacity(images.len());
        for path in images {
            let Some(path) = ctx.verify_path_under_allowed_roots(&path) else {
                return HttpResponse::text(403, "Forbidden", "Page outside authorized bookshelf");
            };
            let Ok(meta) = fs::metadata(&path) else {
                return HttpResponse::text(500, "Internal Server Error", "Page metadata unavailable");
            };
            total_size = total_size.saturating_add(meta.len());
            if total_size > MAX_INLINE_CBZ_STREAM_BYTES {
                return HttpResponse::text(413, "Payload Too Large", "Chapter exceeds 256 MB stream cap");
            }
            sources.push((path, meta.len()));
        }
        let body = if req.method == "HEAD" {
            // Exact size depends on ZIP headers. Do not create a temporary archive just for HEAD.
            HttpBody::Head(None)
        } else if let Ok(body) = build_loose_cbz(&sources) {
            body
        } else {
            return HttpResponse::text(500, "Internal Server Error", "Failed to build complete CBZ");
        };
        return HttpResponse::download("application/vnd.comicbook+zip", body);
    }

    HttpResponse::text(404, "Not Found", "Unsupported chapter source")
}

// ---------------------------------------------------------------------------
// JSON API Handlers for the Web Light-Reader SPA
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LanComicSummary {
    id: String,
    name: String,
    author: Option<String>,
    tags: Vec<String>,
    chapter_count: usize,
    image_count: usize,
    latest_chapter_title: Option<String>,
    last_read_chapter_id: Option<String>,
    last_read_chapter_title: Option<String>,
    last_read_at: Option<String>,
    shelf_updated_at: Option<String>,
    shelf_update_note: Option<String>,
    read_progress_page: u32,
    reading_direction: String,
    read_mode: String,
    collection_ids: Vec<String>,
    cover_url: String,
}

impl LanComicSummary {
    fn from_comic(c: &Comic) -> Self {
        Self {
            id: c.id.clone(),
            name: c.title().to_string(),
            author: c.author.clone(),
            tags: c.tags.clone(),
            chapter_count: c.chapter_count,
            image_count: c.image_count,
            latest_chapter_title: c.latest_chapter_title.clone(),
            last_read_chapter_id: c.last_read_chapter_id.clone(),
            last_read_chapter_title: c.last_read_chapter_title.clone(),
            last_read_at: c.last_read_at.clone(),
            shelf_updated_at: c.shelf_updated_at.clone(),
            shelf_update_note: c.shelf_update_note.clone(),
            read_progress_page: c.read_progress_page,
            reading_direction: c.reading_direction.as_str().to_string(),
            read_mode: c.read_mode.as_str().to_string(),
            collection_ids: c.collection_ids.clone(),
            cover_url: format!("/media/cover?comicId={}", url_encode(&c.id)),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LanLibraryResponse<'a> {
    comics: Vec<LanComicSummary>,
    collections: &'a [ComicCollection],
    next_cursor: Option<String>,
    reset: bool,
    allow_progress_sync: bool,
}

fn handle_api_library(req: &HttpRequest, ctx: &LanRuntimeContext) -> HttpResponse {
    let q_lower = req
        .query_param("q")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let col_filter = req
        .query_param("collection")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let sort_mode = req.query_param("sort").unwrap_or("updated");

    let Ok(catalog) = ctx.catalog() else {
        return HttpResponse::error_json(500, "Internal Server Error", "读取书库失败");
    };
    let limit = req.query_param("limit").and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(60).clamp(1, 120);
    let cursor = req.query_param("cursor").and_then(|v| v.split_once(':'))
        .and_then(|(generation, index)| Some((generation.parse::<u64>().ok()?, index.parse::<usize>().ok()?)));
    let reset = cursor.is_some_and(|(generation, _)| generation != catalog.generation);
    let start = if reset { 0 } else { cursor.map_or(0, |(_, index)| index) };
    let mut comics = Vec::with_capacity(limit);
    let mut next_cursor = None;
    for (index, &i) in catalog.order(sort_mode).iter().enumerate().skip(start) {
        let c = &catalog.comics[i];
        if col_filter.is_some_and(|col| !c.collection_ids.iter().any(|id| id == col))
            || (!q_lower.is_empty() && !comic_matches_query(c, &q_lower))
        {
            continue;
        }
        if comics.len() == limit {
            next_cursor = Some(format!("{}:{index}", catalog.generation));
            break;
        }
        comics.push(LanComicSummary::from_comic(c));
    }
    HttpResponse::ok_json(&LanLibraryResponse {
        comics,
        collections: &catalog.collections,
        next_cursor,
        reset,
        allow_progress_sync: ctx.allow_progress_sync,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LanChapterItem {
    id: String,
    title: String,
    ordinal: Option<f32>,
    page_count: usize,
    read_progress_page: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LanComicDetailResponse {
    comic: LanComicSummary,
    chapters: Vec<LanChapterItem>,
}

fn handle_api_comic_detail(req: &HttpRequest, ctx: &LanRuntimeContext) -> HttpResponse {
    let Some(comic_id) = req.query_param("id").filter(|s| !s.trim().is_empty()) else {
        return HttpResponse::error_json(400, "Bad Request", "缺少 comic id 参数");
    };
    let Ok((comic_opt, chapters)) = ctx.pool().with_reader(|db| {
        let comic = db.get_comic(comic_id)?;
        let chs = db.list_chapters_for_comic(comic_id)?;
        Ok((comic, chs))
    }) else {
        return HttpResponse::error_json(500, "Internal Server Error", "读取漫画详情失败");
    };
    let Some(comic) = comic_opt else {
        return HttpResponse::error_json(404, "Not Found", "未找到对应漫画");
    };
    let items: Vec<LanChapterItem> = chapters
        .into_iter()
        .map(|ch| LanChapterItem {
            id: ch.id,
            title: ch.title,
            ordinal: ch.ordinal,
            page_count: ch.page_count,
            read_progress_page: ch.read_progress_page,
        })
        .collect();
    HttpResponse::ok_json(&LanComicDetailResponse {
        comic: LanComicSummary::from_comic(&comic),
        chapters: items,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LanPageItem {
    index: usize,
    url: String,
    width: Option<u32>,
    height: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LanChapterPagesResponse {
    comic_id: String,
    chapter_id: String,
    title: String,
    read_progress_page: u32,
    pages: Vec<LanPageItem>,
}

fn handle_api_chapter_pages(req: &HttpRequest, ctx: &LanRuntimeContext) -> HttpResponse {
    let Some(comic_id) = req.query_param("comicId") else {
        return HttpResponse::error_json(400, "Bad Request", "缺少 comicId");
    };
    let Some(chapter_id) = req.query_param("chapterId") else {
        return HttpResponse::error_json(400, "Bad Request", "缺少 chapterId");
    };
    let Ok(chapter) = ctx.chapter(comic_id, chapter_id) else {
        return HttpResponse::error_json(500, "Internal Server Error", "读取章节失败");
    };
    let Some(chapter) = chapter else {
        return HttpResponse::error_json(404, "Not Found", "未找到章节");
    };
    let Some(verified_path) = ctx.verify_path_under_allowed_roots(&chapter.path) else {
        return HttpResponse::error_json(403, "Forbidden", "章节路径不在授权书架目录内");
    };
    let Ok(manifest) = ctx.page_list(&verified_path, &chapter, true) else {
        return HttpResponse::error_json(500, "Internal Server Error", "列出章节页面失败");
    };
    let enc_comic = url_encode(comic_id);
    let enc_chapter = url_encode(chapter_id);
    let version = manifest.version;
    let pages: Vec<LanPageItem> = manifest.metas
        .iter()
        .enumerate()
        .map(|(idx, meta)| LanPageItem {
            index: idx,
            url: format!("/media/page?comicId={enc_comic}&chapterId={enc_chapter}&page={idx}&v={version}"),
            width: meta.width,
            height: meta.height,
        })
        .collect();
    HttpResponse::ok_json(&LanChapterPagesResponse {
        comic_id: comic_id.to_string(),
        chapter_id: chapter_id.to_owned(),
        title: chapter.title,
        read_progress_page: chapter.read_progress_page,
        pages,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveProgressRequest {
    comic_id: String,
    chapter_id: String,
    page: u32,
}

fn handle_api_save_progress(req: &HttpRequest, ctx: &LanRuntimeContext) -> HttpResponse {
    if !ctx.allow_progress_sync {
        return HttpResponse::error_json(403, "Forbidden", "局域网服务未开启阅读进度写回同步");
    }
    if !has_json_content_type(req) {
        return HttpResponse::error_json(
            403,
            "Forbidden",
            "写回进度接口仅接受 application/json 请求",
        );
    }
    if !is_same_origin_request(req) {
        return HttpResponse::error_json(403, "Forbidden", "拒绝跨源阅读进度写回请求");
    }
    let Ok(payload) = serde_json::from_slice::<SaveProgressRequest>(&req.body) else {
        return HttpResponse::error_json(400, "Bad Request", "无效的进度 JSON 载荷");
    };
    if payload.comic_id.trim().is_empty() || payload.chapter_id.trim().is_empty() {
        return HttpResponse::error_json(400, "Bad Request", "comicId 与 chapterId 不能为空");
    }
    let result = ctx.pool().with_writer(|db| {
        db.save_read_progress(&payload.comic_id, &payload.chapter_id, payload.page)
    });
    match result {
        Ok(Some(updated)) => {
            if let Some(notify) = LAN_PROGRESS_HOOK.get() {
                notify(&ctx.db_path, &updated, &payload.chapter_id, updated.read_progress_page);
            }
            HttpResponse::ok_json(&serde_json::json!({
                "ok": true,
                "comicId": updated.id,
                "chapterId": updated.last_read_chapter_id,
                "page": updated.read_progress_page,
            }))
        }
        Ok(None) => HttpResponse::error_json(404, "Not Found", "未找到对应漫画"),
        Err(err) => HttpResponse::error_json(
            500,
            "Internal Server Error",
            &format!("保存阅读进度失败：{err}"),
        ),
    }
}

// ---------------------------------------------------------------------------
// Secure Media Streaming Handlers
// ---------------------------------------------------------------------------

fn handle_media_cover(req: &HttpRequest, ctx: &LanRuntimeContext) -> HttpResponse {
    let Some(comic_id) = req.query_param("comicId") else {
        return HttpResponse::text(400, "Bad Request", "Missing comicId");
    };
    let Ok(comic_opt) = ctx.pool().with_reader(|db| db.get_comic(comic_id)) else {
        return HttpResponse::text(500, "Internal Server Error", "Database read error");
    };
    let Some(comic) = comic_opt else {
        return HttpResponse::text(404, "Not Found", "Comic not found");
    };
    let Some(ref cover_path) = comic.cover_path else {
        return HttpResponse::text(404, "Not Found", "Cover not available");
    };
    let Some(verified) = ctx.verify_path_under_allowed_roots(cover_path) else {
        return HttpResponse::text(403, "Forbidden", "Cover path outside authorized bookshelf");
    };
    if !verified.is_file() || !is_image_file(&verified) {
        return HttpResponse::text(404, "Not Found", "Cover image missing");
    }
    let Ok(bytes) = fs::read(&verified) else {
        return HttpResponse::text(500, "Internal Server Error", "Failed to read cover");
    };
    let mime = detect_image_mime_type(&bytes, &verified.to_string_lossy());
    HttpResponse::new(200, "OK", mime, bytes).with_header("Cache-Control", "private, max-age=3600")
}

fn handle_media_page(req: &HttpRequest, ctx: &LanRuntimeContext) -> HttpResponse {
    let Some(comic_id) = req.query_param("comicId") else {
        return HttpResponse::text(400, "Bad Request", "Missing comicId");
    };
    let Some(chapter_id) = req.query_param("chapterId") else {
        return HttpResponse::text(400, "Bad Request", "Missing chapterId");
    };
    let Some(page_idx) = req
        .query_param("page")
        .and_then(|v| v.parse::<usize>().ok())
    else {
        return HttpResponse::text(400, "Bad Request", "Invalid page index");
    };

    let Ok(chapter) = ctx.chapter(comic_id, chapter_id) else {
        return HttpResponse::text(500, "Internal Server Error", "Database read error");
    };
    let Some(chapter) = chapter else {
        return HttpResponse::text(404, "Not Found", "Chapter not found");
    };
    let Some(verified_chapter) = ctx.verify_path_under_allowed_roots(&chapter.path) else {
        return HttpResponse::text(403, "Forbidden", "Chapter path outside authorized bookshelf");
    };
    let Ok(manifest) = ctx.page_list(&verified_chapter, &chapter, false) else {
        return HttpResponse::text(500, "Internal Server Error", "Failed to list pages");
    };
    let Some(meta) = manifest.metas.get(page_idx) else {
        return HttpResponse::text(404, "Not Found", "Page index out of range");
    };
    let page_token = &meta.src;
    if let Some((archive_path, entry_name)) = parse_zip_page_token(page_token) {
        let Some(verified_archive) = ctx.verify_path_under_allowed_roots(&archive_path) else {
            return HttpResponse::text(403, "Forbidden", "Archive outside authorized bookshelf");
        };
        let Ok(bytes) = read_zip_entry_bytes(&verified_archive, &entry_name) else {
            return HttpResponse::text(404, "Not Found", "Archive entry not found");
        };
        let mime = detect_image_mime_type(&bytes, &entry_name);
        let cache = if req.query_param("v").and_then(|v| v.parse().ok()) == Some(manifest.version) {
            "private, max-age=3600"
        } else {
            "private, no-cache"
        };
        return HttpResponse::new(200, "OK", mime, bytes).with_header("Cache-Control", cache);
    }

    let page_path = Path::new(page_token);
    let Some(verified_page) = ctx.verify_path_under_allowed_roots(page_path) else {
        return HttpResponse::text(403, "Forbidden", "Page path outside authorized bookshelf");
    };
    if !verified_page.is_file() || !is_image_file(&verified_page) {
        return HttpResponse::text(404, "Not Found", "Page file not found");
    }
    let Ok(bytes) = fs::read(&verified_page) else {
        return HttpResponse::text(500, "Internal Server Error", "Failed to read page file");
    };
    let mime = detect_image_mime_type(&bytes, &verified_page.to_string_lossy());
    HttpResponse::new(200, "OK", mime, bytes).with_header("Cache-Control", "private, no-cache")
}

// ---------------------------------------------------------------------------
// Built-in Responsive Dark Web Reader SPA & Login Gate
// ---------------------------------------------------------------------------

fn render_login_html(error_msg: Option<&str>) -> String {
    let err_html = error_msg
        .map(|msg| format!(r#"<p class="err">{}</p>"#, xml_escape(msg)))
        .unwrap_or_default();
    format!(
        r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover"/>
<link rel="icon" type="image/png" href="/icon.png"/>
<link rel="apple-touch-icon" href="/icon.png"/>
<title>MangaShelf 局域网访问验证</title>
<style>
:root{{color-scheme:dark;}}
*{{box-sizing:border-box;margin:0;padding:0;}}
body{{background:#0d1016;color:#e5ebf5;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",sans-serif;min-height:100vh;display:grid;place-items:center;padding:24px;}}
.card{{width:100%;max-width:360px;background:#151a24;border:1px solid #263042;border-radius:16px;padding:28px 24px;box-shadow:0 20px 50px rgba(0,0,0,.45);}}
h1{{font-size:20px;font-weight:700;margin-bottom:8px;}}
.sub{{font-size:13px;color:#93a3bc;margin-bottom:20px;line-height:1.5;}}
input{{width:100%;padding:12px 14px;border-radius:10px;border:1px solid #303d54;background:#0e121a;color:#f3f6fc;font-size:16px;letter-spacing:2px;outline:none;margin-bottom:14px;}}
input:focus{{border-color:#60a5fa;}}
button{{width:100%;padding:12px;border-radius:10px;border:none;background:#3b82f6;color:#fff;font-size:15px;font-weight:600;cursor:pointer;}}
button:active{{transform:scale(.99);}}
.err{{color:#f87171;font-size:13px;margin-bottom:12px;}}
</style>
</head>
<body>
<form class="card" method="POST" action="/login">
  <h1>MangaShelf 局域网书架</h1>
  <p class="sub">当前书架已开启 PIN 码保护，请输入电脑端设置的访问 PIN 码继续阅读。验证通过后本设备将保持 90 天免重新登录。</p>
  {err_html}
  <input type="password" name="pin" placeholder="输入访问 PIN 码" autofocus required/>
  <button type="submit">进入书架</button>
</form>
</body>
</html>"##
    )
}

fn render_web_reader_spa_html(ctx: &LanRuntimeContext) -> String {
    let sync_flag = if ctx.allow_progress_sync { "true" } else { "false" };
    let logout_btn = if ctx.is_pin_enabled() {
        r#"<a class="pill" href="/logout">退出锁定</a>"#
    } else {
        ""
    };
    format!(
        r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=3,viewport-fit=cover"/>
<meta name="apple-mobile-web-app-capable" content="yes"/>
<meta name="mobile-web-app-capable" content="yes"/>
<meta name="apple-mobile-web-app-status-bar-style" content="black-translucent"/>
<meta name="apple-mobile-web-app-title" content="MangaShelf"/>
<meta name="theme-color" content="#0d1016"/>
<link rel="icon" type="image/png" href="/icon.png"/>
<link rel="apple-touch-icon" href="/icon.png"/>
<link rel="manifest" href="/manifest.json"/>
<title>MangaShelf 局域网轻阅读</title>
<style>
:root{{color-scheme:dark;--bg:#0d1016;--surface:#151a24;--border:#242e40;--text:#e6ecf6;--muted:#8f9fb8;--accent:#60a5fa;}}
*{{box-sizing:border-box;margin:0;padding:0;-webkit-tap-highlight-color:transparent;}}
body{{background:var(--bg);color:var(--text);font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",sans-serif;min-height:100vh;}}
.topbar{{position:sticky;top:0;z-index:20;display:flex;flex-wrap:wrap;gap:10px;align-items:center;padding:12px 16px;background:rgba(13,16,22,.92);backdrop-filter:blur(12px);border-bottom:1px solid var(--border);}}
.brand{{font-weight:700;font-size:16px;letter-spacing:.3px;margin-right:auto;}}
.search{{flex:1 1 200px;max-width:360px;padding:8px 12px;border-radius:10px;border:1px solid var(--border);background:var(--surface);color:var(--text);font-size:14px;outline:none;}}
.search:focus{{border-color:var(--accent);}}
.pill{{padding:7px 12px;border-radius:999px;border:1px solid var(--border);background:var(--surface);color:var(--text);font-size:12px;cursor:pointer;text-decoration:none;white-space:nowrap;}}
.pill.active{{background:#1e3a5f;border-color:var(--accent);color:#dbeafe;}}
.chips{{display:flex;gap:8px;overflow-x:auto;padding:10px 16px 2px;scrollbar-width:none;}}
.chips::-webkit-scrollbar{{display:none;}}
.grid{{display:grid;grid-template-columns:repeat(auto-fill,minmax(136px,1fr));gap:14px;padding:14px 16px 40px;}}
.card{{background:var(--surface);border:1px solid var(--border);border-radius:12px;overflow:hidden;cursor:pointer;display:flex;flex-direction:column;transition:transform .12s;}}
.card:active{{transform:scale(.98);}}
.thumb{{aspect-ratio:3/4;background:#10141d;position:relative;overflow:hidden;}}
.thumb img{{width:100%;height:100%;object-fit:cover;display:block;}}
.badge{{position:absolute;right:6px;bottom:6px;background:rgba(0,0,0,.72);color:#e2e8f0;font-size:11px;padding:2px 6px;border-radius:6px;}}
.badge-upd{{position:absolute;left:6px;top:6px;background:rgba(37,99,235,.92);color:#eff6ff;font-size:11px;font-weight:600;padding:2px 7px;border-radius:6px;max-width:calc(100% - 12px);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;box-shadow:0 2px 8px rgba(0,0,0,.35);}}
.meta{{padding:9px 10px;}}
.title{{font-size:13px;font-weight:600;line-height:1.35;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden;}}
.sub{{font-size:11px;color:var(--muted);margin-top:4px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;}}
.hidden{{display:none !important;}}
.detail{{max-width:860px;margin:0 auto;padding:16px 16px 48px;}}
.detail-head{{display:flex;gap:16px;margin-bottom:18px;align-items:flex-start;}}
.detail-cover{{width:116px;aspect-ratio:3/4;border-radius:10px;object-fit:cover;background:#10141d;flex-shrink:0;border:1px solid var(--border);}}
.detail-info h2{{font-size:19px;margin-bottom:6px;}}
.detail-info p{{font-size:13px;color:var(--muted);margin-bottom:6px;}}
.ch-list{{display:grid;grid-template-columns:repeat(auto-fill,minmax(160px,1fr));gap:8px;}}
.ch-btn{{text-align:left;padding:10px 12px;border-radius:10px;border:1px solid var(--border);background:var(--surface);color:var(--text);font-size:13px;cursor:pointer;display:flex;justify-content:space-between;gap:8px;align-items:center;}}
.ch-btn.read{{border-color:#2a4365;color:#93c5fd;}}
.reader{{position:fixed;inset:0;z-index:50;background:#05070a;display:flex;flex-direction:column;}}
.r-bar{{display:flex;align-items:center;gap:8px;padding:10px 14px;background:rgba(10,13,18,.92);border-bottom:1px solid #1e2636;z-index:5;transition:opacity .2s;}}
.r-foot{{display:flex;align-items:center;gap:10px;padding:10px 14px;background:rgba(10,13,18,.92);border-top:1px solid #1e2636;z-index:5;transition:opacity .2s;}}
.r-title{{font-size:13px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1;}}
.r-stage{{flex:1;overflow-y:auto;overflow-x:hidden;position:relative;-webkit-overflow-scrolling:touch;}}
.r-scroll{{max-width:860px;margin:0 auto;display:flex;flex-direction:column;align-items:center;}}
.r-scroll img{{width:100%;height:auto;display:block;background:#0e1118;min-height:120px;}}
.r-single{{width:100%;height:100%;display:flex;align-items:center;justify-content:center;position:relative;overflow:hidden;}}
.r-single img{{max-width:100%;max-height:100%;object-fit:contain;user-select:none;}}
.r-zone{{position:absolute;top:0;bottom:0;z-index:2;}}
.r-zone.left{{left:0;width:30%;}}
.r-zone.mid{{left:30%;width:40%;}}
.r-zone.right{{right:0;width:30%;}}
.hud-off .r-bar,.hud-off .r-foot{{opacity:0;pointer-events:none;}}
.empty{{text-align:center;color:var(--muted);padding:48px 16px;font-size:14px;}}
input[type=range]{{flex:1;accent-color:var(--accent);}}
</style>
</head>
<body>
<div id="notice" role="status" class="pill hidden" style="position:fixed;bottom:80px;left:12px;z-index:70"></div>
<button id="retrySync" type="button" class="pill hidden" style="position:fixed;top:64px;left:12px;z-index:70;color:#fbc472">进度未同步，点此重试</button>
<div id="shelfView">
  <header class="topbar">
    <span class="brand">MangaShelf LAN</span>
    <input id="searchInput" class="search" type="search" placeholder="搜索书名、作者或标签…"/>
    <button id="sortUpdated" class="pill active" type="button">最近更新</button>
    <button id="sortRecent" class="pill" type="button">最近阅读</button>
    <button id="sortTitle" class="pill" type="button">按名称</button>
    <a class="pill" href="/opds">OPDS</a>
    {logout_btn}
  </header>
  <div id="collectionBar" class="chips"></div>
  <main id="comicGrid" class="grid"></main>
  <button id="loadMore" class="pill hidden" type="button" style="display:block;margin:0 auto 30px">加载更多</button>
</div>

<div id="detailView" class="detail hidden">
  <div style="margin-bottom:14px;display:flex;gap:8px;">
    <button id="backShelfBtn" class="pill" type="button">← 返回书架</button>
    <button id="resumeBtn" class="pill active hidden" type="button">继续阅读</button>
  </div>
  <div id="detailHead" class="detail-head"></div>
  <div id="chapterList" class="ch-list"></div>
</div>

<div id="readerView" class="reader hidden">
  <div class="r-bar">
    <button id="closeReaderBtn" class="pill" type="button">← 目录</button>
    <span id="readerTitle" class="r-title"></span>
    <button id="modeToggleBtn" class="pill active" type="button">条漫滚动</button>
    <button id="dirToggleBtn" class="pill" type="button">LTR</button>
  </div>
  <div id="readerStage" class="r-stage"></div>
  <div class="r-foot">
    <button id="prevChBtn" class="pill" type="button">上一话</button>
    <input id="pageSlider" type="range" min="0" max="0" value="0"/>
    <span id="pageLabel" style="font-size:12px;color:#93a3bc;min-width:54px;text-align:right;">0/0</span>
    <button id="nextChBtn" class="pill" type="button">下一话</button>
  </div>
</div>

<script>
const ALLOW_SYNC = {sync_flag};
const state = {{
  comics: [], collections: [], sort: 'updated', collection: '', query: '',
  librarySeq: 0, comicSeq: 0, chapterSeq: 0, nextCursor: null, searchTimer: null,
  activeComic: null, chapters: [], position: null, shelfTop: 0,
  mode: localStorage.getItem('ms_lan_mode') || 'scroll',
  rtl: localStorage.getItem('ms_lan_rtl') === '1',
  syncTimer: null, pending: null, writing: null, failed: new Map(), latest: new Map()
}};

const $ = id => document.getElementById(id);
function notice(message) {{
  $('notice').textContent = message;
  $('notice').classList.toggle('hidden', !message);
}}

async function fetchJson(url, opts = {{}}) {{
  const controller = new AbortController();
  const request = async () => {{
    const res = await fetch(url, {{ ...opts, signal: controller.signal }});
    if (res.status === 401) {{ location.href = '/login'; throw new Error('unauthorized'); }}
    if (!res.ok) throw new Error('HTTP ' + res.status);
    return res.json();
  }};
  let timer;
  try {{
    return await Promise.race([request(), new Promise((_, reject) => {{
      timer = setTimeout(() => {{
        controller.abort();
        reject(new Error('timeout'));
      }}, 10000);
    }})]);
  }} finally {{
    clearTimeout(timer);
  }}
}}

async function loadLibrary(append = false) {{
  clearTimeout(state.searchTimer);
  const seq = ++state.librarySeq;
  const params = new URLSearchParams({{ sort: state.sort, limit: '60' }});
  if (state.query) params.set('q', state.query);
  if (state.collection) params.set('collection', state.collection);
  if (append && state.nextCursor != null) params.set('cursor', state.nextCursor);
  $('loadMore').disabled = true;
  notice('');
  try {{
    const data = await fetchJson('/api/library?' + params);
    if (seq !== state.librarySeq) return;
    const batch = data.comics || [];
    if (append && !data.reset) {{
      const known = new Set(state.comics.map(c => c.id));
      const extra = batch.filter(c => !known.has(c.id));
      state.comics.push(...extra);
      renderGrid(extra, true);
    }} else {{
      state.comics = batch;
      renderGrid(batch);
    }}
    state.collections = data.collections || [];
    state.nextCursor = data.nextCursor;
    $('loadMore').classList.toggle('hidden', state.nextCursor == null);
    renderCollections();
  }} catch {{
    if (seq === state.librarySeq) notice('书库加载失败，请重试');
  }} finally {{
    if (seq === state.librarySeq) $('loadMore').disabled = false;
  }}
}}

function renderCollections() {{
  const bar = $('collectionBar');
  if (!state.collections.length) {{ bar.innerHTML = ''; return; }}
  bar.innerHTML = `<button class="pill ${{state.collection===''?'active':''}}" data-col="">全部</button>` +
    state.collections.map(c => `<button class="pill ${{state.collection===c.id?'active':''}}" data-col="${{esc(c.id)}}">${{esc(c.name)}} (${{c.comicCount}})</button>`).join('');
  bar.querySelectorAll('button').forEach(btn => btn.onclick = () => {{
    state.collection = btn.dataset.col;
    loadLibrary();
  }});
}}

function renderGrid(batch, append = false) {{
  const grid = $('comicGrid');
  if (!state.comics.length) {{ grid.innerHTML = '<div class="empty">没有匹配的漫画</div>'; return; }}
  if (!append) grid.replaceChildren();
  const html = batch.map(c => `
    <article class="card" data-id="${{esc(c.id)}}">
      <div class="thumb">
        <img loading="lazy" src="${{esc(c.coverUrl)}}" alt="${{esc(c.name)}}" onerror="this.style.opacity=0"/>
        ${{c.shelfUpdateNote && c.shelfUpdateNote.trim() ? `<span class="badge-upd">${{esc(c.shelfUpdateNote.trim())}}</span>` : ''}}
        <span class="badge">${{c.chapterCount}} 话</span>
      </div>
      <div class="meta">
        <div class="title">${{esc(c.name)}}</div>
        <div class="sub">${{esc(c.lastReadChapterTitle || c.latestChapterTitle || c.author || '未读')}}</div>
      </div>
    </article>`).join('');
  grid.insertAdjacentHTML('beforeend', html);
}}

async function openComic(comicId) {{
  const seq = ++state.comicSeq;
  ++state.chapterSeq;
  notice('');
  try {{
    const data = await fetchJson('/api/comic?id=' + encodeURIComponent(comicId));
    if (seq !== state.comicSeq) return;
    // The server detail may have raced a pending (or timed-out) local write.
    const pending = state.latest.get(comicId);
    const chapter = pending && data.chapters?.find(ch => ch.id === pending.chapterId);
    if (chapter) {{
      chapter.readProgressPage = pending.page;
      data.comic.lastReadChapterId = pending.chapterId;
      data.comic.lastReadChapterTitle = chapter.title;
      data.comic.readProgressPage = pending.page;
    }}
    state.shelfTop = document.documentElement.scrollTop;
    state.activeComic = data.comic;
    state.chapters = data.chapters || [];
    renderDetail();
    document.documentElement.scrollTop = 0;
  }} catch {{
    if (seq === state.comicSeq) notice('无法打开漫画，请重试');
  }}
}}

function renderDetail() {{
  const c = state.activeComic;
  $('shelfView').classList.add('hidden');
  $('readerView').classList.add('hidden');
  $('detailView').classList.remove('hidden');
  $('detailHead').innerHTML = `
    <img class="detail-cover" src="${{esc(c.coverUrl)}}" onerror="this.style.opacity=0"/>
    <div class="detail-info">
      <h2>${{esc(c.name)}}</h2>
      <p>${{esc(c.author || '未知作者')}} · ${{c.chapterCount}} 话 · ${{c.imageCount}} 页</p>
      <p>${{(c.tags || []).map(esc).join(' / ')}}</p>
    </div>`;
  const resumeIdx = c.lastReadChapterId ? state.chapters.findIndex(ch => ch.id === c.lastReadChapterId) : -1;
  const resumeBtn = $('resumeBtn');
  if (resumeIdx >= 0) {{
    resumeBtn.classList.remove('hidden');
    resumeBtn.textContent = '继续：' + state.chapters[resumeIdx].title;
    resumeBtn.onclick = () => openChapter(resumeIdx, c.readProgressPage || 0);
  }} else if (state.chapters.length) {{
    resumeBtn.classList.remove('hidden');
    resumeBtn.textContent = '开始阅读';
    resumeBtn.onclick = () => openChapter(0, 0);
  }} else {{
    resumeBtn.classList.add('hidden');
  }}
  $('chapterList').innerHTML = state.chapters.map((ch, i) => `
    <button class="ch-btn ${{ch.readProgressPage>0?'read':''}}" data-i="${{i}}">
      <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${{esc(ch.title)}}</span>
      <span style="font-size:11px;color:#8f9fb8;">${{ch.pageCount}}P</span>
    </button>`).join('');
  $('chapterList').querySelectorAll('.ch-btn').forEach(btn => btn.onclick = () => {{
    const idx = Number(btn.dataset.i);
    openChapter(idx, state.chapters[idx].readProgressPage || 0);
  }});
}}

async function openChapter(chIdx, startPage) {{
  const comic = state.activeComic;
  const chapter = state.chapters[chIdx];
  if (!comic || !chapter) return;
  const seq = ++state.chapterSeq;
  notice('');
  try {{
    const params = new URLSearchParams({{ comicId: comic.id, chapterId: chapter.id }});
    const data = await fetchJson('/api/chapter/pages?' + params);
    if (seq !== state.chapterSeq || comic !== state.activeComic) return;
    const pages = data.pages || [];
    if (!pages.length) {{ notice('该章节暂无页面'); return; }}
    flushProgress();
    state.position = {{
      comic, chapter, chIdx, pages,
      pageIdx: Math.min(Math.max(0, startPage || 0), pages.length - 1)
    }};
    $('detailView').classList.add('hidden');
    $('readerView').classList.remove('hidden', 'hud-off');
    $('readerTitle').textContent = comic.name + ' · ' + chapter.title;
    $('prevChBtn').disabled = chIdx <= 0;
    $('nextChBtn').disabled = chIdx >= state.chapters.length - 1;
    renderReader();
    scheduleSyncProgress();
  }} catch {{
    if (seq === state.chapterSeq) notice('章节加载失败，请重试');
  }}
}}

function renderReader() {{
  const stage = $('readerStage');
  const position = state.position;
  if (!position) return;
  $('modeToggleBtn').textContent = state.mode === 'scroll' ? '条漫滚动' : '单页翻页';
  $('dirToggleBtn').textContent = state.rtl ? 'RTL 日漫' : 'LTR 顺序';
  $('pageSlider').max = Math.max(0, state.position.pages.length - 1);
  $('pageSlider').value = state.position.pageIdx;
  $('pageLabel').textContent = state.position.pages.length ? `${{state.position.pageIdx + 1}}/${{state.position.pages.length}}` : '0/0';
  if (!state.position.pages.length) {{ stage.innerHTML = '<div class="empty">该章节暂无页面</div>'; return; }}

  if (state.mode === 'scroll') {{
    stage.innerHTML = '<div class="r-scroll">' + state.position.pages.map(p =>
      `<img loading="lazy" data-idx="${{p.index}}" ${{p.width && p.height ? `width="${{p.width}}" height="${{p.height}}"` : ''}} src="${{esc(p.url)}}" alt="P${{p.index+1}}"/>`
    ).join('') + '</div>';
    stage.onclick = () => $('readerView').classList.toggle('hud-off');
    stage.onscroll = () => {{
      if (state.position !== position || !stage.clientHeight) return;
      if (stage.scrollHeight > stage.clientHeight && stage.scrollTop + stage.clientHeight >= stage.scrollHeight - 8) {{
        updatePage(state.position.pages.length - 1); return;
      }}
      const imgs = stage.querySelectorAll('img');
      const mid = stage.scrollTop + stage.clientHeight / 2;
      for (let i = 0; i < imgs.length; i++) {{
        if (imgs[i].offsetTop + imgs[i].offsetHeight >= mid) {{ updatePage(i); break; }}
      }}
    }};
    if (state.position.pageIdx > 0) {{
      const target = stage.querySelector(`img[data-idx="${{state.position.pageIdx}}"]`);
      if (target) target.scrollIntoView?.();
    }} else {{
      stage.scrollTop = 0;
    }}
  }} else {{
    const cur = state.position.pages[state.position.pageIdx];
    stage.onscroll = null;
    stage.onclick = null;
    stage.innerHTML = `<div class="r-single">
      <img src="${{esc(cur.url)}}" alt="P${{state.position.pageIdx+1}}"/>
      <div class="r-zone left" id="zLeft"></div>
      <div class="r-zone mid" id="zMid"></div>
      <div class="r-zone right" id="zRight"></div>
    </div>`;
    $('zMid').onclick = () => $('readerView').classList.toggle('hud-off');
    $('zLeft').onclick = () => stepPage(state.rtl ? 1 : -1);
    $('zRight').onclick = () => stepPage(state.rtl ? -1 : 1);
  }}
}}

function stepPage(delta) {{
  const next = state.position.pageIdx + delta;
  if (next < 0) {{ if (state.position.chIdx > 0) openChapter(state.position.chIdx - 1, 0); return; }}
  if (next >= state.position.pages.length) {{ if (state.position.chIdx + 1 < state.chapters.length) openChapter(state.position.chIdx + 1, 0); return; }}
  state.position.pageIdx = next;
  renderReader();
  scheduleSyncProgress();
}}

function updatePage(idx) {{
  if (idx === state.position.pageIdx) return;
  state.position.pageIdx = idx;
  $('pageSlider').value = idx;
  $('pageLabel').textContent = `${{idx + 1}}/${{state.position.pages.length}}`;
  scheduleSyncProgress();
}}

function scheduleSyncProgress() {{
  if (!ALLOW_SYNC || !state.position) return;
  const {{ comic, chapter, pageIdx }} = state.position;
  state.pending = {{ comicId: comic.id, chapterId: chapter.id, page: pageIdx }};
  state.latest.set(comic.id, state.pending);
  chapter.readProgressPage = pageIdx;
  comic.lastReadChapterId = chapter.id;
  comic.lastReadChapterTitle = chapter.title;
  comic.readProgressPage = pageIdx;
  clearTimeout(state.syncTimer);
  state.syncTimer = setTimeout(flushProgress, 600);
}}

// Serialize writes even when a previous chapter is still committing. A queued
// payload never looks up its chapter or page in the current screen.
function flushProgress() {{
  clearTimeout(state.syncTimer);
  const payload = state.pending;
  if (!payload) return state.writing;
  state.pending = null;
  const submit = async () => {{
    try {{
      await fetchJson('/api/progress', {{
        method: 'POST', keepalive: true,
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify(payload)
      }});
      state.failed.delete(payload.comicId);
      if (state.latest.get(payload.comicId) === payload) state.latest.delete(payload.comicId);
    }} catch {{
      if (state.latest.get(payload.comicId) === payload) state.failed.set(payload.comicId, payload);
    }} finally {{
      $('retrySync').classList.toggle('hidden', !state.failed.size);
    }}
  }};
  const writing = state.writing ? state.writing.then(submit) : submit();
  state.writing = writing;
  writing.finally(() => {{
    if (state.writing === writing) state.writing = null;
  }});
  return writing;
}}

$('retrySync').onclick = () => {{
  const pending = state.pending;
  for (const failed of state.failed.values()) {{
    if (state.latest.get(failed.comicId) !== failed) continue;
    state.pending = failed;
    flushProgress();
  }}
  state.pending = pending;
  flushProgress();
}};
window.addEventListener('pagehide', flushProgress);
document.addEventListener('visibilitychange', () => {{
  if (document.hidden) flushProgress();
}});

function esc(s) {{
  return String(s ?? '').replace(/[&<>"']/g, m => ({{'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}}[m]));
}}

function setSort(mode) {{
  state.sort = mode;
  $('sortUpdated').classList.toggle('active', mode === 'updated');
  $('sortRecent').classList.toggle('active', mode === 'recent');
  $('sortTitle').classList.toggle('active', mode === 'title');
  loadLibrary();
}}
$('comicGrid').onclick = e => {{
  const card = e.target.closest('.card');
  if (card) openComic(card.dataset.id);
}};
$('loadMore').onclick = () => loadLibrary(true);
$('searchInput').oninput = e => {{
  state.query = e.target.value.trim();
  ++state.librarySeq;
  clearTimeout(state.searchTimer);
  $('loadMore').disabled = true;
  state.searchTimer = setTimeout(loadLibrary, 240);
}};
$('sortUpdated').onclick = () => setSort('updated');
$('sortRecent').onclick = () => setSort('recent');
$('sortTitle').onclick = () => setSort('title');
$('backShelfBtn').onclick = () => {{
  ++state.comicSeq;
  ++state.chapterSeq;
  notice('');
  $('detailView').classList.add('hidden');
  $('shelfView').classList.remove('hidden');
  const card = [...$('comicGrid').querySelectorAll('.card')].find(el => el.dataset.id === state.activeComic.id);
  if (card && state.activeComic.lastReadChapterTitle) {{
    card.querySelector('.sub').textContent = state.activeComic.lastReadChapterTitle;
  }}
  document.documentElement.scrollTop = state.shelfTop;
}};
$('closeReaderBtn').onclick = () => {{
  ++state.chapterSeq;
  flushProgress();
  state.position = null;
  $('readerStage').onscroll = null;
  $('readerStage').replaceChildren();
  notice('');
  renderDetail();
}};
$('modeToggleBtn').onclick = () => {{ state.mode = state.mode === 'scroll' ? 'page' : 'scroll'; localStorage.setItem('ms_lan_mode', state.mode); renderReader(); }};
$('dirToggleBtn').onclick = () => {{ state.rtl = !state.rtl; localStorage.setItem('ms_lan_rtl', state.rtl ? '1' : '0'); renderReader(); }};
$('prevChBtn').onclick = () => openChapter(state.position.chIdx - 1, 0);
$('nextChBtn').onclick = () => openChapter(state.position.chIdx + 1, 0);
$('pageSlider').oninput = e => {{
  const targetIdx = Number(e.target.value);
  state.position.pageIdx = targetIdx;
  if (state.mode === 'scroll') {{
    const img = $('readerStage').querySelector(`img[data-idx="${{targetIdx}}"]`);
    if (img) img.scrollIntoView?.();
    $('pageLabel').textContent = `${{targetIdx + 1}}/${{state.position.pages.length}}`;
  }} else {{
    renderReader();
  }}
  scheduleSyncProgress();
}};
window.addEventListener('keydown', e => {{
  if ($('readerView').classList.contains('hidden')) return;
  if (e.key === 'ArrowLeft') stepPage(state.rtl ? 1 : -1);
  if (e.key === 'ArrowRight') stepPage(state.rtl ? -1 : 1);
}});

loadLibrary();
</script>
</body>
</html>"##
    )
}

// ---------------------------------------------------------------------------
// Utility helpers (pure Rust, zero external crates)
// ---------------------------------------------------------------------------

fn compare_comics_by_updated(a: &Comic, b: &Comic) -> std::cmp::Ordering {
    let a_has_unread = a
        .shelf_update_note
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let b_has_unread = b
        .shelf_update_note
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    b_has_unread
        .cmp(&a_has_unread)
        .then_with(|| {
            let a_time = a.shelf_updated_at.as_deref().unwrap_or("").trim();
            let b_time = b.shelf_updated_at.as_deref().unwrap_or("").trim();
            match (a_time.is_empty(), b_time.is_empty()) {
                (false, true) => std::cmp::Ordering::Less,
                (true, false) => std::cmp::Ordering::Greater,
                _ => b_time.cmp(a_time),
            }
        })
        .then_with(|| crate::bookshelf::natural_cmp_public(a.title(), b.title()))
}

fn compare_comics_by_recent(a: &Comic, b: &Comic) -> std::cmp::Ordering {
    let a_read = a.last_read_at.as_deref().unwrap_or("").trim();
    let b_read = b.last_read_at.as_deref().unwrap_or("").trim();
    match (a_read.is_empty(), b_read.is_empty()) {
        (false, true) => std::cmp::Ordering::Less,
        (true, false) => std::cmp::Ordering::Greater,
        _ => b_read.cmp(a_read),
    }
    .then_with(|| crate::bookshelf::natural_cmp_public(a.title(), b.title()))
}

fn comic_matches_query(c: &Comic, q_lower: &str) -> bool {
    c.title().to_ascii_lowercase().contains(q_lower)
        || c.location.to_ascii_lowercase().contains(q_lower)
        || c.author
            .as_deref()
            .is_some_and(|a| a.to_ascii_lowercase().contains(q_lower))
        || c.tags
            .iter()
            .any(|t| t.to_ascii_lowercase().contains(q_lower))
}

#[cfg(windows)]
fn fill_os_random_bytes(buf: &mut [u8]) -> Result<(), String> {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    let len = u32::try_from(buf.len()).map_err(|_| "随机缓冲长度溢出".to_string())?;
    // SAFETY: `buf.as_mut_ptr()` points to `len` valid writable bytes, and passing a null
    // algorithm handle with `BCRYPT_USE_SYSTEM_PREFERRED_RNG` is the documented Win32 CNG
    // call to fill a buffer from the system CSPRNG.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(format!(
            "OS CSPRNG (BCryptGenRandom) 生成会话令牌失败：NTSTATUS=0x{:08x}",
            status as u32
        ))
    }
}

#[cfg(not(windows))]
fn fill_os_random_bytes(buf: &mut [u8]) -> Result<(), String> {
    let mut file = fs::File::open("/dev/urandom")
        .map_err(|err| format!("无法打开 /dev/urandom：{err}"))?;
    file.read_exact(buf)
        .map_err(|err| format!("读取 /dev/urandom 失败：{err}"))
}

fn generate_csprng_session_token() -> Result<String, String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut raw = [0u8; 32];
    fill_os_random_bytes(&mut raw)?;
    let mut out = String::with_capacity(64);
    for b in raw {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

fn has_json_content_type(req: &HttpRequest) -> bool {
    let Some(ct) = req.header("content-type") else {
        return false;
    };
    let media_type = ct.split(';').next().unwrap_or("").trim();
    media_type.eq_ignore_ascii_case("application/json")
}

fn extract_origin_host_authority(origin: &str) -> Option<&str> {
    let trimmed = origin.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))?;
    let authority = rest.split('/').next().unwrap_or("").trim();
    if authority.is_empty() {
        None
    } else {
        Some(authority)
    }
}

fn is_same_origin_request(req: &HttpRequest) -> bool {
    let Some(origin) = req.header("origin") else {
        return true;
    };
    let Some(origin_host) = extract_origin_host_authority(origin) else {
        return false;
    };
    let Some(host) = req
        .header("host")
        .map(str::trim)
        .filter(|h| !h.is_empty())
    else {
        return false;
    };
    origin_host.eq_ignore_ascii_case(host)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("%{:02X}", b));
        }
    }
    out
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if !cleaned.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for chunk in cleaned.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

fn iso_now_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Civil date from Unix days (Howard Hinnant algorithm)
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::scan_library;

    fn send_raw_http(port: u16, request: &str) -> (u16, String, Vec<u8>) {
        let mut stream =
            TcpStream::connect(("127.0.0.1", port)).expect("connect lan test server");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set timeout");
        stream.write_all(request.as_bytes()).expect("write req");
        stream.flush().expect("flush");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read resp");
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("http header terminator");
        let head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        (status, head, raw[split + 4..].to_vec())
    }

    fn base64_encode_test(input: &str) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bytes = input.as_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0];
            let b1 = chunk.get(1).copied().unwrap_or(0);
            let b2 = chunk.get(2).copied().unwrap_or(0);
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3F) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    #[test]
    fn shelf_switch_waits_for_scan_and_manual_stop_cancels_resume() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        let c = temp.path().join("c");
        for root in [&a, &b, &c] {
            fs::create_dir_all(root).unwrap();
        }
        let db = |root: &Path| root.join("manga-library.sqlite");
        scan_library(&a, Some(&db(&a))).unwrap();
        let cfg = LanServerConfig { enabled: true, port: 0, ..Default::default() };
        let server = LanServerInstance::start_on_bind_addr(
            "127.0.0.1", &cfg, &a, &[], Some(&db(&a)),
        ).unwrap();
        let mut manager = GlobalLanState {
            instance: Some(server),
            last_config: cfg,
            ..Default::default()
        };
        let refresh = |manager: &mut GlobalLanState, root: &Path| {
            manager.refresh("127.0.0.1", &temp.path().join("config.json"), root,
                &[], &db(root), &[root.to_owned()]);
        };
        refresh(&mut manager, &b);
        assert!(manager.instance.is_none() && manager.waiting_token.is_some());
        scan_library(&b, Some(&db(&b))).unwrap();
        refresh(&mut manager, &b);
        assert_eq!(manager.instance.as_ref().unwrap().db_path, db(&b));
        assert!(manager.waiting_token.is_none());
        refresh(&mut manager, &c);
        assert!(manager.waiting_token.is_some());
        manager.disable();
        scan_library(&c, Some(&db(&c))).unwrap();
        refresh(&mut manager, &c);
        assert!(manager.instance.is_none() && manager.waiting_token.is_none());
        for root in [&a, &b, &c] {
            UnifiedDbPool::evict_path(db(root));
        }
    }

    #[test]
    fn loose_cbz_is_file_backed_and_never_skips_a_missing_or_truncated_page() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first.jpg");
        let other = temp.path().join("other.png");
        fs::write(&first, b"abc").unwrap();
        let pages = vec![(first, 3), (other.clone(), 4)];
        assert!(build_loose_cbz(&pages).is_err());
        fs::write(&other, b"xy").unwrap();
        assert!(build_loose_cbz(&pages).is_err());
        fs::write(&other, b"wxyz").unwrap();
        let HttpBody::File(file, len) = build_loose_cbz(&pages).unwrap() else {
            panic!("expected file-backed CBZ");
        };
        assert_eq!(file.metadata().unwrap().len(), len);
        let mut archive = zip::ZipArchive::new(file).unwrap();
        assert_eq!(archive.len(), 2);
        assert_eq!(archive.by_index(1).unwrap().name(), "0002.png");
    }

    #[test]
    fn opds_feeds_escape_xml_and_include_pse_and_acquisition_links() {
        let mut comic =
            Comic::from_local_directory("猫 & 狗 <特别篇>", PathBuf::from(r"E:\shelf\test"));
        comic.author = Some("作者<A&B>".into());
        comic.chapter_count = 1;
        comic.image_count = 18;
        let chapter = Chapter {
            id: format!("{}::第01话.cbz", comic.id),
            comic_id: comic.id.clone(),
            title: "第01话 & 开始".into(),
            path: PathBuf::from(r"E:\shelf\test\第01话.cbz"),
            ordinal: Some(1.0),
            page_count: 18,
            read_progress_page: 5,
            special_kind: crate::domain::ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };

        let comics_xml = build_opds_comics_feed(
            "urn:test",
            "全部书库",
            "/opds/all?page=1",
            std::slice::from_ref(&comic),
            None,
            Some("/opds/all?page=2"),
        );
        assert!(comics_xml.contains("猫 &amp; 狗 &lt;特别篇&gt;"));
        assert!(comics_xml.contains("作者&lt;A&amp;B&gt;"));
        assert!(comics_xml.contains(r#"rel="next" href="/opds/all?page=2""#));

        let chapters_xml = build_opds_chapters_feed(&comic, std::slice::from_ref(&chapter));
        assert!(chapters_xml.contains("第01话 &amp; 开始"));
        assert!(chapters_xml.contains(r#"rel="http://opds-spec.org/acquisition""#));
        assert!(chapters_xml.contains(r#"rel="http://vaemendis.net/opds-pse/stream""#));
        assert!(chapters_xml.contains(r#"pse:count="18""#));
        assert!(chapters_xml.contains(r#"pse:lastRead="5""#));
    }

    #[test]
    fn lan_server_enforces_pin_streams_cbz_pages_serves_opds_and_syncs_progress() {
        let temp = tempfile::tempdir().expect("tempdir");
        let shelf = temp.path().join("lan_shelf");
        let comic_dir = shelf.join("局域网测试漫");
        fs::create_dir_all(&comic_dir).expect("mkdir");

        // Build a real PNG inside a CBZ so streaming is zero-extraction
        let png_bytes = {
            let img = image::RgbImage::from_pixel(320, 480, image::Rgb([70, 140, 220]));
            let mut buf = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut buf, image::ImageFormat::Png)
                .expect("encode png");
            buf.into_inner()
        };
        let cbz = comic_dir.join("第01话.cbz");
        {
            let file = fs::File::create(&cbz).expect("create cbz");
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("001.png", opts).expect("start");
            zip.write_all(&png_bytes).expect("write");
            zip.start_file("002.png", opts).expect("start 2");
            zip.write_all(&png_bytes).expect("write 2");
            zip.finish().expect("finish");
        }

        let db_path = shelf.join("manga-library.sqlite");
        let scan = scan_library(&shelf, Some(&db_path)).expect("scan");
        let comic_id = scan.comics[0].id.clone();
        let chapter_id = format!("{comic_id}::第01话.cbz");

        let cfg = LanServerConfig {
            enabled: true,
            port: 0, // Ephemeral port for deterministic unit test
            pin: Some("2468".into()),
            allow_progress_sync: true,
        };
        let mut server =
            LanServerInstance::start_on_bind_addr("127.0.0.1", &cfg, &shelf, &[], Some(&db_path))
                .expect("start lan server");
        let port = server.port();
        assert!(port > 0);
        assert!(server.status().running);
        assert!(server.status().pin_enabled);

        // 1. Unauthenticated OPDS request MUST fail with 401 + Basic Auth challenge
        let (st_unauth, hdr_unauth, _) =
            send_raw_http(port, "GET /opds HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(st_unauth, 401);
        assert!(hdr_unauth.contains("WWW-Authenticate: Basic"));

        // 2. Wrong PIN Basic Auth MUST fail with 401
        let bad_auth = base64_encode_test("user:0000");
        let (st_bad, _, _) = send_raw_http(
            port,
            &format!("GET /opds HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {bad_auth}\r\n\r\n"),
        );
        assert_eq!(st_bad, 401);

        // 3. Valid PIN Basic Auth -> 200 OK OPDS root + comic chapters feed
        let good_auth = base64_encode_test(":2468");
        let (st_opds, _, opds_body) = send_raw_http(
            port,
            &format!("GET /opds HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {good_auth}\r\n\r\n"),
        );
        assert_eq!(st_opds, 200);
        let opds_str = String::from_utf8_lossy(&opds_body);
        assert!(opds_str.contains("/opds/recent") && opds_str.contains("/opds/all"));

        let enc_cid = url_encode(&comic_id);
        let enc_chid = url_encode(&chapter_id);
        let (st_ch, _, ch_body) = send_raw_http(
            port,
            &format!(
                "GET /opds/comics/{enc_cid} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {good_auth}\r\n\r\n"
            ),
        );
        assert_eq!(st_ch, 200);
        assert!(String::from_utf8_lossy(&ch_body).contains("第01话"));

        // 4. Web login with PIN issues HttpOnly cookie and streams CBZ page directly from memory
        let login_body = r#"{"pin":"2468"}"#;
        let (st_login, hdr_login, _) = send_raw_http(
            port,
            &format!(
                "POST /login HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\n\r\n{login_body}",
                login_body.len()
            ),
        );
        assert_eq!(st_login, 200);
        let cookie_line = hdr_login
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
            .expect("set-cookie header");
        let cookie_pair = cookie_line
            .split_once(':')
            .unwrap()
            .1
            .trim()
            .split(';')
            .next()
            .unwrap()
            .trim();

        let (st_page, hdr_page, page_body) = send_raw_http(
            port,
            &format!(
                "GET /media/page?comicId={enc_cid}&chapterId={enc_chid}&page=0 HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: {cookie_pair}\r\n\r\n"
            ),
        );
        assert_eq!(st_page, 200);
        assert!(hdr_page.contains("Content-Type: image/png"));
        assert_eq!(page_body, png_bytes);
        let download = |method: &str| send_raw_http(port, &format!(
            "{method} /opds/download?comicId={enc_cid}&chapterId={enc_chid} HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: {cookie_pair}\r\n\r\n"
        ));
        let (status, headers, body) = download("HEAD");
        assert_eq!(status, 200);
        assert!(headers.contains(&format!("Content-Length: {}", fs::metadata(&cbz).unwrap().len())));
        assert!(body.is_empty());
        assert_eq!(download("GET").2, fs::read(&cbz).unwrap());

        let page_url = || {
            let (status, _, bytes) = send_raw_http(port, &format!(
                "GET /api/chapter/pages?comicId={enc_cid}&chapterId={enc_chid} HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: {cookie_pair}\r\n\r\n"
            ));
            assert_eq!(status, 200);
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            json["pages"][0]["url"].as_str().unwrap().to_string()
        };
        let before = page_url();
        assert!(before.contains("&v="));
        crate::archive_stream::evict_cached_zip_archives_under(&shelf);
        {
            let file = fs::File::create(&cbz).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("next.png", zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(&png_bytes).unwrap();
            zip.finish().unwrap();
        }
        assert_ne!(before, page_url(), "same path replacement must change URL");
        assert!(
            !shelf.join(".manga-library").join("extract").exists(),
            "LAN streaming of CBZ page must NOT extract archive to disk"
        );

        // 5. POST /api/progress persists reading progress to SQLite when allow_progress_sync=true
        let prog_json = serde_json::json!({
            "comicId": comic_id,
            "chapterId": chapter_id,
            "page": 1
        })
        .to_string();
        let (st_prog, _, _) = send_raw_http(
            port,
            &format!(
                "POST /api/progress HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: {cookie_pair}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{prog_json}",
                prog_json.len()
            ),
        );
        assert_eq!(st_prog, 200);
        let synced_comic = UnifiedDbPool::for_db_path(&db_path)
            .with_reader(|db| db.get_comic(&comic_id))
            .expect("read synced comic")
            .expect("comic exists");
        assert_eq!(synced_comic.read_progress_page, 1);

        server.stop();
        assert!(!server.status().running);

        // 6. Verify allow_progress_sync=false rejects POST /api/progress with 403
        let ro_cfg = LanServerConfig {
            enabled: true,
            port: 0,
            pin: None,
            allow_progress_sync: false,
        };
        let mut ro_server = LanServerInstance::start_on_bind_addr(
            "127.0.0.1",
            &ro_cfg,
            &shelf,
            &[],
            Some(&db_path),
        )
        .expect("start ro lan server");
        let (st_ro_prog, _, _) = send_raw_http(
            ro_server.port(),
            &format!(
                "POST /api/progress HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{prog_json}",
                prog_json.len()
            ),
        );
        assert_eq!(st_ro_prog, 403);
        ro_server.stop();
        crate::archive_stream::evict_cached_zip_archives_under(&shelf);
        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn session_token_is_csprng_64_hex_without_deterministic_pin_hash() {
        let t1 = generate_csprng_session_token().expect("csprng token 1");
        let t2 = generate_csprng_session_token().expect("csprng token 2");
        assert_eq!(t1.len(), 64);
        assert_eq!(t2.len(), 64);
        assert!(t1
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert!(t2
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(t1, t2, "consecutive CSPRNG session tokens must differ");

        // Constant-time equality covers equal, same-length diff, length diff, and empty slices
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secret1"));
        assert!(!constant_time_eq(b"", b"a"));
        assert!(constant_time_eq(b"", b""));

        // Verify live login cookie issues a 64-hex random token containing zero PIN hash material
        let temp = tempfile::tempdir().expect("tempdir");
        let shelf = temp.path().join("token_shelf");
        fs::create_dir_all(shelf.join("测试漫")).expect("mkdir");
        let db_path = shelf.join("manga-library.sqlite");
        scan_library(&shelf, Some(&db_path)).expect("scan");

        let cfg = LanServerConfig {
            enabled: true,
            port: 0,
            pin: Some("2468".into()),
            allow_progress_sync: false,
        };
        let mut server =
            LanServerInstance::start_on_bind_addr("127.0.0.1", &cfg, &shelf, &[], Some(&db_path))
                .expect("start server");
        let login_body = r#"{"pin":"2468"}"#;
        let (st, hdr, _) = send_raw_http(
            server.port(),
            &format!(
                "POST /login HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\n\r\n{login_body}",
                login_body.len()
            ),
        );
        assert_eq!(st, 200);
        let cookie_val = hdr
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
            .and_then(|l| l.split_once(':').map(|(_, v)| v.trim()))
            .and_then(|v| v.split(';').next())
            .and_then(|kv| kv.split_once('=').map(|(_, tok)| tok.trim()))
            .expect("session cookie token");
        assert_eq!(cookie_val.len(), 64);
        assert!(cookie_val
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        let legacy_pin_hash = format!("{:016x}", crate::bookshelf::fnv1a64(b"2468"));
        assert!(
            !cookie_val.contains(&legacy_pin_hash),
            "session token must never embed unsalted PIN hash"
        );

        server.stop();
        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn auth_rate_limiter_locks_ip_with_429_after_five_failures() {
        // 1. Unit test AuthRateLimiter state transitions
        let limiter = AuthRateLimiter::default();
        let ip_a = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
        let ip_b = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 11));
        let t0 = Instant::now();
        for _ in 0..4 {
            assert!(limiter.record_failure(ip_a, t0).is_none());
        }
        assert!(limiter.check_locked(ip_a, t0).is_none());
        // 5th failure within 60s window locks ip_a for 60s
        let locked = limiter.record_failure(ip_a, t0);
        assert_eq!(locked, Some(AUTH_RATE_LIMIT_LOCKOUT_SECS));
        assert!(limiter.check_locked(ip_a, t0 + Duration::from_secs(10)).is_some());
        // Different IP is unaffected
        assert!(limiter.check_locked(ip_b, t0 + Duration::from_secs(10)).is_none());
        // Lockout expires after 60s
        assert!(limiter
            .check_locked(ip_a, t0 + Duration::from_secs(AUTH_RATE_LIMIT_LOCKOUT_SECS + 1))
            .is_none());

        // 2. End-to-end HTTP test verifying 429 Too Many Requests + Retry-After on 5th failure
        let temp = tempfile::tempdir().expect("tempdir");
        let shelf = temp.path().join("rate_limit_shelf");
        fs::create_dir_all(shelf.join("测试漫")).expect("mkdir");
        let db_path = shelf.join("manga-library.sqlite");
        scan_library(&shelf, Some(&db_path)).expect("scan");

        let cfg = LanServerConfig {
            enabled: true,
            port: 0,
            pin: Some("9527".into()),
            allow_progress_sync: false,
        };
        let mut server =
            LanServerInstance::start_on_bind_addr("127.0.0.1", &cfg, &shelf, &[], Some(&db_path))
                .expect("start server");
        let port = server.port();

        let bad_login = r#"{"pin":"0000"}"#;
        for attempt in 1..=4 {
            let (st, _, _) = send_raw_http(
                port,
                &format!(
                    "POST /login HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\n\r\n{bad_login}",
                    bad_login.len()
                ),
            );
            assert_eq!(st, 401, "attempt {attempt} should return 401");
        }

        // 5th consecutive wrong PIN must trigger 429 Too Many Requests + Retry-After
        let (st5, hdr5, _) = send_raw_http(
            port,
            &format!(
                "POST /login HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\n\r\n{bad_login}",
                bad_login.len()
            ),
        );
        assert_eq!(st5, 429);
        assert!(hdr5.contains("Retry-After:"));

        // Subsequent request with even the CORRECT PIN must stay locked out with 429
        let good_auth = base64_encode_test(":9527");
        let (st6, hdr6, _) = send_raw_http(
            port,
            &format!(
                "GET /opds HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Basic {good_auth}\r\n\r\n"
            ),
        );
        assert_eq!(st6, 429);
        assert!(hdr6.contains("Retry-After:"));

        server.stop();
        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn api_progress_blocks_csrf_non_json_content_type_and_cross_origin() {
        let temp = tempfile::tempdir().expect("tempdir");
        let shelf = temp.path().join("csrf_shelf");
        let comic_dir = shelf.join("CSRF测试漫");
        let ch_dir = comic_dir.join("第01话");
        fs::create_dir_all(&ch_dir).expect("mkdir");
        let img = image::RgbImage::from_pixel(16, 16, image::Rgb([10, 20, 30]));
        for i in 1..=4 {
            img.save(ch_dir.join(format!("{i:03}.png"))).expect("save png");
        }

        let db_path = shelf.join("manga-library.sqlite");
        let scan = scan_library(&shelf, Some(&db_path)).expect("scan");
        let comic_id = scan.comics[0].id.clone();
        let chapters = UnifiedDbPool::for_db_path(&db_path)
            .with_reader(|db| db.list_chapters_for_comic(&comic_id))
            .expect("list chapters");
        let chapter_id = chapters[0].id.clone();

        let cfg = LanServerConfig {
            enabled: true,
            port: 0,
            pin: None,
            allow_progress_sync: true,
        };
        let mut server =
            LanServerInstance::start_on_bind_addr("127.0.0.1", &cfg, &shelf, &[], Some(&db_path))
                .expect("start server");
        let port = server.port();

        let prog_json = serde_json::json!({
            "comicId": comic_id,
            "chapterId": chapter_id,
            "page": 3
        })
        .to_string();

        // 1. text/plain (simple CSRF form/fetch) -> 403
        let (st_text, _, _) = send_raw_http(
            port,
            &format!(
                "POST /api/progress HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{prog_json}",
                prog_json.len()
            ),
        );
        assert_eq!(st_text, 403);

        // 2. Missing Content-Type -> 403
        let (st_no_ct, _, _) = send_raw_http(
            port,
            &format!(
                "POST /api/progress HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{prog_json}",
                prog_json.len()
            ),
        );
        assert_eq!(st_no_ct, 403);

        // 3. Cross-origin Origin header -> 403
        let (st_xorigin, _, _) = send_raw_http(
            port,
            &format!(
                "POST /api/progress HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{prog_json}",
                prog_json.len()
            ),
        );
        assert_eq!(st_xorigin, 403);

        // 4. Null Origin header (sandboxed iframe CSRF) -> 403
        let (st_null_origin, _, _) = send_raw_http(
            port,
            &format!(
                "POST /api/progress HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: null\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{prog_json}",
                prog_json.len()
            ),
        );
        assert_eq!(st_null_origin, 403);

        // 5. Same-origin Origin + application/json; charset=utf-8 -> 200 OK
        let (st_ok, _, _) = send_raw_http(
            port,
            &format!(
                "POST /api/progress HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n{prog_json}",
                prog_json.len()
            ),
        );
        assert_eq!(st_ok, 200);

        let updated = UnifiedDbPool::for_db_path(&db_path)
            .with_reader(|db| db.get_comic(&comic_id))
            .expect("read comic")
            .expect("comic exists");
        assert_eq!(updated.read_progress_page, 3);

        server.stop();
        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn large_catalog_returns_sixty_naturally_sorted_books_and_reuses_search_order() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("manga-library.sqlite");
        let pool = UnifiedDbPool::for_db_path(&db_path);
        pool.with_writer(|db| {
            db.connection().execute_batch(
                "WITH RECURSIVE n(i) AS (VALUES (1) UNION ALL SELECT i + 1 FROM n WHERE i < 10000)
                 INSERT INTO comics (id, name, location, source_uri)
                 SELECT 'c' || i, 'Book ' || i, 'Book ' || i, '' FROM n;"
            )?;
            Ok(())
        }).unwrap();
        let cfg = LanServerConfig { enabled: true, port: 0, ..Default::default() };
        let mut server = LanServerInstance::start_on_bind_addr(
            "127.0.0.1", &cfg, temp.path(), &[], Some(&db_path),
        ).unwrap();
        let port = server.port();
        let fetch = |query: &str| {
            let (status, _, body) = send_raw_http(port, &format!(
                "GET /api/library?q={query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ));
            assert_eq!(status, 200);
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        };
        let start = Instant::now();
        let page = fetch("");
        let cold = start.elapsed();
        assert_eq!(page["comics"].as_array().unwrap().len(), 60);
        assert_eq!(page["comics"][1]["name"], "Book 2");
        assert_eq!(page["comics"][59]["name"], "Book 60");
        let start = Instant::now();
        assert_eq!(fetch("9999")["comics"][0]["name"], "Book 9999");
        assert_eq!(fetch("10000")["comics"][0]["name"], "Book 10000");
        eprintln!("10k loopback: first page {cold:?}, two warm searches {:?}", start.elapsed());
        server.stop();
        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn api_library_and_opds_default_to_desktop_updated_sort_order() {
        let temp = tempfile::tempdir().expect("tempdir");
        let shelf = temp.path().join("sort_shelf");
        for name in ["Alpha", "Beta", "Gamma", "Delta"] {
            let ch_dir = shelf.join(name).join("第01话");
            fs::create_dir_all(&ch_dir).expect("mkdir");
            let img = image::RgbImage::from_pixel(8, 8, image::Rgb([100, 120, 140]));
            img.save(ch_dir.join("001.png")).expect("save png");
        }

        let db_path = shelf.join("manga-library.sqlite");
        let scan = scan_library(&shelf, Some(&db_path)).expect("scan");
        assert_eq!(scan.comics.len(), 4);

        let pool = UnifiedDbPool::for_db_path(&db_path);
        pool.with_writer(|db| {
            for mut comic in db.list_comics()? {
                match comic.name.as_str() {
                    // Unread update badge: must come first even if shelf_updated_at is slightly older than Beta
                    "Gamma" => {
                        comic.shelf_updated_at = Some("2026-12-09T10:00:00Z".into());
                        comic.shelf_update_note = Some("更新了2话".into());
                        comic.last_read_at = Some("2026-12-01T00:00:00Z".into());
                    }
                    // Newer shelf_updated_at without unread badge: second
                    "Beta" => {
                        comic.shelf_updated_at = Some("2026-12-10T12:00:00Z".into());
                        comic.shelf_update_note = None;
                        comic.last_read_at = Some("2026-12-10T20:00:00Z".into());
                    }
                    // Older shelf_updated_at without unread badge: third
                    "Delta" => {
                        comic.shelf_updated_at = Some("2026-12-05T08:00:00Z".into());
                        comic.shelf_update_note = None;
                        comic.last_read_at = None;
                    }
                    // No shelf_updated_at: last despite alphabetically first ("Alpha")
                    "Alpha" => {
                        comic.shelf_updated_at = None;
                        comic.shelf_update_note = None;
                        comic.last_read_at = Some("2026-12-08T00:00:00Z".into());
                    }
                    _ => {}
                }
                db.upsert_comic(&comic)?;
            }
            Ok(())
        })
        .expect("seed sort timestamps");

        let cfg = LanServerConfig {
            enabled: true,
            port: 0,
            pin: None,
            allow_progress_sync: false,
        };
        let mut server =
            LanServerInstance::start_on_bind_addr("127.0.0.1", &cfg, &shelf, &[], Some(&db_path))
                .expect("start server");
        let port = server.port();

        // 1. Default `/api/library` matches desktop `updated` order + exposes update note/timestamp
        let (st_def, _, body_def) =
            send_raw_http(port, &format!("GET /api/library HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"));
        assert_eq!(st_def, 200);
        let json_def: serde_json::Value = serde_json::from_slice(&body_def).expect("json");
        let names_def: Vec<&str> = json_def["comics"]
            .as_array()
            .expect("comics array")
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(names_def, vec!["Gamma", "Beta", "Delta", "Alpha"]);
        let fetch_page = |cursor: &str| {
            let (status, _, body) = send_raw_http(port, &format!(
                "GET /api/library?limit=2&cursor={cursor} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ));
            assert_eq!(status, 200);
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        };
        let page = fetch_page("");
        assert_eq!(page["comics"].as_array().unwrap().len(), 2);
        let cursor = page["nextCursor"].as_str().unwrap();
        let next = fetch_page(cursor);
        assert_eq!(next["comics"][0]["name"], "Delta");
        assert_eq!(next["comics"][1]["name"], "Alpha");
        assert!(next["nextCursor"].is_null());
        pool.notify_write_committed();
        assert_eq!(fetch_page(cursor)["reset"], true);
        assert_eq!(
            json_def["comics"][0]["shelfUpdateNote"].as_str(),
            Some("更新了2话")
        );
        assert_eq!(
            json_def["comics"][0]["shelfUpdatedAt"].as_str(),
            Some("2026-12-09T10:00:00Z")
        );

        // 2. `/api/library?sort=recent` sorts by lastReadAt desc, unread last
        let (st_rec, _, body_rec) = send_raw_http(
            port,
            &format!("GET /api/library?sort=recent HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(st_rec, 200);
        let json_rec: serde_json::Value = serde_json::from_slice(&body_rec).expect("json");
        let names_rec: Vec<&str> = json_rec["comics"]
            .as_array()
            .expect("comics array")
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(names_rec, vec!["Beta", "Alpha", "Gamma", "Delta"]);

        // 3. `/api/library?sort=title` sorts alphabetically
        let (st_title, _, body_title) = send_raw_http(
            port,
            &format!("GET /api/library?sort=title HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(st_title, 200);
        let json_title: serde_json::Value = serde_json::from_slice(&body_title).expect("json");
        let names_title: Vec<&str> = json_title["comics"]
            .as_array()
            .expect("comics array")
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(names_title, vec!["Alpha", "Beta", "Delta", "Gamma"]);

        // 4. `/opds/all` follows the same desktop `updated` order
        let (st_opds, _, body_opds) = send_raw_http(
            port,
            &format!("GET /opds/all?page=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(st_opds, 200);
        let opds_xml = String::from_utf8_lossy(&body_opds);
        let pos_gamma = opds_xml.find("<title>Gamma</title>").expect("Gamma in OPDS");
        let pos_beta = opds_xml.find("<title>Beta</title>").expect("Beta in OPDS");
        let pos_delta = opds_xml.find("<title>Delta</title>").expect("Delta in OPDS");
        let pos_alpha = opds_xml.find("<title>Alpha</title>").expect("Alpha in OPDS");
        assert!(pos_gamma < pos_beta && pos_beta < pos_delta && pos_delta < pos_alpha);

        // 5. Web SPA `/` defaults to `最近更新` and disables browser caching
        let (st_spa, hdr_spa, body_spa) =
            send_raw_http(port, &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"));
        assert_eq!(st_spa, 200);
        assert!(hdr_spa.contains("Cache-Control: no-store"));
        let spa_html = String::from_utf8_lossy(&body_spa);
        assert!(spa_html.contains(r#"id="sortUpdated" class="pill active""#));
        assert!(spa_html.contains("sort: 'updated'"));

        server.stop();
        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn persisted_lan_session_reuses_token_for_90_days_and_rotates_on_pin_change_or_expiry() {
        let mut state = PersistedLanServerState {
            config: LanServerConfig {
                enabled: true,
                port: DEFAULT_LAN_PORT,
                pin: Some("2468".into()),
                allow_progress_sync: true,
            },
            bookshelf_root: Some(r"E:\书架".into()),
            extra_roots: Vec::new(),
            database_path: None,
            session_token: None,
            session_pin_digest: None,
            session_expires_at: None,
        };

        let t0 = 1_700_000_000u64;
        let tok1 = resolve_or_rotate_session_token(&mut state, Some("2468"), t0).expect("tok1");
        assert!(is_valid_hex_session_token(&tok1));
        assert_eq!(state.session_expires_at, Some(t0 + AUTH_SESSION_TTL_SECS));

        // 30 days later with same PIN: reuses exact same token and slides expiry forward by 90 days
        let t30 = t0 + 30 * 86_400;
        let tok2 = resolve_or_rotate_session_token(&mut state, Some("2468"), t30).expect("tok2");
        assert_eq!(tok1, tok2);
        assert_eq!(state.session_expires_at, Some(t30 + AUTH_SESSION_TTL_SECS));

        // Changing PIN immediately rotates token so old devices must re-authenticate
        let tok3 = resolve_or_rotate_session_token(&mut state, Some("9999"), t30 + 60).expect("tok3");
        assert_ne!(tok2, tok3);

        // Exceeding 90-day TTL rotates token
        let t_expired = state.session_expires_at.unwrap() + 1;
        let tok4 = resolve_or_rotate_session_token(&mut state, Some("9999"), t_expired).expect("tok4");
        assert_ne!(tok3, tok4);

        // Cookie header carries 90-day Max-Age
        let cookie = build_auth_cookie_header(&tok4);
        assert!(cookie.contains(&format!("Max-Age={AUTH_SESSION_TTL_SECS}")));
    }
}
