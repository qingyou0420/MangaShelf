use crate::{
    bookshelf::{
        assign_finale_ordinals, chapter_ordinal, classify_chapter_kind, is_finale_chapter_title,
    },
    domain::{
        chapter_title_from_id, normalize_path_key, strip_windows_verbatim_path, AuthorStatEntry,
        Chapter, ChapterKind, Comic, ComicCollection, DailyReadBucket, DatabaseStorageStats,
        FitMode, LibraryBackupExportReport, LibraryBackupImportReport, PageBookmark, ReadMode,
        ReadingDirection, ReadingHistoryEntry, ReadingInsights, ScanStatus, SeriesStatus,
        TagStatEntry,
    },
};
use anyhow::Result;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

pub type ComicSignatureMap = HashMap<String, (Option<String>, Option<String>)>;

/// Bitmask flags persisted in `comics.manual_overrides` to protect user-edited
/// metadata from being overwritten by filesystem rescans or remote update checks.
pub const MANUAL_OVERRIDE_NAME: i64 = 1 << 0;
pub const MANUAL_OVERRIDE_AUTHOR: i64 = 1 << 1;
pub const MANUAL_OVERRIDE_SERIES_STATUS: i64 = 1 << 2;
pub const MANUAL_OVERRIDE_TAGS: i64 = 1 << 3;

const MAX_READING_HISTORY_ROWS: i64 = 500;
const DB_BUSY_TIMEOUT_MS: u64 = 15_000;
const MAX_POOL_READERS: usize = 4;
mod backup;
const MAX_BACKUP_JSON_BYTES: u64 = 128 * 1024 * 1024;
const SUPPORTED_BACKUP_VERSION: u32 = 1;

static BACKUP_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static DB_WRITE_GENERATION: AtomicU64 = AtomicU64::new(1);

type PostCommitHook = Arc<dyn Fn(&Path) + Send + Sync>;
static POST_COMMIT_HOOKS: OnceLock<Mutex<Vec<PostCommitHook>>> = OnceLock::new();
static UNIFIED_DB_POOLS: OnceLock<Mutex<HashMap<String, Arc<UnifiedDbPool>>>> = OnceLock::new();

/// Returns the monotonically increasing global database write generation counter.
pub fn db_write_generation() -> u64 {
    DB_WRITE_GENERATION.load(Ordering::SeqCst)
}

/// Registers a process-level hook invoked after any successful `UnifiedDbPool` write commit.
pub fn register_post_commit_hook(hook: impl Fn(&Path) + Send + Sync + 'static) {
    let slot = POST_COMMIT_HOOKS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = slot.lock() {
        guard.push(Arc::new(hook));
    }
}

fn notify_post_commit(db_path: Option<&Path>) {
    DB_WRITE_GENERATION.fetch_add(1, Ordering::SeqCst);
    crate::mangacon::dedup_index::bump_dedup_index_epoch();
    if let Some(path) = db_path {
        if let Some(slot) = POST_COMMIT_HOOKS.get() {
            let hooks: Vec<PostCommitHook> = slot
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_default();
            for hook in hooks {
                hook(path);
            }
        }
    }
}

/// Process-level single-writer + pooled-reader SQLite manager indexed by normalized DB path.
///
/// Guarantees that every writer targeting the same `manga-library.sqlite` serializes through
/// a single `WAL` + `busy_timeout(8000)` + `foreign_keys = ON` + `synchronous = NORMAL`
/// connection while read queries execute concurrently across pooled `query_only` readers.
pub struct UnifiedDbPool {
    db_path: PathBuf,
    path_key: String,
    writer: Mutex<Option<LibraryDatabase>>,
    readers: Mutex<Vec<LibraryDatabase>>,
    migrated: AtomicBool,
    generation: AtomicU64,
}

impl UnifiedDbPool {
    /// Returns the shared process-level pool for `db_path` (normalized across slashes/case/verbatim prefixes).
    pub fn for_db_path(db_path: impl AsRef<Path>) -> Arc<Self> {
        let clean_path = strip_windows_verbatim_path(db_path.as_ref());
        let key = normalize_path_key(&clean_path);
        let registry = UNIFIED_DB_POOLS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = guard.get(&key) {
            return Arc::clone(existing);
        }
        let pool = Arc::new(Self {
            db_path: clean_path,
            path_key: key.clone(),
            writer: Mutex::new(None),
            readers: Mutex::new(Vec::new()),
            migrated: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        });
        guard.insert(key, Arc::clone(&pool));
        pool
    }

    /// Returns the shared process-level pool for the primary library database under `bookshelf_root`.
    pub fn for_bookshelf_root(bookshelf_root: impl AsRef<Path>) -> Arc<Self> {
        let db_path = crate::config::resolve_database_path(bookshelf_root.as_ref(), None);
        Self::for_db_path(db_path)
    }

    /// Closes and evicts the cached pool entry for `db_path` (e.g. before deleting a DB file).
    pub fn evict_path(db_path: impl AsRef<Path>) {
        let clean_path = strip_windows_verbatim_path(db_path.as_ref());
        let key = normalize_path_key(&clean_path);
        if let Some(registry) = UNIFIED_DB_POOLS.get() {
            let removed = registry
                .lock()
                .ok()
                .and_then(|mut guard| guard.remove(&key));
            if let Some(pool) = removed {
                pool.clear_readers();
                if let Ok(mut writer) = pool.writer.lock() {
                    *writer = None;
                }
                pool.migrated.store(false, Ordering::Release);
            }
        }
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn path_key(&self) -> &str {
        &self.path_key
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn notify_write_committed(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        notify_post_commit(Some(&self.db_path));
    }

    pub fn clear_readers(&self) {
        if let Ok(mut readers) = self.readers.lock() {
            readers.clear();
        }
    }

    pub fn ensure_migrated(&self) -> Result<()> {
        if self.migrated.load(Ordering::Acquire) && self.db_path.is_file() {
            return Ok(());
        }
        let mut guard = self
            .writer
            .lock()
            .map_err(|err| anyhow::anyhow!("数据库写锁异常: {err}"))?;
        let needs_open = guard.is_none() || !self.db_path.is_file();
        if needs_open || !self.migrated.load(Ordering::Acquire) {
            let db = LibraryDatabase::open(&self.db_path)?;
            db.migrate()?;
            *guard = Some(db);
            self.migrated.store(true, Ordering::Release);
            self.clear_readers();
        }
        Ok(())
    }

    /// Executes a write closure on the single serialized writer connection and notifies
    /// post-commit hooks / generation counters when the closure returns `Ok`.
    pub fn with_writer<T>(
        &self,
        callback: impl FnOnce(&mut LibraryDatabase) -> Result<T>,
    ) -> Result<T> {
        let result = {
            let mut guard = self
                .writer
                .lock()
                .map_err(|err| anyhow::anyhow!("数据库写锁异常: {err}"))?;
            let needs_open = guard.is_none() || !self.db_path.is_file();
            if needs_open {
                let db = LibraryDatabase::open(&self.db_path)?;
                db.migrate()?;
                *guard = Some(db);
                self.migrated.store(true, Ordering::Release);
                self.clear_readers();
            } else if !self.migrated.load(Ordering::Acquire) {
                if let Some(db) = guard.as_ref() {
                    db.migrate()?;
                    self.migrated.store(true, Ordering::Release);
                }
            }
            let db = guard.as_mut().expect("writer db initialized");
            callback(db)
        };
        if result.is_ok() {
            self.notify_write_committed();
        }
        result
    }

    /// Executes a write closure on the single serialized writer connection without forcing
    /// `LibraryDatabase::migrate()` (used by tracking/mangacon helpers so both unified
    /// `manga-library.sqlite` and legacy standalone `MangaCon.dat` serialize through the
    /// exact same process-level writer mutex without cross-connection `SQLITE_BUSY` locks).
    pub fn with_raw_writer<T>(
        &self,
        callback: impl FnOnce(&mut LibraryDatabase) -> Result<T>,
    ) -> Result<T> {
        let result = {
            let mut guard = self
                .writer
                .lock()
                .map_err(|err| anyhow::anyhow!("数据库写锁异常: {err}"))?;
            let needs_open = guard.is_none() || !self.db_path.is_file();
            if needs_open {
                let db = LibraryDatabase::open(&self.db_path)?;
                *guard = Some(db);
                self.migrated.store(false, Ordering::Release);
                self.clear_readers();
            }
            let db = guard.as_mut().expect("writer db initialized");
            callback(db)
        };
        if result.is_ok() {
            self.notify_write_committed();
        }
        result
    }

    /// Convenience wrapper exposing the raw `&Connection` of the serialized writer.
    pub fn with_writer_conn<T>(
        &self,
        callback: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        self.with_writer(|db| callback(db.connection()))
    }

    /// Executes a closure inside an `IMMEDIATE` transaction on the serialized writer.
    pub fn with_writer_tx<T>(
        &self,
        callback: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_writer(|db| db.with_immediate_transaction(callback))
    }

    /// Executes a read-only closure on a pooled `query_only` connection, returning `Ok(None)`
    /// without creating the SQLite file if it does not yet exist on disk.
    pub fn with_existing_reader<T>(
        &self,
        callback: impl FnOnce(&LibraryDatabase) -> Result<T>,
    ) -> Result<Option<T>> {
        if self.db_path.as_os_str().is_empty() || !self.db_path.is_file() {
            self.clear_readers();
            self.migrated.store(false, Ordering::Release);
            return Ok(None);
        }
        self.ensure_migrated()?;
        let reader = {
            let mut pool = self
                .readers
                .lock()
                .map_err(|err| anyhow::anyhow!("数据库读池锁异常: {err}"))?;
            pool.pop()
        };
        let reader = match reader {
            Some(conn) => conn,
            None => LibraryDatabase::open_readonly(&self.db_path)?,
        };
        let result = callback(&reader);
        if result.is_ok() {
            if let Ok(mut pool) = self.readers.lock() {
                if pool.len() < MAX_POOL_READERS {
                    pool.push(reader);
                }
            }
        }
        result.map(Some)
    }

    /// Executes a read-only closure on a pooled `query_only` connection.
    pub fn with_reader<T>(
        &self,
        callback: impl FnOnce(&LibraryDatabase) -> Result<T>,
    ) -> Result<T> {
        self.with_existing_reader(callback)?.ok_or_else(|| {
            anyhow::anyhow!("数据库文件不存在: {}", self.db_path.display())
        })
    }

    /// Convenience wrapper exposing the raw `&Connection` of a pooled read-only connection.
    pub fn with_reader_conn<T>(
        &self,
        callback: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        self.with_reader(|db| callback(db.connection()))
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_GET_COMIC_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, Clone)]
pub struct ScannedComicCommit {
    pub expected_existing: bool,
    pub original_cover: Option<PathBuf>,
    pub comic: Comic,
    pub chapters: Option<Vec<Chapter>>,
    pub fingerprint: Option<String>,
    pub cheap_signature: Option<String>,
}

pub struct LibraryDatabase {
    connection: Connection,
}

impl LibraryDatabase {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let connection = Connection::open(path)?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        let _ = connection.pragma_update(None, "journal_mode", "WAL");
        let _ = connection.pragma_update(None, "synchronous", "NORMAL");
        connection.busy_timeout(Duration::from_millis(DB_BUSY_TIMEOUT_MS))?;
        Ok(Self { connection })
    }

    pub fn open_readonly(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(Duration::from_millis(DB_BUSY_TIMEOUT_MS))?;
        let _ = connection.pragma_update(None, "query_only", "ON");
        Ok(Self { connection })
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub(crate) fn path(&self) -> Option<PathBuf> {
        self.connection
            .path()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
    }

    fn begin_immediate_transaction(&self) -> rusqlite::Result<rusqlite::Transaction<'_>> {
        rusqlite::Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
    }

    pub fn with_immediate_transaction<T>(
        &self,
        callback: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let tx = self.begin_immediate_transaction()?;
        let result = callback(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn migrate(&self) -> Result<()> {
        const SCHEMA_VERSION: i32 = 12;
        let version: i32 = self
            .connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version >= SCHEMA_VERSION {
            self.reconcile_legacy_update_notes()?;
            return Ok(());
        }
        self.connection.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS comics (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                location TEXT NOT NULL,
                source_uri TEXT NOT NULL,
                source_scheme TEXT,
                source_domain TEXT,
                local_path TEXT,
                cover_path TEXT,
                chapter_count INTEGER NOT NULL DEFAULT 0,
                image_count INTEGER NOT NULL DEFAULT 0,
                latest_chapter_title TEXT,
                local_fingerprint TEXT,
                read_progress_page INTEGER NOT NULL DEFAULT 0,
                scan_status TEXT NOT NULL DEFAULT 'pending',
                has_update INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
            );

            CREATE TABLE IF NOT EXISTS comic_tags (
                comic_id TEXT NOT NULL,
                tag TEXT NOT NULL,
                PRIMARY KEY (comic_id, tag),
                FOREIGN KEY (comic_id) REFERENCES comics(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS chapters (
                id TEXT PRIMARY KEY,
                comic_id TEXT NOT NULL,
                title TEXT NOT NULL,
                path TEXT NOT NULL,
                ordinal REAL,
                page_count INTEGER NOT NULL DEFAULT 0,
                read_progress_page INTEGER NOT NULL DEFAULT 0,
                special_kind TEXT NOT NULL DEFAULT 'other',
                updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY (comic_id) REFERENCES comics(id) ON DELETE CASCADE
            );
            "#,
        )?;
        self.ensure_comics_column("cover_path", "TEXT")?;
        self.ensure_comics_column("latest_chapter_title", "TEXT")?;
        self.ensure_comics_column("local_fingerprint", "TEXT")?;
        self.ensure_comics_column("has_update", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_comics_column("author", "TEXT")?;
        self.ensure_comics_column("favorited", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_comics_column("last_read_chapter_id", "TEXT")?;
        self.ensure_comics_column("last_read_at", "TEXT")?;
        self.ensure_comics_column("reading_direction", "TEXT NOT NULL DEFAULT 'ltr'")?;
        self.ensure_comics_column("fit_mode", "TEXT NOT NULL DEFAULT 'contain'")?;
        self.ensure_comics_column("last_read_chapter_title", "TEXT")?;
        self.ensure_comics_column("last_read_chapter_ordinal", "REAL")?;
        self.ensure_comics_column("last_read_chapter_pages", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_comics_column("read_mode", "TEXT NOT NULL DEFAULT 'page'")?;
        self.ensure_chapters_column("fingerprint", "TEXT")?;
        self.ensure_chapters_column("is_updated", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_comics_column("cheap_signature", "TEXT")?;
        self.ensure_comics_column("shelf_updated_at", "TEXT")?;
        self.ensure_comics_column("shelf_update_note", "TEXT")?;
        self.ensure_comics_column("series_status", "TEXT")?;
        self.ensure_comics_column("spread_offset", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_comics_column("image_filter", "TEXT")?;
        self.ensure_comics_column("scroll_width", "INTEGER")?;
        self.ensure_comics_column("prefs_customized", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_comics_column("manual_overrides", "INTEGER NOT NULL DEFAULT 0")?;
        self.connection.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS library_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_chapters_comic_id
            ON chapters(comic_id, ordinal);

            CREATE TABLE IF NOT EXISTS bookmarks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                comic_id TEXT NOT NULL,
                chapter_id TEXT NOT NULL,
                chapter_title TEXT NOT NULL DEFAULT '',
                page_index INTEGER NOT NULL,
                note TEXT,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                UNIQUE(comic_id, chapter_id, page_index),
                FOREIGN KEY (comic_id) REFERENCES comics(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_bookmarks_comic_id
            ON bookmarks(comic_id);

            CREATE TABLE IF NOT EXISTS collections (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                sort_order INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
            );

            CREATE TABLE IF NOT EXISTS collection_comics (
                collection_id TEXT NOT NULL,
                comic_id TEXT NOT NULL,
                added_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY (collection_id, comic_id),
                FOREIGN KEY (collection_id) REFERENCES collections(id) ON DELETE CASCADE,
                FOREIGN KEY (comic_id) REFERENCES comics(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_collection_comics_comic_id
            ON collection_comics(comic_id);

            CREATE INDEX IF NOT EXISTS idx_comics_location
            ON comics(location);
            CREATE INDEX IF NOT EXISTS idx_comics_location_nocase
            ON comics(location COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_comics_local_path
            ON comics(local_path);
            CREATE INDEX IF NOT EXISTS idx_comics_local_path_nocase
            ON comics(local_path COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_comics_source_uri
            ON comics(source_uri);
            CREATE INDEX IF NOT EXISTS idx_comics_source_uri_nocase
            ON comics(source_uri COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_comics_scan_status
            ON comics(scan_status);
            CREATE INDEX IF NOT EXISTS idx_chapters_comic_updated
            ON chapters(comic_id) WHERE is_updated != 0;
            CREATE INDEX IF NOT EXISTS idx_chapters_low_pages
            ON chapters(comic_id) WHERE page_count <= 2;

            CREATE TABLE IF NOT EXISTS reading_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                comic_id TEXT NOT NULL,
                chapter_id TEXT NOT NULL,
                chapter_title TEXT NOT NULL DEFAULT '',
                page_index INTEGER NOT NULL DEFAULT 0,
                max_page_index INTEGER NOT NULL DEFAULT 0,
                total_pages INTEGER NOT NULL DEFAULT 0,
                read_date TEXT NOT NULL,
                read_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                UNIQUE(comic_id, chapter_id, read_date),
                FOREIGN KEY (comic_id) REFERENCES comics(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_reading_history_read_at
            ON reading_history(read_at DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_reading_history_comic_id
            ON reading_history(comic_id);

            CREATE TABLE IF NOT EXISTS daily_reading_stats (
                date TEXT PRIMARY KEY,
                chapters_touched INTEGER NOT NULL DEFAULT 0,
                pages_read INTEGER NOT NULL DEFAULT 0,
                reading_seconds INTEGER NOT NULL DEFAULT 0
            );
            "#,
        )?;
        self.ensure_column("reading_history", "max_page_index", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column(
            "daily_reading_stats",
            "reading_seconds",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        if version < 5 {
            self.seed_baseline_for_existing_library()?;
        }
        if version < 7 {
            self.recompute_all_chapter_ordinals_and_kinds()?;
        }
        self.reconcile_legacy_update_notes()?;
        if version < 10 {
            self.backfill_reading_history_from_comics()?;
        }
        if version < 11 {
            crate::mangacon::migration::ensure_mangacon_schema(&self.connection)?;
            #[cfg(not(test))]
            {
                let inferred_root = self
                    .path()
                    .as_deref()
                    .and_then(crate::mangacon::worker_state::infer_bookshelf_root_from_db_path)
                    .or_else(crate::mangacon::worker_state::get_active_bookshelf_root);
                if let Some(root) = inferred_root {
                    let candidates = crate::mangacon::migration::discover_legacy_mangacon_candidates();
                    let extra_roots =
                        crate::mangacon::worker_state::get_active_extra_bookshelf_roots();
                    let _ = crate::mangacon::migration::migrate_legacy_mangacon_on_connection_with_extras(
                        &self.connection,
                        &root,
                        &extra_roots,
                        &candidates,
                    );
                }
            }
        }
        if self.has_table("mc3_mangas")? {
            self.ensure_column("mc3_mangas", "comic_id", "TEXT")?;
            self.connection.execute_batch(
                r#"
                CREATE INDEX IF NOT EXISTS idx_mc3_mangas_comic_id
                ON mc3_mangas(comic_id);
                "#,
            )?;
            let _ = self.sync_mc3_manga_links();
        }
        self.connection.execute_batch("PRAGMA user_version = 12;")?;
        let _ = self.compact_if_bloated();
        Ok(())
    }

    pub fn migrate_with_legacy_candidates(
        &self,
        bookshelf_root: &Path,
        legacy_candidates: &[PathBuf],
    ) -> Result<crate::mangacon::migration::LegacyMigrationReport> {
        self.migrate()?;
        crate::mangacon::migration::migrate_legacy_mangacon_on_connection(
            &self.connection,
            bookshelf_root,
            legacy_candidates,
        )
    }

    fn backfill_reading_history_from_comics(&self) -> Result<()> {
        if !self.has_table("comics")? || !self.has_table("reading_history")? {
            return Ok(());
        }
        self.connection.execute(
            r#"
            INSERT OR IGNORE INTO reading_history (
                comic_id, chapter_id, chapter_title, page_index, max_page_index, total_pages, read_date, read_at
            )
            SELECT
                id,
                last_read_chapter_id,
                COALESCE(last_read_chapter_title, ''),
                COALESCE(read_progress_page, 0),
                COALESCE(read_progress_page, 0),
                COALESCE(last_read_chapter_pages, 0),
                substr(last_read_at, 1, 10),
                last_read_at
            FROM comics
            WHERE last_read_at IS NOT NULL
              AND TRIM(last_read_at) != ''
              AND last_read_chapter_id IS NOT NULL
              AND TRIM(last_read_chapter_id) != ''
            "#,
            [],
        )?;
        Ok(())
    }

    pub fn baseline_completed_at(&self) -> Result<Option<String>> {
        self.meta_value("baseline_completed_at")
    }

    pub fn set_baseline_completed_at(&self, stamp: &str) -> Result<()> {
        self.set_meta_value("baseline_completed_at", stamp)
    }

    pub fn clear_shelf_updates(&self) -> Result<usize> {
        self.with_immediate_transaction(|tx| {
            let _ = tx.execute(
                "UPDATE chapters SET is_updated = 0 WHERE is_updated != 0",
                [],
            );
            let changed = tx.execute(
                r#"
                UPDATE comics
                SET shelf_updated_at = NULL, shelf_update_note = NULL
                WHERE shelf_updated_at IS NOT NULL OR shelf_update_note IS NOT NULL
                "#,
                [],
            )?;
            Ok(changed)
        })
    }

    pub fn set_comic_shelf_update_note(
        &self,
        comic_id: &str,
        note: Option<&str>,
    ) -> Result<()> {
        let tx = self.begin_immediate_transaction()?;
        tx.execute(
            "UPDATE comics SET shelf_update_note = ?1 WHERE id = ?2",
            params![note, comic_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn dismiss_comic_update(&self, comic_id: &str) -> Result<Option<Comic>> {
        let tx = self.begin_immediate_transaction()?;
        tx.execute(
            "UPDATE chapters SET is_updated = 0 WHERE comic_id = ?1 AND is_updated != 0",
            params![comic_id],
        )?;
        tx.execute(
            "UPDATE comics SET shelf_update_note = NULL, updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
            params![comic_id],
        )?;
        tx.commit()?;
        self.get_comic(comic_id)
    }

    pub fn dismiss_all_shelf_updates(&self) -> Result<usize> {
        let tx = self.begin_immediate_transaction()?;
        tx.execute(
            "UPDATE chapters SET is_updated = 0 WHERE is_updated != 0",
            [],
        )?;
        let changed = tx.execute(
            r#"
            UPDATE comics
            SET shelf_update_note = NULL, updated_at = CURRENT_TIMESTAMP
            WHERE shelf_update_note IS NOT NULL
            "#,
            [],
        )?;
        tx.commit()?;
        Ok(changed)
    }

    fn seed_baseline_for_existing_library(&self) -> Result<()> {
        if self.baseline_completed_at()?.is_some() {
            return Ok(());
        }
        let count: i64 = self
            .connection
            .query_row("SELECT COUNT(*) FROM comics", [], |row| row.get(0))?;
        if count <= 0 {
            return Ok(());
        }
        let stamp = self.now_stamp();
        self.set_baseline_completed_at(&stamp)?;
        self.clear_shelf_updates()?;
        Ok(())
    }

    pub fn storage_stats(&self) -> Result<DatabaseStorageStats> {
        let page_size: u64 = self
            .connection
            .query_row("PRAGMA page_size", [], |row| row.get::<_, i64>(0))?
            .max(1) as u64;
        let page_count: u64 = self
            .connection
            .query_row("PRAGMA page_count", [], |row| row.get::<_, i64>(0))?
            .max(0) as u64;
        let freelist_count: u64 = self
            .connection
            .query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0))?
            .max(0) as u64;
        Ok(DatabaseStorageStats {
            file_bytes: page_count.saturating_mul(page_size),
            free_bytes: freelist_count.saturating_mul(page_size),
            freed_bytes: 0,
        })
    }

    pub fn compact(&self) -> Result<DatabaseStorageStats> {
        let before = self.storage_stats()?;
        self.connection.execute_batch("VACUUM;")?;
        let _ = self
            .connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        let mut after = self.storage_stats()?;
        after.freed_bytes = before.file_bytes.saturating_sub(after.file_bytes);
        Ok(after)
    }

    pub fn compact_if_bloated(&self) -> Result<Option<DatabaseStorageStats>> {
        let stats = self.storage_stats()?;
        const MIN_RECLAIM_BYTES: u64 = 16 * 1024 * 1024;
        if stats.free_bytes >= MIN_RECLAIM_BYTES
            && stats.file_bytes > 0
            && stats.free_bytes.saturating_mul(4) >= stats.file_bytes
        {
            return self.compact().map(Some);
        }
        Ok(None)
    }

    fn recompute_all_chapter_ordinals_and_kinds(&self) -> Result<usize> {
        if self
            .meta_value("chapter_ordinals_recomputed_v2")?
            .as_deref()
            == Some("1")
        {
            return Ok(0);
        }
        if !self.has_table("chapters")? {
            return Ok(0);
        }
        let mut stmt = self
            .connection
            .prepare("SELECT id, comic_id, title, ordinal, special_kind FROM chapters")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<f64>>(3)?.map(|v| v as f32),
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let mut by_comic: HashMap<String, Vec<(Chapter, Option<f32>, String)>> = HashMap::new();
        for (id, comic_id, title, old_ord, old_kind_str) in rows {
            let new_kind = classify_chapter_kind(&title);
            let new_ord = chapter_ordinal(&title);
            let ch = Chapter {
                id,
                comic_id: comic_id.clone(),
                title,
                path: std::path::PathBuf::new(),
                ordinal: new_ord,
                page_count: 0,
                read_progress_page: 0,
                special_kind: new_kind,
                fingerprint: None,
                is_updated: false,
            };
            by_comic
                .entry(comic_id)
                .or_default()
                .push((ch, old_ord, old_kind_str));
        }

        let tx = self.begin_immediate_transaction()?;
        let mut changed_count = 0usize;
        {
            let mut upd_stmt = tx.prepare_cached(
                "UPDATE chapters SET ordinal = ?1, special_kind = ?2 WHERE id = ?3",
            )?;
            for (_comic_id, items) in by_comic.iter_mut() {
                let mut ch_only: Vec<Chapter> = items.iter().map(|(c, _, _)| c.clone()).collect();
                if ch_only.iter().any(|c| {
                    c.special_kind == ChapterKind::Regular
                        && c.ordinal.is_none()
                        && is_finale_chapter_title(&c.title)
                }) {
                    assign_finale_ordinals(&mut ch_only);
                }
                for (ch, (_, old_ord, old_kind_str)) in ch_only.iter().zip(items.iter()) {
                    let kind_str = ch.special_kind.as_str();
                    let ord_changed = match (ch.ordinal, *old_ord) {
                        (None, None) => false,
                        (Some(a), Some(b)) => (a - b).abs() > 1e-4,
                        _ => true,
                    };
                    if ord_changed || kind_str != old_kind_str {
                        upd_stmt.execute(params![
                            ch.ordinal.map(|v| v as f64),
                            kind_str,
                            ch.id
                        ])?;
                        changed_count += 1;
                    }
                }
            }
        }
        tx.execute(
            r#"
            UPDATE comics
            SET last_read_chapter_ordinal = (
                SELECT ch.ordinal FROM chapters ch WHERE ch.id = comics.last_read_chapter_id
            )
            WHERE last_read_chapter_id IS NOT NULL
              AND EXISTS (SELECT 1 FROM chapters ch WHERE ch.id = comics.last_read_chapter_id)
            "#,
            [],
        )?;
        tx.commit()?;
        self.set_meta_value("chapter_ordinals_recomputed_v2", "1")?;
        Ok(changed_count)
    }

    fn reconcile_legacy_update_notes(&self) -> Result<usize> {
        if self
            .meta_value("legacy_update_notes_reconciled_v2")?
            .as_deref()
            == Some("1")
        {
            return Ok(0);
        }
        if !self.has_table("comics")? || !self.has_table("chapters")? {
            return Ok(0);
        }
        let mut stmt = self.connection.prepare(
            r#"
            SELECT c.id, c.shelf_update_note, c.last_read_chapter_id, c.last_read_chapter_ordinal, c.scan_status
            FROM comics c
            WHERE c.shelf_update_note IS NOT NULL
              AND TRIM(c.shelf_update_note) != ''
            "#,
        )?;
        let candidates = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<f64>>(3)?.map(|v| v as f32),
                    row.get::<_, String>(4).unwrap_or_default(),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let tx = self.begin_immediate_transaction()?;
        let mut reconciled = 0usize;
        for (comic_id, note, last_read_id, last_read_ord, scan_status) in candidates {
            let trimmed = note.trim();
            if trimmed == "新书" {
                if last_read_id.is_some() {
                    tx.execute(
                        "UPDATE comics SET shelf_update_note = NULL WHERE id = ?1",
                        params![comic_id],
                    )?;
                    reconciled += 1;
                }
                continue;
            }
            if trimmed.starts_with("更新至") {
                let existing_updated: usize = tx
                    .query_row(
                        "SELECT COUNT(*) FROM chapters WHERE comic_id = ?1 AND COALESCE(is_updated, 0) != 0",
                        params![comic_id],
                        |row| row.get::<_, i64>(0),
                    )
                    .unwrap_or(0)
                    .max(0) as usize;
                let next_note = (existing_updated > 0)
                    .then(|| format!("更新了{existing_updated}话"));
                tx.execute(
                    "UPDATE comics SET shelf_update_note = ?1 WHERE id = ?2",
                    params![next_note, comic_id],
                )?;
                reconciled += 1;
                continue;
            }
            let digits = trimmed
                .strip_prefix("更新了")
                .or_else(|| trimmed.strip_prefix("新增"))
                .and_then(|s| s.strip_suffix("话"))
                .and_then(|s| s.trim().parse::<usize>().ok())
                .filter(|&n| n > 0);
            let Some(target_count) = digits else {
                continue;
            };

            // Clear `is_updated` on any chapters already read or <= last_read_ord
            tx.execute(
                "UPDATE chapters SET is_updated = 0 WHERE comic_id = ?1 AND is_updated != 0 AND read_progress_page > 0",
                params![comic_id],
            )?;
            if let Some(ref lr_id) = last_read_id {
                tx.execute(
                    "UPDATE chapters SET is_updated = 0 WHERE id = ?1 AND is_updated != 0",
                    params![lr_id],
                )?;
            }
            if let Some(lr_ord) = last_read_ord {
                tx.execute(
                    "UPDATE chapters SET is_updated = 0 WHERE comic_id = ?1 AND is_updated != 0 AND ordinal IS NOT NULL AND ordinal <= ?2",
                    params![comic_id, lr_ord as f64],
                )?;
            }

            let existing_updated: usize = tx
                .query_row(
                    "SELECT COUNT(*) FROM chapters WHERE comic_id = ?1 AND COALESCE(is_updated, 0) != 0",
                    params![comic_id],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or(0)
                .max(0) as usize;

            if existing_updated > 0 {
                let desired_note = format!("更新了{existing_updated}话");
                if trimmed != desired_note {
                    tx.execute(
                        "UPDATE comics SET shelf_update_note = ?1 WHERE id = ?2",
                        params![desired_note, comic_id],
                    )?;
                    reconciled += 1;
                }
                continue;
            }

            let mut ch_stmt = tx.prepare_cached(
                r#"
                SELECT id, ordinal, read_progress_page, special_kind
                FROM chapters
                WHERE comic_id = ?1
                ORDER BY CASE special_kind
                    WHEN 'regular' THEN 0
                    WHEN 'machine_translation' THEN 1
                    WHEN 'volume' THEN 2
                    ELSE 3
                END ASC,
                COALESCE(ordinal, -1) DESC,
                title DESC
                "#,
            )?;
            let ch_rows = ch_stmt
                .query_map(params![comic_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<f64>>(1)?.map(|v| v as f32),
                        row.get::<_, i64>(2)?.max(0) as u32,
                        row.get::<_, String>(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(ch_stmt);

            if ch_rows.is_empty() {
                if !scan_status.eq_ignore_ascii_case("queued") {
                    tx.execute(
                        "UPDATE comics SET shelf_update_note = NULL WHERE id = ?1",
                        params![comic_id],
                    )?;
                    reconciled += 1;
                }
                continue;
            }
            // Check if the highest chapter was already read
            let top_already_read = ch_rows.first().is_some_and(|(id, ord, prog, _)| {
                *prog > 0
                    || last_read_id.as_deref() == Some(id.as_str())
                    || (ord.is_some()
                        && last_read_ord.is_some()
                        && ord.unwrap_or(0.0) <= last_read_ord.unwrap_or(-1.0))
            });
            if top_already_read {
                tx.execute(
                    "UPDATE comics SET shelf_update_note = NULL WHERE id = ?1",
                    params![comic_id],
                )?;
                reconciled += 1;
                continue;
            }

            let mut to_mark = Vec::new();
            for (ch_id, ch_ord, prog, kind) in &ch_rows {
                if to_mark.len() >= target_count {
                    break;
                }
                if kind == "regular"
                    && *prog == 0
                    && last_read_id.as_deref() != Some(ch_id.as_str())
                    && ch_ord.zip(last_read_ord).is_none_or(|(co, lo)| co > lo)
                {
                    to_mark.push(ch_id.clone());
                }
            }
            if to_mark.is_empty() {
                for (ch_id, _, prog, _) in ch_rows.iter().take(target_count) {
                    if *prog == 0 && last_read_id.as_deref() != Some(ch_id.as_str()) {
                        to_mark.push(ch_id.clone());
                    }
                }
            }
            for ch_id in &to_mark {
                tx.execute(
                    "UPDATE chapters SET is_updated = 1 WHERE id = ?1",
                    params![ch_id],
                )?;
            }
            let next_note = if to_mark.is_empty() {
                None
            } else {
                Some(format!("更新了{}话", to_mark.len()))
            };
            if next_note.as_deref() != Some(trimmed) || !to_mark.is_empty() {
                tx.execute(
                    "UPDATE comics SET shelf_update_note = ?1 WHERE id = ?2",
                    params![next_note, comic_id],
                )?;
                reconciled += 1;
            }
        }
        tx.commit()?;
        self.set_meta_value("legacy_update_notes_reconciled_v1", "1")?;
        self.set_meta_value("legacy_update_notes_reconciled_v2", "1")?;
        Ok(reconciled)
    }

    fn meta_value(&self, key: &str) -> Result<Option<String>> {
        let mut stmt = self
            .connection
            .prepare_cached("SELECT value FROM library_meta WHERE key = ?1")?;
        stmt.query_row(params![key], |row| row.get(0))
            .optional()
            .map_err(Into::into)
    }

    fn set_meta_value(&self, key: &str, value: &str) -> Result<()> {
        self.connection
            .prepare_cached(
                r#"
                INSERT INTO library_meta (key, value) VALUES (?1, ?2)
                ON CONFLICT(key) DO UPDATE SET value = excluded.value
                "#,
            )?
            .execute(params![key, value])?;
        Ok(())
    }

    pub fn now_stamp(&self) -> String {
        now_stamp_on(&self.connection)
    }

    pub fn upsert_comic(&self, comic: &Comic) -> Result<()> {
        upsert_comic_on(&self.connection, comic)
    }

    pub fn update_comic_cover(
        &self,
        comic_id: &str,
        cover_path: Option<&Path>,
    ) -> Result<Option<Comic>> {
        let cover_str = cover_path.map(path_to_string_lossy);
        self.connection
            .prepare_cached(
                "UPDATE comics SET cover_path = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
            )?
            .execute(params![cover_str, comic_id])?;
        self.get_comic(comic_id)
    }

    pub fn upsert_comics(&mut self, comics: &[Comic]) -> Result<()> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for comic in comics {
            upsert_comic_on(&transaction, comic)?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn list_comics(&self) -> Result<Vec<Comic>> {
        let mut statement = self.connection.prepare_cached(
            r#"
            SELECT id, name, location, local_path, cover_path, chapter_count, image_count,
                   latest_chapter_title, read_progress_page, scan_status, author, favorited,
                   last_read_chapter_id, last_read_at, reading_direction, fit_mode,
                   last_read_chapter_title, last_read_chapter_ordinal, last_read_chapter_pages,
                   read_mode, shelf_updated_at, shelf_update_note, source_uri, series_status,
                   spread_offset, image_filter, scroll_width, prefs_customized
            FROM comics
            ORDER BY location
            "#,
        )?;

        let mut comics = statement
            .query_map([], map_comic_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        let mut tags = self.all_tags()?;
        let bookmark_counts = self.all_bookmark_counts().unwrap_or_default();
        let mut comic_collections = self.all_comic_collections().unwrap_or_default();
        for comic in &mut comics {
            comic.tags = tags.remove(&comic.id).unwrap_or_default();
            comic.bookmark_count = bookmark_counts.get(&comic.id).copied().unwrap_or(0);
            comic.collection_ids = comic_collections.remove(&comic.id).unwrap_or_default();
            fill_chapter_title(comic);
        }
        Ok(comics)
    }

    pub fn comic_signatures(&self) -> Result<ComicSignatureMap> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, local_fingerprint, cheap_signature FROM comics",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                (
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ),
            ))
        })?;
        rows.collect::<rusqlite::Result<HashMap<_, _>>>()
            .map_err(Into::into)
    }

    pub fn get_comic(&self, comic_id: &str) -> Result<Option<Comic>> {
        #[cfg(test)]
        TEST_GET_COMIC_CALLS.with(|c| c.set(c.get() + 1));
        let mut statement = self.connection.prepare_cached(
            r#"
            SELECT id, name, location, local_path, cover_path, chapter_count, image_count,
                   latest_chapter_title, read_progress_page, scan_status, author, favorited,
                   last_read_chapter_id, last_read_at, reading_direction, fit_mode,
                   last_read_chapter_title, last_read_chapter_ordinal, last_read_chapter_pages,
                   read_mode, shelf_updated_at, shelf_update_note, source_uri, series_status,
                   spread_offset, image_filter, scroll_width, prefs_customized
            FROM comics
            WHERE id = ?1
            "#,
        )?;
        let mut rows = statement.query(params![comic_id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let mut comic = map_comic_row(row)?;
        drop(rows);
        drop(statement);
        comic.tags = self.tags_for_comic(&comic.id).unwrap_or_default();
        comic.bookmark_count = self.bookmark_count_for_comic(&comic.id).unwrap_or(0);
        comic.collection_ids = self.collection_ids_for_comic(&comic.id).unwrap_or_default();
        fill_chapter_title(&mut comic);
        Ok(Some(comic))
    }

    pub(crate) fn comics_for_local_changes(&self, paths: &[&Path]) -> Result<Vec<Comic>> {
        let mut ids = HashSet::new();
        let mut lookup = self
            .connection
            .prepare_cached("SELECT id FROM comics WHERE id=?1 OR local_path=?2 COLLATE NOCASE")?;
        let mut check_unlinked = false;
        for path in paths {
            let mut rows = lookup.query(params![
                crate::domain::local_comic_id(path),
                path_to_string_lossy(path)
            ])?;
            let mut found = false;
            while let Some(row) = rows.next()? {
                ids.insert(row.get::<_, String>(0)?);
                found = true;
            }
            check_unlinked |= !found;
        }
        if check_unlinked {
            let mut stmt = self.connection.prepare_cached(
                "SELECT id FROM comics WHERE local_path IS NULL OR local_path=''",
            )?;
            for id in stmt.query_map([], |row| row.get::<_, String>(0))? {
                ids.insert(id?);
            }
        }
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort();
        self.get_comics_by_ids(&ids)
    }

    pub fn get_comics_by_ids(&self, comic_ids: &[String]) -> Result<Vec<Comic>> {
        let mut seen = HashSet::new();
        let mut comics = Vec::with_capacity(comic_ids.len());
        for raw_id in comic_ids {
            let cid = raw_id.trim();
            if cid.is_empty() || !seen.insert(cid.to_string()) {
                continue;
            }
            if let Some(comic) = self.get_comic(cid)? {
                comics.push(comic);
            }
        }
        Ok(comics)
    }

    pub fn commit_scanned_comic(
        &self,
        comic: &Comic,
        chapters: Option<&[Chapter]>,
        fingerprint: Option<&str>,
    ) -> Result<()> {
        self.commit_scanned_comic_with_signature(comic, chapters, fingerprint, None)
    }

    pub fn commit_scanned_comic_with_signature(
        &self,
        comic: &Comic,
        chapters: Option<&[Chapter]>,
        fingerprint: Option<&str>,
        cheap_signature: Option<&str>,
    ) -> Result<()> {
        let tx = self.begin_immediate_transaction()?;
        commit_scan_on(&tx, comic, chapters, fingerprint, cheap_signature, None)?;
        tx.commit()?;
        Ok(())
    }

    pub fn commit_scanned_comics_batch(&self, items: &[ScannedComicCommit]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let tx = self.begin_immediate_transaction()?;
        for item in items {
            commit_scan_on(
                &tx,
                &item.comic,
                item.chapters.as_deref(),
                item.fingerprint.as_deref(),
                item.cheap_signature.as_deref(),
                Some(item),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn update_cheap_signatures_batch(&self, updates: &[(String, String)]) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let tx = self.begin_immediate_transaction()?;
        {
            let mut stmt =
                tx.prepare_cached("UPDATE comics SET cheap_signature = ?1 WHERE id = ?2")?;
            for (comic_id, signature) in updates {
                stmt.execute(params![signature, comic_id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_chapter(&self, chapter: &Chapter) -> Result<()> {
        upsert_chapter_on(&self.connection, chapter)
    }

    pub fn replace_chapters_for_comic(&self, comic_id: &str, chapters: &[Chapter]) -> Result<()> {
        let tx = self.begin_immediate_transaction()?;
        replace_chapters_on(&tx, comic_id, chapters, false)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn commit_chapter_scan(
        &self,
        comic_id: &str,
        chapters: &[Chapter],
        fingerprint: Option<&str>,
    ) -> Result<Vec<Chapter>> {
        let tx = self.begin_immediate_transaction()?;
        replace_chapters_on(&tx, comic_id, chapters, true)?;
        if fingerprint.is_some() {
            update_fingerprint_on(&tx, comic_id, fingerprint)?;
        }
        tx.commit()?;
        self.list_chapters_for_comic(comic_id)
    }

    pub fn list_chapters_for_comic(&self, comic_id: &str) -> Result<Vec<Chapter>> {
        let mut statement = self.connection.prepare_cached(
            r#"
            SELECT id, comic_id, title, path, ordinal, page_count, read_progress_page, special_kind,
                   fingerprint, COALESCE(is_updated, 0)
            FROM chapters
            WHERE comic_id = ?1
            ORDER BY ordinal, title
            "#,
        )?;

        let rows = statement.query_map(params![comic_id], |row| {
            Ok(Chapter {
                id: row.get(0)?,
                comic_id: row.get(1)?,
                title: row.get(2)?,
                path: row.get::<_, String>(3)?.into(),
                ordinal: row.get::<_, Option<f64>>(4)?.map(|value| value as f32),
                page_count: row.get::<_, i64>(5)? as usize,
                read_progress_page: row.get::<_, i64>(6)? as u32,
                special_kind: ChapterKind::from_db_value(&row.get::<_, String>(7)?),
                fingerprint: row.get(8)?,
                is_updated: row.get::<_, i64>(9).unwrap_or(0) != 0,
            })
        })?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn local_fingerprint_for_comic(&self, comic_id: &str) -> Result<Option<String>> {
        let mut stmt = self
            .connection
            .prepare_cached("SELECT local_fingerprint FROM comics WHERE id = ?1")?;
        stmt.query_row(params![comic_id], |row| row.get::<_, Option<String>>(0))
            .optional()
            .map(|value| value.flatten())
            .map_err(Into::into)
    }

    pub fn update_local_fingerprint_for_comic(
        &self,
        comic_id: &str,
        fingerprint: Option<&str>,
    ) -> Result<()> {
        update_fingerprint_on(&self.connection, comic_id, fingerprint)
    }

    pub fn cheap_signature_for_comic(&self, comic_id: &str) -> Result<Option<String>> {
        let mut stmt = self
            .connection
            .prepare_cached("SELECT cheap_signature FROM comics WHERE id = ?1")?;
        stmt.query_row(params![comic_id], |row| row.get::<_, Option<String>>(0))
            .optional()
            .map(|value| value.flatten())
            .map_err(Into::into)
    }

    pub fn update_cheap_signature(&self, comic_id: &str, signature: Option<&str>) -> Result<()> {
        self.connection
            .prepare_cached("UPDATE comics SET cheap_signature = ?1 WHERE id = ?2")?
            .execute(params![signature, comic_id])?;
        Ok(())
    }

    pub fn clear_read_progress(&self, comic_id: &str) -> Result<Option<Comic>> {
        let tx = self.begin_immediate_transaction()?;
        tx.execute(
            "UPDATE chapters SET read_progress_page = 0 WHERE comic_id = ?1",
            params![comic_id],
        )?;
        tx.execute(
            r#"
            UPDATE comics
            SET read_progress_page = 0,
                last_read_chapter_id = NULL,
                last_read_chapter_title = NULL,
                last_read_chapter_ordinal = NULL,
                last_read_chapter_pages = 0,
                last_read_at = NULL,
                updated_at = CURRENT_TIMESTAMP
            WHERE id = ?1
            "#,
            params![comic_id],
        )?;
        tx.commit()?;
        self.get_comic(comic_id)
    }

    pub fn save_read_progress(
        &self,
        comic_id: &str,
        chapter_id: &str,
        page: u32,
    ) -> Result<Option<Comic>> {
        let tx = self.begin_immediate_transaction()?;
        let (stored_title, ordinal, chapter_pages): (Option<String>, Option<f64>, i64) = tx
            .prepare_cached("SELECT title, ordinal, page_count FROM chapters WHERE id = ?1 AND comic_id = ?2")?
            .query_row(params![chapter_id, comic_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)?))
            })
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("章节已变更或不属于这本漫画，请重新打开章节"))?;
        if i64::from(page) >= chapter_pages {
            anyhow::bail!("页码超出章节范围，请刷新章节后重试");
        }
        let title = stored_title.or_else(|| chapter_title_from_id(comic_id, Some(chapter_id)));
        let chapter_stored_page = if chapter_pages == 1 && page == 0 {
            1
        } else {
            page as i64
        };
        tx.prepare_cached(
            "UPDATE chapters SET read_progress_page = ?1, is_updated = 0, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
        )?
        .execute(params![chapter_stored_page, chapter_id])?;
        if let Some(ord) = ordinal {
            tx.prepare_cached(
                "UPDATE chapters SET is_updated = 0 WHERE comic_id = ?1 AND is_updated != 0 AND ordinal IS NOT NULL AND ordinal <= ?2",
            )?
            .execute(params![comic_id, ord])?;
        }
        let remaining_updated: i64 = tx
            .prepare_cached(
                "SELECT COUNT(*) FROM chapters WHERE comic_id = ?1 AND COALESCE(is_updated, 0) != 0",
            )?
            .query_row(params![comic_id], |row| row.get(0))
            .unwrap_or(0);
        let next_update_note: Option<String> = if remaining_updated > 0 {
            Some(format!("更新了{remaining_updated}话"))
        } else {
            None
        };
        let comic_updated = tx
            .prepare_cached(
                r#"
                UPDATE comics
                SET read_progress_page = ?1,
                    last_read_chapter_id = ?2,
                    last_read_chapter_title = ?3,
                    last_read_chapter_ordinal = ?4,
                    last_read_chapter_pages = ?5,
                    shelf_update_note = ?6,
                    last_read_at = CURRENT_TIMESTAMP,
                    updated_at = CURRENT_TIMESTAMP
                WHERE id = ?7
                "#,
            )?
            .execute(params![
                page as i64,
                chapter_id,
                title,
                ordinal,
                chapter_pages,
                next_update_note,
                comic_id
            ])?;

        if comic_updated > 0 {
            let (read_date, read_at): (String, String) = tx
                .prepare_cached(
                    "SELECT date('now','localtime'), strftime('%Y-%m-%d %H:%M:%S','now','localtime')",
                )?
                .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap_or_else(|_| {
                    (
                        "1970-01-01".to_string(),
                        "1970-01-01 00:00:00".to_string(),
                    )
                });
            let history_title = title.as_deref().unwrap_or("");
            let existing_today: Option<(i64, i64)> = tx
                .prepare_cached(
                    "SELECT id, max_page_index FROM reading_history WHERE comic_id = ?1 AND chapter_id = ?2 AND read_date = ?3",
                )?
                .query_row(params![comic_id, chapter_id, &read_date], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()?;

            // NOTE: Genuine `pages_read` and `reading_seconds` are recorded by
            // `record_reading_telemetry` using deduplicated dwell-verified pages.
            // `save_read_progress` only tracks `reading_history` and `chapters_touched`
            // so scrubber jumps do not artificially inflate `pages_read`.
            let (chapters_delta, inserted_new) =
                if let Some((hist_id, old_max_page)) = existing_today {
                    let page_i64 = page as i64;
                    let next_max = old_max_page.max(page_i64);
                    tx.prepare_cached(
                        r#"
                        UPDATE reading_history
                        SET chapter_title = ?1,
                            page_index = ?2,
                            max_page_index = ?3,
                            total_pages = ?4,
                            read_at = ?5
                        WHERE id = ?6
                        "#,
                    )?
                    .execute(params![
                        history_title,
                        page_i64,
                        next_max,
                        chapter_pages,
                        &read_at,
                        hist_id
                    ])?;
                    (0i64, false)
                } else {
                    let page_i64 = page as i64;
                    tx.prepare_cached(
                        r#"
                        INSERT INTO reading_history (
                            comic_id, chapter_id, chapter_title, page_index, max_page_index,
                            total_pages, read_date, read_at
                        )
                        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                        "#,
                    )?
                    .execute(params![
                        comic_id,
                        chapter_id,
                        history_title,
                        page_i64,
                        page_i64,
                        chapter_pages,
                        &read_date,
                        &read_at
                    ])?;
                    (1i64, true)
                };

            if chapters_delta > 0 {
                tx.prepare_cached(
                    r#"
                    INSERT INTO daily_reading_stats (date, chapters_touched, pages_read, reading_seconds)
                    VALUES (?1, ?2, 0, 0)
                    ON CONFLICT(date) DO UPDATE SET
                        chapters_touched = daily_reading_stats.chapters_touched + excluded.chapters_touched
                    "#,
                )?
                .execute(params![&read_date, chapters_delta])?;
            }

            if inserted_new {
                let hist_count: i64 = tx
                    .prepare_cached("SELECT COUNT(*) FROM reading_history")?
                    .query_row([], |row| row.get(0))
                    .unwrap_or(0);
                if hist_count > MAX_READING_HISTORY_ROWS {
                    tx.prepare_cached(
                        r#"
                        DELETE FROM reading_history
                        WHERE id NOT IN (
                            SELECT id FROM reading_history
                            ORDER BY read_at DESC, id DESC
                            LIMIT ?1
                        )
                        "#,
                    )?
                    .execute(params![MAX_READING_HISTORY_ROWS])?;
                }
            }
        }
        tx.commit()?;
        self.get_comic(comic_id)
    }

    /// Records verified reading telemetry (deduplicated pages actually dwelled on + active
    /// reading session seconds) into `daily_reading_stats` inside an `IMMEDIATE` transaction.
    pub fn record_reading_telemetry(
        &mut self,
        comic_id: &str,
        chapter_id: &str,
        newly_read_pages: usize,
        duration_seconds: u64,
    ) -> Result<()> {
        if newly_read_pages == 0 && duration_seconds == 0 {
            return Ok(());
        }
        let pages = i64::try_from(newly_read_pages).unwrap_or(i64::MAX);
        let seconds = i64::try_from(duration_seconds.min(86_400)).unwrap_or(86_400);
        let comic_id = comic_id.trim();
        let chapter_id = chapter_id.trim();

        self.with_immediate_transaction(|tx| {
            let (read_date, read_at): (String, String) = tx
                .prepare_cached(
                    "SELECT date('now','localtime'), strftime('%Y-%m-%d %H:%M:%S','now','localtime')",
                )?
                .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap_or_else(|_| {
                    (
                        "1970-01-01".to_string(),
                        "1970-01-01 00:00:00".to_string(),
                    )
                });

            let chapters_delta = if !comic_id.is_empty() && !chapter_id.is_empty() {
                let already_in_history: bool = tx
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM reading_history WHERE comic_id = ?1 AND chapter_id = ?2 AND read_date = ?3)",
                    )?
                    .query_row(params![comic_id, chapter_id, &read_date], |row| {
                        row.get::<_, i64>(0)
                    })
                    .unwrap_or(0)
                    != 0;
                if already_in_history {
                    0i64
                } else {
                    let comic_exists: bool = tx
                        .prepare_cached("SELECT EXISTS(SELECT 1 FROM comics WHERE id = ?1)")?
                        .query_row(params![comic_id], |row| row.get::<_, i64>(0))
                        .unwrap_or(0)
                        != 0;
                    if comic_exists {
                        let (ch_title, ch_pages, ch_progress): (String, i64, i64) = tx
                            .prepare_cached(
                                "SELECT title, page_count, read_progress_page FROM chapters WHERE id = ?1",
                            )?
                            .query_row(params![chapter_id], |row| {
                                Ok((
                                    row.get::<_, String>(0)?,
                                    row.get::<_, i64>(1).unwrap_or(0),
                                    row.get::<_, i64>(2).unwrap_or(0),
                                ))
                            })
                            .optional()?
                            .unwrap_or_else(|| {
                                (
                                    chapter_title_from_id(comic_id, Some(chapter_id))
                                        .unwrap_or_default(),
                                    0,
                                    0,
                                )
                            });
                        let inserted = tx
                            .prepare_cached(
                                r#"
                                INSERT OR IGNORE INTO reading_history (
                                    comic_id, chapter_id, chapter_title, page_index, max_page_index,
                                    total_pages, read_date, read_at
                                )
                                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                                "#,
                            )?
                            .execute(params![
                                comic_id,
                                chapter_id,
                                ch_title,
                                ch_progress,
                                ch_progress,
                                ch_pages,
                                &read_date,
                                &read_at,
                            ])?;
                        i64::from(inserted > 0)
                    } else {
                        0i64
                    }
                }
            } else {
                0i64
            };

            tx.prepare_cached(
                r#"
                INSERT INTO daily_reading_stats (date, chapters_touched, pages_read, reading_seconds)
                VALUES (?1, ?2, ?3, ?4)
                ON CONFLICT(date) DO UPDATE SET
                    chapters_touched = daily_reading_stats.chapters_touched + excluded.chapters_touched,
                    pages_read = daily_reading_stats.pages_read + excluded.pages_read,
                    reading_seconds = daily_reading_stats.reading_seconds + excluded.reading_seconds
                "#,
            )?
            .execute(params![&read_date, chapters_delta, pages, seconds])?;
            Ok(())
        })
    }

    pub fn mark_chapters_read_up_to(
        &self,
        comic_id: &str,
        chapter_id: &str,
    ) -> Result<Option<Comic>> {
        let tx = self.begin_immediate_transaction()?;
        let row_opt: Option<(String, Option<f64>, i64, String)> = tx
            .query_row(
                "SELECT title, ordinal, page_count, special_kind FROM chapters WHERE id = ?1 AND comic_id = ?2",
                params![chapter_id, comic_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get::<_, i64>(2).unwrap_or(0),
                        row.get(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((title, ordinal, page_count, special_kind)) = row_opt else {
            drop(tx);
            return self.get_comic(comic_id);
        };

        let completed_page = if page_count > 1 { page_count - 1 } else { 1 };
        tx.execute(
            "UPDATE chapters SET read_progress_page = ?1, is_updated = 0, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
            params![completed_page, chapter_id],
        )?;

        if let Some(ord) = ordinal {
            tx.execute(
                r#"
                UPDATE chapters
                SET read_progress_page = CASE WHEN page_count > 1 THEN page_count - 1 ELSE 1 END,
                    is_updated = 0,
                    updated_at = CURRENT_TIMESTAMP
                WHERE comic_id = ?1
                  AND special_kind = ?2
                  AND ordinal IS NOT NULL
                  AND ordinal < ?3
                "#,
                params![comic_id, special_kind, ord],
            )?;
            tx.execute(
                "UPDATE chapters SET is_updated = 0 WHERE comic_id = ?1 AND is_updated != 0 AND ordinal IS NOT NULL AND ordinal <= ?2",
                params![comic_id, ord],
            )?;
        }

        let remaining_updated: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM chapters WHERE comic_id = ?1 AND COALESCE(is_updated, 0) != 0",
                params![comic_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let next_update_note: Option<String> = if remaining_updated > 0 {
            Some(format!("更新了{remaining_updated}话"))
        } else {
            None
        };

        tx.execute(
            r#"
            UPDATE comics
            SET read_progress_page = ?1,
                last_read_chapter_id = ?2,
                last_read_chapter_title = ?3,
                last_read_chapter_ordinal = ?4,
                last_read_chapter_pages = ?5,
                shelf_update_note = ?6,
                last_read_at = CURRENT_TIMESTAMP,
                updated_at = CURRENT_TIMESTAMP
            WHERE id = ?7
            "#,
            params![
                completed_page,
                chapter_id,
                title,
                ordinal,
                page_count,
                next_update_note,
                comic_id,
            ],
        )?;
        tx.commit()?;
        self.get_comic(comic_id)
    }

    pub fn update_comic_metadata(
        &self,
        comic_id: &str,
        name: Option<&str>,
        author: Option<&str>,
        tags: Option<&[String]>,
    ) -> Result<Option<Comic>> {
        self.update_comic_metadata_with_status(comic_id, name, author, tags, None)
    }

    pub fn update_comic_metadata_with_status(
        &self,
        comic_id: &str,
        name: Option<&str>,
        author: Option<&str>,
        tags: Option<&[String]>,
        series_status: Option<Option<SeriesStatus>>,
    ) -> Result<Option<Comic>> {
        let tx = self.begin_immediate_transaction()?;
        if let Some(name) = name {
            tx.execute(
                r#"
                UPDATE comics
                SET name = ?1,
                    manual_overrides = COALESCE(manual_overrides, 0) | ?2,
                    updated_at = CURRENT_TIMESTAMP
                WHERE id = ?3
                "#,
                params![name, MANUAL_OVERRIDE_NAME, comic_id],
            )?;
        }
        if let Some(author) = author {
            let stored = if author.trim().is_empty() {
                None
            } else {
                Some(author.trim())
            };
            tx.execute(
                r#"
                UPDATE comics
                SET author = ?1,
                    manual_overrides = COALESCE(manual_overrides, 0) | ?2,
                    updated_at = CURRENT_TIMESTAMP
                WHERE id = ?3
                "#,
                params![stored, MANUAL_OVERRIDE_AUTHOR, comic_id],
            )?;
        }
        if let Some(status_opt) = series_status {
            let stored = status_opt.map(SeriesStatus::as_str);
            tx.execute(
                r#"
                UPDATE comics
                SET series_status = ?1,
                    manual_overrides = COALESCE(manual_overrides, 0) | ?2,
                    updated_at = CURRENT_TIMESTAMP
                WHERE id = ?3
                "#,
                params![stored, MANUAL_OVERRIDE_SERIES_STATUS, comic_id],
            )?;
        }
        if let Some(tags) = tags {
            sync_comic_tags_on(&tx, comic_id, tags)?;
            tx.execute(
                "UPDATE comics SET manual_overrides = manual_overrides | ?1 WHERE id = ?2",
                params![MANUAL_OVERRIDE_TAGS, comic_id],
            )?;
        }
        if name.is_some() || series_status.is_some() {
            let _ = sync_comic_to_mc3_manga_on(&tx, comic_id);
        }
        tx.commit()?;
        crate::mangacon::dedup_index::bump_dedup_index_epoch();
        self.get_comic(comic_id)
    }

    pub fn comic_manual_overrides(&self, comic_id: &str) -> Result<i64> {
        comic_manual_overrides_on(&self.connection, comic_id)
    }

    pub fn link_mc3_manga_to_comic(&self, mc3_uri: &str, comic_id: &str) -> Result<usize> {
        self.with_immediate_transaction(|tx| link_mc3_manga_to_comic_on(tx, mc3_uri, comic_id))
    }

    pub fn sync_mc3_manga_links(&self) -> Result<usize> {
        self.with_immediate_transaction(|tx| sync_mc3_manga_links_on(tx))
    }

    pub fn sync_comic_to_mc3_manga(&self, comic_id: &str) -> Result<usize> {
        self.with_immediate_transaction(|tx| sync_comic_to_mc3_manga_on(tx, comic_id))
    }

    pub fn sync_mc3_metadata_to_comic(
        &self,
        comic_id: &str,
        remote_name: Option<&str>,
        remote_author: Option<&str>,
        remote_series_status: Option<SeriesStatus>,
        remote_uri: Option<&str>,
    ) -> Result<bool> {
        self.with_immediate_transaction(|tx| {
            sync_mc3_metadata_to_comic_on(
                tx,
                comic_id,
                remote_name,
                remote_author,
                remote_series_status,
                remote_uri,
            )
        })
    }

    pub fn set_comic_favorite(&self, comic_id: &str, favorited: bool) -> Result<Option<Comic>> {
        self.connection.execute(
            "UPDATE comics SET favorited = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
            params![i64::from(favorited), comic_id],
        )?;
        self.get_comic(comic_id)
    }

    pub fn set_reader_prefs(
        &self,
        comic_id: &str,
        reading_direction: ReadingDirection,
        fit_mode: FitMode,
        read_mode: ReadMode,
    ) -> Result<Option<Comic>> {
        self.set_reader_prefs_full(
            comic_id,
            reading_direction,
            fit_mode,
            read_mode,
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_reader_prefs_full(
        &self,
        comic_id: &str,
        reading_direction: ReadingDirection,
        fit_mode: FitMode,
        read_mode: ReadMode,
        spread_offset: Option<bool>,
        image_filter: Option<Option<&str>>,
        scroll_width: Option<Option<u32>>,
    ) -> Result<Option<Comic>> {
        let spread_val: Option<i64> = spread_offset.map(i64::from);
        let (update_filter, filter_val): (i64, Option<&str>) = match image_filter {
            Some(inner) => (1, inner.map(str::trim).filter(|s| !s.is_empty())),
            None => (0, None),
        };
        let (update_width, width_val): (i64, Option<i64>) = match scroll_width {
            Some(inner) => (1, inner.filter(|&w| w > 0).map(|w| w as i64)),
            None => (0, None),
        };
        self.connection.execute(
            r#"
            UPDATE comics
            SET reading_direction = ?1,
                fit_mode = ?2,
                read_mode = ?3,
                spread_offset = COALESCE(?4, spread_offset),
                image_filter = CASE WHEN ?5 != 0 THEN ?6 ELSE image_filter END,
                scroll_width = CASE WHEN ?7 != 0 THEN ?8 ELSE scroll_width END,
                prefs_customized = 1,
                updated_at = CURRENT_TIMESTAMP
            WHERE id = ?9
            "#,
            params![
                reading_direction.as_str(),
                fit_mode.as_str(),
                read_mode.as_str(),
                spread_val,
                update_filter,
                filter_val,
                update_width,
                width_val,
                comic_id,
            ],
        )?;
        self.get_comic(comic_id)
    }

    pub fn migrate_packed_chapter_id(
        &self,
        comic_id: &str,
        old_chapter_id: &str,
        new_chapter_id: &str,
        new_path: &Path,
    ) -> Result<()> {
        if old_chapter_id == new_chapter_id {
            return Ok(());
        }
        let new_path_str = path_to_string_lossy(new_path);
        let tx = self.begin_immediate_transaction()?;
        // A conflicting destination or annotation must roll back the entire migration.
        tx.execute(
            "UPDATE chapters SET id = ?1, path = ?2, updated_at = CURRENT_TIMESTAMP WHERE id = ?3 AND comic_id = ?4",
            params![new_chapter_id, new_path_str, old_chapter_id, comic_id],
        )?;
        tx.execute(
            "UPDATE comics SET last_read_chapter_id = ?1 WHERE id = ?2 AND last_read_chapter_id = ?3",
            params![new_chapter_id, comic_id, old_chapter_id],
        )?;
        if self.has_table("bookmarks")? {
            tx.execute(
                "UPDATE bookmarks SET chapter_id = ?1 WHERE comic_id = ?2 AND chapter_id = ?3",
                params![new_chapter_id, comic_id, old_chapter_id],
            )?;
        }
        if self.has_table("reading_history")? {
            tx.execute(
                "UPDATE reading_history SET chapter_id = ?1 WHERE comic_id = ?2 AND chapter_id = ?3",
                params![new_chapter_id, comic_id, old_chapter_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_comic(&self, comic_id: &str) -> Result<()> {
        delete_comic_on(&self.connection, comic_id)?;
        crate::mangacon::dedup_index::bump_dedup_index_epoch();
        Ok(())
    }

    pub fn delete_missing_comics(&self) -> Result<usize> {
        let deleted = self.connection.execute(
            "DELETE FROM comics WHERE scan_status = 'missing' AND (local_path IS NULL OR TRIM(local_path) = '')",
            [],
        )?;
        if deleted > 0 {
            crate::mangacon::dedup_index::bump_dedup_index_epoch();
        }
        Ok(deleted)
    }

    pub fn has_table(&self, table: &str) -> Result<bool> {
        let count: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![table],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    fn tags_for_comic(&self, comic_id: &str) -> rusqlite::Result<Vec<String>> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT tag FROM comic_tags WHERE comic_id = ?1 ORDER BY tag")?;
        let rows = statement.query_map(params![comic_id], |row| row.get(0))?;
        rows.collect()
    }

    fn all_tags(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT comic_id, tag FROM comic_tags ORDER BY comic_id, tag")?;
        let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        let mut tags: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            let (comic_id, tag) = row?;
            tags.entry(comic_id).or_default().push(tag);
        }
        Ok(tags)
    }

    fn bookmark_count_for_comic(&self, comic_id: &str) -> rusqlite::Result<usize> {
        let mut stmt = self
            .connection
            .prepare_cached("SELECT COUNT(*) FROM bookmarks WHERE comic_id = ?1")?;
        let count: i64 = stmt.query_row(params![comic_id], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    fn all_bookmark_counts(&self) -> Result<HashMap<String, usize>> {
        if !self.has_table("bookmarks")? {
            return Ok(HashMap::new());
        }
        let mut stmt = self
            .connection
            .prepare_cached("SELECT comic_id, COUNT(*) FROM bookmarks GROUP BY comic_id")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as usize))
        })?;
        Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
    }

    fn collection_ids_for_comic(&self, comic_id: &str) -> rusqlite::Result<Vec<String>> {
        let mut stmt = self.connection.prepare_cached(
            r#"
            SELECT cc.collection_id
            FROM collection_comics cc
            LEFT JOIN collections c ON c.id = cc.collection_id
            WHERE cc.comic_id = ?1
            ORDER BY COALESCE(c.sort_order, 0) ASC, cc.collection_id ASC
            "#,
        )?;
        let rows = stmt.query_map(params![comic_id], |row| row.get(0))?;
        rows.collect()
    }

    fn all_comic_collections(&self) -> Result<HashMap<String, Vec<String>>> {
        if !self.has_table("collection_comics")? {
            return Ok(HashMap::new());
        }
        let mut stmt = self.connection.prepare_cached(
            r#"
            SELECT cc.comic_id, cc.collection_id
            FROM collection_comics cc
            LEFT JOIN collections c ON c.id = cc.collection_id
            ORDER BY cc.comic_id ASC, COALESCE(c.sort_order, 0) ASC, cc.collection_id ASC
            "#,
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            let (comic_id, collection_id) = row?;
            map.entry(comic_id).or_default().push(collection_id);
        }
        Ok(map)
    }

    pub fn list_bookmarks(&self, comic_id: &str) -> Result<Vec<PageBookmark>> {
        let mut stmt = self.connection.prepare_cached(
            r#"
            SELECT id, comic_id, chapter_id, chapter_title, page_index, note, created_at
            FROM bookmarks
            WHERE comic_id = ?1
            ORDER BY created_at DESC, id DESC
            "#,
        )?;
        let rows = stmt.query_map(params![comic_id], |row| {
            Ok(PageBookmark {
                id: row.get(0)?,
                comic_id: row.get(1)?,
                chapter_id: row.get(2)?,
                chapter_title: row.get(3)?,
                page_index: row.get::<_, i64>(4)?.max(0) as u32,
                note: empty_to_none(row.get(5)?),
                created_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn toggle_bookmark(
        &self,
        comic_id: &str,
        chapter_id: &str,
        chapter_title: &str,
        page_index: u32,
        note: Option<&str>,
    ) -> Result<Vec<PageBookmark>> {
        let tx = self.begin_immediate_transaction()?;
        let existing_id: Option<i64> = tx
            .query_row(
                "SELECT id FROM bookmarks WHERE comic_id = ?1 AND chapter_id = ?2 AND page_index = ?3",
                params![comic_id, chapter_id, page_index as i64],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = existing_id {
            tx.execute("DELETE FROM bookmarks WHERE id = ?1", params![id])?;
        } else {
            let clean_note = note.map(str::trim).filter(|s| !s.is_empty());
            tx.execute(
                r#"
                INSERT INTO bookmarks (comic_id, chapter_id, chapter_title, page_index, note)
                VALUES (?1, ?2, ?3, ?4, ?5)
                "#,
                params![
                    comic_id,
                    chapter_id,
                    chapter_title.trim(),
                    page_index as i64,
                    clean_note
                ],
            )?;
        }
        tx.commit()?;
        self.list_bookmarks(comic_id)
    }

    pub fn list_collections(&self) -> Result<Vec<ComicCollection>> {
        let mut stmt = self.connection.prepare_cached(
            r#"
            SELECT c.id, c.name, c.sort_order, c.created_at,
                   COUNT(cc.comic_id) AS comic_count
            FROM collections c
            LEFT JOIN collection_comics cc ON cc.collection_id = c.id
            GROUP BY c.id
            ORDER BY c.sort_order ASC, c.created_at ASC
            "#,
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(ComicCollection {
                id: row.get(0)?,
                name: row.get(1)?,
                sort_order: row.get(2)?,
                created_at: row.get(3)?,
                comic_count: row.get::<_, i64>(4)?.max(0) as usize,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn create_collection(&self, name: &str) -> Result<ComicCollection> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            anyhow::bail!("书单名称不能为空");
        }
        let col_id = self.with_immediate_transaction(|tx| {
            if let Some(existing_id) = tx
                .query_row(
                    "SELECT id FROM collections WHERE name = ?1 COLLATE NOCASE",
                    params![trimmed],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            {
                return Ok(existing_id);
            }
            let next_sort: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM collections",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(1);
            let stamp_nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let id = format!(
                "col-{:x}-{:x}",
                stamp_nanos,
                crate::bookshelf::fnv1a64(trimmed.as_bytes()) & 0xffff_ffff
            );
            tx.execute(
                "INSERT INTO collections (id, name, sort_order) VALUES (?1, ?2, ?3)",
                params![id, trimmed, next_sort],
            )?;
            Ok(id)
        })?;
        self.list_collections()?
            .into_iter()
            .find(|c| c.id == col_id)
            .ok_or_else(|| anyhow::anyhow!("创建书单失败"))
    }

    pub fn delete_collection(&self, collection_id: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM collections WHERE id = ?1",
            params![collection_id.trim()],
        )?;
        Ok(())
    }

    pub fn rename_collection(&self, collection_id: &str, name: &str) -> Result<ComicCollection> {
        let cid = collection_id.trim();
        let trimmed = name.trim();
        if cid.is_empty() {
            anyhow::bail!("书单 ID 不能为空");
        }
        if trimmed.is_empty() {
            anyhow::bail!("书单名称不能为空");
        }
        self.with_immediate_transaction(|tx| {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM collections WHERE id = ?1)",
                params![cid],
                |row| row.get::<_, i64>(0),
            )? != 0;
            if !exists {
                anyhow::bail!("未找到指定书单: {cid}");
            }
            let duplicate: Option<String> = tx
                .query_row(
                    "SELECT id FROM collections WHERE name = ?1 COLLATE NOCASE AND id != ?2",
                    params![trimmed, cid],
                    |row| row.get(0),
                )
                .optional()?;
            if duplicate.is_some() {
                anyhow::bail!("已存在同名书单「{trimmed}」");
            }
            tx.execute(
                "UPDATE collections SET name = ?1 WHERE id = ?2",
                params![trimmed, cid],
            )?;
            Ok(())
        })?;
        self.list_collections()?
            .into_iter()
            .find(|c| c.id == cid)
            .ok_or_else(|| anyhow::anyhow!("重命名书单后读取失败"))
    }

    pub fn reorder_collections(&self, collection_ids: &[String]) -> Result<Vec<ComicCollection>> {
        let existing = self.list_collections()?;
        let existing_set: HashSet<String> = existing.iter().map(|c| c.id.clone()).collect();
        let mut ordered: Vec<String> = Vec::with_capacity(existing.len());
        let mut seen = HashSet::new();
        for raw in collection_ids {
            let cid = raw.trim();
            if !cid.is_empty() && existing_set.contains(cid) && seen.insert(cid.to_string()) {
                ordered.push(cid.to_string());
            }
        }
        for col in &existing {
            if seen.insert(col.id.clone()) {
                ordered.push(col.id.clone());
            }
        }
        let tx = self.begin_immediate_transaction()?;
        {
            let mut stmt =
                tx.prepare_cached("UPDATE collections SET sort_order = ?1 WHERE id = ?2")?;
            for (idx, cid) in ordered.iter().enumerate() {
                stmt.execute(params![(idx + 1) as i64, cid])?;
            }
        }
        tx.commit()?;
        self.list_collections()
    }

    pub fn get_reading_insights(&self, limit: Option<usize>) -> Result<ReadingInsights> {
        let history_limit = limit.unwrap_or(50).clamp(1, MAX_READING_HISTORY_ROWS as usize) as i64;
        let has_chapters = self.has_table("chapters")?;

        // Push 500k+ chapter aggregation into SQLite so we never materialize every chapter row in Rust.
        let (total_chapters_in_table, read_chapters): (usize, usize) = if has_chapters {
            self.connection
                .prepare_cached(
                    r#"
                    SELECT
                        COUNT(*),
                        COALESCE(SUM(CASE WHEN read_progress_page > 0 THEN 1 ELSE 0 END), 0)
                    FROM chapters
                    "#,
                )?
                .query_row([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as usize,
                        row.get::<_, i64>(1)?.max(0) as usize,
                    ))
                })?
        } else {
            (0, 0)
        };

        let (
            total_comics,
            completed_comics,
            reading_comics,
            unread_comics,
            favorited_comics,
            total_chapters_sum,
        ): (usize, usize, usize, usize, usize, usize) = if has_chapters {
            self.connection
                .prepare_cached(
                    r#"
                    WITH ch_agg AS (
                        SELECT
                            comic_id,
                            COUNT(*) AS ch_rows,
                            SUM(CASE WHEN read_progress_page > 0 THEN 1 ELSE 0 END) AS ch_touched,
                            SUM(CASE
                                WHEN (page_count <= 1 AND read_progress_page > 0)
                                  OR (page_count > 1 AND read_progress_page + 1 >= page_count)
                                THEN 1 ELSE 0 END) AS ch_finished
                        FROM chapters
                        GROUP BY comic_id
                    ),
                    comic_state AS (
                        SELECT
                            c.favorited AS favorited,
                            MAX(COALESCE(a.ch_rows, 0), COALESCE(c.chapter_count, 0)) AS effective_chapters,
                            CASE
                                WHEN COALESCE(a.ch_rows, 0) > 0 THEN
                                    CASE WHEN COALESCE(a.ch_finished, 0) >= a.ch_rows THEN 1 ELSE 0 END
                                WHEN COALESCE(c.chapter_count, 0) = 1
                                 AND COALESCE(c.last_read_chapter_pages, 0) > 0
                                 AND COALESCE(c.read_progress_page, 0) + 1 >= c.last_read_chapter_pages
                                THEN 1
                                ELSE 0
                            END AS is_completed,
                            CASE
                                WHEN c.last_read_at IS NOT NULL
                                  OR c.last_read_chapter_id IS NOT NULL
                                  OR COALESCE(c.read_progress_page, 0) > 0
                                  OR COALESCE(a.ch_touched, 0) > 0
                                THEN 1
                                ELSE 0
                            END AS has_started
                        FROM comics c
                        LEFT JOIN ch_agg a ON a.comic_id = c.id
                    )
                    SELECT
                        COUNT(*),
                        COALESCE(SUM(is_completed), 0),
                        COALESCE(SUM(CASE WHEN is_completed = 0 AND has_started = 1 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN is_completed = 0 AND has_started = 0 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN favorited != 0 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(effective_chapters), 0)
                    FROM comic_state
                    "#,
                )?
                .query_row([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as usize,
                        row.get::<_, i64>(1)?.max(0) as usize,
                        row.get::<_, i64>(2)?.max(0) as usize,
                        row.get::<_, i64>(3)?.max(0) as usize,
                        row.get::<_, i64>(4)?.max(0) as usize,
                        row.get::<_, i64>(5)?.max(0) as usize,
                    ))
                })?
        } else {
            self.connection
                .prepare_cached(
                    r#"
                    WITH comic_state AS (
                        SELECT
                            favorited,
                            COALESCE(chapter_count, 0) AS effective_chapters,
                            CASE
                                WHEN COALESCE(chapter_count, 0) = 1
                                 AND COALESCE(last_read_chapter_pages, 0) > 0
                                 AND COALESCE(read_progress_page, 0) + 1 >= last_read_chapter_pages
                                THEN 1
                                ELSE 0
                            END AS is_completed,
                            CASE
                                WHEN last_read_at IS NOT NULL
                                  OR last_read_chapter_id IS NOT NULL
                                  OR COALESCE(read_progress_page, 0) > 0
                                THEN 1
                                ELSE 0
                            END AS has_started
                        FROM comics
                    )
                    SELECT
                        COUNT(*),
                        COALESCE(SUM(is_completed), 0),
                        COALESCE(SUM(CASE WHEN is_completed = 0 AND has_started = 1 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN is_completed = 0 AND has_started = 0 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN favorited != 0 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(effective_chapters), 0)
                    FROM comic_state
                    "#,
                )?
                .query_row([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as usize,
                        row.get::<_, i64>(1)?.max(0) as usize,
                        row.get::<_, i64>(2)?.max(0) as usize,
                        row.get::<_, i64>(3)?.max(0) as usize,
                        row.get::<_, i64>(4)?.max(0) as usize,
                        row.get::<_, i64>(5)?.max(0) as usize,
                    ))
                })?
        };

        let mut author_counts: HashMap<String, (usize, usize)> = HashMap::new();
        {
            let sql = if has_chapters {
                r#"
                WITH ch_agg AS (
                    SELECT
                        comic_id,
                        COUNT(*) AS ch_rows,
                        SUM(CASE WHEN read_progress_page > 0 THEN 1 ELSE 0 END) AS ch_touched,
                        SUM(CASE
                            WHEN (page_count <= 1 AND read_progress_page > 0)
                              OR (page_count > 1 AND read_progress_page + 1 >= page_count)
                            THEN 1 ELSE 0 END) AS ch_finished
                    FROM chapters
                    GROUP BY comic_id
                )
                SELECT
                    c.author,
                    CASE
                        WHEN (COALESCE(a.ch_rows, 0) > 0 AND COALESCE(a.ch_finished, 0) >= a.ch_rows)
                          OR (COALESCE(a.ch_rows, 0) = 0
                              AND COALESCE(c.chapter_count, 0) = 1
                              AND COALESCE(c.last_read_chapter_pages, 0) > 0
                              AND COALESCE(c.read_progress_page, 0) + 1 >= c.last_read_chapter_pages)
                          OR c.last_read_at IS NOT NULL
                          OR c.last_read_chapter_id IS NOT NULL
                          OR COALESCE(c.read_progress_page, 0) > 0
                          OR COALESCE(a.ch_touched, 0) > 0
                        THEN 1
                        ELSE 0
                    END AS is_read_or_reading
                FROM comics c
                LEFT JOIN ch_agg a ON a.comic_id = c.id
                WHERE c.author IS NOT NULL AND TRIM(c.author) != ''
                "#
            } else {
                r#"
                SELECT
                    author,
                    CASE
                        WHEN (COALESCE(chapter_count, 0) = 1
                              AND COALESCE(last_read_chapter_pages, 0) > 0
                              AND COALESCE(read_progress_page, 0) + 1 >= last_read_chapter_pages)
                          OR last_read_at IS NOT NULL
                          OR last_read_chapter_id IS NOT NULL
                          OR COALESCE(read_progress_page, 0) > 0
                        THEN 1
                        ELSE 0
                    END AS is_read_or_reading
                FROM comics
                WHERE author IS NOT NULL AND TRIM(author) != ''
                "#
            };
            let mut stmt = self.connection.prepare_cached(sql)?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
            })?;
            for row in rows {
                let (raw_author, is_read_or_reading) = row?;
                let mut seen_for_comic = HashSet::new();
                for token in raw_author.split(['/', ',', '，', ';', '；']) {
                    let clean = token.trim();
                    if clean.is_empty() {
                        continue;
                    }
                    let key_lower = clean.to_lowercase();
                    if seen_for_comic.insert(key_lower) {
                        let entry = author_counts.entry(clean.to_string()).or_insert((0, 0));
                        entry.0 += 1;
                        if is_read_or_reading {
                            entry.1 += 1;
                        }
                    }
                }
            }
        }

        let mut top_tags = Vec::new();
        if self.has_table("comic_tags")? {
            let mut stmt = self.connection.prepare_cached(
                r#"
                SELECT TRIM(tag) AS clean_tag, COUNT(*) AS cnt
                FROM comic_tags
                WHERE TRIM(tag) != ''
                GROUP BY clean_tag
                ORDER BY cnt DESC, clean_tag ASC
                LIMIT 16
                "#,
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(TagStatEntry {
                    tag: row.get(0)?,
                    comic_count: row.get::<_, i64>(1)?.max(0) as usize,
                })
            })?;
            top_tags = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        }

        let total_bookmarks: usize = if self.has_table("bookmarks")? {
            self.connection
                .prepare_cached("SELECT COUNT(*) FROM bookmarks")?
                .query_row([], |row| row.get::<_, i64>(0))
                .unwrap_or(0)
                .max(0) as usize
        } else {
            0
        };

        let mut recent_history = Vec::new();
        if self.has_table("reading_history")? {
            let mut stmt = self.connection.prepare_cached(
                r#"
                SELECT rh.id, rh.comic_id, c.name, c.cover_path,
                       rh.chapter_id, rh.chapter_title, rh.page_index, rh.total_pages, rh.read_at
                FROM reading_history rh
                JOIN comics c ON c.id = rh.comic_id
                ORDER BY rh.read_at DESC, rh.id DESC
                LIMIT ?1
                "#,
            )?;
            let rows = stmt.query_map(params![history_limit], |row| {
                let comic_id: String = row.get(1)?;
                let chapter_id: String = row.get(4)?;
                let raw_title: String = row.get(5)?;
                let chapter_title = if raw_title.trim().is_empty() {
                    chapter_title_from_id(&comic_id, Some(&chapter_id)).unwrap_or_default()
                } else {
                    raw_title
                };
                Ok(ReadingHistoryEntry {
                    id: row.get(0)?,
                    comic_id,
                    comic_name: row.get(2)?,
                    cover_path: empty_to_none(row.get(3)?),
                    chapter_id,
                    chapter_title,
                    page_index: row.get::<_, i64>(6)?.max(0) as u32,
                    total_pages: row.get::<_, i64>(7)?.max(0) as u32,
                    read_at: row.get(8)?,
                })
            })?;
            recent_history = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        }

        let mut top_authors: Vec<AuthorStatEntry> = author_counts
            .into_iter()
            .map(|(author, (comic_count, read_comic_count))| AuthorStatEntry {
                author,
                comic_count,
                read_comic_count,
            })
            .collect();
        top_authors.sort_by(|a, b| {
            b.read_comic_count
                .cmp(&a.read_comic_count)
                .then_with(|| b.comic_count.cmp(&a.comic_count))
                .then_with(|| a.author.cmp(&b.author))
        });
        top_authors.truncate(12);

        let mut total_reading_seconds = 0u64;
        let mut week_reading_seconds = 0u64;
        let mut month_reading_seconds = 0u64;
        let mut daily_map: HashMap<String, (usize, usize, u64)> = HashMap::new();
        if self.has_table("daily_reading_stats")? {
            let has_seconds = self.has_column("daily_reading_stats", "reading_seconds")?;
            if has_seconds {
                let (total_s, week_s, month_s): (i64, i64, i64) = self
                    .connection
                    .prepare_cached(
                        r#"
                        SELECT
                            COALESCE(SUM(reading_seconds), 0),
                            COALESCE(SUM(CASE WHEN date >= date('now', 'localtime', '-6 days') THEN reading_seconds ELSE 0 END), 0),
                            COALESCE(SUM(CASE WHEN date >= date('now', 'localtime', '-29 days') THEN reading_seconds ELSE 0 END), 0)
                        FROM daily_reading_stats
                        "#,
                    )?
                    .query_row([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                    .unwrap_or((0, 0, 0));
                total_reading_seconds = total_s.max(0) as u64;
                week_reading_seconds = week_s.max(0) as u64;
                month_reading_seconds = month_s.max(0) as u64;

                let mut stmt = self.connection.prepare_cached(
                    r#"
                    SELECT date, chapters_touched, pages_read, COALESCE(reading_seconds, 0)
                    FROM daily_reading_stats
                    WHERE date >= date('now', 'localtime', '-13 days')
                    "#,
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?.max(0) as usize,
                        row.get::<_, i64>(2)?.max(0) as usize,
                        row.get::<_, i64>(3)?.max(0) as u64,
                    ))
                })?;
                for row in rows {
                    let (date, chapters_touched, pages_read, reading_seconds) = row?;
                    daily_map.insert(date, (chapters_touched, pages_read, reading_seconds));
                }
            } else {
                let mut stmt = self.connection.prepare_cached(
                    r#"
                    SELECT date, chapters_touched, pages_read
                    FROM daily_reading_stats
                    WHERE date >= date('now', 'localtime', '-13 days')
                    "#,
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?.max(0) as usize,
                        row.get::<_, i64>(2)?.max(0) as usize,
                    ))
                })?;
                for row in rows {
                    let (date, chapters_touched, pages_read) = row?;
                    daily_map.insert(date, (chapters_touched, pages_read, 0));
                }
            }
        }

        let mut daily_activity = Vec::with_capacity(14);
        let mut date_stmt = self
            .connection
            .prepare_cached("SELECT date('now', 'localtime', ?1)")?;
        for offset in -13i64..=0i64 {
            let modifier = format!("{offset} days");
            let day: String = date_stmt
                .query_row(params![modifier], |row| row.get(0))
                .unwrap_or_default();
            let (chapters_touched, pages_read, reading_seconds) =
                daily_map.get(&day).copied().unwrap_or((0, 0, 0));
            daily_activity.push(DailyReadBucket {
                date: day,
                chapters_touched,
                pages_read,
                reading_seconds,
            });
        }

        Ok(ReadingInsights {
            total_comics,
            completed_comics,
            reading_comics,
            unread_comics,
            favorited_comics,
            total_chapters: total_chapters_sum.max(total_chapters_in_table),
            read_chapters,
            total_bookmarks,
            total_reading_seconds,
            week_reading_seconds,
            month_reading_seconds,
            recent_history,
            top_authors,
            top_tags,
            daily_activity,
        })
    }

    /// Returns a zero-valued `ReadingInsights` payload with 14 continuous local date buckets
    /// without opening or creating any SQLite file on disk.
    pub fn empty_reading_insights() -> ReadingInsights {
        let mut daily_activity = Vec::with_capacity(14);
        if let Ok(conn) = Connection::open_in_memory() {
            if let Ok(mut stmt) = conn.prepare("SELECT date('now', 'localtime', ?1)") {
                for offset in -13i64..=0i64 {
                    let modifier = format!("{offset} days");
                    let day: String = stmt
                        .query_row(params![modifier], |row| row.get(0))
                        .unwrap_or_default();
                    daily_activity.push(DailyReadBucket {
                        date: day,
                        chapters_touched: 0,
                        pages_read: 0,
                        reading_seconds: 0,
                    });
                }
            }
        }
        ReadingInsights {
            daily_activity,
            ..ReadingInsights::default()
        }
    }

    pub fn export_library_backup(&self, output_path: &Path) -> Result<LibraryBackupExportReport> {
        let snapshot = self.connection.unchecked_transaction()?;
        let comics = self.list_comics()?;
        let collections = self.list_collections()?;

        // Bulk-load only chapters with read progress in a single query instead of N+1 queries per comic.
        let mut read_chapters_by_comic: HashMap<String, Vec<BackupChapterProgress>> =
            HashMap::new();
        if self.has_table("chapters")? {
            let mut stmt = self.connection.prepare_cached(
                r#"
                SELECT comic_id, id, title, read_progress_page
                FROM chapters
                WHERE read_progress_page > 0
                ORDER BY comic_id, ordinal, title
                "#,
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    BackupChapterProgress {
                        id: row.get(1)?,
                        title: row.get(2)?,
                        read_progress_page: row.get::<_, i64>(3)?.max(0) as u32,
                    },
                ))
            })?;
            for row in rows {
                let (comic_id, chapter) = row?;
                read_chapters_by_comic
                    .entry(comic_id)
                    .or_default()
                    .push(chapter);
            }
        }

        let mut comic_key_by_id: HashMap<String, BackupComicKey> =
            HashMap::with_capacity(comics.len());
        let mut backup_comics = Vec::with_capacity(comics.len());

        for comic in &comics {
            comic_key_by_id.insert(
                comic.id.clone(),
                BackupComicKey {
                    comic_id: comic.id.clone(),
                    source_uri: comic.source_uri.clone(),
                    location: comic.location.clone(),
                    name: comic.name.clone(),
                },
            );
            let chapters = read_chapters_by_comic.remove(&comic.id).unwrap_or_default();

            backup_comics.push(BackupComicEntry {
                id: comic.id.clone(),
                name: comic.name.clone(),
                location: comic.location.clone(),
                source_uri: comic.source_uri.clone(),
                author: comic.author.clone(),
                tags: comic.tags.clone(),
                favorited: comic.favorited,
                series_status: comic.series_status,
                read_progress_page: comic.read_progress_page,
                last_read_chapter_id: comic.last_read_chapter_id.clone(),
                last_read_chapter_title: comic.last_read_chapter_title.clone(),
                last_read_chapter_ordinal: comic.last_read_chapter_ordinal,
                last_read_chapter_pages: comic.last_read_chapter_pages,
                last_read_at: comic.last_read_at.clone(),
                reading_direction: comic.reading_direction,
                fit_mode: comic.fit_mode,
                read_mode: comic.read_mode,
                spread_offset: comic.spread_offset,
                image_filter: comic.image_filter.clone(),
                scroll_width: comic.scroll_width,
                prefs_customized: comic.prefs_customized,
                chapters,
            });
        }

        let mut members_by_col: HashMap<String, Vec<BackupComicKey>> = HashMap::new();
        if self.has_table("collection_comics")? {
            let mut stmt = self.connection.prepare_cached(
                "SELECT collection_id, comic_id FROM collection_comics ORDER BY collection_id, added_at ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (col_id, comic_id) = row?;
                if let Some(key) = comic_key_by_id.get(&comic_id) {
                    members_by_col.entry(col_id).or_default().push(key.clone());
                }
            }
        }
        let backup_collections: Vec<BackupCollectionEntry> = collections
            .iter()
            .map(|c| BackupCollectionEntry {
                id: c.id.clone(),
                name: c.name.clone(),
                sort_order: c.sort_order,
                created_at: c.created_at.clone(),
                comics: members_by_col.remove(&c.id).unwrap_or_default(),
            })
            .collect();

        let mut backup_bookmarks = Vec::new();
        if self.has_table("bookmarks")? {
            let mut stmt = self.connection.prepare_cached(
                r#"
                SELECT comic_id, chapter_id, chapter_title, page_index, note, created_at
                FROM bookmarks
                ORDER BY created_at ASC, id ASC
                "#,
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?.max(0) as u32,
                    empty_to_none(row.get(4)?),
                    row.get::<_, String>(5)?,
                ))
            })?;
            for row in rows {
                let (comic_id, chapter_id, chapter_title, page_index, note, created_at) = row?;
                if let Some(key) = comic_key_by_id.get(&comic_id) {
                    backup_bookmarks.push(BackupBookmarkEntry {
                        comic: key.clone(),
                        chapter_id,
                        chapter_title,
                        page_index,
                        note,
                        created_at,
                    });
                }
            }
        }

        let mut backup_history = Vec::new();
        if self.has_table("reading_history")? {
            let mut stmt = self.connection.prepare_cached(
                r#"
                SELECT comic_id, chapter_id, chapter_title, page_index, max_page_index,
                       total_pages, read_date, read_at
                FROM reading_history
                ORDER BY read_at DESC, id DESC
                LIMIT ?1
                "#,
            )?;
            let rows = stmt.query_map(params![MAX_READING_HISTORY_ROWS], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?.max(0) as u32,
                    row.get::<_, i64>(4)?.max(0) as u32,
                    row.get::<_, i64>(5)?.max(0) as u32,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })?;
            for row in rows {
                let (
                    comic_id,
                    chapter_id,
                    chapter_title,
                    page_index,
                    max_page_index,
                    total_pages,
                    read_date,
                    read_at,
                ) = row?;
                if let Some(key) = comic_key_by_id.get(&comic_id) {
                    backup_history.push(BackupReadingHistoryEntry {
                        comic: key.clone(),
                        chapter_id,
                        chapter_title,
                        page_index,
                        max_page_index,
                        total_pages,
                        read_date,
                        read_at,
                    });
                }
            }
        }

        let mut backup_daily_stats = Vec::new();
        if self.has_table("daily_reading_stats")? {
            let has_seconds = self.has_column("daily_reading_stats", "reading_seconds")?;
            if has_seconds {
                let mut stmt = self.connection.prepare_cached(
                    "SELECT date, chapters_touched, pages_read, COALESCE(reading_seconds, 0) FROM daily_reading_stats ORDER BY date ASC",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok(DailyReadBucket {
                        date: row.get(0)?,
                        chapters_touched: row.get::<_, i64>(1)?.max(0) as usize,
                        pages_read: row.get::<_, i64>(2)?.max(0) as usize,
                        reading_seconds: row.get::<_, i64>(3)?.max(0) as u64,
                    })
                })?;
                backup_daily_stats = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            } else {
                let mut stmt = self.connection.prepare_cached(
                    "SELECT date, chapters_touched, pages_read FROM daily_reading_stats ORDER BY date ASC",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok(DailyReadBucket {
                        date: row.get(0)?,
                        chapters_touched: row.get::<_, i64>(1)?.max(0) as usize,
                        pages_read: row.get::<_, i64>(2)?.max(0) as usize,
                        reading_seconds: 0,
                    })
                })?;
                backup_daily_stats = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            }
        }

        snapshot.commit()?;
        let payload = LibraryBackupPayload {
            version: SUPPORTED_BACKUP_VERSION,
            exported_at: self.now_stamp(),
            comics: backup_comics,
            collections: backup_collections,
            bookmarks: backup_bookmarks,
            reading_history: backup_history,
            daily_reading_stats: backup_daily_stats,
        };

        if let Some(parent) = output_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let seq = BACKUP_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_name = format!(
            ".tmp-backup-{pid}-{seq}.json"
        );
        let tmp_path = output_path.with_file_name(tmp_name);
        let file = std::fs::File::create_new(&tmp_path)?;
        let write = (|| -> Result<()> {
            use std::io::Write;
            let mut out = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut out, &payload)?;
            out.flush()?;
            backup::check_size(out.get_ref().metadata()?.len())?;
            out.get_ref().sync_all()?;
            Ok(())
        })();
        if let Err(err) = write {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(err) = std::fs::rename(&tmp_path, output_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }

        Ok(LibraryBackupExportReport {
            file_path: path_to_string_lossy(output_path),
            comic_count: payload.comics.len(),
            collection_count: payload.collections.len(),
            bookmark_count: payload.bookmarks.len(),
        })
    }

    pub fn import_library_backup(&self, input_path: &Path) -> Result<LibraryBackupImportReport> {
        self.restore_backup(self.prepare_restore(input_path)?)
    }

    pub(crate) fn restore_backup(
        &self,
        plan: backup::RestorePlan,
    ) -> Result<LibraryBackupImportReport> {
        let tx = self.begin_immediate_transaction()?;
        let payload = plan.payload;
        let existing_comics = self.list_comics()?;
        if backup::match_books(&payload, &existing_comics)? != plan.targets {
            anyhow::bail!("确认期间书架发生变化，请重新预览备份");
        }
        let by_id: HashMap<_, _> = existing_comics.iter().map(|c| (&c.id, c)).collect();
        let resolve_comic = |id: &str| plan.targets.get(id).and_then(|key| by_id.get(key).copied());
        let mut skipped_chapter_records = 0;

        // Bulk-load chapter `(id, title)` grouped by `comic_id` in one query (eliminates N+1).
        let mut chapters_by_comic: HashMap<String, Vec<(String, String)>> = HashMap::new();
        if self.has_table("chapters")? {
            let mut stmt = self.connection.prepare_cached(
                "SELECT comic_id, id, title FROM chapters ORDER BY comic_id, ordinal, title",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (comic_id, id, title) = row?;
                chapters_by_comic
                    .entry(comic_id)
                    .or_default()
                    .push((id, title));
            }
        }

        let remap_chapter_id =
            |target: &str, source: &str, id: &str, title: &str| -> Option<String> {
                let chapters = chapters_by_comic.get(target)?;
                let mapped = if target == source {
                    std::borrow::Cow::Borrowed(id)
                } else {
                    let suffix = id.strip_prefix(source).and_then(|s| s.strip_prefix("::"));
                    match suffix {
                        Some(s) => std::borrow::Cow::Owned(format!("{target}::{s}")),
                        None => std::borrow::Cow::Borrowed(id),
                    }
                };
                if let Some((found, _)) = chapters.iter().find(|(key, _)| key == &mapped) {
                    return Some(found.clone());
                }
                let mut candidates = chapters.iter().filter(|(_, t)| {
                    !title.trim().is_empty() && t.trim().eq_ignore_ascii_case(title.trim())
                });
                let (first, _) = candidates.next()?;
                candidates.next().is_none().then(|| first.clone())
            };

        let mut restored_comics = 0usize;
        let mut restored_collections = 0usize;
        let mut restored_bookmarks = 0usize;

        for entry in &payload.comics {
            let Some(target) = resolve_comic(&entry.id) else {
                continue;
            };
            let mapped_last_ch_id = entry.last_read_chapter_id.as_deref().and_then(|id| {
                remap_chapter_id(
                    &target.id,
                    &entry.id,
                    id,
                    entry.last_read_chapter_title.as_deref().unwrap_or(""),
                )
            });
            if entry.last_read_chapter_id.is_some() && mapped_last_ch_id.is_none() {
                skipped_chapter_records += 1;
            }

            let next_author = entry
                .author
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| target.author.clone());
            let next_status = entry.series_status.or(target.series_status);
            let next_filter = entry
                .image_filter
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let next_scroll_width = entry.scroll_width.filter(|&w| w > 0).map(|w| w as i64);

            tx.prepare_cached(
                r#"
                UPDATE comics
                SET author = ?1,
                    favorited = ?2,
                    series_status = ?3,
                    read_progress_page = CASE WHEN ?4 IS NOT NULL THEN ?5 ELSE read_progress_page END,
                    last_read_chapter_id = COALESCE(?4, last_read_chapter_id),
                    last_read_chapter_title = CASE WHEN ?4 IS NOT NULL THEN ?6 ELSE last_read_chapter_title END,
                    last_read_chapter_ordinal = CASE WHEN ?4 IS NOT NULL THEN ?7 ELSE last_read_chapter_ordinal END,
                    last_read_chapter_pages = CASE WHEN ?4 IS NOT NULL THEN ?8 ELSE last_read_chapter_pages END,
                    last_read_at = CASE WHEN ?4 IS NOT NULL THEN ?9 ELSE last_read_at END,
                    reading_direction = ?10,
                    fit_mode = ?11,
                    read_mode = ?12,
                    spread_offset = ?13,
                    image_filter = ?14,
                    scroll_width = ?15,
                    prefs_customized = CASE WHEN ?16 != 0 THEN 1 ELSE prefs_customized END,
                    updated_at = CURRENT_TIMESTAMP
                WHERE id = ?17
                "#,
            )?
            .execute(params![
                next_author,
                i64::from(entry.favorited),
                next_status.map(SeriesStatus::as_str),
                mapped_last_ch_id,
                entry.read_progress_page as i64,
                entry.last_read_chapter_title,
                entry.last_read_chapter_ordinal.map(|v| v as f64),
                entry.last_read_chapter_pages as i64,
                entry.last_read_at,
                entry.reading_direction.as_str(),
                entry.fit_mode.as_str(),
                entry.read_mode.as_str(),
                i64::from(entry.spread_offset),
                next_filter,
                next_scroll_width,
                i64::from(entry.prefs_customized),
                target.id,
            ])?;

            if !entry.tags.is_empty() {
                let mut merged_tags = target.tags.clone();
                for tag in &entry.tags {
                    let t = tag.trim();
                    if !t.is_empty()
                        && !merged_tags
                            .iter()
                            .any(|existing| existing.eq_ignore_ascii_case(t))
                    {
                        merged_tags.push(t.to_string());
                    }
                }
                sync_comic_tags_on(&tx, &target.id, &merged_tags)?;
            }

            if !entry.chapters.is_empty() {
                let mut ch_upd = tx.prepare_cached(
                    "UPDATE chapters SET read_progress_page = ?1 WHERE id = ?2 AND comic_id = ?3 AND read_progress_page < ?1",
                )?;
                for ch in &entry.chapters {
                    if ch.read_progress_page == 0 {
                        continue;
                    }
                    let Some(mapped_ch_id) =
                        remap_chapter_id(&target.id, &entry.id, &ch.id, &ch.title)
                    else {
                        skipped_chapter_records += 1;
                        continue;
                    };
                    ch_upd.execute(params![
                        ch.read_progress_page as i64,
                        mapped_ch_id,
                        target.id
                    ])?;
                }
            }

            restored_comics += 1;
        }

        // Restore collections & their comic memberships
        for col in &payload.collections {
            let trimmed_name = col.name.trim();
            if trimmed_name.is_empty() {
                continue;
            }
            let existing_col_id: Option<String> = tx
                .query_row(
                    "SELECT id FROM collections WHERE id = ?1 OR name = ?2 COLLATE NOCASE LIMIT 1",
                    params![col.id.trim(), trimmed_name],
                    |row| row.get(0),
                )
                .optional()?;

            let col_id = if let Some(found_id) = existing_col_id {
                tx.execute(
                    "UPDATE collections SET sort_order = ?1 WHERE id = ?2",
                    params![col.sort_order, found_id],
                )?;
                found_id
            } else {
                let new_id = if col.id.trim().is_empty() {
                    let seq = BACKUP_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
                    format!("col-restored-{seq}")
                } else {
                    col.id.trim().to_string()
                };
                tx.execute(
                    "INSERT INTO collections (id, name, sort_order, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![
                        new_id,
                        trimmed_name,
                        col.sort_order,
                        if col.created_at.trim().is_empty() {
                            "1970-01-01 00:00:00"
                        } else {
                            col.created_at.as_str()
                        }
                    ],
                )?;
                new_id
            };

            let mut ins_member = tx.prepare_cached(
                "INSERT OR IGNORE INTO collection_comics (collection_id, comic_id) VALUES (?1, ?2)",
            )?;
            for member in &col.comics {
                if let Some(target) = resolve_comic(&member.comic_id) {
                    ins_member.execute(params![&col_id, &target.id])?;
                }
            }
            restored_collections += 1;
        }

        // Restore page bookmarks
        {
            let mut ins_bm = tx.prepare_cached(
                r#"
                INSERT OR IGNORE INTO bookmarks (
                    comic_id, chapter_id, chapter_title, page_index, note, created_at
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                "#,
            )?;
            for bm in &payload.bookmarks {
                let Some(target) = resolve_comic(&bm.comic.comic_id) else {
                    continue;
                };
                let Some(mapped_ch_id) = remap_chapter_id(
                    &target.id,
                    &bm.comic.comic_id,
                    &bm.chapter_id,
                    &bm.chapter_title,
                ) else {
                    skipped_chapter_records += 1;
                    continue;
                };
                let changed = ins_bm.execute(params![
                    target.id,
                    mapped_ch_id,
                    bm.chapter_title.trim(),
                    bm.page_index as i64,
                    bm.note.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                    if bm.created_at.trim().is_empty() {
                        "1970-01-01 00:00:00"
                    } else {
                        bm.created_at.as_str()
                    },
                ])?;
                if changed > 0 {
                    restored_bookmarks += 1;
                }
            }
        }

        // Restore reading history & daily reading stats
        if !payload.reading_history.is_empty() {
            let mut ins_hist = tx.prepare_cached(
                r#"
                INSERT INTO reading_history (
                    comic_id, chapter_id, chapter_title, page_index, max_page_index,
                    total_pages, read_date, read_at
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                ON CONFLICT(comic_id, chapter_id, read_date) DO UPDATE SET
                    page_index = CASE
                        WHEN excluded.read_at > reading_history.read_at THEN excluded.page_index
                        ELSE reading_history.page_index
                    END,
                    max_page_index = MAX(reading_history.max_page_index, excluded.max_page_index),
                    total_pages = MAX(reading_history.total_pages, excluded.total_pages),
                    read_at = MAX(reading_history.read_at, excluded.read_at)
                "#,
            )?;
            for hist in &payload.reading_history {
                let Some(target) = resolve_comic(&hist.comic.comic_id) else {
                    continue;
                };
                let Some(mapped_ch_id) = remap_chapter_id(
                    &target.id,
                    &hist.comic.comic_id,
                    &hist.chapter_id,
                    &hist.chapter_title,
                ) else {
                    skipped_chapter_records += 1;
                    continue;
                };
                ins_hist.execute(params![
                    target.id,
                    mapped_ch_id,
                    hist.chapter_title,
                    hist.page_index as i64,
                    hist.max_page_index.max(hist.page_index) as i64,
                    hist.total_pages as i64,
                    hist.read_date,
                    hist.read_at,
                ])?;
            }
        }

        if !payload.daily_reading_stats.is_empty() {
            let mut ins_daily = tx.prepare_cached(
                r#"
                INSERT INTO daily_reading_stats (date, chapters_touched, pages_read, reading_seconds)
                VALUES (?1, ?2, ?3, ?4)
                ON CONFLICT(date) DO UPDATE SET
                    chapters_touched = MAX(daily_reading_stats.chapters_touched, excluded.chapters_touched),
                    pages_read = MAX(daily_reading_stats.pages_read, excluded.pages_read),
                    reading_seconds = MAX(daily_reading_stats.reading_seconds, excluded.reading_seconds)
                "#,
            )?;
            for bucket in &payload.daily_reading_stats {
                if bucket.date.trim().is_empty() {
                    continue;
                }
                ins_daily.execute(params![
                    bucket.date.trim(),
                    bucket.chapters_touched as i64,
                    bucket.pages_read as i64,
                    i64::try_from(bucket.reading_seconds).unwrap_or(i64::MAX),
                ])?;
            }
        }

        tx.commit()?;
        Ok(LibraryBackupImportReport {
            restored_comics,
            restored_collections,
            restored_bookmarks,
            skipped_chapter_records,
        })
    }

    pub fn update_collection_comics(
        &self,
        collection_id: &str,
        comic_ids: &[String],
        add: bool,
    ) -> Result<Vec<Comic>> {
        let tx = self.begin_immediate_transaction()?;
        if add {
            let mut stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO collection_comics (collection_id, comic_id) VALUES (?1, ?2)",
            )?;
            for comic_id in comic_ids {
                let cid = comic_id.trim();
                if !cid.is_empty() {
                    let _ = stmt.execute(params![collection_id.trim(), cid]);
                }
            }
        } else {
            let mut stmt = tx.prepare_cached(
                "DELETE FROM collection_comics WHERE collection_id = ?1 AND comic_id = ?2",
            )?;
            for comic_id in comic_ids {
                let cid = comic_id.trim();
                if !cid.is_empty() {
                    let _ = stmt.execute(params![collection_id.trim(), cid]);
                }
            }
        }
        tx.commit()?;
        self.list_comics()
    }

    pub fn batch_update_comics(
        &self,
        comic_ids: &[String],
        favorited: Option<bool>,
        add_tags: &[String],
        series_status: Option<Option<SeriesStatus>>,
    ) -> Result<Vec<Comic>> {
        let cleaned_tags: Vec<String> = add_tags
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let tx = self.begin_immediate_transaction()?;
        for raw_id in comic_ids {
            let comic_id = raw_id.trim();
            if comic_id.is_empty() {
                continue;
            }
            if let Some(fav) = favorited {
                tx.execute(
                    "UPDATE comics SET favorited = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
                    params![i64::from(fav), comic_id],
                )?;
            }
            if let Some(status_opt) = series_status {
                let stored = status_opt.map(SeriesStatus::as_str);
                tx.execute(
                    r#"
                    UPDATE comics
                    SET series_status = ?1,
                        manual_overrides = COALESCE(manual_overrides, 0) | ?2,
                        updated_at = CURRENT_TIMESTAMP
                    WHERE id = ?3
                    "#,
                    params![stored, MANUAL_OVERRIDE_SERIES_STATUS, comic_id],
                )?;
                let _ = sync_comic_to_mc3_manga_on(&tx, comic_id);
            }
            if !cleaned_tags.is_empty() {
                let mut ins = tx.prepare_cached(
                    "INSERT OR IGNORE INTO comic_tags (comic_id, tag) VALUES (?1, ?2)",
                )?;
                for tag in &cleaned_tags {
                    let _ = ins.execute(params![comic_id, tag]);
                }
            }
        }
        tx.commit()?;
        self.list_comics()
    }

    fn ensure_comics_column(&self, column: &str, definition: &str) -> Result<()> {
        self.ensure_column("comics", column, definition)
    }

    fn ensure_chapters_column(&self, column: &str, definition: &str) -> Result<()> {
        self.ensure_column("chapters", column, definition)
    }

    fn has_column(&self, table: &str, column: &str) -> Result<bool> {
        has_column_on(&self.connection, table, column)
    }

    fn ensure_column(&self, table: &str, column: &str, definition: &str) -> Result<()> {
        if !self.has_column(table, column)? {
            self.connection.execute(
                &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
                [],
            )?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn count_rows(&self, table: &str) -> Result<i64> {
        let sql = match table {
            "comics" => "SELECT COUNT(*) FROM comics",
            "comic_tags" => "SELECT COUNT(*) FROM comic_tags",
            "chapters" => "SELECT COUNT(*) FROM chapters",
            _ => anyhow::bail!("unsupported table for test count: {table}"),
        };
        Ok(self.connection.query_row(sql, [], |row| row.get(0))?)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupComicKey {
    comic_id: String,
    #[serde(default)]
    source_uri: Option<String>,
    #[serde(default)]
    location: String,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupChapterProgress {
    id: String,
    title: String,
    read_progress_page: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupComicEntry {
    id: String,
    name: String,
    location: String,
    #[serde(default)]
    source_uri: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    favorited: bool,
    #[serde(default)]
    series_status: Option<SeriesStatus>,
    #[serde(default)]
    read_progress_page: u32,
    #[serde(default)]
    last_read_chapter_id: Option<String>,
    #[serde(default)]
    last_read_chapter_title: Option<String>,
    #[serde(default)]
    last_read_chapter_ordinal: Option<f32>,
    #[serde(default)]
    last_read_chapter_pages: u32,
    #[serde(default)]
    last_read_at: Option<String>,
    #[serde(default)]
    reading_direction: ReadingDirection,
    #[serde(default)]
    fit_mode: FitMode,
    #[serde(default)]
    read_mode: ReadMode,
    #[serde(default)]
    spread_offset: bool,
    #[serde(default)]
    image_filter: Option<String>,
    #[serde(default)]
    scroll_width: Option<u32>,
    #[serde(default)]
    prefs_customized: bool,
    #[serde(default)]
    chapters: Vec<BackupChapterProgress>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupCollectionEntry {
    id: String,
    name: String,
    #[serde(default)]
    sort_order: i64,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    comics: Vec<BackupComicKey>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupBookmarkEntry {
    comic: BackupComicKey,
    chapter_id: String,
    #[serde(default)]
    chapter_title: String,
    page_index: u32,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupReadingHistoryEntry {
    comic: BackupComicKey,
    chapter_id: String,
    #[serde(default)]
    chapter_title: String,
    #[serde(default)]
    page_index: u32,
    #[serde(default)]
    max_page_index: u32,
    #[serde(default)]
    total_pages: u32,
    read_date: String,
    read_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryBackupPayload {
    version: u32,
    exported_at: String,
    #[serde(default)]
    comics: Vec<BackupComicEntry>,
    #[serde(default)]
    collections: Vec<BackupCollectionEntry>,
    #[serde(default)]
    bookmarks: Vec<BackupBookmarkEntry>,
    #[serde(default)]
    reading_history: Vec<BackupReadingHistoryEntry>,
    #[serde(default)]
    daily_reading_stats: Vec<DailyReadBucket>,
}

fn normalize_backup_match_key(raw: &str) -> String {
    raw.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn empty_to_none(value: Option<String>) -> Option<String> {
    value.and_then(|text| {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn path_to_string_lossy(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn normalize_remote_uri(raw: Option<&str>, fallback_id: &str) -> Option<String> {
    if let Some(candidate) = raw.map(str::trim).filter(|s| !s.is_empty()) {
        if !candidate.to_ascii_lowercase().starts_with("local:") && candidate.contains(':') {
            return Some(candidate.to_string());
        }
    }
    let fb = fallback_id.trim();
    if !fb.is_empty() && !fb.to_ascii_lowercase().starts_with("local:") && fb.contains(':') {
        return Some(fb.to_string());
    }
    None
}

fn sync_comic_tags_on(connection: &Connection, comic_id: &str, tags: &[String]) -> Result<()> {
    let desired: Vec<String> = {
        let mut set = std::collections::BTreeSet::new();
        for tag in tags {
            let trimmed = tag.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_string());
            }
        }
        set.into_iter().collect()
    };
    let existing: Vec<String> = {
        let mut stmt = connection
            .prepare_cached("SELECT tag FROM comic_tags WHERE comic_id = ?1 ORDER BY tag")?;
        let rows = stmt.query_map(params![comic_id], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if existing == desired {
        return Ok(());
    }
    let desired_set: HashSet<&str> = desired.iter().map(String::as_str).collect();
    let existing_set: HashSet<&str> = existing.iter().map(String::as_str).collect();
    if existing.iter().any(|t| !desired_set.contains(t.as_str())) {
        let mut del = connection
            .prepare_cached("DELETE FROM comic_tags WHERE comic_id = ?1 AND tag = ?2")?;
        for old_tag in &existing {
            if !desired_set.contains(old_tag.as_str()) {
                del.execute(params![comic_id, old_tag])?;
            }
        }
    }
    if desired.iter().any(|t| !existing_set.contains(t.as_str())) {
        let mut ins = connection.prepare_cached(
            "INSERT OR IGNORE INTO comic_tags (comic_id, tag) VALUES (?1, ?2)",
        )?;
        for new_tag in &desired {
            if !existing_set.contains(new_tag.as_str()) {
                ins.execute(params![comic_id, new_tag])?;
            }
        }
    }
    Ok(())
}

fn has_table_on(connection: &Connection, table: &str) -> Result<bool> {
    let count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![table],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn has_column_on(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    let columns = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(columns.iter().any(|existing| existing == column))
}

pub fn comic_manual_overrides_on(connection: &Connection, comic_id: &str) -> Result<i64> {
    if !has_column_on(connection, "comics", "manual_overrides")? {
        return Ok(0);
    }
    let flags: Option<i64> = connection
        .prepare_cached("SELECT COALESCE(manual_overrides, 0) FROM comics WHERE id = ?1")?
        .query_row(params![comic_id], |row| row.get(0))
        .optional()?;
    Ok(flags.unwrap_or(0))
}

pub fn link_mc3_manga_to_comic_on(
    connection: &Connection,
    mc3_uri: &str,
    comic_id: &str,
) -> Result<usize> {
    let uri = mc3_uri.trim();
    let cid = comic_id.trim();
    if uri.is_empty()
        || cid.is_empty()
        || !has_table_on(connection, "mc3_mangas")?
        || !has_column_on(connection, "mc3_mangas", "comic_id")?
    {
        return Ok(0);
    }
    let updated = connection.execute(
        "UPDATE mc3_mangas SET comic_id = ?1 WHERE uri = ?2 COLLATE NOCASE",
        params![cid, uri],
    )?;
    Ok(updated)
}

pub fn sync_mc3_manga_links_on(connection: &Connection) -> Result<usize> {
    if !has_table_on(connection, "mc3_mangas")?
        || !has_table_on(connection, "comics")?
        || !has_column_on(connection, "mc3_mangas", "comic_id")?
    {
        return Ok(0);
    }
    let by_uri = connection.execute(
        r#"
        UPDATE mc3_mangas
        SET comic_id = (
            SELECT c.id FROM comics c
            WHERE c.source_uri = mc3_mangas.uri COLLATE NOCASE
            LIMIT 1
        )
        WHERE (comic_id IS NULL OR TRIM(comic_id) = '')
          AND EXISTS (
              SELECT 1 FROM comics c
              WHERE c.source_uri = mc3_mangas.uri COLLATE NOCASE
          )
        "#,
        [],
    )?;
    let by_location = connection.execute(
        r#"
        UPDATE mc3_mangas
        SET comic_id = (
            SELECT c.id FROM comics c
            WHERE c.location = mc3_mangas.location COLLATE NOCASE
            LIMIT 1
        )
        WHERE (comic_id IS NULL OR TRIM(comic_id) = '')
          AND TRIM(location) != ''
          AND EXISTS (
              SELECT 1 FROM comics c
              WHERE c.location = mc3_mangas.location COLLATE NOCASE
          )
        "#,
        [],
    )?;
    Ok(by_uri + by_location)
}

pub fn sync_comic_to_mc3_manga_on(connection: &Connection, comic_id: &str) -> Result<usize> {
    let cid = comic_id.trim();
    if cid.is_empty() || !has_table_on(connection, "mc3_mangas")? {
        return Ok(0);
    }
    type ComicSyncRow = (String, String, Option<String>, Option<String>, i64);
    let row_opt: Option<ComicSyncRow> = connection
        .prepare_cached(
            "SELECT name, location, source_uri, series_status, COALESCE(manual_overrides, 0) FROM comics WHERE id = ?1",
        )?
        .query_row(params![cid], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .optional()?;
    let Some((name, location, raw_source_uri, raw_status, overrides)) = row_opt else {
        return Ok(0);
    };
    let remote_uri = normalize_remote_uri(raw_source_uri.as_deref(), cid).unwrap_or_default();
    let mc3_status: Option<i64> = raw_status
        .as_deref()
        .and_then(SeriesStatus::from_db_value)
        .map(|s| match s {
            SeriesStatus::Completed => 1,
            SeriesStatus::Ongoing => 2,
        });
    let update_name = (overrides & MANUAL_OVERRIDE_NAME) != 0 && !name.trim().is_empty();
    let update_status = (overrides & MANUAL_OVERRIDE_SERIES_STATUS) != 0;
    let has_comic_id_col = has_column_on(connection, "mc3_mangas", "comic_id")?;

    let changed = if has_comic_id_col {
        connection.execute(
            r#"
            UPDATE mc3_mangas
            SET comic_id = ?1,
                name = CASE WHEN ?2 != 0 THEN ?3 ELSE name END,
                status = CASE WHEN ?4 != 0 THEN ?5 ELSE status END
            WHERE comic_id = ?1
               OR (?6 != '' AND uri = ?6 COLLATE NOCASE)
               OR (?7 != '' AND location = ?7 COLLATE NOCASE)
            "#,
            params![
                cid,
                i64::from(update_name),
                name.trim(),
                i64::from(update_status),
                mc3_status,
                remote_uri,
                location.trim(),
            ],
        )?
    } else {
        connection.execute(
            r#"
            UPDATE mc3_mangas
            SET name = CASE WHEN ?1 != 0 THEN ?2 ELSE name END,
                status = CASE WHEN ?3 != 0 THEN ?4 ELSE status END
            WHERE (?5 != '' AND uri = ?5 COLLATE NOCASE)
               OR (?6 != '' AND location = ?6 COLLATE NOCASE)
            "#,
            params![
                i64::from(update_name),
                name.trim(),
                i64::from(update_status),
                mc3_status,
                remote_uri,
                location.trim(),
            ],
        )?
    };
    Ok(changed)
}

pub fn sync_mc3_metadata_to_comic_on(
    connection: &Connection,
    comic_id: &str,
    remote_name: Option<&str>,
    remote_author: Option<&str>,
    remote_series_status: Option<SeriesStatus>,
    remote_uri: Option<&str>,
) -> Result<bool> {
    let cid = comic_id.trim();
    if cid.is_empty() {
        return Ok(false);
    }
    let overrides = comic_manual_overrides_on(connection, cid)?;
    let mut changed = 0usize;

    if let Some(uri) = remote_uri.map(str::trim).filter(|s| !s.is_empty()) {
        changed += connection.execute(
            r#"
            UPDATE comics
            SET source_uri = ?1, updated_at = CURRENT_TIMESTAMP
            WHERE id = ?2
              AND (source_uri IS NULL OR TRIM(source_uri) = '' OR LOWER(source_uri) LIKE 'local:%')
            "#,
            params![uri, cid],
        )?;
        let _ = link_mc3_manga_to_comic_on(connection, uri, cid);
    }

    if let Some(name) = remote_name
        .filter(|_| (overrides & MANUAL_OVERRIDE_NAME) == 0)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        changed += connection.execute(
            "UPDATE comics SET name = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2 AND name <> ?1",
            params![name, cid],
        )?;
    }

    if let Some(author) = remote_author
        .filter(|_| (overrides & MANUAL_OVERRIDE_AUTHOR) == 0)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        changed += connection.execute(
            "UPDATE comics SET author = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2 AND (author IS NULL OR TRIM(author) = '')",
            params![author, cid],
        )?;
    }

    if let Some(status) =
        remote_series_status.filter(|_| (overrides & MANUAL_OVERRIDE_SERIES_STATUS) == 0)
    {
        let status_str = status.as_str();
        changed += connection.execute(
            "UPDATE comics SET series_status = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2 AND COALESCE(series_status, '') <> ?1",
            params![status_str, cid],
        )?;
    }

    Ok(changed > 0)
}

pub(crate) fn now_stamp_on(connection: &Connection) -> String {
    connection
        .prepare_cached("SELECT strftime('%Y-%m-%d %H:%M:%S','now','localtime')")
        .and_then(|mut stmt| stmt.query_row([], |row| row.get(0)))
        .unwrap_or_else(|_| "1970-01-01 00:00:00".to_string())
}

pub(crate) fn delete_comic_on(connection: &Connection, comic_id: &str) -> Result<()> {
    connection.execute("DELETE FROM comics WHERE id = ?1", params![comic_id])?;
    let has_cache: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'remote_bind_cache'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    if has_cache > 0 {
        connection.execute(
            "DELETE FROM remote_bind_cache WHERE comic_id = ?1",
            params![comic_id],
        )?;
    }
    Ok(())
}

pub(crate) fn update_collection_comics_on(
    connection: &Connection,
    collection_id: &str,
    comic_ids: &[String],
    add: bool,
) -> Result<()> {
    let col_id = collection_id.trim();
    if col_id.is_empty() {
        return Ok(());
    }
    if add {
        let mut stmt = connection.prepare_cached(
            "INSERT OR IGNORE INTO collection_comics (collection_id, comic_id) VALUES (?1, ?2)",
        )?;
        for comic_id in comic_ids {
            let cid = comic_id.trim();
            if !cid.is_empty() {
                stmt.execute(params![col_id, cid])?;
            }
        }
    } else {
        let mut stmt = connection.prepare_cached(
            "DELETE FROM collection_comics WHERE collection_id = ?1 AND comic_id = ?2",
        )?;
        for comic_id in comic_ids {
            let cid = comic_id.trim();
            if !cid.is_empty() {
                stmt.execute(params![col_id, cid])?;
            }
        }
    }
    Ok(())
}

fn hydrate_comic_on(connection: &Connection, mut comic: Comic) -> Comic {
    comic.tags = connection
        .prepare_cached("SELECT tag FROM comic_tags WHERE comic_id = ?1 ORDER BY tag")
        .and_then(|mut stmt| {
            let rows = stmt.query_map(params![comic.id], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()
        })
        .unwrap_or_default();
    comic.bookmark_count = connection
        .prepare_cached("SELECT COUNT(*) FROM bookmarks WHERE comic_id = ?1")
        .and_then(|mut stmt| stmt.query_row(params![comic.id], |row| row.get::<_, i64>(0)))
        .map(|c| c.max(0) as usize)
        .unwrap_or(0);
    comic.collection_ids = connection
        .prepare_cached(
            r#"
            SELECT cc.collection_id
            FROM collection_comics cc
            LEFT JOIN collections c ON c.id = cc.collection_id
            WHERE cc.comic_id = ?1
            ORDER BY COALESCE(c.sort_order, 0) ASC, cc.collection_id ASC
            "#,
        )
        .and_then(|mut stmt| {
            let rows = stmt.query_map(params![comic.id], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()
        })
        .unwrap_or_default();
    fill_chapter_title(&mut comic);
    comic
}

pub(crate) fn get_comic_on(connection: &Connection, comic_id: &str) -> Result<Option<Comic>> {
    let mut statement = connection.prepare_cached(
        r#"
        SELECT id, name, location, local_path, cover_path, chapter_count, image_count,
               latest_chapter_title, read_progress_page, scan_status, author, favorited,
               last_read_chapter_id, last_read_at, reading_direction, fit_mode,
               last_read_chapter_title, last_read_chapter_ordinal, last_read_chapter_pages,
               read_mode, shelf_updated_at, shelf_update_note, source_uri, series_status,
               spread_offset, image_filter, scroll_width, prefs_customized
        FROM comics
        WHERE id = ?1
        "#,
    )?;
    let mut rows = statement.query(params![comic_id])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let comic = map_comic_row(row)?;
    drop(rows);
    drop(statement);
    Ok(Some(hydrate_comic_on(connection, comic)))
}

/// Indexed single-comic lookup by primary key `id`, case-insensitive `location`,
/// or case-insensitive `source_uri` — replaces O(N) `list_comics()` fallback scans.
pub(crate) fn find_comic_by_id_location_or_uri_on(
    connection: &Connection,
    computed_id: &str,
    location: &str,
    source_uri: Option<&str>,
) -> Result<Option<Comic>> {
    if let Some(found) = get_comic_on(connection, computed_id)? {
        return Ok(Some(found));
    }
    let clean_loc = location.trim();
    if !clean_loc.is_empty() {
        let mut stmt = connection.prepare_cached(
            r#"
            SELECT id, name, location, local_path, cover_path, chapter_count, image_count,
                   latest_chapter_title, read_progress_page, scan_status, author, favorited,
                   last_read_chapter_id, last_read_at, reading_direction, fit_mode,
                   last_read_chapter_title, last_read_chapter_ordinal, last_read_chapter_pages,
                   read_mode, shelf_updated_at, shelf_update_note, source_uri, series_status,
                   spread_offset, image_filter, scroll_width, prefs_customized
            FROM comics
            WHERE location = ?1 COLLATE NOCASE
            LIMIT 1
            "#,
        )?;
        let mut rows = stmt.query(params![clean_loc])?;
        if let Some(row) = rows.next()? {
            let comic = map_comic_row(row)?;
            drop(rows);
            drop(stmt);
            return Ok(Some(hydrate_comic_on(connection, comic)));
        }
    }
    if let Some(clean_uri) = source_uri.map(str::trim).filter(|s| !s.is_empty()) {
        let mut stmt = connection.prepare_cached(
            r#"
            SELECT id, name, location, local_path, cover_path, chapter_count, image_count,
                   latest_chapter_title, read_progress_page, scan_status, author, favorited,
                   last_read_chapter_id, last_read_at, reading_direction, fit_mode,
                   last_read_chapter_title, last_read_chapter_ordinal, last_read_chapter_pages,
                   read_mode, shelf_updated_at, shelf_update_note, source_uri, series_status,
                   spread_offset, image_filter, scroll_width, prefs_customized
            FROM comics
            WHERE source_uri = ?1 COLLATE NOCASE
            LIMIT 1
            "#,
        )?;
        let mut rows = stmt.query(params![clean_uri])?;
        if let Some(row) = rows.next()? {
            let comic = map_comic_row(row)?;
            drop(rows);
            drop(stmt);
            return Ok(Some(hydrate_comic_on(connection, comic)));
        }
    }
    Ok(None)
}

pub(crate) fn upsert_comic_on(connection: &Connection, comic: &Comic) -> Result<()> {
    let local_path = comic
        .local_path
        .as_ref()
        .map(|path| path_to_string_lossy(path.as_path()));
    let cover_path = comic
        .cover_path
        .as_ref()
        .map(|path| path_to_string_lossy(path.as_path()));
    let remote_uri = normalize_remote_uri(comic.source_uri.as_deref(), &comic.id);
    let source_uri = remote_uri.as_deref().unwrap_or(&comic.id);
    let series_status = comic.series_status.map(SeriesStatus::as_str);
    let image_filter = comic
        .image_filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let scroll_width = comic.scroll_width.filter(|&w| w > 0).map(|w| w as i64);
    connection
        .prepare_cached(
            r#"
            INSERT INTO comics (
                id, name, location, source_uri, local_path, cover_path, chapter_count, image_count,
                latest_chapter_title, read_progress_page, scan_status, author, favorited,
                last_read_chapter_id, last_read_chapter_title, last_read_at, reading_direction,
                fit_mode, last_read_chapter_ordinal, last_read_chapter_pages, read_mode,
                shelf_updated_at, shelf_update_note, series_status,
                spread_offset, image_filter, scroll_width, prefs_customized, updated_at
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, CURRENT_TIMESTAMP)
            ON CONFLICT(id) DO UPDATE SET
                name = CASE
                    WHEN (COALESCE(comics.manual_overrides, 0) & 1) != 0 THEN comics.name
                    ELSE excluded.name
                END,
                location = excluded.location,
                source_uri = CASE
                    WHEN excluded.source_uri NOT LIKE 'local:%' THEN excluded.source_uri
                    WHEN comics.source_uri NOT LIKE 'local:%' AND comics.source_uri LIKE '%:%' THEN comics.source_uri
                    ELSE excluded.source_uri
                END,
                local_path = excluded.local_path,
                cover_path = excluded.cover_path,
                chapter_count = excluded.chapter_count,
                image_count = excluded.image_count,
                latest_chapter_title = excluded.latest_chapter_title,
                read_progress_page = excluded.read_progress_page,
                scan_status = excluded.scan_status,
                author = CASE
                    WHEN (COALESCE(comics.manual_overrides, 0) & 2) != 0 THEN comics.author
                    ELSE COALESCE(excluded.author, comics.author)
                END,
                favorited = excluded.favorited,
                last_read_chapter_id = excluded.last_read_chapter_id,
                last_read_chapter_title = excluded.last_read_chapter_title,
                last_read_at = excluded.last_read_at,
                reading_direction = excluded.reading_direction,
                fit_mode = excluded.fit_mode,
                last_read_chapter_ordinal = excluded.last_read_chapter_ordinal,
                last_read_chapter_pages = excluded.last_read_chapter_pages,
                read_mode = excluded.read_mode,
                shelf_updated_at = COALESCE(excluded.shelf_updated_at, comics.shelf_updated_at),
                shelf_update_note = excluded.shelf_update_note,
                series_status = CASE
                    WHEN (COALESCE(comics.manual_overrides, 0) & 4) != 0 THEN comics.series_status
                    ELSE COALESCE(excluded.series_status, comics.series_status)
                END,
                spread_offset = excluded.spread_offset,
                image_filter = excluded.image_filter,
                scroll_width = excluded.scroll_width,
                prefs_customized = CASE WHEN excluded.prefs_customized != 0 THEN 1 ELSE comics.prefs_customized END,
                updated_at = CURRENT_TIMESTAMP
            "#,
        )?
        .execute(params![
            comic.id,
            comic.name,
            comic.location,
            source_uri,
            local_path,
            cover_path,
            comic.chapter_count as i64,
            comic.image_count as i64,
            comic.latest_chapter_title,
            comic.read_progress_page as i64,
            comic.scan_status.as_str(),
            comic.author,
            i64::from(comic.favorited),
            comic.last_read_chapter_id,
            comic.last_read_chapter_title,
            comic.last_read_at,
            comic.reading_direction.as_str(),
            comic.fit_mode.as_str(),
            comic.last_read_chapter_ordinal.map(|value| value as f64),
            comic.last_read_chapter_pages as i64,
            comic.read_mode.as_str(),
            comic.shelf_updated_at,
            comic.shelf_update_note,
            series_status,
            i64::from(comic.spread_offset),
            image_filter,
            scroll_width,
            i64::from(comic.prefs_customized),
        ])?;

    sync_comic_tags_on(connection, &comic.id, &comic.tags)?;

    Ok(())
}

// Scan preparation runs outside the writer lock. Only filesystem facts and missing
// metadata may be applied to an existing row once the writer lock is acquired.
fn commit_scan_on(
    tx: &Connection,
    comic: &Comic,
    chapters: Option<&[Chapter]>,
    fingerprint: Option<&str>,
    cheap: Option<&str>,
    prepared: Option<&ScannedComicCommit>,
) -> Result<()> {
    let flags = tx
        .prepare_cached("SELECT COALESCE(manual_overrides,0) FROM comics WHERE id=?1")?
        .query_row([&comic.id], |row| row.get::<_, i64>(0))
        .optional()?;
    if let Some(flags) = flags {
        tx.prepare_cached(
            "UPDATE comics SET
               name = CASE WHEN (manual_overrides & 1)=0 AND (name='' OR name=location) THEN ?2 ELSE name END,
               location=?3, local_path=?4, chapter_count=?6, image_count=?7,
               cover_path=CASE WHEN cover_path IS ?13 THEN ?5 ELSE cover_path END,
               latest_chapter_title=?8, scan_status=?9,
               author=CASE WHEN (manual_overrides & 2)=0 THEN COALESCE(NULLIF(author,''),?10) ELSE author END,
               series_status=CASE WHEN (manual_overrides & 4)=0 THEN COALESCE(series_status,?11) ELSE series_status END,
               shelf_updated_at=COALESCE(?12,shelf_updated_at),
               updated_at=CURRENT_TIMESTAMP WHERE id=?1"
        )?.execute(params![
            comic.id, comic.name, comic.location,
            comic.local_path.as_deref().map(path_to_string_lossy),
            comic.cover_path.as_deref().map(path_to_string_lossy),
            comic.chapter_count as i64, comic.image_count as i64, comic.latest_chapter_title,
            comic.scan_status.as_str(), comic.author, comic.series_status.map(SeriesStatus::as_str),
            comic.shelf_updated_at,
            prepared.and_then(|item| item.original_cover.as_deref()).map(path_to_string_lossy),
        ])?;
        if flags & MANUAL_OVERRIDE_TAGS == 0 {
            let mut insert = tx
                .prepare_cached("INSERT OR IGNORE INTO comic_tags(comic_id, tag) VALUES (?1,?2)")?;
            for tag in &comic.tags {
                insert.execute(params![comic.id, tag])?;
            }
        }
    } else if comic.scan_status == ScanStatus::Missing
        || prepared.is_some_and(|item| item.expected_existing)
    {
        return Ok(());
    } else {
        upsert_comic_on(tx, comic)?;
    }
    if let Some(chapters) = chapters {
        replace_chapters_on(tx, &comic.id, chapters, true)?;
    }
    update_fingerprint_on(tx, &comic.id, fingerprint)?;
    if let Some(signature) = cheap {
        tx.prepare_cached("UPDATE comics SET cheap_signature=?1 WHERE id=?2")?
            .execute(params![signature, comic.id])?;
    }
    Ok(())
}

fn replace_chapters_on(
    connection: &Connection,
    comic_id: &str,
    chapters: &[Chapter],
    scanning: bool,
) -> Result<()> {
    let existing: HashMap<String, (u32, bool)> = {
        let mut stmt = connection.prepare_cached(
            "SELECT id,read_progress_page,is_updated FROM chapters WHERE comic_id = ?1",
        )?;
        let rows = stmt.query_map(params![comic_id], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?)))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let incoming_ids: HashSet<&str> = chapters.iter().map(|ch| ch.id.as_str()).collect();
    let mut del_stmt = connection.prepare_cached("DELETE FROM chapters WHERE id = ?1")?;
    for old_id in existing.keys() {
        if !incoming_ids.contains(old_id.as_str()) {
            del_stmt.execute(params![old_id])?;
        }
    }
    let note = if scanning {
        connection
            .prepare_cached("SELECT shelf_update_note FROM comics WHERE id=?1")?
            .query_row([comic_id], |row| row.get::<_, Option<String>>(0))
            .optional()?
            .flatten()
    } else {
        None
    };
    let counted_badge = note
        .as_deref()
        .is_some_and(|s| s.starts_with("更新了") || s.starts_with("新增"));
    let backfill = counted_badge && !existing.values().any(|(_, updated)| *updated);
    let mut unread = 0;
    for chapter in chapters {
        let mut merged;
        let current = match existing.get(&chapter.id) {
            Some(&(page, updated)) if scanning => {
                merged = chapter.clone();
                merged.read_progress_page = page;
                merged.is_updated = updated || (backfill && chapter.is_updated);
                &merged
            }
            _ => chapter,
        };
        unread += usize::from(current.is_updated);
        upsert_chapter_on(connection, current)?;
    }
    if scanning && (counted_badge || unread > 0) {
        let badge = (unread > 0).then(|| format!("更新了{unread}话"));
        connection
            .prepare_cached("UPDATE comics SET shelf_update_note=?1 WHERE id=?2")?
            .execute(params![badge, comic_id])?;
    }
    Ok(())
}

fn upsert_chapter_on(connection: &Connection, chapter: &Chapter) -> Result<()> {
    let path = path_to_string_lossy(&chapter.path);
    connection
        .prepare_cached(
            r#"
            INSERT INTO chapters (
                id, comic_id, title, path, ordinal, page_count, read_progress_page, special_kind,
                fingerprint, is_updated, updated_at
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, CURRENT_TIMESTAMP)
            ON CONFLICT(id) DO UPDATE SET
                comic_id = excluded.comic_id,
                title = excluded.title,
                path = excluded.path,
                ordinal = excluded.ordinal,
                page_count = excluded.page_count,
                read_progress_page = excluded.read_progress_page,
                special_kind = excluded.special_kind,
                fingerprint = excluded.fingerprint,
                is_updated = excluded.is_updated,
                updated_at = CURRENT_TIMESTAMP
            WHERE chapters.comic_id IS NOT excluded.comic_id
               OR chapters.title IS NOT excluded.title
               OR chapters.path IS NOT excluded.path
               OR chapters.ordinal IS NOT excluded.ordinal
               OR chapters.page_count IS NOT excluded.page_count
               OR chapters.read_progress_page IS NOT excluded.read_progress_page
               OR chapters.special_kind IS NOT excluded.special_kind
               OR chapters.fingerprint IS NOT excluded.fingerprint
               OR chapters.is_updated IS NOT excluded.is_updated
            "#,
        )?
        .execute(params![
            chapter.id,
            chapter.comic_id,
            chapter.title,
            path,
            chapter.ordinal.map(|value| value as f64),
            chapter.page_count as i64,
            chapter.read_progress_page as i64,
            chapter.special_kind.as_str(),
            chapter.fingerprint,
            i64::from(chapter.is_updated),
        ])?;
    Ok(())
}

fn update_fingerprint_on(
    connection: &Connection,
    comic_id: &str,
    fingerprint: Option<&str>,
) -> Result<()> {
    connection
        .prepare_cached(
            "UPDATE comics SET local_fingerprint = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
        )?
        .execute(params![fingerprint, comic_id])?;
    Ok(())
}

fn map_comic_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Comic> {
    let id: String = row.get(0)?;
    let local_path: Option<String> = row.get(3)?;
    let cover_path: Option<String> = row.get(4)?;
    let author: Option<String> = row.get(10)?;
    let raw_source_uri: Option<String> = row.get(22).ok().flatten();
    let raw_series_status: Option<String> = row.get(23).ok().flatten();
    let source_uri = normalize_remote_uri(raw_source_uri.as_deref(), &id);
    let series_status = raw_series_status
        .as_deref()
        .and_then(SeriesStatus::from_db_value);
    Ok(Comic {
        id,
        name: row.get(1)?,
        location: row.get(2)?,
        author: empty_to_none(author),
        tags: Vec::new(),
        local_path: local_path.map(Into::into),
        cover_path: cover_path.map(Into::into),
        chapter_count: row.get::<_, i64>(5)? as usize,
        image_count: row.get::<_, i64>(6)? as usize,
        latest_chapter_title: row.get(7)?,
        read_progress_page: row.get::<_, i64>(8)? as u32,
        last_read_chapter_id: row.get(12)?,
        last_read_at: row.get(13)?,
        scan_status: ScanStatus::from_db_value(&row.get::<_, String>(9)?),
        favorited: row.get::<_, i64>(11).unwrap_or(0) != 0,
        reading_direction: ReadingDirection::from_db_value(
            &row.get::<_, String>(14).unwrap_or_else(|_| "ltr".into()),
        ),
        fit_mode: FitMode::from_db_value(
            &row.get::<_, String>(15).unwrap_or_else(|_| "contain".into()),
        ),
        last_read_chapter_title: row.get(16)?,
        last_read_chapter_ordinal: row
            .get::<_, Option<f64>>(17)
            .ok()
            .flatten()
            .map(|value| value as f32),
        last_read_chapter_pages: row.get::<_, i64>(18).unwrap_or(0) as u32,
        read_mode: ReadMode::from_db_value(
            &row.get::<_, String>(19).unwrap_or_else(|_| "page".into()),
        ),
        spread_offset: row.get::<_, i64>(24).unwrap_or(0) != 0,
        image_filter: empty_to_none(row.get(25).ok().flatten()),
        scroll_width: row
            .get::<_, Option<i64>>(26)
            .ok()
            .flatten()
            .and_then(|v| (v > 0).then_some(v as u32)),
        prefs_customized: row.get::<_, i64>(27).unwrap_or(0) != 0,
        shelf_updated_at: row.get(20).ok().flatten(),
        shelf_update_note: row.get(21).ok().flatten(),
        source_uri,
        series_status,
        bookmark_count: 0,
        collection_ids: Vec::new(),
    })
}

fn fill_chapter_title(comic: &mut Comic) {
    if comic.last_read_chapter_title.is_none() {
        comic.last_read_chapter_title =
            chapter_title_from_id(&comic.id, comic.last_read_chapter_id.as_deref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Chapter, ChapterKind, Comic, ScanStatus};
    use std::path::PathBuf;

    fn sample_comic() -> Comic {
        let mut comic = Comic::from_local_directory("若世界處於黑夜", PathBuf::from(r"E:\书架\若世界處於黑夜"));
        comic.tags = vec!["むちまろ".to_string()];
        comic.scan_status = ScanStatus::Matched;
        comic
    }

    #[test]
    fn migrates_new_schema_and_upserts_comics_and_chapters() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("library.sqlite")).expect("db open");
        db.migrate().expect("migrate");

        for table in ["comics", "comic_tags", "chapters"] {
            assert!(
                db.has_table(table).expect("table lookup"),
                "missing {table}"
            );
        }
        assert!(!db.has_table("automation_runs").expect("legacy table lookup"));

        let comic = sample_comic();
        db.upsert_comic(&comic).expect("upsert comic");
        db.upsert_comic(&comic).expect("idempotent comic upsert");

        let chapter = Chapter {
            id: format!("{}::第01话", comic.id),
            comic_id: comic.id.clone(),
            title: "第01话".to_string(),
            path: PathBuf::from(r"E:\书架\若世界處於黑夜\第01话"),
            ordinal: Some(1.0),
            page_count: 32,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };
        db.upsert_chapter(&chapter).expect("upsert chapter");

        let comics = db.list_comics().expect("list comics");
        assert_eq!(comics.len(), 1);
        assert_eq!(comics[0].name, "若世界處於黑夜");
        assert_eq!(comics[0].tags, vec!["むちまろ"]);
        assert!(!comics[0].favorited);

        let chapters = db
            .list_chapters_for_comic(&comic.id)
            .expect("list chapters");
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].special_kind, ChapterKind::Regular);
    }

    #[test]
    fn comic_upsert_is_idempotent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("migrate");

        let comic = sample_comic();
        let chapter = Chapter {
            id: format!("{}::第01话", comic.id),
            comic_id: comic.id.clone(),
            title: "第01话".to_string(),
            path: PathBuf::from(r"E:\书架\若世界處於黑夜\第01话"),
            ordinal: Some(1.0),
            page_count: 12,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };

        db.upsert_comic(&comic).expect("first comic upsert");
        db.upsert_comic(&comic).expect("second comic upsert");
        db.upsert_chapter(&chapter).expect("first chapter upsert");
        db.upsert_chapter(&chapter).expect("second chapter upsert");

        assert_eq!(db.count_rows("comic_tags").expect("tag count"), 1);
        assert_eq!(db.count_rows("chapters").expect("chapter count"), 1);
        assert_eq!(db.count_rows("comics").expect("comic count"), 1);
    }

    #[test]
    fn foreign_keys_cascade_tags_and_chapters_when_comic_is_deleted() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("migrate");

        let comic = sample_comic();
        let chapter = Chapter {
            id: format!("{}::第01话", comic.id),
            comic_id: comic.id.clone(),
            title: "第01话".to_string(),
            path: PathBuf::from(r"E:\书架\若世界處於黑夜\第01话"),
            ordinal: Some(1.0),
            page_count: 12,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };

        db.upsert_comic(&comic).expect("upsert comic");
        db.upsert_chapter(&chapter).expect("upsert chapter");
        db.delete_comic(&comic.id).expect("delete comic");

        assert_eq!(db.count_rows("comic_tags").expect("tag count"), 0);
        assert_eq!(db.count_rows("chapters").expect("chapter count"), 0);
    }

    #[test]
    fn saves_read_progress_and_metadata() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("migrate");
        let mut comic = sample_comic();
        comic.shelf_updated_at = Some("2026-08-21 12:00:00".into());
        comic.shelf_update_note = Some("更新了1话".into());
        db.upsert_comic(&comic).expect("upsert");
        let chapter = Chapter {
            id: format!("{}::第01话", comic.id),
            comic_id: comic.id.clone(),
            title: "第01话".to_string(),
            path: PathBuf::from(r"E:\书架\若世界處於黑夜\第01话"),
            ordinal: Some(1.0),
            page_count: 12,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };
        db.upsert_chapter(&chapter).expect("chapter");

        let updated = db
            .save_read_progress(&comic.id, &chapter.id, 7)
            .expect("save")
            .expect("comic");
        assert_eq!(updated.read_progress_page, 7);
        assert_eq!(updated.last_read_chapter_id.as_deref(), Some(chapter.id.as_str()));
        assert!(updated.last_read_at.is_some());
        assert_eq!(updated.shelf_updated_at.as_deref(), Some("2026-08-21 12:00:00"));
        assert!(
            updated.shelf_update_note.is_none(),
            "reading a comic should clear its unread update badge note"
        );

        let favorite = db
            .set_comic_favorite(&comic.id, true)
            .expect("fav")
            .expect("comic");
        assert!(favorite.favorited);

        let named = db
            .update_comic_metadata(
                &comic.id,
                Some("自定义标题"),
                Some("作者"),
                Some(&["标签A".to_string()]),
            )
            .expect("meta")
            .expect("comic");
        assert_eq!(named.name, "自定义标题");
        assert_eq!(named.author.as_deref(), Some("作者"));
        assert_eq!(named.tags, vec!["标签A"]);
        assert_eq!(updated.last_read_chapter_title.as_deref(), Some("第01话"));
    }

    #[test]
    fn opens_with_wal_and_gets_comic_by_id() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("state.sqlite");
        let db = LibraryDatabase::open(&db_path).expect("db open");
        db.migrate().expect("migrate");
        let mode: String = db
            .connection
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal");
        assert_eq!(mode.to_ascii_lowercase(), "wal");

        let first = sample_comic();
        let mut second = sample_comic();
        second.id = "local:other".into();
        second.name = "另一本".into();
        second.location = "另一本".into();
        db.upsert_comic(&first).expect("first");
        db.upsert_comic(&second).expect("second");

        let fetched = db.get_comic(&first.id).expect("get").expect("comic");
        assert_eq!(fetched.name, first.name);
        assert_eq!(fetched.tags, vec!["むちまろ"]);
        assert!(db.get_comic("missing").expect("missing").is_none());
    }

    #[test]
    fn replace_chapters_is_atomic() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("migrate");
        let comic = sample_comic();
        db.upsert_comic(&comic).expect("comic");
        let chapters = vec![
            Chapter {
                id: format!("{}::第01话", comic.id),
                comic_id: comic.id.clone(),
                title: "第01话".into(),
                path: PathBuf::from(r"E:\书架\若世界處於黑夜\第01话"),
                ordinal: Some(1.0),
                page_count: 12,
                read_progress_page: 3,
                special_kind: ChapterKind::Regular,
                fingerprint: None,
                is_updated: false,
            },
            Chapter {
                id: format!("{}::第02话", comic.id),
                comic_id: comic.id.clone(),
                title: "第02话".into(),
                path: PathBuf::from(r"E:\书架\若世界處於黑夜\第02话"),
                ordinal: Some(2.0),
                page_count: 10,
                read_progress_page: 0,
                special_kind: ChapterKind::Regular,
                fingerprint: None,
                is_updated: false,
            },
        ];
        db.replace_chapters_for_comic(&comic.id, &chapters)
            .expect("replace");
        db.replace_chapters_for_comic(&comic.id, &chapters[..1])
            .expect("replace one");
        assert_eq!(db.count_rows("chapters").expect("count"), 1);
        let stored = db.list_chapters_for_comic(&comic.id).expect("list");
        assert_eq!(stored[0].read_progress_page, 3);
    }

    #[test]
    fn migrating_existing_library_establishes_baseline_and_clears_first_import_stamps() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("first migrate");

        let mut flooded = sample_comic();
        flooded.shelf_updated_at = Some("2026-08-21 12:00:00".into());
        flooded.shelf_update_note = Some("新书".into());
        db.upsert_comic(&flooded).expect("seed flood");
        db.connection
            .execute_batch(
                r#"
                DROP TABLE IF EXISTS library_meta;
                PRAGMA user_version = 4;
                "#,
            )
            .expect("simulate v4");

        db.migrate().expect("upgrade");
        assert!(db.baseline_completed_at().expect("baseline").is_some());
        let comics = db.list_comics().expect("list");
        assert_eq!(comics.len(), 1);
        assert!(comics[0].shelf_updated_at.is_none());
        assert!(comics[0].shelf_update_note.is_none());
    }

    #[test]
    fn empty_library_does_not_seed_baseline_on_migrate() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("migrate");
        assert!(db.baseline_completed_at().expect("baseline").is_none());
    }

    #[test]
    fn migrating_v5_database_adds_is_updated_column_to_chapters() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("initial migrate");
        db.connection
            .execute_batch(
                r#"
                DROP INDEX IF EXISTS idx_chapters_comic_updated;
                ALTER TABLE chapters DROP COLUMN is_updated;
                PRAGMA user_version = 5;
                "#,
            )
            .expect("simulate v5 schema without is_updated");

        db.migrate().expect("migrate v5 -> v6");
        let comic = sample_comic();
        db.upsert_comic(&comic).expect("upsert comic");
        let chapter = Chapter {
            id: format!("{}::第01话", comic.id),
            comic_id: comic.id.clone(),
            title: "第01话".into(),
            path: PathBuf::from(r"E:\书架\若世界處於黑夜\第01话"),
            ordinal: Some(1.0),
            page_count: 12,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: true,
        };
        db.replace_chapters_for_comic(&comic.id, &[chapter])
            .expect("replace chapters with is_updated");
        let listed = db.list_chapters_for_comic(&comic.id).expect("list chapters");
        assert_eq!(listed.len(), 1);
        assert!(listed[0].is_updated);
    }

    #[test]
    fn migrate_v7_recomputes_decimal_ordinals_and_reconciles_legacy_update_notes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("initial migrate");

        let mut comic = sample_comic();
        comic.source_uri = Some("cp:ruoshijie".into());
        comic.series_status = Some(SeriesStatus::Ongoing);
        comic.shelf_updated_at = Some("2026-08-21 12:00:00".into());
        comic.shelf_update_note = Some("更新了3话".into());
        db.upsert_comic(&comic).expect("upsert comic");

        let stale_chapters = vec![
            Chapter {
                id: format!("{}::86话", comic.id),
                comic_id: comic.id.clone(),
                title: "86话".into(),
                path: PathBuf::from(r"E:\书架\若世界處於黑夜\86话"),
                ordinal: None,
                page_count: 18,
                read_progress_page: 17,
                special_kind: ChapterKind::Other,
                fingerprint: None,
                is_updated: false,
            },
            Chapter {
                id: format!("{}::第86.5話", comic.id),
                comic_id: comic.id.clone(),
                title: "第86.5話".into(),
                path: PathBuf::from(r"E:\书架\若世界處於黑夜\第86.5話"),
                ordinal: Some(86.0),
                page_count: 14,
                read_progress_page: 13,
                special_kind: ChapterKind::Regular,
                fingerprint: None,
                is_updated: true,
            },
            Chapter {
                id: format!("{}::最终话", comic.id),
                comic_id: comic.id.clone(),
                title: "最终话".into(),
                path: PathBuf::from(r"E:\书架\若世界處於黑夜\最终话"),
                ordinal: None,
                page_count: 24,
                read_progress_page: 0,
                special_kind: ChapterKind::Other,
                fingerprint: None,
                is_updated: true,
            },
        ];
        db.replace_chapters_for_comic(&comic.id, &stale_chapters)
            .expect("seed stale chapters");
        db.save_read_progress(&comic.id, &stale_chapters[1].id, 13)
            .expect("save read up to 86.5");
        // Simulate legacy stale note left over before v3 migration
        db.connection
            .execute(
                "UPDATE comics SET shelf_update_note = '更新了3话' WHERE id = ?1",
                params![comic.id],
            )
            .expect("force legacy note");
        db.connection
            .execute_batch(
                r#"
                DELETE FROM library_meta WHERE key IN ('chapter_ordinals_recomputed_v2', 'legacy_update_notes_reconciled_v1', 'legacy_update_notes_reconciled_v2');
                PRAGMA user_version = 6;
                "#,
            )
            .expect("simulate v6 schema before v7 migration");

        db.migrate().expect("re-run migrate v7");

        let fixed = db.list_chapters_for_comic(&comic.id).expect("list chapters");
        assert_eq!(fixed.len(), 3);
        assert_eq!(fixed[0].title, "86话");
        assert_eq!(fixed[0].special_kind, ChapterKind::Regular);
        assert_eq!(fixed[0].ordinal, Some(86.0));
        assert_eq!(fixed[1].title, "第86.5話");
        assert_eq!(fixed[1].ordinal, Some(86.5));
        assert_eq!(fixed[2].title, "最终话");
        assert_eq!(fixed[2].special_kind, ChapterKind::Regular);
        assert_eq!(fixed[2].ordinal, Some(87.0));

        let refreshed_comic = db.get_comic(&comic.id).expect("get").expect("comic");
        assert_eq!(refreshed_comic.source_uri.as_deref(), Some("cp:ruoshijie"));
        assert_eq!(refreshed_comic.series_status, Some(SeriesStatus::Ongoing));
        assert_eq!(refreshed_comic.last_read_chapter_ordinal, Some(86.5));
        assert_eq!(
            refreshed_comic.shelf_update_note.as_deref(),
            Some("更新了1话"),
            "legacy note should be reconciled to match remaining unread updated chapters"
        );
    }

    #[test]
    fn mark_chapters_read_up_to_marks_preceding_chapters_and_updates_note() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("migrate");

        let mut comic = sample_comic();
        comic.shelf_update_note = Some("更新了2话".into());
        db.upsert_comic(&comic).expect("upsert comic");

        let chapters = vec![
            Chapter {
                id: format!("{}::第01话", comic.id),
                comic_id: comic.id.clone(),
                title: "第01话".into(),
                path: PathBuf::from(r"E:\书架\若世界處於黑夜\第01话"),
                ordinal: Some(1.0),
                page_count: 15,
                read_progress_page: 0,
                special_kind: ChapterKind::Regular,
                fingerprint: None,
                is_updated: false,
            },
            Chapter {
                id: format!("{}::第02话", comic.id),
                comic_id: comic.id.clone(),
                title: "第02话".into(),
                path: PathBuf::from(r"E:\书架\若世界處於黑夜\第02话"),
                ordinal: Some(2.0),
                page_count: 20,
                read_progress_page: 0,
                special_kind: ChapterKind::Regular,
                fingerprint: None,
                is_updated: true,
            },
            Chapter {
                id: format!("{}::第03话", comic.id),
                comic_id: comic.id.clone(),
                title: "第03话".into(),
                path: PathBuf::from(r"E:\书架\若世界處於黑夜\第03话"),
                ordinal: Some(3.0),
                page_count: 18,
                read_progress_page: 0,
                special_kind: ChapterKind::Regular,
                fingerprint: None,
                is_updated: true,
            },
        ];
        db.replace_chapters_for_comic(&comic.id, &chapters)
            .expect("replace");

        let updated = db
            .mark_chapters_read_up_to(&comic.id, &chapters[1].id)
            .expect("mark up to ch2")
            .expect("comic");
        assert_eq!(updated.last_read_chapter_title.as_deref(), Some("第02话"));
        assert_eq!(updated.read_progress_page, 19);
        assert_eq!(updated.shelf_update_note.as_deref(), Some("更新了1话"));

        let stored = db.list_chapters_for_comic(&comic.id).expect("chapters");
        assert_eq!(stored[0].read_progress_page, 14);
        assert_eq!(stored[1].read_progress_page, 19);
        assert!(!stored[1].is_updated);
        assert_eq!(stored[2].read_progress_page, 0);
        assert!(stored[2].is_updated);
    }

    #[test]
    fn delete_missing_comics_and_status_metadata_and_compact_work() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("state.sqlite")).expect("db open");
        db.migrate().expect("migrate");

        let matched = sample_comic();
        let mut missing = sample_comic();
        missing.id = "cp:gone".into();
        missing.name = "已移除漫画".into();
        missing.location = "已移除漫画".into();
        missing.local_path = None;
        missing.scan_status = ScanStatus::Missing;

        db.upsert_comic(&matched).expect("matched");
        db.upsert_comic(&missing).expect("missing");

        let removed = db.delete_missing_comics().expect("delete missing");
        assert_eq!(removed, 1);
        let remaining = db.list_comics().expect("remaining");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, matched.id);

        let completed = db
            .update_comic_metadata_with_status(
                &matched.id,
                None,
                None,
                None,
                Some(Some(SeriesStatus::Completed)),
            )
            .expect("set completed")
            .expect("comic");
        assert_eq!(completed.series_status, Some(SeriesStatus::Completed));

        let cleared = db
            .update_comic_metadata_with_status(&matched.id, None, None, None, Some(None))
            .expect("clear status")
            .expect("comic");
        assert_eq!(cleared.series_status, None);

        let stats_before = db.storage_stats().expect("stats before");
        assert!(stats_before.file_bytes > 0);
        let stats_after = db.compact().expect("compact");
        assert!(stats_after.file_bytes > 0);
    }

    #[test]
    fn bookmarks_collections_and_batch_update_cascade_cleanly() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("library.sqlite")).expect("db open");
        db.migrate().expect("migrate");

        let comic = sample_comic();
        db.upsert_comic(&comic).expect("upsert comic");

        let after_add = db
            .toggle_bookmark(&comic.id, &format!("{}::第01话", comic.id), "第01话", 5, Some("精彩分镜"))
            .expect("add bookmark");
        assert_eq!(after_add.len(), 1);
        assert_eq!(after_add[0].page_index, 5);
        assert_eq!(after_add[0].note.as_deref(), Some("精彩分镜"));
        assert_eq!(db.get_comic(&comic.id).unwrap().unwrap().bookmark_count, 1);

        let after_remove = db
            .toggle_bookmark(&comic.id, &format!("{}::第01话", comic.id), "第01话", 5, None)
            .expect("remove bookmark");
        assert!(after_remove.is_empty());

        let _ = db
            .toggle_bookmark(&comic.id, &format!("{}::第01话", comic.id), "第01话", 2, None)
            .expect("re-add bookmark");

        let col = db.create_collection("年度必看").expect("create collection");
        assert_eq!(col.name, "年度必看");
        let updated_list = db
            .update_collection_comics(&col.id, std::slice::from_ref(&comic.id), true)
            .expect("add comic to collection");
        assert_eq!(updated_list[0].collection_ids, vec![col.id.clone()]);
        assert_eq!(db.list_collections().expect("list cols")[0].comic_count, 1);

        let batched = db
            .batch_update_comics(
                std::slice::from_ref(&comic.id),
                Some(true),
                &["科幻".to_string(), "神作".to_string()],
                Some(Some(SeriesStatus::Ongoing)),
            )
            .expect("batch update");
        assert!(batched[0].favorited);
        assert!(batched[0].tags.contains(&"科幻".to_string()));
        assert_eq!(batched[0].series_status, Some(SeriesStatus::Ongoing));

        db.delete_comic(&comic.id).expect("delete comic");
        assert!(db.list_bookmarks(&comic.id).expect("bookmarks").is_empty());
        assert_eq!(db.list_collections().expect("list cols")[0].comic_count, 0);
    }

    #[test]
    fn migrates_v8_to_v9_and_persists_full_reader_prefs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("v8.sqlite")).expect("open");
        db.migrate().expect("initial migrate");

        // Simulate legacy v8 database missing the 4 new preference columns
        db.connection
            .execute_batch(
                r#"
                ALTER TABLE comics DROP COLUMN spread_offset;
                ALTER TABLE comics DROP COLUMN image_filter;
                ALTER TABLE comics DROP COLUMN scroll_width;
                ALTER TABLE comics DROP COLUMN prefs_customized;
                PRAGMA user_version = 8;
                "#,
            )
            .expect("simulate v8 schema");

        db.migrate().expect("migrate v8 -> v12");
        let version: i32 = db
            .connection
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("user_version");
        assert_eq!(version, 12);

        let comic = sample_comic();
        db.upsert_comic(&comic).expect("upsert");
        let initial = db.get_comic(&comic.id).expect("get").expect("comic");
        assert!(!initial.spread_offset);
        assert_eq!(initial.image_filter, None);
        assert_eq!(initial.scroll_width, None);
        assert!(!initial.prefs_customized);

        // Save full reader prefs -> sets all new columns & marks prefs_customized = true
        let full = db
            .set_reader_prefs_full(
                &comic.id,
                ReadingDirection::Rtl,
                FitMode::Width,
                ReadMode::Spread,
                Some(true),
                Some(Some("warm")),
                Some(Some(920)),
            )
            .expect("save full")
            .expect("comic");
        assert_eq!(full.reading_direction, ReadingDirection::Rtl);
        assert_eq!(full.fit_mode, FitMode::Width);
        assert_eq!(full.read_mode, ReadMode::Spread);
        assert!(full.spread_offset);
        assert_eq!(full.image_filter.as_deref(), Some("warm"));
        assert_eq!(full.scroll_width, Some(920));
        assert!(full.prefs_customized);

        // CamelCase serialization contract check
        let json = serde_json::to_value(&full).expect("json");
        assert_eq!(json["spreadOffset"], true);
        assert_eq!(json["imageFilter"], "warm");
        assert_eq!(json["scrollWidth"], 920);
        assert_eq!(json["prefsCustomized"], true);

        // Legacy set_reader_prefs (omitting optional fields) MUST preserve spread_offset/image_filter/scroll_width
        let partial = db
            .set_reader_prefs(
                &comic.id,
                ReadingDirection::Ltr,
                FitMode::Contain,
                ReadMode::Scroll,
            )
            .expect("legacy save")
            .expect("comic");
        assert_eq!(partial.reading_direction, ReadingDirection::Ltr);
        assert_eq!(partial.read_mode, ReadMode::Scroll);
        assert!(partial.spread_offset, "spread_offset must be preserved when omitted");
        assert_eq!(
            partial.image_filter.as_deref(),
            Some("warm"),
            "image_filter must be preserved when omitted"
        );
        assert_eq!(
            partial.scroll_width,
            Some(920),
            "scroll_width must be preserved when omitted"
        );
        assert!(partial.prefs_customized);

        // Explicit clear of optional fields works cleanly
        let cleared = db
            .set_reader_prefs_full(
                &comic.id,
                ReadingDirection::Ltr,
                FitMode::Contain,
                ReadMode::Page,
                Some(false),
                Some(None),
                Some(None),
            )
            .expect("clear optional prefs")
            .expect("comic");
        assert!(!cleared.spread_offset);
        assert_eq!(cleared.image_filter, None);
        assert_eq!(cleared.scroll_width, None);
        assert!(cleared.prefs_customized);
    }

    #[test]
    fn migrates_v9_to_v10_adds_indexes_readonly_mode_and_backfills_reading_history() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("v9.sqlite");
        let db = LibraryDatabase::open(&db_path).expect("open");
        db.migrate().expect("initial migrate");

        let mut comic = sample_comic();
        comic.last_read_chapter_id = Some(format!("{}::第01话", comic.id));
        comic.last_read_chapter_title = Some("第01话".to_string());
        comic.last_read_chapter_pages = 20;
        comic.read_progress_page = 9;
        comic.last_read_at = Some("2026-12-01 18:30:00".to_string());
        db.upsert_comic(&comic).expect("upsert");

        // Simulate v9 schema before v10 upgrade
        db.connection
            .execute_batch(
                r#"
                DROP TABLE IF EXISTS reading_history;
                DROP TABLE IF EXISTS daily_reading_stats;
                DROP INDEX IF EXISTS idx_comics_location;
                DROP INDEX IF EXISTS idx_comics_local_path;
                DROP INDEX IF EXISTS idx_comics_source_uri;
                DROP INDEX IF EXISTS idx_comics_scan_status;
                DROP INDEX IF EXISTS idx_chapters_comic_updated;
                PRAGMA user_version = 9;
                "#,
            )
            .expect("simulate v9");

        db.migrate().expect("migrate v9 -> v12");
        let version: i32 = db
            .connection
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("user_version");
        assert_eq!(version, 12);

        for idx_name in [
            "idx_comics_location",
            "idx_comics_local_path",
            "idx_comics_source_uri",
            "idx_comics_scan_status",
            "idx_chapters_comic_updated",
        ] {
            let exists: i64 = db
                .connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    params![idx_name],
                    |r| r.get(0),
                )
                .expect("index query");
            assert_eq!(exists, 1, "missing expected index {idx_name}");
        }

        // Backfilled reading_history should be visible via read-only WAL connection
        let ro = LibraryDatabase::open_readonly(&db_path).expect("open readonly");
        let insights = ro.get_reading_insights(Some(10)).expect("readonly insights");
        assert_eq!(insights.recent_history.len(), 1);
        assert_eq!(insights.recent_history[0].comic_id, comic.id);
        assert_eq!(insights.recent_history[0].page_index, 9);
        assert!(
            ro.set_comic_favorite(&comic.id, true).is_err(),
            "readonly WAL connection must reject writes"
        );
    }

    #[test]
    fn rename_and_reorder_collections_preserve_memberships_and_prevent_duplicates() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("collections.sqlite")).expect("open");
        db.migrate().expect("migrate");

        let comic = sample_comic();
        db.upsert_comic(&comic).expect("upsert");

        let c1 = db.create_collection("书单A").expect("c1");
        let c2 = db.create_collection("书单B").expect("c2");
        let c3 = db.create_collection("书单C").expect("c3");
        db.update_collection_comics(&c1.id, std::slice::from_ref(&comic.id), true)
            .expect("add member");

        let renamed = db.rename_collection(&c1.id, "精选神作").expect("rename");
        assert_eq!(renamed.id, c1.id);
        assert_eq!(renamed.name, "精选神作");
        assert_eq!(renamed.comic_count, 1);

        assert!(
            db.rename_collection(&c2.id, "精选神作").is_err(),
            "duplicate name must be rejected"
        );
        assert!(
            db.rename_collection("missing-id", "新名字").is_err(),
            "missing collection id must fail"
        );

        let reordered = db
            .reorder_collections(&[c3.id.clone(), c1.id.clone()])
            .expect("reorder");
        assert_eq!(
            reordered.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec![c3.id.as_str(), c1.id.as_str(), c2.id.as_str()],
            "omitted collections must remain appended after explicit order"
        );
    }

    #[test]
    fn save_progress_tracks_reading_history_daily_stats_and_insights_contract() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut db = LibraryDatabase::open(temp.path().join("insights.sqlite")).expect("open");
        db.migrate().expect("migrate");

        let mut c_done = Comic::from_local_directory("迷宫饭", PathBuf::from(r"E:\书架\迷宫饭"));
        c_done.author = Some("九井谅子".into());
        c_done.tags = vec!["美食".into(), "奇幻".into()];
        c_done.favorited = true;
        c_done.chapter_count = 1;

        let mut c_reading = Comic::from_local_directory("孤独摇滚", PathBuf::from(r"E:\书架\孤独摇滚"));
        c_reading.author = Some("滨路晶".into());
        c_reading.tags = vec!["音乐".into(), "日常".into(), "美食".into()];
        c_reading.chapter_count = 2;

        let mut c_unread = Comic::from_local_directory("葬送的芙莉莲", PathBuf::from(r"E:\书架\葬送的芙莉莲"));
        c_unread.author = Some("九井谅子".into());
        c_unread.tags = vec!["奇幻".into()];
        c_unread.chapter_count = 2;

        for c in [&c_done, &c_reading, &c_unread] {
            db.upsert_comic(c).expect("upsert comic");
        }

        let ch_done = Chapter {
            id: format!("{}::第01话", c_done.id),
            comic_id: c_done.id.clone(),
            title: "第01话".into(),
            path: PathBuf::from(r"E:\书架\迷宫饭\第01话"),
            ordinal: Some(1.0),
            page_count: 10,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };
        let ch_read1 = Chapter {
            id: format!("{}::第01话", c_reading.id),
            comic_id: c_reading.id.clone(),
            title: "第01话".into(),
            path: PathBuf::from(r"E:\书架\孤独摇滚\第01话"),
            ordinal: Some(1.0),
            page_count: 12,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };
        let ch_read2 = Chapter {
            id: format!("{}::第02话", c_reading.id),
            comic_id: c_reading.id.clone(),
            title: "第02话".into(),
            path: PathBuf::from(r"E:\书架\孤独摇滚\第02话"),
            ordinal: Some(2.0),
            page_count: 15,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };
        db.replace_chapters_for_comic(&c_done.id, std::slice::from_ref(&ch_done))
            .expect("ch done");
        db.replace_chapters_for_comic(&c_reading.id, &[ch_read1.clone(), ch_read2])
            .expect("ch reading");

        // Finish c_done (page 9 of 10 -> 0-based last page)
        db.save_read_progress(&c_done.id, &ch_done.id, 9)
            .expect("save done");
        // Advance c_reading same day: 0 -> 4 -> back to 2 -> forward to 5 (must upsert 1 row & NOT inflate pages_read)
        db.save_read_progress(&c_reading.id, &ch_read1.id, 0)
            .expect("p0");
        db.save_read_progress(&c_reading.id, &ch_read1.id, 4)
            .expect("p4");
        db.save_read_progress(&c_reading.id, &ch_read1.id, 2)
            .expect("p2");
        db.save_read_progress(&c_reading.id, &ch_read1.id, 5)
            .expect("p5");
        db.toggle_bookmark(&c_reading.id, &ch_read1.id, "第01话", 5, Some("精彩"))
            .expect("bookmark");

        let pre_telemetry = db.get_reading_insights(Some(20)).expect("pre telemetry");
        let pre_today = pre_telemetry.daily_activity.last().expect("today bucket");
        assert_eq!(pre_today.chapters_touched, 2);
        assert_eq!(
            pre_today.pages_read, 0,
            "scrubber jumps via save_read_progress must not inflate pages_read"
        );

        db.record_reading_telemetry(&c_done.id, &ch_done.id, 3, 95)
            .expect("telemetry 1");
        db.record_reading_telemetry(&c_reading.id, &ch_read1.id, 4, 125)
            .expect("telemetry 2");

        let insights = db.get_reading_insights(Some(20)).expect("insights");
        assert_eq!(insights.total_comics, 3);
        assert_eq!(insights.completed_comics, 1);
        assert_eq!(insights.reading_comics, 1);
        assert_eq!(insights.unread_comics, 1);
        assert_eq!(insights.favorited_comics, 1);
        assert_eq!(insights.read_chapters, 2);
        assert_eq!(insights.total_bookmarks, 1);
        assert_eq!(insights.total_reading_seconds, 220);
        assert_eq!(insights.week_reading_seconds, 220);
        assert_eq!(insights.month_reading_seconds, 220);
        assert_eq!(
            insights.recent_history.len(),
            2,
            "same-day same-chapter saves must upsert instead of creating duplicates"
        );
        assert_eq!(insights.daily_activity.len(), 14);
        let today_bucket = insights.daily_activity.last().expect("today bucket");
        assert_eq!(today_bucket.chapters_touched, 2);
        assert_eq!(today_bucket.pages_read, 7);
        assert_eq!(today_bucket.reading_seconds, 220);
        assert_eq!(insights.top_authors[0].author, "九井谅子");
        assert_eq!(insights.top_authors[0].comic_count, 2);
        assert_eq!(insights.top_authors[0].read_comic_count, 1);

        // Verify strict camelCase JSON contract expected by frontend
        let json = serde_json::to_value(&insights).expect("serialize insights");
        for field in [
            "totalComics",
            "completedComics",
            "readingComics",
            "unreadComics",
            "favoritedComics",
            "totalChapters",
            "readChapters",
            "totalBookmarks",
            "totalReadingSeconds",
            "weekReadingSeconds",
            "monthReadingSeconds",
            "recentHistory",
            "topAuthors",
            "topTags",
            "dailyActivity",
        ] {
            assert!(json.get(field).is_some(), "missing camelCase field {field}");
        }
    }

    #[test]
    fn portable_backup_exports_and_restores_across_id_uri_and_name_matching() {
        let temp = tempfile::tempdir().expect("tempdir");
        let src_db = LibraryDatabase::open(temp.path().join("src.sqlite")).expect("src db");
        src_db.migrate().expect("src migrate");

        // Comic 1: matches by exact id
        let mut c1 = Comic::from_local_directory("迷宫饭", PathBuf::from(r"E:\书架\迷宫饭"));
        c1.author = Some("九井谅子".into());
        c1.tags = vec!["美食".into(), "神作".into()];
        c1.favorited = true;
        c1.series_status = Some(SeriesStatus::Completed);
        c1.chapter_count = 1;

        // Comic 2: moved to different drive on destination -> matches by source_uri!
        let mut c2 = Comic::from_local_directory("孤独摇滚", PathBuf::from(r"E:\旧书架\孤独摇滚"));
        c2.source_uri = Some("cp:guduyaogun".into());
        c2.author = Some("滨路晶".into());
        c2.tags = vec!["音乐".into()];
        c2.favorited = true;
        c2.chapter_count = 1;

        // Comic 3: moved to different drive with no source_uri -> matches by normalized location/name!
        let mut c3 = Comic::from_local_directory("葬送的芙莉莲", PathBuf::from(r"E:\旧书架\葬送的芙莉莲"));
        c3.author = Some("山田钟人".into());
        c3.tags = vec!["奇幻".into()];
        c3.series_status = Some(SeriesStatus::Ongoing);
        c3.chapter_count = 1;

        for c in [&c1, &c2, &c3] {
            src_db.upsert_comic(c).expect("upsert");
            src_db
                .replace_chapters_for_comic(
                    &c.id,
                    &[Chapter {
                        id: format!("{}::第01话", c.id),
                        comic_id: c.id.clone(),
                        title: "第01话".into(),
                        path: c.local_path.clone().unwrap().join("第01话"),
                        ordinal: Some(1.0),
                        page_count: 20,
                        read_progress_page: 0,
                        special_kind: ChapterKind::Regular,
                        fingerprint: None,
                        is_updated: false,
                    }],
                )
                .expect("chapters");
        }

        src_db
            .save_read_progress(&c2.id, &format!("{}::第01话", c2.id), 11)
            .expect("save c2 progress");
        src_db
            .set_reader_prefs_full(
                &c2.id,
                ReadingDirection::Rtl,
                FitMode::Width,
                ReadMode::Spread,
                Some(true),
                Some(Some("warm")),
                Some(Some(880)),
            )
            .expect("prefs");
        src_db
            .toggle_bookmark(&c2.id, &format!("{}::第01话", c2.id), "第01话", 11, Some("名场面"))
            .expect("bm");
        let col = src_db.create_collection("年度殿堂").expect("col");
        src_db
            .update_collection_comics(&col.id, &[c1.id.clone(), c2.id.clone(), c3.id.clone()], true)
            .expect("add members");

        let backup_file = temp.path().join("backup.json");
        let export_report = src_db
            .export_library_backup(&backup_file)
            .expect("export backup");
        assert_eq!(export_report.comic_count, 3);
        assert_eq!(export_report.collection_count, 1);
        assert_eq!(export_report.bookmark_count, 1);

        // Destination DB simulates a brand-new scan on another machine/drive
        let dst_db = LibraryDatabase::open(temp.path().join("dst.sqlite")).expect("dst db");
        dst_db.migrate().expect("dst migrate");

        let d1 = Comic::from_local_directory("迷宫饭", PathBuf::from(r"E:\书架\迷宫饭"));
        let mut d2 = Comic::from_local_directory("孤独摇滚_新目录名", PathBuf::from(r"D:\新书架\孤独摇滚_新目录名"));
        d2.source_uri = Some("cp:guduyaogun".into());
        let d3 = Comic::from_local_directory("葬送的芙莉莲", PathBuf::from(r"D:\新书架\葬送的芙莉莲"));

        for d in [&d1, &d2, &d3] {
            dst_db.upsert_comic(d).expect("upsert dst");
            dst_db
                .replace_chapters_for_comic(
                    &d.id,
                    &[Chapter {
                        id: format!("{}::第01话", d.id),
                        comic_id: d.id.clone(),
                        title: "第01话".into(),
                        path: d.local_path.clone().unwrap().join("第01话"),
                        ordinal: Some(1.0),
                        page_count: 20,
                        read_progress_page: 0,
                        special_kind: ChapterKind::Regular,
                        fingerprint: None,
                        is_updated: false,
                    }],
                )
                .expect("dst chapters");
        }

        let import_report = dst_db
            .import_library_backup(&backup_file)
            .expect("import backup");
        assert_eq!(import_report.restored_comics, 3);
        assert_eq!(import_report.restored_collections, 1);
        assert_eq!(import_report.restored_bookmarks, 1);

        let r1 = dst_db.get_comic(&d1.id).unwrap().unwrap();
        assert!(r1.favorited);
        assert_eq!(r1.series_status, Some(SeriesStatus::Completed));
        assert!(r1.tags.contains(&"神作".to_string()));

        let r2 = dst_db.get_comic(&d2.id).unwrap().unwrap();
        assert!(r2.favorited);
        assert_eq!(r2.author.as_deref(), Some("滨路晶"));
        assert_eq!(r2.read_progress_page, 11);
        assert_eq!(
            r2.last_read_chapter_id.as_deref(),
            Some(format!("{}::第01话", d2.id).as_str()),
            "chapter_id must remap cleanly to destination comic id"
        );
        assert_eq!(r2.reading_direction, ReadingDirection::Rtl);
        assert_eq!(r2.read_mode, ReadMode::Spread);
        assert!(r2.spread_offset);
        assert_eq!(r2.image_filter.as_deref(), Some("warm"));
        assert_eq!(r2.scroll_width, Some(880));
        assert!(r2.prefs_customized);
        let r2_bms = dst_db.list_bookmarks(&d2.id).expect("r2 bms");
        assert_eq!(r2_bms.len(), 1);
        assert_eq!(r2_bms[0].chapter_id, format!("{}::第01话", d2.id));
        assert_eq!(r2_bms[0].note.as_deref(), Some("名场面"));

        let r3 = dst_db.get_comic(&d3.id).unwrap().unwrap();
        assert_eq!(r3.author.as_deref(), Some("山田钟人"));
        assert_eq!(r3.series_status, Some(SeriesStatus::Ongoing));

        let dst_cols = dst_db.list_collections().expect("dst cols");
        assert_eq!(dst_cols.len(), 1);
        assert_eq!(dst_cols[0].name, "年度殿堂");
        assert_eq!(dst_cols[0].comic_count, 3);

        let dst_insights = dst_db.get_reading_insights(Some(10)).expect("dst insights");
        assert_eq!(dst_insights.recent_history.len(), 1);
        assert_eq!(dst_insights.recent_history[0].comic_id, d2.id);
    }

    #[test]
    fn unified_db_pool_serializes_writers_pools_readers_and_fires_post_commit_hooks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("manga-library.sqlite");
        let pool_a = UnifiedDbPool::for_db_path(&db_path);
        let pool_b = UnifiedDbPool::for_bookshelf_root(temp.path());
        assert!(
            Arc::ptr_eq(&pool_a, &pool_b),
            "for_db_path and for_bookshelf_root must resolve to the exact same process-level pool"
        );

        let hook_hits = Arc::new(AtomicU64::new(0));
        let target_key = normalize_path_key(&db_path);
        let hook_hits_clone = Arc::clone(&hook_hits);
        register_post_commit_hook(move |path| {
            if normalize_path_key(path) == target_key {
                hook_hits_clone.fetch_add(1, Ordering::SeqCst);
            }
        });

        assert!(
            pool_a
                .with_existing_reader(|db| db.list_comics())
                .expect("existing reader on missing file")
                .is_none(),
            "with_existing_reader must not create SQLite file on disk"
        );

        let gen_before = db_write_generation();
        let epoch_before = crate::mangacon::dedup_index::current_dedup_index_epoch();
        let comic = sample_comic();
        pool_a
            .with_writer(|db| {
                db.upsert_comic(&comic)?;
                for n in 1..=4 {
                    let title = format!("第{n:02}话");
                    db.connection.execute(
                        "INSERT INTO chapters(id,comic_id,title,path,page_count) VALUES (?1,?2,?3,?3,5)",
                        params![format!("{}::{title}", comic.id), comic.id, title],
                    )?;
                }
                Ok(())
            })
            .expect("pool write comic");

        assert!(db_write_generation() > gen_before);
        assert!(crate::mangacon::dedup_index::current_dedup_index_epoch() > epoch_before);
        assert_eq!(pool_a.generation(), 1);
        assert!(hook_hits.load(Ordering::SeqCst) >= 1);

        // Concurrent writers + readers must complete cleanly without SQLITE_BUSY_SNAPSHOT
        let mut handles = Vec::new();
        for idx in 0..4usize {
            let p = Arc::clone(&pool_a);
            let base_id = comic.id.clone();
            handles.push(std::thread::spawn(move || {
                for step in 0..5u32 {
                    p.with_writer(|db| {
                        let ch_id = format!("{base_id}::第{:02}话", idx + 1);
                        db.save_read_progress(&base_id, &ch_id, step)?;
                        Ok(())
                    })
                    .expect("concurrent immediate write");
                    let fetched = p
                        .with_reader(|db| db.get_comic(&base_id))
                        .expect("concurrent pooled read");
                    assert!(fetched.is_some());
                }
            }));
        }
        for handle in handles {
            handle.join().expect("worker thread join");
        }

        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn schema_v12_migration_adds_low_pages_index_manual_overrides_and_mc3_sync() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("v11_upgrade.sqlite");
        let db = LibraryDatabase::open(&db_path).expect("open");
        db.migrate().expect("initial migrate");

        // Simulate a v11 database lacking v12 columns/indexes while already having `mc3_mangas`
        db.connection
            .execute_batch(
                r#"
                DROP INDEX IF EXISTS idx_chapters_low_pages;
                DROP INDEX IF EXISTS idx_mc3_mangas_comic_id;
                ALTER TABLE comics DROP COLUMN manual_overrides;
                ALTER TABLE daily_reading_stats DROP COLUMN reading_seconds;
                ALTER TABLE mc3_mangas DROP COLUMN comic_id;
                PRAGMA user_version = 11;
                "#,
            )
            .expect("simulate v11 schema");

        let mut comic = sample_comic();
        comic.source_uri = Some("cp:ruoshijie".into());
        comic.series_status = Some(SeriesStatus::Ongoing);
        db.connection
            .execute(
                r#"
                INSERT INTO comics (id, name, location, source_uri, local_path, scan_status, series_status)
                VALUES (?1, ?2, ?3, ?4, ?5, 'matched', 'ongoing')
                "#,
                params![
                    comic.id,
                    comic.name,
                    comic.location,
                    "cp:ruoshijie",
                    r"E:\书架\若世界處於黑夜",
                ],
            )
            .expect("seed v11 comic");
        db.connection
            .execute(
                "INSERT INTO mc3_mangas (uri, name, location, status) VALUES ('cp:ruoshijie', '若世界處於黑夜', '若世界處於黑夜', 2)",
                [],
            )
            .expect("seed v11 mc3_manga");

        db.migrate().expect("upgrade v11 -> v12");

        let version: i32 = db
            .connection
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("version");
        assert_eq!(version, 12);

        for idx in ["idx_chapters_low_pages", "idx_mc3_mangas_comic_id"] {
            let exists: i64 = db
                .connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    params![idx],
                    |r| r.get(0),
                )
                .expect("index exists");
            assert_eq!(exists, 1, "missing v12 index {idx}");
        }

        // Backfilled link from `mc3_mangas.comic_id` -> `comics.id`
        let linked_id: Option<String> = db
            .connection
            .query_row(
                "SELECT comic_id FROM mc3_mangas WHERE uri = 'cp:ruoshijie'",
                [],
                |r| r.get(0),
            )
            .expect("linked comic_id");
        assert_eq!(linked_id.as_deref(), Some(comic.id.as_str()));

        // User manually edits title, author & marks completed -> sets manual_overrides & syncs mc3_mangas
        let edited = db
            .update_comic_metadata_with_status(
                &comic.id,
                Some("手改标题"),
                Some("手改作者"),
                None,
                Some(Some(SeriesStatus::Completed)),
            )
            .expect("manual edit")
            .expect("comic");
        assert_eq!(edited.name, "手改标题");
        assert_eq!(edited.author.as_deref(), Some("手改作者"));
        assert_eq!(edited.series_status, Some(SeriesStatus::Completed));
        assert_eq!(
            db.comic_manual_overrides(&comic.id).expect("overrides"),
            MANUAL_OVERRIDE_NAME | MANUAL_OVERRIDE_AUTHOR | MANUAL_OVERRIDE_SERIES_STATUS
        );

        let (mc3_name, mc3_status): (String, Option<i64>) = db
            .connection
            .query_row(
                "SELECT name, status FROM mc3_mangas WHERE uri = 'cp:ruoshijie'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("mc3 row");
        assert_eq!(mc3_name, "手改标题");
        assert_eq!(mc3_status, Some(1));

        // Subsequent scan upsert or remote metadata sync MUST respect manual_overrides
        let mut rescanned = comic.clone();
        rescanned.name = "扫描旧标题".into();
        rescanned.author = Some("扫描作者".into());
        rescanned.series_status = Some(SeriesStatus::Ongoing);
        db.upsert_comic(&rescanned).expect("rescan upsert");
        let _ = db
            .sync_mc3_metadata_to_comic(
                &comic.id,
                Some("远端旧标题"),
                Some("远端作者"),
                Some(SeriesStatus::Ongoing),
                Some("cp:ruoshijie"),
            )
            .expect("remote sync");

        let protected = db.get_comic(&comic.id).expect("get").expect("comic");
        assert_eq!(protected.name, "手改标题");
        assert_eq!(protected.author.as_deref(), Some("手改作者"));
        assert_eq!(protected.series_status, Some(SeriesStatus::Completed));
    }

    #[test]
    fn reading_insights_aggregates_duration_windows_and_ranks_top_authors_by_read_count() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut db = LibraryDatabase::open(temp.path().join("telemetry.sqlite")).expect("open");
        db.migrate().expect("migrate");

        // Hoarded unread author: 4 comics, 0 read
        for i in 1..=4 {
            let mut hoarded = Comic::from_local_directory(
                format!("囤书{i}"),
                PathBuf::from(format!(r"E:\书架\囤书{i}")),
            );
            hoarded.author = Some("囤书作者".into());
            db.upsert_comic(&hoarded).expect("upsert hoarded");
        }

        // Actively read author: 1 comic, 1 read
        let mut active = Comic::from_local_directory("真爱漫画", PathBuf::from(r"E:\书架\真爱漫画"));
        active.author = Some("真爱作者".into());
        active.chapter_count = 1;
        db.upsert_comic(&active).expect("upsert active");
        let ch = Chapter {
            id: format!("{}::第01话", active.id),
            comic_id: active.id.clone(),
            title: "第01话".into(),
            path: PathBuf::from(r"E:\书架\真爱漫画\第01话"),
            ordinal: Some(1.0),
            page_count: 20,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };
        db.replace_chapters_for_comic(&active.id, std::slice::from_ref(&ch))
            .expect("replace ch");
        db.save_read_progress(&active.id, &ch.id, 10)
            .expect("save progress");
        db.record_reading_telemetry(&active.id, &ch.id, 8, 300)
            .expect("record today telemetry");

        // Seed older daily buckets: -3 days (in week & month), -15 days (in month only), -45 days (total only)
        db.connection
            .execute_batch(
                r#"
                INSERT INTO daily_reading_stats (date, chapters_touched, pages_read, reading_seconds)
                VALUES
                    (date('now', 'localtime', '-3 days'), 1, 10, 400),
                    (date('now', 'localtime', '-15 days'), 2, 20, 500),
                    (date('now', 'localtime', '-45 days'), 3, 30, 600);
                "#,
            )
            .expect("seed historical reading seconds");

        let insights = db.get_reading_insights(Some(10)).expect("insights");
        assert_eq!(insights.week_reading_seconds, 300 + 400);
        assert_eq!(insights.month_reading_seconds, 300 + 400 + 500);
        assert_eq!(insights.total_reading_seconds, 300 + 400 + 500 + 600);
        assert_eq!(
            insights.top_authors[0].author, "真爱作者",
            "topAuthors must sort by read_comic_count DESC before comic_count DESC"
        );
        assert_eq!(insights.top_authors[0].read_comic_count, 1);
        assert_eq!(insights.top_authors[1].author, "囤书作者");
        assert_eq!(insights.top_authors[1].read_comic_count, 0);
        assert_eq!(insights.top_authors[1].comic_count, 4);
    }

    #[test]
    fn portable_backup_guards_empty_library_unsupported_version_and_preserves_reading_seconds() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut src = LibraryDatabase::open(temp.path().join("src_v12.sqlite")).expect("src");
        src.migrate().expect("src migrate");
        let comic = sample_comic();
        src.upsert_comic(&comic).expect("upsert comic");
        let ch = Chapter {
            id: format!("{}::第01话", comic.id),
            comic_id: comic.id.clone(),
            title: "第01话".into(),
            path: PathBuf::from(r"E:\书架\若世界處於黑夜\第01话"),
            ordinal: Some(1.0),
            page_count: 15,
            read_progress_page: 0,
            special_kind: ChapterKind::Regular,
            fingerprint: None,
            is_updated: false,
        };
        src.replace_chapters_for_comic(&comic.id, std::slice::from_ref(&ch))
            .expect("ch");
        src.save_read_progress(&comic.id, &ch.id, 6)
            .expect("progress");
        src.record_reading_telemetry(&comic.id, &ch.id, 6, 420)
            .expect("telemetry");

        let backup_path = temp.path().join("v12_backup.json");
        src.export_library_backup(&backup_path)
            .expect("export backup");

        // 1. Empty target DB must error with a clear Chinese message instead of silently restoring 0 comics
        let empty_dst = LibraryDatabase::open(temp.path().join("empty.sqlite")).expect("empty");
        empty_dst.migrate().expect("empty migrate");
        let empty_err = empty_dst
            .import_library_backup(&backup_path)
            .expect_err("empty library must reject backup import");
        assert!(
            empty_err.to_string().contains("尚未扫描"),
            "unexpected error: {empty_err}"
        );

        // 2. Unsupported payload.version must be rejected
        let bad_ver_path = temp.path().join("bad_ver.json");
        std::fs::write(
            &bad_ver_path,
            r#"{"version":99,"exportedAt":"2026-12-06 00:00:00","comics":[]}"#,
        )
        .expect("write bad version");
        let ver_err = src
            .import_library_backup(&bad_ver_path)
            .expect_err("unsupported version must be rejected");
        assert!(
            ver_err.to_string().contains("不支持的书库备份格式版本"),
            "unexpected version error: {ver_err}"
        );

        // 3. Valid restore into scanned target DB preserves reading_seconds
        let dst = LibraryDatabase::open(temp.path().join("dst_v12.sqlite")).expect("dst");
        dst.migrate().expect("dst migrate");
        dst.upsert_comic(&comic).expect("seed dst comic");
        dst.replace_chapters_for_comic(&comic.id, std::slice::from_ref(&ch))
            .expect("seed dst ch");
        let report = dst
            .import_library_backup(&backup_path)
            .expect("import backup");
        assert_eq!(report.restored_comics, 1);
        let dst_insights = dst.get_reading_insights(Some(10)).expect("dst insights");
        assert_eq!(dst_insights.total_reading_seconds, 420);
        assert_eq!(
            dst_insights
                .daily_activity
                .last()
                .expect("today")
                .reading_seconds,
            420
        );
    }

    #[test]
    fn reconcile_legacy_update_notes_v2_aligns_stale_and_empty_comics() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = LibraryDatabase::open(temp.path().join("reconcile_v2.sqlite")).expect("open");
        db.migrate().expect("migrate");

        let mut stale_comic = Comic::from_local_directory("前往地上测试", PathBuf::from("E:/书架/前往地上测试"));
        stale_comic.scan_status = ScanStatus::Matched;
        stale_comic.shelf_update_note = Some("更新了11话".to_string());
        db.upsert_comic(&stale_comic).expect("upsert stale");
        let chapters = vec![
            Chapter {
                id: format!("{}::第08话.cbz", stale_comic.id),
                comic_id: stale_comic.id.clone(),
                title: "第08话".to_string(),
                path: PathBuf::from("E:/书架/前往地上测试/第08话.cbz"),
                ordinal: Some(8.0),
                page_count: 20,
                read_progress_page: 0,
                special_kind: ChapterKind::Regular,
                fingerprint: None,
                is_updated: false,
            },
            Chapter {
                id: format!("{}::第42话.cbz", stale_comic.id),
                comic_id: stale_comic.id.clone(),
                title: "第42话".to_string(),
                path: PathBuf::from("E:/书架/前往地上测试/第42话.cbz"),
                ordinal: Some(42.0),
                page_count: 20,
                read_progress_page: 0,
                special_kind: ChapterKind::Regular,
                fingerprint: None,
                is_updated: true,
            },
            Chapter {
                id: format!("{}::第44话.cbz", stale_comic.id),
                comic_id: stale_comic.id.clone(),
                title: "第44话".to_string(),
                path: PathBuf::from("E:/书架/前往地上测试/第44话.cbz"),
                ordinal: Some(44.0),
                page_count: 20,
                read_progress_page: 0,
                special_kind: ChapterKind::Regular,
                fingerprint: None,
                is_updated: true,
            },
        ];
        db.replace_chapters_for_comic(&stale_comic.id, &chapters)
            .expect("seed chapters");

        let mut empty_matched = Comic::from_local_directory("空目录漫", PathBuf::from("E:/书架/空目录漫"));
        empty_matched.scan_status = ScanStatus::Matched;
        empty_matched.shelf_update_note = Some("更新了5话".to_string());
        db.upsert_comic(&empty_matched).expect("upsert empty matched");

        let mut legacy_upto = Comic::from_local_directory("旧格式漫", PathBuf::from("E:/书架/旧格式漫"));
        legacy_upto.scan_status = ScanStatus::Matched;
        legacy_upto.shelf_update_note = Some("更新至第11话".to_string());
        db.upsert_comic(&legacy_upto).expect("upsert legacy upto");

        // Simulate a DB that already ran v1 reconciliation before v2 existed
        db.connection
            .execute(
                "DELETE FROM library_meta WHERE key = 'legacy_update_notes_reconciled_v2'",
                [],
            )
            .expect("clear v2 flag");

        db.migrate().expect("run v2 reconciliation");

        let fixed_stale = db.get_comic(&stale_comic.id).expect("get").expect("exists");
        assert_eq!(fixed_stale.shelf_update_note.as_deref(), Some("更新了2话"));

        let fixed_empty = db.get_comic(&empty_matched.id).expect("get").expect("exists");
        assert!(fixed_empty.shelf_update_note.is_none());

        let fixed_upto = db.get_comic(&legacy_upto.id).expect("get").expect("exists");
        assert!(fixed_upto.shelf_update_note.is_none());
    }
}
