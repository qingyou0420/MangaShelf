//! Schema v11 unified tracking/queue tables and one-time lossless migration from
//! legacy global `%LOCALAPPDATA%\MangaShelf\MangaCon.dat` / `MangaCon3\MangaCon.dat`
//! into each bookshelf's isolated `manga-library.sqlite`.

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::mangacon::database::{
    column_exists, open_mangacon_readonly, read_config_value_if_exists, table_exists,
};

pub const V4_LEGACY_MIGRATED_KEY: &str = "v4_legacy_migrated";
pub const LEGACY_PRE_V4_BACKUP_SUFFIX: &str = ".pre-v4-backup";
const DOWNLOAD_FOLDER_KEY: &str = "download_folder";
const RECENT_TASK_WINDOW_SECS: i64 = 7 * 86_400;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyMigrationReport {
    pub already_migrated: bool,
    pub source_legacy_path: Option<PathBuf>,
    pub backup_path: Option<PathBuf>,
    pub migrated_config_keys: usize,
    pub migrated_mangas: usize,
    pub migrated_volumes: usize,
    pub migrated_tags: usize,
    pub migrated_badges: usize,
    pub migrated_tasks: usize,
    pub migrated_blobs: usize,
}

/// Ensures all unified tracking, volume catalog, tag, badge, config, blob, and download
/// queue tables (`mc3_*`) plus their foreign keys and indexes exist in `conn`.
/// Safe to execute repeatedly on both brand-new v11 `manga-library.sqlite` databases and
/// legacy `MangaCon.dat` fixture databases.
pub fn ensure_mangacon_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS mc3_config (
            key TEXT PRIMARY KEY,
            value TEXT
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS mc3_mangas (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            uri TEXT NOT NULL UNIQUE,
            name TEXT NOT NULL,
            domain TEXT,
            groups TEXT,
            location TEXT NOT NULL,
            status INTEGER,
            order_tick INTEGER NOT NULL DEFAULT 0,
            update_tick INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS mc3_tasks (
            mu TEXT NOT NULL,
            domain TEXT,
            vk TEXT NOT NULL,
            location TEXT NOT NULL,
            extra TEXT,
            errors INTEGER,
            order_index INTEGER,
            finished_tick INTEGER
        );

        CREATE TABLE IF NOT EXISTS mc3_badges (
            category INTEGER NOT NULL,
            id INTEGER NOT NULL,
            value INTEGER NOT NULL,
            PRIMARY KEY (category, id)
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS mc3_tag_names (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL UNIQUE
        );

        CREATE TABLE IF NOT EXISTS mc3_blobs (
            name TEXT PRIMARY KEY,
            data BLOB
        );
        "#,
    )?;

    // Unified Schema v11 databases define explicit `id INTEGER PRIMARY KEY` columns on
    // `mc3_mangas` and `mc3_tag_names`, enabling strict `ON DELETE CASCADE` foreign keys.
    // Legacy standalone `MangaCon.dat` fixtures may pre-create `mc3_mangas`/`mc3_tag_names`
    // with implicit `rowid` only; SQLite rejects `REFERENCES table(id)` against such tables
    // when `PRAGMA foreign_keys = ON`, so we only attach those FKs when `id` exists.
    let mangas_has_id = column_exists(conn, "mc3_mangas", "id")?;
    let tag_names_has_id = column_exists(conn, "mc3_tag_names", "id")?;

    if mangas_has_id {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS mc3_volumes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                mid INTEGER NOT NULL,
                key TEXT NOT NULL,
                title TEXT NOT NULL,
                status INTEGER NOT NULL DEFAULT 0,
                UNIQUE (mid, key),
                FOREIGN KEY (mid) REFERENCES mc3_mangas(id) ON DELETE CASCADE
            );
            "#,
        )?;
    } else {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS mc3_volumes (
                mid INTEGER NOT NULL,
                key TEXT NOT NULL,
                title TEXT NOT NULL,
                status INTEGER NOT NULL DEFAULT 0,
                UNIQUE (mid, key)
            );
            "#,
        )?;
    }

    if mangas_has_id && tag_names_has_id {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS mc3_tags (
                mid INTEGER NOT NULL,
                tid INTEGER NOT NULL,
                PRIMARY KEY (mid, tid),
                FOREIGN KEY (mid) REFERENCES mc3_mangas(id) ON DELETE CASCADE,
                FOREIGN KEY (tid) REFERENCES mc3_tag_names(id) ON DELETE CASCADE
            );
            "#,
        )?;
    } else {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS mc3_tags (
                mid INTEGER NOT NULL,
                tid INTEGER NOT NULL,
                PRIMARY KEY (mid, tid)
            );
            "#,
        )?;
    }

    conn.execute_batch(
        r#"
        CREATE INDEX IF NOT EXISTS idx_mc3_mangas_location
            ON mc3_mangas(location);
        CREATE INDEX IF NOT EXISTS idx_mc3_mangas_status_update
            ON mc3_mangas(status, update_tick);
        CREATE INDEX IF NOT EXISTS idx_mc3_volumes_mid_status
            ON mc3_volumes(mid, status);
        CREATE INDEX IF NOT EXISTS idx_mc3_tasks_finished_order
            ON mc3_tasks(finished_tick, order_index);
        CREATE INDEX IF NOT EXISTS idx_mc3_tasks_mu_vk
            ON mc3_tasks(mu, vk);
        CREATE INDEX IF NOT EXISTS idx_mc3_tags_tid
            ON mc3_tags(tid);
        "#,
    )?;
    Ok(())
}

/// Discovers existing legacy global `MangaCon.dat` files in priority order:
/// 1. `%LOCALAPPDATA%\MangaShelf\MangaCon.dat`
/// 2. `%LOCALAPPDATA%\MangaCon3\MangaCon.dat`
///
/// Falls back to `APPDATA` / `USERPROFILE` when `LOCALAPPDATA` is unset.
pub fn discover_legacy_mangacon_candidates() -> Vec<PathBuf> {
    let mut raw_candidates = Vec::new();
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(&local_app_data);
        raw_candidates.push(base.join("MangaShelf").join("MangaCon.dat"));
        raw_candidates.push(base.join("MangaCon3").join("MangaCon.dat"));
    }
    if let Ok(app_data) = std::env::var("APPDATA") {
        let base = PathBuf::from(&app_data);
        raw_candidates.push(base.join("MangaShelf").join("MangaCon.dat"));
    }
    if let Ok(user_profile) = std::env::var("USERPROFILE") {
        let base = PathBuf::from(&user_profile).join("AppData").join("Local");
        raw_candidates.push(base.join("MangaShelf").join("MangaCon.dat"));
        raw_candidates.push(base.join("MangaCon3").join("MangaCon.dat"));
    }

    let mut existing: Vec<PathBuf> = Vec::new();
    for path in raw_candidates {
        if path.is_file() && !existing.iter().any(|p| crate::domain::same_path(p, &path)) {
            existing.push(path);
        }
    }
    existing
}

/// Creates a hot SQLite backup snapshot `<filename>.pre-v4-backup` (e.g. `MangaCon.dat.pre-v4-backup`)
/// via `rusqlite::backup::Backup`. Idempotent: if the pre-v4 backup already exists, returns it untouched.
pub fn backup_legacy_mangacon_pre_v4(legacy_path: &Path) -> Result<PathBuf> {
    let file_name = legacy_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("MangaCon.dat");
    let backup_path =
        legacy_path.with_file_name(format!("{file_name}{LEGACY_PRE_V4_BACKUP_SUFFIX}"));
    if backup_path.is_file() {
        return Ok(backup_path);
    }

    let tmp_path = legacy_path.with_file_name(format!(
        "{file_name}{LEGACY_PRE_V4_BACKUP_SUFFIX}.tmp-{}",
        std::process::id()
    ));
    let _ = fs::remove_file(&tmp_path);

    let backup_result = (|| -> Result<()> {
        let src = open_mangacon_readonly(legacy_path)
            .with_context(|| format!("打开旧版 MangaCon.dat 进行热备失败: {}", legacy_path.display()))?;
        let mut dst = Connection::open(&tmp_path)
            .with_context(|| format!("创建旧库热备快照失败: {}", tmp_path.display()))?;
        let _ = dst.busy_timeout(Duration::from_secs(8));
        let backup = rusqlite::backup::Backup::new(&src, &mut dst)?;
        backup.run_to_completion(4096, Duration::from_millis(0), None)?;
        Ok(())
    })();

    if let Err(err) = backup_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, &backup_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "写入旧库热备快照失败: {} -> {}",
                tmp_path.display(),
                backup_path.display()
            )
        });
    }

    Ok(backup_path)
}

#[derive(Debug, Clone)]
struct LegacyMangaRow {
    old_mid: i64,
    uri: String,
    name: String,
    domain: Option<String>,
    groups: Option<String>,
    location: String,
    status: Option<i64>,
    order_tick: i64,
    update_tick: i64,
}

#[derive(Debug, Clone)]
struct LegacyVolumeRow {
    old_vid: i64,
    old_mid: i64,
    key: String,
    title: String,
    status: i64,
}

#[derive(Debug, Clone)]
struct LegacyTaskRow {
    mu: String,
    domain: Option<String>,
    vk: String,
    location: String,
    extra: Option<String>,
    errors: Option<i64>,
    order_index: Option<i64>,
    finished_tick: Option<i64>,
}

fn split_manga_location(task_location: &str) -> String {
    let normalized = task_location.replace('/', "\\");
    normalized
        .split_once('\\')
        .map(|(manga, _)| manga)
        .unwrap_or(&normalized)
        .trim()
        .to_string()
}

fn is_task_unfinished_or_recent(finished_tick: Option<i64>, errors: Option<i64>) -> bool {
    if finished_tick.is_none() || errors.unwrap_or(0) > 0 {
        return true;
    }
    let Some(tick) = finished_tick else {
        return true;
    };
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let unix_min = now_secs.saturating_sub(RECENT_TASK_WINDOW_SECS);
    let unix_max = now_secs.saturating_add(86_400);
    let dotnet_now =
        621_355_968_000_000_000_i64.saturating_add(now_secs.saturating_mul(10_000_000));
    let dotnet_min = dotnet_now.saturating_sub(RECENT_TASK_WINDOW_SECS * 10_000_000);
    let dotnet_max = dotnet_now.saturating_add(86_400 * 10_000_000);

    (unix_min..=unix_max).contains(&tick) || (dotnet_min..=dotnet_max).contains(&tick)
}

fn remap_groups_json(groups_raw: Option<&str>, vid_map: &HashMap<i64, i64>) -> Option<String> {
    let raw = groups_raw?.trim();
    if raw.is_empty() {
        return Some(String::new());
    }
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Some(raw.to_string());
    };
    if let Some(arr) = val.as_array_mut() {
        for group in arr {
            if let Some(vols) = group.get_mut("volumes").and_then(|v| v.as_array_mut()) {
                for item in vols {
                    if let Some(old_vid) = item.as_i64() {
                        if let Some(&new_vid) = vid_map.get(&old_vid) {
                            *item = serde_json::Value::Number(new_vid.into());
                        }
                    }
                }
            }
        }
    }
    serde_json::to_string(&val).ok().or_else(|| Some(raw.to_string()))
}

fn remap_task_extra_json(
    extra_raw: Option<&str>,
    mid_map: &HashMap<i64, i64>,
    vid_map: &HashMap<i64, i64>,
) -> Option<String> {
    let raw = extra_raw?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(raw.to_string());
    }
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return Some(raw.to_string());
    };
    if let Some(obj) = val.as_object_mut() {
        if let Some(old_mid) = obj.get("mid").and_then(|v| v.as_i64()) {
            if let Some(&new_mid) = mid_map.get(&old_mid) {
                obj.insert("mid".to_string(), serde_json::Value::Number(new_mid.into()));
            }
        }
        if let Some(old_vid) = obj.get("vid").and_then(|v| v.as_i64()) {
            if let Some(&new_vid) = vid_map.get(&old_vid) {
                obj.insert("vid".to_string(), serde_json::Value::Number(new_vid.into()));
            }
        }
    }
    serde_json::to_string(&val).ok().or_else(|| Some(raw.to_string()))
}

fn location_exists_under_roots(loc_trim: &str, roots: &[&Path]) -> bool {
    if loc_trim.is_empty() {
        return false;
    }
    roots.iter().any(|root| {
        !root.as_os_str().is_empty() && root.join(loc_trim).exists()
    })
}

/// Runs one-time lossless migration from the first matching legacy `MangaCon.dat` in
/// `legacy_candidates` into `target_conn` (a bookshelf's `manga-library.sqlite`).
///
/// Guarantees:
/// - Idempotent via `mc3_config('v4_legacy_migrated' = '1')` committed inside the same `IMMEDIATE` transaction.
/// - Takes a hot backup (`MangaCon.dat.pre-v4-backup`) via `rusqlite::backup` before mutating the target DB.
/// - Verifies every legacy manga strictly against `[bookshelf_root, ...extra_roots]` on disk or
///   existing `comics` rows (never blindly dumping unrelated bookshelves just because `download_folder` matched).
pub fn migrate_legacy_mangacon_on_connection(
    target_conn: &Connection,
    bookshelf_root: &Path,
    legacy_candidates: &[PathBuf],
) -> Result<LegacyMigrationReport> {
    migrate_legacy_mangacon_on_connection_impl(
        target_conn,
        bookshelf_root,
        &[],
        legacy_candidates,
        false,
    )
}

/// Same as `migrate_legacy_mangacon_on_connection`, also checking `extra_roots` when determining
/// whether a legacy manga's local folder belongs to this bookshelf.
pub fn migrate_legacy_mangacon_on_connection_with_extras(
    target_conn: &Connection,
    bookshelf_root: &Path,
    extra_roots: &[PathBuf],
    legacy_candidates: &[PathBuf],
) -> Result<LegacyMigrationReport> {
    migrate_legacy_mangacon_on_connection_impl(
        target_conn,
        bookshelf_root,
        extra_roots,
        legacy_candidates,
        false,
    )
}

/// Re-scans legacy `MangaCon.dat` (or `.pre-v4-backup`) and idempotently backfills any unmigrated
/// entries belonging to `[bookshelf_root, ...extra_roots]` even if `v4_legacy_migrated = '1'` was
/// previously recorded (e.g. when `extraRoots` were configured after initial migration).
pub fn backfill_unmigrated_legacy_mangacon_on_connection(
    target_conn: &Connection,
    bookshelf_root: &Path,
    extra_roots: &[PathBuf],
    legacy_candidates: &[PathBuf],
) -> Result<LegacyMigrationReport> {
    migrate_legacy_mangacon_on_connection_impl(
        target_conn,
        bookshelf_root,
        extra_roots,
        legacy_candidates,
        true,
    )
}

fn migrate_legacy_mangacon_on_connection_impl(
    target_conn: &Connection,
    bookshelf_root: &Path,
    extra_roots: &[PathBuf],
    legacy_candidates: &[PathBuf],
    force_backfill: bool,
) -> Result<LegacyMigrationReport> {
    ensure_mangacon_schema(target_conn)?;

    if !force_backfill
        && read_config_value_if_exists(target_conn, V4_LEGACY_MIGRATED_KEY)?.as_deref() == Some("1")
    {
        return Ok(LegacyMigrationReport {
            already_migrated: true,
            ..LegacyMigrationReport::default()
        });
    }

    let target_db_path = target_conn
        .path()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let root_str = bookshelf_root.to_string_lossy().trim().to_string();

    let mut all_roots: Vec<&Path> = Vec::with_capacity(1 + extra_roots.len());
    if !root_str.is_empty() {
        all_roots.push(bookshelf_root);
    }
    for extra in extra_roots {
        if !extra.as_os_str().is_empty()
            && !all_roots
                .iter()
                .any(|existing| crate::domain::same_path(existing, extra))
        {
            all_roots.push(extra.as_path());
        }
    }

    // Index existing comics in this bookshelf's `comics` table for accurate bookshelf ownership matching
    let mut lib_locations_lower: HashSet<String> = HashSet::new();
    let mut lib_uris_lower: HashSet<String> = HashSet::new();
    if table_exists(target_conn, "comics").unwrap_or(false) {
        if let Ok(mut stmt) =
            target_conn.prepare("SELECT id, location, COALESCE(source_uri, '') FROM comics")
        {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            }) {
                for (id, loc, src_uri) in rows.flatten() {
                    let l = loc.trim().to_lowercase();
                    if !l.is_empty() {
                        lib_locations_lower.insert(l);
                    }
                    let u = src_uri.trim().to_ascii_lowercase();
                    if !u.is_empty() && !u.starts_with("local:") {
                        lib_uris_lower.insert(u);
                    }
                    let id_l = id.trim().to_ascii_lowercase();
                    if !id_l.is_empty() && !id_l.starts_with("local:") {
                        lib_uris_lower.insert(id_l);
                    }
                }
            }
        }
    }

    for candidate in legacy_candidates {
        if !candidate.is_file() {
            continue;
        }
        if target_db_path
            .as_deref()
            .is_some_and(|tp| crate::domain::same_path(tp, candidate))
        {
            continue;
        }

        let Ok(legacy_conn) = open_mangacon_readonly(candidate) else {
            continue;
        };

        // Read legacy mc3_config
        let mut legacy_configs: Vec<(String, String)> = Vec::new();
        let mut legacy_download_folder: Option<String> = None;
        if table_exists(&legacy_conn, "mc3_config").unwrap_or(false) {
            if let Ok(mut stmt) =
                legacy_conn.prepare("SELECT key, COALESCE(value, '') FROM mc3_config")
            {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                }) {
                    for (k, v) in rows.flatten() {
                        if k == DOWNLOAD_FOLDER_KEY && !v.trim().is_empty() {
                            legacy_download_folder = Some(v.trim().to_string());
                        }
                        legacy_configs.push((k, v));
                    }
                }
            }
        }

        let download_folder_matches = !root_str.is_empty()
            && legacy_download_folder
                .as_deref()
                .is_some_and(|df| crate::domain::same_path(Path::new(df), bookshelf_root));

        // Pre-scan which legacy mangas already have downloaded volumes (`status = 0`), so we can
        // distinguish brand-new uncreated pure queued tasks from comics belonging to another bookshelf.
        let mut mids_with_downloaded_vols: HashSet<i64> = HashSet::new();
        if table_exists(&legacy_conn, "mc3_volumes").unwrap_or(false) {
            if let Ok(mut stmt) =
                legacy_conn.prepare("SELECT DISTINCT mid FROM mc3_volumes WHERE COALESCE(status, 0) = 0")
            {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, i64>(0)) {
                    for mid in rows.flatten() {
                        mids_with_downloaded_vols.insert(mid);
                    }
                }
            }
        }

        // Read and filter legacy mc3_mangas strictly by local directory presence under
        // `[bookshelf_root, ...extra_roots]` or existing `comics` rows (NO unconditional
        // `download_folder_matches` shortcut that would dump other bookshelves' records).
        let mut matched_mangas: Vec<LegacyMangaRow> = Vec::new();
        let mut legacy_uri_to_mid: HashMap<String, i64> = HashMap::new();
        if table_exists(&legacy_conn, "mc3_mangas").unwrap_or(false) {
            let mut stmt = legacy_conn.prepare(
                "SELECT rowid, uri, name, domain, groups, location, status, COALESCE(order_tick, 0), COALESCE(update_tick, 0) FROM mc3_mangas ORDER BY rowid ASC",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(LegacyMangaRow {
                        old_mid: r.get(0)?,
                        uri: r.get(1)?,
                        name: r.get(2)?,
                        domain: r.get(3)?,
                        groups: r.get(4)?,
                        location: r.get(5)?,
                        status: r.get(6)?,
                        order_tick: r.get(7)?,
                        update_tick: r.get(8)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            for row in rows {
                let loc_trim = row.location.trim();
                let uri_lower = row.uri.trim().to_ascii_lowercase();
                let loc_lower = loc_trim.to_lowercase();
                if !uri_lower.is_empty() {
                    legacy_uri_to_mid.insert(uri_lower.clone(), row.old_mid);
                }
                let belongs = location_exists_under_roots(loc_trim, &all_roots)
                    || (!loc_lower.is_empty() && lib_locations_lower.contains(&loc_lower))
                    || (!uri_lower.is_empty() && lib_uris_lower.contains(&uri_lower));
                if belongs {
                    matched_mangas.push(row);
                }
            }
        }

        let matched_old_mids: HashSet<i64> = matched_mangas.iter().map(|m| m.old_mid).collect();
        let matched_uris_lower: HashSet<String> = matched_mangas
            .iter()
            .map(|m| m.uri.trim().to_ascii_lowercase())
            .collect();
        let matched_locs_lower: HashSet<String> = matched_mangas
            .iter()
            .map(|m| m.location.trim().to_lowercase())
            .collect();

        // Read and filter unfinished/recent legacy mc3_tasks belonging to this bookshelf.
        // Only pure queued tasks whose local directory has not yet been created fall back to `download_folder_matches`.
        let mut matched_tasks: Vec<LegacyTaskRow> = Vec::new();
        if table_exists(&legacy_conn, "mc3_tasks").unwrap_or(false) {
            let mut stmt = legacy_conn.prepare(
                "SELECT mu, domain, vk, location, extra, errors, order_index, finished_tick FROM mc3_tasks ORDER BY rowid ASC",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(LegacyTaskRow {
                        mu: r.get(0)?,
                        domain: r.get(1)?,
                        vk: r.get(2)?,
                        location: r.get(3)?,
                        extra: r.get(4)?,
                        errors: r.get(5)?,
                        order_index: r.get(6)?,
                        finished_tick: r.get(7)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            for task in rows {
                if !is_task_unfinished_or_recent(task.finished_tick, task.errors) {
                    continue;
                }
                let mu_lower = task.mu.trim().to_ascii_lowercase();
                let manga_loc = split_manga_location(&task.location);
                let manga_loc_lower = manga_loc.to_lowercase();
                let owned_by_shelf = matched_uris_lower.contains(&mu_lower)
                    || (!manga_loc_lower.is_empty()
                        && (matched_locs_lower.contains(&manga_loc_lower)
                            || lib_locations_lower.contains(&manga_loc_lower)
                            || location_exists_under_roots(&manga_loc, &all_roots)));
                let is_pure_uncreated_queued_task = download_folder_matches
                    && task.finished_tick.is_none()
                    && !location_exists_under_roots(&manga_loc, &all_roots)
                    && !legacy_uri_to_mid
                        .get(&mu_lower)
                        .is_some_and(|mid| mids_with_downloaded_vols.contains(mid));
                if owned_by_shelf || is_pure_uncreated_queued_task {
                    matched_tasks.push(task);
                }
            }
        }

        if !download_folder_matches && matched_mangas.is_empty() && matched_tasks.is_empty() {
            continue;
        }

        // Load volumes, tags, badges, and blobs for the matched entries
        let mut matched_volumes: Vec<LegacyVolumeRow> = Vec::new();
        if !matched_old_mids.is_empty() && table_exists(&legacy_conn, "mc3_volumes").unwrap_or(false)
        {
            let mut stmt = legacy_conn.prepare(
                "SELECT rowid, mid, key, title, COALESCE(status, 0) FROM mc3_volumes ORDER BY rowid ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(LegacyVolumeRow {
                    old_vid: r.get(0)?,
                    old_mid: r.get(1)?,
                    key: r.get(2)?,
                    title: r.get(3)?,
                    status: r.get(4)?,
                })
            })?;
            for vol in rows.flatten() {
                if matched_old_mids.contains(&vol.old_mid) {
                    matched_volumes.push(vol);
                }
            }
        }

        let mut matched_tags: Vec<(i64, String)> = Vec::new();
        if !matched_old_mids.is_empty()
            && table_exists(&legacy_conn, "mc3_tags").unwrap_or(false)
            && table_exists(&legacy_conn, "mc3_tag_names").unwrap_or(false)
        {
            let mut stmt = legacy_conn.prepare(
                "SELECT t.mid, n.name FROM mc3_tags t JOIN mc3_tag_names n ON n.rowid = t.tid",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for (mid, tag_name) in rows.flatten() {
                if matched_old_mids.contains(&mid) && !tag_name.trim().is_empty() {
                    matched_tags.push((mid, tag_name.trim().to_string()));
                }
            }
        }

        let mut matched_badges: Vec<(i64, i64, i64)> = Vec::new();
        if !matched_old_mids.is_empty() && table_exists(&legacy_conn, "mc3_badges").unwrap_or(false)
        {
            let mut stmt = legacy_conn.prepare("SELECT category, id, value FROM mc3_badges")?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
            })?;
            for (cat, old_id, val) in rows.flatten() {
                if matched_old_mids.contains(&old_id) {
                    matched_badges.push((cat, old_id, val));
                }
            }
        }

        let mut legacy_blobs: Vec<(String, Vec<u8>)> = Vec::new();
        if table_exists(&legacy_conn, "mc3_blobs").unwrap_or(false) {
            let mut stmt = legacy_conn.prepare("SELECT name, data FROM mc3_blobs")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
            for blob in rows.flatten() {
                legacy_blobs.push(blob);
            }
        }

        drop(legacy_conn);

        // Step 1: Hot backup snapshot via rusqlite::backup BEFORE mutating target DB
        let backup_path = backup_legacy_mangacon_pre_v4(candidate)?;

        // Step 2: Single IMMEDIATE transaction migrating everything losslessly + setting v4_legacy_migrated = '1'
        let tx = Transaction::new_unchecked(target_conn, TransactionBehavior::Immediate)?;

        let mut report = LegacyMigrationReport {
            already_migrated: false,
            source_legacy_path: Some(candidate.clone()),
            backup_path: Some(backup_path),
            ..LegacyMigrationReport::default()
        };

        for (key, value) in &legacy_configs {
            if key == DOWNLOAD_FOLDER_KEY || key == V4_LEGACY_MIGRATED_KEY {
                continue;
            }
            let changed = tx.execute(
                "INSERT OR IGNORE INTO mc3_config(key, value) VALUES (?1, ?2)",
                params![key, value],
            )?;
            report.migrated_config_keys += changed;
        }
        if !root_str.is_empty() {
            tx.execute(
                "INSERT OR REPLACE INTO mc3_config(key, value) VALUES (?1, ?2)",
                params![DOWNLOAD_FOLDER_KEY, root_str],
            )?;
        }

        for (name, data) in &legacy_blobs {
            let changed = tx.execute(
                "INSERT OR IGNORE INTO mc3_blobs(name, data) VALUES (?1, ?2)",
                params![name, data],
            )?;
            report.migrated_blobs += changed;
        }

        let mut mid_map: HashMap<i64, i64> = HashMap::with_capacity(matched_mangas.len());
        let mut newly_inserted_mids: Vec<(i64, Option<String>)> = Vec::new();
        for m in &matched_mangas {
            if let Some(existing_mid) = tx
                .query_row(
                    "SELECT rowid FROM mc3_mangas WHERE uri = ?1 LIMIT 1",
                    params![m.uri],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
            {
                mid_map.insert(m.old_mid, existing_mid);
            } else {
                tx.execute(
                    "INSERT INTO mc3_mangas(uri, name, domain, groups, location, status, order_tick, update_tick) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        m.uri,
                        m.name,
                        m.domain,
                        m.groups,
                        m.location,
                        m.status,
                        m.order_tick,
                        m.update_tick,
                    ],
                )?;
                let new_mid = tx.last_insert_rowid();
                mid_map.insert(m.old_mid, new_mid);
                newly_inserted_mids.push((new_mid, m.groups.clone()));
                report.migrated_mangas += 1;
            }
        }

        let mut vid_map: HashMap<i64, i64> = HashMap::with_capacity(matched_volumes.len());
        for v in &matched_volumes {
            let Some(&new_mid) = mid_map.get(&v.old_mid) else {
                continue;
            };
            if let Some(existing_vid) = tx
                .query_row(
                    "SELECT rowid FROM mc3_volumes WHERE mid = ?1 AND key = ?2 LIMIT 1",
                    params![new_mid, v.key],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
            {
                vid_map.insert(v.old_vid, existing_vid);
            } else {
                tx.execute(
                    "INSERT INTO mc3_volumes(mid, key, title, status) VALUES (?1, ?2, ?3, ?4)",
                    params![new_mid, v.key, v.title, v.status],
                )?;
                let new_vid = tx.last_insert_rowid();
                vid_map.insert(v.old_vid, new_vid);
                report.migrated_volumes += 1;
            }
        }

        // Remap volume IDs inside `mc3_mangas.groups` JSON
        for (new_mid, old_groups) in newly_inserted_mids {
            if let Some(remapped) = remap_groups_json(old_groups.as_deref(), &vid_map) {
                if old_groups.as_deref() != Some(remapped.as_str()) {
                    tx.execute(
                        "UPDATE mc3_mangas SET groups = ?1 WHERE rowid = ?2",
                        params![remapped, new_mid],
                    )?;
                }
            }
        }

        for (old_mid, tag_name) in &matched_tags {
            let Some(&new_mid) = mid_map.get(old_mid) else {
                continue;
            };
            tx.execute(
                "INSERT OR IGNORE INTO mc3_tag_names(name) VALUES (?1)",
                params![tag_name],
            )?;
            if let Some(new_tid) = tx
                .query_row(
                    "SELECT rowid FROM mc3_tag_names WHERE name = ?1",
                    params![tag_name],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
            {
                let changed = tx.execute(
                    "INSERT OR IGNORE INTO mc3_tags(mid, tid) VALUES (?1, ?2)",
                    params![new_mid, new_tid],
                )?;
                report.migrated_tags += changed;
            }
        }

        for (category, old_id, value) in &matched_badges {
            let Some(&new_mid) = mid_map.get(old_id) else {
                continue;
            };
            let changed = tx.execute(
                "INSERT OR IGNORE INTO mc3_badges(category, id, value) VALUES (?1, ?2, ?3)",
                params![category, new_mid, value],
            )?;
            report.migrated_badges += changed;
        }

        for task in &matched_tasks {
            let duplicate_exists: bool = if task.finished_tick.is_none() {
                tx.query_row(
                    "SELECT 1 FROM mc3_tasks WHERE mu = ?1 AND vk = ?2 AND finished_tick IS NULL LIMIT 1",
                    params![task.mu, task.vk],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false)
            } else {
                tx.query_row(
                    "SELECT 1 FROM mc3_tasks WHERE mu = ?1 AND vk = ?2 AND finished_tick = ?3 LIMIT 1",
                    params![task.mu, task.vk, task.finished_tick],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false)
            };
            if duplicate_exists {
                continue;
            }
            let remapped_extra = remap_task_extra_json(task.extra.as_deref(), &mid_map, &vid_map);
            tx.execute(
                "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    task.mu,
                    task.domain,
                    task.vk,
                    task.location,
                    remapped_extra,
                    task.errors,
                    task.order_index,
                    task.finished_tick,
                ],
            )?;
            report.migrated_tasks += 1;
        }

        tx.execute(
            "INSERT OR REPLACE INTO mc3_config(key, value) VALUES (?1, '1')",
            params![V4_LEGACY_MIGRATED_KEY],
        )?;
        tx.commit()?;
        crate::mangacon::dedup_index::bump_dedup_index_epoch();
        return Ok(report);
    }

    // No matching legacy database found for this bookshelf: bind download_folder and mark migrated once.
    let tx = Transaction::new_unchecked(target_conn, TransactionBehavior::Immediate)?;
    if !root_str.is_empty() {
        tx.execute(
            "INSERT OR IGNORE INTO mc3_config(key, value) VALUES (?1, ?2)",
            params![DOWNLOAD_FOLDER_KEY, root_str],
        )?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO mc3_config(key, value) VALUES (?1, '1')",
        params![V4_LEGACY_MIGRATED_KEY],
    )?;
    tx.commit()?;
    Ok(LegacyMigrationReport::default())
}

/// Convenience entry point that opens `library_db_path` and runs one-time lossless migration
/// from `legacy_candidates` for `bookshelf_root`.
pub fn migrate_legacy_mangacon_into_library(
    library_db_path: &Path,
    bookshelf_root: &Path,
    legacy_candidates: &[PathBuf],
) -> Result<LegacyMigrationReport> {
    migrate_legacy_mangacon_into_library_with_extras(
        library_db_path,
        bookshelf_root,
        &[],
        legacy_candidates,
    )
}

pub fn migrate_legacy_mangacon_into_library_with_extras(
    library_db_path: &Path,
    bookshelf_root: &Path,
    extra_roots: &[PathBuf],
    legacy_candidates: &[PathBuf],
) -> Result<LegacyMigrationReport> {
    crate::db::UnifiedDbPool::for_db_path(library_db_path).with_writer(|db| {
        migrate_legacy_mangacon_on_connection_with_extras(
            db.connection(),
            bookshelf_root,
            extra_roots,
            legacy_candidates,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::LibraryDatabase;
    use tempfile::TempDir;

    fn seed_legacy_mangacon_dat(
        legacy_path: &Path,
        download_folder: &Path,
        now_secs: i64,
    ) -> (i64, i64, i64, i64, i64) {
        let conn = Connection::open(legacy_path).expect("create legacy MangaCon.dat");
        // Intentionally use the historical implicit-rowid MangaCon.dat schema (no explicit `id` column)
        conn.execute_batch(
            r#"
            CREATE TABLE mc3_config (key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
            CREATE TABLE mc3_mangas (
                uri TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL,
                domain TEXT,
                groups TEXT,
                location TEXT NOT NULL,
                status INTEGER,
                order_tick INTEGER NOT NULL DEFAULT 0,
                update_tick INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE mc3_volumes (
                mid INTEGER NOT NULL,
                key TEXT NOT NULL,
                title TEXT NOT NULL,
                status INTEGER NOT NULL DEFAULT 0,
                UNIQUE (mid, key)
            );
            CREATE TABLE mc3_tasks (
                mu TEXT NOT NULL,
                domain TEXT,
                vk TEXT NOT NULL,
                location TEXT NOT NULL,
                extra TEXT,
                errors INTEGER,
                order_index INTEGER,
                finished_tick INTEGER
            );
            CREATE TABLE mc3_badges (
                category INTEGER NOT NULL,
                id INTEGER NOT NULL,
                value INTEGER NOT NULL,
                PRIMARY KEY (category, id)
            ) WITHOUT ROWID;
            CREATE TABLE mc3_tag_names (name TEXT NOT NULL UNIQUE);
            CREATE TABLE mc3_tags (mid INTEGER NOT NULL, tid INTEGER NOT NULL, PRIMARY KEY (mid, tid));
            CREATE TABLE mc3_blobs (name TEXT PRIMARY KEY, data BLOB);
            "#,
        )
        .expect("init legacy schema");

        let cfg_entries = [
            ("download_folder", download_folder.to_string_lossy().to_string()),
            ("offline_mode", "0".to_string()),
            ("skip_tankobon_auto_update", "0".to_string()),
            ("auto_pack_cbz", "1".to_string()),
            ("webp_to_png", "0".to_string()),
            ("network_proxy_mode", "custom".to_string()),
            ("network_proxy_url", "http://127.0.0.1:7890".to_string()),
        ];
        for (k, v) in cfg_entries {
            conn.execute(
                "INSERT INTO mc3_config(key, value) VALUES (?1, ?2)",
                params![k, v],
            )
            .unwrap();
        }

        // Insert Manga A at rowid 100 and Manga B at rowid 200 to verify non-trivial mid/vid remapping
        conn.execute(
            "INSERT INTO mc3_mangas(rowid, uri, name, domain, groups, location, status, order_tick, update_tick) VALUES (100, 'copy:alpha', 'Alpha Series', 'www.mangacopy.com', '[]', 'AlphaManga', 2, 1000, 2000)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mc3_mangas(rowid, uri, name, domain, groups, location, status, order_tick, update_tick) VALUES (200, 'mhg:beta', 'Beta Series', 'www.manhuagui.com', '[]', 'BetaManga', 1, 1001, 2001)",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO mc3_volumes(rowid, mid, key, title, status) VALUES (501, 100, 'ch1', '第01话', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mc3_volumes(rowid, mid, key, title, status) VALUES (502, 100, 'ch2', '第02话', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mc3_volumes(rowid, mid, key, title, status) VALUES (601, 200, 'v1', '第01话', 1)",
            [],
        )
        .unwrap();

        conn.execute(
            "UPDATE mc3_mangas SET groups = ?1 WHERE rowid = 100",
            params![r#"[{"name":"连载","volumes":[501,502]}]"#],
        )
        .unwrap();
        conn.execute(
            "UPDATE mc3_mangas SET groups = ?1 WHERE rowid = 200",
            params![r#"[{"volumes":[601]}]"#],
        )
        .unwrap();

        conn.execute("INSERT INTO mc3_tag_names(rowid, name) VALUES (10, 'AuthorA')", [])
            .unwrap();
        conn.execute("INSERT INTO mc3_tag_names(rowid, name) VALUES (11, 'Action')", [])
            .unwrap();
        conn.execute("INSERT INTO mc3_tag_names(rowid, name) VALUES (12, 'AuthorB')", [])
            .unwrap();
        conn.execute("INSERT INTO mc3_tags(mid, tid) VALUES (100, 10)", []).unwrap();
        conn.execute("INSERT INTO mc3_tags(mid, tid) VALUES (100, 11)", []).unwrap();
        conn.execute("INSERT INTO mc3_tags(mid, tid) VALUES (200, 12)", []).unwrap();

        conn.execute("INSERT INTO mc3_badges(category, id, value) VALUES (1, 100, 1)", [])
            .unwrap();
        conn.execute("INSERT INTO mc3_badges(category, id, value) VALUES (1, 200, 1)", [])
            .unwrap();

        // Tasks: unfinished, failed, recent finished (<7d), ancient finished (>7d, should be skipped), and Manga B unfinished
        conn.execute(
            "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES ('copy:alpha', 'www.mangacopy.com', 'ch2', 'AlphaManga\\第02话', ?1, NULL, 1, NULL)",
            params![r#"{"mid":100,"vid":502}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES ('copy:alpha', 'www.mangacopy.com', 'ch_err', 'AlphaManga\\第03话', ?1, 2, 2, ?2)",
            params![r#"{"mid":100,"vid":502}"#, now_secs - 3600],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES ('copy:alpha', 'www.mangacopy.com', 'ch1', 'AlphaManga\\第01话', ?1, 0, 3, ?2)",
            params![r#"{"mid":100,"vid":501}"#, now_secs - 1800],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES ('copy:alpha', 'www.mangacopy.com', 'ch_old', 'AlphaManga\\第00话', ?1, 0, 4, ?2)",
            params![r#"{"mid":100,"vid":501}"#, now_secs - 30 * 86_400],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES ('mhg:beta', 'www.manhuagui.com', 'v1', 'BetaManga\\第01话', ?1, NULL, 5, NULL)",
            params![r#"{"mid":200,"vid":601}"#],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO mc3_blobs(name, data) VALUES ('package', ?1)",
            params![b"fake-package-blob".as_slice()],
        )
        .unwrap();

        (100, 200, 501, 502, 601)
    }

    #[test]
    fn legacy_mangacon_auto_backups_and_migrates_per_bookshelf_losslessly_and_idempotently() {
        let tmp = TempDir::new().unwrap();
        let legacy_dir = tmp.path().join("legacy_appdata");
        let shelf_a = tmp.path().join("shelf_a");
        let shelf_b = tmp.path().join("shelf_b");
        let shelf_c = tmp.path().join("shelf_c");
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::create_dir_all(shelf_a.join("AlphaManga")).unwrap();
        fs::create_dir_all(shelf_b.join("BetaManga")).unwrap();
        fs::create_dir_all(&shelf_c).unwrap();

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let legacy_dat = legacy_dir.join("MangaCon.dat");
        seed_legacy_mangacon_dat(&legacy_dat, &shelf_a, now_secs);

        // 1. Shelf A matches legacy `download_folder` -> creates `.pre-v4-backup` and migrates cleanly
        let db_a_path = shelf_a.join("manga-library.sqlite");
        let db_a = LibraryDatabase::open(&db_a_path).unwrap();
        let report_a = db_a
            .migrate_with_legacy_candidates(&shelf_a, std::slice::from_ref(&legacy_dat))
            .expect("migrate shelf A");

        let expected_backup = legacy_dir.join("MangaCon.dat.pre-v4-backup");
        assert!(expected_backup.is_file(), "pre-v4 hot backup must be created");
        assert_eq!(report_a.backup_path.as_deref(), Some(expected_backup.as_path()));
        assert!(!report_a.already_migrated);
        assert_eq!(report_a.migrated_blobs, 1);

        // Verify hot backup is a real readable SQLite database with intact legacy rows
        let backup_conn = open_mangacon_readonly(&expected_backup).expect("open hot backup");
        let backup_mangas: i64 = backup_conn
            .query_row("SELECT COUNT(*) FROM mc3_mangas", [], |r| r.get(0))
            .unwrap();
        assert_eq!(backup_mangas, 2);
        drop(backup_conn);

        // Verify Schema v11 and migrated config/settings in Shelf A
        let version: i64 = db_a
            .connection()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 12);
        assert_eq!(
            read_config_value_if_exists(db_a.connection(), V4_LEGACY_MIGRATED_KEY).unwrap(),
            Some("1".to_string())
        );
        assert_eq!(
            read_config_value_if_exists(db_a.connection(), "download_folder").unwrap(),
            Some(shelf_a.to_string_lossy().to_string())
        );
        assert_eq!(
            read_config_value_if_exists(db_a.connection(), "auto_pack_cbz").unwrap(),
            Some("1".to_string())
        );
        assert_eq!(
            read_config_value_if_exists(db_a.connection(), "network_proxy_url").unwrap(),
            Some("http://127.0.0.1:7890".to_string())
        );

        // Verify Shelf A got AlphaManga's remapped groups, volumes, tags, badge, and 3 non-stale tasks
        let (alpha_mid, alpha_groups): (i64, String) = db_a
            .connection()
            .query_row(
                "SELECT rowid, groups FROM mc3_mangas WHERE uri = 'copy:alpha'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let ch1_vid: i64 = db_a
            .connection()
            .query_row(
                "SELECT rowid FROM mc3_volumes WHERE mid = ?1 AND key = 'ch1'",
                params![alpha_mid],
                |r| r.get(0),
            )
            .unwrap();
        let ch2_vid: i64 = db_a
            .connection()
            .query_row(
                "SELECT rowid FROM mc3_volumes WHERE mid = ?1 AND key = 'ch2'",
                params![alpha_mid],
                |r| r.get(0),
            )
            .unwrap();
        let parsed_groups: serde_json::Value = serde_json::from_str(&alpha_groups).unwrap();
        assert_eq!(parsed_groups[0]["volumes"][0].as_i64(), Some(ch1_vid));
        assert_eq!(parsed_groups[0]["volumes"][1].as_i64(), Some(ch2_vid));

        let alpha_task_extra: String = db_a
            .connection()
            .query_row(
                "SELECT extra FROM mc3_tasks WHERE mu = 'copy:alpha' AND vk = 'ch2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let extra_val: serde_json::Value = serde_json::from_str(&alpha_task_extra).unwrap();
        assert_eq!(extra_val["mid"].as_i64(), Some(alpha_mid));
        assert_eq!(extra_val["vid"].as_i64(), Some(ch2_vid));

        // Ancient finished task (`ch_old`, >7d) MUST NOT be migrated
        let stale_count: i64 = db_a
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM mc3_tasks WHERE mu = 'copy:alpha' AND vk = 'ch_old'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stale_count, 0);

        let alpha_badge: i64 = db_a
            .connection()
            .query_row(
                "SELECT value FROM mc3_badges WHERE category = 1 AND id = ?1",
                params![alpha_mid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(alpha_badge, 1);

        // Idempotency: second run must be a no-op
        let tasks_before: i64 = db_a
            .connection()
            .query_row("SELECT COUNT(*) FROM mc3_tasks", [], |r| r.get(0))
            .unwrap();
        let second_run = migrate_legacy_mangacon_on_connection(
            db_a.connection(),
            &shelf_a,
            std::slice::from_ref(&legacy_dat),
        )
        .unwrap();
        assert!(second_run.already_migrated);
        let tasks_after: i64 = db_a
            .connection()
            .query_row("SELECT COUNT(*) FROM mc3_tasks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tasks_before, tasks_after);

        // 2. Shelf B (different download_folder, only BetaManga exists under shelf_b)
        //    must migrate ONLY BetaManga + its task, binding download_folder to shelf_b!
        let db_b_path = shelf_b.join("manga-library.sqlite");
        let db_b = LibraryDatabase::open(&db_b_path).unwrap();
        let report_b = db_b
            .migrate_with_legacy_candidates(&shelf_b, std::slice::from_ref(&legacy_dat))
            .expect("migrate shelf B");
        assert!(!report_b.already_migrated);
        assert_eq!(report_b.migrated_mangas, 1);
        assert_eq!(report_b.migrated_volumes, 1);
        assert_eq!(report_b.migrated_tags, 1);
        assert_eq!(report_b.migrated_badges, 1);
        assert_eq!(report_b.migrated_tasks, 1);
        assert_eq!(
            read_config_value_if_exists(db_b.connection(), "download_folder").unwrap(),
            Some(shelf_b.to_string_lossy().to_string())
        );
        let b_uris: Vec<String> = db_b
            .connection()
            .prepare("SELECT uri FROM mc3_mangas")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(b_uris, vec!["mhg:beta".to_string()]);
        let b_task_uris: Vec<String> = db_b
            .connection()
            .prepare("SELECT mu FROM mc3_tasks")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(b_task_uris, vec!["mhg:beta".to_string()]);

        // 3. Shelf C (empty unrelated bookshelf) migrates zero legacy items and still marks migrated
        let db_c_path = shelf_c.join("manga-library.sqlite");
        let db_c = LibraryDatabase::open(&db_c_path).unwrap();
        let report_c = db_c
            .migrate_with_legacy_candidates(&shelf_c, std::slice::from_ref(&legacy_dat))
            .expect("migrate shelf C");
        assert_eq!(report_c.migrated_mangas, 0);
        assert_eq!(report_c.migrated_tasks, 0);
        assert_eq!(
            read_config_value_if_exists(db_c.connection(), V4_LEGACY_MIGRATED_KEY).unwrap(),
            Some("1".to_string())
        );
        assert_eq!(
            read_config_value_if_exists(db_c.connection(), "download_folder").unwrap(),
            Some(shelf_c.to_string_lossy().to_string())
        );
    }

    #[test]
    fn migration_prevents_cross_bookshelf_dump_and_supports_extra_roots_and_backfill() {
        let tmp = TempDir::new().unwrap();
        let legacy_dir = tmp.path().join("legacy_appdata");
        let shelf_a = tmp.path().join("shelf_a");
        let extra_a = tmp.path().join("extra_a");
        let shelf_b = tmp.path().join("shelf_b");
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::create_dir_all(shelf_a.join("AlphaManga")).unwrap();
        fs::create_dir_all(extra_a.join("GammaManga")).unwrap();
        fs::create_dir_all(shelf_b.join("BetaManga")).unwrap();

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let legacy_dat = legacy_dir.join("MangaCon.dat");
        seed_legacy_mangacon_dat(&legacy_dat, &shelf_a, now_secs);
        // Add GammaManga (located under extra_a), mark BetaManga as having a downloaded volume
        // (so BetaManga is clearly an existing Shelf B comic, not an uncreated Shelf A queue item),
        // and add a brand-new uncreated queued task `cp:brandnew`.
        {
            let conn = Connection::open(&legacy_dat).unwrap();
            conn.execute(
                "INSERT INTO mc3_volumes(rowid, mid, key, title, status) VALUES (602, 200, 'v0', '第00话', 0)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO mc3_mangas(rowid, uri, name, domain, groups, location, status, order_tick, update_tick) VALUES (300, 'cp:gamma', 'Gamma Series', 'www.copy20.com', '[]', 'GammaManga', 2, 1002, 2002)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, errors, order_index, finished_tick) VALUES ('cp:brandnew', 'www.copy20.com', 'bn1', 'BrandNewQueued\\第01话', NULL, NULL, 9, NULL)",
                [],
            )
            .unwrap();
        }

        // 1. Initial migration without extra_roots: migrates AlphaManga (and brand-new queued task),
        //    does NOT dump Shelf B's BetaManga!
        let db_a_path = shelf_a.join("manga-library.sqlite");
        let db_a = LibraryDatabase::open(&db_a_path).unwrap();
        let report_initial = db_a
            .migrate_with_legacy_candidates(&shelf_a, std::slice::from_ref(&legacy_dat))
            .expect("initial migrate shelf A");
        assert_eq!(report_initial.migrated_mangas, 1);

        let a_uris: Vec<String> = db_a
            .connection()
            .prepare("SELECT uri FROM mc3_mangas ORDER BY uri")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(a_uris, vec!["copy:alpha".to_string()]);

        let queued_brandnew: i64 = db_a
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM mc3_tasks WHERE mu = 'cp:brandnew'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            queued_brandnew, 1,
            "pure uncreated queued task matching legacy download_folder must migrate"
        );
        let leaked_beta_tasks: i64 = db_a
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM mc3_tasks WHERE mu = 'mhg:beta'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            leaked_beta_tasks, 0,
            "Shelf B's existing comic tasks must NOT leak into Shelf A"
        );

        // 2. Backfill after configuring `extra_a`: picks up GammaManga idempotently without duplicating Alpha
        let backfill = backfill_unmigrated_legacy_mangacon_on_connection(
            db_a.connection(),
            &shelf_a,
            std::slice::from_ref(&extra_a),
            std::slice::from_ref(&legacy_dat),
        )
        .expect("backfill with extra_roots");
        assert_eq!(backfill.migrated_mangas, 1);
        let a_uris_after: Vec<String> = db_a
            .connection()
            .prepare("SELECT uri FROM mc3_mangas ORDER BY uri")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            a_uris_after,
            vec!["copy:alpha".to_string(), "cp:gamma".to_string()]
        );
    }
}
