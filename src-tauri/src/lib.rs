pub mod archive_stream;
pub mod bookshelf;
pub mod comic_info;
pub mod config;
pub mod cover;
pub mod db;
pub mod desktop_prefs;
pub mod domain;
pub mod lan_server;
pub mod library;
pub mod mangacon;
pub mod matcher;
pub mod update;
pub mod watcher;

use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, State};

use crate::{
    bookshelf::{find_first_image_page, list_chapter_pages_with_progress},
    cover::{cover_or_source, get_or_create_page_thumbnails, write_cover_thumbnail, write_cover_thumbnail_from_bytes},
    desktop_prefs::DesktopIntegrationPrefs,
    domain::{
        CacheStats, Chapter, ChapterPageMeta, Comic, ComicCollection, DatabaseStorageStats,
        DeleteLibraryComicResult, FitMode, LanServerConfig, LanServerStatus,
        LibraryBackupExportReport, LibraryBackupImportReport, LibraryDelta, LoadLibraryResult,
        PackCbzReport, PageBookmark, ReadMode, ReadingDirection, ReadingInsights,
        ScanLibraryResult, SeriesStatus, WebpSlimReport,
    },
    library::{
        cache_stats as cache_stats_inner, clear_extract_cache as clear_extract_cache_inner,
        cover_candidates as cover_candidates_inner, delete_library_comic_with_files_options,
        load_or_scan_chapters,
        pack_loose_chapters_to_cbz as pack_loose_chapters_to_cbz_inner,
        scan_library_with_progress, slim_comics_to_webp_cbz_with_options,
        sync_targeted_library_delta as sync_targeted_library_delta_inner,
        sync_targeted_library_with_progress,
    },
    mangacon::{
        batch_bind::{
            apply_batch_bind_comics, get_batch_bind_state, start_batch_bind_scan,
            stop_batch_bind_scan, ApplyBatchBindRequest, ApplyBatchBindResult,
            BatchBindScanProgress, BatchBindStateReport,
        },
        database::{
            batch_import_discover_mangas as batch_import_discover_mangas_inner,
            cancel_mangacon_tasks as cancel_mangacon_tasks_inner, cancellation_targets_task,
            check_single_manga_remote_update,
            clear_finished_tasks, get_mangacon_update_policy as get_mangacon_update_policy_inner,
            has_mangacon_comic_tracking, has_runnable_unfinished_tasks,
            import_parsed_manga_and_queue, is_mangacon_offline_mode,
            prepare_unfinished_tasks_for_resume,
            prioritize_mangacon_manga as prioritize_mangacon_manga_inner,
            queue_updates_with_options,
            quick_import_discover_manga as quick_import_discover_manga_inner,
            read_mangacon_overview, requeue_failed_tasks_for_repair,
            resolve_mangacon_database_path,
            resolve_mangacon_database_path_for_library,
            set_mangacon_update_policy as set_mangacon_update_policy_inner,
            set_mangacon_webp_to_png as set_mangacon_webp_to_png_inner,
            spawn_native_task_downloader, spawn_native_update_checker, BatchImportDiscoverRequest,
            BatchImportDiscoverResult, CancelMangaConTasksResult, ImportMangaConUrlRequest,
            MangaConOverview, MangaConUpdatePolicy, QueueUpdatesOptions, QueuedMangaConTask,
            QuickImportDiscoverRequest, QuickImportDiscoverResult, RequeuedMangaConRepairTask,
            SingleMangaRemoteCheckResult,
        },
        dedup_bind::{
            execute_deduplicate_comics, scan_duplicate_comics, DuplicateScanReport,
            ExecuteDeduplicateRequest, ExecuteDeduplicateResult,
        },
        discover::{
            discover_online_catalog_with_extras, DiscoverCatalogResponse, DiscoverQuery,
        },
        parser::{
            fetch_and_parse_manga_url_with_extras, get_network_proxy_config,
            probe_manga_network_connectivity, save_network_proxy_config, NetworkConnectivityReport,
            NetworkProxyConfig, ParsedMangaUrlResult,
        },
        worker_state::{
            get_active_bookshelf_root, get_active_extra_bookshelf_roots,
            get_active_library_database_path, is_mangacon_running, set_active_bookshelf_root,
            set_active_extra_bookshelf_roots, set_active_library_database_path,
            stop_and_wait_native_workers, stop_mangacon as stop_mangacon_process, LaunchResult,
        },
    },
    update::{
        app_version, check_available_updates_with_options, download_and_install_update,
        open_path as open_path_inner, LocalUpdateCheckResult,
    },
    watcher::{LibraryFsWatcher, LIBRARY_FS_CHANGED_EVENT},
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

struct ScanControl {
    requested: Arc<AtomicBool>,
}

struct LibraryWatcherState {
    watcher: LibraryFsWatcher,
}

struct LibraryDbState {
    last_path: std::sync::Mutex<Option<String>>,
    activation: std::sync::Mutex<()>,
    load_generation: std::sync::atomic::AtomicU64,
}

impl LibraryDbState {
    fn new() -> Self {
        Self {
            last_path: std::sync::Mutex::new(None),
            activation: std::sync::Mutex::new(()),
            load_generation: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn record_path(&self, path: &str) {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.last_path.lock() {
            *guard = Some(trimmed.to_string());
        }
    }

    fn ensure_initialized(&self, path: &str) -> anyhow::Result<()> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            anyhow::bail!("数据库路径不能为空");
        }
        self.record_path(trimmed);
        crate::db::UnifiedDbPool::for_db_path(trimmed).ensure_migrated()
    }

    fn with_write<T>(
        &self,
        path: &str,
        callback: impl FnOnce(&mut crate::db::LibraryDatabase) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            anyhow::bail!("数据库路径不能为空");
        }
        self.record_path(trimmed);
        crate::db::UnifiedDbPool::for_db_path(trimmed).with_writer(callback)
    }

    fn with_existing_read<T>(
        &self,
        path: &str,
        callback: impl FnOnce(&crate::db::LibraryDatabase) -> anyhow::Result<T>,
    ) -> anyhow::Result<Option<T>> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        self.record_path(trimmed);
        crate::db::UnifiedDbPool::for_db_path(trimmed).with_existing_reader(callback)
    }

    fn with_read<T>(
        &self,
        path: &str,
        callback: impl FnOnce(&crate::db::LibraryDatabase) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        self.with_existing_read(path, callback)?
            .ok_or_else(|| anyhow::anyhow!("数据库文件不存在: {path}"))
    }

    fn read_collections_or_empty(
        &self,
        database_path: &str,
    ) -> anyhow::Result<Vec<ComicCollection>> {
        Ok(self
            .with_existing_read(database_path, |db| db.list_collections())?
            .unwrap_or_default())
    }

    fn read_bookmarks_or_empty(
        &self,
        database_path: &str,
        comic_id: &str,
    ) -> anyhow::Result<Vec<PageBookmark>> {
        Ok(self
            .with_existing_read(database_path, |db| db.list_bookmarks(comic_id))?
            .unwrap_or_default())
    }

    fn read_storage_stats_or_empty(
        &self,
        database_path: &str,
    ) -> anyhow::Result<DatabaseStorageStats> {
        Ok(self
            .with_existing_read(database_path, |db| db.storage_stats())?
            .unwrap_or(DatabaseStorageStats {
                file_bytes: 0,
                free_bytes: 0,
                freed_bytes: 0,
            }))
    }

    fn read_insights_or_empty(
        &self,
        database_path: &str,
        limit: Option<usize>,
    ) -> anyhow::Result<ReadingInsights> {
        Ok(self
            .with_existing_read(database_path, |db| db.get_reading_insights(limit))?
            .unwrap_or_else(crate::db::LibraryDatabase::empty_reading_insights))
    }

    fn clear_read_pool_for(&self, path: &str) {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            crate::db::UnifiedDbPool::for_db_path(trimmed).clear_readers();
        }
    }

    #[cfg(test)]
    fn clear_read_pool(&self) {
        if let Ok(guard) = self.last_path.lock() {
            if let Some(ref path) = *guard {
                crate::db::UnifiedDbPool::for_db_path(path).clear_readers();
            }
        }
    }
}

static PICKED_COVER_IMAGE_WHITELIST: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::OnceLock::new();

fn picked_cover_whitelist() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    PICKED_COVER_IMAGE_WHITELIST.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

fn is_unc_or_device_path(raw: &str) -> bool {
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
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = std::path::Path::new(trimmed).components().next() {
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

fn has_parent_traversal(path: &std::path::Path) -> bool {
    path.components()
        .any(|comp| matches!(comp, std::path::Component::ParentDir))
}

fn has_allowed_cover_image_ext(path: &std::path::Path) -> bool {
    crate::bookshelf::is_image_name_public(&path.to_string_lossy())
}

fn register_picked_cover_image(path: &std::path::Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || is_unc_or_device_path(trimmed)
        || has_parent_traversal(std::path::Path::new(trimmed))
    {
        return false;
    }
    let stripped = crate::domain::strip_windows_verbatim_path(std::path::Path::new(trimmed));
    if !has_allowed_cover_image_ext(&stripped) || !is_safe_asset_root_single(&stripped) {
        return false;
    }
    let raw_key = crate::domain::normalize_path_key(&stripped);
    let canon_key = std::fs::canonicalize(&stripped)
        .ok()
        .map(|p| crate::domain::strip_windows_verbatim_path(&p))
        .filter(|p| {
            !is_unc_or_device_path(&p.to_string_lossy())
                && has_allowed_cover_image_ext(p)
                && is_safe_asset_root_single(p)
        })
        .map(|p| crate::domain::normalize_path_key(&p));

    if let Ok(mut guard) = picked_cover_whitelist().lock() {
        guard.insert(raw_key);
        if let Some(ck) = canon_key {
            guard.insert(ck);
        }
        return true;
    }
    false
}

fn is_picked_cover_image_whitelisted(path: &std::path::Path) -> bool {
    let key = crate::domain::normalize_path_key(path);
    picked_cover_whitelist()
        .lock()
        .ok()
        .is_some_and(|guard| guard.contains(&key))
}

fn collect_safe_roots(
    roots: &[PathBuf],
    extra_root: Option<&std::path::Path>,
) -> Vec<PathBuf> {
    let mut safe_roots: Vec<PathBuf> = Vec::new();
    for root in roots.iter().map(PathBuf::as_path).chain(extra_root) {
        let raw = root.to_string_lossy();
        let trimmed = raw.trim();
        if trimmed.is_empty() || is_unc_or_device_path(trimmed) {
            continue;
        }
        let stripped = crate::domain::strip_windows_verbatim_path(std::path::Path::new(trimmed));
        if !is_safe_asset_root(&stripped) {
            continue;
        }
        if !safe_roots
            .iter()
            .any(|existing| crate::domain::same_path(existing, &stripped))
        {
            safe_roots.push(stripped.clone());
        }
        if let Ok(canon) = std::fs::canonicalize(&stripped) {
            let canon_stripped = crate::domain::strip_windows_verbatim_path(&canon);
            if !is_unc_or_device_path(&canon_stripped.to_string_lossy())
                && is_safe_asset_root(&canon_stripped)
                && !safe_roots
                    .iter()
                    .any(|existing| crate::domain::same_path(existing, &canon_stripped))
            {
                safe_roots.push(canon_stripped);
            }
        }
    }
    safe_roots
}

fn path_strictly_under_any_root(candidate: &std::path::Path, safe_roots: &[PathBuf]) -> bool {
    safe_roots.iter().any(|root| {
        crate::domain::path_is_under(candidate, root) && !crate::domain::same_path(candidate, root)
    })
}

fn resolve_authorized_cover_source_with_roots(
    source_path: &str,
    bookshelf_root: &std::path::Path,
    authorized_roots: &[PathBuf],
) -> Result<PathBuf, String> {
    let trimmed = source_path.trim();
    if trimmed.is_empty() {
        return Err("封面来源路径不能为空".to_string());
    }
    let safe_roots = collect_safe_roots(authorized_roots, Some(bookshelf_root));

    if let Some((archive_path, entry_name)) = crate::archive_stream::parse_zip_page_token(trimmed) {
        let archive_raw = archive_path.to_string_lossy();
        if is_unc_or_device_path(&archive_raw) {
            return Err("安全策略拒绝访问网络共享 (UNC) 归档作为封面".to_string());
        }
        if has_parent_traversal(&archive_path)
            || entry_name
                .split(['/', '\\'])
                .any(|seg| seg.trim() == "..")
        {
            return Err("安全策略拒绝包含上级目录跳转 (..) 的封面归档路径".to_string());
        }
        if !has_allowed_cover_image_ext(std::path::Path::new(&entry_name)) {
            return Err("封面归档条目必须为受支持的图片格式".to_string());
        }
        let stripped_archive = crate::domain::strip_windows_verbatim_path(&archive_path);
        if !crate::bookshelf::is_streaming_zip_archive(&stripped_archive) {
            return Err("不支持的封面归档格式".to_string());
        }
        if !path_strictly_under_any_root(&stripped_archive, &safe_roots) {
            return Err("安全策略拒绝访问书架目录之外的归档封面".to_string());
        }
        let canon_archive = std::fs::canonicalize(&stripped_archive)
            .map(|p| crate::domain::strip_windows_verbatim_path(&p))
            .map_err(|_| "封面归档文件不存在或无法读取".to_string())?;
        if is_unc_or_device_path(&canon_archive.to_string_lossy())
            || !canon_archive.is_file()
            || !crate::bookshelf::is_streaming_zip_archive(&canon_archive)
            || !path_strictly_under_any_root(&canon_archive, &safe_roots)
        {
            return Err("安全策略拒绝访问指向书架外的归档封面".to_string());
        }
        return Ok(PathBuf::from(crate::archive_stream::build_zip_page_token(
            &canon_archive,
            &entry_name,
        )));
    }

    // Block UNC / device paths BEFORE any filesystem syscall to prevent SMB/NTLM leakage
    if is_unc_or_device_path(trimmed) {
        return Err("安全策略拒绝访问网络共享 (UNC) 或设备路径作为封面".to_string());
    }
    let raw_path = std::path::Path::new(trimmed);
    if has_parent_traversal(raw_path) {
        return Err("安全策略拒绝包含上级目录跳转 (..) 的封面路径".to_string());
    }
    let stripped = crate::domain::strip_windows_verbatim_path(raw_path);
    if !is_safe_asset_root_single(&stripped) {
        return Err("安全策略拒绝访问相对路径、盘符根目录或系统目录作为封面".to_string());
    }
    if !has_allowed_cover_image_ext(&stripped) {
        return Err("封面图片仅支持 jpg/jpeg/png/webp/gif/bmp/avif 格式".to_string());
    }

    // Stage 1: pure lexical authorization check before touching the filesystem
    let lexically_allowed = path_strictly_under_any_root(&stripped, &safe_roots)
        || is_picked_cover_image_whitelisted(&stripped);
    if !lexically_allowed {
        return Err(
            "安全策略拒绝访问未授权的外部封面路径，请通过「选择本地图片」弹窗选取".to_string(),
        );
    }

    // Stage 2: canonicalize and re-verify target (defeats symlink escapes)
    let canon = std::fs::canonicalize(&stripped)
        .map(|p| crate::domain::strip_windows_verbatim_path(&p))
        .map_err(|_| "封面图片文件不存在或无法读取".to_string())?;
    if is_unc_or_device_path(&canon.to_string_lossy())
        || !canon.is_file()
        || !is_safe_asset_root_single(&canon)
        || !has_allowed_cover_image_ext(&canon)
    {
        return Err("封面图片路径无效或不受安全策略允许".to_string());
    }
    let canon_allowed = path_strictly_under_any_root(&canon, &safe_roots)
        || is_picked_cover_image_whitelisted(&canon);
    if !canon_allowed {
        return Err("安全策略拒绝访问指向未授权目标的符号链接封面".to_string());
    }

    Ok(canon)
}

fn validate_explicit_backup_path_with_roots(
    raw: &str,
    authorized_roots: &[PathBuf],
    must_exist: bool,
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("备份文件路径不能为空".to_string());
    }
    // Block UNC / device paths BEFORE any filesystem syscall
    if is_unc_or_device_path(trimmed) {
        return Err("安全策略拒绝使用网络共享 (UNC) 或设备路径作为备份文件".to_string());
    }
    let raw_path = std::path::Path::new(trimmed);
    if has_parent_traversal(raw_path) {
        return Err("安全策略拒绝包含上级目录跳转 (..) 的备份路径".to_string());
    }
    let stripped = crate::domain::strip_windows_verbatim_path(raw_path);
    if !is_safe_asset_root_single(&stripped) {
        return Err("安全策略拒绝访问相对路径、盘符根目录或系统敏感目录".to_string());
    }
    let is_json = stripped
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    if !is_json {
        return Err("显式备份路径必须使用 .json 扩展名".to_string());
    }

    let safe_roots = collect_safe_roots(authorized_roots, None);
    if safe_roots.is_empty() {
        return Err("尚未授权任何书架根目录，请使用系统文件对话框选择备份路径".to_string());
    }
    if !path_strictly_under_any_root(&stripped, &safe_roots) {
        return Err(
            "安全策略限制显式备份路径必须位于已授权书架根目录内；如需导出/导入到书架外路径，请使用系统文件弹窗"
                .to_string(),
        );
    }

    if must_exist {
        if !stripped.is_file() {
            return Err("指定的备份文件不存在".to_string());
        }
        let canon = std::fs::canonicalize(&stripped)
            .map(|p| crate::domain::strip_windows_verbatim_path(&p))
            .map_err(|_| "无法解析备份文件路径".to_string())?;
        let canon_is_json = canon
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
        if is_unc_or_device_path(&canon.to_string_lossy())
            || !canon.is_file()
            || !is_safe_asset_root_single(&canon)
            || !canon_is_json
            || !path_strictly_under_any_root(&canon, &safe_roots)
        {
            return Err("安全策略拒绝读取指向书架外的备份文件".to_string());
        }
        return Ok(canon);
    }

    // Export target may not exist yet: canonicalize nearest existing ancestor to block symlink escape
    let file_name = stripped
        .file_name()
        .ok_or_else(|| "备份路径缺少文件名".to_string())?
        .to_os_string();
    let mut ancestor = stripped
        .parent()
        .ok_or_else(|| "备份路径缺少父目录".to_string())?
        .to_path_buf();
    let mut trailing: Vec<std::ffi::OsString> = Vec::new();
    while !ancestor.exists() {
        let Some(seg) = ancestor.file_name() else {
            return Err("备份路径的父目录不存在且无法定位到已授权书架".to_string());
        };
        trailing.push(seg.to_os_string());
        let Some(parent) = ancestor.parent() else {
            return Err("备份路径的父目录不存在且无法定位到已授权书架".to_string());
        };
        ancestor = parent.to_path_buf();
    }
    let canon_ancestor = std::fs::canonicalize(&ancestor)
        .map(|p| crate::domain::strip_windows_verbatim_path(&p))
        .map_err(|_| "无法解析备份目标父目录".to_string())?;
    if is_unc_or_device_path(&canon_ancestor.to_string_lossy())
        || !canon_ancestor.is_dir()
        || !is_safe_asset_root_single(&canon_ancestor)
        || !safe_roots
            .iter()
            .any(|root| crate::domain::path_is_under(&canon_ancestor, root))
    {
        return Err("安全策略拒绝写入指向书架外的备份目录".to_string());
    }
    let mut resolved = canon_ancestor;
    for seg in trailing.into_iter().rev() {
        resolved.push(seg);
    }
    resolved.push(file_name);
    if !path_strictly_under_any_root(&resolved, &safe_roots) {
        return Err("安全策略拒绝写入书架目录之外的备份路径".to_string());
    }
    if stripped.exists() {
        let canon_existing = std::fs::canonicalize(&stripped)
            .map(|p| crate::domain::strip_windows_verbatim_path(&p))
            .map_err(|_| "无法解析现有备份文件路径".to_string())?;
        let existing_is_json = canon_existing
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
        if is_unc_or_device_path(&canon_existing.to_string_lossy())
            || !canon_existing.is_file()
            || !is_safe_asset_root_single(&canon_existing)
            || !existing_is_json
            || !path_strictly_under_any_root(&canon_existing, &safe_roots)
        {
            return Err("安全策略拒绝覆盖指向书架外的目标文件".to_string());
        }
        return Ok(canon_existing);
    }
    Ok(resolved)
}

fn validate_explicit_backup_path(raw: &str, must_exist: bool) -> Result<PathBuf, String> {
    let roots = crate::archive_stream::authorized_comic_roots_snapshot();
    validate_explicit_backup_path_with_roots(raw, &roots, must_exist)
}

fn set_comic_cover_inner(
    state: &LibraryDbState,
    bookshelf_root: &str,
    database_path: &str,
    comic_id: &str,
    source_path: &str,
    authorized_roots: &[PathBuf],
) -> Result<Option<Comic>, String> {
    let root_path = std::path::Path::new(bookshelf_root);
    let validated_src =
        resolve_authorized_cover_source_with_roots(source_path, root_path, authorized_roots)?;

    let exists = state
        .with_existing_read(database_path, |db| Ok(db.get_comic(comic_id)?.is_some()))
        .map_err(|err| err.to_string())?
        .unwrap_or(false);
    if !exists {
        return Ok(None);
    }

    // Perform image decoding & 480px thumbnail generation OUTSIDE all database locks
    let generated_cover = match write_cover_thumbnail(root_path, comic_id, &validated_src) {
        Ok(path) => path,
        Err(err) => {
            if crate::domain::path_is_under(&validated_src, root_path) {
                cover_or_source(root_path, comic_id, validated_src)
            } else {
                return Err(format!("读取或缩放封面图片失败: {err}"));
            }
        }
    };

    state
        .with_write(database_path, |db| {
            db.update_comic_cover(comic_id, Some(&generated_cover))
        })
        .map_err(|err| err.to_string())
}

pub(crate) fn is_safe_asset_root(path: &std::path::Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let stripped = crate::domain::strip_windows_verbatim_path(std::path::Path::new(trimmed));
    if !is_safe_asset_root_single(&stripped) {
        return false;
    }
    if stripped.exists() {
        if let Ok(canon) = std::fs::canonicalize(&stripped) {
            let canon_stripped = crate::domain::strip_windows_verbatim_path(&canon);
            if !is_safe_asset_root_single(&canon_stripped) {
                return false;
            }
        }
    }
    true
}

fn is_safe_asset_root_single(path: &std::path::Path) -> bool {
    use std::path::Component;

    let mut has_root = false;
    let mut normal_components: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                has_root = true;
            }
            Component::CurDir => {}
            Component::ParentDir => return false,
            Component::Normal(seg) => {
                let s = seg.to_string_lossy().trim().to_string();
                if !s.is_empty() {
                    normal_components.push(s);
                }
            }
        }
    }

    // Refuse relative paths and bare drive/filesystem roots (e.g. C:\, D:\, /)
    if !has_root || normal_components.is_empty() {
        return false;
    }

    let first_lower = normal_components[0].to_ascii_lowercase();
    const FORBIDDEN_TOP_LEVEL_DIRS: &[&str] = &[
        "windows",
        "program files",
        "program files (x86)",
        "programdata",
        "system volume information",
        "$recycle.bin",
        "recovery",
        "boot",
        "msocache",
    ];
    if FORBIDDEN_TOP_LEVEL_DIRS.contains(&first_lower.as_str()) {
        return false;
    }
    if (first_lower == "users" || first_lower == "home") && normal_components.len() <= 2 {
        return false;
    }

    for env_key in ["USERPROFILE", "HOME"] {
        if let Some(val) = std::env::var_os(env_key) {
            let home_dir = PathBuf::from(val);
            if !home_dir.as_os_str().is_empty() && crate::domain::same_path(path, &home_dir) {
                return false;
            }
        }
    }

    for env_key in [
        "WINDIR",
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "CommonProgramFiles",
        "CommonProgramFiles(x86)",
    ] {
        if let Some(val) = std::env::var_os(env_key) {
            let sys_dir = PathBuf::from(val);
            if !sys_dir.as_os_str().is_empty() && crate::domain::path_is_under(path, &sys_dir) {
                return false;
            }
        }
    }

    true
}

fn allow_bookshelf_assets(app: &tauri::AppHandle, root: &str) -> Result<(), String> {
    let trimmed = root.trim();
    if trimmed.is_empty() {
        return Err("资源根目录路径不能为空".to_string());
    }
    let path = PathBuf::from(trimmed);
    if !is_safe_asset_root(&path) {
        return Err(format!(
            "安全策略拒绝授权盘符根目录、系统目录或用户主目录根作为资源路径：{}",
            path.display()
        ));
    }
    app.asset_protocol_scope()
        .allow_directory(&path, true)
        .map_err(|err| format!("授权资源目录失败: {err}"))?;
    crate::archive_stream::register_authorized_comic_root(&path);
    Ok(())
}

fn collect_clean_extra_paths(extra_roots: Option<&[String]>) -> Option<Vec<PathBuf>> {
    extra_roots.map(|list| {
        list.iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect()
    })
}

fn resolve_bookshelf_extra_paths(
    bookshelf_root: &str,
    extra_roots: Option<&[String]>,
) -> Vec<PathBuf> {
    if let Some(explicit) = collect_clean_extra_paths(extra_roots) {
        return explicit;
    }
    let next_path = PathBuf::from(bookshelf_root.trim());
    let switched = get_active_bookshelf_root()
        .as_deref()
        .is_some_and(|prev| !crate::domain::same_path(prev, &next_path));
    if switched {
        Vec::new()
    } else {
        get_active_extra_bookshelf_roots()
    }
}

fn sync_active_bookshelf_context(
    bookshelf_root: &str,
    extra_paths: &[PathBuf],
    resolved_db: &std::path::Path,
    run_legacy_migration: bool,
) {
    let trimmed = bookshelf_root.trim();
    if trimmed.is_empty() {
        return;
    }
    switch_active_bookshelf_root(trimmed);
    set_active_extra_bookshelf_roots(extra_paths);
    set_active_library_database_path(resolved_db);

    let root_path = PathBuf::from(trimmed);
    let mut authorized_roots = Vec::with_capacity(1 + extra_paths.len());
    authorized_roots.push(root_path.clone());
    for extra in extra_paths {
        if !authorized_roots
            .iter()
            .any(|existing| crate::domain::same_path(existing, extra))
        {
            authorized_roots.push(extra.clone());
        }
    }
    crate::archive_stream::replace_authorized_comic_roots(&authorized_roots);

    if run_legacy_migration && resolved_db.is_file() {
        let candidates = crate::mangacon::migration::discover_legacy_mangacon_candidates();
        if !candidates.is_empty() {
            let _ = crate::mangacon::migration::migrate_legacy_mangacon_into_library_with_extras(
                resolved_db,
                &root_path,
                extra_paths,
                &candidates,
            );
        }
    }

    crate::lan_server::refresh_lan_server_if_running(&root_path, extra_paths, Some(resolved_db));
}

fn resolve_active_or_explicit_bookshelf_db(
    bookshelf_root: Option<&str>,
    database_path: Option<&str>,
) -> Result<(PathBuf, PathBuf), String> {
    let root_path = bookshelf_root
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(get_active_bookshelf_root)
        .ok_or_else(|| "尚未打开书架，无法定位书架目录".to_string())?;

    let db_path = if let Some(explicit_db) = database_path.map(str::trim).filter(|s| !s.is_empty()) {
        PathBuf::from(explicit_db)
    } else if let Some(active_db) = get_active_library_database_path() {
        if get_active_bookshelf_root().is_some_and(|root| crate::domain::same_path(&root, &root_path)) {
            active_db
        } else {
            crate::config::resolve_database_path(&root_path, None)
        }
    } else {
        crate::config::resolve_database_path(&root_path, None)
    };
    Ok((root_path, db_path))
}

fn should_stop_workers_for_root_switch(
    current: Option<&std::path::Path>,
    next: &std::path::Path,
) -> bool {
    current.is_some_and(|existing| !crate::domain::same_path(existing, next))
}

fn switch_active_bookshelf_root_with(
    next_root: &str,
    get_current: impl FnOnce() -> Option<PathBuf>,
    stop_workers: impl FnOnce(),
    set_next: impl FnOnce(&std::path::Path),
) {
    let trimmed = next_root.trim();
    if trimmed.is_empty() {
        return;
    }
    let next_path = PathBuf::from(trimmed);
    let current = get_current();
    if should_stop_workers_for_root_switch(current.as_deref(), &next_path) {
        stop_workers();
    }
    set_next(&next_path);
}

fn switch_active_bookshelf_root(next_root: &str) {
    switch_active_bookshelf_root_with(
        next_root,
        crate::mangacon::worker_state::get_active_bookshelf_root,
        || {
            stop_and_wait_native_workers(std::time::Duration::from_secs(3));
        },
        |path| set_active_bookshelf_root(path),
    );
}

#[tauri::command]
async fn load_library(
    app: tauri::AppHandle,
    bookshelf_root: String,
    database_path: Option<String>,
    extra_roots: Option<Vec<String>>,
) -> Result<LoadLibraryResult, String> {
    let generation = app
        .state::<LibraryDbState>()
        .load_generation
        .fetch_add(1, Ordering::SeqCst)
        + 1;
    let extra_paths = resolve_bookshelf_extra_paths(&bookshelf_root, extra_roots.as_deref());
    let _ = allow_bookshelf_assets(&app, &bookshelf_root);
    for extra in &extra_paths {
        let _ = allow_bookshelf_assets(&app, &extra.to_string_lossy());
    }
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<LoadLibraryResult> {
        let root_path = PathBuf::from(&bookshelf_root);
        let resolved_db = crate::config::resolve_database_path(
            &root_path,
            database_path.as_deref().map(std::path::Path::new),
        );
        let state = app.state::<LibraryDbState>();
        {
            let _activation = state.activation.lock().unwrap_or_else(|e| e.into_inner());
            if generation != state.load_generation.load(Ordering::SeqCst) {
                anyhow::bail!("已切换书架，跳过旧的加载请求");
            }
            app.state::<LibraryWatcherState>()
                .watcher
                .set_roots(root_path, &extra_paths);
            sync_active_bookshelf_context(
                &bookshelf_root,
                &extra_paths,
                &resolved_db,
                cfg!(not(test)),
            );
        }
        if !resolved_db.is_file() {
            return Ok(LoadLibraryResult {
                database_path: resolved_db.to_string_lossy().into_owned(),
                bookshelf_root,
                comics: Vec::new(),
                baseline_completed: false,
            });
        }
        let db_str = resolved_db.to_string_lossy().into_owned();
        state.ensure_initialized(&db_str)?;
        crate::library::try_sync_mangacon_metadata(Some(&resolved_db), &resolved_db);
        let (comics, baseline_completed) = state.with_read(&db_str, |db| {
            Ok((db.list_comics()?, db.baseline_completed_at()?.is_some()))
        })?;
        Ok(LoadLibraryResult {
            database_path: db_str,
            bookshelf_root,
            comics,
            baseline_completed,
        })
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn scan_library(
    app: tauri::AppHandle,
    control: State<'_, ScanControl>,
    bookshelf_root: String,
    database_path: Option<String>,
    extra_roots: Option<Vec<String>>,
    _full_scan: Option<bool>,
) -> Result<ScanLibraryResult, String> {
    let extra_paths = collect_clean_extra_paths(extra_roots.as_deref()).unwrap_or_default();
    let _ = allow_bookshelf_assets(&app, &bookshelf_root);
    for extra in &extra_paths {
        let _ = allow_bookshelf_assets(&app, &extra.to_string_lossy());
    }
    control.requested.store(false, Ordering::SeqCst);
    let flag = control.requested.clone();
    let emit_app = app.clone();
    let extras: Vec<String> = extra_paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    tauri::async_runtime::spawn_blocking(move || {
        let root_path = PathBuf::from(&bookshelf_root);
        let resolved_db = crate::config::resolve_database_path(
            &root_path,
            database_path.as_deref().map(std::path::Path::new),
        );
        let state = app.state::<LibraryDbState>();
        let active = || {
            get_active_library_database_path()
                .is_some_and(|path| crate::domain::same_path(&path, &resolved_db))
        };
        if !active() {
            anyhow::bail!("书架已切换，请重新扫描");
        }
        let result = scan_library_with_progress(
            &bookshelf_root,
            database_path.as_deref(),
            &extras,
            |progress| {
                let _ = emit_app.emit("library-scan-progress", progress);
                !flag.load(Ordering::SeqCst) && active()
            },
        )?;
        if cfg!(not(test)) && resolved_db.is_file() {
            let candidates = crate::mangacon::migration::discover_legacy_mangacon_candidates();
            if !candidates.is_empty() {
                let _ =
                    crate::mangacon::migration::migrate_legacy_mangacon_into_library_with_extras(
                        &resolved_db,
                        &root_path,
                        &extra_paths,
                        &candidates,
                    );
            }
        }
        let _activation = state.activation.lock().unwrap_or_else(|e| e.into_inner());
        if active() {
            let current_extras = get_active_extra_bookshelf_roots();
            app.state::<LibraryWatcherState>()
                .watcher
                .set_roots(root_path.clone(), &current_extras);
            crate::lan_server::refresh_lan_server_if_running(
                &root_path,
                &current_extras,
                Some(&resolved_db),
            );
        }
        Ok::<ScanLibraryResult, anyhow::Error>(result)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
fn cancel_library_scan(control: State<'_, ScanControl>) {
    control.requested.store(true, Ordering::SeqCst);
}

#[tauri::command]
fn allow_asset_root(app: tauri::AppHandle, path: String) -> Result<(), String> {
    allow_bookshelf_assets(&app, &path)
}

#[tauri::command]
async fn pick_directory(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let picked = rfd::FileDialog::new()
            .set_title("选择书架文件夹")
            .pick_folder()
            .map(|path| path.to_string_lossy().into_owned());
        let _ = tx.send(picked);
    })
    .map_err(|err| err.to_string())?;
    rx.recv().map_err(|err| err.to_string())
}

#[tauri::command]
async fn pick_cover_image_file(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let picked = rfd::FileDialog::new()
            .set_title("选择封面图片")
            .add_filter("图片文件", &["jpg", "jpeg", "png", "webp", "gif", "bmp"])
            .pick_file()
            .map(|path| path.to_string_lossy().into_owned());
        let _ = tx.send(picked);
    })
    .map_err(|err| err.to_string())?;
    let picked = rx.recv().map_err(|err| err.to_string())?;
    if let Some(ref selected) = picked {
        if is_unc_or_device_path(selected) {
            return Err("安全策略不支持选择网络共享 (UNC) 路径作为封面图片".to_string());
        }
        register_picked_cover_image(std::path::Path::new(selected));
    }
    Ok(picked)
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    open_path_inner(path)
}

#[tauri::command]
fn path_is_directory(path: String) -> bool {
    PathBuf::from(path).is_dir()
}

#[tauri::command]
async fn scan_local_chapters(
    comic_id: String,
    comic_directory: String,
    database_path: Option<String>,
    force: Option<bool>,
) -> Result<Vec<Chapter>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        load_or_scan_chapters(
            &comic_id,
            comic_directory,
            database_path.as_deref(),
            force.unwrap_or(false),
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn list_chapter_pages(
    app: tauri::AppHandle,
    chapter_path: String,
    bookshelf_root: Option<String>,
) -> Result<Vec<String>, String> {
    if let Some(ref root) = bookshelf_root {
        if !root.trim().is_empty() {
            let _ = allow_bookshelf_assets(&app, root);
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        list_chapter_pages_with_progress(
            chapter_path,
            bookshelf_root.as_deref(),
            |progress| {
                let _ = app.emit("library-extract-progress", progress);
            },
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn list_chapter_page_metas(
    app: tauri::AppHandle,
    chapter_path: String,
    bookshelf_root: Option<String>,
) -> Result<Vec<ChapterPageMeta>, String> {
    if let Some(ref root) = bookshelf_root {
        if !root.trim().is_empty() {
            let _ = allow_bookshelf_assets(&app, root);
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        crate::archive_stream::list_chapter_page_metas_with_progress(
            chapter_path,
            bookshelf_root.as_deref(),
            |progress| {
                let _ = app.emit("library-extract-progress", progress);
            },
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn pack_loose_chapters_to_cbz(
    app: tauri::AppHandle,
    bookshelf_root: String,
    comic_id: Option<String>,
    database_path: Option<String>,
    extra_roots: Option<Vec<String>>,
    manga_con_database_path: Option<String>,
) -> Result<PackCbzReport, String> {
    let _ = allow_bookshelf_assets(&app, &bookshelf_root);
    for extra in extra_roots.iter().flatten() {
        let _ = allow_bookshelf_assets(&app, extra);
    }
    let extras = extra_roots.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        pack_loose_chapters_to_cbz_inner(
            &bookshelf_root,
            comic_id.as_deref(),
            database_path.as_deref(),
            &extras,
            manga_con_database_path.as_deref(),
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn peek_chapter_first_page(chapter_path: String) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        find_first_image_page(PathBuf::from(chapter_path))
            .map(|page| page.map(|path| path.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn get_page_thumbnails(
    app: tauri::AppHandle,
    bookshelf_root: String,
    page_paths: Vec<String>,
) -> Result<Vec<String>, String> {
    let _ = allow_bookshelf_assets(&app, &bookshelf_root);
    tauri::async_runtime::spawn_blocking(move || {
        get_or_create_page_thumbnails(&bookshelf_root, &page_paths)
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn save_read_progress(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
    chapter_id: String,
    page: u32,
) -> Result<Option<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| {
                db.save_read_progress(&comic_id, &chapter_id, page)
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn mark_chapters_read_up_to(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
    chapter_id: String,
) -> Result<Option<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| {
                db.mark_chapters_read_up_to(&comic_id, &chapter_id)
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn update_comic_metadata(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
    name: Option<String>,
    author: Option<String>,
    tags: Option<Vec<String>>,
    series_status: Option<String>,
    write_comic_info: Option<bool>,
) -> Result<Option<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let parsed_status = series_status.as_deref().map(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                None
            } else {
                SeriesStatus::from_db_value(trimmed)
            }
        });
        let should_write_xml = write_comic_info.unwrap_or(true);
        let state = app.state::<LibraryDbState>();
        let updated = state
            .with_write(&database_path, |db| {
                db.update_comic_metadata_with_status(
                    &comic_id,
                    name.as_deref(),
                    author.as_deref(),
                    tags.as_deref(),
                    parsed_status,
                )
            })
            .map_err(|err| err.to_string())?;

        // Write ComicInfo.xml atomically outside DB lock when comic local_path is a folder
        if should_write_xml {
            if let Some(ref comic) = updated {
                if let Some(ref dir) = comic.local_path {
                    if dir.is_dir() {
                        let _ = crate::comic_info::write_comic_info_to_directory(dir, comic);
                    }
                }
            }
        }
        Ok(updated)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn set_comic_favorite(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
    favorited: bool,
) -> Result<Option<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| db.set_comic_favorite(&comic_id, favorited))
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn set_reader_prefs(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
    reading_direction: ReadingDirection,
    fit_mode: FitMode,
    read_mode: Option<ReadMode>,
    spread_offset: Option<bool>,
    image_filter: Option<String>,
    scroll_width: Option<u32>,
) -> Result<Option<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| {
                let filter_param = image_filter.as_deref().map(|raw| {
                    let trimmed = raw.trim();
                    (!trimmed.is_empty()).then_some(trimmed)
                });
                let scroll_width_param = scroll_width.map(|w| (w > 0).then_some(w));
                db.set_reader_prefs_full(
                    &comic_id,
                    reading_direction,
                    fit_mode,
                    read_mode.unwrap_or(ReadMode::Page),
                    spread_offset,
                    filter_param,
                    scroll_width_param,
                )
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn clear_read_progress(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
) -> Result<Option<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| db.clear_read_progress(&comic_id))
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn dismiss_comic_update(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
) -> Result<Option<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| db.dismiss_comic_update(&comic_id))
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn dismiss_all_comic_updates(
    app: tauri::AppHandle,
    database_path: String,
) -> Result<Vec<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| {
                db.dismiss_all_shelf_updates()?;
                db.list_comics()
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteMissingComicsResult {
    pub deleted: usize,
    pub comics: Vec<Comic>,
}

#[allow(clippy::too_many_arguments)]
fn execute_delete_comic(
    state: &LibraryDbState,
    database_path: &str,
    comic_id: &str,
    bookshelf_root: Option<&str>,
    extra_roots: Vec<PathBuf>,
    manga_con_database_path: Option<&str>,
    delete_files: bool,
    force_permanent_delete: bool,
) -> anyhow::Result<DeleteLibraryComicResult> {
    let Some(comic) = state.with_existing_read(database_path, |db| db.get_comic(comic_id))? else {
        return Ok(DeleteLibraryComicResult {
            deleted_disk_files: false,
            deleted_disk_path: None,
            removed_mangacon_entries: 0,
            cancelled_tasks: 0,
        });
    };

    let db_path = std::path::Path::new(database_path);
    let root_buf = bookshelf_root
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let mc_db = resolve_mangacon_database_path_for_library(
        manga_con_database_path,
        Some(db_path),
        root_buf.as_deref(),
    );

    let was_running_for_delete = if let Some(ref found) = comic {
        let tracking_uri = found
            .source_uri
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.to_ascii_lowercase().starts_with("local:"))
            .or_else(|| {
                let trimmed = found.id.trim();
                (!trimmed.is_empty() && !trimmed.to_ascii_lowercase().starts_with("local:"))
                    .then_some(trimmed)
            });
        let had_active_tracking = tracking_uri.is_some()
            || (mc_db.is_file()
                && has_mangacon_comic_tracking(
                    &mc_db,
                    found.source_uri.as_deref().or(Some(found.id.as_str())),
                    Some(found.location.as_str()),
                ));
        let running = had_active_tracking && is_mangacon_running();
        if running {
            stop_and_wait_native_workers(std::time::Duration::from_secs(3));
        }
        running
    } else {
        false
    };

    let result = delete_library_comic_with_files_options(
        db_path,
        comic_id,
        root_buf.as_deref(),
        &extra_roots,
        manga_con_database_path.map(std::path::Path::new),
        delete_files,
        force_permanent_delete,
    )?;

    if was_running_for_delete
        && mc_db.is_file()
        && !is_mangacon_offline_mode(&mc_db)
        && !mangacon::worker_state::is_native_downloader_user_paused()
        && has_runnable_unfinished_tasks(
            &mc_db,
            &mangacon::worker_state::get_tripped_download_sources(),
        )
    {
        let _ = launch_native_downloader(&mc_db, false);
    }

    Ok(result)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn delete_library_comic(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
    bookshelf_root: Option<String>,
    extra_roots: Option<Vec<String>>,
    manga_con_database_path: Option<String>,
    delete_files: Option<bool>,
    force_permanent_delete: Option<bool>,
) -> Result<DeleteLibraryComicResult, String> {
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<DeleteLibraryComicResult> {
        let state = app.state::<LibraryDbState>();
        let extras = collect_clean_extra_paths(extra_roots.as_deref())
            .unwrap_or_else(get_active_extra_bookshelf_roots);
        execute_delete_comic(
            &state,
            &database_path,
            &comic_id,
            bookshelf_root.as_deref(),
            extras,
            manga_con_database_path.as_deref(),
            delete_files.unwrap_or(false),
            force_permanent_delete.unwrap_or(false),
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn delete_comic(
    app: tauri::AppHandle,
    bookshelf_root: Option<String>,
    extra_roots: Option<Vec<String>>,
    comic_id: String,
    delete_files: Option<bool>,
    force_permanent_delete: Option<bool>,
) -> Result<DeleteLibraryComicResult, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<DeleteLibraryComicResult, String> {
        let (root_path, db_path) =
            resolve_active_or_explicit_bookshelf_db(bookshelf_root.as_deref(), None)?;
        let root_str = root_path.to_string_lossy().into_owned();
        let db_str = db_path.to_string_lossy().into_owned();
        let extras = collect_clean_extra_paths(extra_roots.as_deref())
            .unwrap_or_else(get_active_extra_bookshelf_roots);
        let state = app.state::<LibraryDbState>();
        execute_delete_comic(
            &state,
            &db_str,
            &comic_id,
            Some(&root_str),
            extras,
            None,
            delete_files.unwrap_or(false),
            force_permanent_delete.unwrap_or(false),
        )
        .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn delete_missing_comics(
    app: tauri::AppHandle,
    database_path: String,
    expected_ids: Vec<String>,
    manga_con_database_path: Option<String>,
) -> Result<DeleteMissingComicsResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        let mc_path = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            Some(std::path::Path::new(&database_path)),
            None,
        );
        state
            .with_write(&database_path, |db| {
                let root =
                    get_active_bookshelf_root().ok_or_else(|| anyhow::anyhow!("请先打开书架"))?;
                if !get_active_library_database_path().is_some_and(|p| {
                    crate::domain::same_path(&p, std::path::Path::new(&database_path))
                }) {
                    anyhow::bail!("书架已切换，请重新确认清理范围");
                }
                let mut roots = get_active_extra_bookshelf_roots();
                roots.push(root);
                for root in &roots {
                    crate::library::ensure_root_online(root)?;
                }
                let mut confirmed: std::collections::HashSet<_> =
                    expected_ids.into_iter().collect();
                for comic in db.list_comics()?.iter().filter(|c| {
                    c.scan_status == crate::domain::ScanStatus::Missing
                        && c.local_path
                            .as_ref()
                            .is_none_or(|p| p.as_os_str().is_empty())
                }) {
                    if !confirmed.remove(&comic.id) {
                        anyhow::bail!("待清理书目已变化，请刷新后重新确认");
                    }
                    let original = comic.id.strip_prefix("local:").map(std::path::Path::new);
                    if original.is_some_and(|path| {
                        !matches!(path.try_exists(), Ok(false))
                            || !roots.iter().any(|root| {
                                path.parent().is_some_and(|parent| {
                                    crate::domain::normalize_path_key(parent)
                                        == crate::domain::normalize_path_key(root)
                                })
                            })
                    }) || roots
                        .iter()
                        .any(|root| !matches!(root.join(&comic.location).try_exists(), Ok(false)))
                    {
                        anyhow::bail!("发现可能已恢复的书目「{}」，请重新扫描后再清理", comic.name);
                    }
                }
                if !confirmed.is_empty() {
                    anyhow::bail!("待清理书目已变化，请刷新后重新确认");
                }
                let deleted = crate::library::delete_missing_comics_on_db(db, Some(&mc_path))?;
                let comics = db.list_comics()?;
                Ok(DeleteMissingComicsResult { deleted, comics })
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn database_storage_stats(
    app: tauri::AppHandle,
    database_path: String,
) -> Result<DatabaseStorageStats, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .read_storage_stats_or_empty(&database_path)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn compact_library_database(
    app: tauri::AppHandle,
    database_path: String,
) -> Result<DatabaseStorageStats, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state.clear_read_pool_for(&database_path);
        let stats = state
            .with_write(&database_path, |db| db.compact())
            .map_err(|err| err.to_string())?;
        state.clear_read_pool_for(&database_path);
        Ok(stats)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn list_cover_candidates(comic_directory: String) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || cover_candidates_inner(comic_directory))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn set_comic_cover(
    app: tauri::AppHandle,
    bookshelf_root: String,
    database_path: String,
    comic_id: String,
    source_path: String,
) -> Result<Option<Comic>, String> {
    let _ = allow_bookshelf_assets(&app, &bookshelf_root);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        let authorized_roots = crate::archive_stream::authorized_comic_roots_snapshot();
        set_comic_cover_inner(
            &state,
            &bookshelf_root,
            &database_path,
            &comic_id,
            &source_path,
            &authorized_roots,
        )
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn set_comic_cover_bytes(
    app: tauri::AppHandle,
    bookshelf_root: String,
    database_path: String,
    comic_id: String,
    image_bytes: Vec<u8>,
) -> Result<Option<Comic>, String> {
    if image_bytes.is_empty() {
        return Err("剪贴板图片内容为空".to_string());
    }
    if image_bytes.len() > 32 * 1024 * 1024 {
        return Err("封面图片体积超过 32MB 限制".to_string());
    }
    let _ = allow_bookshelf_assets(&app, &bookshelf_root);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        let exists = state
            .with_existing_read(&database_path, |db| Ok(db.get_comic(&comic_id)?.is_some()))
            .map_err(|err| err.to_string())?
            .unwrap_or(false);
        if !exists {
            return Ok(None);
        }

        // Decode & resize clipboard image bytes to 480px JPEG OUTSIDE all database locks
        let generated_cover =
            write_cover_thumbnail_from_bytes(&bookshelf_root, &comic_id, &image_bytes)
                .map_err(|err| format!("解析或生成剪贴板封面失败: {err}"))?;

        state
            .with_write(&database_path, |db| {
                db.update_comic_cover(&comic_id, Some(&generated_cover))
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn library_cache_stats(
    bookshelf_root: String,
    extra_roots: Option<Vec<String>>,
) -> Result<CacheStats, String> {
    let extra_paths = resolve_bookshelf_extra_paths(&bookshelf_root, extra_roots.as_deref());
    tauri::async_runtime::spawn_blocking(move || {
        cache_stats_inner(bookshelf_root, extra_paths.as_slice())
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn clear_library_cache(
    bookshelf_root: String,
    extra_roots: Option<Vec<String>>,
) -> Result<CacheStats, String> {
    let extra_paths = resolve_bookshelf_extra_paths(&bookshelf_root, extra_roots.as_deref());
    tauri::async_runtime::spawn_blocking(move || {
        clear_extract_cache_inner(bookshelf_root, extra_paths.as_slice(), Some(0))
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
fn get_app_version() -> String {
    app_version().to_string()
}

#[tauri::command]
async fn check_local_installer_updates(
    search_path: Option<String>,
) -> Result<LocalUpdateCheckResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        check_available_updates_with_options(app_version(), search_path.as_deref())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn open_local_installer(path: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        if path.starts_with("http://") || path.starts_with("https://") {
            let raw_name = path
                .split(['?', '#'])
                .next()
                .unwrap_or(&path)
                .rsplit('/')
                .next()
                .unwrap_or("MangaShelf-setup.exe");
            let file_name = raw_name.replace("%20", " ");
            return download_and_install_update(&path, &file_name);
        }
        crate::update::open_local_installer(path)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeDownloaderAck {
    pub found: bool,
    pub clicked: bool,
    pub dialog_title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueMangaConUpdatesCommandResult {
    pub backup_path: String,
    pub total_updates: usize,
    pub queued: usize,
    pub skipped_existing: usize,
    pub cleared_update_markers: usize,
    pub launched: bool,
    pub launch_pid: Option<u32>,
    pub confirm: NativeDownloaderAck,
    pub tasks: Vec<QueuedMangaConTask>,
    pub affected_locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairMangaConFailedTasksCommandResult {
    pub backup_path: String,
    pub total_failed: usize,
    pub requeued: usize,
    pub launched: bool,
    pub launch_pid: Option<u32>,
    pub confirm: NativeDownloaderAck,
    pub tasks: Vec<RequeuedMangaConRepairTask>,
    pub affected_locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeMangaConUnfinishedTasksCommandResult {
    pub backup_path: String,
    pub total_unfinished: usize,
    pub resume_configured: bool,
    pub launched: bool,
    pub launch_pid: Option<u32>,
    pub confirm: NativeDownloaderAck,
    pub affected_locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearMangaConFinishedTasksResult {
    pub cleared: usize,
    pub affected_locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportMangaConUrlCommandResult {
    pub backup_path: String,
    pub manga_id: Option<i64>,
    pub uri: String,
    pub name: String,
    pub location: String,
    pub added_to_favorites: bool,
    pub total_volumes_saved: usize,
    pub queued: usize,
    pub skipped_existing: usize,
    pub launched: bool,
    pub launch_pid: Option<u32>,
    pub confirm: NativeDownloaderAck,
    pub tasks: Vec<QueuedMangaConTask>,
    pub affected_locations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_comic_id: Option<String>,
}

#[tauri::command]
async fn sync_targeted_library(
    app: tauri::AppHandle,
    control: State<'_, ScanControl>,
    bookshelf_root: String,
    database_path: Option<String>,
    extra_roots: Option<Vec<String>>,
    manga_con_database_path: Option<String>,
    target_locations: Option<Vec<String>>,
) -> Result<ScanLibraryResult, String> {
    let extra_paths = collect_clean_extra_paths(extra_roots.as_deref()).unwrap_or_default();
    let _ = allow_bookshelf_assets(&app, &bookshelf_root);
    for extra in &extra_paths {
        let _ = allow_bookshelf_assets(&app, &extra.to_string_lossy());
    }
    control.requested.store(false, Ordering::SeqCst);
    let flag = control.requested.clone();
    let emit_app = app.clone();
    let extras: Vec<String> = extra_paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let locations = target_locations.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        let resolved_db = crate::config::resolve_database_path(
            std::path::Path::new(&bookshelf_root),
            database_path.as_deref().map(std::path::Path::new),
        );
        if !get_active_library_database_path()
            .is_some_and(|p| crate::domain::same_path(&p, &resolved_db))
        {
            anyhow::bail!("书架已切换，请重新同步");
        }
        sync_targeted_library_with_progress(
            &bookshelf_root,
            database_path.as_deref(),
            &extras,
            manga_con_database_path.as_deref(),
            &locations,
            |progress| {
                let _ = emit_app.emit("library-scan-progress", progress);
                !flag.load(Ordering::SeqCst)
            },
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn sync_targeted_library_delta(
    app: tauri::AppHandle,
    control: State<'_, ScanControl>,
    bookshelf_root: Option<String>,
    extra_roots: Option<Vec<String>>,
    target_paths: Vec<String>,
) -> Result<LibraryDelta, String> {
    let (root_path, resolved_db) =
        resolve_active_or_explicit_bookshelf_db(bookshelf_root.as_deref(), None)?;
    let root_str = root_path.to_string_lossy().into_owned();
    let extra_paths = resolve_bookshelf_extra_paths(&root_str, extra_roots.as_deref());
    let _ = allow_bookshelf_assets(&app, &root_str);
    for extra in &extra_paths {
        let _ = allow_bookshelf_assets(&app, &extra.to_string_lossy());
    }
    control.requested.store(false, Ordering::SeqCst);
    let flag = control.requested.clone();
    let emit_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if !get_active_library_database_path()
            .is_some_and(|p| crate::domain::same_path(&p, &resolved_db))
        {
            anyhow::bail!("书架已切换，请重新同步");
        }
        sync_targeted_library_delta_inner(
            &root_path,
            Some(&resolved_db),
            &extra_paths,
            None::<&std::path::Path>,
            &target_paths,
            |progress| {
                let _ = emit_app.emit("library-scan-progress", progress);
                !flag.load(Ordering::SeqCst)
            },
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn record_reading_telemetry(
    app: tauri::AppHandle,
    bookshelf_root: Option<String>,
    comic_id: String,
    chapter_id: String,
    newly_read_pages: usize,
    duration_seconds: u64,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let Ok((_root, db_path)) =
            resolve_active_or_explicit_bookshelf_db(bookshelf_root.as_deref(), None)
        else {
            return Ok(());
        };
        if !db_path.is_file() {
            return Ok(());
        }
        let db_str = db_path.to_string_lossy().into_owned();
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&db_str, |db| {
                db.record_reading_telemetry(
                    &comic_id,
                    &chapter_id,
                    newly_read_pages,
                    duration_seconds,
                )
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
fn get_desktop_integration_prefs() -> DesktopIntegrationPrefs {
    crate::desktop_prefs::get_desktop_integration_prefs()
}

#[tauri::command]
fn set_desktop_integration_prefs(
    prefs: DesktopIntegrationPrefs,
) -> Result<DesktopIntegrationPrefs, String> {
    crate::desktop_prefs::set_desktop_integration_prefs(prefs)
}

#[tauri::command]
fn get_lan_server_status() -> LanServerStatus {
    crate::lan_server::get_lan_server_status()
}

#[tauri::command]
async fn configure_lan_server(
    bookshelf_root: Option<String>,
    extra_roots: Option<Vec<String>>,
    config: LanServerConfig,
) -> Result<LanServerStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let root_opt = bookshelf_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(get_active_bookshelf_root);
        let extras = collect_clean_extra_paths(extra_roots.as_deref())
            .unwrap_or_else(get_active_extra_bookshelf_roots);
        let db_opt = root_opt.as_deref().and_then(|root| {
            get_active_library_database_path()
                .filter(|active_db| crate::domain::path_is_under(active_db, root))
        });
        crate::lan_server::configure_lan_server(
            config,
            root_opt.as_deref(),
            &extras,
            db_opt.as_deref(),
        )
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn slim_comics_to_webp_cbz(
    app: tauri::AppHandle,
    bookshelf_root: Option<String>,
    extra_roots: Option<Vec<String>>,
    comic_ids: Option<Vec<String>>,
    force_permanent_delete: Option<bool>,
    database_path: Option<String>,
    manga_con_database_path: Option<String>,
) -> Result<WebpSlimReport, String> {
    let (root_path, db_path) = resolve_active_or_explicit_bookshelf_db(
        bookshelf_root.as_deref(),
        database_path.as_deref(),
    )?;
    let root_str = root_path.to_string_lossy().into_owned();
    let extra_paths = resolve_bookshelf_extra_paths(&root_str, extra_roots.as_deref());
    let _ = allow_bookshelf_assets(&app, &root_str);
    for extra in &extra_paths {
        let _ = allow_bookshelf_assets(&app, &extra.to_string_lossy());
    }
    let mc_db = resolve_mangacon_database_path_for_library(
        manga_con_database_path.as_deref(),
        Some(&db_path),
        Some(&root_path),
    );
    let emit_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        slim_comics_to_webp_cbz_with_options(
            &root_path,
            comic_ids.as_deref(),
            Some(&db_path),
            &extra_paths,
            Some(&mc_db),
            force_permanent_delete.unwrap_or(false),
            |progress| {
                let _ = emit_app.emit("library://webp-slim-progress", progress);
            },
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn get_mangacon_overview(
    manga_con_database_path: Option<String>,
    executable_path: Option<String>,
    library_database_path: Option<String>,
    include_local_gaps: Option<bool>,
) -> Result<MangaConOverview, String> {
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<MangaConOverview> {
        let lib_db = library_database_path.as_deref().map(std::path::Path::new);
        read_mangacon_overview(
            manga_con_database_path.as_deref(),
            executable_path.as_deref(),
            lib_db,
            include_local_gaps.unwrap_or(false),
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

fn launch_native_downloader(
    db_path: &std::path::Path,
    reset_guards: bool,
) -> (bool, Option<u32>, NativeDownloaderAck) {
    if reset_guards {
        mangacon::worker_state::reset_native_downloader_session_guards();
    }
    let pid = spawn_native_task_downloader(db_path.to_path_buf());
    (
        true,
        Some(pid),
        NativeDownloaderAck {
            found: true,
            clicked: true,
            dialog_title: Some("MangaShelf.NativeDownloader".to_string()),
        },
    )
}

#[tauri::command]
async fn queue_mangacon_updates(
    manga_con_database_path: Option<String>,
    _executable_path: Option<String>,
    library_database_path: Option<String>,
    selected_volume_ids: Option<Vec<i64>>,
    include_local_gaps: Option<bool>,
    max_updates: Option<u32>,
    prefer_native_webp: Option<bool>,
) -> Result<QueueMangaConUpdatesCommandResult, String> {
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<QueueMangaConUpdatesCommandResult> {
        let lib_db = library_database_path.as_deref().map(std::path::Path::new);
        let db_path = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            lib_db,
            None,
        );
        let was_running = is_mangacon_running();
        let queue = queue_updates_with_options(
            &db_path,
            lib_db,
            QueueUpdatesOptions {
                selected_volume_ids,
                include_local_gaps: include_local_gaps.unwrap_or(false),
                max_updates,
                prefer_native_webp,
            },
        )?;
        let should_refresh_mangacon = was_running
            || queue.queued > 0
            || queue.skipped_existing > 0
            || queue.cleared_update_markers > 0;
        let (launched, launch_pid, confirm) = if should_refresh_mangacon {
            launch_native_downloader(&db_path, true)
        } else {
            (
                false,
                None,
                NativeDownloaderAck {
                    found: false,
                    clicked: false,
                    dialog_title: None,
                },
            )
        };

        Ok(QueueMangaConUpdatesCommandResult {
            backup_path: queue.backup_path,
            total_updates: queue.total_updates,
            queued: queue.queued,
            skipped_existing: queue.skipped_existing,
            cleared_update_markers: queue.cleared_update_markers,
            launched,
            launch_pid,
            confirm,
            tasks: queue.tasks,
            affected_locations: queue.affected_locations,
        })
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn repair_mangacon_failed_tasks(
    manga_con_database_path: Option<String>,
    _executable_path: Option<String>,
    max_tasks: Option<u32>,
) -> Result<RepairMangaConFailedTasksCommandResult, String> {
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<RepairMangaConFailedTasksCommandResult> {
        let db_path = resolve_mangacon_database_path(manga_con_database_path.as_deref());
        let was_running = is_mangacon_running();
        let repair = requeue_failed_tasks_for_repair(&db_path, max_tasks)?;
        let (launched, launch_pid, confirm) = if repair.requeued > 0 || was_running {
            launch_native_downloader(&db_path, true)
        } else {
            (
                false,
                None,
                NativeDownloaderAck {
                    found: false,
                    clicked: false,
                    dialog_title: None,
                },
            )
        };

        Ok(RepairMangaConFailedTasksCommandResult {
            backup_path: repair.backup_path,
            total_failed: repair.total_failed,
            requeued: repair.requeued,
            launched,
            launch_pid,
            confirm,
            tasks: repair.tasks,
            affected_locations: repair.affected_locations,
        })
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn resume_mangacon_unfinished_tasks(
    manga_con_database_path: Option<String>,
    _executable_path: Option<String>,
) -> Result<ResumeMangaConUnfinishedTasksCommandResult, String> {
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<ResumeMangaConUnfinishedTasksCommandResult> {
        let db_path = resolve_mangacon_database_path(manga_con_database_path.as_deref());
        let was_running = is_mangacon_running();
        let resume = prepare_unfinished_tasks_for_resume(&db_path)?;
        let (launched, launch_pid, confirm) = if resume.resume_configured || was_running {
            launch_native_downloader(&db_path, true)
        } else {
            (
                false,
                None,
                NativeDownloaderAck {
                    found: false,
                    clicked: false,
                    dialog_title: None,
                },
            )
        };

        Ok(ResumeMangaConUnfinishedTasksCommandResult {
            backup_path: resume.backup_path,
            total_unfinished: resume.total_unfinished,
            resume_configured: resume.resume_configured,
            launched,
            launch_pid,
            confirm,
            affected_locations: resume.affected_locations,
        })
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn clear_mangacon_finished_tasks(
    manga_con_database_path: Option<String>,
    _executable_path: Option<String>,
) -> Result<ClearMangaConFinishedTasksResult, String> {
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<ClearMangaConFinishedTasksResult> {
        let db_path = resolve_mangacon_database_path(manga_con_database_path.as_deref());
        let (cleared, affected_locations) = clear_finished_tasks(&db_path)?;
        Ok(ClearMangaConFinishedTasksResult {
            cleared,
            affected_locations,
        })
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn set_mangacon_webp_to_png(
    manga_con_database_path: Option<String>,
    _executable_path: Option<String>,
    enabled: bool,
) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<bool> {
        let db_path = resolve_mangacon_database_path(manga_con_database_path.as_deref());
        let result = set_mangacon_webp_to_png_inner(&db_path, enabled)?;
        Ok(result)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn launch_mangacon_app(
    manga_con_database_path: Option<String>,
    _executable_path: Option<String>,
    automatic: Option<bool>,
) -> Result<LaunchResult, String> {
    let epoch = mangacon::worker_state::current_worker_epoch();
    tauri::async_runtime::spawn_blocking(move || {
        let db_path = resolve_mangacon_database_path(manga_con_database_path.as_deref());
        mangacon::database::validate_update_target(&db_path).map_err(|err| err.to_string())?;
        if epoch != mangacon::worker_state::current_worker_epoch() {
            return Err("书架已切换，本次更新检测已取消".to_string());
        }
        if !automatic.unwrap_or(false) {
            mangacon::worker_state::set_native_downloader_user_paused(false);
        } else if !is_mangacon_running()
            && !mangacon::worker_state::is_native_downloader_stop_requested()
            && !mangacon::worker_state::is_native_downloader_user_paused()
            && has_runnable_unfinished_tasks(
                &db_path,
                &mangacon::worker_state::get_tripped_download_sources(),
            )
        {
            mangacon::worker_state::request_pending_update_check(true);
            let pid = spawn_native_task_downloader(db_path);
            return Ok(LaunchResult { pid });
        }
        let pid = spawn_native_update_checker(db_path);
        Ok(LaunchResult { pid })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn stop_mangacon_app() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(|| {
        mangacon::worker_state::set_native_downloader_user_paused(true);
        stop_mangacon_process();
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn parse_mangacon_url(
    url: String,
    manga_con_database_path: Option<String>,
    library_database_path: Option<String>,
    extra_roots: Option<Vec<String>>,
) -> Result<ParsedMangaUrlResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = library_database_path.as_deref().map(std::path::Path::new);
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            lib_db,
            None,
        );
        let extras = collect_clean_extra_paths(extra_roots.as_deref())
            .unwrap_or_else(get_active_extra_bookshelf_roots);
        fetch_and_parse_manga_url_with_extras(&url, Some(mc_db.as_path()), lib_db, &extras)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn import_mangacon_url(
    manga_con_database_path: Option<String>,
    _executable_path: Option<String>,
    request: ImportMangaConUrlRequest,
) -> Result<ImportMangaConUrlCommandResult, String> {
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<ImportMangaConUrlCommandResult> {
        let lib_db = request
            .library_database_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::Path::new);
        let db_path = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            lib_db,
            None,
        );
        let was_running = is_mangacon_running();
        let imported = import_parsed_manga_and_queue(&db_path, request)?;
        let should_launch = was_running || imported.queued > 0 || imported.skipped_existing > 0;
        let (launched, launch_pid, confirm) = if should_launch {
            launch_native_downloader(&db_path, true)
        } else {
            (
                false,
                None,
                NativeDownloaderAck {
                    found: false,
                    clicked: false,
                    dialog_title: None,
                },
            )
        };

        Ok(ImportMangaConUrlCommandResult {
            backup_path: imported.backup_path,
            manga_id: imported.manga_id,
            uri: imported.uri,
            name: imported.name,
            location: imported.location,
            added_to_favorites: imported.added_to_favorites,
            total_volumes_saved: imported.total_volumes_saved,
            queued: imported.queued,
            skipped_existing: imported.skipped_existing,
            launched,
            launch_pid,
            confirm,
            tasks: imported.tasks,
            affected_locations: imported.affected_locations,
            library_comic_id: imported.library_comic_id,
        })
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn discover_online_catalog(
    app: tauri::AppHandle,
    bookshelf_root: Option<String>,
    library_database_path: Option<String>,
    manga_con_database_path: Option<String>,
    extra_roots: Option<Vec<String>>,
    query: DiscoverQuery,
) -> Result<DiscoverCatalogResponse, String> {
    if let Some(ref root) = bookshelf_root {
        if !root.trim().is_empty() {
            let _ = allow_bookshelf_assets(&app, root);
        }
    }
    let extras = collect_clean_extra_paths(extra_roots.as_deref())
        .unwrap_or_else(get_active_extra_bookshelf_roots);
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = library_database_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::Path::new);
        let root_path = bookshelf_root
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::Path::new);
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            lib_db,
            root_path,
        );
        if is_mangacon_offline_mode(&mc_db) {
            return Ok(DiscoverCatalogResponse {
                items: Vec::new(),
                page: query.page.max(1),
                has_more: false,
                total_before_filter: 0,
                hidden_duplicate_count: 0,
                site_warnings: vec![
                    "当前已开启「纯离线阅读模式」，在线发现已暂停网络请求。如需浏览新漫请先在设置中关闭纯离线模式。"
                        .to_string(),
                ],
            });
        }
        Ok(discover_online_catalog_with_extras(
            &query,
            Some(mc_db.as_path()),
            lib_db,
            root_path,
            &extras,
        ))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn quick_import_discover_manga(
    app: tauri::AppHandle,
    bookshelf_root: Option<String>,
    library_database_path: Option<String>,
    manga_con_database_path: Option<String>,
    request: QuickImportDiscoverRequest,
) -> Result<QuickImportDiscoverResult, String> {
    if let Some(ref root) = bookshelf_root {
        if !root.trim().is_empty() {
            let _ = allow_bookshelf_assets(&app, root);
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = library_database_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::Path::new);
        let root_path = bookshelf_root
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::Path::new);
        if lib_db.is_some_and(|lib| {
            !get_active_library_database_path().is_some_and(|p| crate::domain::same_path(&p, lib))
        }) {
            return Err("书架已切换，请重新选择漫画".to_string());
        }
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            lib_db,
            root_path,
        );
        let res = quick_import_discover_manga_inner(&mc_db, lib_db, request, false, true);
        if res.status == "imported" || res.status == "queued" {
            crate::mangacon::dedup_index::bump_dedup_index_epoch();
        }
        Ok(res)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn batch_import_discover_mangas(
    app: tauri::AppHandle,
    bookshelf_root: Option<String>,
    library_database_path: Option<String>,
    manga_con_database_path: Option<String>,
    request: BatchImportDiscoverRequest,
) -> Result<BatchImportDiscoverResult, String> {
    if let Some(ref root) = bookshelf_root {
        if !root.trim().is_empty() {
            let _ = allow_bookshelf_assets(&app, root);
        }
    }
    let emit_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = library_database_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::Path::new);
        let root_path = bookshelf_root
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::Path::new);
        if lib_db.is_some_and(|lib| {
            !get_active_library_database_path().is_some_and(|p| crate::domain::same_path(&p, lib))
        }) {
            anyhow::bail!("书架已切换，请重新选择漫画");
        }
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            lib_db,
            root_path,
        );
        let res = batch_import_discover_mangas_inner(&mc_db, lib_db, request, |progress| {
            let _ = emit_app.emit("discover-import-progress", progress);
        });
        crate::mangacon::dedup_index::bump_dedup_index_epoch();
        res
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn cancel_mangacon_tasks(
    manga_con_database_path: Option<String>,
    task_ids: Option<Vec<i64>>,
    uri: Option<String>,
) -> Result<CancelMangaConTasksResult, String> {
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<CancelMangaConTasksResult> {
        let mc_db = resolve_mangacon_database_path(manga_con_database_path.as_deref());
        let active_hit = is_mangacon_running()
            && (mangacon::worker_state::get_native_task_progress().is_some_and(|progress| {
                cancellation_targets_task(
                    &mc_db,
                    progress.task_id,
                    task_ids.as_deref(),
                    uri.as_deref(),
                )
            }) || mangacon::worker_state::get_active_native_task_ids()
                .into_iter()
                .any(|active_id| {
                    cancellation_targets_task(
                        &mc_db,
                        active_id,
                        task_ids.as_deref(),
                        uri.as_deref(),
                    )
                }));
        if active_hit {
            stop_and_wait_native_workers(std::time::Duration::from_secs(3));
        }
        let result = cancel_mangacon_tasks_inner(&mc_db, task_ids, uri);
        crate::mangacon::dedup_index::bump_dedup_index_epoch();
        if active_hit
            && mc_db.is_file()
            && !is_mangacon_offline_mode(&mc_db)
            && !mangacon::worker_state::is_native_downloader_user_paused()
            && has_runnable_unfinished_tasks(
                &mc_db,
                &mangacon::worker_state::get_tripped_download_sources(),
            )
        {
            let _ = launch_native_downloader(&mc_db, false);
        }
        result
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn prioritize_mangacon_manga(
    manga_con_database_path: Option<String>,
    uri: String,
) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mc_db = resolve_mangacon_database_path(manga_con_database_path.as_deref());
        prioritize_mangacon_manga_inner(&mc_db, &uri)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn check_single_manga_update(
    manga_con_database_path: Option<String>,
    library_database_path: Option<String>,
    comic_id: String,
    location: String,
) -> Result<SingleMangaRemoteCheckResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = library_database_path.as_deref().map(std::path::Path::new);
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            lib_db,
            None,
        );
        check_single_manga_remote_update(&mc_db, lib_db, &comic_id, &location)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn scan_manga_duplicates(
    bookshelf_root: String,
    database_path: String,
    manga_con_database_path: Option<String>,
) -> Result<DuplicateScanReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = std::path::Path::new(&database_path);
        let root = std::path::Path::new(&bookshelf_root);
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            Some(lib_db),
            Some(root),
        );
        scan_duplicate_comics(&mc_db, lib_db, root)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn execute_manga_deduplicate(
    bookshelf_root: String,
    database_path: String,
    manga_con_database_path: Option<String>,
    request: ExecuteDeduplicateRequest,
) -> Result<ExecuteDeduplicateResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = std::path::Path::new(&database_path);
        let root = std::path::Path::new(&bookshelf_root);
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            Some(lib_db),
            Some(root),
        );
        let was_running = is_mangacon_running();
        if was_running {
            stop_and_wait_native_workers(std::time::Duration::from_secs(3));
        }
        let result = execute_deduplicate_comics(&mc_db, lib_db, root, request)?;
        crate::mangacon::dedup_index::bump_dedup_index_epoch();
        if was_running {
            let _ = launch_native_downloader(&mc_db, false);
        }
        Ok::<ExecuteDeduplicateResult, anyhow::Error>(result)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn get_manga_batch_bind_state(
    database_path: String,
    manga_con_database_path: Option<String>,
) -> Result<BatchBindStateReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = std::path::Path::new(&database_path);
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            Some(lib_db),
            None,
        );
        get_batch_bind_state(&mc_db, lib_db)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn start_manga_batch_bind_scan(
    database_path: String,
    manga_con_database_path: Option<String>,
    only_unscanned: Option<bool>,
    skip_doujin_oneshots: Option<bool>,
    limit: Option<usize>,
) -> Result<BatchBindScanProgress, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = PathBuf::from(database_path);
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            Some(lib_db.as_path()),
            None,
        );
        start_batch_bind_scan(
            mc_db,
            lib_db,
            only_unscanned.unwrap_or(true),
            skip_doujin_oneshots.unwrap_or(true),
            limit,
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
fn stop_manga_batch_bind_scan() -> Result<(), String> {
    stop_batch_bind_scan();
    Ok(())
}

#[tauri::command]
async fn apply_manga_batch_bind(
    bookshelf_root: String,
    database_path: String,
    manga_con_database_path: Option<String>,
    request: ApplyBatchBindRequest,
) -> Result<ApplyBatchBindResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let lib_db = std::path::Path::new(&database_path);
        let root = std::path::Path::new(&bookshelf_root);
        let mc_db = resolve_mangacon_database_path_for_library(
            manga_con_database_path.as_deref(),
            Some(lib_db),
            Some(root),
        );
        let res = apply_batch_bind_comics(&mc_db, lib_db, root, request);
        crate::mangacon::dedup_index::bump_dedup_index_epoch();
        res
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
fn get_manga_network_proxy_config() -> NetworkProxyConfig {
    get_network_proxy_config()
}

#[tauri::command]
async fn set_manga_network_proxy_config(
    mode: String,
    custom_url: String,
) -> Result<NetworkProxyConfig, String> {
    tauri::async_runtime::spawn_blocking(move || save_network_proxy_config(&mode, &custom_url))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn check_manga_network_connectivity() -> Result<NetworkConnectivityReport, String> {
    tauri::async_runtime::spawn_blocking(probe_manga_network_connectivity)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn get_mangacon_update_policy(
    manga_con_database_path: Option<String>,
) -> Result<MangaConUpdatePolicy, String> {
    tauri::async_runtime::spawn_blocking(move || {
        get_mangacon_update_policy_inner(manga_con_database_path.as_deref())
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn set_mangacon_update_policy(
    manga_con_database_path: Option<String>,
    offline_mode: bool,
    skip_tankobon_auto_update: bool,
    auto_pack_cbz: Option<bool>,
) -> Result<MangaConUpdatePolicy, String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_mangacon_update_policy_inner(
            manga_con_database_path.as_deref(),
            offline_mode,
            skip_tankobon_auto_update,
            auto_pack_cbz,
        )
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
}

#[tauri::command]
async fn list_bookmarks(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
) -> Result<Vec<PageBookmark>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .read_bookmarks_or_empty(&database_path, &comic_id)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn toggle_bookmark(
    app: tauri::AppHandle,
    database_path: String,
    comic_id: String,
    chapter_id: String,
    chapter_title: String,
    page_index: u32,
    note: Option<String>,
) -> Result<Vec<PageBookmark>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| {
                db.toggle_bookmark(
                    &comic_id,
                    &chapter_id,
                    &chapter_title,
                    page_index,
                    note.as_deref(),
                )
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn list_collections(
    app: tauri::AppHandle,
    database_path: String,
) -> Result<Vec<ComicCollection>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .read_collections_or_empty(&database_path)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn create_collection(
    app: tauri::AppHandle,
    database_path: String,
    name: String,
) -> Result<ComicCollection, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| db.create_collection(&name))
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn rename_collection(
    app: tauri::AppHandle,
    database_path: String,
    collection_id: String,
    name: String,
) -> Result<ComicCollection, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| db.rename_collection(&collection_id, &name))
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn reorder_collections(
    app: tauri::AppHandle,
    database_path: String,
    collection_ids: Vec<String>,
) -> Result<Vec<ComicCollection>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| db.reorder_collections(&collection_ids))
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn delete_collection(
    app: tauri::AppHandle,
    database_path: String,
    collection_id: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| db.delete_collection(&collection_id))
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn update_collection_comics(
    app: tauri::AppHandle,
    database_path: String,
    collection_id: String,
    comic_ids: Vec<String>,
    add: bool,
) -> Result<Vec<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| {
                db.update_collection_comics(&collection_id, &comic_ids, add)
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn batch_update_comics(
    app: tauri::AppHandle,
    database_path: String,
    comic_ids: Vec<String>,
    favorited: Option<bool>,
    add_tags: Option<Vec<String>>,
    series_status: Option<String>,
) -> Result<Vec<Comic>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let parsed_status = series_status.as_deref().map(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed == "auto" {
                None
            } else {
                SeriesStatus::from_db_value(trimmed)
            }
        });
        let tags = add_tags.unwrap_or_default();
        let state = app.state::<LibraryDbState>();
        state
            .with_write(&database_path, |db| {
                db.batch_update_comics(&comic_ids, favorited, &tags, parsed_status)
            })
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn get_reading_insights(
    app: tauri::AppHandle,
    database_path: String,
    limit: Option<usize>,
) -> Result<ReadingInsights, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        state
            .read_insights_or_empty(&database_path, limit)
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn export_library_backup(
    app: tauri::AppHandle,
    database_path: String,
    output_path: Option<String>,
) -> Result<Option<LibraryBackupExportReport>, String> {
    let target_path = match output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(explicit) => validate_explicit_backup_path(explicit, false)?,
        None => {
            let (tx, rx) = std::sync::mpsc::channel();
            app.run_on_main_thread(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("导出书库备份")
                    .set_file_name("mangashelf-backup.json")
                    .add_filter("JSON 备份文件", &["json"])
                    .save_file();
                let _ = tx.send(picked);
            })
            .map_err(|err| err.to_string())?;
            let Some(picked) = rx.recv().map_err(|err| err.to_string())? else {
                return Ok(None);
            };
            picked
        }
    };

    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        match state
            .with_existing_read(&database_path, |db| db.export_library_backup(&target_path))
            .map_err(|err| err.to_string())?
        {
            Some(report) => Ok(Some(report)),
            None => Err("书库数据库文件尚未创建，请先扫描书架后再导出备份".to_string()),
        }
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn import_library_backup(
    app: tauri::AppHandle,
    database_path: String,
    input_path: Option<String>,
) -> Result<Option<LibraryBackupImportReport>, String> {
    let source_path = match input_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(explicit) => validate_explicit_backup_path(explicit, true)?,
        None => {
            let (tx, rx) = std::sync::mpsc::channel();
            app.run_on_main_thread(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("选择书库备份文件")
                    .add_filter("JSON 备份文件", &["json"])
                    .pick_file();
                let _ = tx.send(picked);
            })
            .map_err(|err| err.to_string())?;
            let Some(picked) = rx.recv().map_err(|err| err.to_string())? else {
                return Ok(None);
            };
            picked
        }
    };

    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<LibraryDbState>();
        let plan = state
            .with_read(&database_path, |db| db.prepare_restore(&source_path))
            .map_err(|err| err.to_string())?;
        let description = plan.summary();
        let (tx, rx) = std::sync::mpsc::channel();
        app.run_on_main_thread(move || {
            let answer = rfd::MessageDialog::new()
                .set_title("确认恢复书库备份")
                .set_description(description)
                .set_buttons(rfd::MessageButtons::OkCancel)
                .show();
            let _ = tx.send(answer == rfd::MessageDialogResult::Ok);
        })
        .map_err(|err| err.to_string())?;
        if !rx.recv().map_err(|err| err.to_string())? {
            return Ok(None);
        }
        let report = state
            .with_write(&database_path, |db| db.restore_backup(plan))
            .map_err(|err| err.to_string())?;
        crate::mangacon::dedup_index::bump_dedup_index_epoch();
        Ok(Some(report))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn install_app_update(download_url: String, file_name: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        download_and_install_update(&download_url, &file_name)
    })
    .await
    .map_err(|err| err.to_string())?
}

static ALLOW_WINDOW_CLOSE: AtomicBool = AtomicBool::new(false);

fn show_and_focus_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let Some(single_instance) = crate::desktop_prefs::acquire_single_instance() else {
        return;
    };
    let single_instance_slot = std::sync::Mutex::new(Some(single_instance));

    let app = tauri::Builder::default()
        .register_asynchronous_uri_scheme_protocol("comic", |_ctx, request, responder| {
            let method = request.method().as_str().to_string();
            let uri = request.uri().to_string();
            let origin = request
                .headers()
                .get("origin")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            tauri::async_runtime::spawn_blocking(move || {
                let response = crate::archive_stream::build_comic_http_response_with_origin(
                    &method,
                    &uri,
                    origin.as_deref(),
                );
                responder.respond(response);
            });
        })
        .setup(move |app| {
            mangacon::worker_state::set_app_handle(app.handle().clone());
            app.manage(ScanControl {
                requested: Arc::new(AtomicBool::new(false)),
            });
            app.manage(LibraryDbState::new());
            let watcher_handle = app.handle().clone();
            app.manage(LibraryWatcherState {
                watcher: LibraryFsWatcher::new(move |payload| {
                    let _ = watcher_handle.emit(LIBRARY_FS_CHANGED_EVENT, payload);
                }),
            });

            // Build system tray icon & menu for background resident mode
            if let Ok(mut guard_opt) = single_instance_slot.lock() {
                if let Some(guard) = guard_opt.take() {
                    let wake_handle = app.handle().clone();
                    guard.spawn_wake_listener(move || {
                        show_and_focus_main_window(&wake_handle);
                    });
                    app.manage(guard);
                }
            }

            let show_item = tauri::menu::MenuItemBuilder::with_id("tray_show", "显示 MangaShelf")
                .build(app)?;
            let quit_item = tauri::menu::MenuItemBuilder::with_id("tray_quit", "退出 MangaShelf")
                .build(app)?;
            let tray_menu = tauri::menu::MenuBuilder::new(app)
                .items(&[&show_item, &quit_item])
                .build()?;
            let mut tray_builder = tauri::tray::TrayIconBuilder::with_id("mangashelf-tray")
                .menu(&tray_menu)
                .tooltip("MangaShelf 漫画书架")
                .show_menu_on_left_click(false)
                .on_menu_event(|app_handle, event| match event.id().as_ref() {
                    "tray_show" => show_and_focus_main_window(app_handle),
                    "tray_quit" => {
                        ALLOW_WINDOW_CLOSE.store(true, Ordering::SeqCst);
                        app_handle.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| match event {
                    tauri::tray::TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        button_state: tauri::tray::MouseButtonState::Up,
                        ..
                    }
                    | tauri::tray::TrayIconEvent::DoubleClick {
                        button: tauri::tray::MouseButton::Left,
                        ..
                    } => {
                        show_and_focus_main_window(tray.app_handle());
                    }
                    _ => {}
                });
            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let _ = tray_builder.build(app);

            let desktop_prefs = crate::desktop_prefs::get_desktop_integration_prefs();
            let start_hidden = crate::desktop_prefs::launched_with_autostart_flag()
                && desktop_prefs.start_minimized_to_tray;
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_decorations(true);
                let _ = window.set_closable(true);
                let _ = window.set_resizable(true);
                let _ = window.set_minimizable(true);
                let _ = window.set_maximizable(true);
                if start_hidden {
                    let _ = window.hide();
                } else {
                    let _ = window.set_focus();
                }
            }

            let emitter = app.handle().clone();
            crate::lan_server::register_lan_progress_hook(move |path, comic, chapter, page| {
                let _ = emitter.emit("lan-progress", serde_json::json!({
                    "databasePath": path, "comicId": comic.id, "comic": comic,
                    "chapterId": chapter, "pageIndex": page
                }));
            });
            // Restore persisted LAN server + 90-day session automatically on boot / launch
            std::thread::Builder::new()
                .name("mangashelf-lan-restore".to_string())
                .spawn(|| {
                    crate::lan_server::auto_restore_lan_server_on_startup();
                })
                .ok();
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main"
                    && !ALLOW_WINDOW_CLOSE.load(Ordering::Acquire)
                    && crate::desktop_prefs::should_close_to_tray()
                {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            load_library,
            scan_library,
            sync_targeted_library,
            sync_targeted_library_delta,
            cancel_library_scan,
            scan_local_chapters,
            list_chapter_pages,
            list_chapter_page_metas,
            pack_loose_chapters_to_cbz,
            slim_comics_to_webp_cbz,
            peek_chapter_first_page,
            get_page_thumbnails,
            save_read_progress,
            record_reading_telemetry,
            mark_chapters_read_up_to,
            update_comic_metadata,
            set_comic_favorite,
            set_reader_prefs,
            get_app_version,
            check_local_installer_updates,
            open_local_installer,
            install_app_update,
            pick_directory,
            pick_cover_image_file,
            open_path,
            path_is_directory,
            allow_asset_root,
            delete_library_comic,
            delete_comic,
            delete_missing_comics,
            database_storage_stats,
            compact_library_database,
            clear_read_progress,
            dismiss_comic_update,
            dismiss_all_comic_updates,
            list_cover_candidates,
            set_comic_cover,
            set_comic_cover_bytes,
            library_cache_stats,
            clear_library_cache,
            get_desktop_integration_prefs,
            set_desktop_integration_prefs,
            get_lan_server_status,
            configure_lan_server,
            get_mangacon_overview,
            queue_mangacon_updates,
            repair_mangacon_failed_tasks,
            resume_mangacon_unfinished_tasks,
            clear_mangacon_finished_tasks,
            set_mangacon_webp_to_png,
            launch_mangacon_app,
            stop_mangacon_app,
            parse_mangacon_url,
            import_mangacon_url,
            discover_online_catalog,
            quick_import_discover_manga,
            batch_import_discover_mangas,
            cancel_mangacon_tasks,
            prioritize_mangacon_manga,
            check_single_manga_update,
            scan_manga_duplicates,
            execute_manga_deduplicate,
            get_manga_batch_bind_state,
            start_manga_batch_bind_scan,
            stop_manga_batch_bind_scan,
            apply_manga_batch_bind,
            get_manga_network_proxy_config,
            set_manga_network_proxy_config,
            check_manga_network_connectivity,
            get_mangacon_update_policy,
            set_mangacon_update_policy,
            list_bookmarks,
            toggle_bookmark,
            list_collections,
            create_collection,
            rename_collection,
            reorder_collections,
            delete_collection,
            update_collection_comics,
            batch_update_comics,
            get_reading_insights,
            export_library_backup,
            import_library_backup,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|_app_handle, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            crate::lan_server::shutdown_lan_server();
            crate::mangacon::worker_state::stop_mangacon();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use std::path::Path;

    #[test]
    fn default_config_is_local_bookshelf_only() {
        let config = AppConfig::default();
        assert_eq!(config.bookshelf_root.display().to_string(), r"E:\书架");
        let db = config.library_database.display().to_string();
        assert!(
            db.ends_with("manga-library.sqlite") || db.ends_with("mangacon-companion.sqlite"),
            "{db}"
        );
    }

    #[test]
    fn asset_root_guard_rejects_drive_roots_and_windows_system_dirs() {
        for forbidden in [
            "",
            "relative/books",
            r"C:\",
            r"D:\",
            r"\\?\C:\",
            r"C:\Windows",
            r"C:\Windows\System32",
            r"c:\program files",
            r"C:\Program Files (x86)\App",
            r"C:\ProgramData\Cache",
            r"C:\Users",
            r"C:\Users\Administrator",
            r"E:\书架\..\Windows",
        ] {
            assert!(
                !is_safe_asset_root(Path::new(forbidden)),
                "must reject unsafe asset root: {forbidden}"
            );
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let profile_path = PathBuf::from(profile);
            if !profile_path.as_os_str().is_empty() {
                assert!(
                    !is_safe_asset_root(&profile_path),
                    "must reject USERPROFILE root: {}",
                    profile_path.display()
                );
            }
        }

        for allowed in [
            r"E:\书架",
            r"D:\Manga\Collection",
            r"C:\Users\Administrator\MangaShelf",
        ] {
            assert!(
                is_safe_asset_root(Path::new(allowed)),
                "must allow normal bookshelf root: {allowed}"
            );
        }
    }

    #[test]
    fn root_switch_decision_stops_workers_only_when_bookshelf_changes() {
        assert!(!should_stop_workers_for_root_switch(
            None,
            Path::new(r"E:\书架A")
        ));
        assert!(!should_stop_workers_for_root_switch(
            Some(Path::new(r"E:\书架A")),
            Path::new(r"\\?\e:/书架a/")
        ));
        assert!(should_stop_workers_for_root_switch(
            Some(Path::new(r"E:\书架A")),
            Path::new(r"E:\书架B")
        ));

        let active = std::cell::RefCell::new(Some(PathBuf::from(r"E:\书架A")));
        let events = std::cell::RefCell::new(Vec::<&'static str>::new());

        // Switching to a different bookshelf MUST stop workers before setting active root
        switch_active_bookshelf_root_with(
            r"E:\书架B",
            || active.borrow().clone(),
            || {
                assert_eq!(
                    active.borrow().as_deref(),
                    Some(Path::new(r"E:\书架A")),
                    "old root must still be active while stopping workers"
                );
                events.borrow_mut().push("stop");
            },
            |path| {
                events.borrow_mut().push("set");
                *active.borrow_mut() = Some(path.to_path_buf());
            },
        );
        assert_eq!(*events.borrow(), vec!["stop", "set"]);
        assert_eq!(active.borrow().as_deref(), Some(Path::new(r"E:\书架B")));

        // Re-applying the same bookshelf (even with verbatim prefix / different case) must NOT stop workers
        events.borrow_mut().clear();
        switch_active_bookshelf_root_with(
            r"\\?\e:/书架b/",
            || active.borrow().clone(),
            || events.borrow_mut().push("stop"),
            |path| {
                events.borrow_mut().push("set");
                *active.borrow_mut() = Some(path.to_path_buf());
            },
        );
        assert_eq!(*events.borrow(), vec!["set"]);
    }

    #[test]
    fn library_db_state_read_pool_supports_parallel_wal_reads() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("pool.sqlite");
        let db_str = db_path.to_string_lossy().into_owned();
        let state = Arc::new(LibraryDbState::new());

        let comic = Comic::from_local_directory("读写分离测试漫", temp.path().join("读写分离测试漫"));
        state
            .with_write(&db_str, |db| db.upsert_comic(&comic))
            .expect("write comic");

        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..6)
                .map(|_| {
                    let st = Arc::clone(&state);
                    let path = db_str.clone();
                    let cid = comic.id.clone();
                    scope.spawn(move || {
                        let list = st.with_read(&path, |db| db.list_comics()).expect("read list");
                        assert_eq!(list.len(), 1);
                        let one = st.with_read(&path, |db| db.get_comic(&cid)).expect("read one");
                        assert_eq!(one.unwrap().name, "读写分离测试漫");
                    })
                })
                .collect();
            for h in handles {
                h.join().expect("reader thread");
            }
        });

        state.clear_read_pool();
        let stats = state
            .with_read(&db_str, |db| db.storage_stats())
            .expect("stats after pool clear");
        assert!(stats.file_bytes > 0);
    }

    #[test]
    fn readonly_queries_on_missing_db_do_not_create_files_and_upgrade_existing_old_schema() {
        let temp = tempfile::tempdir().expect("tempdir");
        let missing_shelf = temp.path().join("unmounted_bookshelf");
        let missing_db = missing_shelf
            .join(".manga-library")
            .join("manga-library.sqlite");
        let missing_db_str = missing_db.to_string_lossy().into_owned();
        let state = LibraryDbState::new();

        // Pure read-only queries MUST NOT create parent dirs or empty sqlite files
        assert!(state
            .read_collections_or_empty(&missing_db_str)
            .expect("missing collections")
            .is_empty());
        assert!(state
            .read_bookmarks_or_empty(&missing_db_str, "local:missing")
            .expect("missing bookmarks")
            .is_empty());
        let stats = state
            .read_storage_stats_or_empty(&missing_db_str)
            .expect("missing storage stats");
        assert_eq!(stats.file_bytes, 0);
        assert_eq!(stats.free_bytes, 0);
        assert_eq!(stats.freed_bytes, 0);
        let insights = state
            .read_insights_or_empty(&missing_db_str, Some(20))
            .expect("missing insights");
        assert_eq!(insights.total_comics, 0);
        assert_eq!(insights.daily_activity.len(), 14);
        assert!(
            !missing_shelf.exists() && !missing_db.exists(),
            "read-only queries must never create directories or empty sqlite files on disk"
        );

        // Existing older schema DB (v9 without reading_history / daily_reading_stats) MUST
        // auto-migrate on first read-only access and serve insights cleanly via the read pool
        let legacy_db_path = temp.path().join("legacy-v9.sqlite");
        let legacy_db_str = legacy_db_path.to_string_lossy().into_owned();
        {
            let db = crate::db::LibraryDatabase::open(&legacy_db_path).expect("open legacy");
            db.migrate().expect("migrate baseline");
            let comic = Comic::from_local_directory("旧库测试漫", temp.path().join("旧库测试漫"));
            db.upsert_comic(&comic).expect("seed comic");
        }
        {
            let conn = rusqlite::Connection::open(&legacy_db_path).expect("raw open");
            conn.execute_batch(
                "DROP TABLE IF EXISTS reading_history;
                 DROP TABLE IF EXISTS daily_reading_stats;
                 INSERT OR REPLACE INTO library_meta (key, value) VALUES ('schema_version', '9');
                 PRAGMA user_version = 9;",
            )
            .expect("downgrade to v9");
        }

        let upgraded_insights = state
            .read_insights_or_empty(&legacy_db_str, Some(10))
            .expect("read insights after auto-upgrade");
        assert_eq!(upgraded_insights.total_comics, 1);
        assert_eq!(upgraded_insights.daily_activity.len(), 14);
    }

    #[test]
    fn set_comic_cover_enforces_whitelist_blocks_unc_and_accepts_whitelisted_or_in_root_images() {
        let temp = tempfile::tempdir().expect("tempdir");
        let bookshelf = temp.path().join("bookshelf");
        let external = temp.path().join("external");
        let comic_dir = bookshelf.join("孤独摇滚");
        std::fs::create_dir_all(&comic_dir).expect("mkdir comic");
        std::fs::create_dir_all(&external).expect("mkdir external");

        let tiny_png_bytes = {
            let img = image::RgbImage::from_pixel(16, 16, image::Rgb([120, 180, 240]));
            let mut cursor = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut cursor, image::ImageFormat::Png)
                .expect("encode png");
            cursor.into_inner()
        };

        let in_shelf_img = comic_dir.join("001.png");
        let external_unlisted = external.join("secret.png");
        let external_whitelisted = external.join("picked.png");
        let external_txt = external.join("notes.txt");
        std::fs::write(&in_shelf_img, &tiny_png_bytes).expect("write in-shelf");
        std::fs::write(&external_unlisted, &tiny_png_bytes).expect("write unlisted");
        std::fs::write(&external_whitelisted, &tiny_png_bytes).expect("write whitelisted");
        std::fs::write(&external_txt, b"plain text").expect("write txt");

        // Build one in-bookshelf CBZ and one outside-bookshelf CBZ
        let write_cbz = |path: &Path| {
            let file = std::fs::File::create(path).expect("create cbz");
            let mut zip_writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip_writer.start_file("001.png", options).expect("start file");
            std::io::Write::write_all(&mut zip_writer, &tiny_png_bytes).expect("write zip entry");
            zip_writer.finish().expect("finish zip");
        };
        let in_shelf_cbz = comic_dir.join("第01话.cbz");
        let outside_cbz = external.join("outside.cbz");
        write_cbz(&in_shelf_cbz);
        write_cbz(&outside_cbz);

        let db_path = bookshelf.join(".manga-library").join("manga-library.sqlite");
        let db_str = db_path.to_string_lossy().into_owned();
        let shelf_str = bookshelf.to_string_lossy().into_owned();
        let state = LibraryDbState::new();
        let comic = Comic::from_local_directory("孤独摇滚", comic_dir.clone());
        state
            .with_write(&db_str, |db| db.upsert_comic(&comic))
            .expect("seed comic");
        let roots = vec![bookshelf.clone()];

        // 1. UNC, device, traversal, system, non-image, and unauthorized external paths MUST fail
        let traversal_attack = format!(r"{}\..\external\picked.png", bookshelf.display());
        let outside_zip_token = format!("zip://{}::001.png", outside_cbz.to_string_lossy());
        for forbidden in [
            r"\\attacker\share\cover.jpg".to_string(),
            "//attacker/share/cover.png".to_string(),
            r"\\?\UNC\attacker\share\cover.png".to_string(),
            r"\\.\PhysicalDrive0".to_string(),
            r"zip://\\attacker\share\book.cbz::001.jpg".to_string(),
            r"C:\Windows\System32\drivers\etc\hosts".to_string(),
            r"C:\Windows\fake.png".to_string(),
            traversal_attack,
            external_unlisted.to_string_lossy().into_owned(),
            external_txt.to_string_lossy().into_owned(),
            outside_zip_token,
        ] {
            let res = set_comic_cover_inner(&state, &shelf_str, &db_str, &comic.id, &forbidden, &roots);
            assert!(
                res.is_err(),
                "must reject unauthorized or unsafe cover source: {forbidden}"
            );
        }

        // Non-image files cannot enter whitelist even if passed to register_picked_cover_image
        assert!(!register_picked_cover_image(&external_txt));
        assert!(!register_picked_cover_image(Path::new(
            r"\\attacker\share\cover.png"
        )));

        // 2. Whitelisted external image (picked via pick_cover_image_file) MUST succeed
        assert!(register_picked_cover_image(&external_whitelisted));
        let updated_ext = set_comic_cover_inner(
            &state,
            &shelf_str,
            &db_str,
            &comic.id,
            &external_whitelisted.to_string_lossy(),
            &roots,
        )
        .expect("whitelisted external cover should succeed")
        .expect("comic exists");
        let cover_path = updated_ext.cover_path.expect("cover saved");
        assert!(cover_path.is_file());
        assert!(crate::domain::path_is_under(&cover_path, &bookshelf));

        // 3. In-bookshelf regular image & in-bookshelf zip:// token MUST succeed
        let updated_local = set_comic_cover_inner(
            &state,
            &shelf_str,
            &db_str,
            &comic.id,
            &in_shelf_img.to_string_lossy(),
            &roots,
        )
        .expect("in-bookshelf image should succeed")
        .expect("comic exists");
        assert!(updated_local.cover_path.as_deref().is_some_and(Path::is_file));

        let in_shelf_zip_token = format!("zip://{}::001.png", in_shelf_cbz.to_string_lossy());
        let updated_zip = set_comic_cover_inner(
            &state,
            &shelf_str,
            &db_str,
            &comic.id,
            &in_shelf_zip_token,
            &roots,
        )
        .expect("in-bookshelf zip cover should succeed")
        .expect("comic exists");
        assert!(updated_zip.cover_path.as_deref().is_some_and(Path::is_file));
    }

    #[test]
    fn explicit_backup_path_sandbox_enforces_json_blocks_unc_and_requires_authorized_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let bookshelf = temp.path().join("bookshelf");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&bookshelf).expect("mkdir bookshelf");
        std::fs::create_dir_all(&outside).expect("mkdir outside");

        let outside_json = outside.join("escape.json");
        std::fs::write(&outside_json, b"{}").expect("write outside json");
        let inside_txt = bookshelf.join("backup.txt");
        std::fs::write(&inside_txt, b"{}").expect("write inside txt");
        let roots = vec![bookshelf.clone()];

        let traversal_escape = format!(r"{}\..\outside\escape.json", bookshelf.display());
        for forbidden in [
            "".to_string(),
            "backup.json".to_string(),
            r"\\attacker\share\backup.json".to_string(),
            r"\\?\UNC\attacker\share\backup.json".to_string(),
            "//attacker/share/backup.json".to_string(),
            r"C:\Windows\backup.json".to_string(),
            r"C:\Program Files\backup.json".to_string(),
            traversal_escape,
            outside_json.to_string_lossy().into_owned(),
            inside_txt.to_string_lossy().into_owned(),
            bookshelf.join("manga-library.sqlite").to_string_lossy().into_owned(),
        ] {
            assert!(
                validate_explicit_backup_path_with_roots(&forbidden, &roots, false).is_err(),
                "export must reject unsafe/out-of-sandbox explicit path: {forbidden}"
            );
            assert!(
                validate_explicit_backup_path_with_roots(&forbidden, &roots, true).is_err(),
                "import must reject unsafe/out-of-sandbox explicit path: {forbidden}"
            );
        }

        // Empty authorized roots MUST reject explicit paths
        let inside_json = bookshelf.join("backups").join("snapshot.json");
        let inside_json_str = inside_json.to_string_lossy().into_owned();
        assert!(validate_explicit_backup_path_with_roots(&inside_json_str, &[], false).is_err());

        // Authorized bookshelf .json path MUST succeed for export -> import roundtrip
        let validated_export =
            validate_explicit_backup_path_with_roots(&inside_json_str, &roots, false)
                .expect("authorized export json should pass");
        let db_path = bookshelf.join(".manga-library").join("manga-library.sqlite");
        let db = crate::db::LibraryDatabase::open(&db_path).expect("open db");
        db.migrate().expect("migrate");
        let comic = Comic::from_local_directory("备份沙箱测试漫", bookshelf.join("备份沙箱测试漫"));
        db.upsert_comic(&comic).expect("upsert");

        let export_report = db
            .export_library_backup(&validated_export)
            .expect("export backup");
        assert_eq!(export_report.comic_count, 1);

        let validated_import =
            validate_explicit_backup_path_with_roots(&inside_json_str, &roots, true)
                .expect("authorized existing import json should pass");
        let import_report = db
            .import_library_backup(&validated_import)
            .expect("import backup");
        assert_eq!(import_report.restored_comics, 1);
    }
}
