use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

static WORKER_EPOCH: AtomicU64 = AtomicU64::new(1);
static NATIVE_DOWNLOADER_RUNNING: AtomicBool = AtomicBool::new(false);
static NATIVE_DOWNLOADER_STOP: AtomicBool = AtomicBool::new(false);
static NATIVE_DOWNLOADER_USER_PAUSED: AtomicBool = AtomicBool::new(false);
static NATIVE_UPDATE_CHECKER_RUNNING: AtomicBool = AtomicBool::new(false);
static NATIVE_UPDATE_CHECKER_STOP: AtomicBool = AtomicBool::new(false);
static PENDING_UPDATE_CHECK_AFTER_DOWNLOAD: AtomicBool = AtomicBool::new(false);
static ACTIVE_DOWNLOADER_OWNER: OnceLock<Mutex<Option<(u64, String)>>> = OnceLock::new();
static ACTIVE_CHECKER_OWNER: OnceLock<Mutex<Option<(u64, String)>>> = OnceLock::new();
static NATIVE_TASK_PROGRESS_MAP: OnceLock<Mutex<HashMap<i64, NativeTaskProgress>>> =
    OnceLock::new();
static LAST_TASK_PROGRESS_ID: OnceLock<Mutex<Option<i64>>> = OnceLock::new();
static ACTIVE_NATIVE_TASK_IDS: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();
static AUTO_CHECKED_DB_PATHS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static NATIVE_UPDATE_CHECK_PROGRESS: OnceLock<Mutex<Option<NativeUpdateCheckProgress>>> =
    OnceLock::new();
static NATIVE_LAST_DOWNLOAD_ERROR: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static NATIVE_TRIPPED_SOURCES: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static ACTIVE_BOOKSHELF_ROOT: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static ACTIVE_EXTRA_BOOKSHELF_ROOTS: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
static ACTIVE_LIBRARY_DATABASE_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static GLOBAL_APP_HANDLE: OnceLock<tauri::AppHandle> = OnceLock::new();
static LAST_WORKER_EVENT_AT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static LAST_BIND_EVENT_AT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

pub fn current_worker_epoch() -> u64 {
    WORKER_EPOCH.load(Ordering::SeqCst)
}

pub fn advance_worker_epoch() -> u64 {
    WORKER_EPOCH.fetch_add(1, Ordering::SeqCst) + 1
}

/// Records that automatic launch update check has been triggered for `db_path` in this session.
/// Returns `true` only the first time a given normalized bookshelf DB path is seen, so switching
/// to another bookshelf still runs its automatic update check.
pub fn try_mark_auto_update_check_started_for_db(db_path: &Path) -> bool {
    let key = crate::domain::normalize_path_key(db_path);
    if key.is_empty() {
        return false;
    }
    let slot = AUTO_CHECKED_DB_PATHS.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut guard) = slot.lock() {
        guard.insert(key)
    } else {
        false
    }
}

#[cfg(test)]
pub(crate) fn clear_auto_update_check_marks() {
    if let Some(slot) = AUTO_CHECKED_DB_PATHS.get() {
        if let Ok(mut guard) = slot.lock() {
            guard.clear();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaConWorkerEvent {
    pub kind: String,
    pub database_path: String,
    pub worker_epoch: u64,
    pub task_progress: Option<NativeTaskProgress>,
    pub update_check_progress: Option<NativeUpdateCheckProgress>,
    pub is_running: bool,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTaskProgress {
    pub task_id: i64,
    pub downloaded_pages: usize,
    pub total_pages: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeUpdateCheckProgress {
    pub checked_count: usize,
    pub total_count: usize,
    pub current_manga_name: String,
    pub new_chapters_found: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchResult {
    pub pid: u32,
}

pub fn set_app_handle(handle: tauri::AppHandle) {
    let _ = GLOBAL_APP_HANDLE.set(handle);
}

type WorkerOwner = (u64, String);

fn owner_matches(owner: Option<&WorkerOwner>, path: &Path, epoch: u64) -> bool {
    owner.is_some_and(|(generation, db)| {
        *generation == epoch && !db.is_empty() && *db == crate::domain::normalize_path_key(path)
    })
}

pub(crate) fn downloader_owns_db(path: &Path) -> bool {
    downloader_owner_slot().lock().is_ok_and(|owner| {
        owner_matches(owner.as_ref(), path, current_worker_epoch())
    })
}

pub(crate) fn checker_owns_db(path: &Path) -> bool {
    checker_owner_slot().lock().is_ok_and(|owner| {
        owner_matches(owner.as_ref(), path, current_worker_epoch())
    })
}

pub(crate) fn emit_downloader_event(kind: &str, throttled: bool) {
    let owner = downloader_owner_slot().lock().ok().and_then(|o| o.clone());
    emit_worker_event(owner, kind, throttled);
}

pub(crate) fn emit_checker_event(kind: &str, throttled: bool) {
    let owner = checker_owner_slot().lock().ok().and_then(|o| o.clone());
    emit_worker_event(owner, kind, throttled);
}

fn emit_worker_event(owner: Option<WorkerOwner>, kind: &str, throttled: bool) {
    use tauri::Emitter;
    let Some(app) = GLOBAL_APP_HANDLE.get() else {
        return;
    };
    // Use the owner captured at worker acquisition, never the current shelf as the source.
    let Some(active) = get_active_library_database_path() else {
        return;
    };
    if !owner_matches(owner.as_ref(), &active, current_worker_epoch()) {
        return;
    }
    let Some((worker_epoch, database_path)) = owner else {
        return;
    };
    if throttled {
        let slot = LAST_WORKER_EVENT_AT.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = slot.lock() {
            let now = Instant::now();
            if let Some(prev) = *guard {
                if now.duration_since(prev) < Duration::from_millis(200) {
                    return;
                }
            }
            *guard = Some(now);
        }
    }
    let downloading = downloader_owns_db(&active);
    let checking = checker_owns_db(&active);
    let payload = MangaConWorkerEvent {
        kind: kind.to_string(),
        database_path,
        worker_epoch,
        task_progress: downloading.then(get_native_task_progress).flatten(),
        update_check_progress: checking.then(get_native_update_check_progress).flatten(),
        is_running: downloading || checking,
        last_error: get_last_native_download_error(),
    };
    let _ = app.emit("mangacon-worker-event", payload);
}

pub fn emit_batch_bind_progress_event<T: Serialize + Clone>(payload: &T, throttled: bool) {
    use tauri::Emitter;
    let Some(app) = GLOBAL_APP_HANDLE.get() else {
        return;
    };
    if throttled {
        let slot = LAST_BIND_EVENT_AT.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = slot.lock() {
            let now = Instant::now();
            if let Some(prev) = *guard {
                if now.duration_since(prev) < Duration::from_millis(250) {
                    return;
                }
            }
            *guard = Some(now);
        }
    }
    let _ = app.emit("batch-bind-progress", payload.clone());
}

fn active_bookshelf_slot() -> &'static Mutex<Option<PathBuf>> {
    ACTIVE_BOOKSHELF_ROOT.get_or_init(|| Mutex::new(None))
}

fn active_extra_roots_slot() -> &'static Mutex<Vec<PathBuf>> {
    ACTIVE_EXTRA_BOOKSHELF_ROOTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn active_library_db_slot() -> &'static Mutex<Option<PathBuf>> {
    ACTIVE_LIBRARY_DATABASE_PATH.get_or_init(|| Mutex::new(None))
}

/// Infers the owning bookshelf root directory from a `manga-library.sqlite` path.
/// Handles both `<bookshelf>/manga-library.sqlite` and `<bookshelf>/.manga-library/manga-library.sqlite`.
pub fn infer_bookshelf_root_from_db_path(db_path: &Path) -> Option<PathBuf> {
    let parent = db_path.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    let is_meta_dir = parent
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(".manga-library"));
    if is_meta_dir {
        parent
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
    } else {
        Some(parent.to_path_buf())
    }
}

pub fn set_active_bookshelf_root(path: impl AsRef<Path>) {
    let p = path.as_ref();
    let trimmed = p.to_string_lossy();
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        return;
    }
    let next = PathBuf::from(trimmed);
    let mut switched = false;
    if let Ok(mut guard) = active_bookshelf_slot().lock() {
        switched = guard
            .as_deref()
            .is_some_and(|prev| !crate::domain::same_path(prev, &next));
        *guard = Some(next.clone());
    }
    if switched {
        advance_worker_epoch();
        stop_mangacon();
        reset_native_downloader_session_guards();
        set_last_native_download_error(None);
        if let Ok(mut db_guard) = active_library_db_slot().lock() {
            if db_guard
                .as_deref()
                .is_some_and(|db_p| !crate::domain::path_is_under(db_p, &next))
            {
                *db_guard = None;
            }
        }
        if let Ok(mut extras_guard) = active_extra_roots_slot().lock() {
            extras_guard.clear();
        }
        crate::mangacon::parser::invalidate_http_proxy_cache();
    }
}

pub fn set_active_extra_bookshelf_roots(roots: &[PathBuf]) {
    let cleaned: Vec<PathBuf> = roots
        .iter()
        .filter(|p| !p.to_string_lossy().trim().is_empty())
        .cloned()
        .collect();
    if let Ok(mut guard) = active_extra_roots_slot().lock() {
        *guard = cleaned;
    }
}

pub fn get_active_extra_bookshelf_roots() -> Vec<PathBuf> {
    active_extra_roots_slot()
        .lock()
        .ok()
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

pub fn get_active_bookshelf_root() -> Option<PathBuf> {
    active_bookshelf_slot()
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

pub fn set_active_library_database_path(path: impl AsRef<Path>) {
    let raw = path.as_ref().to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let next = PathBuf::from(trimmed);
    let mut switched = false;
    if let Ok(mut guard) = active_library_db_slot().lock() {
        switched = guard
            .as_deref()
            .is_some_and(|prev| !crate::domain::same_path(prev, &next));
        *guard = Some(next);
    }
    if switched {
        advance_worker_epoch();
        stop_mangacon();
        reset_native_downloader_session_guards();
        set_last_native_download_error(None);
        crate::mangacon::parser::invalidate_http_proxy_cache();
    }
}

pub fn get_active_library_database_path() -> Option<PathBuf> {
    active_library_db_slot()
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

fn progress_map_slot() -> &'static Mutex<HashMap<i64, NativeTaskProgress>> {
    NATIVE_TASK_PROGRESS_MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn last_progress_id_slot() -> &'static Mutex<Option<i64>> {
    LAST_TASK_PROGRESS_ID.get_or_init(|| Mutex::new(None))
}

fn downloader_owner_slot() -> &'static Mutex<Option<(u64, String)>> {
    ACTIVE_DOWNLOADER_OWNER.get_or_init(|| Mutex::new(None))
}

fn checker_owner_slot() -> &'static Mutex<Option<(u64, String)>> {
    ACTIVE_CHECKER_OWNER.get_or_init(|| Mutex::new(None))
}

fn update_check_progress_slot() -> &'static Mutex<Option<NativeUpdateCheckProgress>> {
    NATIVE_UPDATE_CHECK_PROGRESS.get_or_init(|| Mutex::new(None))
}

pub fn set_native_task_progress(task_id: i64, downloaded_pages: usize, total_pages: usize) {
    if let Ok(mut guard) = progress_map_slot().lock() {
        guard.insert(
            task_id,
            NativeTaskProgress {
                task_id,
                downloaded_pages,
                total_pages,
            },
        );
    }
    if let Ok(mut last) = last_progress_id_slot().lock() {
        *last = Some(task_id);
    }
    emit_downloader_event("task-progress", true);
}

pub fn remove_native_task_progress(task_id: i64) {
    if let Ok(mut guard) = progress_map_slot().lock() {
        guard.remove(&task_id);
        if let Ok(mut last) = last_progress_id_slot().lock() {
            if *last == Some(task_id) {
                *last = guard.keys().next().copied();
            }
        }
    }
}

pub fn clear_native_task_progress() {
    if let Ok(mut guard) = progress_map_slot().lock() {
        guard.clear();
    }
    if let Ok(mut last) = last_progress_id_slot().lock() {
        *last = None;
    }
}

pub fn get_native_task_progress_for(task_id: i64) -> Option<NativeTaskProgress> {
    progress_map_slot()
        .lock()
        .ok()
        .and_then(|guard| guard.get(&task_id).cloned())
}

pub fn get_all_native_task_progress() -> HashMap<i64, NativeTaskProgress> {
    progress_map_slot()
        .lock()
        .ok()
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

fn active_task_ids_slot() -> &'static Mutex<HashSet<i64>> {
    ACTIVE_NATIVE_TASK_IDS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn register_active_native_task(task_id: i64) {
    if let Ok(mut guard) = active_task_ids_slot().lock() {
        guard.insert(task_id);
    }
}

pub fn unregister_active_native_task(task_id: i64) {
    if let Ok(mut guard) = active_task_ids_slot().lock() {
        guard.remove(&task_id);
    }
    remove_native_task_progress(task_id);
}

pub fn get_active_native_task_ids() -> HashSet<i64> {
    active_task_ids_slot()
        .lock()
        .ok()
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

pub fn clear_active_native_tasks() {
    if let Ok(mut guard) = active_task_ids_slot().lock() {
        guard.clear();
    }
}

pub fn get_native_task_progress() -> Option<NativeTaskProgress> {
    let last_id = last_progress_id_slot().lock().ok().and_then(|g| *g);
    let guard = progress_map_slot().lock().ok()?;
    if let Some(id) = last_id {
        if let Some(p) = guard.get(&id) {
            return Some(p.clone());
        }
    }
    guard.values().next().cloned()
}

pub fn set_native_update_check_progress(
    checked_count: usize,
    total_count: usize,
    current_manga_name: String,
    new_chapters_found: usize,
) {
    if let Ok(mut guard) = update_check_progress_slot().lock() {
        *guard = Some(NativeUpdateCheckProgress {
            checked_count,
            total_count,
            current_manga_name,
            new_chapters_found,
        });
    }
    emit_checker_event("update-check-progress", true);
}

pub fn clear_native_update_check_progress() {
    if let Ok(mut guard) = update_check_progress_slot().lock() {
        *guard = None;
    }
}

pub fn get_native_update_check_progress() -> Option<NativeUpdateCheckProgress> {
    update_check_progress_slot()
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

fn last_download_error_slot() -> &'static Mutex<Option<String>> {
    NATIVE_LAST_DOWNLOAD_ERROR.get_or_init(|| Mutex::new(None))
}

pub fn set_last_native_download_error(message: Option<String>) {
    if let Ok(mut guard) = last_download_error_slot().lock() {
        *guard = message;
    }
}

pub fn get_last_native_download_error() -> Option<String> {
    last_download_error_slot()
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

fn tripped_sources_slot() -> &'static Mutex<HashSet<String>> {
    NATIVE_TRIPPED_SOURCES.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn add_tripped_download_source(source_key: &str) {
    let trimmed = source_key.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Ok(mut guard) = tripped_sources_slot().lock() {
        guard.insert(trimmed.to_string());
    }
}

pub fn remove_tripped_download_source(source_key: &str) {
    if let Ok(mut guard) = tripped_sources_slot().lock() {
        guard.remove(source_key.trim());
    }
}

pub fn clear_tripped_download_sources() {
    if let Ok(mut guard) = tripped_sources_slot().lock() {
        guard.clear();
    }
}

pub fn get_tripped_download_sources() -> HashSet<String> {
    tripped_sources_slot()
        .lock()
        .ok()
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

pub fn is_native_downloader_user_paused() -> bool {
    NATIVE_DOWNLOADER_USER_PAUSED.load(Ordering::SeqCst)
}

pub fn set_native_downloader_user_paused(paused: bool) {
    NATIVE_DOWNLOADER_USER_PAUSED.store(paused, Ordering::SeqCst);
}

pub fn reset_native_downloader_session_guards() {
    set_native_downloader_user_paused(false);
    clear_tripped_download_sources();
}

pub fn is_native_downloader_running() -> bool {
    NATIVE_DOWNLOADER_RUNNING.load(Ordering::SeqCst)
}

/// Atomically acquires the native downloader slot via CAS, binding it to the current worker
/// epoch and normalized `db_path`. NEVER clears `NATIVE_DOWNLOADER_STOP` on CAS failure, so a
/// slow stopping worker from a previous bookshelf can never be resurrected.
pub fn try_acquire_native_downloader_for_db(db_path: &Path) -> Option<u64> {
    if NATIVE_DOWNLOADER_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return None;
    }
    let epoch = current_worker_epoch();
    NATIVE_DOWNLOADER_STOP.store(false, Ordering::SeqCst);
    let norm_db = crate::domain::normalize_path_key(db_path);
    if let Ok(mut guard) = downloader_owner_slot().lock() {
        *guard = Some((epoch, norm_db));
    }
    Some(epoch)
}

/// Atomically acquires the native downloader slot via CAS without clearing `STOP` on failure.
pub fn try_acquire_native_downloader() -> bool {
    if NATIVE_DOWNLOADER_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return false;
    }
    let epoch = current_worker_epoch();
    NATIVE_DOWNLOADER_STOP.store(false, Ordering::SeqCst);
    if let Ok(mut guard) = downloader_owner_slot().lock() {
        *guard = Some((epoch, String::new()));
    }
    true
}

pub fn is_native_downloader_stopped_for_epoch(epoch: u64) -> bool {
    NATIVE_DOWNLOADER_STOP.load(Ordering::SeqCst) || current_worker_epoch() != epoch
}

pub fn release_native_downloader_for_epoch(epoch: u64) {
    release_downloader(Some(epoch));
}

pub fn release_native_downloader() {
    release_downloader(None);
}

fn release_downloader(epoch: Option<u64>) {
    let owner = {
        let Ok(mut guard) = downloader_owner_slot().lock() else { return };
        if epoch.is_some_and(|ep| guard.as_ref().map(|o| o.0) != Some(ep)) {
            return;
        }
        guard.take()
    };
    NATIVE_DOWNLOADER_STOP.store(false, Ordering::SeqCst);
    clear_active_native_tasks();
    clear_native_task_progress();
    NATIVE_DOWNLOADER_RUNNING.store(false, Ordering::SeqCst);
    emit_worker_event(owner, "downloader-finished", false);
}

pub fn request_stop_native_downloader() {
    if is_native_downloader_running() {
        NATIVE_DOWNLOADER_STOP.store(true, Ordering::SeqCst);
    }
    clear_native_task_progress();
}

pub fn is_native_downloader_stop_requested() -> bool {
    NATIVE_DOWNLOADER_STOP.load(Ordering::SeqCst)
}

pub fn is_native_update_checker_running() -> bool {
    NATIVE_UPDATE_CHECKER_RUNNING.load(Ordering::SeqCst)
}

pub fn try_acquire_native_update_checker_for_db(db_path: &Path) -> Option<u64> {
    if NATIVE_UPDATE_CHECKER_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return None;
    }
    let epoch = current_worker_epoch();
    NATIVE_UPDATE_CHECKER_STOP.store(false, Ordering::SeqCst);
    let norm_db = crate::domain::normalize_path_key(db_path);
    if let Ok(mut guard) = checker_owner_slot().lock() {
        *guard = Some((epoch, norm_db));
    }
    Some(epoch)
}

pub fn try_acquire_native_update_checker() -> bool {
    if NATIVE_UPDATE_CHECKER_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return false;
    }
    let epoch = current_worker_epoch();
    NATIVE_UPDATE_CHECKER_STOP.store(false, Ordering::SeqCst);
    if let Ok(mut guard) = checker_owner_slot().lock() {
        *guard = Some((epoch, String::new()));
    }
    true
}

pub fn is_native_update_checker_stopped_for_epoch(epoch: u64) -> bool {
    NATIVE_UPDATE_CHECKER_STOP.load(Ordering::SeqCst) || current_worker_epoch() != epoch
}

pub fn release_native_update_checker_for_epoch(epoch: u64) {
    release_checker(Some(epoch));
}

pub fn release_native_update_checker() {
    release_checker(None);
}

fn release_checker(epoch: Option<u64>) {
    let owner = {
        let Ok(mut guard) = checker_owner_slot().lock() else { return };
        if epoch.is_some_and(|ep| guard.as_ref().map(|o| o.0) != Some(ep)) {
            return;
        }
        guard.take()
    };
    NATIVE_UPDATE_CHECKER_STOP.store(false, Ordering::SeqCst);
    clear_native_update_check_progress();
    NATIVE_UPDATE_CHECKER_RUNNING.store(false, Ordering::SeqCst);
    emit_worker_event(owner, "update-check-finished", false);
}

pub fn request_stop_native_update_checker() {
    if is_native_update_checker_running() {
        NATIVE_UPDATE_CHECKER_STOP.store(true, Ordering::SeqCst);
    }
    clear_native_update_check_progress();
}

pub fn is_native_update_checker_stop_requested() -> bool {
    NATIVE_UPDATE_CHECKER_STOP.load(Ordering::SeqCst)
}

pub fn request_pending_update_check(pending: bool) {
    PENDING_UPDATE_CHECK_AFTER_DOWNLOAD.store(pending, Ordering::SeqCst);
}

pub fn take_pending_update_check() -> bool {
    PENDING_UPDATE_CHECK_AFTER_DOWNLOAD.swap(false, Ordering::SeqCst)
}

pub fn is_mangacon_running() -> bool {
    is_native_downloader_running() || is_native_update_checker_running()
}

pub fn stop_mangacon() {
    request_pending_update_check(false);
    request_stop_native_downloader();
    request_stop_native_update_checker();
    crate::mangacon::batch_bind::stop_batch_bind_scan();
}

pub fn stop_and_wait_native_workers(timeout: Duration) {
    advance_worker_epoch();
    stop_mangacon();
    let deadline = Instant::now() + timeout;
    while (is_mangacon_running() || crate::mangacon::batch_bind::is_batch_bind_running())
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_events_belong_to_the_acquired_database_and_generation() {
        let db_a = Path::new(r"E:\shelf_a\manga-library.sqlite");
        let db_b = Path::new(r"E:\shelf_b\manga-library.sqlite");
        let owner = (10, crate::domain::normalize_path_key(db_a));
        assert!(owner_matches(Some(&owner), db_a, 10));
        assert!(!owner_matches(Some(&owner), db_b, 10));
        assert!(!owner_matches(Some(&owner), db_a, 11));
        assert!(!owner_matches(None, db_a, 10));
    }

    #[test]
    fn try_acquire_and_release_native_downloader_never_resurrects_stopping_worker() {
        release_native_downloader();
        let db_a = Path::new(r"E:\shelf_a\manga-library.sqlite");
        let db_b = Path::new(r"E:\shelf_b\manga-library.sqlite");

        let ep1 = try_acquire_native_downloader_for_db(db_a).expect("first acquire");
        assert!(try_acquire_native_downloader_for_db(db_b).is_none());

        // Requesting stop then calling try_acquire MUST NOT clear STOP (prevents old-shelf resurrection!)
        request_stop_native_downloader();
        assert!(is_native_downloader_stop_requested());
        assert!(!try_acquire_native_downloader());
        assert!(
            is_native_downloader_stop_requested(),
            "failed CAS acquire must NOT clear STOP flag"
        );
        assert!(try_acquire_native_downloader_for_db(db_b).is_none());
        assert!(is_native_downloader_stop_requested());

        // Advancing epoch marks old epoch stopped immediately
        let ep2 = advance_worker_epoch();
        assert!(ep2 > ep1);
        assert!(is_native_downloader_stopped_for_epoch(ep1));

        release_native_downloader_for_epoch(ep1);
        assert!(!is_native_downloader_running());
        assert!(!is_native_downloader_stop_requested());

        // Now new bookshelf acquires cleanly under ep2
        let acquired = try_acquire_native_downloader_for_db(db_b).expect("acquire shelf B");
        assert_eq!(acquired, ep2);
        assert!(!is_native_downloader_stopped_for_epoch(acquired));
        release_native_downloader_for_epoch(acquired);
    }

    #[test]
    fn per_task_progress_map_isolates_concurrent_tasks_and_auto_check_tracks_per_db() {
        clear_native_task_progress();
        set_native_task_progress(101, 5, 20);
        set_native_task_progress(202, 12, 30);

        let all = get_all_native_task_progress();
        assert_eq!(all.get(&101).map(|p| p.downloaded_pages), Some(5));
        assert_eq!(all.get(&202).map(|p| p.downloaded_pages), Some(12));
        assert_eq!(
            get_native_task_progress_for(101).map(|p| p.total_pages),
            Some(20)
        );

        // Removing task 101 keeps task 202 intact
        remove_native_task_progress(101);
        assert!(get_native_task_progress_for(101).is_none());
        assert_eq!(
            get_native_task_progress_for(202).map(|p| p.downloaded_pages),
            Some(12)
        );
        clear_native_task_progress();

        // Auto-check per normalized DB path allows Shelf B to auto-check after Shelf A
        clear_auto_update_check_marks();
        let db_a = Path::new(r"E:\shelf_a\manga-library.sqlite");
        let db_b = Path::new(r"E:\shelf_b\manga-library.sqlite");
        assert!(try_mark_auto_update_check_started_for_db(db_a));
        assert!(!try_mark_auto_update_check_started_for_db(db_a));
        assert!(try_mark_auto_update_check_started_for_db(db_b));
        assert!(!try_mark_auto_update_check_started_for_db(db_b));
    }

    #[test]
    fn infer_bookshelf_root_handles_direct_and_meta_subdirectories() {
        assert_eq!(
            infer_bookshelf_root_from_db_path(Path::new(r"E:\书架\manga-library.sqlite")),
            Some(PathBuf::from(r"E:\书架"))
        );
        assert_eq!(
            infer_bookshelf_root_from_db_path(Path::new(
                r"E:\书架\.manga-library\manga-library.sqlite"
            )),
            Some(PathBuf::from(r"E:\书架"))
        );
    }
}
