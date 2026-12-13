use crate::{
    bookshelf::{
        collect_image_pages_public, compare_page_paths_public, fnv1a64, is_epub_archive,
        is_image_name_public, is_streaming_zip_archive, list_chapter_pages_with_progress,
        natural_cmp_public,
    },
    comic_info::{generate_comic_info_xml, parse_comic_info_xml, ComicInfoMetadata},
    domain::{
        normalize_path_key, path_is_under, same_path, strip_windows_verbatim_path, ChapterPageMeta,
        ExtractProgress,
    },
};
use anyhow::{bail, Context, Result};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufWriter, Cursor, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub const ZIP_PAGE_PREFIX: &str = "zip://";
const MAX_OPEN_ZIP_ARCHIVES: usize = 8;
const ZIP_POOL_SHARDS: usize = 4;
const MAX_PAGE_META_CACHE_ENTRIES: usize = 64;
const MAX_SINGLE_PAGE_BYTES: u64 = 128 * 1024 * 1024;
const HEADER_PROBE_INITIAL_BYTES: u64 = 64 * 1024;
const HEADER_PROBE_EXTENDED_BYTES: u64 = 512 * 1024;
const EPUB_MIN_IMAGE_DIMENSION: u32 = 120;
const EPUB_MAX_XML_BYTES: u64 = 4 * 1024 * 1024;

const ALLOWED_COMIC_CORS_ORIGINS: &[&str] = &[
    "http://tauri.localhost",
    "https://tauri.localhost",
    "tauri://localhost",
];
const DEFAULT_COMIC_CORS_ORIGIN: &str = "http://tauri.localhost";

static CACHE_CLOCK: AtomicU64 = AtomicU64::new(1);
static CBZ_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
struct AuthorizedRootEntry {
    canonical: PathBuf,
    raw: PathBuf,
}

static AUTHORIZED_COMIC_ROOTS: OnceLock<Mutex<Vec<AuthorizedRootEntry>>> = OnceLock::new();
static OPEN_ZIP_CACHE: OnceLock<Mutex<Vec<ZipCacheSlot>>> = OnceLock::new();
static PAGE_META_CACHE: OnceLock<Mutex<HashMap<String, PageMetaCacheEntry>>> = OnceLock::new();

struct ZipHandlePool {
    archive_path: PathBuf,
    shards: Vec<Mutex<Option<zip::ZipArchive<fs::File>>>>,
    rr: AtomicUsize,
}

impl ZipHandlePool {
    fn new(archive_path: PathBuf, initial: zip::ZipArchive<fs::File>) -> Self {
        let mut shards = Vec::with_capacity(ZIP_POOL_SHARDS);
        shards.push(Mutex::new(Some(initial)));
        for _ in 1..ZIP_POOL_SHARDS {
            shards.push(Mutex::new(None));
        }
        Self {
            archive_path,
            shards,
            rr: AtomicUsize::new(0),
        }
    }

    fn with_archive<T>(
        &self,
        op: impl FnOnce(&mut zip::ZipArchive<fs::File>) -> Result<T>,
    ) -> Result<T> {
        let count = self.shards.len().max(1);
        let start = self.rr.fetch_add(1, Ordering::Relaxed) % count;

        for offset in 0..count {
            let idx = (start + offset) % count;
            if let Ok(mut guard) = self.shards[idx].try_lock() {
                if guard.is_none() {
                    let file = fs::File::open(&self.archive_path).with_context(|| {
                        format!("打开压缩包失败: {}", self.archive_path.display())
                    })?;
                    let archive = zip::ZipArchive::new(file).with_context(|| {
                        format!("解析 ZIP 目录失败: {}", self.archive_path.display())
                    })?;
                    *guard = Some(archive);
                }
                return op(guard.as_mut().expect("zip shard initialized"));
            }
        }

        let mut guard = self.shards[start]
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if guard.is_none() {
            let file = fs::File::open(&self.archive_path)
                .with_context(|| format!("打开压缩包失败: {}", self.archive_path.display()))?;
            let archive = zip::ZipArchive::new(file)
                .with_context(|| format!("解析 ZIP 目录失败: {}", self.archive_path.display()))?;
            *guard = Some(archive);
        }
        op(guard.as_mut().expect("zip shard initialized"))
    }
}

struct ZipCacheSlot {
    key: String,
    archive_path: PathBuf,
    file_len: u64,
    mtime_millis: u128,
    last_used: u64,
    pool: Arc<ZipHandlePool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PageMetaValidator {
    Archive {
        file_len: u64,
        mtime_millis: u128,
    },
    Directory {
        image_count: usize,
        signature_hash: u64,
    },
}

struct PageMetaCacheEntry {
    validator: PageMetaValidator,
    last_used: u64,
    metas: Vec<ChapterPageMeta>,
}

#[derive(Debug, Clone)]
pub struct ComicProtocolResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub cache_control: Option<&'static str>,
    pub content_length: Option<usize>,
    pub body: Vec<u8>,
}

fn next_tick() -> u64 {
    CACHE_CLOCK.fetch_add(1, Ordering::Relaxed)
}

fn modified_millis(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .unwrap_or(SystemTime::UNIX_EPOCH)
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

pub fn is_zip_page_token(raw: &str) -> bool {
    raw.starts_with(ZIP_PAGE_PREFIX)
}

fn archive_version_fingerprint(archive_path: &Path) -> Option<String> {
    let meta = fs::metadata(archive_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some(format!("{mtime_secs}-{}", meta.len()))
}

fn strip_zip_entry_version_query(entry_part: &str) -> (&str, Option<&str>) {
    if let Some((entry, ver)) = entry_part.rsplit_once("?v=") {
        if !entry.is_empty()
            && !ver.is_empty()
            && ver
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'-')
        {
            return (entry, Some(ver));
        }
    }
    (entry_part, None)
}

pub fn build_zip_page_token(archive_path: &Path, entry_name: &str) -> String {
    let resolved = fs::canonicalize(archive_path).unwrap_or_else(|_| archive_path.to_path_buf());
    let stripped = strip_windows_verbatim_path(&resolved);
    let normalized = stripped.to_string_lossy().replace('\\', "/");
    let clean_entry = strip_zip_entry_version_query(entry_name).0;
    if let Some(ver) = archive_version_fingerprint(&resolved) {
        format!("{ZIP_PAGE_PREFIX}{normalized}::{clean_entry}?v={ver}")
    } else {
        format!("{ZIP_PAGE_PREFIX}{normalized}::{clean_entry}")
    }
}

pub fn parse_zip_page_token(raw: &str) -> Option<(PathBuf, String)> {
    let rest = raw.strip_prefix(ZIP_PAGE_PREFIX)?;
    let (archive_part, entry_part) = rest.split_once("::")?;
    let archive_trimmed = archive_part.trim();
    let (clean_entry, _) = strip_zip_entry_version_query(entry_part);
    if archive_trimmed.is_empty() || clean_entry.is_empty() {
        return None;
    }
    Some((PathBuf::from(archive_trimmed), clean_entry.to_string()))
}

fn zip_page_token_has_version(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix(ZIP_PAGE_PREFIX) else {
        return false;
    };
    let Some((_, entry_part)) = rest.split_once("::") else {
        return false;
    };
    strip_zip_entry_version_query(entry_part).1.is_some()
}

pub(crate) fn is_unc_or_device_path_str(raw: &str) -> bool {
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
    let stripped = crate::domain::strip_windows_verbatim_prefix(trimmed);
    if stripped.replace('\\', "/").starts_with("//") {
        return true;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if let Some(Component::Prefix(prefix)) = Path::new(trimmed).components().next() {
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

fn build_authorized_root_entry(path: &Path) -> Option<AuthorizedRootEntry> {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = strip_windows_verbatim_path(Path::new(trimmed));
    if !crate::is_safe_asset_root(&stripped) {
        return None;
    }
    let canonical = fs::canonicalize(&stripped)
        .map(|p| strip_windows_verbatim_path(&p))
        .unwrap_or_else(|_| stripped.clone());
    Some(AuthorizedRootEntry {
        canonical,
        raw: stripped,
    })
}

pub fn register_authorized_comic_root(path: &Path) {
    let Some(entry) = build_authorized_root_entry(path) else {
        return;
    };
    let slot = AUTHORIZED_COMIC_ROOTS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = slot.lock() {
        if !guard
            .iter()
            .any(|existing| same_path(&existing.canonical, &entry.canonical))
        {
            guard.push(entry);
        }
    }
}

/// Atomically replaces all authorized comic bookshelf roots (e.g. when switching bookshelves)
/// so previously opened bookshelves cannot be accessed via stale `comic://` URLs.
pub fn replace_authorized_comic_roots(roots: &[PathBuf]) {
    let mut next_entries: Vec<AuthorizedRootEntry> = Vec::with_capacity(roots.len());
    for root in roots {
        if let Some(entry) = build_authorized_root_entry(root) {
            if !next_entries
                .iter()
                .any(|existing| same_path(&existing.canonical, &entry.canonical))
            {
                next_entries.push(entry);
            }
        }
    }
    let slot = AUTHORIZED_COMIC_ROOTS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = slot.lock() {
        *guard = next_entries;
    }
}

#[cfg(test)]
pub(crate) fn clear_authorized_comic_roots_for_test() {
    if let Some(slot) = AUTHORIZED_COMIC_ROOTS.get() {
        if let Ok(mut guard) = slot.lock() {
            guard.clear();
        }
    }
}

fn authorized_comic_root_entries_snapshot() -> Vec<AuthorizedRootEntry> {
    let mut entries = AUTHORIZED_COMIC_ROOTS
        .get()
        .and_then(|slot| slot.lock().ok())
        .map(|guard| guard.clone())
        .unwrap_or_default();
    if let Some(active) = crate::mangacon::worker_state::get_active_bookshelf_root() {
        if let Some(entry) = build_authorized_root_entry(&active) {
            if !entries
                .iter()
                .any(|existing| same_path(&existing.canonical, &entry.canonical))
            {
                entries.push(entry);
            }
        }
    }
    entries
}

pub(crate) fn authorized_comic_roots_snapshot() -> Vec<PathBuf> {
    authorized_comic_root_entries_snapshot()
        .into_iter()
        .map(|entry| entry.canonical)
        .collect()
}

fn has_parent_traversal(path: &Path) -> bool {
    path.components().any(|comp| matches!(comp, Component::ParentDir))
}

fn is_under_manga_library_internal(path: &Path) -> bool {
    path.components().any(|comp| {
        comp.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(".manga-library"))
    })
}

fn is_strictly_under_entry_lexically(candidate: &Path, entry: &AuthorizedRootEntry) -> bool {
    (path_is_under(candidate, &entry.canonical) && !same_path(candidate, &entry.canonical))
        || (path_is_under(candidate, &entry.raw) && !same_path(candidate, &entry.raw))
}

pub fn verify_authorized_comic_archive(
    archive_path: &Path,
) -> std::result::Result<PathBuf, (u16, &'static str)> {
    let raw_str = archive_path.to_string_lossy();
    let trimmed = raw_str.trim();
    if trimmed.is_empty() || has_parent_traversal(archive_path) {
        return Err((403, "Forbidden archive path"));
    }
    let stripped_archive = strip_windows_verbatim_path(Path::new(trimmed));
    if !is_streaming_zip_archive(&stripped_archive)
        || is_under_manga_library_internal(&stripped_archive)
    {
        return Err((403, "Unsupported or forbidden archive path"));
    }

    let entries = authorized_comic_root_entries_snapshot();
    if entries.is_empty() {
        return Err((403, "No authorized bookshelf roots"));
    }

    // Stage 1: PURE LEXICAL CHECK BEFORE ANY FILESYSTEM SYSCALL (`is_file` / `canonicalize`)
    // Prevents SMB/NTLM hash leakage via unauthorized UNC paths and blocks arbitrary path probing.
    let target_is_unc = is_unc_or_device_path_str(trimmed);
    let lexically_allowed = entries.iter().any(|entry| {
        let root_is_unc = is_unc_or_device_path_str(&entry.canonical.to_string_lossy())
            || is_unc_or_device_path_str(&entry.raw.to_string_lossy());
        if target_is_unc && !root_is_unc {
            return false;
        }
        is_strictly_under_entry_lexically(&stripped_archive, entry)
    });
    if !lexically_allowed {
        return Err((
            403,
            if target_is_unc {
                "Forbidden unauthorized UNC archive path"
            } else {
                "Archive is outside authorized bookshelf roots"
            },
        ));
    }

    // Stage 2: Disk verification & canonicalization (defeats symlink escapes after lexical gate)
    if !stripped_archive.is_file() {
        return Err((404, "Archive not found"));
    }
    let canon_archive = fs::canonicalize(&stripped_archive)
        .map(|p| strip_windows_verbatim_path(&p))
        .map_err(|_| (404, "Archive not found"))?;
    if !is_streaming_zip_archive(&canon_archive) || is_under_manga_library_internal(&canon_archive)
    {
        return Err((403, "Forbidden archive path"));
    }
    let canon_is_unc = is_unc_or_device_path_str(&canon_archive.to_string_lossy());
    let allowed = entries.iter().any(|entry| {
        if !crate::is_safe_asset_root(&entry.canonical) {
            return false;
        }
        let root_is_unc = is_unc_or_device_path_str(&entry.canonical.to_string_lossy());
        if canon_is_unc && !root_is_unc {
            return false;
        }
        let canon_root = fs::canonicalize(&entry.canonical)
            .map(|p| strip_windows_verbatim_path(&p))
            .unwrap_or_else(|_| entry.canonical.clone());
        path_is_under(&canon_archive, &canon_root) && !same_path(&canon_archive, &canon_root)
    });
    if !allowed {
        return Err((403, "Archive is outside authorized bookshelf roots"));
    }
    Ok(canon_archive)
}

fn open_zip_cache() -> &'static Mutex<Vec<ZipCacheSlot>> {
    OPEN_ZIP_CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn page_meta_cache() -> &'static Mutex<HashMap<String, PageMetaCacheEntry>> {
    PAGE_META_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn evict_cached_zip_archive(archive_path: &Path) {
    let key = normalize_path_key(archive_path);
    if let Ok(mut guard) = open_zip_cache().lock() {
        guard.retain(|slot| slot.key != key && !same_path(&slot.archive_path, archive_path));
    }
    if let Ok(mut guard) = page_meta_cache().lock() {
        guard.remove(&key);
    }
}

pub fn evict_cached_zip_archives_under(dir_or_file: &Path) {
    let key = normalize_path_key(dir_or_file);
    let prefix = format!("{key}/");
    if let Ok(mut guard) = open_zip_cache().lock() {
        guard.retain(|slot| {
            slot.key != key
                && !slot.key.starts_with(&prefix)
                && !path_is_under(&slot.archive_path, dir_or_file)
        });
    }
    if let Ok(mut guard) = page_meta_cache().lock() {
        guard.retain(|k, _| k != &key && !k.starts_with(&prefix));
    }
}

#[cfg(test)]
pub(crate) fn cached_open_zip_count_for_test() -> usize {
    open_zip_cache()
        .lock()
        .map(|g| g.len())
        .unwrap_or(0)
}

#[cfg(test)]
pub(crate) fn clear_caches_for_test() {
    if let Ok(mut guard) = open_zip_cache().lock() {
        guard.clear();
    }
    if let Ok(mut guard) = page_meta_cache().lock() {
        guard.clear();
    }
}

fn get_or_open_zip_pool(archive_path: &Path) -> Result<Arc<ZipHandlePool>> {
    let meta = fs::metadata(archive_path)
        .with_context(|| format!("读取压缩包元数据失败: {}", archive_path.display()))?;
    if !meta.is_file() {
        bail!("目标不是有效的压缩包文件: {}", archive_path.display());
    }
    let file_len = meta.len();
    let mtime_millis = modified_millis(&meta);
    let key = normalize_path_key(archive_path);

    {
        let mut guard = open_zip_cache()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(slot) = guard.iter_mut().find(|s| s.key == key) {
            if slot.file_len == file_len && slot.mtime_millis == mtime_millis {
                slot.last_used = next_tick();
                return Ok(Arc::clone(&slot.pool));
            }
        }
        guard.retain(|s| s.key != key);
    }

    let file = fs::File::open(archive_path)
        .with_context(|| format!("打开压缩包失败: {}", archive_path.display()))?;
    let archive = zip::ZipArchive::new(file)
        .with_context(|| format!("解析 ZIP 目录失败: {}", archive_path.display()))?;
    let pool = Arc::new(ZipHandlePool::new(archive_path.to_path_buf(), archive));

    let mut guard = open_zip_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if let Some(existing) = guard.iter_mut().find(|s| s.key == key) {
        if existing.file_len == file_len && existing.mtime_millis == mtime_millis {
            existing.last_used = next_tick();
            return Ok(Arc::clone(&existing.pool));
        }
        guard.retain(|s| s.key != key);
    }
    if guard.len() >= MAX_OPEN_ZIP_ARCHIVES {
        if let Some((lru_idx, _)) = guard
            .iter()
            .enumerate()
            .min_by_key(|(_, slot)| slot.last_used)
        {
            guard.remove(lru_idx);
        }
    }
    guard.push(ZipCacheSlot {
        key,
        archive_path: archive_path.to_path_buf(),
        file_len,
        mtime_millis,
        last_used: next_tick(),
        pool: Arc::clone(&pool),
    });
    Ok(pool)
}

pub fn read_zip_entry_bytes(archive_path: &Path, entry_name: &str) -> Result<Vec<u8>> {
    let clean_entry_name = strip_zip_entry_version_query(entry_name).0;
    let pool = get_or_open_zip_pool(archive_path)?;
    pool.with_archive(|archive| {
        let resolved_name = match archive.by_name(clean_entry_name) {
            Ok(mut entry) => {
                if !entry.is_file() {
                    bail!("ZIP 条目不是文件: {clean_entry_name}");
                }
                let cap = entry.size().min(MAX_SINGLE_PAGE_BYTES) as usize;
                let mut buf = Vec::with_capacity(cap.min(4 * 1024 * 1024));
                entry
                    .by_ref()
                    .take(MAX_SINGLE_PAGE_BYTES)
                    .read_to_end(&mut buf)?;
                return Ok(buf);
            }
            Err(_) => {
                let alt = if clean_entry_name.contains('/') {
                    clean_entry_name.replace('/', "\\")
                } else {
                    clean_entry_name.replace('\\', "/")
                };
                if alt != clean_entry_name {
                    alt
                } else {
                    bail!("ZIP 中未找到条目: {clean_entry_name}");
                }
            }
        };

        let mut entry = archive
            .by_name(&resolved_name)
            .with_context(|| format!("ZIP 中未找到条目: {clean_entry_name}"))?;
        if !entry.is_file() {
            bail!("ZIP 条目不是文件: {clean_entry_name}");
        }
        let cap = entry.size().min(MAX_SINGLE_PAGE_BYTES) as usize;
        let mut buf = Vec::with_capacity(cap.min(4 * 1024 * 1024));
        entry
            .by_ref()
            .take(MAX_SINGLE_PAGE_BYTES)
            .read_to_end(&mut buf)?;
        Ok(buf)
    })
}

fn is_ignored_zip_entry_name(name: &str) -> bool {
    let norm = name.replace('\\', "/");
    for part in norm.split('/') {
        let trimmed = part.trim();
        if trimmed.eq_ignore_ascii_case("__MACOSX") || trimmed.starts_with("._") {
            return true;
        }
    }
    false
}

fn looks_like_epub_icon_path(name: &str) -> bool {
    let lower = name.replace('\\', "/").to_ascii_lowercase();
    if lower.contains("/icons/") || lower.contains("/icon/") || lower.starts_with("icons/") {
        return true;
    }
    let stem = Path::new(&lower)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    matches!(
        stem,
        "icon" | "favicon" | "logo" | "bullet" | "arrow" | "apple-touch-icon" | "spacer"
    ) || stem.starts_with("favicon")
        || stem.starts_with("icon_")
        || stem.starts_with("icon-")
}

/// Pure-Rust ISOBMFF/AVIF header dimension sniffer (zero C dependencies).
/// Verifies `ftyp` contains `avif`/`avis` (or `mif1`/`miaf` paired with `avif`/`avis`)
/// and extracts 32-bit `(width, height)` from `meta -> iprp -> ipco -> ispe` boxes.
pub fn parse_avif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    fn read_box_header(data: &[u8], offset: usize) -> Option<([u8; 4], usize, usize)> {
        if offset + 8 > data.len() {
            return None;
        }
        let size32 = u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        let box_type: [u8; 4] = data[offset + 4..offset + 8].try_into().ok()?;
        let (header_len, box_end) = match size32 {
            0 => (8usize, data.len()),
            1 => {
                if offset + 16 > data.len() {
                    return None;
                }
                let size64 = u64::from_be_bytes(data[offset + 8..offset + 16].try_into().ok()?);
                let total = usize::try_from(size64).ok()?;
                if total < 16 {
                    return None;
                }
                (16usize, offset.checked_add(total)?.min(data.len()))
            }
            n if n >= 8 => (8usize, offset.checked_add(n)?.min(data.len())),
            _ => return None,
        };
        let payload_start = offset.checked_add(header_len)?;
        if payload_start > box_end {
            return None;
        }
        Some((box_type, payload_start, box_end))
    }

    fn is_avif_ftyp(payload: &[u8]) -> bool {
        if payload.len() < 8 {
            return false;
        }
        let major = &payload[0..4];
        if major == b"avif" || major == b"avis" {
            return true;
        }
        let mut pos = 8usize;
        while pos + 4 <= payload.len() {
            let brand = &payload[pos..pos + 4];
            if brand == b"avif" || brand == b"avis" {
                return true;
            }
            pos += 4;
        }
        false
    }

    fn collect_ispe_boxes(data: &[u8], depth: usize, out: &mut Vec<(u32, u32)>) {
        if depth > 6 {
            return;
        }
        let mut offset = 0usize;
        while offset + 8 <= data.len() {
            let Some((box_type, payload_start, box_end)) = read_box_header(data, offset) else {
                break;
            };
            let payload = &data[payload_start..box_end];
            if &box_type == b"ispe" {
                if payload.len() >= 12 {
                    let width = u32::from_be_bytes([
                        payload[4], payload[5], payload[6], payload[7],
                    ]);
                    let height = u32::from_be_bytes([
                        payload[8], payload[9], payload[10], payload[11],
                    ]);
                    if width > 0 && height > 0 && width <= 65535 && height <= 65535 {
                        out.push((width, height));
                    }
                }
            } else if &box_type == b"meta" {
                // `meta` is a FullBox (4-byte version + flags precede child boxes).
                if payload.len() >= 4 {
                    collect_ispe_boxes(&payload[4..], depth + 1, out);
                }
            } else if &box_type == b"iprp" || &box_type == b"ipco" {
                collect_ispe_boxes(payload, depth + 1, out);
            }
            if box_end <= offset {
                break;
            }
            offset = box_end;
        }
    }

    // Verify top-level `ftyp` identifies AVIF
    let mut offset = 0usize;
    let mut verified_avif = false;
    let mut ispe_dims: Vec<(u32, u32)> = Vec::new();
    while offset + 8 <= bytes.len() {
        let Some((box_type, payload_start, box_end)) = read_box_header(bytes, offset) else {
            break;
        };
        let payload = &bytes[payload_start..box_end];
        if &box_type == b"ftyp" {
            if is_avif_ftyp(payload) {
                verified_avif = true;
            } else {
                return None;
            }
        } else if &box_type == b"meta" && verified_avif && payload.len() >= 4 {
            collect_ispe_boxes(&payload[4..], 1, &mut ispe_dims);
        }
        if box_end <= offset {
            break;
        }
        offset = box_end;
    }
    if !verified_avif || ispe_dims.is_empty() {
        return None;
    }
    // Prefer the largest spatial extent (primary image over embedded thumbnail)
    ispe_dims
        .into_iter()
        .max_by_key(|&(w, h)| (w as u64).saturating_mul(h as u64))
}

pub fn read_image_dimensions_from_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        if let Some(dims) = parse_avif_dimensions(bytes) {
            return Some(dims);
        }
    }
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

pub fn read_image_dimensions_from_file(path: &Path) -> Option<(u32, u32)> {
    let mut file = fs::File::open(path).ok()?;
    read_image_dimensions_from_reader(&mut file)
}

fn read_image_dimensions_from_reader<R: Read>(reader: &mut R) -> Option<(u32, u32)> {
    let mut buf = Vec::with_capacity(16 * 1024);
    reader
        .by_ref()
        .take(HEADER_PROBE_INITIAL_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() {
        return None;
    }
    if let Some(dims) = read_image_dimensions_from_bytes(&buf) {
        return Some(dims);
    }
    if buf.len() as u64 >= HEADER_PROBE_INITIAL_BYTES {
        let _ = reader
            .by_ref()
            .take(HEADER_PROBE_EXTENDED_BYTES)
            .read_to_end(&mut buf);
        if let Some(dims) = read_image_dimensions_from_bytes(&buf) {
            return Some(dims);
        }
    }
    None
}

fn xml_unescape_attr(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn extract_xml_attr(tag_body: &str, attr_name: &str) -> Option<String> {
    let bytes = tag_body.as_bytes();
    let needle = attr_name.as_bytes();
    let mut i = 0usize;
    while i + needle.len() < bytes.len() {
        let boundary_ok = i == 0
            || bytes[i - 1].is_ascii_whitespace()
            || bytes[i - 1] == b'/'
            || bytes[i - 1] == b'<';
        if boundary_ok && bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            let mut j = i + needle.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    let val_start = j + 1;
                    if let Some(rel_end) = bytes[val_start..].iter().position(|&b| b == quote) {
                        let raw = &tag_body[val_start..val_start + rel_end];
                        return Some(xml_unescape_attr(raw.trim()));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn iter_xml_tag_bodies<'a>(xml: &'a str, tag_names: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = xml[cursor..].find('<') {
        let start = cursor + rel_start;
        let rest = &xml[start + 1..];
        let Some(rel_end) = rest.find('>') else {
            break;
        };
        let inside = &rest[..rel_end];
        cursor = start + 1 + rel_end + 1;
        let trimmed = inside.trim_start();
        if trimmed.starts_with(['/', '!', '?']) {
            continue;
        }
        let name_end = trimmed
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(trimmed.len());
        let raw_name = &trimmed[..name_end];
        let local_name = raw_name.rsplit(':').next().unwrap_or(raw_name);
        if tag_names
            .iter()
            .any(|expected| local_name.eq_ignore_ascii_case(expected))
        {
            out.push(&trimmed[name_end..]);
        }
    }
    out
}

fn resolve_epub_relative_path(base_dir: &str, href: &str) -> String {
    let without_frag = href.split(['#', '?']).next().unwrap_or(href).trim();
    let decoded = percent_decode_uri_component(without_frag).replace('\\', "/");
    let combined = if decoded.starts_with('/') || base_dir.is_empty() {
        decoded.trim_start_matches('/').to_string()
    } else {
        format!("{}/{}", base_dir.trim_end_matches('/'), decoded)
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn epub_parent_dir(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

fn read_zip_text_entry_case_insensitive(
    archive: &mut zip::ZipArchive<fs::File>,
    target_path: &str,
) -> Option<String> {
    let norm_target = target_path.replace('\\', "/").trim_start_matches('/').to_string();
    if let Ok(mut entry) = archive.by_name(&norm_target) {
        if entry.is_file() {
            let mut buf = Vec::new();
            if entry
                .by_ref()
                .take(EPUB_MAX_XML_BYTES)
                .read_to_end(&mut buf)
                .is_ok()
            {
                return Some(String::from_utf8_lossy(&buf).into_owned());
            }
        }
    }
    for idx in 0..archive.len() {
        if let Ok(mut entry) = archive.by_index(idx) {
            if !entry.is_file() {
                continue;
            }
            let name = entry.name().replace('\\', "/");
            if name.trim_start_matches('/').eq_ignore_ascii_case(&norm_target) {
                let mut buf = Vec::new();
                if entry
                    .by_ref()
                    .take(EPUB_MAX_XML_BYTES)
                    .read_to_end(&mut buf)
                    .is_ok()
                {
                    return Some(String::from_utf8_lossy(&buf).into_owned());
                }
            }
        }
    }
    None
}

fn extract_epub_spine_image_order(archive: &mut zip::ZipArchive<fs::File>) -> Vec<String> {
    let Some(container_xml) =
        read_zip_text_entry_case_insensitive(archive, "META-INF/container.xml")
    else {
        return Vec::new();
    };
    let opf_path = iter_xml_tag_bodies(&container_xml, &["rootfile"])
        .into_iter()
        .find_map(|body| extract_xml_attr(body, "full-path"))
        .map(|p| resolve_epub_relative_path("", &p));
    let Some(opf_path) = opf_path.filter(|p| !p.is_empty()) else {
        return Vec::new();
    };
    let Some(opf_xml) = read_zip_text_entry_case_insensitive(archive, &opf_path) else {
        return Vec::new();
    };
    let opf_dir = epub_parent_dir(&opf_path).to_string();

    // Parse <manifest> items: id -> (resolved_path, media_type)
    let mut manifest: HashMap<String, (String, String)> = HashMap::new();
    for body in iter_xml_tag_bodies(&opf_xml, &["item"]) {
        let Some(id) = extract_xml_attr(body, "id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(href) = extract_xml_attr(body, "href").filter(|s| !s.is_empty()) else {
            continue;
        };
        let media_type = extract_xml_attr(body, "media-type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let resolved = resolve_epub_relative_path(&opf_dir, &href);
        if !resolved.is_empty() {
            manifest.insert(id, (resolved, media_type));
        }
    }

    // Parse <spine> <itemref idref="..."/> in exact reading order
    let mut ordered_images: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for body in iter_xml_tag_bodies(&opf_xml, &["itemref"]) {
        let Some(idref) = extract_xml_attr(body, "idref").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some((item_path, media_type)) = manifest.get(&idref) else {
            continue;
        };
        if media_type.starts_with("image/") || is_image_name_public(item_path) {
            let key = item_path.to_ascii_lowercase();
            if seen.insert(key) {
                ordered_images.push(item_path.clone());
            }
            continue;
        }
        let is_doc = media_type.contains("html")
            || media_type.contains("xml")
            || media_type.contains("svg")
            || Path::new(item_path)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "xhtml" | "html" | "htm" | "xml" | "svg"
                    )
                });
        if !is_doc {
            continue;
        }
        let Some(doc_xml) = read_zip_text_entry_case_insensitive(archive, item_path) else {
            continue;
        };
        let doc_dir = epub_parent_dir(item_path);
        for img_body in iter_xml_tag_bodies(&doc_xml, &["img", "image"]) {
            let href = extract_xml_attr(img_body, "src")
                .or_else(|| extract_xml_attr(img_body, "xlink:href"))
                .or_else(|| extract_xml_attr(img_body, "href"));
            let Some(href) = href.filter(|s| !s.is_empty()) else {
                continue;
            };
            if href.starts_with("data:")
                || href.starts_with("http://")
                || href.starts_with("https://")
            {
                continue;
            }
            let resolved_img = resolve_epub_relative_path(doc_dir, &href);
            if !resolved_img.is_empty() && is_image_name_public(&resolved_img) {
                let key = resolved_img.to_ascii_lowercase();
                if seen.insert(key) {
                    ordered_images.push(resolved_img);
                }
            }
        }
    }

    ordered_images
}

struct ZipImageEntryInfo {
    name: String,
    size: u64,
    dims: Option<(u32, u32)>,
}

fn scan_zip_image_entries(
    archive_path: &Path,
    need_dimensions: bool,
) -> Result<Vec<ZipImageEntryInfo>> {
    let epub = is_epub_archive(archive_path);
    let pool = get_or_open_zip_pool(archive_path)?;
    pool.with_archive(|archive| {
        let epub_spine_order = if epub {
            extract_epub_spine_image_order(archive)
        } else {
            Vec::new()
        };

        let mut entries: Vec<ZipImageEntryInfo> = Vec::new();
        for idx in 0..archive.len() {
            let mut entry = archive.by_index(idx)?;
            if !entry.is_file() {
                continue;
            }
            let name = entry.name().to_string();
            if is_ignored_zip_entry_name(&name) || !is_image_name_public(&name) {
                continue;
            }
            let size = entry.size();
            if epub && size == 0 {
                continue;
            }
            let dims = if need_dimensions || epub {
                read_image_dimensions_from_reader(&mut entry)
            } else {
                None
            };
            if epub {
                if let Some((w, h)) = dims {
                    if w < EPUB_MIN_IMAGE_DIMENSION && h < EPUB_MIN_IMAGE_DIMENSION {
                        continue;
                    }
                }
            }
            entries.push(ZipImageEntryInfo { name, size, dims });
        }

        if epub && entries.len() > 1 {
            let has_non_icon = entries.iter().any(|e| {
                !looks_like_epub_icon_path(&e.name)
                    && (e.dims.is_some_and(|(w, h)| {
                        w >= EPUB_MIN_IMAGE_DIMENSION || h >= EPUB_MIN_IMAGE_DIMENSION
                    }) || e.size >= 4096)
            });
            if has_non_icon {
                entries.retain(|e| {
                    !(looks_like_epub_icon_path(&e.name)
                        && e.dims.is_none_or(|(w, h)| w < 256 && h < 256)
                        && e.size < 16 * 1024)
                });
            }
        }

        if epub && !epub_spine_order.is_empty() {
            let mut by_norm_lower: HashMap<String, ZipImageEntryInfo> =
                HashMap::with_capacity(entries.len());
            for entry in entries {
                let norm = entry
                    .name
                    .replace('\\', "/")
                    .trim_start_matches('/')
                    .to_ascii_lowercase();
                by_norm_lower.entry(norm).or_insert(entry);
            }
            let mut spine_ordered: Vec<ZipImageEntryInfo> =
                Vec::with_capacity(epub_spine_order.len());
            for spine_img in &epub_spine_order {
                let key = spine_img
                    .replace('\\', "/")
                    .trim_start_matches('/')
                    .to_ascii_lowercase();
                if let Some(matched) = by_norm_lower.remove(&key) {
                    spine_ordered.push(matched);
                }
            }
            if !spine_ordered.is_empty() {
                return Ok(spine_ordered);
            }
            // Spine references matched zero valid images -> restore remaining entries and fall back
            entries = by_norm_lower.into_values().collect();
        }

        entries.sort_by(|a, b| {
            let a_norm = a.name.replace('\\', "/");
            let b_norm = b.name.replace('\\', "/");
            natural_cmp_public(&a_norm, &b_norm).then_with(|| a.name.cmp(&b.name))
        });

        Ok(entries)
    })
}

pub fn list_zip_page_tokens(archive_path: &Path) -> Result<Vec<String>> {
    let key = normalize_path_key(archive_path);
    if let Ok(meta) = fs::metadata(archive_path) {
        let validator = PageMetaValidator::Archive {
            file_len: meta.len(),
            mtime_millis: modified_millis(&meta),
        };
        if let Ok(mut guard) = page_meta_cache().lock() {
            if let Some(cached) = guard.get_mut(&key) {
                if cached.validator == validator {
                    cached.last_used = next_tick();
                    return Ok(cached.metas.iter().map(|m| m.src.clone()).collect());
                }
            }
        }
    }

    let entries = scan_zip_image_entries(archive_path, false)?;
    Ok(entries
        .into_iter()
        .map(|entry| build_zip_page_token(archive_path, &entry.name))
        .collect())
}

pub fn count_zip_images(archive_path: &Path) -> Result<usize> {
    let entries = scan_zip_image_entries(archive_path, false)?;
    Ok(entries.len())
}

pub fn find_first_zip_image_token(archive_path: &Path) -> Result<Option<String>> {
    let entries = scan_zip_image_entries(archive_path, false)?;
    Ok(entries
        .into_iter()
        .next()
        .map(|entry| build_zip_page_token(archive_path, &entry.name)))
}

fn put_page_meta_cache(key: String, validator: PageMetaValidator, metas: Vec<ChapterPageMeta>) {
    let mut guard = page_meta_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if !guard.contains_key(&key) && guard.len() >= MAX_PAGE_META_CACHE_ENTRIES {
        if let Some(lru_key) = guard
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(k, _)| k.clone())
        {
            guard.remove(&lru_key);
        }
    }
    guard.insert(
        key,
        PageMetaCacheEntry {
            validator,
            last_used: next_tick(),
            metas,
        },
    );
}

fn directory_page_metas_cached(dir: &Path) -> Result<Vec<ChapterPageMeta>> {
    let mut pages = Vec::new();
    collect_image_pages_public(dir, &mut pages)?;
    pages.sort_by(|a, b| compare_page_paths_public(a.as_path(), b.as_path()));

    let mut sig_buf = String::with_capacity(pages.len() * 48);
    for page in &pages {
        if let Ok(meta) = fs::metadata(page) {
            sig_buf.push_str(&page.to_string_lossy());
            sig_buf.push('|');
            sig_buf.push_str(&meta.len().to_string());
            sig_buf.push('|');
            sig_buf.push_str(&modified_millis(&meta).to_string());
            sig_buf.push('\n');
        }
    }
    let validator = PageMetaValidator::Directory {
        image_count: pages.len(),
        signature_hash: fnv1a64(sig_buf.as_bytes()),
    };
    let key = normalize_path_key(dir);

    {
        let mut guard = page_meta_cache()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(cached) = guard.get_mut(&key) {
            if cached.validator == validator {
                cached.last_used = next_tick();
                return Ok(cached.metas.clone());
            }
        }
    }

    let metas: Vec<ChapterPageMeta> = pages
        .into_iter()
        .map(|path| {
            let dims = read_image_dimensions_from_file(&path);
            ChapterPageMeta {
                src: path.to_string_lossy().into_owned(),
                width: dims.map(|(w, _)| w),
                height: dims.map(|(_, h)| h),
            }
        })
        .collect();

    put_page_meta_cache(key, validator, metas.clone());
    Ok(metas)
}

pub fn list_chapter_page_metas_with_progress(
    chapter_path: impl AsRef<Path>,
    bookshelf_root: Option<impl AsRef<Path>>,
    on_progress: impl FnMut(ExtractProgress),
) -> Result<Vec<ChapterPageMeta>> {
    let chapter_path = chapter_path.as_ref();
    if !chapter_path.exists() {
        return Ok(Vec::new());
    }

    if chapter_path.is_file() && is_streaming_zip_archive(chapter_path) {
        let meta = fs::metadata(chapter_path)?;
        let validator = PageMetaValidator::Archive {
            file_len: meta.len(),
            mtime_millis: modified_millis(&meta),
        };
        let key = normalize_path_key(chapter_path);
        {
            let mut guard = page_meta_cache()
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            if let Some(cached) = guard.get_mut(&key) {
                if cached.validator == validator {
                    cached.last_used = next_tick();
                    return Ok(cached.metas.clone());
                }
            }
        }

        let entries = scan_zip_image_entries(chapter_path, true)?;
        let metas: Vec<ChapterPageMeta> = entries
            .into_iter()
            .map(|entry| ChapterPageMeta {
                src: build_zip_page_token(chapter_path, &entry.name),
                width: entry.dims.map(|(w, _)| w),
                height: entry.dims.map(|(_, h)| h),
            })
            .collect();
        put_page_meta_cache(key, validator, metas.clone());
        return Ok(metas);
    }

    if chapter_path.is_dir() {
        return directory_page_metas_cached(chapter_path);
    }

    // External archive formats (.rar/.cbr/.7z/.cb7) extract to cache dir via existing atomic pipeline
    let pages = list_chapter_pages_with_progress(chapter_path, bookshelf_root, on_progress)?;
    if pages.is_empty() {
        return Ok(Vec::new());
    }
    let key = normalize_path_key(chapter_path);
    let mut sig_buf = String::with_capacity(pages.len() * 48);
    for page in &pages {
        if let Ok(meta) = fs::metadata(page) {
            sig_buf.push_str(page);
            sig_buf.push('|');
            sig_buf.push_str(&meta.len().to_string());
            sig_buf.push('|');
            sig_buf.push_str(&modified_millis(&meta).to_string());
            sig_buf.push('\n');
        }
    }
    let validator = PageMetaValidator::Directory {
        image_count: pages.len(),
        signature_hash: fnv1a64(sig_buf.as_bytes()),
    };
    {
        let mut guard = page_meta_cache()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(cached) = guard.get_mut(&key) {
            if cached.validator == validator {
                cached.last_used = next_tick();
                return Ok(cached.metas.clone());
            }
        }
    }
    let metas: Vec<ChapterPageMeta> = pages
        .into_iter()
        .map(|src| {
            let dims = read_image_dimensions_from_file(Path::new(&src));
            ChapterPageMeta {
                src,
                width: dims.map(|(w, _)| w),
                height: dims.map(|(_, h)| h),
            }
        })
        .collect();
    put_page_meta_cache(key, validator, metas.clone());
    Ok(metas)
}

pub fn percent_decode_uri_component(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%' && idx + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[idx + 1]), hex_val(bytes[idx + 2])) {
                out.push((hi << 4) | lo);
                idx += 3;
                continue;
            }
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub fn extract_comic_src_from_uri(uri: &str) -> Option<String> {
    let without_fragment = uri.split('#').next().unwrap_or(uri);
    let (before_query, query_opt) = match without_fragment.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (without_fragment, None),
    };

    if let Some(query) = query_opt {
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "src" && !v.is_empty() {
                    return Some(percent_decode_uri_component(v));
                }
            }
        }
    }

    // Also support path-encoded form: e.g. `http://comic.localhost/page/<percent_encoded_token>`
    // or `comic://localhost/page/<percent_encoded_token>`
    let path_only = if let Some((_, after_scheme)) = before_query.split_once("://") {
        after_scheme
            .find('/')
            .map(|idx| &after_scheme[idx..])
            .unwrap_or("")
    } else {
        before_query
    };

    if let Some(encoded_tail) = path_only.strip_prefix("/page/") {
        let trimmed = encoded_tail.trim_start_matches('/');
        if !trimmed.is_empty() {
            return Some(percent_decode_uri_component(trimmed));
        }
    }

    None
}

pub fn detect_image_mime_type(bytes: &[u8], entry_name: &str) -> &'static str {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return "image/gif";
    }
    if bytes.len() >= 2 && bytes.starts_with(b"BM") {
        return "image/bmp";
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"avif" || brand == b"avis" || brand == b"mif1" {
            return "image/avif";
        }
    }
    match Path::new(entry_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("avif") => "image/avif",
        _ => "application/octet-stream",
    }
}

pub fn handle_comic_protocol_request(method: &str, uri: &str) -> ComicProtocolResponse {
    if method.eq_ignore_ascii_case("OPTIONS") {
        return ComicProtocolResponse {
            status: 204,
            content_type: "text/plain; charset=utf-8",
            cache_control: None,
            content_length: Some(0),
            body: Vec::new(),
        };
    }

    if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
        return ComicProtocolResponse {
            status: 405,
            content_type: "text/plain; charset=utf-8",
            cache_control: None,
            content_length: None,
            body: b"Method Not Allowed".to_vec(),
        };
    }

    let Some(src) = extract_comic_src_from_uri(uri) else {
        return ComicProtocolResponse {
            status: 400,
            content_type: "text/plain; charset=utf-8",
            cache_control: None,
            content_length: None,
            body: b"Missing src parameter".to_vec(),
        };
    };

    let Some((archive_path, entry_name)) = parse_zip_page_token(&src) else {
        return ComicProtocolResponse {
            status: 400,
            content_type: "text/plain; charset=utf-8",
            cache_control: None,
            content_length: None,
            body: b"Invalid zip page token".to_vec(),
        };
    };

    let verified_archive = match verify_authorized_comic_archive(&archive_path) {
        Ok(path) => path,
        Err((status, msg)) => {
            return ComicProtocolResponse {
                status,
                content_type: "text/plain; charset=utf-8",
                cache_control: None,
                content_length: None,
                body: msg.as_bytes().to_vec(),
            };
        }
    };

    match read_zip_entry_bytes(&verified_archive, &entry_name) {
        Ok(bytes) => {
            let content_type = detect_image_mime_type(&bytes, &entry_name);
            let len = bytes.len();
            let body = if method.eq_ignore_ascii_case("HEAD") {
                Vec::new()
            } else {
                bytes
            };
            let cache_control = if zip_page_token_has_version(&src) || uri.contains("&v=") || uri.contains("?v=") {
                Some("private, max-age=3600")
            } else {
                Some("private, no-cache")
            };
            ComicProtocolResponse {
                status: 200,
                content_type,
                cache_control,
                content_length: Some(len),
                body,
            }
        }
        Err(_) => ComicProtocolResponse {
            status: 404,
            content_type: "text/plain; charset=utf-8",
            cache_control: None,
            content_length: None,
            body: b"Archive entry not found".to_vec(),
        },
    }
}

pub fn resolve_allowed_comic_cors_origin(origin: Option<&str>) -> &'static str {
    if let Some(raw) = origin {
        let normalized = raw.trim().trim_end_matches('/');
        for &allowed in ALLOWED_COMIC_CORS_ORIGINS {
            if normalized.eq_ignore_ascii_case(allowed) {
                return allowed;
            }
        }
    }
    DEFAULT_COMIC_CORS_ORIGIN
}

pub fn build_comic_http_response(method: &str, uri: &str) -> tauri::http::Response<Vec<u8>> {
    build_comic_http_response_with_origin(method, uri, None)
}

pub fn build_comic_http_response_with_origin(
    method: &str,
    uri: &str,
    origin: Option<&str>,
) -> tauri::http::Response<Vec<u8>> {
    let resp = handle_comic_protocol_request(method, uri);
    let allow_origin = resolve_allowed_comic_cors_origin(origin);
    let mut builder = tauri::http::Response::builder()
        .status(resp.status)
        .header("Content-Type", resp.content_type)
        .header("Access-Control-Allow-Origin", allow_origin)
        .header("Vary", "Origin")
        .header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS")
        .header("Access-Control-Allow-Headers", "Content-Type, Range");
    if let Some(cc) = resp.cache_control {
        builder = builder.header("Cache-Control", cc);
    }
    if let Some(len) = resp.content_length {
        builder = builder.header("Content-Length", len.to_string());
    }
    builder.body(resp.body).unwrap_or_else(|_| {
        tauri::http::Response::builder()
            .status(500)
            .body(Vec::new())
            .expect("fallback 500 response")
    })
}

/// Computes `<manga_dir>/<chapter>.cbz` safely without breaking dots inside chapter names
/// (e.g. `第12.5话` -> `第12.5话.cbz`).
pub fn chapter_cbz_path(chapter_dir: &Path) -> PathBuf {
    let Some(file_name) = chapter_dir.file_name() else {
        let mut os = chapter_dir.as_os_str().to_os_string();
        os.push(".cbz");
        return PathBuf::from(os);
    };
    let mut cbz_name = file_name.to_os_string();
    cbz_name.push(".cbz");
    match chapter_dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(cbz_name),
        _ => PathBuf::from(cbz_name),
    }
}

fn unique_cbz_tmp_path(output_cbz: &Path) -> PathBuf {
    let seq = CBZ_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut file_name = output_cbz
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("chapter.cbz"));
    file_name.push(format!(".tmp-{pid}-{seq}"));
    match output_cbz.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

/// Publish a new CBZ without replacing another download that won the race.
pub(crate) fn publish_new_cbz(tmp: &Path, output: &Path) -> io::Result<()> {
    evict_cached_zip_archive(output);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let (from, to) = (wide(tmp), wide(output));
        // SAFETY: Both paths are NUL-terminated and remain alive for the call. MoveFileW
        // fails if the destination already exists, including on drives without hard links.
        if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(not(windows))]
    {
        fs::hard_link(tmp, output)?;
        let _ = fs::remove_file(tmp);
    }
    Ok(())
}

/// Atomically packs all loose images in `source_dir` + generated `ComicInfo.xml` into `output_cbz`
/// using `CompressionMethod::Stored` (zero re-compression, lossless).
/// Verifies readability and exact image count before publishing a new file.
/// Returns the verified packed image count.
pub fn pack_chapter_dir_to_cbz_atomic(
    source_dir: &Path,
    output_cbz: &Path,
    comic_info: &ComicInfoMetadata,
) -> Result<usize> {
    if !source_dir.is_dir() {
        bail!("待打包章节目录不存在: {}", source_dir.display());
    }
    let Some(images) = crate::bookshelf::loose_page_snapshot(source_dir)? else {
        bail!("章节含附件、子目录或链接，已保留原目录 {}", source_dir.display());
    };
    if images.is_empty() {
        bail!("章节目录中未找到可打包的图片: {}", source_dir.display());
    }

    if let Some(parent) = output_cbz.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let tmp_cbz = unique_cbz_tmp_path(output_cbz);

    struct TempFileGuard {
        path: PathBuf,
        active: bool,
    }
    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            if self.active && self.path.exists() {
                let _ = fs::remove_file(&self.path);
            }
        }
    }

    let out_file = fs::File::create_new(&tmp_cbz)
        .with_context(|| format!("创建临时 CBZ 失败: {}", tmp_cbz.display()))?;
    let mut guard = TempFileGuard {
        path: tmp_cbz.clone(),
        active: true,
    };

    let expected_count = images.len();
    let mut expected_sizes: HashMap<String, u64> = HashMap::with_capacity(expected_count);

    {
        let mut writer = zip::ZipWriter::new(BufWriter::new(out_file));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        let mut used_entry_names: HashSet<String> = HashSet::with_capacity(expected_count + 1);
        for image in &images {
            let img_path = &image.path;
            let rel = img_path
                .strip_prefix(source_dir)
                .unwrap_or(img_path.as_path());
            let raw_entry = rel.to_string_lossy().replace('\\', "/");
            let entry_name = deduplicate_zip_entry_name(&raw_entry, &mut used_entry_names);

            let mut src_file = fs::File::open(img_path)
                .with_context(|| format!("读取源图片失败: {}", img_path.display()))?;
            let src_len = src_file.metadata()?.len();
            writer.start_file(&entry_name, options)?;
            let copied = io::copy(&mut src_file, &mut writer)?;
            if copied != src_len {
                bail!("写入 CBZ 图片字节数不匹配: {}", img_path.display());
            }
            expected_sizes.insert(entry_name, src_len);
        }

        let mut meta_with_pages = comic_info.clone();
        meta_with_pages.page_count = Some(expected_count);
        let xml = generate_comic_info_xml(&meta_with_pages);
        writer.start_file("ComicInfo.xml", options)?;
        writer.write_all(xml.as_bytes())?;

        let mut inner = writer.finish()?;
        inner.flush()?;
        inner.get_ref().sync_all()?;
    }

    // Re-open and strictly verify the temp CBZ before publishing via atomic rename
    {
        let verify_file = fs::File::open(&tmp_cbz)
            .with_context(|| format!("重验临时 CBZ 失败: {}", tmp_cbz.display()))?;
        let mut archive = zip::ZipArchive::new(verify_file)
            .with_context(|| format!("临时 CBZ 结构损坏: {}", tmp_cbz.display()))?;
        let mut verified_images = 0usize;
        let mut verified_comic_info = false;
        for idx in 0..archive.len() {
            let mut entry = archive.by_index(idx)?;
            if !entry.is_file() {
                continue;
            }
            let name = entry.name().to_string();
            if name.eq_ignore_ascii_case("ComicInfo.xml") {
                let mut xml = String::new();
                entry.read_to_string(&mut xml)?;
                let _ = parse_comic_info_xml(&xml);
                verified_comic_info = true;
            } else if is_image_name_public(&name) {
                let Some(&expected_size) = expected_sizes.get(&name) else {
                    bail!("临时 CBZ 包含意外图片条目: {name}");
                };
                if entry.size() != expected_size || io::copy(&mut entry, &mut io::sink())? != expected_size {
                    bail!("临时 CBZ 图片大小校验失败: {name}");
                }
                verified_images += 1;
            }
        }
        if verified_images != expected_count {
            bail!(
                "临时 CBZ 图片数量校验失败: 期望 {expected_count}，实际 {verified_images}"
            );
        }
        if !verified_comic_info {
            bail!("临时 CBZ 缺少 ComicInfo.xml");
        }
    }

    if crate::bookshelf::loose_page_snapshot(source_dir)?.as_ref() != Some(&images) {
        bail!("封包期间源目录有变化，已保留原目录 {}", source_dir.display());
    }
    publish_new_cbz(&tmp_cbz, output_cbz).with_context(|| {
        format!(
            "发布 CBZ 失败，已保留原文件: {} -> {}",
            tmp_cbz.display(),
            output_cbz.display()
        )
    })?;
    guard.active = false;
    Ok(expected_count)
}

fn deduplicate_zip_entry_name(candidate: &str, used: &mut HashSet<String>) -> String {
    let trimmed = candidate.trim_start_matches('/');
    let base = if trimmed.is_empty() { "page.jpg" } else { trimmed };
    let key = base.to_ascii_lowercase();
    if used.insert(key) {
        return base.to_string();
    }
    let path = Path::new(base);
    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("page");
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("jpg");
    for n in 2usize.. {
        let next = if parent.is_empty() {
            format!("{stem}_{n}.{ext}")
        } else {
            format!("{parent}/{stem}_{n}.{ext}")
        };
        if used.insert(next.to_ascii_lowercase()) {
            return next;
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};

    static PROTOCOL_TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    fn encode_image(width: u32, height: u32, fmt: ImageFormat) -> Vec<u8> {
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb([40, 120, 200])));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, fmt).expect("encode image");
        buf.into_inner()
    }

    fn percent_encode_for_test(input: &str) -> String {
        let mut out = String::new();
        for b in input.as_bytes() {
            if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') {
                out.push(*b as char);
            } else {
                out.push_str(&format!("%{:02X}", b));
            }
        }
        out
    }

    fn write_archive_entries(path: &Path, entries: &[(&str, &[u8])]) {
        let file = fs::File::create(path).expect("create archive");
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            zip.start_file(*name, opts).expect("start file");
            zip.write_all(data).expect("write data");
        }
        zip.finish().expect("finish zip");
    }

    #[test]
    fn streaming_cbz_and_epub_metas_extract_header_dimensions_and_filter_epub_icons() {
        let temp = tempfile::tempdir().expect("tempdir");
        let cbz = temp.path().join("第01话.cbz");
        let png_bytes = encode_image(600, 900, ImageFormat::Png);
        let webp_as_jpg = encode_image(1600, 1000, ImageFormat::WebP);
        let jpg_bytes = encode_image(800, 1200, ImageFormat::Jpeg);
        write_archive_entries(
            &cbz,
            &[
                ("010.jpg", &jpg_bytes),
                ("002.jpg", &webp_as_jpg),
                ("001.png", &png_bytes),
                ("ComicInfo.xml", b"<ComicInfo/>"),
                ("__MACOSX/._001.png", b"junk"),
            ],
        );

        let metas = list_chapter_page_metas_with_progress(&cbz, Some(temp.path()), |_| {})
            .expect("list cbz metas");
        assert_eq!(metas.len(), 3);
        assert!(metas[0].src.starts_with("zip://"));
        assert!(metas[0].src.contains("?v="));
        assert_eq!(
            parse_zip_page_token(&metas[0].src).map(|(_, e)| e),
            Some("001.png".to_string())
        );
        assert_eq!((metas[0].width, metas[0].height), (Some(600), Some(900)));
        assert_eq!(
            parse_zip_page_token(&metas[1].src).map(|(_, e)| e),
            Some("002.jpg".to_string())
        );
        assert_eq!((metas[1].width, metas[1].height), (Some(1600), Some(1000)));
        assert_eq!(
            parse_zip_page_token(&metas[2].src).map(|(_, e)| e),
            Some("010.jpg".to_string())
        );
        assert_eq!((metas[2].width, metas[2].height), (Some(800), Some(1200)));
        assert!(
            !temp.path().join(".manga-library").join("extract").exists(),
            "must NOT extract cbz to disk"
        );

        // Second call hits in-memory cache cleanly
        let metas_cached = list_chapter_page_metas_with_progress(&cbz, Some(temp.path()), |_| {})
            .expect("cached metas");
        assert_eq!(metas, metas_cached);

        // EPUB must filter non-images and tiny icons (<120x120)
        let epub = temp.path().join("单行本.epub");
        let tiny_icon = encode_image(32, 32, ImageFormat::Png);
        let page1 = encode_image(720, 1080, ImageFormat::Png);
        let page2 = encode_image(720, 1080, ImageFormat::Png);
        write_archive_entries(
            &epub,
            &[
                ("mimetype", b"application/epub+zip"),
                ("META-INF/container.xml", b"<container/>"),
                ("OEBPS/content.opf", b"<package/>"),
                ("OEBPS/icons/logo.png", &tiny_icon),
                ("OEBPS/Images/002.png", &page2),
                ("OEBPS/Images/001.png", &page1),
            ],
        );

        let epub_metas = list_chapter_page_metas_with_progress(&epub, Some(temp.path()), |_| {})
            .expect("list epub metas");
        assert_eq!(epub_metas.len(), 2, "tiny 32x32 icon and xml/opf must be filtered");
        assert_eq!(
            parse_zip_page_token(&epub_metas[0].src).map(|(_, e)| e),
            Some("OEBPS/Images/001.png".to_string())
        );
        assert_eq!(
            parse_zip_page_token(&epub_metas[1].src).map(|(_, e)| e),
            Some("OEBPS/Images/002.png".to_string())
        );
        assert_eq!((epub_metas[0].width, epub_metas[0].height), (Some(720), Some(1080)));
    }

    #[test]
    fn directory_page_metas_reads_dimensions_and_invalidates_on_file_update() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ch_dir = temp.path().join("第01话");
        fs::create_dir_all(&ch_dir).expect("mkdir");
        fs::write(ch_dir.join("001.png"), encode_image(500, 800, ImageFormat::Png)).expect("p1");
        fs::write(
            ch_dir.join("002.jpg"),
            encode_image(1400, 900, ImageFormat::WebP),
        )
        .expect("p2");

        let first = list_chapter_page_metas_with_progress(&ch_dir, None::<&Path>, |_| {})
            .expect("first dir metas");
        assert_eq!(first.len(), 2);
        assert_eq!((first[0].width, first[0].height), (Some(500), Some(800)));
        assert_eq!((first[1].width, first[1].height), (Some(1400), Some(900)));

        // Replace page 1 with different dimensions -> cache must invalidate
        fs::write(
            ch_dir.join("001.png"),
            encode_image(900, 1200, ImageFormat::Png),
        )
        .expect("replace p1");
        let second = list_chapter_page_metas_with_progress(&ch_dir, None::<&Path>, |_| {})
            .expect("second dir metas");
        assert_eq!((second[0].width, second[0].height), (Some(900), Some(1200)));
    }

    #[test]
    fn comic_protocol_streams_authorized_zip_and_rejects_unauthorized_or_bad_requests() {
        let _lock = PROTOCOL_TEST_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_authorized_comic_roots_for_test();
        clear_caches_for_test();

        let allowed_shelf = tempfile::tempdir().expect("allowed shelf");
        let forbidden_shelf = tempfile::tempdir().expect("forbidden shelf");
        register_authorized_comic_root(allowed_shelf.path());

        let allowed_cbz = allowed_shelf.path().join("孤独摇滚").join("第01话.cbz");
        fs::create_dir_all(allowed_cbz.parent().unwrap()).expect("mkdir allowed");
        let webp_bytes = encode_image(800, 1200, ImageFormat::WebP);
        write_archive_entries(&allowed_cbz, &[("001.jpg", &webp_bytes)]);

        let forbidden_cbz = forbidden_shelf.path().join("越权.cbz");
        write_archive_entries(&forbidden_cbz, &[("001.jpg", &webp_bytes)]);

        // 1. OPTIONS preflight succeeds with 204 and strict CORS origin
        let opt_resp = build_comic_http_response("OPTIONS", "http://comic.localhost/page");
        assert_eq!(opt_resp.status().as_u16(), 204);
        assert_eq!(
            opt_resp
                .headers()
                .get("Access-Control-Allow-Origin")
                .and_then(|v| v.to_str().ok()),
            Some("http://tauri.localhost")
        );
        let tauri_resp = build_comic_http_response_with_origin(
            "OPTIONS",
            "http://comic.localhost/page",
            Some("tauri://localhost"),
        );
        assert_eq!(
            tauri_resp
                .headers()
                .get("Access-Control-Allow-Origin")
                .and_then(|v| v.to_str().ok()),
            Some("tauri://localhost")
        );
        let evil_resp = build_comic_http_response_with_origin(
            "OPTIONS",
            "http://comic.localhost/page",
            Some("https://evil.example"),
        );
        assert_eq!(
            evil_resp
                .headers()
                .get("Access-Control-Allow-Origin")
                .and_then(|v| v.to_str().ok()),
            Some("http://tauri.localhost"),
            "must never reflect unauthorized Origin header"
        );

        // 2. Authorized query-encoded GET returns exact bytes + magic-sniffed Content-Type + Cache-Control
        let token = build_zip_page_token(&allowed_cbz, "001.jpg");
        let query_uri = format!(
            "http://comic.localhost/page?src={}",
            percent_encode_for_test(&token)
        );
        let get_resp = build_comic_http_response("GET", &query_uri);
        assert_eq!(get_resp.status().as_u16(), 200);
        assert_eq!(
            get_resp
                .headers()
                .get("Content-Type")
                .and_then(|v| v.to_str().ok()),
            Some("image/webp"),
            "must detect real WebP magic header even when entry has .jpg suffix"
        );
        assert_eq!(
            get_resp
                .headers()
                .get("Cache-Control")
                .and_then(|v| v.to_str().ok()),
            Some("private, max-age=3600")
        );
        assert_eq!(get_resp.body(), &webp_bytes);

        // 3. Path-encoded form and HEAD also work
        let path_uri = format!(
            "comic://localhost/page/{}",
            percent_encode_for_test(&token)
        );
        let head_resp = build_comic_http_response("HEAD", &path_uri);
        assert_eq!(head_resp.status().as_u16(), 200);
        assert!(head_resp.body().is_empty());
        assert_eq!(
            head_resp
                .headers()
                .get("Content-Length")
                .and_then(|v| v.to_str().ok()),
            Some(webp_bytes.len().to_string().as_str())
        );

        // 4. Archive outside authorized bookshelf root MUST be rejected with 403
        let forbidden_token = build_zip_page_token(&forbidden_cbz, "001.jpg");
        let forbidden_uri = format!(
            "http://comic.localhost/page?src={}",
            percent_encode_for_test(&forbidden_token)
        );
        let forbidden_resp = handle_comic_protocol_request("GET", &forbidden_uri);
        assert_eq!(forbidden_resp.status, 403);

        // 5. Path traversal `..` MUST be rejected with 403
        let traversal_token = format!(
            "zip://{}/../越权.cbz::001.jpg",
            allowed_shelf.path().to_string_lossy().replace('\\', "/")
        );
        let traversal_uri = format!(
            "http://comic.localhost/page?src={}",
            percent_encode_for_test(&traversal_token)
        );
        assert_eq!(handle_comic_protocol_request("GET", &traversal_uri).status, 403);

        // 6. Non-zip token -> 400; missing entry -> 404
        assert_eq!(
            handle_comic_protocol_request(
                "GET",
                "http://comic.localhost/page?src=C%3A%2FWindows%2Fwin.ini"
            )
            .status,
            400
        );
        let missing_entry_token = build_zip_page_token(&allowed_cbz, "999.jpg");
        let missing_uri = format!(
            "http://comic.localhost/page?src={}",
            percent_encode_for_test(&missing_entry_token)
        );
        assert_eq!(handle_comic_protocol_request("GET", &missing_uri).status, 404);

        evict_cached_zip_archives_under(allowed_shelf.path());
    }

    #[test]
    fn open_zip_cache_enforces_bound_and_eviction_releases_windows_file_handles() {
        let _lock = PROTOCOL_TEST_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_caches_for_test();

        let temp = tempfile::tempdir().expect("tempdir");
        let img = encode_image(300, 400, ImageFormat::Png);
        for i in 0..12 {
            let cbz = temp.path().join(format!("ch_{i:02}.cbz"));
            write_archive_entries(&cbz, &[("001.png", &img)]);
            let bytes = read_zip_entry_bytes(&cbz, "001.png").expect("read cached entry");
            assert_eq!(bytes, img);
        }
        assert!(
            cached_open_zip_count_for_test() <= MAX_OPEN_ZIP_ARCHIVES,
            "open ZIP cache must stay bounded at <= {MAX_OPEN_ZIP_ARCHIVES}"
        );

        evict_cached_zip_archives_under(temp.path());
        let remaining_under_temp = OPEN_ZIP_CACHE
            .get()
            .and_then(|slot| slot.lock().ok())
            .map(|guard| {
                guard
                    .iter()
                    .filter(|slot| path_is_under(&slot.archive_path, temp.path()))
                    .count()
            })
            .unwrap_or(0);
        assert_eq!(remaining_under_temp, 0);
        // Deleting a previously read CBZ must succeed immediately after eviction (no locked handles)
        fs::remove_file(temp.path().join("ch_11.cbz")).expect("delete evicted cbz");
    }

    fn build_synthetic_avif(brand: &[u8; 4], dimensions: &[(u32, u32)]) -> Vec<u8> {
        fn make_box(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let total = (8 + payload.len()) as u32;
            let mut out = Vec::with_capacity(total as usize);
            out.extend_from_slice(&total.to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            out
        }

        let mut ftyp_payload = Vec::new();
        ftyp_payload.extend_from_slice(brand);
        ftyp_payload.extend_from_slice(&0u32.to_be_bytes());
        ftyp_payload.extend_from_slice(b"mif1");
        ftyp_payload.extend_from_slice(brand);
        let ftyp = make_box(b"ftyp", &ftyp_payload);

        let mut ipco_payload = Vec::new();
        for &(w, h) in dimensions {
            let mut ispe_payload = Vec::with_capacity(12);
            ispe_payload.extend_from_slice(&[0u8; 4]); // version + flags
            ispe_payload.extend_from_slice(&w.to_be_bytes());
            ispe_payload.extend_from_slice(&h.to_be_bytes());
            ipco_payload.extend_from_slice(&make_box(b"ispe", &ispe_payload));
        }
        let ipco = make_box(b"ipco", &ipco_payload);
        let iprp = make_box(b"iprp", &ipco);
        let mut meta_payload = vec![0u8; 4]; // FullBox version + flags
        meta_payload.extend_from_slice(&iprp);
        let meta = make_box(b"meta", &meta_payload);

        let mut file = Vec::new();
        file.extend_from_slice(&ftyp);
        file.extend_from_slice(&meta);
        file
    }

    #[test]
    fn parses_avif_ispe_dimensions_from_bytes_file_and_cbz() {
        // Multi-ispe AVIF (small thumbnail 120x180 + primary 1600x2400) -> picks primary
        let avif_bytes = build_synthetic_avif(b"avif", &[(120, 180), (1600, 2400)]);
        assert_eq!(parse_avif_dimensions(&avif_bytes), Some((1600, 2400)));
        assert_eq!(read_image_dimensions_from_bytes(&avif_bytes), Some((1600, 2400)));

        // Non-AVIF ISOBMFF (e.g. mp42 video) must return None
        let mp4_bytes = build_synthetic_avif(b"mp42", &[(1920, 1080)]);
        assert_eq!(parse_avif_dimensions(&mp4_bytes), None);

        let temp = tempfile::tempdir().expect("tempdir");
        let avif_file = temp.path().join("page.avif");
        fs::write(&avif_file, &avif_bytes).expect("write avif");
        assert_eq!(read_image_dimensions_from_file(&avif_file), Some((1600, 2400)));

        let cbz = temp.path().join("avif_chapter.cbz");
        write_archive_entries(&cbz, &[("001.avif", &avif_bytes)]);
        let metas = list_chapter_page_metas_with_progress(&cbz, Some(temp.path()), |_| {})
            .expect("cbz avif metas");
        assert_eq!(metas.len(), 1);
        assert_eq!((metas[0].width, metas[0].height), (Some(1600), Some(2400)));
    }

    #[test]
    fn epub_respects_opf_spine_order_over_lexicographical_names() {
        let temp = tempfile::tempdir().expect("tempdir");
        let epub = temp.path().join("spine_order.epub");
        let cover = encode_image(800, 1200, ImageFormat::Png);
        let p1 = encode_image(800, 1200, ImageFormat::Png);
        let p2 = encode_image(800, 1200, ImageFormat::Png);

        let container_xml = br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
        let opf_xml = br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <manifest>
    <item id="t_cover" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="t_first" href="Text/page_1.xhtml" media-type="application/xhtml+xml"/>
    <item id="t_second" href="Text/page_2.xhtml" media-type="application/xhtml+xml"/>
    <item id="i_cover" href="Images/cover.png" media-type="image/png"/>
    <item id="i_z" href="Images/zzz_first.png" media-type="image/png"/>
    <item id="i_a" href="Images/aaa_second.png" media-type="image/png"/>
  </manifest>
  <spine>
    <itemref idref="t_cover"/>
    <itemref idref="t_first"/>
    <itemref idref="t_second"/>
  </spine>
</package>"#;
        let xhtml_cover = br#"<html><body><img src="../Images/cover.png"/></body></html>"#;
        let xhtml_p1 = br#"<html><body><svg><image xlink:href="../Images/zzz_first.png"/></svg></body></html>"#;
        let xhtml_p2 = br#"<html><body><img src="../Images/aaa_second.png"/></body></html>"#;

        write_archive_entries(
            &epub,
            &[
                ("mimetype", b"application/epub+zip"),
                ("META-INF/container.xml", container_xml),
                ("OEBPS/content.opf", opf_xml),
                ("OEBPS/Text/cover.xhtml", xhtml_cover),
                ("OEBPS/Text/page_1.xhtml", xhtml_p1),
                ("OEBPS/Text/page_2.xhtml", xhtml_p2),
                ("OEBPS/Images/aaa_second.png", &p2),
                ("OEBPS/Images/cover.png", &cover),
                ("OEBPS/Images/zzz_first.png", &p1),
            ],
        );

        let metas = list_chapter_page_metas_with_progress(&epub, Some(temp.path()), |_| {})
            .expect("spine epub metas");
        let entries: Vec<String> = metas
            .iter()
            .filter_map(|m| parse_zip_page_token(&m.src).map(|(_, e)| e))
            .collect();
        assert_eq!(
            entries,
            vec![
                "OEBPS/Images/cover.png".to_string(),
                "OEBPS/Images/zzz_first.png".to_string(),
                "OEBPS/Images/aaa_second.png".to_string(),
            ],
            "EPUB pages must follow OPF <spine> reading order instead of alphabetical order"
        );
    }

    #[test]
    fn lexical_unc_guard_root_replacement_and_concurrent_zip_pool_work() {
        let _lock = PROTOCOL_TEST_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_authorized_comic_roots_for_test();
        clear_caches_for_test();

        let shelf_a = tempfile::tempdir().expect("shelf a");
        let shelf_b = tempfile::tempdir().expect("shelf b");
        let cbz_a = shelf_a.path().join("book_a.cbz");
        let cbz_b = shelf_b.path().join("book_b.cbz");

        let img1 = encode_image(400, 600, ImageFormat::Png);
        let img2 = encode_image(500, 700, ImageFormat::Jpeg);
        write_archive_entries(&cbz_a, &[("001.png", &img1), ("002.jpg", &img2)]);
        write_archive_entries(&cbz_b, &[("001.png", &img1)]);

        replace_authorized_comic_roots(&[shelf_a.path().to_path_buf()]);
        assert!(verify_authorized_comic_archive(&cbz_a).is_ok());
        assert_eq!(verify_authorized_comic_archive(&cbz_b).unwrap_err().0, 403);

        // Unauthorized UNC paths MUST be rejected lexically with 403 (never touching network)
        for unc in [
            r"\\attacker-host\share\book.cbz",
            r"\\?\UNC\attacker-host\share\book.cbz",
            "//attacker-host/share/book.cbz",
        ] {
            let err = verify_authorized_comic_archive(Path::new(unc)).unwrap_err();
            assert_eq!(err.0, 403, "UNC path must be rejected lexically: {unc}");
        }

        // Switching roots via replace_authorized_comic_roots revokes shelf_a immediately
        replace_authorized_comic_roots(&[shelf_b.path().to_path_buf()]);
        assert_eq!(verify_authorized_comic_archive(&cbz_a).unwrap_err().0, 403);
        assert!(verify_authorized_comic_archive(&cbz_b).is_ok());

        // Overwriting cbz_b updates `?v=` fingerprint token and invalidates cache
        let token_v1 = build_zip_page_token(&cbz_b, "001.png");
        let bytes_v1 = read_zip_entry_bytes(&cbz_b, "001.png").expect("read v1");
        assert_eq!(bytes_v1, img1);

        let img_bigger = encode_image(900, 1200, ImageFormat::Png);
        evict_cached_zip_archive(&cbz_b);
        write_archive_entries(&cbz_b, &[("001.png", &img_bigger)]);
        let token_v2 = build_zip_page_token(&cbz_b, "001.png");
        assert_ne!(token_v1, token_v2, "repacked archive must yield a new ?v= fingerprint");
        let bytes_v2 = read_zip_entry_bytes(&cbz_b, "001.png").expect("read v2");
        assert_eq!(bytes_v2, img_bigger);

        // 4 concurrent threads reading from the sharded ZIP handle pool
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|idx| {
                    let path = cbz_a.clone();
                    let expected = if idx % 2 == 0 { img1.clone() } else { img2.clone() };
                    let entry = if idx % 2 == 0 { "001.png" } else { "002.jpg" };
                    scope.spawn(move || {
                        let got = read_zip_entry_bytes(&path, entry).expect("parallel zip read");
                        assert_eq!(got, expected);
                    })
                })
                .collect();
            for h in handles {
                h.join().expect("thread join");
            }
        });

        evict_cached_zip_archives_under(shelf_a.path());
        evict_cached_zip_archives_under(shelf_b.path());
    }
}
