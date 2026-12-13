use anyhow::Result;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::mangacon::worker_state::{
    checker_owns_db, current_worker_epoch, downloader_owns_db, get_native_update_check_progress,
    NativeUpdateCheckProgress,
};

const CONTINUE_LAST_SESSION_TASKS_KEY: &str = "continue_last_session_tasks";
const WEBP_TO_PNG_KEY: &str = "webp_to_png";
const DOWNLOAD_FOLDER_KEY: &str = "download_folder";
const OFFLINE_MODE_KEY: &str = "offline_mode";
const SKIP_TANKOBON_AUTO_UPDATE_KEY: &str = "skip_tankobon_auto_update";
const AUTO_PACK_CBZ_KEY: &str = "auto_pack_cbz";
const MAX_DATABASE_BACKUPS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaConUpdatePolicy {
    pub offline_mode: bool,
    pub skip_tankobon_auto_update: bool,
    #[serde(default)]
    pub auto_pack_cbz: bool,
}

impl Default for MangaConUpdatePolicy {
    fn default() -> Self {
        Self {
            offline_mode: false,
            skip_tankobon_auto_update: true,
            auto_pack_cbz: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaConUpdateItem {
    pub manga_id: i64,
    pub volume_id: i64,
    pub manga_name: String,
    pub uri: String,
    pub source_label: String,
    pub volume_key: String,
    pub chapter_title: String,
    pub location: String,
    pub is_gap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaConTaskItem {
    pub task_id: i64,
    pub uri: String,
    pub volume_key: String,
    pub location: String,
    pub manga_location: String,
    pub chapter_title: String,
    pub status: String,
    pub errors: i64,
    pub order_index: Option<i64>,
    pub downloaded_pages: Option<usize>,
    pub total_pages: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaConTaskStatus {
    pub total_tasks: usize,
    pub active_tasks: usize,
    pub failed_tasks: usize,
    pub finished_tasks: usize,
    pub total_errors: usize,
    pub continue_last_session_tasks: Option<bool>,
    pub continue_last_session_tasks_value: Option<String>,
    pub recent_tasks: Vec<MangaConTaskItem>,
    pub affected_locations: Vec<String>,
    #[serde(default)]
    pub recently_finished_locations: Vec<String>,
    pub last_error_message: Option<String>,
    #[serde(default)]
    pub paused_sources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaConOverview {
    pub worker_epoch: u64,
    pub available: bool,
    pub executable_available: bool,
    pub database_path: String,
    pub executable_path: String,
    pub download_folder: Option<String>,
    pub webp_to_png: bool,
    pub is_process_running: bool,
    pub total_tracked_mangas: usize,
    pub max_update_tick: i64,
    pub pending_updates: Vec<MangaConUpdateItem>,
    pub local_gaps_count: usize,
    pub local_gaps: Vec<MangaConUpdateItem>,
    pub task_status: MangaConTaskStatus,
    pub update_check_progress: Option<NativeUpdateCheckProgress>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMangaConTask {
    pub manga_id: i64,
    pub volume_id: i64,
    pub manga: String,
    pub uri: String,
    pub volume_key: String,
    pub title: String,
    pub location: String,
    pub extra: String,
    pub order_index: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueMangaConUpdatesResult {
    pub backup_path: String,
    pub total_updates: usize,
    pub queued: usize,
    pub skipped_existing: usize,
    pub cleared_update_markers: usize,
    pub tasks: Vec<QueuedMangaConTask>,
    pub affected_locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequeuedMangaConRepairTask {
    pub task_id: i64,
    pub uri: String,
    pub volume_key: String,
    pub location: String,
    pub errors: i64,
    pub order_index: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairMangaConFailedTasksResult {
    pub backup_path: String,
    pub total_failed: usize,
    pub requeued: usize,
    pub tasks: Vec<RequeuedMangaConRepairTask>,
    pub affected_locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeMangaConUnfinishedTasksResult {
    pub backup_path: String,
    pub total_unfinished: usize,
    pub resume_configured: bool,
    pub affected_locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportMangaConVolumeInput {
    pub key: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportMangaConSectionInput {
    pub name: Option<String>,
    pub volumes: Vec<ImportMangaConVolumeInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportMangaConUrlRequest {
    pub uri: String,
    pub name: String,
    pub domain: Option<String>,
    pub location: Option<String>,
    pub authors: Vec<String>,
    pub finished: Option<bool>,
    pub cover_url: Option<String>,
    pub canonical_url: Option<String>,
    pub sections: Vec<ImportMangaConSectionInput>,
    pub selected_volume_keys: Vec<String>,
    pub add_to_favorites: bool,
    pub prefer_native_webp: Option<bool>,
    #[serde(default)]
    pub library_database_path: Option<String>,
    #[serde(default)]
    pub favorite_in_library: Option<bool>,
    #[serde(default)]
    pub collection_id: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub skip_backup: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportMangaConUrlResult {
    pub backup_path: String,
    pub manga_id: Option<i64>,
    pub uri: String,
    pub name: String,
    pub location: String,
    pub added_to_favorites: bool,
    pub total_volumes_saved: usize,
    pub queued: usize,
    pub skipped_existing: usize,
    pub tasks: Vec<QueuedMangaConTask>,
    pub affected_locations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_comic_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickImportDiscoverRequest {
    pub uri: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub canonical_url: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub collection_id: Option<String>,
    #[serde(default)]
    pub favorite_in_library: Option<bool>,
    #[serde(default)]
    pub chapter_mode: Option<String>,
    #[serde(default)]
    pub prefer_native_webp: Option<bool>,
    #[serde(default)]
    pub force_duplicate: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickImportDiscoverResult {
    pub status: String,
    pub uri: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comic_id: Option<String>,
    pub queued: usize,
    pub total_chapters: usize,
    pub skipped_existing: usize,
    pub launched: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedupe_match: Option<crate::mangacon::dedup_index::DedupeMatchInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub similar_matches: Vec<crate::mangacon::dedup_index::SimilarLibraryMatch>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchImportDiscoverItemInput {
    pub uri: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub canonical_url: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchImportDiscoverRequest {
    pub items: Vec<BatchImportDiscoverItemInput>,
    #[serde(default)]
    pub collection_id: Option<String>,
    #[serde(default)]
    pub favorite_in_library: Option<bool>,
    #[serde(default)]
    pub chapter_mode: Option<String>,
    #[serde(default)]
    pub prefer_native_webp: Option<bool>,
    #[serde(default)]
    pub force_duplicate: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverBatchImportProgress {
    pub current: usize,
    pub total: usize,
    pub current_title: String,
    pub imported: usize,
    pub duplicate_skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchImportDiscoverResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    pub total_requested: usize,
    pub imported_count: usize,
    pub duplicate_skipped_count: usize,
    pub failed_count: usize,
    pub total_chapters_queued: usize,
    pub launched: bool,
    pub results: Vec<QuickImportDiscoverResult>,
    pub affected_locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelMangaConTasksResult {
    pub cancelled: usize,
    pub affected_locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SingleMangaRemoteCheckResult {
    pub manga_id: i64,
    pub uri: String,
    pub source_label: String,
    pub new_chapters_found: usize,
    pub queued_chapters: usize,
    pub finished: Option<bool>,
    pub authors: Vec<String>,
    pub latest_remote_chapter: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct QueueUpdatesOptions {
    pub selected_volume_ids: Option<Vec<i64>>,
    pub include_local_gaps: bool,
    pub max_updates: Option<u32>,
    pub prefer_native_webp: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct MangaConSyncPlan {
    pub changed_locations: BTreeSet<String>,
    pub pending_update_locations: HashSet<String>,
    pub uri_by_location: HashMap<String, String>,
}

#[derive(Debug, Clone)]
struct MangaConUpdateCandidate {
    manga_id: i64,
    volume_id: i64,
    manga: String,
    uri: String,
    domain: Option<String>,
    manga_location: String,
    volume_key: String,
    title: String,
    is_gap: bool,
}

#[derive(Debug, Clone)]
struct FailedMangaConTaskCandidate {
    task_id: i64,
    uri: String,
    volume_key: String,
    location: String,
    errors: i64,
}

pub fn resolve_mangacon_database_path(configured: Option<&str>) -> PathBuf {
    if let Some(raw) = configured {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(active_lib_db) = crate::mangacon::worker_state::get_active_library_database_path() {
        if !active_lib_db.as_os_str().is_empty() {
            return active_lib_db;
        }
    }
    if let Some(active_root) = crate::mangacon::worker_state::get_active_bookshelf_root() {
        if !active_root.as_os_str().is_empty() {
            return crate::config::resolve_database_path(&active_root, None);
        }
    }
    crate::config::AppConfig::default().library_database
}

/// Resolves the unified tracking/queue SQLite database path.
/// - Explicit `configured` path always takes precedence (keeps legacy/test overrides 100% intact).
/// - Otherwise binds directly to the active bookshelf's `manga-library.sqlite` so each bookshelf
///   owns a fully isolated tracking catalog, update badges, and download queue.
pub fn resolve_mangacon_database_path_for_library(
    configured: Option<&str>,
    library_db: Option<&Path>,
    bookshelf_root: Option<&Path>,
) -> PathBuf {
    if let Some(raw) = configured {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(lib) = library_db.filter(|p| !p.as_os_str().is_empty()) {
        return lib.to_path_buf();
    }
    if let Some(root) = bookshelf_root.filter(|p| !p.as_os_str().is_empty()) {
        return crate::config::resolve_database_path(root, None);
    }
    resolve_mangacon_database_path(None)
}

pub const MANGACON_SQLITE_BUSY_TIMEOUT_MS: u64 = 15_000;

/// Opens a SQLite database in WAL-compatible read-only mode (`query_only = ON`, 8s busy timeout).
/// For pooled read queries against a migrated library database, prefer [`with_library_readonly`].
pub fn open_library_readonly(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(MANGACON_SQLITE_BUSY_TIMEOUT_MS))?;
    let _ = conn.pragma_update(None, "query_only", "ON");
    Ok(conn)
}

/// Executes a read-only closure via the process-wide `UnifiedDbPool` read pool.
pub fn with_library_readonly<T>(
    path: &Path,
    callback: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    crate::db::UnifiedDbPool::for_db_path(path).with_reader_conn(callback)
}

/// Opens a SQLite database in WAL-compatible read-write mode with an 8s busy timeout and
/// `foreign_keys = ON`. Callers performing writes must wrap mutations in
/// `TransactionBehavior::Immediate`. For serialized writes against a unified library database,
/// prefer [`with_library_write`].
pub fn open_library_write(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_millis(MANGACON_SQLITE_BUSY_TIMEOUT_MS))?;
    let _ = conn.pragma_update(None, "foreign_keys", "ON");
    let _ = conn.pragma_update(None, "journal_mode", "WAL");
    let _ = conn.pragma_update(None, "synchronous", "NORMAL");
    Ok(conn)
}

/// Executes a serialized write closure via the process-wide `UnifiedDbPool` writer lock
/// and automatically bumps write generation / dedup index epoch on commit.
pub fn with_library_write<T>(
    path: &Path,
    callback: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    crate::db::UnifiedDbPool::for_db_path(path).with_writer_conn(callback)
}

/// Executes a serialized write closure inside an `IMMEDIATE` transaction via the
/// process-wide `UnifiedDbPool` writer lock and automatically notifies post-commit hooks.
pub fn with_library_write_tx<T>(
    path: &Path,
    callback: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
) -> Result<T> {
    crate::db::UnifiedDbPool::for_db_path(path).with_writer_tx(callback)
}

/// Opens the tracking SQLite database in safe WAL-compatible read-only mode with an 8s busy timeout.
/// Never uses `?immutable=1` on a live database mutated by in-process background workers.
pub fn open_mangacon_readonly(path: &Path) -> Result<Connection> {
    open_library_readonly(path)
}

pub fn ensure_mangacon_schema(conn: &Connection) -> Result<()> {
    crate::mangacon::migration::ensure_mangacon_schema(conn)
}

pub(crate) fn ensure_mangacon_schema_if_missing(conn: &Connection) -> Result<()> {
    let has_core = table_exists(conn, "mc3_mangas")?
        && table_exists(conn, "mc3_volumes")?
        && table_exists(conn, "mc3_tasks")?
        && table_exists(conn, "mc3_config")?
        && table_exists(conn, "mc3_tag_names")?
        && table_exists(conn, "mc3_tags")?
        && table_exists(conn, "mc3_badges")?
        && table_exists(conn, "mc3_blobs")?;
    if !has_core {
        ensure_mangacon_schema(conn)?;
    }
    Ok(())
}

fn desired_download_folder_for_db(path: &Path, existing_folder: Option<&str>) -> Option<String> {
    if let Some(active_root) = crate::mangacon::worker_state::get_active_bookshelf_root() {
        let root_str = active_root.to_string_lossy().trim().to_string();
        if !root_str.is_empty() && crate::domain::path_is_under(path, &active_root) {
            return Some(root_str);
        }
    }
    if existing_folder.is_none() {
        let is_lib_db = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("manga-library.sqlite"));
        if is_lib_db {
            if let Some(inferred) =
                crate::mangacon::worker_state::infer_bookshelf_root_from_db_path(path)
            {
                let root_str = inferred.to_string_lossy().trim().to_string();
                if !root_str.is_empty() {
                    return Some(root_str);
                }
            }
        }
    }
    None
}

pub(crate) fn sync_download_folder_in_tx_if_changed(tx: &Connection, path: &Path) {
    let existing_folder = read_config_value_if_exists(tx, DOWNLOAD_FOLDER_KEY)
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(desired) = desired_download_folder_for_db(path, existing_folder.as_deref()) {
        if existing_folder.as_deref() != Some(desired.as_str()) {
            let _ = set_config_value_in_tx(tx, DOWNLOAD_FOLDER_KEY, &desired);
        }
    }
}

/// Executes a serialized tracking/mangacon write closure inside an `IMMEDIATE` transaction
/// via the process-wide `UnifiedDbPool` writer lock, ensuring `mc3_*` schema exists and
/// keeping `download_folder` in sync without opening a competing SQLite write connection.
pub fn with_mangacon_write_tx<T>(
    path: &Path,
    callback: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
) -> Result<T> {
    crate::db::UnifiedDbPool::for_db_path(path).with_raw_writer(|db| {
        ensure_mangacon_schema_if_missing(db.connection())?;
        db.with_immediate_transaction(|tx| {
            sync_download_folder_in_tx_if_changed(tx, path);
            callback(tx)
        })
    })
}

pub fn open_mangacon_write(path: &Path) -> Result<Connection> {
    let mut conn = open_library_write(path)?;
    ensure_mangacon_schema_if_missing(&conn)?;
    let existing_folder = read_config_value_if_exists(&conn, DOWNLOAD_FOLDER_KEY)
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(desired) = desired_download_folder_for_db(path, existing_folder.as_deref()) {
        if existing_folder.as_deref() != Some(desired.as_str()) {
            if let Ok(tx) =
                conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            {
                let _ = set_config_value_in_tx(&tx, DOWNLOAD_FOLDER_KEY, &desired);
                let _ = tx.commit();
            }
        }
    }
    Ok(conn)
}

pub fn resolve_effective_download_folder(connection: Option<&Connection>) -> String {
    let active_root = crate::mangacon::worker_state::get_active_bookshelf_root().and_then(|r| {
        let s = r.to_string_lossy().trim().to_string();
        (!s.is_empty()).then_some((r, s))
    });
    let conn_path = connection
        .and_then(|c| c.path())
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);

    // 1. If this DB file belongs to the currently active bookshelf root, active_root is authoritative
    //    (automatically heals moved/renamed bookshelf directories).
    if let (Some(ref db_p), Some((ref ar_path, ref ar_str))) = (&conn_path, &active_root) {
        if crate::domain::path_is_under(db_p, ar_path) {
            return ar_str.clone();
        }
    }
    // 2. Otherwise honor this DB's own configured `download_folder` (isolates multi-bookshelf DBs).
    if let Some(conn) = connection {
        if let Ok(Some(configured)) = read_config_value_if_exists(conn, DOWNLOAD_FOLDER_KEY) {
            let trimmed = configured.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.exists()
                    || p.parent()
                        .is_some_and(|parent| !parent.as_os_str().is_empty() && parent.exists())
                {
                    return trimmed.to_string();
                }
            }
        }
    }
    // 3. For a unified `manga-library.sqlite`, infer its owning bookshelf root directly from its path.
    if let Some(ref db_p) = conn_path {
        let is_lib_db = db_p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("manga-library.sqlite"));
        if is_lib_db {
            if let Some(inferred) =
                crate::mangacon::worker_state::infer_bookshelf_root_from_db_path(db_p)
            {
                let s = inferred.to_string_lossy().trim().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
    }
    // 4. Fallback to active bookshelf root if set (e.g. `connection` is None).
    if let Some((_, ar_str)) = active_root {
        return ar_str;
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        return PathBuf::from(profile)
            .join("MangaShelf")
            .to_string_lossy()
            .into_owned();
    }
    std::env::temp_dir()
        .join("MangaShelf")
        .to_string_lossy()
        .into_owned()
}

pub use crate::matcher::{
    extract_uri_source_key, normalize_alnum_lower, normalize_chapter_title_for_gap,
    source_label_for_uri,
};

fn is_active_mangacon_db(path: &Path) -> bool {
    crate::mangacon::worker_state::get_active_library_database_path()
        .is_some_and(|active| crate::domain::same_path(&active, path))
}

pub(crate) fn validate_update_target(path: &Path) -> Result<()> {
    anyhow::ensure!(is_active_mangacon_db(path), "书架已切换，本次更新检测已取消");
    let conn = open_mangacon_readonly(path)?;
    let offline = read_config_value_if_exists(&conn, OFFLINE_MODE_KEY)?
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "True" | "TRUE"));
    anyhow::ensure!(!offline, "当前书架已开启纯离线模式，无法启动联网检测");
    Ok(())
}

pub fn read_mangacon_overview(
    database_path: Option<&str>,
    executable_path: Option<&str>,
    library_database_path: Option<&Path>,
    include_local_gaps: bool,
) -> Result<MangaConOverview> {
    let db_path = resolve_mangacon_database_path_for_library(database_path, library_database_path, None);
    let exe_path_str = executable_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    let available = db_path.is_file();
    let executable_available = !exe_path_str.is_empty() && Path::new(&exe_path_str).is_file();
    let worker_epoch = current_worker_epoch();
    let active = is_active_mangacon_db(&db_path);
    let checking = active && checker_owns_db(&db_path);
    let is_process_running = checking || (active && downloader_owns_db(&db_path));
    let update_check_progress = checking.then(get_native_update_check_progress).flatten();

    if !available {
        return Ok(MangaConOverview {
            worker_epoch,
            available: false,
            executable_available,
            database_path: db_path.to_string_lossy().into_owned(),
            executable_path: exe_path_str,
            download_folder: crate::mangacon::worker_state::infer_bookshelf_root_from_db_path(&db_path)
                .map(|p| p.to_string_lossy().into_owned()),
            webp_to_png: false,
            is_process_running,
            total_tracked_mangas: 0,
            max_update_tick: 0,
            pending_updates: Vec::new(),
            local_gaps_count: 0,
            local_gaps: Vec::new(),
            task_status: MangaConTaskStatus {
                total_tasks: 0,
                active_tasks: 0,
                failed_tasks: 0,
                finished_tasks: 0,
                total_errors: 0,
                continue_last_session_tasks: None,
                continue_last_session_tasks_value: None,
                recent_tasks: Vec::new(),
                affected_locations: Vec::new(),
                recently_finished_locations: Vec::new(),
                last_error_message: None,
                paused_sources: Vec::new(),
            },
            update_check_progress,
        });
    }

    let connection = open_mangacon_readonly(&db_path)?;
    let download_folder = Some(resolve_effective_download_folder(Some(&connection)));
    let webp_to_png_raw = read_config_value_if_exists(&connection, WEBP_TO_PNG_KEY)?;
    let webp_to_png = webp_to_png_raw
        .as_deref()
        .map(|val| !matches!(val.trim(), "0" | "false" | "False" | "FALSE"))
        .unwrap_or(false);
    let (total_tracked_mangas, max_update_tick) = if table_exists(&connection, "mc3_mangas")? {
        connection.query_row(
            "SELECT COUNT(*), COALESCE(MAX(update_tick), 0) FROM mc3_mangas",
            [],
            |row| Ok((row.get::<_, i64>(0)? as usize, row.get::<_, i64>(1)?)),
        )?
    } else {
        (0, 0)
    };

    let pending_candidates = list_badged_update_candidates(&connection)?;
    let pending_updates = pending_candidates
        .into_iter()
        .map(candidate_to_item)
        .collect::<Vec<_>>();

    let local_gaps = if include_local_gaps {
        if let Some(lib_db) = library_database_path {
            list_missing_local_chapter_candidates(&connection, lib_db)?
                .into_iter()
                .map(candidate_to_item)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let task_status = read_task_status_from_connection(&connection, &db_path)?;

    Ok(MangaConOverview {
        worker_epoch,
        available: true,
        executable_available,
        database_path: db_path.to_string_lossy().into_owned(),
        executable_path: exe_path_str,
        download_folder,
        webp_to_png,
        is_process_running,
        total_tracked_mangas,
        max_update_tick,
        pending_updates,
        local_gaps_count: local_gaps.len(),
        local_gaps,
        task_status,
        update_check_progress,
    })
}

fn candidate_to_item(candidate: MangaConUpdateCandidate) -> MangaConUpdateItem {
    MangaConUpdateItem {
        manga_id: candidate.manga_id,
        volume_id: candidate.volume_id,
        manga_name: candidate.manga,
        source_label: source_label_for_uri(&candidate.uri),
        uri: candidate.uri,
        volume_key: candidate.volume_key,
        chapter_title: candidate.title,
        location: candidate.manga_location,
        is_gap: candidate.is_gap,
    }
}

pub fn set_mangacon_webp_to_png(database_path: impl AsRef<Path>, enabled: bool) -> Result<bool> {
    let value = if enabled { "1" } else { "0" };
    with_mangacon_write_tx(database_path.as_ref(), |tx| {
        tx.execute(
            "INSERT INTO mc3_config(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![WEBP_TO_PNG_KEY, value],
        )?;
        Ok(enabled)
    })
}

pub fn is_mangacon_offline_mode(database_path: &Path) -> bool {
    if !database_path.is_file() {
        return false;
    }
    open_mangacon_readonly(database_path)
        .ok()
        .and_then(|conn| read_config_value_if_exists(&conn, OFFLINE_MODE_KEY).ok().flatten())
        .is_some_and(|val| matches!(val.trim(), "1" | "true" | "True" | "TRUE"))
}

pub fn get_mangacon_update_policy(database_path: Option<&str>) -> Result<MangaConUpdatePolicy> {
    let db_path = resolve_mangacon_database_path(database_path);
    if !db_path.is_file() {
        return Ok(MangaConUpdatePolicy::default());
    }
    let conn = open_mangacon_readonly(&db_path)?;
    let offline_mode = read_config_value_if_exists(&conn, OFFLINE_MODE_KEY)?
        .as_deref()
        .is_some_and(|val| matches!(val.trim(), "1" | "true" | "True" | "TRUE"));
    let skip_tankobon_auto_update =
        read_config_value_if_exists(&conn, SKIP_TANKOBON_AUTO_UPDATE_KEY)?
            .as_deref()
            .map(|val| !matches!(val.trim(), "0" | "false" | "False" | "FALSE"))
            .unwrap_or(true);
    let auto_pack_cbz = read_config_value_if_exists(&conn, AUTO_PACK_CBZ_KEY)?
        .as_deref()
        .is_some_and(|val| matches!(val.trim(), "1" | "true" | "True" | "TRUE"));
    Ok(MangaConUpdatePolicy {
        offline_mode,
        skip_tankobon_auto_update,
        auto_pack_cbz,
    })
}

pub fn set_mangacon_update_policy(
    database_path: Option<&str>,
    offline_mode: bool,
    skip_tankobon_auto_update: bool,
    auto_pack_cbz: Option<bool>,
) -> Result<MangaConUpdatePolicy> {
    let db_path = resolve_mangacon_database_path(database_path);
    let resolved_auto_pack = with_mangacon_write_tx(&db_path, |tx| {
        set_config_value_in_tx(tx, OFFLINE_MODE_KEY, if offline_mode { "1" } else { "0" })?;
        set_config_value_in_tx(
            tx,
            SKIP_TANKOBON_AUTO_UPDATE_KEY,
            if skip_tankobon_auto_update { "1" } else { "0" },
        )?;
        let resolved_auto_pack = match auto_pack_cbz {
            Some(enabled) => {
                set_config_value_in_tx(tx, AUTO_PACK_CBZ_KEY, if enabled { "1" } else { "0" })?;
                enabled
            }
            None => read_config_value_if_exists(tx, AUTO_PACK_CBZ_KEY)?
                .as_deref()
                .is_some_and(|val| matches!(val.trim(), "1" | "true" | "True" | "TRUE")),
        };
        Ok(resolved_auto_pack)
    })?;
    if offline_mode && is_active_mangacon_db(&db_path) {
        crate::mangacon::worker_state::stop_mangacon();
    }
    Ok(MangaConUpdatePolicy {
        offline_mode,
        skip_tankobon_auto_update,
        auto_pack_cbz: resolved_auto_pack,
    })
}

pub fn queue_all_badged_updates(
    database_path: impl AsRef<Path>,
    max_updates: Option<u32>,
) -> Result<QueueMangaConUpdatesResult> {
    queue_updates_with_options(
        database_path,
        None,
        QueueUpdatesOptions {
            selected_volume_ids: None,
            include_local_gaps: false,
            max_updates,
            prefer_native_webp: None,
        },
    )
}

pub fn queue_updates_including_local_gaps(
    database_path: impl AsRef<Path>,
    companion_database_path: Option<&Path>,
    max_updates: Option<u32>,
) -> Result<QueueMangaConUpdatesResult> {
    queue_updates_with_options(
        database_path,
        companion_database_path,
        QueueUpdatesOptions {
            selected_volume_ids: None,
            include_local_gaps: companion_database_path.is_some(),
            max_updates,
            prefer_native_webp: None,
        },
    )
}

pub fn queue_updates_with_options(
    database_path: impl AsRef<Path>,
    companion_database_path: Option<&Path>,
    options: QueueUpdatesOptions,
) -> Result<QueueMangaConUpdatesResult> {
    // Hot backups are reserved for high-impact schema migration / cross-source dedup / batch bind;
    // routine chapter queueing commits atomically in an IMMEDIATE WAL transaction without stalling.
    let backup_path = PathBuf::new();
    let db_path = database_path.as_ref();
    // Pre-compute local gap candidates outside the IMMEDIATE write transaction so directory scans
    // never hold the SQLite write lock across disk I/O.
    let precomputed_gap_candidates = if options.include_local_gaps {
        if let Some(companion_database_path) = companion_database_path {
            if db_path.is_file() {
                open_mangacon_readonly(db_path)
                    .ok()
                    .and_then(|ro| {
                        if table_exists(&ro, "mc3_mangas").ok()?
                            && table_exists(&ro, "mc3_volumes").ok()?
                        {
                            list_missing_local_chapter_candidates(&ro, companion_database_path).ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    with_mangacon_write_tx(db_path, |transaction| {
        let mut candidates = list_badged_update_candidates(transaction)?;
        if !precomputed_gap_candidates.is_empty() {
            append_unique_candidates(&mut candidates, precomputed_gap_candidates);
        }

        if let Some(selected_ids) = &options.selected_volume_ids {
            if !selected_ids.is_empty() {
                let selected_set: HashSet<i64> = selected_ids.iter().copied().collect();
                candidates.retain(|c| selected_set.contains(&c.volume_id));
            }
        }

        let mut next_order_index = next_task_order_index(transaction)?;
        let mut tasks = Vec::new();
        let mut skipped_existing = 0;
        let mut cleared_update_markers = 0;
        let mut affected_manga_ids = BTreeSet::new();
        let mut affected_locations = BTreeSet::new();
        let limit = options
            .max_updates
            .map(|value| value as usize)
            .unwrap_or(usize::MAX);

        for candidate in candidates.iter().take(limit) {
            affected_locations.insert(candidate.manga_location.clone());
            let existing_task: Option<(i64, Option<i64>)> = transaction
                .query_row(
                    "SELECT rowid, finished_tick FROM mc3_tasks WHERE mu = ?1 AND vk = ?2 LIMIT 1",
                    params![candidate.uri, candidate.volume_key],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
                )
                .optional()?;
            let allow_requeue_finished = candidate.is_gap || options.selected_volume_ids.is_some();

            match existing_task {
                Some((_task_id, None)) => {
                    skipped_existing += 1;
                }
                Some((_task_id, Some(_finished))) if !allow_requeue_finished => {
                    skipped_existing += 1;
                }
                Some((task_id, Some(_finished))) => {
                    let location = format!("{}\\{}", candidate.manga_location, candidate.title);
                    let extra = serde_json::json!({
                        "mid": candidate.manga_id,
                        "vid": candidate.volume_id,
                    })
                    .to_string();
                    transaction.execute(
                        "UPDATE mc3_tasks SET errors = NULL, finished_tick = NULL, location = ?1, extra = ?2, order_index = ?3 WHERE rowid = ?4",
                        params![location, extra, next_order_index, task_id],
                    )?;
                    tasks.push(QueuedMangaConTask {
                        manga_id: candidate.manga_id,
                        volume_id: candidate.volume_id,
                        manga: candidate.manga.clone(),
                        uri: candidate.uri.clone(),
                        volume_key: candidate.volume_key.clone(),
                        title: candidate.title.clone(),
                        location,
                        extra,
                        order_index: next_order_index,
                    });
                    next_order_index += 1;
                }
                None => {
                    let location = format!("{}\\{}", candidate.manga_location, candidate.title);
                    let extra = serde_json::json!({
                        "mid": candidate.manga_id,
                        "vid": candidate.volume_id,
                    })
                    .to_string();
                    transaction.execute(
                        "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, order_index) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            candidate.uri,
                            candidate.domain,
                            candidate.volume_key,
                            location,
                            extra,
                            next_order_index,
                        ],
                    )?;
                    tasks.push(QueuedMangaConTask {
                        manga_id: candidate.manga_id,
                        volume_id: candidate.volume_id,
                        manga: candidate.manga.clone(),
                        uri: candidate.uri.clone(),
                        volume_key: candidate.volume_key.clone(),
                        title: candidate.title.clone(),
                        location,
                        extra,
                        order_index: next_order_index,
                    });
                    next_order_index += 1;
                }
            }

            cleared_update_markers += clear_volume_update_marker(transaction, candidate.volume_id)?;
            affected_manga_ids.insert(candidate.manga_id);
        }

        for manga_id in affected_manga_ids {
            sync_badge_value(transaction, manga_id)?;
        }
        // Clean up any orphan update markers or badges left behind by deleted favorites in MangaCon.
        if table_exists(transaction, "mc3_volumes")? && table_exists(transaction, "mc3_mangas")? {
            let _ = transaction.execute(
                "UPDATE mc3_volumes SET status = 0 WHERE status = 1 AND mid NOT IN (SELECT rowid FROM mc3_mangas)",
                [],
            );
        }
        if table_exists(transaction, "mc3_badges")? && table_exists(transaction, "mc3_mangas")? {
            let _ = transaction.execute(
                "DELETE FROM mc3_badges WHERE category = 1 AND id NOT IN (SELECT rowid FROM mc3_mangas)",
                [],
            );
        }
        if let Some(prefer_webp) = options.prefer_native_webp {
            set_config_value_in_tx(
                transaction,
                WEBP_TO_PNG_KEY,
                if prefer_webp { "0" } else { "1" },
            )?;
        }
        if !tasks.is_empty() || skipped_existing > 0 {
            enable_continue_last_session_tasks(transaction)?;
        }

        Ok(QueueMangaConUpdatesResult {
            backup_path: backup_path.to_string_lossy().into_owned(),
            total_updates: candidates.len(),
            queued: tasks.len(),
            skipped_existing,
            cleared_update_markers,
            tasks,
            affected_locations: affected_locations.into_iter().collect(),
        })
    })
}

pub fn read_task_status(database_path: impl AsRef<Path>) -> Result<MangaConTaskStatus> {
    let connection = open_mangacon_readonly(database_path.as_ref())?;
    read_task_status_from_connection(&connection, database_path.as_ref())
}

fn read_task_status_from_connection(connection: &Connection, db_path: &Path) -> Result<MangaConTaskStatus> {
    if !table_exists(connection, "mc3_tasks")? {
        return Ok(MangaConTaskStatus {
            total_tasks: 0,
            active_tasks: 0,
            failed_tasks: 0,
            finished_tasks: 0,
            total_errors: 0,
            continue_last_session_tasks: None,
            continue_last_session_tasks_value: None,
            last_error_message: None,
            paused_sources: Vec::new(),
            recent_tasks: Vec::new(),
            affected_locations: Vec::new(),
            recently_finished_locations: Vec::new(),
        });
    }

    let (total_tasks, active_tasks, failed_tasks, finished_tasks, total_errors) = connection
        .query_row(
            r#"
            SELECT
                COUNT(*),
                SUM(CASE WHEN finished_tick IS NULL THEN 1 ELSE 0 END),
                SUM(CASE WHEN COALESCE(errors, 0) > 0 THEN 1 ELSE 0 END),
                SUM(CASE WHEN finished_tick IS NOT NULL AND COALESCE(errors, 0) = 0 THEN 1 ELSE 0 END),
                SUM(COALESCE(errors, 0))
            FROM mc3_tasks
            "#,
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                ))
            },
        )?;
    let continue_last_session_tasks_value =
        read_config_value_if_exists(connection, CONTINUE_LAST_SESSION_TASKS_KEY)?;
    let continue_last_session_tasks = continue_last_session_tasks_value
        .as_deref()
        .map(|value| matches!(value.trim(), "1" | "true" | "True" | "TRUE"));
    let download_folder = Some(resolve_effective_download_folder(Some(connection)));
    let active = is_active_mangacon_db(db_path);
    let (live_progress_map, active_task_ids) = if active && downloader_owns_db(db_path) {
        (
            crate::mangacon::worker_state::get_all_native_task_progress(),
            crate::mangacon::worker_state::get_active_native_task_ids(),
        )
    } else {
        Default::default()
    };
    let tripped_sources = if active {
        crate::mangacon::worker_state::get_tripped_download_sources()
    } else {
        HashSet::new()
    };
    let mut paused_sources: Vec<String> = tripped_sources.iter().cloned().collect();
    paused_sources.sort();

    struct RawTaskRow {
        task_id: i64,
        uri: String,
        volume_key: String,
        location: String,
        errors: i64,
        order_index: Option<i64>,
        finished_tick: Option<i64>,
    }

    let mut raw_tasks: Vec<RawTaskRow> = Vec::new();
    {
        let mut active_or_failed_stmt = connection.prepare(
            r#"
            SELECT rowid, mu, vk, location, COALESCE(errors, 0), order_index, finished_tick
            FROM mc3_tasks
            WHERE finished_tick IS NULL OR COALESCE(errors, 0) > 0
            "#,
        )?;
        let rows = active_or_failed_stmt.query_map([], |row| {
            Ok(RawTaskRow {
                task_id: row.get(0)?,
                uri: row.get(1)?,
                volume_key: row.get(2)?,
                location: row.get(3)?,
                errors: row.get(4)?,
                order_index: row.get(5)?,
                finished_tick: row.get(6)?,
            })
        })?;
        for r in rows {
            raw_tasks.push(r?);
        }
    }
    // Always include recent finished tasks (up to 40) alongside ALL active/failed tasks so
    // the full download queue (even 100+ items) stays visible and cancellable without truncation.
    {
        let mut finished_stmt = connection.prepare(
            r#"
            SELECT rowid, mu, vk, location, COALESCE(errors, 0), order_index, finished_tick
            FROM mc3_tasks
            WHERE finished_tick IS NOT NULL AND COALESCE(errors, 0) = 0
            ORDER BY finished_tick DESC, rowid DESC
            LIMIT 40
            "#,
        )?;
        let rows = finished_stmt.query_map([], |row| {
            Ok(RawTaskRow {
                task_id: row.get(0)?,
                uri: row.get(1)?,
                volume_key: row.get(2)?,
                location: row.get(3)?,
                errors: row.get(4)?,
                order_index: row.get(5)?,
                finished_tick: row.get(6)?,
            })
        })?;
        for r in rows {
            raw_tasks.push(r?);
        }
    }

    raw_tasks.sort_by(|a, b| {
        let bucket = |row: &RawTaskRow| -> i32 {
            if row.finished_tick.is_none()
                && (active_task_ids.contains(&row.task_id)
                    || live_progress_map.contains_key(&row.task_id))
            {
                -1
            } else if row.finished_tick.is_none() {
                let src = extract_uri_source_key(&row.uri);
                if tripped_sources.contains(src) {
                    1
                } else {
                    0
                }
            } else if row.errors > 0 {
                2
            } else {
                3
            }
        };
        let ba = bucket(a);
        let bb = bucket(b);
        ba.cmp(&bb).then_with(|| match ba {
            -1..=1 => a
                .order_index
                .unwrap_or(999_999_999)
                .cmp(&b.order_index.unwrap_or(999_999_999))
                .then_with(|| a.task_id.cmp(&b.task_id)),
            2 => b.task_id.cmp(&a.task_id),
            _ => b
                .finished_tick
                .unwrap_or(0)
                .cmp(&a.finished_tick.unwrap_or(0))
                .then_with(|| b.task_id.cmp(&a.task_id)),
        })
    });

    let mut recent_tasks = Vec::with_capacity(raw_tasks.len());
    for raw in raw_tasks {
        let (manga_location, chapter_title) = split_task_location(&raw.location);
        let status = if raw.finished_tick.is_none() {
            "active".to_string()
        } else if raw.errors > 0 {
            "failed".to_string()
        } else {
            "finished".to_string()
        };

        let mut downloaded_pages = None;
        let mut total_pages = None;
        if status == "active" {
            if let Some(p) = live_progress_map.get(&raw.task_id) {
                downloaded_pages = Some(p.downloaded_pages);
                if p.total_pages > 0 {
                    total_pages = Some(p.total_pages);
                }
            } else if let Some(root) = download_folder.as_deref() {
                let dir = PathBuf::from(root).join(&raw.location);
                let staging_dir = crate::mangacon::parser::chapter_staging_dir(&dir);
                let disk_count = count_images_in_dir(&staging_dir).max(count_images_in_dir(&dir));
                if disk_count > 0 {
                    downloaded_pages = Some(disk_count);
                }
            }
        }

        recent_tasks.push(MangaConTaskItem {
            task_id: raw.task_id,
            uri: raw.uri,
            volume_key: raw.volume_key,
            location: raw.location,
            manga_location,
            chapter_title,
            status,
            errors: raw.errors,
            order_index: raw.order_index,
            downloaded_pages,
            total_pages,
        });
    }

    let (unix_min, unix_max, dotnet_min, dotnet_max) = recent_task_tick_bounds();
    let mut loc_stmt = connection.prepare(
        r#"
        SELECT DISTINCT location
        FROM mc3_tasks
        WHERE finished_tick IS NULL
           OR COALESCE(errors, 0) > 0
           OR (finished_tick BETWEEN ?1 AND ?2)
           OR (finished_tick BETWEEN ?3 AND ?4)
        "#,
    )?;
    let loc_rows = loc_stmt.query_map(
        params![unix_min, unix_max, dotnet_min, dotnet_max],
        |row| row.get::<_, String>(0),
    )?;
    let mut affected_locations = BTreeSet::new();
    for loc in loc_rows {
        let loc = loc?;
        let (manga_loc, _) = split_task_location(&loc);
        if !manga_loc.is_empty() {
            affected_locations.insert(manga_loc);
        }
    }

    let mut fin_loc_stmt = connection.prepare(
        r#"
        SELECT DISTINCT location
        FROM mc3_tasks
        WHERE finished_tick IS NOT NULL
          AND COALESCE(errors, 0) = 0
          AND ((finished_tick BETWEEN ?1 AND ?2) OR (finished_tick BETWEEN ?3 AND ?4))
        "#,
    )?;
    let fin_loc_rows = fin_loc_stmt.query_map(
        params![unix_min, unix_max, dotnet_min, dotnet_max],
        |row| row.get::<_, String>(0),
    )?;
    let mut recently_finished_locations = BTreeSet::new();
    for loc in fin_loc_rows {
        let loc = loc?;
        let (manga_loc, _) = split_task_location(&loc);
        if !manga_loc.is_empty() {
            recently_finished_locations.insert(manga_loc);
        }
    }

    Ok(MangaConTaskStatus {
        total_tasks: total_tasks as usize,
        active_tasks: active_tasks as usize,
        failed_tasks: failed_tasks as usize,
        finished_tasks: finished_tasks as usize,
        total_errors: total_errors as usize,
        continue_last_session_tasks,
        continue_last_session_tasks_value,
        last_error_message: active
            .then(crate::mangacon::worker_state::get_last_native_download_error)
            .flatten(),
        paused_sources,
        recent_tasks,
        affected_locations: affected_locations.into_iter().collect(),
        recently_finished_locations: recently_finished_locations.into_iter().collect(),
    })
}

fn split_task_location(location: &str) -> (String, String) {
    let normalized = location.replace('/', "\\");
    if let Some((manga, chapter)) = normalized.split_once('\\') {
        (manga.trim().to_string(), chapter.trim().to_string())
    } else {
        (normalized.trim().to_string(), String::new())
    }
}

pub fn requeue_failed_tasks_for_repair(
    database_path: impl AsRef<Path>,
    max_tasks: Option<u32>,
) -> Result<RepairMangaConFailedTasksResult> {
    // Hot backups are reserved for high-impact schema migration / cross-source dedup / batch bind;
    // routine chapter queueing commits atomically in an IMMEDIATE WAL transaction without stalling.
    let backup_path = PathBuf::new();
    with_mangacon_write_tx(database_path.as_ref(), |transaction| {
        let failed_tasks = list_failed_task_candidates(transaction)?;
        let start_order_index = next_task_order_index(transaction)?;
        let limit = max_tasks.map(|value| value as usize).unwrap_or(usize::MAX);
        let mut tasks = Vec::new();
        let mut affected_locations = BTreeSet::new();

        for (next_order_index, task) in (start_order_index..).zip(failed_tasks.iter().take(limit)) {
            let (manga_loc, _) = split_task_location(&task.location);
            if !manga_loc.is_empty() {
                affected_locations.insert(manga_loc);
            }
            transaction.execute(
                "UPDATE mc3_tasks SET errors = NULL, finished_tick = NULL, order_index = ?1 WHERE rowid = ?2",
                params![next_order_index, task.task_id],
            )?;
            tasks.push(RequeuedMangaConRepairTask {
                task_id: task.task_id,
                uri: task.uri.clone(),
                volume_key: task.volume_key.clone(),
                location: task.location.clone(),
                errors: task.errors,
                order_index: next_order_index,
            });
        }
        if !tasks.is_empty() {
            enable_continue_last_session_tasks(transaction)?;
        }

        Ok(RepairMangaConFailedTasksResult {
            backup_path: backup_path.to_string_lossy().into_owned(),
            total_failed: failed_tasks.len(),
            requeued: tasks.len(),
            tasks,
            affected_locations: affected_locations.into_iter().collect(),
        })
    })
}

pub fn prepare_unfinished_tasks_for_resume(
    database_path: impl AsRef<Path>,
) -> Result<ResumeMangaConUnfinishedTasksResult> {
    // Hot backups are reserved for high-impact schema migration / cross-source dedup / batch bind;
    // routine chapter queueing commits atomically in an IMMEDIATE WAL transaction without stalling.
    let backup_path = PathBuf::new();
    with_mangacon_write_tx(database_path.as_ref(), |transaction| {
        let total_unfinished = count_unfinished_tasks(transaction)?;
        let mut affected_locations = BTreeSet::new();
        if total_unfinished > 0 {
            let mut stmt = transaction
                .prepare("SELECT DISTINCT location FROM mc3_tasks WHERE finished_tick IS NULL")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for loc in rows {
                let (manga_loc, _) = split_task_location(&loc?);
                if !manga_loc.is_empty() {
                    affected_locations.insert(manga_loc);
                }
            }
            drop(stmt);
            enable_continue_last_session_tasks(transaction)?;
        }

        Ok(ResumeMangaConUnfinishedTasksResult {
            backup_path: backup_path.to_string_lossy().into_owned(),
            total_unfinished,
            resume_configured: total_unfinished > 0,
            affected_locations: affected_locations.into_iter().collect(),
        })
    })
}

pub fn clear_finished_tasks(database_path: impl AsRef<Path>) -> Result<(usize, Vec<String>)> {
    if !database_path.as_ref().is_file() {
        return Ok((0, Vec::new()));
    }
    with_mangacon_write_tx(database_path.as_ref(), |transaction| {
        if !table_exists(transaction, "mc3_tasks")? {
            return Ok((0, Vec::new()));
        }
        let mut affected_locations = BTreeSet::new();
        {
            let mut stmt = transaction.prepare(
                "SELECT DISTINCT location FROM mc3_tasks WHERE finished_tick IS NOT NULL AND COALESCE(errors, 0) = 0",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for loc in rows {
                let (manga_loc, _) = split_task_location(&loc?);
                if !manga_loc.is_empty() {
                    affected_locations.insert(manga_loc);
                }
            }
        }
        let deleted = transaction.execute(
            "DELETE FROM mc3_tasks WHERE finished_tick IS NOT NULL AND COALESCE(errors, 0) = 0",
            [],
        )?;
        Ok((deleted, affected_locations.into_iter().collect()))
    })
}

pub fn import_parsed_manga_and_queue(
    database_path: impl AsRef<Path>,
    request: ImportMangaConUrlRequest,
) -> Result<ImportMangaConUrlResult> {
    use crate::mangacon::parser::{fetch_cover_bytes, sanitize_windows_folder_name};

    let db_path = database_path.as_ref();
    if !request.add_to_favorites && request.selected_volume_keys.is_empty() {
        anyhow::bail!("请至少选择一个要下载的章节，或勾选“加入追更收藏”");
    }

    // Download cover bytes once (best-effort) OUTSIDE all SQLite write transactions
    // so network latency never holds a database write lock.
    let downloaded_cover_bytes: Option<Vec<u8>> = request
        .cover_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|url| fetch_cover_bytes(url, request.canonical_url.as_deref()).ok());

    let backup_path = PathBuf::new();
    let _ = request.skip_backup;

    let explicit_lib = request
        .library_database_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let looks_like_unified_lib = explicit_lib
        .as_deref()
        .is_some_and(|p| crate::domain::same_path(p, db_path))
        || db_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("manga-library.sqlite"));

    let download_folder_hint = if db_path.is_file() {
        open_mangacon_readonly(db_path)
            .ok()
            .map(|c| resolve_effective_download_folder(Some(&c)))
            .unwrap_or_else(|| resolve_effective_download_folder(None))
    } else {
        resolve_effective_download_folder(None)
    };
    let inferred_lib = (!download_folder_hint.trim().is_empty())
        .then(|| crate::config::resolve_database_path(Path::new(&download_folder_hint), None));
    let target_lib_db = explicit_lib.or_else(|| {
        inferred_lib.filter(|p| p.is_file() || crate::domain::same_path(p, db_path))
    });
    let is_same_db = looks_like_unified_lib
        || target_lib_db
            .as_deref()
            .is_some_and(|lib_p| crate::domain::same_path(lib_p, db_path))
        || (target_lib_db.is_none()
            && db_path.is_file()
            && open_mangacon_readonly(db_path)
                .ok()
                .is_some_and(|c| table_exists(&c, "comics").unwrap_or(false)));

    type ImportTxOutcome = (
        Option<i64>,
        String,
        bool,
        usize,
        Vec<QueuedMangaConTask>,
        usize,
        String,
        Option<String>,
    );
    let run_import_tx = |transaction: &rusqlite::Transaction<'_>| -> Result<ImportTxOutcome> {
        ensure_mangacon_schema_if_missing(transaction)?;
        sync_download_folder_in_tx_if_changed(transaction, db_path);

        let desired_location = sanitize_windows_folder_name(
            request
                .location
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&request.name),
        );

    let existing_manga: Option<(i64, String)> = transaction
        .query_row(
            "SELECT rowid, location FROM mc3_mangas WHERE uri = ?1 LIMIT 1",
            params![request.uri],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;

    let manga_location = existing_manga
        .as_ref()
        .map(|(_, loc)| loc.trim().to_string())
        .filter(|loc| !loc.is_empty())
        .unwrap_or(desired_location);

    let status_code: i64 = match request.finished {
        Some(true) => 1,
        Some(false) => 2,
        None => 0,
    };
    let now_tick = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;

    let mut manga_id: Option<i64> = existing_manga.map(|(id, _)| id);
    let mut volume_id_by_key: HashMap<String, i64> = HashMap::new();
    let mut total_volumes_saved = 0usize;
    let should_save_favorite = request.add_to_favorites || manga_id.is_some();

    // Disambiguate duplicate chapter titles (e.g. multiple "短篇") using shared matcher utility
    let effective_title_by_key = crate::matcher::disambiguate_key_titles(
        request
            .sections
            .iter()
            .flat_map(|s| s.volumes.iter().map(|v| (v.key.as_str(), v.title.as_str()))),
    );

    if should_save_favorite {
        let mid = if let Some(mid) = manga_id {
            transaction.execute(
                "UPDATE mc3_mangas SET name = ?1, status = ?2, update_tick = ?3 WHERE rowid = ?4",
                params![request.name.trim(), status_code, now_tick, mid],
            )?;
            mid
        } else {
            transaction.execute(
                "INSERT INTO mc3_mangas(uri, name, domain, groups, location, status, order_tick, update_tick) VALUES (?1, ?2, ?3, '[]', ?4, ?5, ?6, ?6)",
                params![
                    request.uri.trim(),
                    request.name.trim(),
                    request.domain.as_deref(),
                    manga_location,
                    status_code,
                    now_tick,
                ],
            )?;
            let inserted = transaction.last_insert_rowid();
            manga_id = Some(inserted);
            inserted
        };

        let mut groups_json = Vec::new();
        for section in &request.sections {
            let mut section_volume_ids = Vec::with_capacity(section.volumes.len());
            for vol in &section.volumes {
                let eff_title = effective_title_by_key
                    .get(&vol.key)
                    .map(String::as_str)
                    .unwrap_or(&vol.title);
                let vid = if let Some(existing_vid) = transaction
                    .query_row(
                        "SELECT rowid FROM mc3_volumes WHERE mid = ?1 AND key = ?2",
                        params![mid, vol.key],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()?
                {
                    transaction.execute(
                        "UPDATE mc3_volumes SET title = ?1 WHERE rowid = ?2",
                        params![eff_title, existing_vid],
                    )?;
                    existing_vid
                } else {
                    transaction.execute(
                        "INSERT INTO mc3_volumes(mid, key, title, status) VALUES (?1, ?2, ?3, 0)",
                        params![mid, vol.key, eff_title],
                    )?;
                    transaction.last_insert_rowid()
                };
                volume_id_by_key.insert(vol.key.clone(), vid);
                section_volume_ids.push(vid);
                total_volumes_saved += 1;
            }

            let clean_sec_name = section
                .name
                .as_deref()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && *s != "默認" && *s != "默认");
            if let Some(sec_name) = clean_sec_name {
                groups_json.push(serde_json::json!({
                    "name": sec_name,
                    "volumes": section_volume_ids,
                }));
            } else {
                groups_json.push(serde_json::json!({
                    "volumes": section_volume_ids,
                }));
            }
        }

        let groups_str = serde_json::to_string(&groups_json)?;
        transaction.execute(
            "UPDATE mc3_mangas SET groups = ?1 WHERE rowid = ?2",
            params![groups_str, mid],
        )?;

        for author in &request.authors {
            let trimmed = author.trim();
            if trimmed.is_empty() {
                continue;
            }
            transaction.execute(
                "INSERT OR IGNORE INTO mc3_tag_names(name) VALUES (?1)",
                params![trimmed],
            )?;
            if let Some(tid) = transaction
                .query_row(
                    "SELECT rowid FROM mc3_tag_names WHERE name = ?1",
                    params![trimmed],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
            {
                transaction.execute(
                    "INSERT OR IGNORE INTO mc3_tags(mid, tid) VALUES (?1, ?2)",
                    params![mid, tid],
                )?;
            }
        }
    }

    // Queue selected chapters into `mc3_tasks`
    let selected_set: HashSet<&str> = request
        .selected_volume_keys
        .iter()
        .map(|s| s.as_str())
        .collect();
    let mut next_order_index = next_task_order_index(transaction)?;
    let mut tasks = Vec::new();
    let mut skipped_existing = 0usize;
    let mut seen_keys = HashSet::new();

    for section in &request.sections {
        for vol in &section.volumes {
            if !selected_set.contains(vol.key.as_str()) || !seen_keys.insert(vol.key.clone()) {
                continue;
            }

            let eff_title = effective_title_by_key
                .get(&vol.key)
                .map(String::as_str)
                .unwrap_or(&vol.title);
            let chapter_folder = sanitize_windows_folder_name(eff_title);
            let task_location = format!("{}\\{}", manga_location, chapter_folder);
            let vid = volume_id_by_key.get(&vol.key).copied().unwrap_or(0);
            let extra_opt = manga_id.map(|mid| {
                serde_json::json!({
                    "mid": mid,
                    "vid": vid,
                })
                .to_string()
            });

            // Check if a task already exists in `mc3_tasks`
            let existing_task: Option<(i64, Option<i64>)> = transaction
                .query_row(
                    "SELECT rowid, finished_tick FROM mc3_tasks WHERE mu = ?1 AND vk = ?2 LIMIT 1",
                    params![request.uri, vol.key],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
                )
                .optional()?;

            match existing_task {
                Some((_task_id, None)) => {
                    // Already active in queue
                    skipped_existing += 1;
                }
                Some((task_id, Some(_finished))) => {
                    // Previously finished/failed task re-selected by user -> reset and requeue
                    transaction.execute(
                        "UPDATE mc3_tasks SET errors = NULL, finished_tick = NULL, location = ?1, extra = ?2, order_index = ?3 WHERE rowid = ?4",
                        params![
                            task_location,
                            extra_opt.as_deref(),
                            next_order_index,
                            task_id,
                        ],
                    )?;
                    tasks.push(QueuedMangaConTask {
                        manga_id: manga_id.unwrap_or(0),
                        volume_id: vid,
                        manga: request.name.clone(),
                        uri: request.uri.clone(),
                        volume_key: vol.key.clone(),
                        title: vol.title.clone(),
                        location: task_location,
                        extra: extra_opt.unwrap_or_default(),
                        order_index: next_order_index,
                    });
                    next_order_index += 1;
                }
                None => {
                    transaction.execute(
                        "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, order_index) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            request.uri,
                            request.domain.as_deref(),
                            vol.key,
                            task_location,
                            extra_opt.as_deref(),
                            next_order_index,
                        ],
                    )?;
                    tasks.push(QueuedMangaConTask {
                        manga_id: manga_id.unwrap_or(0),
                        volume_id: vid,
                        manga: request.name.clone(),
                        uri: request.uri.clone(),
                        volume_key: vol.key.clone(),
                        title: vol.title.clone(),
                        location: task_location,
                        extra: extra_opt.unwrap_or_default(),
                        order_index: next_order_index,
                    });
                    next_order_index += 1;
                }
            }

            if vid > 0 {
                let _ = clear_volume_update_marker(transaction, vid);
            }
        }
    }

    if let Some(mid) = manga_id {
        sync_badge_value(transaction, mid)?;
    }
    if let Some(prefer_webp) = request.prefer_native_webp {
        set_config_value_in_tx(
            transaction,
            WEBP_TO_PNG_KEY,
            if prefer_webp { "0" } else { "1" },
        )?;
    }
    if !tasks.is_empty() || skipped_existing > 0 {
        enable_continue_last_session_tasks(transaction)?;
    }

    let download_folder = resolve_effective_download_folder(Some(transaction));
    let mut library_comic_id: Option<String> = None;

    // Single-DB ACID guarantee: when `db_path` and library DB are the SAME `manga-library.sqlite`,
    // upsert `comics` / `comic_tags` / `collection_comics` inside the EXACT SAME `IMMEDIATE`
    // transaction so `mc3_*` and `comics` commit or roll back atomically with zero swallowed errors!
        if is_same_db && !download_folder.trim().is_empty() {
            let download_root = PathBuf::from(&download_folder);
            let manga_dir = download_root.join(&manga_location);
            let cid = upsert_imported_comic_in_tx(
                transaction,
                &download_root,
                &manga_dir,
                &manga_location,
                &request,
                downloaded_cover_bytes.as_deref(),
            )?;
            library_comic_id = Some(cid);
        }

        Ok((
            manga_id,
            manga_location,
            should_save_favorite,
            total_volumes_saved,
            tasks,
            skipped_existing,
            download_folder,
            library_comic_id,
        ))
    };

    let (
        manga_id,
        manga_location,
        should_save_favorite,
        total_volumes_saved,
        tasks,
        skipped_existing,
        download_folder,
        mut library_comic_id,
    ) = if is_same_db {
        with_library_write_tx(db_path, run_import_tx)?
    } else {
        with_mangacon_write_tx(db_path, run_import_tx)?
    };

    if !download_folder.trim().is_empty() {
        let download_root = PathBuf::from(&download_folder);
        let manga_dir = download_root.join(&manga_location);
        let _ = fs::create_dir_all(&manga_dir);

        if !is_same_db {
            if let (Some(mid), Some(bytes)) = (manga_id, downloaded_cover_bytes.as_deref()) {
                if let Some(parent_dir) = db_path.parent() {
                    let covers_dir = parent_dir.join("Covers");
                    let cover_dest = covers_dir.join(mid.to_string());
                    if !cover_dest.exists() {
                        let _ = fs::create_dir_all(&covers_dir);
                        if let Ok(img) = image::load_from_memory(bytes) {
                            let _ = img.save_with_format(&cover_dest, image::ImageFormat::Png);
                        }
                    }
                }
            }

            if let Some(lib_db_path) = target_lib_db {
                let cid = upsert_imported_comic_in_library(
                    &lib_db_path,
                    &download_root,
                    &manga_dir,
                    &manga_location,
                    &request,
                    downloaded_cover_bytes.as_deref(),
                )?;
                library_comic_id = Some(cid);
            }
        }
    }

    crate::mangacon::dedup_index::bump_dedup_index_epoch();

    Ok(ImportMangaConUrlResult {
        backup_path: backup_path.to_string_lossy().into_owned(),
        manga_id,
        uri: request.uri,
        name: request.name,
        location: manga_location.clone(),
        added_to_favorites: should_save_favorite,
        total_volumes_saved,
        queued: tasks.len(),
        skipped_existing,
        tasks,
        affected_locations: vec![manga_location],
        library_comic_id,
    })
}

fn upsert_imported_comic_in_tx(
    conn: &Connection,
    bookshelf_root: &Path,
    manga_dir: &Path,
    manga_location: &str,
    request: &ImportMangaConUrlRequest,
    cover_bytes: Option<&[u8]>,
) -> Result<String> {
    use crate::{
        cover::write_cover_thumbnail_from_bytes,
        db::{
            find_comic_by_id_location_or_uri_on, now_stamp_on, update_collection_comics_on,
            upsert_comic_on,
        },
        domain::{local_comic_id, Comic, ScanStatus, SeriesStatus},
    };

    let computed_id = local_comic_id(manga_dir);
    let existing = find_comic_by_id_location_or_uri_on(
        conn,
        &computed_id,
        manga_location,
        Some(request.uri.trim()),
    )?;

    let author_str = {
        let joined = request
            .authors
            .iter()
            .map(|a| a.trim())
            .filter(|a| !a.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        if joined.is_empty() {
            None
        } else {
            Some(joined)
        }
    };

    let series_status = match request.finished {
        Some(true) => Some(SeriesStatus::Completed),
        Some(false) => Some(SeriesStatus::Ongoing),
        None => None,
    };

    let mut comic = if let Some(mut found) = existing {
        if found.source_uri.is_none() && !request.uri.trim().is_empty() {
            found.source_uri = Some(request.uri.trim().to_string());
        }
        if found.author.as_deref().map(str::trim).unwrap_or("").is_empty() {
            found.author = author_str;
        }
        if found.series_status.is_none() {
            found.series_status = series_status;
        }
        if request.favorite_in_library == Some(true) {
            found.favorited = true;
        }
        if found.local_path.is_none() {
            found.local_path = Some(manga_dir.to_path_buf());
        }
        found
    } else {
        let mut fresh = Comic::from_local_directory(manga_location, manga_dir.to_path_buf());
        let trimmed_name = request.name.trim();
        if !trimmed_name.is_empty() {
            fresh.name = trimmed_name.to_string();
        }
        fresh.scan_status = ScanStatus::Imported;
        fresh.favorited = request.favorite_in_library.unwrap_or(false);
        fresh.author = author_str;
        fresh.source_uri = Some(request.uri.trim().to_string());
        fresh.series_status = series_status;
        fresh.shelf_updated_at = Some(now_stamp_on(conn));
        fresh
    };

    if let Some(ref extra_tags) = request.tags {
        for tag in extra_tags {
            let t = tag.trim();
            if !t.is_empty() && !comic.tags.iter().any(|ex| ex.eq_ignore_ascii_case(t)) {
                comic.tags.push(t.to_string());
            }
        }
    }

    if comic.cover_path.as_ref().is_none_or(|p| !p.exists()) {
        if let Some(bytes) = cover_bytes {
            if let Ok(saved_cover) =
                write_cover_thumbnail_from_bytes(bookshelf_root, &comic.id, bytes)
            {
                comic.cover_path = Some(saved_cover);
            }
        }
    }

    upsert_comic_on(conn, &comic)?;

    if let Some(collection_id) = request
        .collection_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        update_collection_comics_on(conn, collection_id, std::slice::from_ref(&comic.id), true)?;
    }

    Ok(comic.id)
}

fn upsert_imported_comic_in_library(
    library_db_path: &Path,
    bookshelf_root: &Path,
    manga_dir: &Path,
    manga_location: &str,
    request: &ImportMangaConUrlRequest,
    cover_bytes: Option<&[u8]>,
) -> Result<String> {
    with_library_write_tx(library_db_path, |tx| {
        upsert_imported_comic_in_tx(
            tx,
            bookshelf_root,
            manga_dir,
            manga_location,
            request,
            cover_bytes,
        )
    })
}

/// Selects volume keys for one-click / batch discovery import.
/// By design (per user preference), `"all"` (the default) enqueues ALL undownloaded/unqueued
/// chapters & volumes INCLUDING tankobon volumes (never skipping tankobons).
pub fn select_discover_volume_keys(
    sections: &[crate::mangacon::parser::ParsedMangaSection],
    chapter_mode: Option<&str>,
) -> Vec<String> {
    let mode = chapter_mode
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "all".to_string());
    if mode == "track_only" {
        return Vec::new();
    }
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for section in sections {
        for vol in &section.volumes {
            if !vol.already_downloaded && !vol.already_queued && seen.insert(vol.key.clone()) {
                keys.push(vol.key.clone());
            }
        }
    }
    keys
}

pub fn quick_import_discover_manga(
    mangacon_db_path: &Path,
    library_db_path: Option<&Path>,
    request: QuickImportDiscoverRequest,
    skip_backup: bool,
    auto_launch: bool,
) -> QuickImportDiscoverResult {
    use crate::mangacon::{
        dedup_index::{DedupeStatus, LibraryDedupeIndex},
        parser::fetch_and_parse_manga_url,
    };

    let force = request.force_duplicate.unwrap_or(false);
    let uri = request.uri.trim().to_string();
    let fallback_name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&uri)
        .to_string();

    if uri.is_empty() {
        return QuickImportDiscoverResult {
            status: "error".to_string(),
            uri,
            name: fallback_name,
            location: None,
            comic_id: None,
            queued: 0,
            total_chapters: 0,
            skipped_existing: 0,
            launched: false,
            dedupe_match: None,
            similar_matches: Vec::new(),
            message: "漫画 URI 或网址为空".to_string(),
        };
    }

    // Fast pre-flight dedupe & similar-title check before spending a network request
    if !force {
        let bookshelf_root = crate::mangacon::worker_state::get_active_bookshelf_root().or_else(
            || {
                library_db_path
                    .and_then(crate::mangacon::worker_state::infer_bookshelf_root_from_db_path)
            },
        );
        let index = LibraryDedupeIndex::get_or_load_cached(
            Some(mangacon_db_path),
            library_db_path,
            bookshelf_root.as_deref(),
        );
        let query_name = request.name.as_deref().unwrap_or("");
        let pre = index.check(&uri, query_name, &[], &[]);
        let pre_similar = index.find_similar_matches(&uri, query_name, &[], &[], 5);
        if matches!(pre.status, DedupeStatus::InLibrary | DedupeStatus::InQueue) {
            let reason = pre
                .reason
                .clone()
                .unwrap_or_else(|| "书库或队列中已存在同书".to_string());
            return QuickImportDiscoverResult {
                status: "duplicate_skipped".to_string(),
                uri,
                name: fallback_name,
                location: pre.matched_location.clone(),
                comic_id: pre.matched_comic_id.clone(),
                queued: 0,
                total_chapters: 0,
                skipped_existing: 0,
                launched: false,
                dedupe_match: Some(pre),
                similar_matches: pre_similar,
                message: format!("书库中已有该漫画：{reason}"),
            };
        }
        if pre.status == DedupeStatus::SuspectedDuplicate || !pre_similar.is_empty() {
            let top_title = pre_similar
                .first()
                .map(|m| m.title.clone())
                .or_else(|| pre.matched_title.clone())
                .unwrap_or_else(|| fallback_name.clone());
            return QuickImportDiscoverResult {
                status: "needs_confirmation".to_string(),
                uri,
                name: fallback_name,
                location: pre_similar
                    .first()
                    .map(|m| m.location.clone())
                    .or_else(|| pre.matched_location.clone()),
                comic_id: pre_similar
                    .first()
                    .and_then(|m| m.comic_id.clone())
                    .or_else(|| pre.matched_comic_id.clone()),
                queued: 0,
                total_chapters: 0,
                skipped_existing: 0,
                launched: false,
                dedupe_match: (pre.status != DedupeStatus::New).then_some(pre),
                similar_matches: pre_similar,
                message: format!("书库中已有名字类似的漫画《{top_title}》，请确认是否继续下载"),
            };
        }
    }

    let parsed = match fetch_and_parse_manga_url(&uri, Some(mangacon_db_path), library_db_path) {
        Ok(p) => p,
        Err(err) => {
            return QuickImportDiscoverResult {
                status: "error".to_string(),
                uri,
                name: fallback_name,
                location: None,
                comic_id: None,
                queued: 0,
                total_chapters: 0,
                skipped_existing: 0,
                launched: false,
                dedupe_match: None,
                similar_matches: Vec::new(),
                message: format!("解析漫画详情页失败：{err}"),
            };
        }
    };

    // Second dedupe & similar-title guard using authoritative detail-page title + aliases + authors
    if !force {
        if let Some(ref dm) = parsed.dedupe_match {
            if matches!(dm.status, DedupeStatus::InLibrary | DedupeStatus::InQueue) {
                let reason = dm
                    .reason
                    .clone()
                    .unwrap_or_else(|| "书库或队列中已存在同书".to_string());
                return QuickImportDiscoverResult {
                    status: "duplicate_skipped".to_string(),
                    uri: parsed.uri,
                    name: parsed.name,
                    location: dm.matched_location.clone(),
                    comic_id: dm.matched_comic_id.clone(),
                    queued: 0,
                    total_chapters: parsed.total_chapters,
                    skipped_existing: 0,
                    launched: false,
                    dedupe_match: Some(dm.clone()),
                    similar_matches: parsed.similar_matches,
                    message: format!("书库中已有该漫画：{reason}"),
                };
            }
        }
        let is_suspected = parsed
            .dedupe_match
            .as_ref()
            .is_some_and(|dm| dm.status == DedupeStatus::SuspectedDuplicate);
        if is_suspected || !parsed.similar_matches.is_empty() {
            let top_title = parsed
                .similar_matches
                .first()
                .map(|m| m.title.clone())
                .or_else(|| {
                    parsed
                        .dedupe_match
                        .as_ref()
                        .and_then(|dm| dm.matched_title.clone())
                })
                .unwrap_or_else(|| parsed.name.clone());
            return QuickImportDiscoverResult {
                status: "needs_confirmation".to_string(),
                uri: parsed.uri,
                name: parsed.name,
                location: parsed
                    .similar_matches
                    .first()
                    .map(|m| m.location.clone())
                    .or_else(|| {
                        parsed
                            .dedupe_match
                            .as_ref()
                            .and_then(|dm| dm.matched_location.clone())
                    }),
                comic_id: parsed
                    .similar_matches
                    .first()
                    .and_then(|m| m.comic_id.clone())
                    .or_else(|| {
                        parsed
                            .dedupe_match
                            .as_ref()
                            .and_then(|dm| dm.matched_comic_id.clone())
                    }),
                queued: 0,
                total_chapters: parsed.total_chapters,
                skipped_existing: 0,
                launched: false,
                dedupe_match: parsed.dedupe_match,
                similar_matches: parsed.similar_matches,
                message: format!("书库中已有名字类似的漫画《{top_title}》，请确认是否继续下载"),
            };
        }
    }

    let selected_volume_keys =
        select_discover_volume_keys(&parsed.sections, request.chapter_mode.as_deref());
    let sections_input: Vec<ImportMangaConSectionInput> = parsed
        .sections
        .iter()
        .map(|s| ImportMangaConSectionInput {
            name: s.name.clone(),
            volumes: s
                .volumes
                .iter()
                .map(|v| ImportMangaConVolumeInput {
                    key: v.key.clone(),
                    title: v.title.clone(),
                })
                .collect(),
        })
        .collect();

    let import_req = ImportMangaConUrlRequest {
        uri: parsed.uri.clone(),
        name: parsed.name.clone(),
        domain: parsed.domain.clone(),
        location: Some(parsed.location.clone()),
        authors: parsed.authors.clone(),
        finished: parsed.finished,
        cover_url: parsed.cover_url.clone().or(request.cover_url),
        canonical_url: Some(parsed.canonical_url.clone()),
        sections: sections_input,
        selected_volume_keys,
        add_to_favorites: true,
        prefer_native_webp: request.prefer_native_webp,
        library_database_path: library_db_path.map(|p| p.to_string_lossy().into_owned()),
        favorite_in_library: Some(request.favorite_in_library.unwrap_or(false)),
        collection_id: request.collection_id,
        tags: None,
        skip_backup: Some(skip_backup),
    };

    match import_parsed_manga_and_queue(mangacon_db_path, import_req) {
        Ok(imported) => {
            let mut launched = false;
            if auto_launch && (imported.queued > 0 || imported.skipped_existing > 0) {
                crate::mangacon::worker_state::reset_native_downloader_session_guards();
                let _ = spawn_native_task_downloader(mangacon_db_path.to_path_buf());
                launched = true;
            }
            let message = if imported.queued > 0 {
                format!(
                    "《{}》已入库并排入全部 {} 话/卷下载队列",
                    imported.name, imported.queued
                )
            } else {
                format!("《{}》已加入书库与追更清单", imported.name)
            };
            QuickImportDiscoverResult {
                status: "imported".to_string(),
                uri: imported.uri,
                name: imported.name,
                location: Some(imported.location),
                comic_id: imported.library_comic_id,
                queued: imported.queued,
                total_chapters: parsed.total_chapters,
                skipped_existing: imported.skipped_existing,
                launched,
                dedupe_match: None,
                similar_matches: Vec::new(),
                message,
            }
        }
        Err(err) => QuickImportDiscoverResult {
            status: "error".to_string(),
            uri: parsed.uri,
            name: parsed.name,
            location: None,
            comic_id: None,
            queued: 0,
            total_chapters: parsed.total_chapters,
            skipped_existing: 0,
            launched: false,
            dedupe_match: None,
            similar_matches: Vec::new(),
            message: format!("入库失败：{err}"),
        },
    }
}

pub fn batch_import_discover_mangas<F>(
    mangacon_db_path: &Path,
    library_db_path: Option<&Path>,
    request: BatchImportDiscoverRequest,
    mut on_progress: F,
) -> Result<BatchImportDiscoverResult>
where
    F: FnMut(&DiscoverBatchImportProgress),
{
    let total = request.items.len();
    if total == 0 {
        return Ok(BatchImportDiscoverResult {
            backup_path: None,
            total_requested: 0,
            imported_count: 0,
            duplicate_skipped_count: 0,
            failed_count: 0,
            total_chapters_queued: 0,
            launched: false,
            results: Vec::new(),
            affected_locations: Vec::new(),
        });
    }

    let backup_path: Option<String> = None;

    let mut imported_count = 0usize;
    let mut duplicate_skipped_count = 0usize;
    let mut failed_count = 0usize;
    let mut total_chapters_queued = 0usize;
    let mut results = Vec::with_capacity(total);
    let mut affected = BTreeSet::new();
    let mut fetched_any_remote = false;

    for (idx, item) in request.items.into_iter().enumerate() {
        let title_hint = item
            .name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| item.uri.clone());
        on_progress(&DiscoverBatchImportProgress {
            current: idx,
            total,
            current_title: title_hint,
            imported: imported_count,
            duplicate_skipped: duplicate_skipped_count,
            failed: failed_count,
        });

        if fetched_any_remote {
            std::thread::sleep(Duration::from_millis(700));
        }

        let single = quick_import_discover_manga(
            mangacon_db_path,
            library_db_path,
            QuickImportDiscoverRequest {
                uri: item.uri,
                name: item.name,
                canonical_url: item.canonical_url,
                cover_url: item.cover_url,
                collection_id: request.collection_id.clone(),
                favorite_in_library: request.favorite_in_library,
                chapter_mode: request.chapter_mode.clone(),
                prefer_native_webp: request.prefer_native_webp,
                force_duplicate: request.force_duplicate,
            },
            true,
            false,
        );

        match single.status.as_str() {
            "imported" => {
                imported_count += 1;
                total_chapters_queued += single.queued;
                fetched_any_remote = true;
                if let Some(ref loc) = single.location {
                    affected.insert(loc.clone());
                }
            }
            "duplicate_skipped" | "needs_confirmation" => {
                duplicate_skipped_count += 1;
                if single.total_chapters > 0 {
                    fetched_any_remote = true;
                }
            }
            _ => {
                failed_count += 1;
                fetched_any_remote = true;
            }
        }
        results.push(single);
    }

    let launched = if total_chapters_queued > 0 {
        crate::mangacon::worker_state::reset_native_downloader_session_guards();
        let _ = spawn_native_task_downloader(mangacon_db_path.to_path_buf());
        true
    } else {
        false
    };

    on_progress(&DiscoverBatchImportProgress {
        current: total,
        total,
        current_title: String::new(),
        imported: imported_count,
        duplicate_skipped: duplicate_skipped_count,
        failed: failed_count,
    });

    Ok(BatchImportDiscoverResult {
        backup_path,
        total_requested: total,
        imported_count,
        duplicate_skipped_count,
        failed_count,
        total_chapters_queued,
        launched,
        results,
        affected_locations: affected.into_iter().collect(),
    })
}

/// Returns `true` when `active_task_id` matches any unfinished task targeted by `(task_ids, uri)`.
pub fn cancellation_targets_task(
    database_path: impl AsRef<Path>,
    active_task_id: i64,
    task_ids: Option<&[i64]>,
    uri: Option<&str>,
) -> bool {
    if let Some(ids) = task_ids.filter(|v| !v.is_empty()) {
        return ids.contains(&active_task_id);
    }
    if let Some(target_uri) = uri.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(conn) = open_mangacon_readonly(database_path.as_ref()) {
            if table_exists(&conn, "mc3_tasks").unwrap_or(false) {
                let matched: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM mc3_tasks WHERE rowid = ?1 AND LOWER(mu) = LOWER(?2) AND finished_tick IS NULL",
                        params![active_task_id, target_uri],
                        |row| row.get(0),
                    )
                    .unwrap_or(0);
                return matched > 0;
            }
        }
    }
    false
}

/// Returns `true` when `MangaCon.dat` has any tracking entry (`mc3_mangas`) or queued task
/// (`mc3_tasks`) associated with the given `uri` or `location`.
pub fn has_mangacon_comic_tracking(
    database_path: &Path,
    uri: Option<&str>,
    location: Option<&str>,
) -> bool {
    if !database_path.is_file() {
        return false;
    }
    let clean_uri = uri
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.to_ascii_lowercase().starts_with("local:"));
    let clean_loc = location.map(str::trim).filter(|s| !s.is_empty());
    if clean_uri.is_none() && clean_loc.is_none() {
        return false;
    }
    let Ok(conn) = open_mangacon_readonly(database_path) else {
        return false;
    };
    if table_exists(&conn, "mc3_mangas").unwrap_or(false) {
        if let Some(u) = clean_uri {
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM mc3_mangas WHERE LOWER(uri) = LOWER(?1)",
                    params![u],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if count > 0 {
                return true;
            }
        }
        if let Some(l) = clean_loc {
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM mc3_mangas WHERE LOWER(location) = LOWER(?1)",
                    params![l],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if count > 0 {
                return true;
            }
        }
    }
    if table_exists(&conn, "mc3_tasks").unwrap_or(false) {
        if let Some(u) = clean_uri {
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM mc3_tasks WHERE LOWER(mu) = LOWER(?1) AND finished_tick IS NULL",
                    params![u],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if count > 0 {
                return true;
            }
        }
        if let Some(l) = clean_loc {
            let prefix_bs = format!("{l}\\%");
            let prefix_fs = format!("{l}/%");
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM mc3_tasks WHERE finished_tick IS NULL AND (LOWER(location) = LOWER(?1) OR LOWER(location) LIKE LOWER(?2) OR LOWER(location) LIKE LOWER(?3))",
                    params![l, prefix_bs, prefix_fs],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if count > 0 {
                return true;
            }
        }
    }
    false
}

fn is_task_still_unfinished(database_path: &Path, task_id: i64) -> bool {
    open_mangacon_readonly(database_path)
        .and_then(|conn| {
            if !table_exists(&conn, "mc3_tasks")? {
                return Ok(false);
            }
            let exists: i64 = conn.query_row(
                "SELECT COUNT(*) FROM mc3_tasks WHERE rowid = ?1 AND finished_tick IS NULL",
                params![task_id],
                |row| row.get(0),
            )?;
            Ok(exists > 0)
        })
        .unwrap_or(false)
}

fn cleanup_task_downloading_dirs(
    download_folder: &str,
    task_locations: &[String],
    manga_locations: &[String],
) {
    let trimmed_root = download_folder.trim();
    if trimmed_root.is_empty() {
        return;
    }
    let root = PathBuf::from(trimmed_root);
    if !root.is_dir() {
        return;
    }
    let canon_root = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let mut candidate_manga_dirs: HashSet<PathBuf> = HashSet::new();

    for raw_loc in task_locations {
        let loc = raw_loc.trim();
        if loc.is_empty() || loc.contains("..") {
            continue;
        }
        let target_dir = root.join(loc);
        let staging_dir = crate::mangacon::parser::chapter_staging_dir(&target_dir);
        if staging_dir.is_dir() {
            let canon_staging =
                fs::canonicalize(&staging_dir).unwrap_or_else(|_| staging_dir.clone());
            if crate::domain::path_is_under(&canon_staging, &canon_root)
                && !crate::domain::same_path(&canon_staging, &canon_root)
            {
                let _ = fs::remove_dir_all(&staging_dir);
            }
        }
        if let Some(parent) = target_dir.parent() {
            if !crate::domain::same_path(parent, &root)
                && crate::domain::path_is_under(parent, &root)
            {
                candidate_manga_dirs.insert(parent.to_path_buf());
            }
        }
    }

    for raw_manga in manga_locations {
        let manga_loc = raw_manga.trim();
        if manga_loc.is_empty() || manga_loc.contains("..") {
            continue;
        }
        let manga_dir = root.join(manga_loc);
        if !manga_dir.is_dir() {
            continue;
        }
        let canon_manga = fs::canonicalize(&manga_dir).unwrap_or_else(|_| manga_dir.clone());
        if !crate::domain::path_is_under(&canon_manga, &canon_root)
            || crate::domain::same_path(&canon_manga, &canon_root)
        {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&manga_dir) {
            for entry in entries.flatten() {
                let child = entry.path();
                let child_name = entry.file_name().to_string_lossy().to_string();
                if child.is_dir()
                    && child_name
                        .trim()
                        .to_ascii_lowercase()
                        .ends_with(crate::mangacon::parser::CHAPTER_DOWNLOADING_SUFFIX)
                {
                    let _ = fs::remove_dir_all(&child);
                }
            }
        }
        candidate_manga_dirs.insert(manga_dir);
    }

    for manga_dir in candidate_manga_dirs {
        if !manga_dir.is_dir() {
            continue;
        }
        let canon_manga = fs::canonicalize(&manga_dir).unwrap_or_else(|_| manga_dir.clone());
        if !crate::domain::path_is_under(&canon_manga, &canon_root)
            || crate::domain::same_path(&canon_manga, &canon_root)
        {
            continue;
        }
        let is_empty = fs::read_dir(&manga_dir)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if is_empty {
            let _ = fs::remove_dir(&manga_dir);
        }
    }
}

/// Cancels (deletes) unfinished tasks from `mc3_tasks` by explicit `task_ids` or by manga `uri`,
/// and cleans up any corresponding `<chapter>.downloading` staging directories.
pub fn cancel_mangacon_tasks(
    database_path: impl AsRef<Path>,
    task_ids: Option<Vec<i64>>,
    uri: Option<String>,
) -> Result<CancelMangaConTasksResult> {
    let db_path = database_path.as_ref();
    if !db_path.is_file() {
        return Ok(CancelMangaConTasksResult {
            cancelled: 0,
            affected_locations: Vec::new(),
        });
    }
    let pre_configured_folder = open_mangacon_readonly(db_path)
        .ok()
        .and_then(|ro| read_config_value_if_exists(&ro, DOWNLOAD_FOLDER_KEY).ok().flatten())
        .filter(|s| !s.trim().is_empty());

    let (cancelled, affected, cancelled_task_locations, effective_folder) =
        with_mangacon_write_tx(db_path, |transaction| {
            if !table_exists(transaction, "mc3_tasks")? {
                return Ok((0usize, BTreeSet::new(), Vec::new(), String::new()));
            }
            let mut cancelled = 0usize;
            let mut affected = BTreeSet::new();
            let mut cancelled_task_locations: Vec<String> = Vec::new();

            if let Some(ids) = task_ids.filter(|v| !v.is_empty()) {
                for id in ids {
                    if let Some(loc) = transaction
                        .query_row(
                            "SELECT location FROM mc3_tasks WHERE rowid = ?1 AND finished_tick IS NULL",
                            params![id],
                            |row| row.get::<_, String>(0),
                        )
                        .optional()?
                    {
                        let (manga_loc, _) = split_task_location(&loc);
                        if !manga_loc.is_empty() {
                            affected.insert(manga_loc);
                        }
                        cancelled_task_locations.push(loc);
                    }
                    cancelled += transaction.execute(
                        "DELETE FROM mc3_tasks WHERE rowid = ?1 AND finished_tick IS NULL",
                        params![id],
                    )?;
                }
            } else if let Some(target_uri) =
                uri.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                {
                    let mut stmt = transaction.prepare(
                        "SELECT DISTINCT location FROM mc3_tasks WHERE LOWER(mu) = LOWER(?1) AND finished_tick IS NULL",
                    )?;
                    let rows =
                        stmt.query_map(params![target_uri], |row| row.get::<_, String>(0))?;
                    for loc in rows.flatten() {
                        let (manga_loc, _) = split_task_location(&loc);
                        if !manga_loc.is_empty() {
                            affected.insert(manga_loc);
                        }
                        cancelled_task_locations.push(loc);
                    }
                }
                cancelled += transaction.execute(
                    "DELETE FROM mc3_tasks WHERE LOWER(mu) = LOWER(?1) AND finished_tick IS NULL",
                    params![target_uri],
                )?;
            }

            let effective_folder = resolve_effective_download_folder(Some(transaction));
            Ok((
                cancelled,
                affected,
                cancelled_task_locations,
                effective_folder,
            ))
        })?;

    if !cancelled_task_locations.is_empty() {
        cleanup_task_downloading_dirs(&effective_folder, &cancelled_task_locations, &[]);
        if let Some(cfg_folder) = pre_configured_folder {
            if !crate::domain::same_path(Path::new(&cfg_folder), Path::new(&effective_folder)) {
                cleanup_task_downloading_dirs(&cfg_folder, &cancelled_task_locations, &[]);
            }
        }
    }

    Ok(CancelMangaConTasksResult {
        cancelled,
        affected_locations: affected.into_iter().collect(),
    })
}

/// Moves all unfinished tasks belonging to `uri` to the very front of the download queue
/// by re-indexing their `order_index` strictly below the current minimum unfinished `order_index`.
pub fn prioritize_mangacon_manga(database_path: impl AsRef<Path>, uri: &str) -> Result<usize> {
    let db_path = database_path.as_ref();
    let target_uri = uri.trim();
    if target_uri.is_empty() || !db_path.is_file() {
        return Ok(0);
    }
    with_mangacon_write_tx(db_path, |transaction| {
        if !table_exists(transaction, "mc3_tasks")? {
            return Ok(0);
        }
        let min_order: i64 = transaction
            .query_row(
                "SELECT COALESCE(MIN(COALESCE(order_index, rowid)), 0) FROM mc3_tasks WHERE finished_tick IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);

        let target_ids: Vec<i64> = {
            let mut stmt = transaction.prepare(
                "SELECT rowid FROM mc3_tasks WHERE mu = ?1 AND finished_tick IS NULL ORDER BY COALESCE(order_index, rowid) ASC, rowid ASC",
            )?;
            let rows = stmt
                .query_map(params![target_uri], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };

        if target_ids.is_empty() {
            return Ok(0);
        }

        let start_order = min_order - (target_ids.len() as i64);
        for (offset, task_id) in target_ids.iter().enumerate() {
            transaction.execute(
                "UPDATE mc3_tasks SET order_index = ?1 WHERE rowid = ?2",
                params![start_order + (offset as i64), task_id],
            )?;
        }

        Ok(target_ids.len())
    })
}

#[derive(Debug, Default)]
pub(crate) struct RemovedTrackingInfo {
    pub removed_entries: usize,
    pub cancelled_tasks: usize,
    pub removed_task_locations: Vec<String>,
    pub manga_locations: Vec<String>,
    pub matched_mids: Vec<i64>,
}

/// Removes a comic's tracking records (`mc3_mangas`, `mc3_volumes`, `mc3_badges`, `mc3_tags`)
/// and download tasks (`mc3_tasks`) inside the caller's existing SQLite transaction.
pub(crate) fn remove_mangacon_comic_tracking_on_tx(
    tx: &Connection,
    uri: Option<&str>,
    location: Option<&str>,
) -> Result<RemovedTrackingInfo> {
    let clean_uri = uri
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.to_ascii_lowercase().starts_with("local:"));
    let clean_loc = location.map(str::trim).filter(|s| !s.is_empty());
    if clean_uri.is_none() && clean_loc.is_none() {
        return Ok(RemovedTrackingInfo::default());
    }

    let mut matched_mids: Vec<(i64, String, String)> = Vec::new();
    if table_exists(tx, "mc3_mangas")? {
        let mut stmt = tx.prepare("SELECT rowid, uri, location FROM mc3_mangas")?;
        let rows: Vec<(i64, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (mid, row_uri, row_loc) in rows {
            let uri_hit = clean_uri.is_some_and(|u| row_uri.trim().eq_ignore_ascii_case(u));
            let loc_hit = clean_loc.is_some_and(|l| row_loc.trim().eq_ignore_ascii_case(l));
            if uri_hit || loc_hit {
                matched_mids.push((mid, row_uri, row_loc));
            }
        }
    }

    let mut uris_to_clear: HashSet<String> = HashSet::new();
    let mut locs_to_clear: HashSet<String> = HashSet::new();
    if let Some(u) = clean_uri {
        uris_to_clear.insert(u.to_string());
    }
    if let Some(l) = clean_loc {
        locs_to_clear.insert(l.to_string());
    }
    for (_, row_uri, row_loc) in &matched_mids {
        if !row_uri.trim().is_empty() {
            uris_to_clear.insert(row_uri.trim().to_string());
        }
        if !row_loc.trim().is_empty() {
            locs_to_clear.insert(row_loc.trim().to_string());
        }
    }

    let mut cancelled_tasks = 0usize;
    let mut removed_task_locations: Vec<String> = Vec::new();
    if table_exists(tx, "mc3_tasks")? {
        for target_uri in &uris_to_clear {
            {
                let mut stmt = tx.prepare(
                    "SELECT DISTINCT location FROM mc3_tasks WHERE LOWER(mu) = LOWER(?1)",
                )?;
                let rows = stmt.query_map(params![target_uri], |row| row.get::<_, String>(0))?;
                for loc in rows.flatten() {
                    removed_task_locations.push(loc);
                }
            }
            cancelled_tasks += tx.execute(
                "DELETE FROM mc3_tasks WHERE LOWER(mu) = LOWER(?1)",
                params![target_uri],
            )?;
        }
        for target_loc in &locs_to_clear {
            let prefix_bs = format!("{target_loc}\\%");
            let prefix_fs = format!("{target_loc}/%");
            {
                let mut stmt = tx.prepare(
                    "SELECT DISTINCT location FROM mc3_tasks WHERE LOWER(location) = LOWER(?1) OR LOWER(location) LIKE LOWER(?2) OR LOWER(location) LIKE LOWER(?3)",
                )?;
                let rows = stmt.query_map(params![target_loc, prefix_bs, prefix_fs], |row| {
                    row.get::<_, String>(0)
                })?;
                for loc in rows.flatten() {
                    removed_task_locations.push(loc);
                }
            }
            cancelled_tasks += tx.execute(
                "DELETE FROM mc3_tasks WHERE LOWER(location) = LOWER(?1) OR LOWER(location) LIKE LOWER(?2) OR LOWER(location) LIKE LOWER(?3)",
                params![target_loc, prefix_bs, prefix_fs],
            )?;
        }
    }

    let mut removed_entries = 0usize;
    let has_vols = table_exists(tx, "mc3_volumes")?;
    let has_badges = table_exists(tx, "mc3_badges")?;
    let has_tags = table_exists(tx, "mc3_tags")?;
    for (mid, _, _) in &matched_mids {
        if has_vols {
            tx.execute("DELETE FROM mc3_volumes WHERE mid = ?1", params![mid])?;
        }
        if has_badges {
            tx.execute("DELETE FROM mc3_badges WHERE id = ?1", params![mid])?;
        }
        if has_tags {
            tx.execute("DELETE FROM mc3_tags WHERE mid = ?1", params![mid])?;
        }
        removed_entries += tx.execute("DELETE FROM mc3_mangas WHERE rowid = ?1", params![mid])?;
    }

    Ok(RemovedTrackingInfo {
        removed_entries,
        cancelled_tasks,
        removed_task_locations,
        manga_locations: locs_to_clear.into_iter().collect(),
        matched_mids: matched_mids.into_iter().map(|(mid, _, _)| mid).collect(),
    })
}

pub(crate) fn cleanup_removed_tracking_artifacts(
    database_path: &Path,
    effective_folder: &str,
    pre_configured_folder: Option<&str>,
    info: &RemovedTrackingInfo,
) {
    cleanup_task_downloading_dirs(
        effective_folder,
        &info.removed_task_locations,
        &info.manga_locations,
    );
    if let Some(cfg_folder) = pre_configured_folder {
        if !crate::domain::same_path(Path::new(cfg_folder), Path::new(effective_folder)) {
            cleanup_task_downloading_dirs(
                cfg_folder,
                &info.removed_task_locations,
                &info.manga_locations,
            );
        }
    }

    if let Some(parent_dir) = database_path.parent() {
        let covers_dir = parent_dir.join("Covers");
        for mid in &info.matched_mids {
            let cover_file = covers_dir.join(mid.to_string());
            if cover_file.is_file() {
                let _ = fs::remove_file(cover_file);
            }
        }
    }
}

/// Removes a deleted comic's tracking records (`mc3_mangas`, `mc3_volumes`, `mc3_badges`, `mc3_tags`)
/// and cancels any queued/pending download tasks (`mc3_tasks`) from the tracking database so a deleted
/// comic stops downloading immediately and is never auto-redownloaded later.
pub fn remove_mangacon_comic_tracking(
    database_path: &Path,
    uri: Option<&str>,
    location: Option<&str>,
) -> Result<(usize, usize)> {
    if !database_path.is_file() {
        return Ok((0, 0));
    }
    let clean_uri = uri
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.to_ascii_lowercase().starts_with("local:"));
    let clean_loc = location.map(str::trim).filter(|s| !s.is_empty());
    if clean_uri.is_none() && clean_loc.is_none() {
        return Ok((0, 0));
    }

    let pre_configured_folder = open_mangacon_readonly(database_path)
        .ok()
        .and_then(|ro| read_config_value_if_exists(&ro, DOWNLOAD_FOLDER_KEY).ok().flatten())
        .filter(|s| !s.trim().is_empty());

    let (info, effective_folder) = with_mangacon_write_tx(database_path, |transaction| {
        let info = remove_mangacon_comic_tracking_on_tx(transaction, clean_uri, clean_loc)?;
        let effective_folder = resolve_effective_download_folder(Some(transaction));
        Ok((info, effective_folder))
    })?;

    cleanup_removed_tracking_artifacts(
        database_path,
        &effective_folder,
        pre_configured_folder.as_deref(),
        &info,
    );

    Ok((info.removed_entries, info.cancelled_tasks))
}

#[derive(Debug, Clone)]
struct PendingNativeTaskRow {
    task_id: i64,
    uri: String,
    domain: Option<String>,
    volume_key: String,
    location: String,
    extra: Option<String>,
}

pub const MAX_CONCURRENT_SOURCE_BUCKETS: usize = 3;
const SAME_SOURCE_POLITE_DELAY_MS: u64 = 1_500;

struct BucketDownloadCoordinator {
    in_flight_sources: HashSet<String>,
    in_flight_task_ids: HashSet<i64>,
    skipped_sources: HashSet<String>,
    consecutive_failures_by_source: HashMap<String, usize>,
    auto_retried_counts: HashMap<i64, usize>,
    last_finished_by_source: HashMap<String, std::time::Instant>,
    active_workers: usize,
}

/// Spawns an in-process background worker pool that downloads unfinished tasks in `mc3_tasks`
/// using **per-source (scheme) isolated concurrent buckets** (up to 3 distinct sites in parallel,
/// with gentle serial rate-limiting within each individual site so a slow site never blocks fast ones).
pub fn spawn_native_task_downloader(database_path: PathBuf) -> u32 {
    use crate::mangacon::{
        parser::{
            download_chapter_images_to_folder_with_pack_and_db,
            read_package_domains_from_mangacon_db, resolve_chapter_images,
        },
        sources::is_retired_source_key,
        worker_state::{
            add_tripped_download_source, clear_native_task_progress, get_tripped_download_sources,
            is_native_downloader_stopped_for_epoch, is_native_update_checker_running,
            register_active_native_task, release_native_downloader_for_epoch,
            remove_tripped_download_source, request_stop_native_update_checker,
            set_last_native_download_error, set_native_task_progress, take_pending_update_check,
            try_acquire_native_downloader_for_db, unregister_active_native_task,
        },
    };
    use std::sync::{Arc, Condvar, Mutex};

    let pid = std::process::id();
    let Some(worker_epoch) = try_acquire_native_downloader_for_db(&database_path) else {
        return pid;
    };
    let initial_skipped = get_tripped_download_sources();
    if initial_skipped.is_empty() {
        set_last_native_download_error(None);
    }

    std::thread::spawn(move || {
        // Stop any background update check so update checking and downloading never compete for IP rate limits
        request_stop_native_update_checker();
        for _ in 0..20 {
            if !is_native_update_checker_running()
                || is_native_downloader_stopped_for_epoch(worker_epoch)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let package_domains = Arc::new(
            read_package_domains_from_mangacon_db(&database_path).unwrap_or_default(),
        );
        let shared = Arc::new((
            Mutex::new(BucketDownloadCoordinator {
                in_flight_sources: HashSet::new(),
                in_flight_task_ids: HashSet::new(),
                skipped_sources: get_tripped_download_sources(),
                consecutive_failures_by_source: HashMap::new(),
                auto_retried_counts: HashMap::new(),
                last_finished_by_source: HashMap::new(),
                active_workers: 0,
            }),
            Condvar::new(),
        ));

        let mut worker_handles: Vec<std::thread::JoinHandle<()>> = Vec::new();

        loop {
            if is_native_downloader_stopped_for_epoch(worker_epoch) {
                break;
            }

            let mut spawned_any = false;
            loop {
                if is_native_downloader_stopped_for_epoch(worker_epoch) {
                    break;
                }
                let (excluded_sources, excluded_task_ids, slots_full) = {
                    let Ok(guard) = shared.0.lock() else {
                        break;
                    };
                    if guard.active_workers >= MAX_CONCURRENT_SOURCE_BUCKETS {
                        (HashSet::new(), HashSet::new(), true)
                    } else {
                        let mut ex_src = guard.skipped_sources.clone();
                        ex_src.extend(guard.in_flight_sources.iter().cloned());
                        (ex_src, guard.in_flight_task_ids.clone(), false)
                    }
                };
                if slots_full {
                    break;
                }

                let next_info = read_next_pending_native_task_excluding(
                    &database_path,
                    &excluded_sources,
                    &excluded_task_ids,
                );
                let Ok(Some((task, download_folder, webp_to_png, pack_cbz_info))) = next_info
                else {
                    break;
                };

                let source_key = extract_uri_source_key(&task.uri).to_string();
                if is_retired_source_key(&source_key) {
                    // Gracefully skip retired legacy source tasks without tripping active sources
                    let _ = complete_native_task(&database_path, &task, 1);
                    continue;
                }
                let task_id = task.task_id;
                let polite_wait = {
                    let Ok(mut guard) = shared.0.lock() else {
                        break;
                    };
                    if guard.active_workers >= MAX_CONCURRENT_SOURCE_BUCKETS
                        || guard.in_flight_sources.contains(&source_key)
                        || guard.in_flight_task_ids.contains(&task_id)
                    {
                        break;
                    }
                    guard.in_flight_sources.insert(source_key.clone());
                    guard.in_flight_task_ids.insert(task_id);
                    guard.active_workers += 1;
                    guard.last_finished_by_source.get(&source_key).and_then(|t| {
                        let min_gap = Duration::from_millis(SAME_SOURCE_POLITE_DELAY_MS);
                        min_gap.checked_sub(t.elapsed())
                    })
                };

                spawned_any = true;
                register_active_native_task(task_id);

                let db_path_worker = database_path.clone();
                let pkg_domains_worker = Arc::clone(&package_domains);
                let shared_worker = Arc::clone(&shared);
                let source_key_worker = source_key.clone();

                let handle = std::thread::spawn(move || {
                    // Per-source gentle rate limiting: only delay consecutive chapters of the SAME site
                    if let Some(wait_dur) = polite_wait {
                        let deadline = std::time::Instant::now() + wait_dur;
                        while !is_native_downloader_stopped_for_epoch(worker_epoch)
                            && std::time::Instant::now() < deadline
                        {
                            std::thread::sleep(Duration::from_millis(80));
                        }
                    }

                    if !is_native_downloader_stopped_for_epoch(worker_epoch) {
                        let target_dir = PathBuf::from(&download_folder).join(&task.location);
                        let staging_dir = crate::mangacon::parser::chapter_staging_dir(&target_dir);
                        let initial_disk_pages =
                            count_images_in_dir(&staging_dir).max(count_images_in_dir(&target_dir));
                        set_native_task_progress(task_id, initial_disk_pages, 0);

                        match resolve_chapter_images(
                            &task.uri,
                            task.domain.as_deref(),
                            &task.volume_key,
                            &pkg_domains_worker,
                        ) {
                            Ok(batch) => {
                                if !is_native_downloader_stopped_for_epoch(worker_epoch)
                                    && is_task_still_unfinished(&db_path_worker, task_id)
                                {
                                    if let Ok(mut guard) = shared_worker.0.lock() {
                                        guard
                                            .consecutive_failures_by_source
                                            .insert(source_key_worker.clone(), 0);
                                        guard.skipped_sources.remove(&source_key_worker);
                                    }
                                    remove_tripped_download_source(&source_key_worker);
                                    set_native_task_progress(
                                        task_id,
                                        initial_disk_pages,
                                        batch.images.len(),
                                    );
                                    let stop_check =
                                        || is_native_downloader_stopped_for_epoch(worker_epoch);
                                    let download_res =
                                        download_chapter_images_to_folder_with_pack_and_db(
                                            &batch,
                                            &target_dir,
                                            webp_to_png,
                                            pack_cbz_info.as_ref(),
                                            Some(&db_path_worker),
                                            &stop_check,
                                            &|done, total| {
                                                set_native_task_progress(task_id, done, total);
                                            },
                                        );
                                    if !is_native_downloader_stopped_for_epoch(worker_epoch)
                                        && is_task_still_unfinished(&db_path_worker, task_id)
                                    {
                                        let error_count: i64 = match download_res {
                                            Ok(0) => 0,
                                            Ok(failed_pages) => {
                                                set_last_native_download_error(Some(format!(
                                                    "{}：有 {} 页图片下载失败（可点击“重试失败章节”断点续传补齐）",
                                                    task.location, failed_pages
                                                )));
                                                failed_pages as i64
                                            }
                                            Err(err) => {
                                                set_last_native_download_error(Some(format!(
                                                    "{}：{:#}",
                                                    task.location, err
                                                )));
                                                1
                                            }
                                        };
                                        let _ =
                                            complete_native_task(&db_path_worker, &task, error_count);
                                        if error_count == 0 {
                                            let mut retried_snapshot = shared_worker
                                                .0
                                                .lock()
                                                .map(|g| g.auto_retried_counts.clone())
                                                .unwrap_or_default();
                                            if let Ok(requeued) =
                                                requeue_failed_tasks_after_other_success(
                                                    &db_path_worker,
                                                    Some(&source_key_worker),
                                                    &mut retried_snapshot,
                                                    MAX_AUTO_RETRIES_PER_TASK,
                                                )
                                            {
                                                let no_skipped = if let Ok(mut guard) =
                                                    shared_worker.0.lock()
                                                {
                                                    for (k, v) in retried_snapshot {
                                                        guard.auto_retried_counts.insert(k, v);
                                                    }
                                                    guard.skipped_sources.is_empty()
                                                } else {
                                                    false
                                                };
                                                if no_skipped
                                                    && requeued == 0
                                                    && count_failed_tasks_on_path(&db_path_worker)
                                                        == 0
                                                {
                                                    set_last_native_download_error(None);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                if !is_native_downloader_stopped_for_epoch(worker_epoch)
                                    && is_task_still_unfinished(&db_path_worker, task_id)
                                {
                                    let fail_count = if let Ok(mut guard) = shared_worker.0.lock() {
                                        let entry = guard
                                            .consecutive_failures_by_source
                                            .entry(source_key_worker.clone())
                                            .or_insert(0);
                                        *entry += 1;
                                        *entry
                                    } else {
                                        1
                                    };
                                    let _ = complete_native_task(&db_path_worker, &task, 1);

                                    if fail_count >= 2 && !source_key_worker.is_empty() {
                                        let skipped_snapshot =
                                            if let Ok(mut guard) = shared_worker.0.lock() {
                                                guard
                                                    .skipped_sources
                                                    .insert(source_key_worker.clone());
                                                guard.skipped_sources.clone()
                                            } else {
                                                HashSet::new()
                                            };
                                        add_tripped_download_source(&source_key_worker);
                                        let (runnable_other, deferred_same) =
                                            count_unfinished_tasks_by_exclusion(
                                                &db_path_worker,
                                                &skipped_snapshot,
                                            );
                                        let src_label = source_label_for_uri(&task.uri);
                                        if runnable_other > 0 {
                                            set_last_native_download_error(Some(format!(
                                                "{src_label}连续 {fail_count} 话连接失败，已自动暂缓其余 {deferred_same} 话{src_label}任务并继续下载其他可用图源（余 {runnable_other} 话）：{:#}",
                                                err
                                            )));
                                        } else {
                                            set_last_native_download_error(Some(format!(
                                                "{src_label}连续 {fail_count} 话连接失败，已自动暂缓队列中其余 {deferred_same} 话任务（无需逐一报错）：{:#}",
                                                err
                                            )));
                                        }
                                    } else {
                                        set_last_native_download_error(Some(format!(
                                            "{}：{:#}",
                                            task.location, err
                                        )));
                                    }
                                }
                            }
                        }
                    }

                    unregister_active_native_task(task_id);
                    if let Ok(mut guard) = shared_worker.0.lock() {
                        guard.in_flight_sources.remove(&source_key_worker);
                        guard.in_flight_task_ids.remove(&task_id);
                        guard
                            .last_finished_by_source
                            .insert(source_key_worker, std::time::Instant::now());
                        guard.active_workers = guard.active_workers.saturating_sub(1);
                        if guard.active_workers == 0 {
                            clear_native_task_progress();
                        }
                    }
                    shared_worker.1.notify_all();
                });

                worker_handles.push(handle);
            }

            // Reap completed handles to keep vector compact
            let mut still_running = Vec::with_capacity(worker_handles.len());
            for h in worker_handles {
                if h.is_finished() {
                    let _ = h.join();
                } else {
                    still_running.push(h);
                }
            }
            worker_handles = still_running;

            // Wait until either a worker finishes (freeing a bucket/slot) or all work is done
            let should_exit = {
                let Ok(guard) = shared.0.lock() else {
                    break;
                };
                if guard.active_workers == 0 && !spawned_any {
                    true
                } else {
                    let _ = shared.1.wait_timeout(guard, Duration::from_millis(200));
                    false
                }
            };
            if should_exit {
                break;
            }
        }

        // Always join all active bucket threads before marking native downloader stopped
        for handle in worker_handles {
            let _ = handle.join();
        }

        let stopped = is_native_downloader_stopped_for_epoch(worker_epoch);
        release_native_downloader_for_epoch(worker_epoch);
        if !stopped && take_pending_update_check() {
            spawn_native_update_checker(database_path);
        }
    });

    pid
}

fn count_images_in_dir(dir: &Path) -> usize {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| is_gap_image_file(&e.path()))
                .count()
        })
        .unwrap_or(0)
}

const MAX_AUTO_RETRIES_PER_TASK: usize = 3;

pub fn requeue_failed_tasks_after_other_success(
    database_path: &Path,
    source_key: Option<&str>,
    auto_retried_counts: &mut HashMap<i64, usize>,
    max_retries_per_task: usize,
) -> Result<usize> {
    with_mangacon_write_tx(database_path, |tx| {
        if !table_exists(tx, "mc3_tasks")? {
            return Ok(0);
        }
        let failed_rows = {
            let mut stmt = tx.prepare(
                r#"
                SELECT rowid, mu
                FROM mc3_tasks
                WHERE finished_tick IS NOT NULL AND COALESCE(errors, 0) > 0
                ORDER BY rowid ASC
                "#,
            )?;
            let rows = stmt
                .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };

        let eligible_ids: Vec<i64> = failed_rows
            .into_iter()
            .filter(|(_, uri)| {
                source_key.is_none_or(|sk| extract_uri_source_key(uri) == sk.trim())
            })
            .map(|(task_id, _)| task_id)
            .filter(|task_id| {
                let count = auto_retried_counts.get(task_id).copied().unwrap_or(0);
                count < max_retries_per_task
            })
            .collect();

        if eligible_ids.is_empty() {
            return Ok(0);
        }

        let start_order = next_task_order_index(tx)?;
        for (offset, task_id) in eligible_ids.iter().copied().enumerate() {
            tx.execute(
                "UPDATE mc3_tasks SET errors = NULL, finished_tick = NULL, order_index = ?1 WHERE rowid = ?2",
                params![start_order + offset as i64, task_id],
            )?;
            *auto_retried_counts.entry(task_id).or_insert(0) += 1;
        }
        enable_continue_last_session_tasks(tx)?;
        Ok(eligible_ids.len())
    })
}

fn count_failed_tasks_on_path(database_path: &Path) -> usize {
    open_mangacon_readonly(database_path)
        .and_then(|conn| {
            if !table_exists(&conn, "mc3_tasks")? {
                return Ok(0);
            }
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM mc3_tasks WHERE finished_tick IS NOT NULL AND COALESCE(errors, 0) > 0",
                [],
                |row| row.get(0),
            )?;
            Ok(count.max(0) as usize)
        })
        .unwrap_or(0)
}

/// Returns `(runnable_unfinished_count, excluded_unfinished_count)`.
pub fn count_unfinished_tasks_by_exclusion(
    database_path: &Path,
    excluded_sources: &HashSet<String>,
) -> (usize, usize) {
    open_mangacon_readonly(database_path)
        .and_then(|conn| {
            if !table_exists(&conn, "mc3_tasks")? {
                return Ok((0, 0));
            }
            let mut stmt =
                conn.prepare("SELECT mu FROM mc3_tasks WHERE finished_tick IS NULL")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut runnable = 0usize;
            let mut excluded = 0usize;
            for uri in rows.flatten() {
                if excluded_sources.contains(extract_uri_source_key(&uri)) {
                    excluded += 1;
                } else {
                    runnable += 1;
                }
            }
            Ok((runnable, excluded))
        })
        .unwrap_or((0, 0))
}

pub fn has_runnable_unfinished_tasks(
    database_path: &Path,
    excluded_sources: &HashSet<String>,
) -> bool {
    count_unfinished_tasks_by_exclusion(database_path, excluded_sources).0 > 0
}

/// Returns `(active_uris_lower, active_manga_locations_lower)` for any currently unfinished tasks
/// (`finished_tick IS NULL`) in `mc3_tasks`, so batch packing skips actively downloading comics.
pub fn active_downloading_targets(database_path: &Path) -> (HashSet<String>, HashSet<String>) {
    let mut uris = HashSet::new();
    let mut locations = HashSet::new();
    if !database_path.is_file() {
        return (uris, locations);
    }
    let Ok(conn) = open_mangacon_readonly(database_path) else {
        return (uris, locations);
    };
    if !table_exists(&conn, "mc3_tasks").unwrap_or(false) {
        return (uris, locations);
    }
    if let Ok(mut stmt) =
        conn.prepare("SELECT mu, location FROM mc3_tasks WHERE finished_tick IS NULL")
    {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            for row in rows.flatten() {
                let (mu, loc) = row;
                let mu_trim = mu.trim();
                if !mu_trim.is_empty() {
                    uris.insert(mu_trim.to_ascii_lowercase());
                }
                let (manga_loc, _) = split_task_location(&loc);
                let ml_trim = manga_loc.trim();
                if !ml_trim.is_empty() {
                    locations.insert(ml_trim.to_ascii_lowercase());
                }
            }
        }
    }
    (uris, locations)
}

fn build_task_comic_info(
    conn: &Connection,
    task: &PendingNativeTaskRow,
) -> crate::comic_info::ComicInfoMetadata {
    let (manga_loc, chapter_loc) = split_task_location(&task.location);
    let mut series = (!manga_loc.is_empty()).then(|| manga_loc.clone());
    let mut chapter_title = (!chapter_loc.is_empty()).then(|| chapter_loc.clone());
    let mut tags: Vec<String> = Vec::new();

    if table_exists(conn, "mc3_mangas").unwrap_or(false) {
        if let Ok(Some((mid, manga_name))) = conn
            .query_row(
                "SELECT rowid, name FROM mc3_mangas WHERE uri = ?1 LIMIT 1",
                params![task.uri],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
        {
            if !manga_name.trim().is_empty() {
                series = Some(manga_name.trim().to_string());
            }
            if table_exists(conn, "mc3_volumes").unwrap_or(false) {
                if let Ok(Some(vol_title)) = conn
                    .query_row(
                        "SELECT title FROM mc3_volumes WHERE mid = ?1 AND key = ?2 LIMIT 1",
                        params![mid, task.volume_key],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                {
                    if !vol_title.trim().is_empty() {
                        chapter_title = Some(vol_title.trim().to_string());
                    }
                }
            }
            if table_exists(conn, "mc3_tags").unwrap_or(false)
                && table_exists(conn, "mc3_tag_names").unwrap_or(false)
            {
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT n.name FROM mc3_tags t JOIN mc3_tag_names n ON n.rowid = t.tid WHERE t.mid = ?1 ORDER BY n.name",
                ) {
                    if let Ok(rows) = stmt.query_map(params![mid], |row| row.get::<_, String>(0)) {
                        for tag in rows.flatten() {
                            let t = tag.trim();
                            if !t.is_empty() {
                                tags.push(t.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    let number = chapter_title
        .as_deref()
        .and_then(crate::bookshelf::chapter_ordinal);
    let web = (!task.uri.trim().is_empty()).then(|| task.uri.trim().to_string());

    crate::comic_info::ComicInfoMetadata {
        series,
        title: chapter_title,
        number,
        writer: None,
        tags,
        web,
        page_count: None,
        manga_rtl: None,
        status: None,
    }
}

type PendingTaskWithSettings = (
    PendingNativeTaskRow,
    String,
    bool,
    Option<crate::comic_info::ComicInfoMetadata>,
);

#[cfg(test)]
fn read_next_pending_native_task(
    database_path: &Path,
    excluded_sources: &HashSet<String>,
) -> Result<Option<PendingTaskWithSettings>> {
    read_next_pending_native_task_excluding(database_path, excluded_sources, &HashSet::new())
}

fn read_next_pending_native_task_excluding(
    database_path: &Path,
    excluded_sources: &HashSet<String>,
    excluded_task_ids: &HashSet<i64>,
) -> Result<Option<PendingTaskWithSettings>> {
    let conn = open_mangacon_readonly(database_path)?;
    if !table_exists(&conn, "mc3_tasks")? {
        return Ok(None);
    }

    let download_folder = resolve_effective_download_folder(Some(&conn));
    let webp_to_png = read_config_value_if_exists(&conn, WEBP_TO_PNG_KEY)?
        .as_deref()
        .map(|val| !matches!(val.trim(), "0" | "false" | "False" | "FALSE"))
        .unwrap_or(false);
    let auto_pack_cbz = read_config_value_if_exists(&conn, AUTO_PACK_CBZ_KEY)?
        .as_deref()
        .is_some_and(|val| matches!(val.trim(), "1" | "true" | "True" | "TRUE"));

    let mut stmt = conn.prepare(
        r#"
        SELECT rowid, mu, domain, vk, location, extra
        FROM mc3_tasks
        WHERE finished_tick IS NULL
        ORDER BY COALESCE(order_index, 999999999) ASC, rowid ASC
        "#,
    )?;
    let mut rows = stmt.query([])?;
    let mut found = None;
    while let Some(row) = rows.next()? {
        let task_id: i64 = row.get(0)?;
        if excluded_task_ids.contains(&task_id) {
            continue;
        }
        let uri: String = row.get(1)?;
        if excluded_sources.contains(extract_uri_source_key(&uri)) {
            continue;
        }
        found = Some(PendingNativeTaskRow {
            task_id,
            uri,
            domain: row.get(2)?,
            volume_key: row.get(3)?,
            location: row.get(4)?,
            extra: row.get(5)?,
        });
        break;
    }

    Ok(found.map(|t| {
        let pack_info = auto_pack_cbz.then(|| build_task_comic_info(&conn, &t));
        (t, download_folder, webp_to_png, pack_info)
    }))
}

fn complete_native_task(
    database_path: &Path,
    task: &PendingNativeTaskRow,
    error_count: i64,
) -> Result<()> {
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        if let Ok(()) = complete_native_task_once(database_path, task, error_count) {
            return Ok(());
        }
    }
    complete_native_task_once(database_path, task, error_count)
}

fn complete_native_task_once(
    database_path: &Path,
    task: &PendingNativeTaskRow,
    error_count: i64,
) -> Result<()> {
    let now_tick = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    with_mangacon_write_tx(database_path, |tx| {
        tx.execute(
            "UPDATE mc3_tasks SET errors = ?1, order_index = NULL, finished_tick = ?2 WHERE rowid = ?3",
            params![error_count, now_tick, task.task_id],
        )?;

        if error_count == 0 {
            if let Some(extra_str) = task.extra.as_deref() {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(extra_str) {
                    let vid = val.get("vid").and_then(|v| v.as_i64()).unwrap_or(0);
                    let mid = val.get("mid").and_then(|v| v.as_i64()).unwrap_or(0);
                    if vid > 0 {
                        let _ = clear_volume_update_marker(tx, vid);
                    }
                    if mid > 0 {
                        let _ = sync_badge_value(tx, mid);
                    }
                }
            }
        }

        Ok(())
    })?;
    crate::mangacon::worker_state::emit_downloader_event("task-completed", false);
    Ok(())
}

#[derive(Debug, Clone)]
struct RemoteCheckCandidate {
    manga_id: i64,
    uri: String,
    name: String,
    domain: Option<String>,
    location: String,
    existing_titles: Vec<String>,
}

pub const MAX_CONCURRENT_UPDATE_SOURCE_BUCKETS: usize = 4;
const SAME_SOURCE_UPDATE_CHECK_DELAY_MS: u64 = 1_200;

/// Groups remote update check candidates into per-source buckets while silently skipping
/// retired outer sources (`nt`, `park`, `bato`, `1234`) so legacy DB entries never error
/// or block active Chinese sources (`cp`, `mhg`, `dm5`, `bz`).
fn partition_update_check_buckets(
    candidates: Vec<RemoteCheckCandidate>,
) -> Vec<(String, Vec<RemoteCheckCandidate>)> {
    let mut order: Vec<String> = Vec::new();
    let mut by_source: HashMap<String, Vec<RemoteCheckCandidate>> = HashMap::new();
    for candidate in candidates {
        let src = extract_uri_source_key(&candidate.uri).to_ascii_lowercase();
        if src.is_empty() || crate::mangacon::sources::is_retired_source_key(&src) {
            continue;
        }
        if !by_source.contains_key(&src) {
            order.push(src.clone());
        }
        by_source.entry(src).or_default().push(candidate);
    }
    order
        .into_iter()
        .filter_map(|src| by_source.remove(&src).map(|items| (src, items)))
        .collect()
}

/// Spawns an in-process background worker that checks serializing mangas (`status = 2`) in
/// `mc3_mangas` using a Two-Stage Per-Source Bucketed Concurrent Update Engine:
/// 1. Stage 1 fetches site-wide recent update feeds (`manhuagui.com/update/d30.html` and
///    `copy20.com/comics?ordering=-datetime_updated`) concurrently to pre-filter unchanged comics.
/// 2. Stage 2 partitions remaining candidates by source (`cp`, `mhg`, `dm5`, `bz`) and runs up to
///    4 distinct sources in parallel (with polite per-site pacing & independent circuit breakers),
///    while silently skipping any retired legacy source entries.
pub fn spawn_native_update_checker(database_path: PathBuf) -> u32 {
    use crate::mangacon::{
        parser::{
            fetch_copymanga_recent_updates_feed, fetch_remote_manga_by_uri,
            manhuagui_feed_tt_matches_existing, read_package_domains_from_mangacon_db,
            try_fetch_manhuagui_recent_updates_feed,
        },
        sources::is_retired_source_key,
        worker_state::{
            add_tripped_download_source, get_tripped_download_sources,
            is_native_downloader_running, is_native_update_checker_stopped_for_epoch,
            release_native_update_checker_for_epoch, remove_tripped_download_source,
            request_pending_update_check, set_last_native_download_error,
            set_native_update_check_progress, try_acquire_native_update_checker_for_db,
        },
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let pid = std::process::id();
    // Also gate deferred retries and checks queued by the downloader.
    if validate_update_target(&database_path).is_err() {
        return pid;
    }
    if is_native_downloader_running() {
        request_pending_update_check(true);
        return pid;
    }
    let Some(worker_epoch) = try_acquire_native_update_checker_for_db(&database_path) else {
        return pid;
    };
    set_native_update_check_progress(
        0,
        1,
        "正在拉取全站最近更新目录索引…".to_string(),
        0,
    );

    std::thread::spawn(move || {
        let package_domains =
            read_package_domains_from_mangacon_db(&database_path).unwrap_or_default();
        let Ok((raw_candidates, download_folder)) = read_remote_check_candidates(&database_path)
        else {
            release_native_update_checker_for_epoch(worker_epoch);
            return;
        };

        // Silently skip retired outer sources (`nt`, `park`, `bato`, `1234`)
        let candidates: Vec<RemoteCheckCandidate> = raw_candidates
            .into_iter()
            .filter(|c| !is_retired_source_key(extract_uri_source_key(&c.uri)))
            .collect();

        if candidates.is_empty() || is_native_update_checker_stopped_for_epoch(worker_epoch) {
            finish_update_check_and_auto_queue(database_path, worker_epoch, false);
            return;
        }

        // Stage 1: Fetch site-wide recent update feeds concurrently to pre-filter candidates
        set_native_update_check_progress(
            0,
            candidates.len(),
            "正在拉取全站最近更新目录索引…".to_string(),
            0,
        );

        let has_mhg = candidates.iter().any(|c| c.uri.starts_with("mhg:"));
        let has_cp = candidates.iter().any(|c| c.uri.starts_with("cp:"));
        let mut mhg_feed = HashMap::new();
        let mut mhg_feed_unreachable = false;
        let mut cp_feed = HashSet::new();

        std::thread::scope(|scope| {
            let mhg_handle = if has_mhg {
                Some(scope.spawn(try_fetch_manhuagui_recent_updates_feed))
            } else {
                None
            };
            let cp_handle = if has_cp {
                Some(scope.spawn(fetch_copymanga_recent_updates_feed))
            } else {
                None
            };
            if let Some(h) = mhg_handle {
                match h.join() {
                    Ok(Ok(map)) => {
                        remove_tripped_download_source("mhg");
                        crate::mangacon::batch_bind::clear_batch_bind_site_warning();
                        if get_tripped_download_sources().is_empty()
                            && count_failed_tasks_on_path(&database_path) == 0
                        {
                            set_last_native_download_error(None);
                        }
                        mhg_feed = map;
                    }
                    _ => {
                        mhg_feed_unreachable = true;
                        add_tripped_download_source("mhg");
                    }
                }
            }
            if let Some(h) = cp_handle {
                if let Ok(set) = h.join() {
                    if !set.is_empty() {
                        remove_tripped_download_source("cp");
                    }
                    cp_feed = set;
                }
            }
        });

        if mhg_feed_unreachable {
            let tripped = get_tripped_download_sources();
            let (runnable_other, deferred_mhg) =
                count_unfinished_tasks_by_exclusion(&database_path, &tripped);
            if deferred_mhg > 0 {
                if runnable_other > 0 {
                    set_last_native_download_error(Some(format!(
                        "漫画柜连接超时（当前 Clash 代理节点 IP 可能被漫画柜/hamreus 图床拦截），已自动暂缓队列中 {deferred_mhg} 话漫画柜任务并优先下载其他可用图源；在 Clash 中切换台湾/日本/新加坡节点后点击「继续未完队列」即可恢复"
                    )));
                } else {
                    set_last_native_download_error(Some(format!(
                        "漫画柜连接超时（当前 Clash 代理节点 IP 可能被漫画柜/hamreus 图床拦截），队列中 {deferred_mhg} 话漫画柜任务已暂缓；请在 Clash 中切换台湾/日本/新加坡节点并确认 manhuagui.com 与 hamreus.com 走代理后，点击「继续未完队列」或「重试失败章节」"
                    )));
                }
            }
        }

        if is_native_update_checker_stopped_for_epoch(worker_epoch) {
            release_native_update_checker_for_epoch(worker_epoch);
            return;
        }

        let mut filtered_candidates = Vec::new();
        let mut confirmed_unchanged_ids = Vec::new();
        let mut has_more_candidates = false;
        let mut queued_per_source: HashMap<String, usize> = HashMap::new();

        for candidate in candidates {
            let src = extract_uri_source_key(&candidate.uri).to_ascii_lowercase();
            if mhg_feed_unreachable && src == "mhg" {
                continue;
            }
            let (needs_check, cap) = if src == "mhg" && !mhg_feed.is_empty() {
                let needs = candidate.existing_titles.is_empty()
                    || mhg_feed.get(&candidate.uri).is_some_and(|tt| {
                        !manhuagui_feed_tt_matches_existing(tt, &candidate.existing_titles)
                    });
                (needs, 24usize)
            } else if src == "cp" && !cp_feed.is_empty() {
                let needs =
                    candidate.existing_titles.is_empty() || cp_feed.contains(&candidate.uri);
                (needs, 24usize)
            } else {
                (true, 16usize)
            };

            if needs_check {
                let count = queued_per_source.entry(src).or_insert(0);
                if *count < cap {
                    *count += 1;
                    filtered_candidates.push(candidate);
                } else {
                    has_more_candidates = true;
                }
            } else {
                confirmed_unchanged_ids.push(candidate.manga_id);
            }
        }

        if !confirmed_unchanged_ids.is_empty() {
            let _ = batch_touch_manga_update_ticks(&database_path, &confirmed_unchanged_ids);
        }

        // Stage 2: Per-source bucketed parallel checking (up to 4 distinct sites concurrently;
        // polite pacing + backoff + independent circuit breaker inside each site bucket).
        let buckets = partition_update_check_buckets(filtered_candidates);
        let total_count: usize = buckets.iter().map(|(_, items)| items.len()).sum();

        if total_count > 0 && !is_native_update_checker_stopped_for_epoch(worker_epoch) {
            let checked_counter = AtomicUsize::new(0);
            let new_found_counter = AtomicUsize::new(0);
            let next_bucket_idx = AtomicUsize::new(0);
            let worker_count = buckets.len().clamp(1, MAX_CONCURRENT_UPDATE_SOURCE_BUCKETS);

            let buckets_ref = &buckets;
            let db_path_ref = &database_path;
            let dl_folder_ref = &download_folder;
            let pkg_ref = &package_domains;
            let checked_ref = &checked_counter;
            let found_ref = &new_found_counter;
            let next_ref = &next_bucket_idx;

            std::thread::scope(|scope| {
                for _ in 0..worker_count {
                    scope.spawn(move || {
                        loop {
                            if is_native_update_checker_stopped_for_epoch(worker_epoch)
                                || is_native_downloader_running()
                            {
                                break;
                            }
                            let b_idx = next_ref.fetch_add(1, Ordering::SeqCst);
                            let Some((source_key, items)) = buckets_ref.get(b_idx) else {
                                break;
                            };

                            let mut consecutive_failures: usize =
                                if source_key == "mhg" && mhg_feed_unreachable {
                                    2
                                } else {
                                    0
                                };

                            for (item_idx, candidate) in items.iter().enumerate() {
                                if is_native_update_checker_stopped_for_epoch(worker_epoch)
                                    || is_native_downloader_running()
                                {
                                    break;
                                }

                                if consecutive_failures >= 2 {
                                    let done_now = checked_ref.fetch_add(1, Ordering::SeqCst) + 1;
                                    set_native_update_check_progress(
                                        done_now,
                                        total_count,
                                        candidate.name.clone(),
                                        found_ref.load(Ordering::SeqCst),
                                    );
                                    continue;
                                }

                                if item_idx > 0 {
                                    // Polite per-site delay + backoff on transient error
                                    let delay_ms = SAME_SOURCE_UPDATE_CHECK_DELAY_MS
                                        .saturating_mul((consecutive_failures as u64) + 1);
                                    let slices = (delay_ms / 100).max(1);
                                    for _ in 0..slices {
                                        if is_native_update_checker_stopped_for_epoch(worker_epoch)
                                            || is_native_downloader_running()
                                        {
                                            break;
                                        }
                                        std::thread::sleep(Duration::from_millis(100));
                                    }
                                    if is_native_update_checker_stopped_for_epoch(worker_epoch)
                                        || is_native_downloader_running()
                                    {
                                        break;
                                    }
                                }

                                match fetch_remote_manga_by_uri(
                                    &candidate.uri,
                                    candidate.domain.as_deref(),
                                    pkg_ref,
                                ) {
                                    Ok(parsed) if !parsed.sections.is_empty() => {
                                        consecutive_failures = 0;
                                        remove_tripped_download_source(source_key);
                                        if source_key == "mhg" {
                                            crate::mangacon::batch_bind::clear_batch_bind_site_warning();
                                        }
                                        if let Ok(added) = apply_remote_manga_check_result(
                                            db_path_ref,
                                            dl_folder_ref,
                                            candidate,
                                            &parsed,
                                        ) {
                                            if added > 0 {
                                                found_ref.fetch_add(added, Ordering::SeqCst);
                                            }
                                        }
                                    }
                                    _ => {
                                        consecutive_failures += 1;
                                        if consecutive_failures >= 2 {
                                            add_tripped_download_source(source_key);
                                        }
                                    }
                                }

                                let done_now = checked_ref.fetch_add(1, Ordering::SeqCst) + 1;
                                set_native_update_check_progress(
                                    done_now,
                                    total_count,
                                    candidate.name.clone(),
                                    found_ref.load(Ordering::SeqCst),
                                );
                            }
                        }
                    });
                }
            });
        }

        finish_update_check_and_auto_queue(database_path, worker_epoch, has_more_candidates);
    });

    pid
}

pub fn auto_queue_pending_updates_and_check_unfinished(
    database_path: &Path,
) -> Result<(usize, usize)> {
    let queued = queue_all_badged_updates(database_path, None)
        .map(|res| res.queued)
        .unwrap_or(0);
    let unfinished = open_mangacon_readonly(database_path)
        .and_then(|conn| {
            if !table_exists(&conn, "mc3_tasks")? {
                return Ok(0);
            }
            count_unfinished_tasks(&conn)
        })
        .unwrap_or(0);
    Ok((queued, unfinished))
}

fn finish_update_check_and_auto_queue(
    database_path: PathBuf,
    worker_epoch: u64,
    has_more_candidates: bool,
) {
    use crate::mangacon::worker_state::{
        get_tripped_download_sources, is_native_downloader_running,
        is_native_downloader_user_paused, is_native_update_checker_stopped_for_epoch,
        release_native_update_checker_for_epoch, request_pending_update_check,
        set_native_update_check_progress,
    };
    let stopped =
        is_native_update_checker_stopped_for_epoch(worker_epoch) || is_native_downloader_running();
    if stopped {
        release_native_update_checker_for_epoch(worker_epoch);
        return;
    }
    set_native_update_check_progress(
        1,
        1,
        "正在将新发现章节加入下载队列…".to_string(),
        0,
    );
    let _ = auto_queue_pending_updates_and_check_unfinished(&database_path);
    let runnable = !is_native_downloader_user_paused()
        && has_runnable_unfinished_tasks(&database_path, &get_tripped_download_sources());
    if runnable {
        if has_more_candidates {
            request_pending_update_check(true);
        }
        spawn_native_task_downloader(database_path);
        release_native_update_checker_for_epoch(worker_epoch);
    } else {
        release_native_update_checker_for_epoch(worker_epoch);
        if has_more_candidates {
            std::thread::spawn(move || {
                for _ in 0..300 {
                    if is_native_update_checker_stopped_for_epoch(worker_epoch)
                        || is_native_downloader_running()
                    {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if !is_native_update_checker_stopped_for_epoch(worker_epoch)
                    && !is_native_downloader_running()
                {
                    spawn_native_update_checker(database_path);
                }
            });
        }
    }
}

fn read_remote_check_candidates(
    database_path: &Path,
) -> Result<(Vec<RemoteCheckCandidate>, String)> {
    let conn = open_mangacon_readonly(database_path)?;
    if !table_exists(&conn, "mc3_mangas")? {
        return Ok((Vec::new(), resolve_effective_download_folder(Some(&conn))));
    }
    let download_folder = resolve_effective_download_folder(Some(&conn));

    let mut titles_by_mid: HashMap<i64, Vec<String>> = HashMap::new();
    if table_exists(&conn, "mc3_volumes")? {
        let mut vol_stmt = conn.prepare("SELECT mid, title FROM mc3_volumes")?;
        let vol_rows = vol_stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in vol_rows.flatten() {
            titles_by_mid.entry(row.0).or_default().push(row.1);
        }
    }

    let mut stmt = conn.prepare(
        r#"
        SELECT rowid, uri, name, domain, location
        FROM mc3_mangas
        WHERE COALESCE(status, 2) = 2
        ORDER BY COALESCE(update_tick, 0) ASC, rowid ASC
        "#,
    )?;
    let rows = stmt
        .query_map([], |row| {
            let manga_id: i64 = row.get(0)?;
            Ok(RemoteCheckCandidate {
                manga_id,
                uri: row.get(1)?,
                name: row.get(2)?,
                domain: row.get(3)?,
                location: row.get(4)?,
                existing_titles: Vec::new(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|mut candidate| {
            candidate.existing_titles = titles_by_mid
                .remove(&candidate.manga_id)
                .unwrap_or_default();
            candidate
        })
        .collect();
    Ok((rows, download_folder))
}

fn apply_remote_manga_check_result(
    database_path: &Path,
    download_folder: &str,
    candidate: &RemoteCheckCandidate,
    parsed: &crate::mangacon::parser::ParsedMangaUrlResult,
) -> Result<usize> {
    // Perform all filesystem traversal & archive validation BEFORE entering the SQLite write
    // transaction so slow disks / large series never hold the write lock and trigger SQLITE_BUSY.
    let manga_dir = PathBuf::from(download_folder).join(&candidate.location);
    let mut disk_norm_titles: HashSet<String> = HashSet::new();
    let mut has_regular_on_disk = false;
    let mut has_volume_on_disk = false;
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
            let chapter_title_opt = if path.is_dir() && directory_contains_image(&path).unwrap_or(false)
            {
                Some(raw_name)
            } else if is_valid_chapter_archive(&path) {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            } else {
                None
            };
            if let Some(title) = chapter_title_opt {
                let norm = normalize_chapter_title_for_gap(&title);
                has_regular_on_disk |= is_regular_chapter_title(&norm);
                has_volume_on_disk |= is_volume_chapter_title(&norm);
                disk_norm_titles.insert(norm);
            }
        }
    }

    // Disambiguate duplicate chapter titles across sections so identical titles never overwrite one folder
    let effective_title_by_key = crate::matcher::disambiguate_key_titles(
        parsed
            .sections
            .iter()
            .flat_map(|s| s.volumes.iter().map(|v| (v.key.as_str(), v.title.as_str()))),
    );
    let has_existing_regular = has_regular_on_disk
        || candidate
            .existing_titles
            .iter()
            .any(|t| crate::bookshelf::classify_chapter_kind(t) == crate::domain::ChapterKind::Regular);
    let has_existing_volume = has_volume_on_disk
        || candidate
            .existing_titles
            .iter()
            .any(|t| crate::bookshelf::classify_chapter_kind(t) == crate::domain::ChapterKind::Volume);

    let lib_db = crate::config::resolve_database_path(Path::new(download_folder), None);
    let is_same_db = crate::domain::same_path(database_path, &lib_db);
    let now_tick = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;

    let new_found = with_mangacon_write_tx(database_path, |tx| {
        let mut existing_vols: HashMap<String, i64> = HashMap::new();
        {
            let mut stmt = tx.prepare("SELECT rowid, key FROM mc3_volumes WHERE mid = ?1")?;
            let rows = stmt.query_map(params![candidate.manga_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (vid, key) = row?;
                existing_vols.insert(key, vid);
            }
        }

        let mut existing_task_keys: HashSet<String> = HashSet::new();
        if table_exists(tx, "mc3_tasks")? {
            let mut stmt = tx.prepare("SELECT vk FROM mc3_tasks WHERE mu = ?1")?;
            let rows = stmt.query_map(params![candidate.uri], |row| row.get::<_, String>(0))?;
            for row in rows {
                existing_task_keys.insert(row?);
            }
        }

        let skip_tankobon = read_config_value_if_exists(tx, SKIP_TANKOBON_AUTO_UPDATE_KEY)?
            .as_deref()
            .map(|val| !matches!(val.trim(), "0" | "false" | "False" | "FALSE"))
            .unwrap_or(true);

        let mut new_found = 0usize;
        let mut groups_arr = Vec::new();

        for section in &parsed.sections {
            let mut section_vids = Vec::new();
            for vol in &section.volumes {
                let key = vol.key.trim();
                let raw_title = vol.title.trim();
                if key.is_empty() || raw_title.is_empty() {
                    continue;
                }
                let title = effective_title_by_key
                    .get(key)
                    .map(String::as_str)
                    .unwrap_or(raw_title);
                if let Some(&vid) = existing_vols.get(key) {
                    section_vids.push(vid);
                } else {
                    let norm_title = normalize_chapter_title_for_gap(title);
                    let is_unwanted_tankobon = skip_tankobon
                        && crate::bookshelf::classify_chapter_kind(title)
                            == crate::domain::ChapterKind::Volume
                        && has_existing_regular
                        && !has_existing_volume;
                    let already_have = disk_norm_titles.contains(&norm_title)
                        || existing_task_keys.contains(key)
                        || is_unwanted_tankobon;
                    let vol_status: i64 = if already_have { 0 } else { 1 };
                    tx.execute(
                        "INSERT INTO mc3_volumes(mid, key, title, status) VALUES (?1, ?2, ?3, ?4)",
                        params![candidate.manga_id, key, title, vol_status],
                    )?;
                    let vid = tx.last_insert_rowid();
                    existing_vols.insert(key.to_string(), vid);
                    section_vids.push(vid);
                    if vol_status == 1 {
                        new_found += 1;
                    }
                }
            }
            if !section_vids.is_empty() {
                let mut group_obj = serde_json::Map::new();
                if let Some(sec_name) = section
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    group_obj.insert(
                        "name".to_string(),
                        serde_json::Value::String(sec_name.to_string()),
                    );
                }
                group_obj.insert(
                    "volumes".to_string(),
                    serde_json::Value::Array(
                        section_vids
                            .into_iter()
                            .map(|id| serde_json::Value::Number(id.into()))
                            .collect(),
                    ),
                );
                groups_arr.push(serde_json::Value::Object(group_obj));
            }
        }

        let new_status: i64 = if parsed.finished == Some(true) { 1 } else { 2 };
        if !groups_arr.is_empty() {
            let groups_json = serde_json::to_string(&groups_arr)?;
            tx.execute(
                "UPDATE mc3_mangas SET groups = ?1, status = ?2, update_tick = ?3 WHERE rowid = ?4",
                params![groups_json, new_status, now_tick, candidate.manga_id],
            )?;
        } else {
            tx.execute(
                "UPDATE mc3_mangas SET status = ?1, update_tick = ?2 WHERE rowid = ?3",
                params![new_status, now_tick, candidate.manga_id],
            )?;
        }

        sync_badge_value(tx, candidate.manga_id)?;
        if is_same_db {
            let _ = sync_comic_remote_metadata_on(
                tx,
                &candidate.location,
                &candidate.uri,
                &parsed.authors,
                parsed.finished,
            );
        }
        Ok(new_found)
    })?;

    if !is_same_db {
        let _ = sync_comic_remote_metadata(
            &lib_db,
            &candidate.location,
            &candidate.uri,
            &parsed.authors,
            parsed.finished,
        );
    }

    Ok(new_found)
}

pub fn backfill_comic_author_if_empty(
    library_db_path: &Path,
    location: &str,
    uri: &str,
    authors: &[String],
) -> Result<bool> {
    sync_comic_remote_metadata(library_db_path, location, uri, authors, None)
}

/// Checks whether `manual_overrides` (stored as Schema v12 `INTEGER` bitmask
/// `MANUAL_OVERRIDE_NAME=1 / AUTHOR=2 / SERIES_STATUS=4`, or legacy JSON/CSV text)
/// marks any of `field_aliases` as user-edited so background remote update sync
/// never overwrites manual title/author/status edits.
pub(crate) fn is_field_manually_overridden(raw: Option<&str>, field_aliases: &[&str]) -> bool {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if let Ok(bits) = text.parse::<i64>() {
        if bits == 0 {
            return false;
        }
        return field_aliases.iter().any(|alias| {
            let lower = alias.to_ascii_lowercase();
            match lower.as_str() {
                "name" | "title" => (bits & crate::db::MANUAL_OVERRIDE_NAME) != 0,
                "author" => (bits & crate::db::MANUAL_OVERRIDE_AUTHOR) != 0,
                "series_status" | "seriesstatus" | "status" => {
                    (bits & crate::db::MANUAL_OVERRIDE_SERIES_STATUS) != 0
                }
                _ => false,
            }
        });
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(obj) = val.as_object() {
            for alias in field_aliases {
                for (k, v) in obj {
                    if k.eq_ignore_ascii_case(alias) {
                        let active = v.as_bool().unwrap_or_else(|| {
                            v.as_i64().is_some_and(|n| n != 0)
                                || v.as_str().is_some_and(|s| !s.trim().is_empty() && s.trim() != "0" && !s.trim().eq_ignore_ascii_case("false"))
                        });
                        if active {
                            return true;
                        }
                    }
                }
            }
            return false;
        }
        if let Some(arr) = val.as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    let s_trim = s.trim();
                    if field_aliases.iter().any(|a| s_trim.eq_ignore_ascii_case(a)) {
                        return true;
                    }
                }
            }
            return false;
        }
    }
    text.split([',', ';', '|', ' '])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .any(|tok| field_aliases.iter().any(|a| tok.eq_ignore_ascii_case(a)))
}

pub(crate) fn sync_comic_remote_metadata_on(
    conn: &Connection,
    location: &str,
    uri: &str,
    authors: &[String],
    finished: Option<bool>,
) -> Result<bool> {
    if !table_exists(conn, "comics")? {
        return Ok(false);
    }
    let joined_authors = authors
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    let remote_status = match finished {
        Some(true) => Some("completed"),
        Some(false) => Some("ongoing"),
        None => None,
    };
    let has_source_uri = column_exists(conn, "comics", "source_uri")?;
    let has_series_status = column_exists(conn, "comics", "series_status")?;
    let has_manual_overrides = column_exists(conn, "comics", "manual_overrides")?;

    let mut total_changed = 0usize;
    if has_source_uri && !uri.trim().is_empty() {
        total_changed += conn.execute(
            r#"
            UPDATE comics
            SET source_uri = ?1, updated_at = CURRENT_TIMESTAMP
            WHERE (location = ?2 OR id = ?1)
              AND (source_uri IS NULL OR TRIM(source_uri) = '' OR LOWER(source_uri) LIKE 'local:%')
            "#,
            params![uri.trim(), location],
        )?;
    }

    if !joined_authors.is_empty() || (has_series_status && remote_status.is_some()) {
        let select_sql = match (has_series_status, has_manual_overrides, has_source_uri) {
            (true, true, true) => {
                "SELECT id, COALESCE(author, ''), COALESCE(series_status, ''), CAST(manual_overrides AS TEXT) FROM comics WHERE location = ?1 OR id = ?2 OR (COALESCE(source_uri, '') = ?2 AND ?2 <> '')"
            }
            (true, true, false) => {
                "SELECT id, COALESCE(author, ''), COALESCE(series_status, ''), CAST(manual_overrides AS TEXT) FROM comics WHERE location = ?1 OR id = ?2"
            }
            (true, false, true) => {
                "SELECT id, COALESCE(author, ''), COALESCE(series_status, ''), NULL FROM comics WHERE location = ?1 OR id = ?2 OR (COALESCE(source_uri, '') = ?2 AND ?2 <> '')"
            }
            (true, false, false) => {
                "SELECT id, COALESCE(author, ''), COALESCE(series_status, ''), NULL FROM comics WHERE location = ?1 OR id = ?2"
            }
            (false, true, true) => {
                "SELECT id, COALESCE(author, ''), '', CAST(manual_overrides AS TEXT) FROM comics WHERE location = ?1 OR id = ?2 OR (COALESCE(source_uri, '') = ?2 AND ?2 <> '')"
            }
            (false, true, false) => {
                "SELECT id, COALESCE(author, ''), '', CAST(manual_overrides AS TEXT) FROM comics WHERE location = ?1 OR id = ?2"
            }
            (false, false, true) => {
                "SELECT id, COALESCE(author, ''), '', NULL FROM comics WHERE location = ?1 OR id = ?2 OR (COALESCE(source_uri, '') = ?2 AND ?2 <> '')"
            }
            (false, false, false) => {
                "SELECT id, COALESCE(author, ''), '', NULL FROM comics WHERE location = ?1 OR id = ?2"
            }
        };
        let target_rows: Vec<(String, String, String, Option<String>)> = {
            let mut stmt = conn.prepare(select_sql)?;
            let rows = stmt.query_map(params![location, uri], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        for (cid, existing_author, existing_status, overrides_raw) in target_rows {
            if !joined_authors.is_empty()
                && existing_author.trim().is_empty()
                && !is_field_manually_overridden(overrides_raw.as_deref(), &["author"])
            {
                total_changed += conn.execute(
                    "UPDATE comics SET author = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
                    params![joined_authors, cid],
                )?;
            }
            if has_series_status {
                if let Some(status_str) = remote_status {
                    let status_overridden = is_field_manually_overridden(
                        overrides_raw.as_deref(),
                        &["series_status", "seriesStatus", "status"],
                    );
                    if !status_overridden && existing_status.trim() != status_str {
                        total_changed += conn.execute(
                            "UPDATE comics SET series_status = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
                            params![status_str, cid],
                        )?;
                    }
                }
            }
        }
    }
    Ok(total_changed > 0)
}

pub fn sync_comic_remote_metadata(
    library_db_path: &Path,
    location: &str,
    uri: &str,
    authors: &[String],
    finished: Option<bool>,
) -> Result<bool> {
    if !library_db_path.is_file() {
        return Ok(false);
    }
    with_library_write_tx(library_db_path, |tx| {
        sync_comic_remote_metadata_on(tx, location, uri, authors, finished)
    })
}

/// Synchronizes offline metadata (`source_uri`, `series_status`, and missing `author`) from
/// `MangaCon.dat` (`mc3_mangas` + `mc3_tags`/`mc3_tag_names`) into `manga-library.sqlite` (`comics`).
pub fn sync_mangacon_metadata_to_library(
    mangacon_db_path: &Path,
    library_db_path: &Path,
) -> Result<usize> {
    if !mangacon_db_path.is_file() || !library_db_path.is_file() {
        return Ok(0);
    }
    let mc_conn = open_mangacon_readonly(mangacon_db_path)?;
    if !table_exists(&mc_conn, "mc3_mangas")? {
        return Ok(0);
    }

    let mut authors_by_mid: HashMap<i64, String> = HashMap::new();
    if table_exists(&mc_conn, "mc3_tags")? && table_exists(&mc_conn, "mc3_tag_names")? {
        let mut tag_stmt = mc_conn.prepare(
            "SELECT t.mid, n.name FROM mc3_tags t JOIN mc3_tag_names n ON n.rowid = t.tid ORDER BY t.rowid",
        )?;
        let rows = tag_stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut grouped: HashMap<i64, Vec<String>> = HashMap::new();
        for (mid, raw_name) in rows.flatten() {
            let trimmed = raw_name.trim();
            if !trimmed.is_empty() {
                let list = grouped.entry(mid).or_default();
                if !list.iter().any(|existing| existing == trimmed) {
                    list.push(trimmed.to_string());
                }
            }
        }
        for (mid, names) in grouped {
            if !names.is_empty() {
                authors_by_mid.insert(mid, names.join(" / "));
            }
        }
    }

    #[derive(Clone)]
    struct McMangaMeta {
        uri: String,
        name: String,
        location: String,
        series_status: Option<&'static str>,
        author: Option<String>,
    }

    let mut by_uri: HashMap<String, McMangaMeta> = HashMap::new();
    let mut by_location: HashMap<String, McMangaMeta> = HashMap::new();
    let mut by_norm_location: HashMap<String, McMangaMeta> = HashMap::new();

    {
        let mut stmt =
            mc_conn.prepare("SELECT rowid, uri, name, location, status FROM mc3_mangas")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        })?;
        for row in rows {
            let (mid, uri, name, location, status) = row?;
            let series_status = match status {
                Some(1) => Some("completed"),
                Some(2) => Some("ongoing"),
                _ => None,
            };
            let meta = McMangaMeta {
                uri: uri.trim().to_string(),
                name: name.trim().to_string(),
                location: location.trim().to_string(),
                series_status,
                author: authors_by_mid.remove(&mid),
            };
            if !meta.uri.is_empty() {
                by_uri.insert(meta.uri.clone(), meta.clone());
            }
            if !meta.location.is_empty() {
                by_location.entry(meta.location.clone()).or_insert_with(|| meta.clone());
                let norm = normalize_alnum_lower(&meta.location);
                if !norm.is_empty() {
                    by_norm_location.entry(norm).or_insert_with(|| meta.clone());
                }
            }
            if !meta.name.is_empty() {
                by_location.entry(meta.name.clone()).or_insert(meta);
            }
        }
    }
    drop(mc_conn);

    type SyncComicRow = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let comics: Vec<SyncComicRow> = with_library_readonly(library_db_path, |lib_conn| {
        if !table_exists(lib_conn, "comics")? {
            return Ok(Vec::new());
        }
        if !column_exists(lib_conn, "comics", "source_uri")?
            || !column_exists(lib_conn, "comics", "series_status")?
        {
            return Ok(Vec::new());
        }
        let has_manual_overrides = column_exists(lib_conn, "comics", "manual_overrides")?;
        let sql = if has_manual_overrides {
            "SELECT id, name, location, author, source_uri, series_status, CAST(manual_overrides AS TEXT) FROM comics"
        } else {
            "SELECT id, name, location, author, source_uri, series_status, NULL FROM comics"
        };
        let mut stmt = lib_conn.prepare(sql)?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    if comics.is_empty() {
        return Ok(0);
    }

    let mut pending_updates: Vec<(String, String, Option<String>, Option<String>)> = Vec::new();

    for (comic_id, name, location, author, source_uri, series_status, manual_overrides) in comics {
        let current_uri_str = source_uri.as_deref().map(str::trim).unwrap_or("");
        let existing_remote_uri = if !current_uri_str.is_empty()
            && !current_uri_str.to_ascii_lowercase().starts_with("local:")
            && current_uri_str.contains(':')
        {
            Some(current_uri_str)
        } else {
            None
        };
        let matched = by_uri
            .get(comic_id.trim())
            .or_else(|| existing_remote_uri.and_then(|u| by_uri.get(u)))
            .or_else(|| by_location.get(location.trim()))
            .or_else(|| by_location.get(name.trim()))
            .or_else(|| {
                let norm = normalize_alnum_lower(&location);
                if norm.is_empty() {
                    None
                } else {
                    by_norm_location.get(&norm)
                }
            });
        let Some(meta) = matched else {
            continue;
        };

        let fallback_uri = if current_uri_str.is_empty() {
            comic_id.clone()
        } else {
            current_uri_str.to_string()
        };
        let next_source_uri = if existing_remote_uri.is_none() && !meta.uri.is_empty() {
            meta.uri.clone()
        } else {
            fallback_uri.clone()
        };

        let existing_status = series_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let next_series_status = if existing_status.is_none()
            && !is_field_manually_overridden(
                manual_overrides.as_deref(),
                &["series_status", "seriesStatus", "status"],
            )
        {
            meta.series_status.map(str::to_string)
        } else {
            series_status.clone()
        };

        let existing_author = author.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let next_author = if existing_author.is_none()
            && !is_field_manually_overridden(manual_overrides.as_deref(), &["author"])
        {
            meta.author.clone()
        } else {
            author.clone()
        };

        if next_source_uri != fallback_uri
            || next_series_status != series_status
            || next_author != author
        {
            pending_updates.push((comic_id, next_source_uri, next_series_status, next_author));
        }
    }

    if pending_updates.is_empty() {
        return Ok(0);
    }

    let count = pending_updates.len();
    with_library_write_tx(library_db_path, |tx| {
        let mut update_stmt = tx.prepare(
            r#"
            UPDATE comics
            SET source_uri = ?1,
                series_status = ?2,
                author = ?3
            WHERE id = ?4
            "#,
        )?;
        for (comic_id, next_uri, next_status, next_author) in &pending_updates {
            update_stmt.execute(params![next_uri, next_status, next_author, comic_id])?;
        }
        Ok(())
    })?;
    Ok(count)
}

pub fn check_single_manga_remote_update(
    database_path: &Path,
    library_database_path: Option<&Path>,
    comic_id: &str,
    location: &str,
) -> Result<SingleMangaRemoteCheckResult> {
    use crate::mangacon::parser::{
        fetch_remote_manga_by_uri, read_package_domains_from_mangacon_db,
    };

    if !database_path.is_file() {
        anyhow::bail!("未找到 MangaCon.dat 数据库，无法发起远端更新检测");
    }

    let conn = open_mangacon_readonly(database_path)?;
    if !table_exists(&conn, "mc3_mangas")? {
        anyhow::bail!("MangaCon.dat 缺少 mc3_mangas 表");
    }
    let download_folder = resolve_effective_download_folder(Some(&conn));

    let loc_trimmed = location.trim();
    let id_trimmed = comic_id.trim();
    let resolved_lib_db = library_database_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| crate::config::resolve_database_path(Path::new(&download_folder), None));
    let stored_source_uri: Option<String> = if id_trimmed.starts_with("local:") && resolved_lib_db.is_file() {
        with_library_readonly(&resolved_lib_db, |lib_conn| {
            if column_exists(lib_conn, "comics", "source_uri").unwrap_or(false) {
                Ok(lib_conn
                    .query_row(
                        "SELECT source_uri FROM comics WHERE id = ?1",
                        params![id_trimmed],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()))
            } else {
                Ok(None)
            }
        })
        .ok()
        .flatten()
    } else {
        None
    };
    let uri_lookup = stored_source_uri.as_deref().unwrap_or(id_trimmed);

    let row_opt: Option<(i64, String, String, Option<String>, String)> = conn
        .query_row(
            r#"
            SELECT rowid, uri, name, domain, location
            FROM mc3_mangas
            WHERE location = ?1 OR uri = ?2 OR uri = ?3 OR name = ?1
            LIMIT 1
            "#,
            params![loc_trimmed, id_trimmed, uri_lookup],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;

    let (manga_id, uri, name, domain, mc_location) = if let Some(found) = row_opt {
        found
    } else {
        let target_norm: String = loc_trimmed
            .chars()
            .filter(|ch| ch.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        let mut stmt = conn.prepare("SELECT rowid, uri, name, domain, location FROM mc3_mangas")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut matched = None;
        for r in rows.flatten() {
            let norm_loc: String = r
                .4
                .chars()
                .filter(|ch| ch.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect();
            if !target_norm.is_empty() && norm_loc == target_norm {
                matched = Some(r);
                break;
            }
        }
        matched.ok_or_else(|| {
            anyhow::anyhow!("该漫画尚未关联在线图源，可通过「网址导入」绑定对应漫画网址")
        })?
    };
    drop(conn);

    if crate::mangacon::sources::is_retired_source_key(extract_uri_source_key(&uri)) {
        anyhow::bail!("{}", crate::mangacon::sources::RETIRED_SOURCE_MESSAGE);
    }

    let package_domains = read_package_domains_from_mangacon_db(database_path).unwrap_or_default();
    let parsed = fetch_remote_manga_by_uri(&uri, domain.as_deref(), &package_domains)?;
    let candidate = RemoteCheckCandidate {
        manga_id,
        uri: uri.clone(),
        name,
        domain,
        location: mc_location.clone(),
        existing_titles: Vec::new(),
    };

    let new_chapters_found =
        apply_remote_manga_check_result(database_path, &download_folder, &candidate, &parsed)?;

    let _ = sync_comic_remote_metadata(
        &resolved_lib_db,
        &mc_location,
        &uri,
        &parsed.authors,
        parsed.finished,
    );

    let (queued_chapters, unfinished) =
        auto_queue_pending_updates_and_check_unfinished(database_path).unwrap_or((0, 0));
    if unfinished > 0 {
        spawn_native_task_downloader(database_path.to_path_buf());
    }

    let latest_remote_chapter = parsed
        .sections
        .first()
        .and_then(|sec| sec.volumes.last().or_else(|| sec.volumes.first()))
        .map(|vol| vol.title.clone());

    Ok(SingleMangaRemoteCheckResult {
        manga_id,
        source_label: source_label_for_uri(&uri),
        uri,
        new_chapters_found,
        queued_chapters,
        finished: parsed.finished,
        authors: parsed.authors,
        latest_remote_chapter,
    })
}

fn batch_touch_manga_update_ticks(database_path: &Path, manga_ids: &[i64]) -> Result<()> {
    if manga_ids.is_empty() {
        return Ok(());
    }
    let now_tick = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    with_mangacon_write_tx(database_path, |tx| {
        let mut stmt = tx.prepare("UPDATE mc3_mangas SET update_tick = ?1 WHERE rowid = ?2")?;
        for &mid in manga_ids {
            let _ = stmt.execute(params![now_tick, mid]);
        }
        Ok(())
    })?;
    crate::mangacon::worker_state::emit_checker_event("task-completed", false);
    Ok(())
}

pub fn collect_mangacon_sync_candidates(
    mangacon_database_path: Option<&Path>,
    library_database_path: &Path,
    bookshelf_root: &Path,
) -> Result<MangaConSyncPlan> {
    let mut changed_locations = BTreeSet::new();
    let mut pending_update_locations = HashSet::new();
    let mut uri_by_location = HashMap::new();

    // Load known matched comics and their chapter_count from library_database_path via UnifiedDbPool
    let mut lib_comics: HashMap<String, (String, usize)> = HashMap::new();
    let mut low_page_candidates: Vec<(String, String, usize)> = Vec::new();
    if library_database_path.is_file() {
        with_library_readonly(library_database_path, |conn| {
            if table_exists(conn, "comics")? {
                let mut stmt = conn.prepare(
                    "SELECT id, location, chapter_count FROM comics WHERE scan_status = 'matched'",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?.max(0) as usize,
                    ))
                })?;
                for row in rows {
                    let (id, loc, count) = row?;
                    lib_comics.insert(loc, (id, count));
                }
                if table_exists(conn, "chapters")? {
                    let mut inc_stmt = conn.prepare(
                        "SELECT c.location, ch.path, ch.page_count FROM chapters ch JOIN comics c ON c.id = ch.comic_id WHERE ch.page_count <= 2",
                    )?;
                    let inc_rows = inc_stmt.query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, i64>(2)?.max(0) as usize,
                        ))
                    })?;
                    for row in inc_rows.flatten() {
                        low_page_candidates.push(row);
                    }
                }
            }
            Ok(())
        })?;
        for (loc, ch_path_str, stored_pages) in low_page_candidates {
            let ch_path = PathBuf::from(ch_path_str);
            if ch_path.is_dir() {
                let disk_images = fs::read_dir(&ch_path)
                    .map(|entries| {
                        entries
                            .flatten()
                            .filter(|e| is_gap_image_file(&e.path()))
                            .count()
                    })
                    .unwrap_or(0);
                if disk_images > stored_pages {
                    changed_locations.insert(loc);
                }
            }
        }
    }

    // 1. Check top-level entries in bookshelf_root for brand-new manga folders or archives not in lib_comics
    if bookshelf_root.is_dir() {
        for entry in fs::read_dir(bookshelf_root)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().trim().to_string();
            if name.is_empty()
                || name.starts_with('.')
                || crate::bookshelf::is_transient_dir_name(&name)
            {
                continue;
            }
            let path = entry.path();
            if path.is_dir()
                && !lib_comics.contains_key(&name)
                && directory_has_non_empty_chapter(&path)
            {
                changed_locations.insert(name);
            } else if path.is_file() && crate::bookshelf::is_archive_file(&path) {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&name)
                    .trim()
                    .to_string();
                if !stem.is_empty() && !lib_comics.contains_key(&stem) && !lib_comics.contains_key(&name) {
                    changed_locations.insert(name);
                }
            }
        }
    }

    // 2. Check MangaCon.dat for tasks, pending updates, and MangaCon-tracked folders with new chapters
    if let Some(mc_path) = mangacon_database_path {
        if mc_path.is_file() {
            let mc_conn = open_mangacon_readonly(mc_path)?;
            if table_exists(&mc_conn, "mc3_tasks")? {
                let (unix_min, unix_max, dotnet_min, dotnet_max) = recent_task_tick_bounds();
                let mut stmt = mc_conn.prepare(
                    r#"
                    SELECT DISTINCT location
                    FROM mc3_tasks
                    WHERE finished_tick IS NULL
                       OR COALESCE(errors, 0) > 0
                       OR (finished_tick BETWEEN ?1 AND ?2)
                       OR (finished_tick BETWEEN ?3 AND ?4)
                    "#,
                )?;
                let rows = stmt.query_map(
                    params![unix_min, unix_max, dotnet_min, dotnet_max],
                    |row| row.get::<_, String>(0),
                )?;
                for loc in rows {
                    let (manga_loc, _) = split_task_location(&loc?);
                    if !manga_loc.is_empty() {
                        changed_locations.insert(manga_loc);
                    }
                }
            }

            if table_exists(&mc_conn, "mc3_mangas")? {
                let has_volumes = table_exists(&mc_conn, "mc3_volumes")?;
                let has_badges = table_exists(&mc_conn, "mc3_badges")?;
                let mut stmt = mc_conn.prepare("SELECT rowid, uri, location FROM mc3_mangas")?;
                let mangas = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;

                if has_volumes {
                    let mut s1_stmt = mc_conn.prepare(
                        "SELECT DISTINCT m.location FROM mc3_volumes v JOIN mc3_mangas m ON m.rowid = v.mid WHERE v.status = 1",
                    )?;
                    let rows = s1_stmt.query_map([], |row| row.get::<_, String>(0))?;
                    for loc in rows {
                        pending_update_locations.insert(loc?);
                    }
                }
                if has_badges {
                    let mut b_stmt = mc_conn.prepare(
                        "SELECT DISTINCT m.location FROM mc3_badges b JOIN mc3_mangas m ON m.rowid = b.id WHERE b.category = 1 AND COALESCE(b.value, 0) > 0",
                    )?;
                    let rows = b_stmt.query_map([], |row| row.get::<_, String>(0))?;
                    for loc in rows {
                        pending_update_locations.insert(loc?);
                    }
                }

                for (_rowid, uri, location) in mangas {
                    uri_by_location.insert(location.clone(), uri);
                    if changed_locations.contains(&location) {
                        continue;
                    }
                    let manga_dir = bookshelf_root.join(&location);
                    if !manga_dir.is_dir() {
                        continue;
                    }
                    let Some((comic_id, stored_count)) = lib_comics.get(&location) else {
                        if directory_has_non_empty_chapter(&manga_dir) {
                            changed_locations.insert(location);
                        }
                        continue;
                    };

                    // Fast check: list chapter subdirectories and chapter archives of manga_dir
                    let Ok(entries) = fs::read_dir(&manga_dir) else {
                        continue;
                    };
                    let mut disk_chapters = Vec::new();
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().trim().to_string();
                        if name.is_empty()
                            || name.starts_with('.')
                            || crate::bookshelf::is_transient_dir_name(&name)
                        {
                            continue;
                        }
                        let child_path = entry.path();
                        if child_path.is_dir() {
                            disk_chapters.push((name, child_path));
                        } else if is_valid_chapter_archive(&child_path) {
                            let stem = child_path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&name)
                                .to_string();
                            disk_chapters.push((stem, child_path));
                        }
                    }

                    if disk_chapters.len() == *stored_count && *stored_count > 0 {
                        continue;
                    }

                    // Only when disk_chapters.len() != stored_count do we check stored chapter titles in SQLite
                    if library_database_path.is_file() {
                        let known_titles: HashSet<String> =
                            with_library_readonly(library_database_path, |lib_conn| {
                                let mut ch_stmt = lib_conn
                                    .prepare("SELECT title FROM chapters WHERE comic_id = ?1")?;
                                let titles = ch_stmt
                                    .query_map(params![comic_id], |row| row.get::<_, String>(0))?
                                    .filter_map(rusqlite::Result::ok)
                                    .collect();
                                Ok(titles)
                            })?;
                        let mut has_new_nonempty = false;
                        for (sub_name, sub_path) in &disk_chapters {
                            if !known_titles.contains(sub_name)
                                && directory_contains_image(sub_path).unwrap_or(false)
                            {
                                has_new_nonempty = true;
                                break;
                            }
                        }
                        if has_new_nonempty {
                            changed_locations.insert(location);
                        }
                    }
                }
            }
        }
    }

    Ok(MangaConSyncPlan {
        changed_locations,
        pending_update_locations,
        uri_by_location,
    })
}

fn directory_has_non_empty_chapter(manga_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(manga_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && directory_contains_image(&path).unwrap_or(false) {
            return true;
        }
        if is_gap_image_file(&path) || is_valid_chapter_archive(&path) {
            return true;
        }
    }
    false
}

pub(crate) fn backup_database(database_path: &Path) -> Result<PathBuf> {
    if !database_path.is_file() {
        if let Some(parent) = database_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        return Ok(PathBuf::new());
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let file_name = database_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("MangaCon.dat");
    let backup_path = database_path.with_file_name(format!("{file_name}.companion-backup-{stamp}"));
    {
        let src = open_mangacon_readonly(database_path)?;
        let mut dst = Connection::open(&backup_path)?;
        let _ = dst.busy_timeout(Duration::from_millis(MANGACON_SQLITE_BUSY_TIMEOUT_MS));
        let backup = rusqlite::backup::Backup::new(&src, &mut dst)?;
        backup.run_to_completion(4096, Duration::from_millis(0), None)?;
    }
    prune_old_backups(database_path, file_name);
    Ok(backup_path)
}

fn prune_old_backups(database_path: &Path, base_file_name: &str) {
    let Some(parent) = database_path.parent() else {
        return;
    };
    let prefix = format!("{base_file_name}.companion-backup-");
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    let mut backups: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix))
        })
        .collect();
    if backups.len() <= MAX_DATABASE_BACKUPS {
        return;
    }
    backups.sort();
    let remove_count = backups.len().saturating_sub(MAX_DATABASE_BACKUPS);
    for old in backups.into_iter().take(remove_count) {
        let _ = fs::remove_file(old);
    }
}

fn list_badged_update_candidates(connection: &Connection) -> Result<Vec<MangaConUpdateCandidate>> {
    if !table_exists(connection, "mc3_volumes")? || !table_exists(connection, "mc3_mangas")? {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare(
        r#"
        SELECT m.rowid, v.rowid, m.name, m.uri, m.domain, m.location, v.key, v.title
        FROM mc3_volumes v
        JOIN mc3_mangas m ON m.rowid = v.mid
        WHERE v.status = 1
        ORDER BY m.rowid, v.rowid
        "#,
    )?;
    let rows = statement.query_map([], |row| {
        Ok(MangaConUpdateCandidate {
            manga_id: row.get(0)?,
            volume_id: row.get(1)?,
            manga: row.get(2)?,
            uri: row.get(3)?,
            domain: row.get(4)?,
            manga_location: row.get(5)?,
            volume_key: row.get(6)?,
            title: row.get(7)?,
            is_gap: false,
        })
    })?;

    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

fn list_missing_local_chapter_candidates(
    manga_connection: &Connection,
    companion_database_path: &Path,
) -> Result<Vec<MangaConUpdateCandidate>> {
    if !companion_database_path.is_file() {
        return Ok(Vec::new());
    }

    let is_same_conn = manga_connection
        .path()
        .filter(|s| !s.trim().is_empty())
        .is_some_and(|p| crate::domain::same_path(Path::new(p), companion_database_path));
    let owned_companion = if is_same_conn {
        None
    } else {
        Some(open_mangacon_readonly(companion_database_path)?)
    };
    let companion: &Connection = owned_companion.as_ref().unwrap_or(manga_connection);
    if !table_exists(companion, "comics")? || !table_exists(companion, "chapters")? {
        return Ok(Vec::new());
    }

    let has_source_uri = column_exists(companion, "comics", "source_uri")?;
    let select_sql = if has_source_uri {
        r#"
        SELECT id, COALESCE(source_uri, ''), location, local_path
        FROM comics
        WHERE local_path IS NOT NULL
          AND TRIM(local_path) <> ''
          AND scan_status = 'matched'
        ORDER BY id
        "#
    } else {
        r#"
        SELECT id, '', location, local_path
        FROM comics
        WHERE local_path IS NOT NULL
          AND TRIM(local_path) <> ''
          AND scan_status = 'matched'
        ORDER BY id
        "#
    };
    let mut comic_statement = companion.prepare(select_sql)?;
    let comics = comic_statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                PathBuf::from(row.get::<_, String>(3)?),
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    // Also pre-load chapters from companion DB grouped by comic_id for fast in-memory lookup
    let mut chapters_by_comic: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut ch_stmt = companion.prepare("SELECT comic_id, title FROM chapters")?;
        let ch_rows = ch_stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in ch_rows {
            let (cid, title) = row?;
            chapters_by_comic.entry(cid).or_default().push(title);
        }
    }

    let mut candidates = Vec::new();
    for (comic_id, source_uri, location, local_path) in comics {
        let local_titles =
            local_chapter_title_index(&chapters_by_comic, &comic_id, &local_path)?;
        if local_titles.normalized_titles.is_empty() {
            continue;
        }
        let trimmed_source_uri = source_uri.trim();

        let mut volume_statement = manga_connection.prepare(
            r#"
            SELECT m.rowid, v.rowid, m.name, m.uri, m.domain, m.location, v.key, v.title
            FROM mc3_mangas m
            JOIN mc3_volumes v ON v.mid = m.rowid
            WHERE (m.uri = ?1 OR (?2 <> '' AND m.uri = ?2) OR m.location = ?3)
              AND COALESCE(v.status, 0) = 0
            ORDER BY m.rowid, v.rowid
            "#,
        )?;
        let volume_rows = volume_statement.query_map(
            params![comic_id, trimmed_source_uri, location],
            |row| {
                Ok(MangaConUpdateCandidate {
                    manga_id: row.get(0)?,
                    volume_id: row.get(1)?,
                    manga: row.get(2)?,
                    uri: row.get(3)?,
                    domain: row.get(4)?,
                    manga_location: row.get(5)?,
                    volume_key: row.get(6)?,
                    title: row.get(7)?,
                    is_gap: true,
                })
            },
        )?;

        for candidate in volume_rows {
            let candidate = candidate?;
            if !should_check_local_gap(&candidate.title, &local_titles) {
                continue;
            }

            let normalized = normalize_chapter_title_for_gap(&candidate.title);
            if !local_titles.normalized_titles.contains(&normalized) {
                candidates.push(candidate);
            }
        }
    }

    Ok(candidates)
}

#[derive(Debug)]
struct LocalChapterTitleIndex {
    normalized_titles: HashSet<String>,
    has_regular_chapters: bool,
    has_volume_chapters: bool,
}

fn local_chapter_title_index(
    chapters_by_comic: &HashMap<String, Vec<String>>,
    comic_id: &str,
    local_path: &Path,
) -> Result<LocalChapterTitleIndex> {
    if let Some(titles) = chapters_by_comic.get(comic_id) {
        if !titles.is_empty() {
            let mut normalized_titles = HashSet::new();
            let mut has_regular_chapters = false;
            let mut has_volume_chapters = false;
            for title in titles {
                let normalized = normalize_chapter_title_for_gap(title);
                has_regular_chapters |= is_regular_chapter_title(&normalized);
                has_volume_chapters |= is_volume_chapter_title(&normalized);
                normalized_titles.insert(normalized);
            }
            return Ok(LocalChapterTitleIndex {
                normalized_titles,
                has_regular_chapters,
                has_volume_chapters,
            });
        }
    }

    if let Some(index) = local_chapter_title_index_from_directory(local_path)? {
        return Ok(index);
    }

    Ok(LocalChapterTitleIndex {
        normalized_titles: HashSet::new(),
        has_regular_chapters: false,
        has_volume_chapters: false,
    })
}

fn is_valid_chapter_archive(path: &Path) -> bool {
    crate::mangacon::chapter_units::is_valid_chapter_archive(path)
}

fn local_chapter_title_index_from_directory(
    local_path: &Path,
) -> Result<Option<LocalChapterTitleIndex>> {
    if !local_path.is_dir() {
        return Ok(None);
    }

    let mut saw_chapter_entries = false;
    let mut normalized_titles = HashSet::new();
    let mut has_regular_chapters = false;
    let mut has_volume_chapters = false;

    for entry in fs::read_dir(local_path)? {
        let entry = entry?;
        let path = entry.path();
        let raw_name = entry.file_name().to_string_lossy().trim().to_string();
        if raw_name.is_empty()
            || raw_name.starts_with('.')
            || crate::bookshelf::is_transient_dir_name(&raw_name)
        {
            continue;
        }

        let title = if path.is_dir() {
            saw_chapter_entries = true;
            if !directory_contains_image(&path)? {
                continue;
            }
            raw_name
        } else if is_valid_chapter_archive(&path) {
            saw_chapter_entries = true;
            let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            stem.to_string()
        } else {
            continue;
        };

        let normalized = normalize_chapter_title_for_gap(&title);
        has_regular_chapters |= is_regular_chapter_title(&normalized);
        has_volume_chapters |= is_volume_chapter_title(&normalized);
        normalized_titles.insert(normalized);
    }

    if !saw_chapter_entries {
        return Ok(None);
    }

    Ok(Some(LocalChapterTitleIndex {
        normalized_titles,
        has_regular_chapters,
        has_volume_chapters,
    }))
}

pub(crate) fn directory_contains_image(path: &Path) -> Result<bool> {
    let entry_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if crate::bookshelf::is_transient_dir_name(entry_name) {
        return Ok(false);
    }
    if path.is_file() {
        return Ok(is_gap_image_file(path) || is_valid_chapter_archive(path));
    }
    if !path.is_dir() {
        return Ok(false);
    }
    for entry in fs::read_dir(path)? {
        let child = entry?.path();
        if child.is_dir() {
            let child_name = child
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if child_name.starts_with('.') || crate::bookshelf::is_transient_dir_name(child_name) {
                continue;
            }
            if directory_contains_image(&child)? {
                return Ok(true);
            }
        } else if is_gap_image_file(&child) || is_valid_chapter_archive(&child) {
            return Ok(true);
        }
    }

    Ok(false)
}

pub(crate) fn is_gap_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "avif"
            )
        })
        .unwrap_or(false)
}

pub(crate) fn table_exists(connection: &Connection, table_name: &str) -> Result<bool> {
    let count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![table_name],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn append_unique_candidates(
    candidates: &mut Vec<MangaConUpdateCandidate>,
    extra_candidates: Vec<MangaConUpdateCandidate>,
) {
    let mut seen = candidates
        .iter()
        .map(|candidate| (candidate.uri.clone(), candidate.volume_key.clone()))
        .collect::<HashSet<_>>();

    for candidate in extra_candidates {
        let key = (candidate.uri.clone(), candidate.volume_key.clone());
        if seen.insert(key) {
            candidates.push(candidate);
        }
    }
}

fn should_check_local_gap(title: &str, local_titles: &LocalChapterTitleIndex) -> bool {
    let normalized = normalize_chapter_title_for_gap(title);
    if is_regular_chapter_title(&normalized) {
        return true;
    }

    if is_volume_chapter_title(&normalized) {
        return local_titles.has_volume_chapters || !local_titles.has_regular_chapters;
    }

    false
}

fn is_regular_chapter_title(normalized_title: &str) -> bool {
    normalized_title.contains('话')
}

fn is_volume_chapter_title(normalized_title: &str) -> bool {
    normalized_title.contains('卷')
}

pub(crate) fn next_task_order_index(connection: &Connection) -> Result<i64> {
    let max_order = connection.query_row("SELECT MAX(order_index) FROM mc3_tasks", [], |row| {
        row.get::<_, Option<i64>>(0)
    })?;
    Ok(max_order.unwrap_or(0) + 1)
}

fn recent_task_tick_bounds() -> (i64, i64, i64, i64) {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let unix_min = now_secs.saturating_sub(7200);
    let unix_max = now_secs.saturating_add(86400);
    let dotnet_now = 621_355_968_000_000_000_i64.saturating_add(now_secs.saturating_mul(10_000_000));
    let dotnet_min = dotnet_now.saturating_sub(7200 * 10_000_000);
    let dotnet_max = dotnet_now.saturating_add(86400 * 10_000_000);
    (unix_min, unix_max, dotnet_min, dotnet_max)
}

pub(crate) fn column_exists(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    for row in rows {
        if row? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn read_config_value_if_exists(connection: &Connection, key: &str) -> Result<Option<String>> {
    if !table_exists(connection, "mc3_config")? {
        return Ok(None);
    }

    let value = connection
        .query_row(
            "SELECT value FROM mc3_config WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value)
}

fn clear_volume_update_marker(connection: &Connection, volume_id: i64) -> Result<usize> {
    connection
        .execute(
            "UPDATE mc3_volumes SET status = 0 WHERE rowid = ?1 AND status = 1",
            params![volume_id],
        )
        .map_err(Into::into)
}

fn count_unfinished_tasks(connection: &Connection) -> Result<usize> {
    let total: i64 = connection.query_row(
        "SELECT COUNT(*) FROM mc3_tasks WHERE finished_tick IS NULL",
        [],
        |row| row.get(0),
    )?;
    Ok(total as usize)
}

fn list_failed_task_candidates(
    connection: &Connection,
) -> Result<Vec<FailedMangaConTaskCandidate>> {
    let mut statement = connection.prepare(
        r#"
        SELECT rowid, mu, vk, location, errors
        FROM mc3_tasks
        WHERE COALESCE(errors, 0) > 0
        ORDER BY rowid
        "#,
    )?;
    let rows = statement.query_map([], |row| {
        Ok(FailedMangaConTaskCandidate {
            task_id: row.get(0)?,
            uri: row.get(1)?,
            volume_key: row.get(2)?,
            location: row.get(3)?,
            errors: row.get(4)?,
        })
    })?;

    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub(crate) fn sync_badge_value(connection: &Connection, manga_id: i64) -> Result<()> {
    if !table_exists(connection, "mc3_badges")? {
        return Ok(());
    }
    let remaining_updates: i64 = connection.query_row(
        "SELECT COUNT(*) FROM mc3_volumes WHERE mid = ?1 AND status = 1",
        params![manga_id],
        |row| row.get(0),
    )?;

    if remaining_updates > 0 {
        connection.execute(
            "INSERT INTO mc3_badges(category, id, value) VALUES (1, ?1, ?2) ON CONFLICT(category, id) DO UPDATE SET value = excluded.value",
            params![manga_id, remaining_updates],
        )?;
    } else {
        connection.execute(
            "DELETE FROM mc3_badges WHERE category = 1 AND id = ?1",
            params![manga_id],
        )?;
    }

    Ok(())
}

pub(crate) fn enable_continue_last_session_tasks(connection: &Connection) -> Result<()> {
    set_config_value_in_tx(connection, CONTINUE_LAST_SESSION_TASKS_KEY, "1")
}

fn set_config_value_in_tx(connection: &Connection, key: &str, value: &str) -> Result<()> {
    connection.execute(
        "CREATE TABLE IF NOT EXISTS mc3_config(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID",
        [],
    )?;
    connection.execute(
        "INSERT INTO mc3_config(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn create_fixture_db() -> (TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("MangaCon.dat");
        let connection = Connection::open(&path).expect("open");
        connection
            .execute_batch(
                r#"
                CREATE TABLE mc3_config(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
                CREATE TABLE mc3_mangas(uri TEXT PRIMARY KEY, name TEXT NOT NULL, domain TEXT, groups TEXT, location TEXT NOT NULL, status INTEGER, order_tick INTEGER NOT NULL DEFAULT 0, update_tick INTEGER NOT NULL DEFAULT 0);
                CREATE TABLE mc3_volumes(mid INTEGER NOT NULL, key TEXT NOT NULL, title TEXT NOT NULL, status INTEGER, PRIMARY KEY(mid, key));
                CREATE TABLE mc3_tasks(mu TEXT NOT NULL, domain TEXT, vk TEXT NOT NULL, location TEXT NOT NULL, extra TEXT, errors INTEGER, order_index INTEGER, finished_tick INTEGER);
                CREATE TABLE mc3_badges(category INTEGER NOT NULL, id INTEGER NOT NULL, value INTEGER NOT NULL, PRIMARY KEY(category, id)) WITHOUT ROWID;
                INSERT INTO mc3_config(key, value) VALUES ('continue_last_session_tasks', '0');
                INSERT INTO mc3_config(key, value) VALUES ('webp_to_png', '1');
                "#,
            )
            .expect("schema");
        (temp, path)
    }

    #[test]
    fn queues_badged_volumes_and_clears_update_markers() {
        let (_temp, path) = create_fixture_db();
        let connection = Connection::open(&path).expect("open");
        connection
            .execute(
                "INSERT INTO mc3_mangas(rowid, uri, name, domain, location, status) VALUES (19, 'cp:kongming', '派对浪客诸葛孔明', NULL, '派对浪客诸葛孔明', 2)",
                [],
            )
            .expect("manga");
        connection
            .execute(
                "INSERT INTO mc3_volumes(rowid, mid, key, title, status) VALUES (43560, 19, 'uuid-225', '第225话', 1)",
                [],
            )
            .expect("volume");
        connection
            .execute("INSERT INTO mc3_badges(category, id, value) VALUES (1, 19, 1)", [])
            .expect("badge");
        drop(connection);

        let result = queue_all_badged_updates(&path, None).expect("queue");
        assert_eq!(result.total_updates, 1);
        assert_eq!(result.queued, 1);
        assert_eq!(result.cleared_update_markers, 1);
        assert_eq!(result.affected_locations, vec!["派对浪客诸葛孔明"]);

        let overview =
            read_mangacon_overview(Some(&path.to_string_lossy()), None, None, false).expect("overview");
        assert!(overview.pending_updates.is_empty());
        assert_eq!(overview.task_status.active_tasks, 1);
        assert_eq!(overview.task_status.continue_last_session_tasks, Some(true));
    }

    #[test]
    fn toggles_webp_to_png_config() {
        let (_temp, path) = create_fixture_db();
        set_mangacon_webp_to_png(&path, false).expect("disable webp_to_png");
        let overview =
            read_mangacon_overview(Some(&path.to_string_lossy()), None, None, false).expect("overview");
        assert!(!overview.webp_to_png);

        set_mangacon_webp_to_png(&path, true).expect("enable webp_to_png");
        let overview2 =
            read_mangacon_overview(Some(&path.to_string_lossy()), None, None, false).expect("overview2");
        assert!(overview2.webp_to_png);
    }

    #[test]
    fn imports_parsed_manga_and_queues_selected_chapters() {
        let (_temp, path) = create_fixture_db();
        let req = ImportMangaConUrlRequest {
            uri: "cp:duotianshijiangzuobudaowa".to_string(),
            name: "堕天使酱做不到哇".to_string(),
            domain: None,
            location: None,
            authors: vec!["作者甲".to_string()],
            finished: Some(false),
            cover_url: None,
            canonical_url: Some("https://www.copy4000.com/comic/duotianshijiangzuobudaowa".to_string()),
            sections: vec![ImportMangaConSectionInput {
                name: None,
                volumes: vec![
                    ImportMangaConVolumeInput {
                        key: "ch-1".to_string(),
                        title: "第01话".to_string(),
                    },
                    ImportMangaConVolumeInput {
                        key: "ch-2".to_string(),
                        title: "第02话".to_string(),
                    },
                ],
            }],
            selected_volume_keys: vec!["ch-2".to_string()],
            add_to_favorites: true,
            prefer_native_webp: Some(true),
            library_database_path: None,
            favorite_in_library: None,
            collection_id: None,
            tags: None,
            skip_backup: None,
        };

        let result = import_parsed_manga_and_queue(&path, req).expect("import");
        assert!(result.added_to_favorites);
        assert!(result.manga_id.is_some());
        assert_eq!(result.total_volumes_saved, 2);
        assert_eq!(result.queued, 1);
        assert_eq!(result.tasks[0].location, "堕天使酱做不到哇\\第02话");

        let overview =
            read_mangacon_overview(Some(&path.to_string_lossy()), None, None, false).expect("overview");
        assert_eq!(overview.total_tracked_mangas, 1);
        assert_eq!(overview.task_status.active_tasks, 1);
        assert!(!overview.webp_to_png);
    }

    #[test]
    fn remote_manga_check_result_marks_new_chapters_and_badges() {
        let (_temp, path) = create_fixture_db();
        let connection = Connection::open(&path).expect("open");
        connection
            .execute(
                "INSERT INTO mc3_mangas(rowid, uri, name, domain, location, status, update_tick) VALUES (42, 'mhg:55913', '魔法少女的魔女裁判', NULL, '魔法少女的魔女裁判', 2, 100)",
                [],
            )
            .expect("manga");
        connection
            .execute(
                "INSERT INTO mc3_volumes(rowid, mid, key, title, status) VALUES (1, 42, '101', '第01话', 0)",
                [],
            )
            .expect("vol 1");
        drop(connection);

        let candidate = RemoteCheckCandidate {
            manga_id: 42,
            uri: "mhg:55913".to_string(),
            name: "魔法少女的魔女裁判".to_string(),
            domain: None,
            location: "魔法少女的魔女裁判".to_string(),
            existing_titles: vec!["第01话".to_string()],
        };
        let parsed = crate::mangacon::parser::ParsedMangaUrlResult {
            uri: "mhg:55913".to_string(),
            source_key: "mhg".to_string(),
            source_label: "漫画柜".to_string(),
            manga_key: "55913".to_string(),
            domain: None,
            canonical_url: "https://www.manhuagui.com/comic/55913/".to_string(),
            name: "魔法少女的魔女裁判".to_string(),
            aliases: vec![],
            location: "魔法少女的魔女裁判".to_string(),
            authors: vec![],
            finished: Some(false),
            cover_url: None,
            cover_data_url: None,
            last_update: None,
            already_in_favorites: true,
            existing_manga_id: Some(42),
            total_chapters: 2,
            downloaded_chapters: 0,
            sections: vec![crate::mangacon::parser::ParsedMangaSection {
                name: None,
                volumes: vec![
                    crate::mangacon::parser::ParsedMangaVolume {
                        key: "101".to_string(),
                        title: "第01话".to_string(),
                        already_downloaded: false,
                        already_queued: false,
                    },
                    crate::mangacon::parser::ParsedMangaVolume {
                        key: "102".to_string(),
                        title: "第02话".to_string(),
                        already_downloaded: false,
                        already_queued: false,
                    },
                ],
            }],
            dedupe_match: None,
            similar_matches: vec![],
        };

        let newly_found = apply_remote_manga_check_result(&path, "", &candidate, &parsed)
            .expect("apply remote check");
        assert_eq!(newly_found, 1);

        let overview =
            read_mangacon_overview(Some(&path.to_string_lossy()), None, None, false).expect("overview");
        assert_eq!(overview.pending_updates.len(), 1);
        assert_eq!(overview.pending_updates[0].chapter_title, "第02话");
        assert!(overview.max_update_tick > 100);
    }

    #[test]
    fn disambiguates_duplicate_chapter_titles_on_import() {
        let (_temp, path) = create_fixture_db();
        let req = ImportMangaConUrlRequest {
            uri: "mhg:99999".to_string(),
            name: "测试短篇集".to_string(),
            domain: None,
            location: Some("自定义目录名".to_string()),
            authors: vec![],
            finished: Some(false),
            cover_url: None,
            canonical_url: None,
            sections: vec![ImportMangaConSectionInput {
                name: Some("短篇".to_string()),
                volumes: vec![
                    ImportMangaConVolumeInput {
                        key: "v1".to_string(),
                        title: "短篇".to_string(),
                    },
                    ImportMangaConVolumeInput {
                        key: "v2".to_string(),
                        title: "短篇".to_string(),
                    },
                ],
            }],
            selected_volume_keys: vec!["v1".to_string(), "v2".to_string()],
            add_to_favorites: true,
            prefer_native_webp: Some(false),
            library_database_path: None,
            favorite_in_library: None,
            collection_id: None,
            tags: None,
            skip_backup: None,
        };

        let result = import_parsed_manga_and_queue(&path, req).expect("import");
        assert_eq!(result.location, "自定义目录名");
        assert_eq!(result.queued, 2);
        assert_eq!(result.tasks[0].location, "自定义目录名\\短篇");
        assert_eq!(result.tasks[1].location, "自定义目录名\\短篇 (2)");
    }

    #[test]
    fn auto_queue_pending_updates_enqueues_new_chapters_after_check() {
        let (_temp, path) = create_fixture_db();
        let connection = Connection::open(&path).expect("open");
        connection
            .execute(
                "INSERT INTO mc3_mangas(rowid, uri, name, domain, location, status) VALUES (88, 'mhg:55913', '魔法少女的魔女裁判', NULL, '魔法少女的魔女裁判', 2)",
                [],
            )
            .expect("manga");
        connection
            .execute(
                "INSERT INTO mc3_volumes(rowid, mid, key, title, status) VALUES (1, 88, '101', '第01话', 0), (2, 88, '102', '第02话', 1)",
                [],
            )
            .expect("volumes");
        connection
            .execute("INSERT INTO mc3_badges(category, id, value) VALUES (1, 88, 1)", [])
            .expect("badge");
        drop(connection);

        let (queued, unfinished) =
            auto_queue_pending_updates_and_check_unfinished(&path).expect("auto queue");
        assert_eq!(queued, 1);
        assert_eq!(unfinished, 1);

        let overview =
            read_mangacon_overview(Some(&path.to_string_lossy()), None, None, false).expect("overview");
        assert!(overview.pending_updates.is_empty());
        assert_eq!(overview.task_status.active_tasks, 1);
    }

    #[test]
    fn requeues_failed_tasks_after_another_chapter_succeeds_with_retry_cap() {
        let (_temp, path) = create_fixture_db();
        let connection = Connection::open(&path).expect("open");
        connection
            .execute(
                "INSERT INTO mc3_tasks(rowid, mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES
                 (1, 'mhg:55913', NULL, '101', '魔法少女\\第01话', NULL, 2, NULL, 1000),
                 (2, 'mhg:55913', NULL, '102', '魔法少女\\第02话', NULL, 0, NULL, 1005)",
                [],
            )
            .expect("insert tasks");
        drop(connection);

        let mut retry_counts = HashMap::new();
        let requeued =
            requeue_failed_tasks_after_other_success(&path, Some("mhg"), &mut retry_counts, 2)
                .expect("requeue 1");
        assert_eq!(requeued, 1);
        assert_eq!(retry_counts.get(&1), Some(&1));

        let overview =
            read_mangacon_overview(Some(&path.to_string_lossy()), None, None, false).expect("overview");
        assert_eq!(overview.task_status.active_tasks, 1);
        assert_eq!(overview.task_status.failed_tasks, 0);

        // Simulate task 1 failing again and another task succeeding
        let task1 = PendingNativeTaskRow {
            task_id: 1,
            uri: "mhg:55913".to_string(),
            domain: None,
            volume_key: "101".to_string(),
            location: "魔法少女\\第01话".to_string(),
            extra: None,
        };
        complete_native_task(&path, &task1, 1).expect("fail task 1 again");
        let requeued2 =
            requeue_failed_tasks_after_other_success(&path, Some("mhg"), &mut retry_counts, 2)
                .expect("requeue 2");
        assert_eq!(requeued2, 1);
        assert_eq!(retry_counts.get(&1), Some(&2));

        // Simulate task 1 failing a 3rd time: now retry_counts == max_retries_per_task (2), so it stops auto-retrying
        complete_native_task(&path, &task1, 1).expect("fail task 1 third time");
        let requeued3 =
            requeue_failed_tasks_after_other_success(&path, Some("mhg"), &mut retry_counts, 2)
                .expect("requeue 3");
        assert_eq!(requeued3, 0);
    }

    #[test]
    fn per_source_isolation_bypasses_blocked_source_and_scopes_auto_requeue() {
        let (_temp, path) = create_fixture_db();
        let connection = Connection::open(&path).expect("open");
        connection
            .execute(
                "INSERT INTO mc3_tasks(rowid, mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES
                 (1, 'mhg:38140', NULL, '267', '桃源暗鬼\\第267话', NULL, 1, NULL, 1000),
                 (2, 'mhg:38140', NULL, '266', '桃源暗鬼\\第266话', NULL, NULL, 10, NULL),
                 (3, 'mhg:38033', NULL, '50', '這樣子就可以\\第50话', NULL, NULL, 11, NULL),
                 (4, 'cp:taoyuan', NULL, '268', '桃源暗鬼CP\\第268话', NULL, NULL, 99, NULL)",
                [],
            )
            .expect("insert tasks");
        drop(connection);

        // Without exclusion, head-of-line task is mhg:38140 (task 2)
        let empty = HashSet::new();
        let first = read_next_pending_native_task(&path, &empty)
            .expect("read")
            .expect("some")
            .0;
        assert_eq!(first.task_id, 2);

        // When mhg circuit breaker trips, head-of-line mhg tasks are bypassed and cp task 4 runs immediately
        let mut skipped = HashSet::new();
        skipped.insert("mhg".to_string());
        let (runnable, excluded) = count_unfinished_tasks_by_exclusion(&path, &skipped);
        assert_eq!(runnable, 1);
        assert_eq!(excluded, 2);

        let bypassed = read_next_pending_native_task(&path, &skipped)
            .expect("read bypassed")
            .expect("some cp")
            .0;
        assert_eq!(bypassed.task_id, 4);
        assert_eq!(bypassed.uri, "cp:taoyuan");

        // When a cp task succeeds, it must NOT auto-requeue failed mhg task 1
        let mut retry_counts = HashMap::new();
        let cross_requeued =
            requeue_failed_tasks_after_other_success(&path, Some("cp"), &mut retry_counts, 3)
                .expect("cross requeue");
        assert_eq!(cross_requeued, 0);

        // When an mhg task succeeds later, failed mhg task 1 IS auto-requeued
        let same_requeued =
            requeue_failed_tasks_after_other_success(&path, Some("mhg"), &mut retry_counts, 3)
                .expect("same requeue");
        assert_eq!(same_requeued, 1);
    }

    #[test]
    fn sync_mangacon_metadata_enriches_local_comics_with_uri_status_and_author() {
        let (temp, mc_path) = create_fixture_db();
        let mc_conn = Connection::open(&mc_path).expect("open mc");
        mc_conn
            .execute_batch(
                r#"
                CREATE TABLE mc3_tag_names(name TEXT NOT NULL UNIQUE);
                CREATE TABLE mc3_tags(mid INTEGER NOT NULL, tid INTEGER NOT NULL, PRIMARY KEY(mid, tid));
                INSERT INTO mc3_mangas(rowid, uri, name, domain, location, status)
                VALUES (11, 'cp:ruoshijie', '若世界處於黑夜', NULL, '若世界處於黑夜', 1);
                INSERT INTO mc3_tag_names(rowid, name) VALUES (5, 'むちまろ');
                INSERT INTO mc3_tags(mid, tid) VALUES (11, 5);
                "#,
            )
            .expect("seed mc");
        drop(mc_conn);

        let lib_path = temp.path().join("manga-library.sqlite");
        let lib_db = crate::db::LibraryDatabase::open(&lib_path).expect("open lib");
        lib_db.migrate().expect("migrate");
        let mut comic = crate::domain::Comic::from_local_directory(
            "若世界處於黑夜".to_string(),
            temp.path().join("若世界處於黑夜"),
        );
        comic.author = None;
        lib_db.upsert_comic(&comic).expect("upsert comic");
        drop(lib_db);

        let updated_count =
            sync_mangacon_metadata_to_library(&mc_path, &lib_path).expect("sync metadata");
        assert_eq!(updated_count, 1);

        let lib_db = crate::db::LibraryDatabase::open(&lib_path).expect("reopen lib");
        let fetched = lib_db.get_comic(&comic.id).expect("get").expect("comic");
        assert_eq!(fetched.source_uri.as_deref(), Some("cp:ruoshijie"));
        assert_eq!(
            fetched.series_status,
            Some(crate::domain::SeriesStatus::Completed)
        );
        assert_eq!(fetched.author.as_deref(), Some("むちまろ"));

        let second_pass =
            sync_mangacon_metadata_to_library(&mc_path, &lib_path).expect("idempotent sync");
        assert_eq!(second_pass, 0);
    }

    #[test]
    fn read_task_status_excludes_stale_historical_tasks_from_affected_locations() {
        let (_temp, path) = create_fixture_db();
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_secs() as i64;
        let stale_secs = now_secs - 86_400;

        let connection = Connection::open(&path).expect("open");
        connection
            .execute(
                "INSERT INTO mc3_tasks(rowid, mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES
                 (1, 'cp:old', NULL, 'v1', '旧漫画\\第01话', NULL, 0, NULL, ?1),
                 (2, 'cp:recent', NULL, 'v2', '刚下完漫画\\第02话', NULL, 0, NULL, ?2),
                 (3, 'cp:active', NULL, 'v3', '下载中漫画\\第03话', NULL, NULL, 1, NULL)",
                params![stale_secs, now_secs],
            )
            .expect("insert tasks");
        drop(connection);

        let status = read_task_status(&path).expect("status");
        assert_eq!(status.total_tasks, 3);
        assert!(status.affected_locations.contains(&"刚下完漫画".to_string()));
        assert!(status.affected_locations.contains(&"下载中漫画".to_string()));
        assert!(
            !status.affected_locations.contains(&"旧漫画".to_string()),
            "ancient completed tasks should not pollute affected_locations"
        );
    }

    #[test]
    fn imports_on_brand_new_nonexistent_database_without_crash() {
        let temp = tempfile::tempdir().expect("tempdir");
        let fresh_db_path = temp.path().join("fresh_dir").join("MangaCon.dat");
        assert!(!fresh_db_path.exists());

        let req = ImportMangaConUrlRequest {
            uri: "cp:brandnew".to_string(),
            name: "全新环境导入测试".to_string(),
            domain: None,
            location: None,
            authors: vec!["新作者".to_string()],
            finished: Some(false),
            cover_url: None,
            canonical_url: None,
            sections: vec![ImportMangaConSectionInput {
                name: None,
                volumes: vec![ImportMangaConVolumeInput {
                    key: "ch-1".to_string(),
                    title: "第01话".to_string(),
                }],
            }],
            selected_volume_keys: vec!["ch-1".to_string()],
            add_to_favorites: true,
            prefer_native_webp: Some(true),
            library_database_path: None,
            favorite_in_library: None,
            collection_id: None,
            tags: None,
            skip_backup: None,
        };

        let result = import_parsed_manga_and_queue(&fresh_db_path, req)
            .expect("import must bootstrap fresh MangaCon.dat cleanly");
        assert!(fresh_db_path.is_file());
        assert_eq!(result.queued, 1);
        assert!(result.backup_path.is_empty());
    }

    #[test]
    fn dual_db_import_creates_unstarred_imported_comic_and_promotes_on_first_chapter() {
        let temp = tempfile::tempdir().expect("tempdir");
        let shelf_root = temp.path().join("shelf");
        fs::create_dir_all(&shelf_root).expect("shelf");
        let mc_db = temp.path().join("MangaCon.dat");
        let lib_db = shelf_root.join(".manga-library").join("manga-library.sqlite");

        // Configure download_folder inside MangaCon.dat -> temp shelf_root
        {
            let conn = open_mangacon_write(&mc_db).expect("open mc");
            set_config_value_in_tx(&conn, DOWNLOAD_FOLDER_KEY, &shelf_root.to_string_lossy())
                .expect("set dl folder");
        }
        // Create a custom collection in library DB
        let collection_id = {
            let db = crate::db::LibraryDatabase::open(&lib_db).expect("open lib");
            db.migrate().expect("migrate");
            db.create_collection("待看新漫").expect("col").id
        };

        let req = ImportMangaConUrlRequest {
            uri: "cp:newdiscovery".to_string(),
            name: "异世界新发现".to_string(),
            domain: None,
            location: None,
            authors: vec!["山田太郎".to_string()],
            finished: Some(false),
            cover_url: None,
            canonical_url: None,
            sections: vec![ImportMangaConSectionInput {
                name: Some("话".to_string()),
                volumes: vec![ImportMangaConVolumeInput {
                    key: "k1".to_string(),
                    title: "第01话".to_string(),
                }],
            }],
            selected_volume_keys: vec!["k1".to_string()],
            add_to_favorites: true,
            prefer_native_webp: Some(true),
            library_database_path: Some(lib_db.to_string_lossy().into_owned()),
            favorite_in_library: Some(false),
            collection_id: Some(collection_id.clone()),
            tags: Some(vec!["奇幻".to_string()]),
            skip_backup: Some(true),
        };

        let res = import_parsed_manga_and_queue(&mc_db, req).expect("import");
        let comic_id = res.library_comic_id.expect("comic id created");

        // Verify comic exists immediately as ScanStatus::Imported, NOT starred, in collection
        let db = crate::db::LibraryDatabase::open(&lib_db).expect("reopen");
        let comic = db.get_comic(&comic_id).expect("get").expect("present");
        assert_eq!(comic.scan_status, crate::domain::ScanStatus::Imported);
        assert!(!comic.favorited, "one-click import must NOT auto-star comic");
        assert_eq!(comic.author.as_deref(), Some("山田太郎"));
        assert_eq!(comic.source_uri.as_deref(), Some("cp:newdiscovery"));
        assert!(comic.collection_ids.contains(&collection_id));

        // Running a full scan before Chapter 1 finishes MUST NOT mark it Missing
        let scan1 = crate::library::scan_library_with_progress(
            &shelf_root,
            Some(&lib_db),
            &[] as &[&Path],
            |_| true,
        )
        .expect("scan 1");
        assert_eq!(scan1.missing, 0);
        let after_scan1 = db.get_comic(&comic_id).expect("get1").expect("still there");
        assert_eq!(after_scan1.scan_status, crate::domain::ScanStatus::Imported);

        // Once Chapter 1 images land, scan promotes Imported -> Matched cleanly
        let ch1_dir = shelf_root.join("异世界新发现").join("第01话");
        fs::create_dir_all(&ch1_dir).expect("ch1");
        fs::write(ch1_dir.join("0001.jpg"), b"\xFF\xD8\xFF\xE0fake").expect("img");

        let _scan2 = crate::library::scan_library_with_progress(
            &shelf_root,
            Some(&lib_db),
            &[] as &[&Path],
            |_| true,
        )
        .expect("scan 2");
        let after_scan2 = db.get_comic(&comic_id).expect("get2").expect("promoted");
        assert_eq!(after_scan2.scan_status, crate::domain::ScanStatus::Matched);
        assert_eq!(after_scan2.chapter_count, 1);
        assert!(!after_scan2.favorited);
    }

    #[test]
    fn select_discover_volume_keys_includes_tankobons_and_skips_downloaded() {
        use crate::mangacon::parser::{ParsedMangaSection, ParsedMangaVolume};
        let sections = vec![
            ParsedMangaSection {
                name: Some("话".to_string()),
                volumes: vec![
                    ParsedMangaVolume {
                        key: "c1".to_string(),
                        title: "第01话".to_string(),
                        already_downloaded: true,
                        already_queued: false,
                    },
                    ParsedMangaVolume {
                        key: "c2".to_string(),
                        title: "第02话".to_string(),
                        already_downloaded: false,
                        already_queued: false,
                    },
                ],
            },
            ParsedMangaSection {
                name: Some("单行本".to_string()),
                volumes: vec![ParsedMangaVolume {
                    key: "v1".to_string(),
                    title: "第01卷".to_string(),
                    already_downloaded: false,
                    already_queued: false,
                }],
            },
        ];

        let all = select_discover_volume_keys(&sections, Some("all"));
        assert_eq!(all, vec!["c2", "v1"], "tankobon volumes must NOT be skipped");

        let track_only = select_discover_volume_keys(&sections, Some("track_only"));
        assert!(track_only.is_empty());
    }

    #[test]
    fn cancels_and_prioritizes_active_download_tasks() {
        let (_temp, path) = create_fixture_db();
        let conn = Connection::open(&path).expect("open");
        conn.execute(
            "INSERT INTO mc3_tasks(rowid, mu, vk, location, order_index, finished_tick) VALUES (1, 'cp:a', 'v1', '漫画A\\第01话', 10, NULL)",
            [],
        )
        .expect("t1");
        conn.execute(
            "INSERT INTO mc3_tasks(rowid, mu, vk, location, order_index, finished_tick) VALUES (2, 'cp:b', 'v1', '漫画B\\第01话', 20, NULL)",
            [],
        )
        .expect("t2");
        conn.execute(
            "INSERT INTO mc3_tasks(rowid, mu, vk, location, order_index, finished_tick) VALUES (3, 'cp:b', 'v2', '漫画B\\第02话', 30, NULL)",
            [],
        )
        .expect("t3");
        drop(conn);

        let moved = prioritize_mangacon_manga(&path, "cp:b").expect("prioritize");
        assert_eq!(moved, 2);

        let conn = Connection::open(&path).expect("reopen");
        let first_mu: String = conn
            .query_row(
                "SELECT mu FROM mc3_tasks WHERE finished_tick IS NULL ORDER BY order_index ASC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .expect("first");
        assert_eq!(first_mu, "cp:b");
        drop(conn);

        let cancelled = cancel_mangacon_tasks(&path, Some(vec![2]), None).expect("cancel id");
        assert_eq!(cancelled.cancelled, 1);

        let cancelled_uri =
            cancel_mangacon_tasks(&path, None, Some("cp:a".to_string())).expect("cancel uri");
        assert_eq!(cancelled_uri.cancelled, 1);
        assert_eq!(cancelled_uri.affected_locations, vec!["漫画A"]);
    }

    #[test]
    fn remove_mangacon_comic_tracking_clears_all_badge_categories() {
        let (_temp, path) = create_fixture_db();
        let conn = Connection::open(&path).expect("open");
        conn.execute(
            "INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (101, 'cp:target', '目标漫', '目标漫', 2)",
            [],
        )
        .expect("insert target manga");
        conn.execute(
            "INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (102, 'cp:keep', '保留漫', '保留漫', 2)",
            [],
        )
        .expect("insert keep manga");
        conn.execute(
            "INSERT INTO mc3_badges(category, id, value) VALUES (0, 101, 1), (1, 101, 5), (1, 102, 2)",
            [],
        )
        .expect("insert badges");
        drop(conn);

        let (removed, _) =
            remove_mangacon_comic_tracking(&path, Some("cp:target"), Some("目标漫"))
                .expect("remove tracking");
        assert_eq!(removed, 1);

        let conn = Connection::open(&path).expect("reopen");
        let target_badges: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mc3_badges WHERE id = 101",
                [],
                |r| r.get(0),
            )
            .expect("target badges");
        let keep_badges: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mc3_badges WHERE id = 102",
                [],
                |r| r.get(0),
            )
            .expect("keep badges");
        assert_eq!(
            target_badges, 0,
            "both category=0 and category=1 badges for removed manga must be deleted"
        );
        assert_eq!(keep_badges, 1, "unrelated manga badge must remain");
    }

    #[test]
    fn directory_contains_image_and_gap_index_ignore_downloading_dirs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let manga_dir = temp.path().join("测试漫画");
        let downloading_ch = manga_dir.join("第02话.downloading");
        let tmp_ch = manga_dir.join(".tmp-chapter-1");
        let done_ch = manga_dir.join("第01话");

        fs::create_dir_all(&downloading_ch).expect("mkdir dl");
        fs::create_dir_all(&tmp_ch).expect("mkdir tmp");
        fs::write(downloading_ch.join("0001.jpg"), b"img").expect("write dl img");
        fs::write(tmp_ch.join("0001.jpg"), b"img").expect("write tmp img");

        assert!(
            !directory_contains_image(&downloading_ch).expect("dl check"),
            ".downloading directory must not count as having completed images"
        );
        assert!(
            !directory_contains_image(&manga_dir).expect("manga check"),
            "manga directory with only .downloading/.tmp-* subdirs must not count as having images"
        );
        assert!(
            local_chapter_title_index_from_directory(&manga_dir)
                .expect("gap index")
                .is_none()
        );

        fs::create_dir_all(&done_ch).expect("mkdir done");
        fs::write(done_ch.join("0001.jpg"), b"img").expect("write done img");

        assert!(directory_contains_image(&done_ch).expect("done check"));
        assert!(directory_contains_image(&manga_dir).expect("manga with done check"));
        let idx = local_chapter_title_index_from_directory(&manga_dir)
            .expect("gap index after done")
            .expect("some index");
        assert_eq!(idx.normalized_titles.len(), 1);
        assert!(idx
            .normalized_titles
            .contains(&normalize_chapter_title_for_gap("第01话")));
    }

    #[test]
    fn cancel_tasks_and_remove_tracking_clean_up_downloading_dirs_and_empty_shells() {
        let (temp, path) = create_fixture_db();
        let download_root = temp.path().join("shelf");
        fs::create_dir_all(&download_root).expect("mkdir shelf");

        let conn = Connection::open(&path).expect("open");
        conn.execute(
            "INSERT OR REPLACE INTO mc3_config(key, value) VALUES ('download_folder', ?1)",
            params![download_root.to_string_lossy().as_ref()],
        )
        .expect("set download folder");
        conn.execute(
            "INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (201, 'cp:shell', '空壳新漫', '空壳新漫', 2)",
            [],
        )
        .expect("insert shell manga");
        conn.execute(
            "INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (202, 'cp:existing', '已有旧漫', '已有旧漫', 2)",
            [],
        )
        .expect("insert existing manga");
        conn.execute(
            "INSERT INTO mc3_tasks(rowid, mu, vk, location, order_index, finished_tick) VALUES (11, 'cp:shell', 'v1', '空壳新漫\\第01话', 1, NULL)",
            [],
        )
        .expect("insert t11");
        conn.execute(
            "INSERT INTO mc3_tasks(rowid, mu, vk, location, order_index, finished_tick) VALUES (12, 'cp:existing', 'v2', '已有旧漫\\第02话', 2, NULL)",
            [],
        )
        .expect("insert t12");
        drop(conn);

        // Seed `.downloading` staging dirs + one real completed chapter in 已有旧漫
        let shell_dl = download_root.join("空壳新漫").join("第01话.downloading");
        let existing_done = download_root.join("已有旧漫").join("第01话");
        let existing_dl2 = download_root.join("已有旧漫").join("第02话.downloading");
        let existing_dl3 = download_root.join("已有旧漫").join("第03话.downloading");
        for dir in [&shell_dl, &existing_done, &existing_dl2, &existing_dl3] {
            fs::create_dir_all(dir).expect("mkdir");
            fs::write(dir.join("0001.jpg"), b"img").expect("img");
        }

        // Verify cancellation_targets_task, is_task_still_unfinished, and has_mangacon_comic_tracking
        assert!(cancellation_targets_task(&path, 11, Some(&[11]), None));
        assert!(!cancellation_targets_task(&path, 12, Some(&[11]), None));
        assert!(cancellation_targets_task(&path, 11, None, Some("CP:SHELL")));
        assert!(is_task_still_unfinished(&path, 11));
        assert!(has_mangacon_comic_tracking(&path, Some("cp:shell"), None));
        assert!(has_mangacon_comic_tracking(&path, None, Some("已有旧漫")));
        assert!(!has_mangacon_comic_tracking(&path, None, Some("不存在漫")));

        // 1. Cancel task 11 (only `.downloading` inside 空壳新漫): removes `.downloading` AND empty shell
        let cancel_res = cancel_mangacon_tasks(&path, Some(vec![11]), None).expect("cancel 11");
        assert_eq!(cancel_res.cancelled, 1);
        assert!(!is_task_still_unfinished(&path, 11));
        assert!(
            !shell_dl.exists(),
            "cancelled task .downloading directory must be deleted"
        );
        assert!(
            !download_root.join("空壳新漫").exists(),
            "empty shell manga directory left after deleting .downloading must be removed"
        );

        // 2. Cancel task 12 inside 已有旧漫: removes 第02话.downloading, preserves completed 第01话 and untracked 第03话.downloading
        let cancel_12 = cancel_mangacon_tasks(&path, None, Some("cp:existing".to_string()))
            .expect("cancel existing");
        assert_eq!(cancel_12.cancelled, 1);
        assert!(!existing_dl2.exists(), "cancelled task .downloading must be removed");
        assert!(existing_done.join("0001.jpg").is_file(), "completed chapter must stay intact");
        assert!(existing_dl3.exists(), "unrelated .downloading stays until tracking removal");

        // 3. Removing comic tracking sweeps ALL remaining `*.downloading` under 已有旧漫 while keeping completed 第01话
        let (removed, _) =
            remove_mangacon_comic_tracking(&path, Some("cp:existing"), Some("已有旧漫"))
                .expect("remove tracking");
        assert_eq!(removed, 1);
        assert!(
            !existing_dl3.exists(),
            "remove_mangacon_comic_tracking must sweep all *.downloading subdirs under manga dir"
        );
        assert!(
            existing_done.join("0001.jpg").is_file(),
            "completed chapter must NOT be deleted by tracking removal alone"
        );
    }

    #[test]
    fn update_policy_persists_auto_pack_cbz_and_archive_chapters_count_as_downloaded() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mc_db = temp.path().join("MangaCon.dat");
        {
            let _conn = open_mangacon_write(&mc_db).expect("create mc db");
        }
        let mc_str = mc_db.to_string_lossy().into_owned();

        // Default auto_pack_cbz must be false
        let initial = get_mangacon_update_policy(Some(&mc_str)).expect("get initial");
        assert!(!initial.auto_pack_cbz);

        // Persist auto_pack_cbz = true
        let enabled = set_mangacon_update_policy(Some(&mc_str), false, true, Some(true))
            .expect("enable auto_pack_cbz");
        assert!(enabled.auto_pack_cbz);
        assert!(get_mangacon_update_policy(Some(&mc_str)).unwrap().auto_pack_cbz);

        // Omitting auto_pack_cbz preserves existing persisted value
        let preserved = set_mangacon_update_policy(Some(&mc_str), false, false, None)
            .expect("preserve auto_pack_cbz");
        assert!(preserved.auto_pack_cbz);
        assert!(!preserved.skip_tankobon_auto_update);

        // Archive chapter files (.cbz/.zip/.rar/.cbr/.7z/.cb7/.epub) must be recognized as completed local chapters
        let manga_dir = temp.path().join("归档测试漫");
        fs::create_dir_all(&manga_dir).expect("mkdir");
        let valid_png = b"\x89PNG\r\n\x1a\n0000000000000001";
        crate::mangacon::chapter_units::write_test_zip_archive(
            &manga_dir.join("第01话.cbz"),
            &[("0001.png", valid_png)],
        );
        crate::mangacon::chapter_units::write_test_zip_archive(
            &manga_dir.join("第02话.zip"),
            &[("0001.png", valid_png)],
        );
        crate::mangacon::chapter_units::write_test_zip_archive(
            &manga_dir.join("第03话.epub"),
            &[("OEBPS/0001.png", valid_png)],
        );
        fs::write(manga_dir.join("第04话.7z"), b"7z\xbc\xaf\x27\x1c\x00\x04").expect("7z");
        fs::write(manga_dir.join("第05话.cb7"), b"7z\xbc\xaf\x27\x1c\x00\x04").expect("cb7");
        fs::write(manga_dir.join("第06话.rar"), b"Rar!\x1a\x07\x00").expect("rar");
        fs::write(manga_dir.join("第07话.cbr"), b"Rar!\x1a\x07\x00").expect("cbr");
        // Transient temp CBZ and truncated/corrupt CBZ must NOT count
        fs::write(manga_dir.join("第08话.cbz.tmp-123-1"), b"tmp").expect("tmp cbz");
        fs::write(manga_dir.join("第09话.cbz"), b"PK\x03\x04truncated").expect("bad cbz");

        assert!(directory_contains_image(&manga_dir).expect("dir contains archive"));
        assert!(directory_has_non_empty_chapter(&manga_dir));
        assert!(directory_contains_image(&manga_dir.join("第01话.cbz")).expect("file archive"));
        assert!(!directory_contains_image(&manga_dir.join("第08话.cbz.tmp-123-1")).expect("tmp"));
        assert!(!directory_contains_image(&manga_dir.join("第09话.cbz")).expect("bad cbz"));

        let index = local_chapter_title_index_from_directory(&manga_dir)
            .expect("index")
            .expect("some index");
        assert!(index.has_regular_chapters);
        for n in 1..=7 {
            let norm = normalize_chapter_title_for_gap(&format!("第{n:02}话"));
            assert!(
                index.normalized_titles.contains(&norm),
                "archive chapter 第{n:02}话 must be indexed as locally downloaded"
            );
        }
        let norm8 = normalize_chapter_title_for_gap("第08话");
        assert!(
            !index.normalized_titles.contains(&norm8),
            "transient .cbz.tmp-* must NOT be indexed as downloaded"
        );
    }

    #[test]
    fn bucket_task_selector_isolates_same_source_and_parallelizes_distinct_sources() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("buckets.dat");
        {
            let conn = open_mangacon_write(&db_path).expect("mc db");
            for (order, uri, vk, loc) in [
                (1, "mhg:100", "v1", "漫A\\第01话"),
                (2, "mhg:100", "v2", "漫A\\第02话"),
                (3, "cp:bocchi", "v1", "漫B\\第01话"),
                (4, "cp:bocchi", "v2", "漫B\\第02话"),
                (5, "dm5:hero", "v1", "漫C\\第01话"),
                (6, "bz:555", "v1", "漫D\\第01话"),
            ] {
                conn.execute(
                    "INSERT INTO mc3_tasks(mu, vk, location, order_index, finished_tick) VALUES (?1, ?2, ?3, ?4, NULL)",
                    params![uri, vk, loc, order],
                )
                .expect("insert task");
            }
        }

        let mut in_flight_sources = HashSet::new();
        let mut in_flight_ids = HashSet::new();
        let mut claimed = Vec::new();

        // Claim up to MAX_CONCURRENT_SOURCE_BUCKETS (3) concurrent tasks across distinct sites
        for _ in 0..MAX_CONCURRENT_SOURCE_BUCKETS {
            let (task, _, _, _) = read_next_pending_native_task_excluding(
                &db_path,
                &in_flight_sources,
                &in_flight_ids,
            )
            .expect("query")
            .expect("should find task from distinct source");
            let sk = extract_uri_source_key(&task.uri).to_string();
            assert!(
                in_flight_sources.insert(sk.clone()),
                "must not double-schedule same source bucket concurrently"
            );
            in_flight_ids.insert(task.task_id);
            claimed.push((sk, task.volume_key));
        }
        assert_eq!(
            claimed,
            vec![
                ("mhg".to_string(), "v1".to_string()),
                ("cp".to_string(), "v1".to_string()),
                ("dm5".to_string(), "v1".to_string()),
            ],
            "3 distinct sites must be picked in parallel while 2nd mhg/cp chapters stay serialized"
        );

        // While mhg/cp/dm5 are in-flight, another mhg or cp task is skipped, leaving only bz
        let fourth = read_next_pending_native_task_excluding(
            &db_path,
            &in_flight_sources,
            &in_flight_ids,
        )
        .expect("query 4th")
        .expect("bz available");
        assert_eq!(extract_uri_source_key(&fourth.0.uri), "bz");

        // Releasing cp bucket allows cp v2 to be selected next without waiting on slow mhg!
        in_flight_sources.remove("cp");
        let next_cp = read_next_pending_native_task_excluding(
            &db_path,
            &in_flight_sources,
            &in_flight_ids,
        )
        .expect("query next cp")
        .expect("cp v2");
        assert_eq!(extract_uri_source_key(&next_cp.0.uri), "cp");
        assert_eq!(next_cp.0.volume_key, "v2");
    }

    #[test]
    fn reading_another_shelf_overview_does_not_activate_its_database() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("manga-library.sqlite");
        crate::db::LibraryDatabase::open(&path).unwrap().migrate().unwrap();
        let overview = read_mangacon_overview(None, None, Some(&path), false).unwrap();
        assert!(overview.available);
        assert!(!overview.is_process_running);
        assert!(overview.update_check_progress.is_none());
        assert!(!is_active_mangacon_db(&path));
        assert!(validate_update_target(&path).is_err());
    }

    #[test]
    fn multi_bookshelf_unified_databases_completely_isolate_tracking_queues_and_dedup() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let shelf_a = tmp.path().join("shelf_a");
        let shelf_b = tmp.path().join("shelf_b");
        fs::create_dir_all(&shelf_a).unwrap();
        fs::create_dir_all(&shelf_b).unwrap();

        let db_a = shelf_a.join("manga-library.sqlite");
        let db_b = shelf_b.join("manga-library.sqlite");
        crate::db::LibraryDatabase::open(&db_a)
            .unwrap()
            .migrate()
            .unwrap();
        crate::db::LibraryDatabase::open(&db_b)
            .unwrap()
            .migrate()
            .unwrap();

        // Default resolution routes each bookshelf to its own unified `manga-library.sqlite`
        assert_eq!(
            resolve_mangacon_database_path_for_library(None, Some(&db_a), Some(&shelf_a)),
            db_a
        );
        assert_eq!(
            resolve_mangacon_database_path_for_library(None, Some(&db_b), Some(&shelf_b)),
            db_b
        );

        let make_req = |uri: &str, name: &str, lib_db: &Path| ImportMangaConUrlRequest {
            uri: uri.to_string(),
            name: name.to_string(),
            domain: None,
            location: None,
            authors: vec![format!("Author-{name}")],
            finished: Some(false),
            cover_url: None,
            canonical_url: None,
            sections: vec![ImportMangaConSectionInput {
                name: None,
                volumes: vec![
                    ImportMangaConVolumeInput {
                        key: "k1".to_string(),
                        title: "第01话".to_string(),
                    },
                    ImportMangaConVolumeInput {
                        key: "k2".to_string(),
                        title: "第02话".to_string(),
                    },
                ],
            }],
            selected_volume_keys: vec!["k1".to_string()],
            add_to_favorites: true,
            prefer_native_webp: Some(true),
            library_database_path: Some(lib_db.to_string_lossy().to_string()),
            favorite_in_library: Some(false),
            collection_id: None,
            tags: Some(vec!["连载".to_string()]),
            skip_backup: Some(true),
        };

        let res_a = import_parsed_manga_and_queue(&db_a, make_req("copy:shelf-a-only", "星辰幻想", &db_a))
            .expect("import A");
        let res_b = import_parsed_manga_and_queue(&db_b, make_req("mhg:shelf-b-only", "深渊骑士", &db_b))
            .expect("import B");
        assert!(res_a.library_comic_id.is_some());
        assert!(res_b.library_comic_id.is_some());

        // Set distinct policies and add an update badge only in Shelf A
        set_mangacon_update_policy(Some(&db_a.to_string_lossy()), true, true, Some(false))
            .expect("policy A");
        set_mangacon_update_policy(Some(&db_b.to_string_lossy()), false, false, Some(true))
            .expect("policy B");
        {
            let conn_a = Connection::open(&db_a).unwrap();
            let mid_a = res_a.manga_id.expect("mid A");
            conn_a
                .execute(
                    "UPDATE mc3_volumes SET status = 1 WHERE mid = ?1 AND key = 'k2'",
                    params![mid_a],
                )
                .unwrap();
            conn_a
                .execute(
                    "INSERT OR REPLACE INTO mc3_badges(category, id, value) VALUES (1, ?1, 1)",
                    params![mid_a],
                )
                .unwrap();
        }

        // Verify overviews & policies are 100% isolated across bookshelves
        let overview_a = read_mangacon_overview(
            Some(&db_a.to_string_lossy()),
            None,
            Some(&db_a),
            false,
        )
        .expect("overview A");
        let overview_b = read_mangacon_overview(
            Some(&db_b.to_string_lossy()),
            None,
            Some(&db_b),
            false,
        )
        .expect("overview B");

        assert_eq!(
            overview_a.download_folder.as_deref(),
            Some(shelf_a.to_string_lossy().as_ref())
        );
        assert_eq!(
            overview_b.download_folder.as_deref(),
            Some(shelf_b.to_string_lossy().as_ref())
        );
        assert_eq!(overview_a.pending_updates.len(), 1);
        assert_eq!(overview_a.pending_updates[0].uri, "copy:shelf-a-only");
        assert!(overview_b.pending_updates.is_empty());
        assert_eq!(overview_a.task_status.active_tasks, 1);
        assert_eq!(overview_a.task_status.recent_tasks[0].uri, "copy:shelf-a-only");
        assert_eq!(overview_b.task_status.active_tasks, 1);
        assert_eq!(overview_b.task_status.recent_tasks[0].uri, "mhg:shelf-b-only");

        let pol_a = get_mangacon_update_policy(Some(&db_a.to_string_lossy())).unwrap();
        let pol_b = get_mangacon_update_policy(Some(&db_b.to_string_lossy())).unwrap();
        assert!(pol_a.offline_mode && pol_a.skip_tankobon_auto_update && !pol_a.auto_pack_cbz);
        assert!(!pol_b.offline_mode && !pol_b.skip_tankobon_auto_update && pol_b.auto_pack_cbz);

        // Verify dedup index has ZERO cross-bookshelf contamination
        let idx_a = crate::mangacon::dedup_index::LibraryDedupeIndex::load_with_bookshelf(
            Some(&db_a),
            Some(&db_a),
            Some(&shelf_a),
        );
        let idx_b = crate::mangacon::dedup_index::LibraryDedupeIndex::load_with_bookshelf(
            Some(&db_b),
            Some(&db_b),
            Some(&shelf_b),
        );
        assert_ne!(
            idx_a.check("copy:shelf-a-only", "星辰幻想", &[], &[]).status,
            crate::mangacon::dedup_index::DedupeStatus::New
        );
        assert_eq!(
            idx_a.check("mhg:shelf-b-only", "深渊骑士", &[], &[]).status,
            crate::mangacon::dedup_index::DedupeStatus::New
        );
        assert_ne!(
            idx_b.check("mhg:shelf-b-only", "深渊骑士", &[], &[]).status,
            crate::mangacon::dedup_index::DedupeStatus::New
        );
        assert_eq!(
            idx_b.check("copy:shelf-a-only", "星辰幻想", &[], &[]).status,
            crate::mangacon::dedup_index::DedupeStatus::New
        );
    }

    #[test]
    fn unified_single_db_import_is_acid_commits_atomically_and_rolls_back_on_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let shelf = tmp.path().join("acid_shelf");
        fs::create_dir_all(&shelf).unwrap();
        let unified_db = shelf.join("manga-library.sqlite");

        let lib = crate::db::LibraryDatabase::open(&unified_db).unwrap();
        lib.migrate().unwrap();
        // Inject a trigger that aborts writes to `comics` AFTER `mc3_*` tables have been written
        // inside the same IMMEDIATE transaction.
        lib.connection()
            .execute_batch(
                r#"
                CREATE TRIGGER fail_comics_insert
                BEFORE INSERT ON comics
                BEGIN
                    SELECT RAISE(ABORT, 'simulated comics write failure');
                END;
                "#,
            )
            .unwrap();
        drop(lib);

        let build_req = || ImportMangaConUrlRequest {
            uri: "copy:acid-test-manga".to_string(),
            name: "原子事务漫画".to_string(),
            domain: Some("www.mangacopy.com".to_string()),
            location: None,
            authors: vec!["测试作者".to_string()],
            finished: Some(false),
            cover_url: None,
            canonical_url: None,
            sections: vec![ImportMangaConSectionInput {
                name: Some("连载".to_string()),
                volumes: vec![
                    ImportMangaConVolumeInput {
                        key: "v1".to_string(),
                        title: "第01话".to_string(),
                    },
                    ImportMangaConVolumeInput {
                        key: "v2".to_string(),
                        title: "第02话".to_string(),
                    },
                ],
            }],
            selected_volume_keys: vec!["v1".to_string(), "v2".to_string()],
            add_to_favorites: true,
            prefer_native_webp: Some(true),
            library_database_path: Some(unified_db.to_string_lossy().to_string()),
            favorite_in_library: Some(true),
            collection_id: None,
            tags: Some(vec!["奇幻".to_string(), "冒险".to_string()]),
            skip_backup: Some(true),
        };

        // 1. Trigger fires -> MUST return Err (never swallow!) and roll back ALL mc3_* & comics writes
        let err = import_parsed_manga_and_queue(&unified_db, build_req())
            .expect_err("simulated comics trigger failure must abort unified import");
        assert!(
            err.to_string().contains("simulated comics write failure"),
            "unexpected error: {err}"
        );

        let conn = Connection::open(&unified_db).unwrap();
        for table in [
            "mc3_mangas",
            "mc3_volumes",
            "mc3_tasks",
            "mc3_tags",
            "mc3_badges",
            "comics",
            "comic_tags",
        ] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 0, "table {table} must be fully rolled back on error");
        }

        // 2. Drop trigger -> unified import commits BOTH mc3_* and comics atomically
        conn.execute_batch("DROP TRIGGER fail_comics_insert;").unwrap();
        drop(conn);

        let res = import_parsed_manga_and_queue(&unified_db, build_req()).expect("acid commit");
        assert!(res.added_to_favorites);
        assert_eq!(res.total_volumes_saved, 2);
        assert_eq!(res.queued, 2);
        let comic_id = res.library_comic_id.expect("library_comic_id");

        let conn = Connection::open(&unified_db).unwrap();
        let mc_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM mc3_mangas WHERE uri = 'copy:acid-test-manga'", [], |r| r.get(0))
            .unwrap();
        let vol_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM mc3_volumes", [], |r| r.get(0))
            .unwrap();
        let task_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM mc3_tasks WHERE mu = 'copy:acid-test-manga'", [], |r| r.get(0))
            .unwrap();
        let comic = crate::db::find_comic_by_id_location_or_uri_on(
            &conn,
            "non-existent-id",
            "原子事务漫画",
            Some("copy:acid-test-manga"),
        )
        .unwrap()
        .expect("indexed lookup must find imported comic");
        assert_eq!(mc_count, 1);
        assert_eq!(vol_count, 2);
        assert_eq!(task_count, 2);
        assert_eq!(comic.id, comic_id);
        assert!(comic.favorited);
        assert_eq!(comic.source_uri.as_deref(), Some("copy:acid-test-manga"));
        assert!(comic.tags.contains(&"奇幻".to_string()));
    }

    #[test]
    fn update_check_buckets_group_active_sources_and_silently_skip_retired_sites() {
        let make = |id: i64, uri: &str| RemoteCheckCandidate {
            manga_id: id,
            uri: uri.to_string(),
            name: format!("Comic {id}"),
            domain: None,
            location: format!("Comic {id}"),
            existing_titles: Vec::new(),
        };
        let buckets = partition_update_check_buckets(vec![
            make(1, "cp:a"),
            make(2, "nt:legacy1"),
            make(3, "mhg:100"),
            make(4, "park:legacy2"),
            make(5, "cp:b"),
            make(6, "bato:legacy3"),
            make(7, "dm5:c"),
            make(8, "1234:legacy4"),
            make(9, "bz:d"),
        ]);
        let keys: Vec<&str> = buckets.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["cp", "mhg", "dm5", "bz"]);
        assert_eq!(buckets[0].1.len(), 2);
        assert_eq!(buckets[1].1.len(), 1);
        assert_eq!(buckets[2].1.len(), 1);
        assert_eq!(buckets[3].1.len(), 1);
    }

    #[test]
    fn remote_metadata_sync_respects_manual_overrides_column() {
        // Schema v12 INTEGER bitmask contract
        assert!(is_field_manually_overridden(Some("4"), &["series_status"]));
        assert!(is_field_manually_overridden(Some("6"), &["author"]));
        assert!(is_field_manually_overridden(Some("1"), &["name"]));
        assert!(!is_field_manually_overridden(Some("4"), &["author"]));
        assert!(!is_field_manually_overridden(Some("0"), &["series_status"]));
        // Legacy JSON / CSV text fallback
        assert!(is_field_manually_overridden(
            Some(r#"{"seriesStatus":true}"#),
            &["series_status", "seriesStatus"]
        ));
        assert!(is_field_manually_overridden(
            Some(r#"["series_status","name"]"#),
            &["series_status"]
        ));
        assert!(is_field_manually_overridden(
            Some("author,status"),
            &["status"]
        ));
        assert!(!is_field_manually_overridden(
            Some(r#"{"seriesStatus":false}"#),
            &["series_status", "seriesStatus"]
        ));

        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("manga-library.sqlite");
        let conn = open_library_write(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE comics (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                location TEXT NOT NULL,
                source_uri TEXT,
                author TEXT,
                series_status TEXT,
                manual_overrides INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT
            );
            INSERT INTO comics(id, name, location, source_uri, author, series_status, manual_overrides)
            VALUES ('cp:override_test', '手改状态漫', '手改状态漫', 'cp:override_test', '', 'completed', 4);
            "#,
        )
        .unwrap();

        let _ = sync_comic_remote_metadata_on(
            &conn,
            "手改状态漫",
            "cp:override_test",
            &["远端作者".to_string()],
            Some(false),
        )
        .unwrap();

        let (author, status): (String, String) = conn
            .query_row(
                "SELECT author, series_status FROM comics WHERE id = 'cp:override_test'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(author, "远端作者");
        assert_eq!(
            status, "completed",
            "manually overridden series_status must NOT be overwritten by remote update check"
        );
    }

    #[test]
    fn read_task_status_keeps_all_active_tasks_above_80_and_counts_downloading_staging_pages() {
        let tmp = tempfile::tempdir().unwrap();
        let shelf = tmp.path().join("shelf");
        let db_path = shelf.join("manga-library.sqlite");
        fs::create_dir_all(&shelf).unwrap();

        // Seed 95 active tasks (> 80!) and stage 3 pages in `.downloading` for task #1
        let first_staging = shelf.join("测试漫").join("第001话.downloading");
        fs::create_dir_all(&first_staging).unwrap();
        fs::write(first_staging.join("0001.jpg"), b"\xFF\xD8\xFF\xE0").unwrap();
        fs::write(first_staging.join("0002.jpg"), b"\xFF\xD8\xFF\xE0").unwrap();
        fs::write(first_staging.join("0003.jpg"), b"\xFF\xD8\xFF\xE0").unwrap();

        {
            let mut conn = open_mangacon_write(&db_path).unwrap();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            set_config_value_in_tx(&tx, DOWNLOAD_FOLDER_KEY, &shelf.to_string_lossy()).unwrap();
            for i in 1..=95i64 {
                tx.execute(
                    "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES ('cp:longq', 'www.copy20.com', ?1, ?2, NULL, NULL, ?3, NULL)",
                    params![format!("v{i}"), format!("测试漫\\第{i:03}话"), i],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }

        let status = read_task_status(&db_path).unwrap();
        assert_eq!(status.active_tasks, 95);
        assert_eq!(
            status.recent_tasks.len(),
            95,
            "active tasks must NOT be truncated at 80"
        );
        let first = status
            .recent_tasks
            .iter()
            .find(|t| t.volume_key == "v1")
            .expect("v1 task");
        assert_eq!(
            first.downloaded_pages,
            Some(3),
            "fallback page count must inspect `<chapter>.downloading` staging folder"
        );
    }

    #[test]
    fn open_mangacon_write_skips_redundant_writes_and_sync_uses_unified_pool() {
        let tmp = tempfile::tempdir().unwrap();
        let shelf = tmp.path().join("shelf");
        let db_path = shelf.join(".manga-library").join("manga-library.sqlite");
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();

        let lib = crate::db::LibraryDatabase::open(&db_path).unwrap();
        lib.migrate().unwrap();
        lib.connection()
            .execute(
                "INSERT INTO comics(id, name, location, source_uri, author, series_status, manual_overrides) VALUES ('cp:pool_sync', '连接池同步漫', '连接池同步漫', 'cp:pool_sync', '', '', 0)",
                [],
            )
            .unwrap();
        drop(lib);

        // First open seeds DOWNLOAD_FOLDER_KEY if empty; second open must do 0 writes
        {
            let first = open_mangacon_write(&db_path).unwrap();
            drop(first);
            let second = open_mangacon_write(&db_path).unwrap();
            assert_eq!(
                second.total_changes(),
                0,
                "open_mangacon_write must not write when DOWNLOAD_FOLDER_KEY is unchanged"
            );
        }

        let pool = crate::db::UnifiedDbPool::for_db_path(&db_path);
        let gen_before = pool.generation();
        let changed = sync_comic_remote_metadata(
            &db_path,
            "连接池同步漫",
            "cp:pool_sync",
            &["测试作者".to_string()],
            Some(true),
        )
        .unwrap();
        assert!(changed);
        assert!(
            pool.generation() > gen_before,
            "sync_comic_remote_metadata must commit through UnifiedDbPool and bump generation"
        );
    }

    #[test]
    fn concurrent_mangacon_writes_and_dismiss_comic_update_never_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let shelf = tmp.path().join("shelf");
        let db_path = shelf.join(".manga-library").join("manga-library.sqlite");
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();

        let pool = crate::db::UnifiedDbPool::for_db_path(&db_path);
        pool.with_writer(|db| {
            db.connection().execute(
                "INSERT INTO comics(id, name, location, source_uri, shelf_update_note, author, series_status, manual_overrides) VALUES ('cp:concurrent_dismiss', '并发测试漫', '并发测试漫', 'cp:concurrent_dismiss', '更新了2话', '', '', 0)",
                [],
            )?;
            db.connection().execute(
                "INSERT INTO chapters(id, comic_id, title, path, ordinal, page_count, is_updated) VALUES ('ch1', 'cp:concurrent_dismiss', '第1话', 'ch1', 1.0, 10, 1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

        let manga_id = with_mangacon_write_tx(&db_path, |tx| {
            tx.execute(
                "INSERT INTO mc3_mangas(uri, name, location, status) VALUES ('cp:concurrent_dismiss', '并发测试漫', '并发测试漫', 2)",
                [],
            )?;
            let mid = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO mc3_tasks(mu, vk, location, extra, order_index) VALUES ('cp:concurrent_dismiss', 'v1', '并发测试漫\\第1话', ?1, 1)",
                params![format!(r#"{{"mid":{mid},"vid":1}}"#)],
            )?;
            Ok(mid)
        })
        .unwrap();

        let task_row = PendingNativeTaskRow {
            task_id: 1,
            uri: "cp:concurrent_dismiss".to_string(),
            domain: None,
            volume_key: "v1".to_string(),
            location: "并发测试漫\\第1话".to_string(),
            extra: Some(format!(r#"{{"mid":{manga_id},"vid":1}}"#)),
        };

        let gen_before = pool.generation();
        let shelf_str = shelf.to_string_lossy().into_owned();
        let mut handles = Vec::new();

        {
            let p = db_path.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..25 {
                    batch_touch_manga_update_ticks(&p, &[manga_id])
                        .expect("batch_touch_manga_update_ticks must not hit SQLITE_BUSY");
                }
            }));
        }
        {
            let p = db_path.clone();
            let t = task_row.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..25 {
                    complete_native_task_once(&p, &t, 0)
                        .expect("complete_native_task_once must not hit SQLITE_BUSY");
                }
            }));
        }
        {
            let p = db_path.clone();
            let folder = shelf_str.clone();
            handles.push(std::thread::spawn(move || {
                let candidate = RemoteCheckCandidate {
                    manga_id,
                    uri: "cp:concurrent_dismiss".to_string(),
                    name: "并发测试漫".to_string(),
                    domain: None,
                    location: "并发测试漫".to_string(),
                    existing_titles: vec!["第1话".to_string()],
                };
                let parsed = crate::mangacon::parser::ParsedMangaUrlResult {
                    uri: "cp:concurrent_dismiss".to_string(),
                    source_key: "cp".to_string(),
                    source_label: "拷貝漫畫".to_string(),
                    manga_key: "concurrent_dismiss".to_string(),
                    domain: None,
                    canonical_url: "https://example.com/cp/concurrent_dismiss".to_string(),
                    name: "并发测试漫".to_string(),
                    aliases: Vec::new(),
                    location: "并发测试漫".to_string(),
                    authors: vec!["并发作者".to_string()],
                    finished: Some(false),
                    cover_url: None,
                    cover_data_url: None,
                    last_update: None,
                    already_in_favorites: true,
                    existing_manga_id: Some(manga_id),
                    total_chapters: 1,
                    downloaded_chapters: 0,
                    sections: vec![crate::mangacon::parser::ParsedMangaSection {
                        name: Some("连载".to_string()),
                        volumes: vec![crate::mangacon::parser::ParsedMangaVolume {
                            key: "v1".to_string(),
                            title: "第1话".to_string(),
                            already_downloaded: false,
                            already_queued: false,
                        }],
                    }],
                    dedupe_match: None,
                    similar_matches: Vec::new(),
                };
                for _ in 0..20 {
                    apply_remote_manga_check_result(&p, &folder, &candidate, &parsed)
                        .expect("apply_remote_manga_check_result must not hit SQLITE_BUSY");
                }
            }));
        }
        {
            let p = db_path.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..25 {
                    set_mangacon_webp_to_png(&p, i % 2 == 0)
                        .expect("set_mangacon_webp_to_png must not hit SQLITE_BUSY");
                }
            }));
        }

        for _ in 0..30 {
            let dismissed = crate::library::dismiss_comic_update(&db_path, "cp:concurrent_dismiss")
                .expect("dismiss_comic_update must not hit database is locked")
                .expect("comic exists");
            assert!(dismissed.shelf_update_note.is_none());
        }

        for h in handles {
            h.join().expect("worker thread panicked");
        }

        let after_all = crate::library::dismiss_all_comic_updates(&db_path)
            .expect("dismiss_all_comic_updates must succeed");
        assert_eq!(after_all.len(), 1);
        assert!(after_all[0].shelf_update_note.is_none());
        assert!(pool.generation() > gen_before);
    }
}
