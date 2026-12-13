//! Realtime filesystem watcher for primary and extra bookshelf roots.
//!
//! On Windows, uses zero-dependency `ReadDirectoryChangesW` with `OVERLAPPED` I/O and a manual-reset
//! shutdown event for zero-CPU idle watching and instant clean reconfiguration when bookshelf roots
//! change. Automatically falls back to a lightweight directory snapshot diff loop if a filesystem
//! (e.g. an exotic virtual/network mount) rejects `ReadDirectoryChangesW` or on non-Windows hosts.
//!
//! Raw filesystem events are filtered (ignoring `.manga-library`, `*.downloading`, `.tmp-*`,
//! `.sqlite*`, etc.) and debounced for `1500ms` before emitting `"library-fs-changed"`.

use crate::domain::normalize_path_key;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant, UNIX_EPOCH},
};

pub const LIBRARY_FS_CHANGED_EVENT: &str = "library-fs-changed";
pub const DEFAULT_DEBOUNCE_MS: u64 = 1_500;
const FALLBACK_POLL_INTERVAL_MS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryFsChangedPayload {
    pub changed_paths: Vec<String>,
}

/// Returns `true` for internal/transient paths that must never trigger a library refresh.
pub fn should_ignore_fs_event_path(relative_or_full_path: &str) -> bool {
    let trimmed = relative_or_full_path.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut saw_segment = false;
    for raw_seg in trimmed.split(['/', '\\']) {
        let seg = raw_seg.trim();
        if seg.is_empty() {
            continue;
        }
        saw_segment = true;
        let lower = seg.to_ascii_lowercase();
        if lower == ".manga-library"
            || lower == ".mangacon-companion"
            || lower == ".dedup_trash"
            || lower == "dedup-trash"
            || lower == "comicinfo.xml"
            || lower == "desktop.ini"
            || lower == "thumbs.db"
            || lower.starts_with(".tmp-")
            || lower.ends_with(".downloading")
            || lower.contains(".cbz.tmp")
            || lower.contains(".companion-backup-")
            || lower.ends_with(".tmp")
            || lower.ends_with("-wal")
            || lower.ends_with("-shm")
            || lower.contains(".sqlite")
        {
            return true;
        }
    }
    !saw_segment
}

/// Maps a relative change path inside `root` to the top-level affected comic directory/archive
/// path under `root`, or `None` if the event should be ignored.
pub fn normalize_changed_comic_path(root: &Path, rel_path: &str) -> Option<String> {
    if should_ignore_fs_event_path(rel_path) {
        return None;
    }
    let first_seg = rel_path
        .split(['/', '\\'])
        .map(str::trim)
        .find(|seg| !seg.is_empty())?;
    if first_seg.starts_with('.') {
        return None;
    }
    Some(root.join(first_seg).to_string_lossy().into_owned())
}

struct RootWatcherHandle {
    stop_flag: Arc<AtomicBool>,
    #[cfg(windows)]
    stop_event: usize,
    join_handle: Option<JoinHandle<()>>,
}

impl RootWatcherHandle {
    fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        if self.stop_event != 0 {
            // SAFETY: `stop_event` is a valid Win32 manual-reset event HANDLE owned until Drop/join.
            unsafe {
                windows_sys::Win32::System::Threading::SetEvent(
                    self.stop_event as windows_sys::Win32::Foundation::HANDLE,
                );
            }
        }
    }

    fn stop_and_join(mut self) {
        self.signal_stop();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
        #[cfg(windows)]
        if self.stop_event != 0 {
            // SAFETY: Watcher thread has finished and no longer references `stop_event`.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(
                    self.stop_event as windows_sys::Win32::Foundation::HANDLE,
                );
            }
            self.stop_event = 0;
        }
    }
}

impl Drop for RootWatcherHandle {
    fn drop(&mut self) {
        self.signal_stop();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
        #[cfg(windows)]
        if self.stop_event != 0 {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(
                    self.stop_event as windows_sys::Win32::Foundation::HANDLE,
                );
            }
            self.stop_event = 0;
        }
    }
}

struct WatcherInner {
    primary_root: Option<PathBuf>,
    extra_roots: Vec<PathBuf>,
    watched_keys: Vec<String>,
    root_handles: Vec<RootWatcherHandle>,
    debounce_tx: Option<mpsc::Sender<String>>,
    debounce_stop: Option<Arc<AtomicBool>>,
    debounce_join: Option<JoinHandle<()>>,
}

pub struct LibraryFsWatcher {
    debounce_ms: u64,
    on_emit: Arc<dyn Fn(LibraryFsChangedPayload) + Send + Sync>,
    inner: Mutex<WatcherInner>,
}

impl LibraryFsWatcher {
    pub fn new(on_emit: impl Fn(LibraryFsChangedPayload) + Send + Sync + 'static) -> Self {
        Self::with_debounce_ms(DEFAULT_DEBOUNCE_MS, on_emit)
    }

    pub fn with_debounce_ms(
        debounce_ms: u64,
        on_emit: impl Fn(LibraryFsChangedPayload) + Send + Sync + 'static,
    ) -> Self {
        Self {
            debounce_ms: debounce_ms.max(20),
            on_emit: Arc::new(on_emit),
            inner: Mutex::new(WatcherInner {
                primary_root: None,
                extra_roots: Vec::new(),
                watched_keys: Vec::new(),
                root_handles: Vec::new(),
                debounce_tx: None,
                debounce_stop: None,
                debounce_join: None,
            }),
        }
    }

    /// Updates the watched primary bookshelf root while preserving already-registered extra roots
    /// when the primary root itself hasn't changed.
    pub fn set_primary_root(&self, primary_root: PathBuf) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let next_key = normalize_path_key(&primary_root);
        if next_key.is_empty() {
            return;
        }
        let changed_primary = guard
            .primary_root
            .as_ref()
            .is_some_and(|existing| normalize_path_key(existing) != next_key);
        guard.primary_root = Some(primary_root);
        if changed_primary {
            guard.extra_roots.clear();
        }
        self.reconcile_locked(&mut guard);
    }

    /// Sets the exact watched primary root + extra roots (used on scan / sync / settings updates).
    pub fn set_roots(&self, primary_root: PathBuf, extra_roots: &[PathBuf]) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let next_key = normalize_path_key(&primary_root);
        guard.primary_root = (!next_key.is_empty()).then_some(primary_root);
        guard.extra_roots = extra_roots
            .iter()
            .filter(|p| !p.as_os_str().is_empty())
            .cloned()
            .collect();
        self.reconcile_locked(&mut guard);
    }

    /// Registers an additional root (e.g. when the frontend authorizes an extra bookshelf root
    /// at startup before the first explicit scan). Skips paths already covered by an existing root.
    pub fn add_extra_root(&self, root: PathBuf) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let key = normalize_path_key(&root);
        if key.is_empty() || !root.is_dir() {
            return;
        }
        if guard
            .primary_root
            .as_ref()
            .is_some_and(|p| crate::domain::path_is_under(&root, p))
        {
            return;
        }
        if guard
            .extra_roots
            .iter()
            .any(|p| crate::domain::path_is_under(&root, p))
        {
            return;
        }
        guard.extra_roots.push(root);
        self.reconcile_locked(&mut guard);
    }

    pub fn watched_roots_count(&self) -> usize {
        self.inner
            .lock()
            .map(|guard| guard.watched_keys.len())
            .unwrap_or(0)
    }

    pub fn stop(&self) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        stop_inner_threads(&mut guard);
        guard.watched_keys.clear();
    }

    fn reconcile_locked(&self, guard: &mut WatcherInner) {
        let mut desired_roots: Vec<PathBuf> = Vec::new();
        let mut desired_keys: Vec<String> = Vec::new();
        let mut seen = BTreeSet::new();

        for candidate in guard
            .primary_root
            .iter()
            .chain(guard.extra_roots.iter())
        {
            if !candidate.is_dir() {
                continue;
            }
            let key = normalize_path_key(candidate);
            if !key.is_empty() && seen.insert(key.clone()) {
                desired_keys.push(key);
                desired_roots.push(candidate.clone());
            }
        }

        if desired_keys == guard.watched_keys {
            return;
        }

        stop_inner_threads(guard);
        guard.watched_keys = desired_keys;

        if desired_roots.is_empty() {
            return;
        }

        let (tx, rx) = mpsc::channel::<String>();
        let debounce_stop = Arc::new(AtomicBool::new(false));
        let debounce_join = spawn_debouncer_thread(
            rx,
            Duration::from_millis(self.debounce_ms),
            debounce_stop.clone(),
            self.on_emit.clone(),
        );

        let mut handles = Vec::with_capacity(desired_roots.len());
        for root in desired_roots {
            handles.push(spawn_root_watcher_thread(root, tx.clone()));
        }

        guard.debounce_tx = Some(tx);
        guard.debounce_stop = Some(debounce_stop);
        guard.debounce_join = Some(debounce_join);
        guard.root_handles = handles;
    }
}

impl Drop for LibraryFsWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn stop_inner_threads(guard: &mut WatcherInner) {
    // Signal all root watchers first so they stop concurrently instead of waiting serially
    for handle in &guard.root_handles {
        handle.signal_stop();
    }
    for handle in guard.root_handles.drain(..) {
        handle.stop_and_join();
    }
    if let Some(stop_flag) = guard.debounce_stop.take() {
        stop_flag.store(true, Ordering::SeqCst);
    }
    guard.debounce_tx.take();
    if let Some(join) = guard.debounce_join.take() {
        let _ = join.join();
    }
}

fn spawn_debouncer_thread(
    rx: mpsc::Receiver<String>,
    debounce_window: Duration,
    stop_flag: Arc<AtomicBool>,
    on_emit: Arc<dyn Fn(LibraryFsChangedPayload) + Send + Sync>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut pending: BTreeSet<String> = BTreeSet::new();
        let mut deadline: Option<Instant> = None;

        loop {
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            let wait_timeout = match deadline {
                Some(due) => due.saturating_duration_since(Instant::now()),
                None => Duration::from_millis(250),
            };
            match rx.recv_timeout(wait_timeout) {
                Ok(changed_path) => {
                    pending.insert(changed_path);
                    deadline = Some(Instant::now() + debounce_window);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(due) = deadline {
                        if Instant::now() >= due && !pending.is_empty() {
                            let batch: Vec<String> = std::mem::take(&mut pending).into_iter().collect();
                            deadline = None;
                            if !stop_flag.load(Ordering::SeqCst) {
                                on_emit(LibraryFsChangedPayload {
                                    changed_paths: batch,
                                });
                            }
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break;
                }
            }
        }
    })
}

fn spawn_root_watcher_thread(root: PathBuf, tx: mpsc::Sender<String>) -> RootWatcherHandle {
    let stop_flag = Arc::new(AtomicBool::new(false));

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CreateEventW;
        let stop_event =
            unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) } as usize;
        let thread_stop = stop_flag.clone();
        let join_handle = std::thread::spawn(move || {
            let ran_native = watch_root_windows(&root, &tx, &thread_stop, stop_event);
            if !ran_native && !thread_stop.load(Ordering::SeqCst) {
                watch_root_polling_fallback(&root, &tx, &thread_stop);
            }
        });
        RootWatcherHandle {
            stop_flag,
            stop_event,
            join_handle: Some(join_handle),
        }
    }

    #[cfg(not(windows))]
    {
        let thread_stop = stop_flag.clone();
        let join_handle = std::thread::spawn(move || {
            watch_root_polling_fallback(&root, &tx, &thread_stop);
        });
        RootWatcherHandle {
            stop_flag,
            join_handle: Some(join_handle),
        }
    }
}

#[cfg(windows)]
fn watch_root_windows(
    root: &Path,
    tx: &mpsc::Sender<String>,
    stop_flag: &AtomicBool,
    stop_event_raw: usize,
) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, GetLastError, ERROR_IO_PENDING, FALSE, HANDLE, INVALID_HANDLE_VALUE,
            TRUE, WAIT_OBJECT_0,
        },
        Storage::FileSystem::{
            CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
            FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
            FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_NOTIFY_INFORMATION,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Threading::{CreateEventW, ResetEvent, WaitForMultipleObjects, INFINITE},
        },
    };

    if stop_event_raw == 0 {
        return false;
    }
    let stop_event = stop_event_raw as HANDLE;

    let wide_path: Vec<u16> = root
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let dir_handle = unsafe {
        CreateFileW(
            wide_path.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            std::ptr::null_mut(),
        )
    };
    if dir_handle == INVALID_HANDLE_VALUE || dir_handle.is_null() {
        return false;
    }

    let io_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if io_event.is_null() {
        unsafe { CloseHandle(dir_handle) };
        return false;
    }

    // 4-byte aligned 64 KB buffer for `FILE_NOTIFY_INFORMATION` records
    let mut buffer = vec![0u32; 16 * 1024];
    let buffer_bytes = (buffer.len() * std::mem::size_of::<u32>()) as u32;
    let notify_filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_SIZE;

    let mut native_worked = false;

    while !stop_flag.load(Ordering::SeqCst) {
        unsafe { ResetEvent(io_event) };
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = io_event;
        let mut bytes_returned: u32 = 0;

        let ok = unsafe {
            ReadDirectoryChangesW(
                dir_handle,
                buffer.as_mut_ptr().cast(),
                buffer_bytes,
                TRUE,
                notify_filter,
                &mut bytes_returned,
                &mut overlapped,
                None,
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                break;
            }
        }
        native_worked = true;

        let handles = [stop_event, io_event];
        let wait_result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, INFINITE) };
        if wait_result == WAIT_OBJECT_0 || stop_flag.load(Ordering::SeqCst) {
            unsafe {
                CancelIoEx(dir_handle, &overlapped);
                let mut dummy: u32 = 0;
                // Synchronously drain the cancelled IRP before `overlapped` / `buffer` drop
                // or `io_event` / `dir_handle` are closed to avoid kernel write-after-free.
                let _ = GetOverlappedResult(dir_handle, &overlapped, &mut dummy, TRUE);
            }
            break;
        }
        if wait_result != WAIT_OBJECT_0 + 1 {
            unsafe {
                CancelIoEx(dir_handle, &overlapped);
                let mut dummy: u32 = 0;
                let _ = GetOverlappedResult(dir_handle, &overlapped, &mut dummy, TRUE);
            }
            break;
        }

        let mut transferred: u32 = 0;
        let got = unsafe { GetOverlappedResult(dir_handle, &overlapped, &mut transferred, TRUE) };
        if got == 0 {
            break;
        }
        if transferred == 0 {
            // Buffer overflow during huge burst -> notify root so frontend runs incremental scan
            let _ = tx.send(root.to_string_lossy().into_owned());
            continue;
        }

        let byte_slice = unsafe {
            std::slice::from_raw_parts(
                buffer.as_ptr() as *const u8,
                (transferred as usize).min(buffer_bytes as usize),
            )
        };
        let mut offset = 0usize;
        let header_size = std::mem::size_of::<FILE_NOTIFY_INFORMATION>();
        while offset + header_size <= byte_slice.len() {
            let info_ptr = unsafe {
                byte_slice
                    .as_ptr()
                    .add(offset)
                    .cast::<FILE_NOTIFY_INFORMATION>()
            };
            let next_offset = unsafe { (*info_ptr).NextEntryOffset } as usize;
            let name_bytes_len = unsafe { (*info_ptr).FileNameLength } as usize;
            let name_start = offset + 12; // offsetof(FILE_NOTIFY_INFORMATION, FileName)
            let name_end = name_start.saturating_add(name_bytes_len);
            if name_end <= byte_slice.len() && name_bytes_len >= 2 {
                let u16_count = name_bytes_len / 2;
                let mut wide_chars = Vec::with_capacity(u16_count);
                for pair in byte_slice[name_start..name_start + u16_count * 2].chunks_exact(2) {
                    wide_chars.push(u16::from_le_bytes([pair[0], pair[1]]));
                }
                let rel_path = String::from_utf16_lossy(&wide_chars);
                if let Some(changed) = normalize_changed_comic_path(root, &rel_path) {
                    if tx.send(changed).is_err() {
                        unsafe {
                            CloseHandle(io_event);
                            CloseHandle(dir_handle);
                        }
                        return true;
                    }
                }
            }
            if next_offset == 0 {
                break;
            }
            offset = offset.saturating_add(next_offset);
        }
    }

    unsafe {
        CloseHandle(io_event);
        CloseHandle(dir_handle);
    }
    native_worked
}

fn watch_root_polling_fallback(root: &Path, tx: &mpsc::Sender<String>, stop_flag: &AtomicBool) {
    let mut prev = snapshot_root_top_entries(root);
    let step = Duration::from_millis(200);
    let ticks_per_poll = (FALLBACK_POLL_INTERVAL_MS / 200).max(1);

    while !stop_flag.load(Ordering::SeqCst) {
        for _ in 0..ticks_per_poll {
            if stop_flag.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(step);
        }
        let next = snapshot_root_top_entries(root);
        let mut changed = Vec::new();
        for (name, sig) in &next {
            if prev.get(name) != Some(sig) {
                changed.push(root.join(name).to_string_lossy().into_owned());
            }
        }
        for name in prev.keys() {
            if !next.contains_key(name) {
                changed.push(root.join(name).to_string_lossy().into_owned());
            }
        }
        prev = next;
        for path in changed {
            if tx.send(path).is_err() {
                return;
            }
        }
    }
}

fn snapshot_root_top_entries(root: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return map;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || should_ignore_fs_event_path(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let child_sig = if meta.is_dir() {
            format!("d|{mtime}")
        } else {
            format!("f|{}|{mtime}", meta.len())
        };
        map.insert(name, child_sig);
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;

    #[test]
    fn ignores_internal_and_transient_paths_while_keeping_comic_changes() {
        assert!(should_ignore_fs_event_path(".manga-library\\covers\\abc.jpg"));
        assert!(should_ignore_fs_event_path("孤独摇滚\\ComicInfo.xml"));
        assert!(should_ignore_fs_event_path("ComicInfo.xml"));
        assert!(should_ignore_fs_event_path("孤独摇滚\\第01话.downloading\\001.jpg"));
        assert!(should_ignore_fs_event_path("孤独摇滚\\.tmp-1234\\001.jpg"));
        assert!(should_ignore_fs_event_path("manga-library.sqlite"));
        assert!(should_ignore_fs_event_path("manga-library.sqlite-wal"));
        assert!(should_ignore_fs_event_path("manga-library.sqlite-shm"));
        assert!(should_ignore_fs_event_path("MangaCon.dat-wal"));
        assert!(should_ignore_fs_event_path("MangaCon.dat-shm"));
        assert!(should_ignore_fs_event_path("manga-library.companion-backup-20261206.sqlite"));
        assert!(should_ignore_fs_event_path("dedup-trash\\孤独摇滚\\第01话"));
        assert!(should_ignore_fs_event_path(".dedup_trash\\孤独摇滚\\第01话"));
        assert!(should_ignore_fs_event_path("孤独摇滚\\第01话.cbz.tmp"));
        assert!(should_ignore_fs_event_path("孤独摇滚\\第01话.cbz.tmp-1-2"));

        assert!(!should_ignore_fs_event_path("孤独摇滚\\第01卷\\第01话\\001.jpg"));
        assert!(!should_ignore_fs_event_path("葬送的芙莉莲.cbz"));

        let root = Path::new(r"E:\书架");
        assert_eq!(
            normalize_changed_comic_path(root, r"孤独摇滚\第01卷\第01话\001.jpg").as_deref(),
            Some(r"E:\书架\孤独摇滚")
        );
        assert_eq!(
            normalize_changed_comic_path(root, r"孤独摇滚\ComicInfo.xml"),
            None
        );
        assert_eq!(
            normalize_changed_comic_path(root, r"葬送的芙莉莲.cbz").as_deref(),
            Some(r"E:\书架\葬送的芙莉莲.cbz")
        );
        assert_eq!(
            normalize_changed_comic_path(root, r".manga-library\covers\a.jpg"),
            None
        );
    }

    #[test]
    fn fallback_polling_uses_30s_interval_and_lightweight_top_level_mtime_probe() {
        assert_eq!(FALLBACK_POLL_INTERVAL_MS, 30_000);
        let temp = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(temp.path().join("孤独摇滚").join("第01话")).expect("mkdir comic");
        fs::write(temp.path().join("葬送的芙莉莲.cbz"), b"zip").expect("write cbz");
        fs::write(temp.path().join("ComicInfo.xml"), b"<ComicInfo/>").expect("write xml");
        fs::create_dir_all(temp.path().join("dedup-trash").join("old")).expect("mkdir trash");
        fs::create_dir_all(temp.path().join(".manga-library")).expect("mkdir internal");

        let snap = snapshot_root_top_entries(temp.path());
        assert_eq!(snap.len(), 2);
        assert!(snap.get("孤独摇滚").is_some_and(|sig| sig.starts_with("d|")));
        assert!(snap
            .get("葬送的芙莉莲.cbz")
            .is_some_and(|sig| sig.starts_with("f|3|")));
        assert!(!snap.contains_key("ComicInfo.xml"));
        assert!(!snap.contains_key("dedup-trash"));
        assert!(!snap.contains_key(".manga-library"));
    }

    #[test]
    fn watches_roots_debounces_burst_and_hot_reloads_on_root_switch() {
        let temp1 = tempfile::tempdir().expect("temp1");
        let temp2 = tempfile::tempdir().expect("temp2");

        // Pre-create existing comic folder before starting watcher so creating a `.downloading`
        // staging subfolder inside it tests filtering without emitting a new-comic dir creation.
        fs::create_dir_all(temp1.path().join("孤独摇滚")).expect("seed existing comic dir");

        let (tx, rx) = mpsc::channel::<LibraryFsChangedPayload>();
        let watcher = LibraryFsWatcher::with_debounce_ms(120, move |payload| {
            let _ = tx.send(payload);
        });
        watcher.set_roots(temp1.path().to_path_buf(), &[]);
        assert_eq!(watcher.watched_roots_count(), 1);

        // Give OS watcher thread a brief moment to register directory handle
        std::thread::sleep(Duration::from_millis(80));

        // Ignored internal/downloading files MUST NOT emit
        let ignored_dir = temp1.path().join(".manga-library").join("covers");
        fs::create_dir_all(&ignored_dir).expect("mkdir ignored");
        fs::write(ignored_dir.join("x.jpg"), b"abc").expect("write ignored");
        let downloading_dir = temp1.path().join("孤独摇滚").join("第02话.downloading");
        fs::create_dir_all(&downloading_dir).expect("mkdir downloading");
        fs::write(downloading_dir.join("001.jpg"), b"img").expect("write downloading");

        assert!(
            rx.recv_timeout(Duration::from_millis(260)).is_err(),
            "ignored .manga-library and .downloading writes should not emit events"
        );

        // Burst of real nested changes inside temp1 should coalesce into 1 debounced event
        let chapter_dir = temp1.path().join("迷宫饭").join("第01卷").join("第01话");
        fs::create_dir_all(&chapter_dir).expect("mkdir chapter");
        fs::write(chapter_dir.join("001.jpg"), b"p1").expect("p1");
        fs::write(chapter_dir.join("002.jpg"), b"p2").expect("p2");

        let first_event = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("should emit debounced change for temp1");
        assert!(
            first_event
                .changed_paths
                .iter()
                .any(|p| p.contains("迷宫饭")),
            "expected 迷宫饭 in {:?}",
            first_event.changed_paths
        );

        // Hot-reload watcher to temp2 (switching bookshelf root)
        watcher.set_roots(temp2.path().to_path_buf(), &[]);
        assert_eq!(watcher.watched_roots_count(), 1);
        std::thread::sleep(Duration::from_millis(80));
        // Drain any trailing event from temp1
        while rx.try_recv().is_ok() {}

        let new_comic = temp2.path().join("葬送的芙莉莲");
        fs::create_dir_all(&new_comic).expect("mkdir temp2 comic");
        fs::write(new_comic.join("001.png"), b"img").expect("write temp2");

        let second_event = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("should emit change for hot-reloaded temp2");
        assert!(
            second_event
                .changed_paths
                .iter()
                .any(|p| p.contains("葬送的芙莉莲")),
            "expected 葬送的芙莉莲 in {:?}",
            second_event.changed_paths
        );

        watcher.stop();
        assert_eq!(watcher.watched_roots_count(), 0);
    }

    #[test]
    fn rapid_root_switches_drain_cancelled_overlapped_io_cleanly() {
        let temp1 = tempfile::tempdir().expect("temp1");
        let temp2 = tempfile::tempdir().expect("temp2");
        let p1 = temp1.path().to_path_buf();
        let p2 = temp2.path().to_path_buf();

        let watcher = LibraryFsWatcher::with_debounce_ms(50, |_payload| {});
        let writer_stop = Arc::new(AtomicBool::new(false));
        let writer_stop_clone = Arc::clone(&writer_stop);
        let wp1 = p1.clone();
        let wp2 = p2.clone();
        let writer = std::thread::spawn(move || {
            let mut idx = 0usize;
            while !writer_stop_clone.load(Ordering::SeqCst) {
                let target = if idx.is_multiple_of(2) { &wp1 } else { &wp2 };
                let dir = target.join(format!("书{idx}"));
                let _ = fs::create_dir_all(&dir);
                let _ = fs::write(dir.join("001.jpg"), b"x");
                idx += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
        });

        for i in 0usize..15 {
            let next = if i.is_multiple_of(2) {
                p1.clone()
            } else {
                p2.clone()
            };
            watcher.set_roots(next, &[]);
            std::thread::sleep(Duration::from_millis(12));
        }

        watcher.stop();
        assert_eq!(watcher.watched_roots_count(), 0);
        writer_stop.store(true, Ordering::SeqCst);
        let _ = writer.join();
    }
}
