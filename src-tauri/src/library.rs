use crate::{
    bookshelf::{
        cheap_signature, digest_v2, extract_cache_stats, find_first_image_page_in,
        is_archive_file, is_valid_comic_archive_file, is_valid_zip_archive_content, is_zip_archive,
        list_cover_candidates,
        manga_directory_fingerprint, prune_extract_cache, scan_bookshelf, scan_comic_chapters,
        scan_comic_chapters_reusing,
    },
    config::resolve_database_path,
    cover::cover_or_source,
    db::{delete_comic_on, LibraryDatabase, ScannedComicCommit, UnifiedDbPool},
    domain::{
        local_comic_id, normalize_path_key, path_is_under, same_path, strip_windows_verbatim_path,
        CacheStats, Chapter, Comic, DatabaseStorageStats, DeleteLibraryComicResult, FitMode,
        LibraryDelta, LoadLibraryResult, PackCbzReport, ReadMode, ReadingDirection, ScanFailure,
        ScanLibraryResult, ScanProgress, ScanStatus, SeriesStatus, WebpSlimProgress,
        WebpSlimReport, RECYCLE_BIN_UNAVAILABLE_PREFIX,
    },
    mangacon::database::{
        active_downloading_targets, cancel_mangacon_tasks, cleanup_removed_tracking_artifacts,
        collect_mangacon_sync_candidates, remove_mangacon_comic_tracking,
        remove_mangacon_comic_tracking_on_tx, resolve_effective_download_folder,
        resolve_mangacon_database_path_for_library, sync_mangacon_metadata_to_library,
    },
};
use anyhow::Result;
use std::{
    collections::{HashMap, HashSet},
    io::{BufWriter, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering as AtomicOrdering},
};

const SCAN_BATCH_COMMIT_SIZE: usize = 100;
static SLIM_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
thread_local! {
    static TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_SIMULATE_RECYCLE_BIN_DESTRUCTIVE_ERR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

enum PreparedScanOutcome {
    Commit(Box<ScannedComicCommit>),
    Unchanged {
        cheap_upgrade: Option<(String, String)>,
        fingerprint_upgrade: Option<(String, String)>,
    },
    SkippedEmpty,
}

struct ExistingComicIndex {
    by_local_path: HashMap<String, usize>,
    by_id: HashMap<String, usize>,
    by_location_unlinked: HashMap<String, usize>,
    by_name_unlinked: HashMap<String, usize>,
}

impl ExistingComicIndex {
    fn build(existing: &[Comic]) -> Self {
        let mut by_local_path = HashMap::with_capacity(existing.len());
        let mut by_id = HashMap::with_capacity(existing.len());
        let mut by_location_unlinked = HashMap::new();
        let mut by_name_unlinked = HashMap::new();

        for (idx, comic) in existing.iter().enumerate() {
            by_id.entry(comic.id.clone()).or_insert(idx);
            if let Some(ref local_path) = comic.local_path {
                let key = normalize_path_key(local_path);
                if !key.is_empty() {
                    by_local_path.entry(key).or_insert(idx);
                }
            } else {
                if !comic.location.trim().is_empty() {
                    let norm_loc = normalize_title(&comic.location);
                    if !norm_loc.is_empty() {
                        by_location_unlinked.entry(norm_loc).or_insert(idx);
                    }
                }
                if !comic.name.trim().is_empty() {
                    let norm_name = normalize_title(&comic.name);
                    if !norm_name.is_empty() {
                        by_name_unlinked.entry(norm_name).or_insert(idx);
                    }
                }
            }
        }

        Self {
            by_local_path,
            by_id,
            by_location_unlinked,
            by_name_unlinked,
        }
    }

    fn find(&self, existing: &[Comic], local: &crate::domain::LocalManga) -> Option<usize> {
        let dir_key = normalize_path_key(&local.directory);
        if let Some(&idx) = self.by_local_path.get(&dir_key) {
            return Some(idx);
        }
        let expected_id = local_comic_id(&local.directory);
        if let Some(&idx) = self.by_id.get(&expected_id) {
            let comic = &existing[idx];
            if comic.local_path.is_none()
                || comic
                    .local_path
                    .as_ref()
                    .is_some_and(|path| same_path(path, &local.directory))
            {
                return Some(idx);
            }
        }
        if !local.title.trim().is_empty() {
            let norm_title = normalize_title(&local.title);
            if !norm_title.is_empty() {
                if let Some(&idx) = self.by_location_unlinked.get(&norm_title) {
                    return Some(idx);
                }
                if let Some(&idx) = self.by_name_unlinked.get(&norm_title) {
                    return Some(idx);
                }
            }
        }
        None
    }
}

enum ShelfUpdateMode {
    Baseline,
    TrackNewFolders { is_new_book: bool },
}

pub fn load_library(
    bookshelf_root: impl AsRef<Path>,
    database_path: Option<impl AsRef<Path>>,
) -> Result<LoadLibraryResult> {
    let bookshelf_root = bookshelf_root.as_ref().to_path_buf();
    let database_path = resolve_database_path(
        &bookshelf_root,
        database_path.as_ref().map(|path| path.as_ref()),
    );
    if !database_path.exists() {
        return Ok(LoadLibraryResult {
            database_path: path_display(&database_path),
            bookshelf_root: path_display(&bookshelf_root),
            comics: Vec::new(),
            baseline_completed: false,
        });
    }
    let pool = UnifiedDbPool::for_db_path(&database_path);
    pool.ensure_migrated()?;
    try_sync_mangacon_metadata(None, &database_path);
    let (comics, baseline_completed) = pool.with_reader(|db| {
        Ok((db.list_comics()?, db.baseline_completed_at()?.is_some()))
    })?;
    Ok(LoadLibraryResult {
        database_path: path_display(&database_path),
        bookshelf_root: path_display(&bookshelf_root),
        comics,
        baseline_completed,
    })
}

pub(crate) fn try_sync_mangacon_metadata(mangacon_db: Option<&Path>, library_db: &Path) {
    if !library_db.is_file() {
        return;
    }
    let mc_path = mangacon_db.unwrap_or(library_db);
    if mc_path.is_file() {
        let _ = sync_mangacon_metadata_to_library(mc_path, library_db);
    }
}

pub fn scan_library(
    bookshelf_root: impl AsRef<Path>,
    database_path: Option<impl AsRef<Path>>,
) -> Result<ScanLibraryResult> {
    scan_library_with_progress(bookshelf_root, database_path, &[] as &[&Path], |_| true)
}

pub fn scan_library_with_progress(
    bookshelf_root: impl AsRef<Path>,
    database_path: Option<impl AsRef<Path>>,
    extra_roots: &[impl AsRef<Path>],
    mut on_progress: impl FnMut(&ScanProgress) -> bool,
) -> Result<ScanLibraryResult> {
    let bookshelf_root = bookshelf_root.as_ref().to_path_buf();
    ensure_root_online(&bookshelf_root)?;
    let database_path = resolve_database_path(
        &bookshelf_root,
        database_path.as_ref().map(|path| path.as_ref()),
    );
    let extra_owned: Vec<PathBuf> = extra_roots
        .iter()
        .map(|path| path.as_ref().to_path_buf())
        .collect();
    let pool = UnifiedDbPool::for_db_path(&database_path);
    pool.ensure_migrated()?;

    let (already_baselined, existing, signatures, scan_stamp) = pool.with_reader(|db| {
        Ok((
            db.baseline_completed_at()?.is_some(),
            db.list_comics()?,
            db.comic_signatures()?,
            db.now_stamp(),
        ))
    })?;
    let shelf_mode = |is_new_book: bool| {
        if already_baselined {
            ShelfUpdateMode::TrackNewFolders { is_new_book }
        } else {
            ShelfUpdateMode::Baseline
        }
    };
    let existing_index_map = ExistingComicIndex::build(&existing);
    let mut locals = scan_bookshelf(&bookshelf_root)?;
    let mut failed_items = Vec::new();
    let mut online_roots = vec![bookshelf_root.as_path()];
    for extra in &extra_owned {
        match ensure_root_online(extra).and_then(|_| scan_bookshelf(extra)) {
            Ok(items) => {
                locals.extend(items);
                online_roots.push(extra.as_path());
            }
            Err(error) => failed_items.push(ScanFailure {
                title: path_display(extra),
                error: format!("附加书架无法读取，保留原有索引。{error}"),
            }),
        }
    }
    let mut matched_ids = HashSet::new();
    let mut added = 0;
    let mut updated = 0;
    let mut unchanged = 0;
    let mut failed = failed_items.len();
    let all_roots_online = failed == 0;
    let mut cancelled = false;
    let total = locals.len();

    let mut pending_commits: Vec<ScannedComicCommit> = Vec::with_capacity(SCAN_BATCH_COMMIT_SIZE);
    let mut pending_cheap_upgrades: Vec<(String, String)> = Vec::new();
    let mut pending_fp_upgrades: Vec<(String, String)> = Vec::new();

    for (index, local) in locals.iter().enumerate() {
        let progress = ScanProgress {
            scanned: index,
            total,
            current_title: local.title.clone(),
        };
        if !on_progress(&progress) {
            cancelled = true;
            break;
        }

        let result = (|| -> Result<(bool, PreparedScanOutcome)> {
            let Some(existing_idx) = existing_index_map.find(&existing, local) else {
                let mut comic =
                    Comic::from_local_directory(local.title.clone(), local.directory.clone());
                let outcome = prepare_local_scan(
                    &pool,
                    &mut comic,
                    local,
                    None,
                    None,
                    None,
                    &bookshelf_root,
                    &extra_owned,
                    shelf_mode(true),
                    &scan_stamp,
                )?;
                return Ok((true, outcome));
            };

            let cached_comic = &existing[existing_idx];
            matched_ids.insert(cached_comic.id.clone());
            let (previous_fingerprint, stored_cheap) = signatures
                .get(&cached_comic.id)
                .map(|(fp, cheap)| (fp.as_deref(), cheap.as_deref()))
                .unwrap_or((None, None));

            // Zero-SQL hot-scan fast path: check cheap_signature BEFORE touching SQLite (`db.get_comic`)!
            let cheap_raw = if local.cheap_signature.is_empty() {
                cheap_signature(&local.directory)?
            } else {
                local.cheap_signature.clone()
            };
            let cheap_digest = digest_v2(&cheap_raw);
            let same_directory = cached_comic
                .local_path
                .as_ref()
                .is_some_and(|path| same_path(path, &local.directory));
            let cheap_matches = stored_cheap == Some(cheap_digest.as_str())
                || stored_cheap == Some(cheap_raw.as_str());
            if same_directory
                && cheap_matches
                && previous_fingerprint.is_some()
                && cached_comic.scan_status == ScanStatus::Matched
                && cached_comic.chapter_count > 0
            {
                let cheap_upgrade = (stored_cheap != Some(cheap_digest.as_str()))
                    .then(|| (cached_comic.id.clone(), cheap_digest));
                return Ok((
                    false,
                    PreparedScanOutcome::Unchanged {
                        cheap_upgrade,
                        fingerprint_upgrade: None,
                    },
                ));
            }

            // Directory actually changed or lacks baseline signature -> refresh latest DB row and scan
            let mut comic = pool
                .with_reader(|db| db.get_comic(&cached_comic.id))?
                .unwrap_or_else(|| cached_comic.clone());
            let outcome = prepare_local_scan(
                &pool,
                &mut comic,
                local,
                Some((cheap_raw, cheap_digest)),
                previous_fingerprint,
                stored_cheap,
                &bookshelf_root,
                &extra_owned,
                shelf_mode(false),
                &scan_stamp,
            )?;
            Ok((false, outcome))
        })();

        match result {
            Ok((_, PreparedScanOutcome::SkippedEmpty)) => {}
            Ok((is_new, PreparedScanOutcome::Commit(mut commit))) => {
                commit.expected_existing = !is_new;
                if is_new {
                    added += 1;
                } else {
                    updated += 1;
                }
                pending_commits.push(*commit);
                if pending_commits.len() >= SCAN_BATCH_COMMIT_SIZE {
                    flush_scanned_commits_batch(
                        &pool,
                        &mut pending_commits,
                        &mut failed,
                        &mut failed_items,
                    );
                }
            }
            Ok((
                _,
                PreparedScanOutcome::Unchanged {
                    cheap_upgrade,
                    fingerprint_upgrade,
                },
            )) => {
                unchanged += 1;
                if let Some(pair) = cheap_upgrade {
                    pending_cheap_upgrades.push(pair);
                }
                if let Some(pair) = fingerprint_upgrade {
                    pending_fp_upgrades.push(pair);
                }
            }
            Err(error) => {
                failed += 1;
                failed_items.push(ScanFailure {
                    title: local.title.clone(),
                    error: error.to_string(),
                });
            }
        }
    }

    flush_scanned_commits_batch(&pool, &mut pending_commits, &mut failed, &mut failed_items);
    if !pending_cheap_upgrades.is_empty() || !pending_fp_upgrades.is_empty() {
        let _ = pool.with_writer(|db| {
            if !pending_cheap_upgrades.is_empty() {
                let _ = db.update_cheap_signatures_batch(&pending_cheap_upgrades);
            }
            for (comic_id, fp) in &pending_fp_upgrades {
                let _ = db.update_local_fingerprint_for_comic(comic_id, Some(fp));
            }
            Ok(())
        });
    }

    let mut missing = 0;
    if !cancelled {
        let mut missing_commits = Vec::new();
        for comic in &existing {
            if matched_ids.contains(&comic.id) || comic.scan_status != ScanStatus::Matched {
                continue;
            }
            if !comic.local_path.as_deref().is_some_and(|p| confirmed_missing(p, &online_roots)) {
                continue;
            }
            let mut missing_comic = comic.clone();
            missing_comic.local_path = None;
            missing_comic.chapter_count = 0;
            missing_comic.image_count = 0;
            missing_comic.latest_chapter_title = None;
            missing_comic.scan_status = ScanStatus::Missing;
            missing_commits.push(ScannedComicCommit {
                expected_existing: true,
                original_cover: comic.cover_path.clone(),
                comic: missing_comic,
                chapters: None,
                fingerprint: None,
                cheap_signature: None,
            });
            if missing_commits.len() >= SCAN_BATCH_COMMIT_SIZE {
                let batch_len = missing_commits.len();
                let before_failed = failed;
                flush_scanned_commits_batch(
                    &pool,
                    &mut missing_commits,
                    &mut failed,
                    &mut failed_items,
                );
                missing += batch_len.saturating_sub(failed - before_failed);
            }
        }
        if !missing_commits.is_empty() {
            let batch_len = missing_commits.len();
            let before_failed = failed;
            flush_scanned_commits_batch(&pool, &mut missing_commits, &mut failed, &mut failed_items);
            missing += batch_len.saturating_sub(failed - before_failed);
        }
    }

    let _ = on_progress(&ScanProgress {
        scanned: added + updated,
        total,
        current_title: String::new(),
    });

    let established_baseline = !cancelled && all_roots_online && !already_baselined;
    if established_baseline {
        pool.with_writer(|db| {
            let stamp = db.now_stamp();
            db.set_baseline_completed_at(&stamp)?;
            db.clear_shelf_updates()?;
            Ok(())
        })?;
    }
    try_sync_mangacon_metadata(None, &database_path);
    if added > 0 || updated > 0 || missing > 0 || established_baseline {
        pool.notify_write_committed();
    }

    Ok(ScanLibraryResult {
        scanned: locals.len(),
        added,
        updated,
        unchanged,
        missing,
        failed,
        failed_items,
        database_path: path_display(&database_path),
        bookshelf_root: path_display(&bookshelf_root),
        comics: pool.with_reader(|db| db.list_comics())?,
        baseline_completed: already_baselined || established_baseline,
        established_baseline,
    })
}

pub(crate) fn ensure_root_online(root: &Path) -> Result<()> {
    std::fs::read_dir(root)
        .map(|_| ())
        .map_err(|e| anyhow::anyhow!("无法访问书架 {}，请检查磁盘连接后重试。{e}", root.display()))
}

// An inaccessible directory, detached root or unreadable archive is not a deletion.
fn confirmed_missing(path: &Path, roots: &[&Path]) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    roots.iter().any(|root| same_path(parent, root))
        && matches!(path.try_exists(), Ok(false))
        && ensure_root_online(parent).is_ok()
}

pub fn sync_targeted_library_with_progress(
    bookshelf_root: impl AsRef<Path>,
    database_path: Option<impl AsRef<Path>>,
    extra_roots: &[impl AsRef<Path>],
    mangacon_database_path: Option<impl AsRef<Path>>,
    explicit_locations: &[String],
    on_progress: impl FnMut(&ScanProgress) -> bool,
) -> Result<ScanLibraryResult> {
    sync_targeted_inner(
        bookshelf_root,
        database_path,
        extra_roots,
        mangacon_database_path,
        explicit_locations,
        on_progress,
        None,
    )
}

fn sync_targeted_inner(
    bookshelf_root: impl AsRef<Path>,
    database_path: Option<impl AsRef<Path>>,
    extra_roots: &[impl AsRef<Path>],
    mangacon_database_path: Option<impl AsRef<Path>>,
    explicit_locations: &[String],
    mut on_progress: impl FnMut(&ScanProgress) -> bool,
    subset: Option<(&[Comic], ResolvedTargetLocals)>,
) -> Result<ScanLibraryResult> {
    let bookshelf_root = bookshelf_root.as_ref().to_path_buf();
    ensure_root_online(&bookshelf_root)?;
    let database_path = resolve_database_path(
        &bookshelf_root,
        database_path.as_ref().map(|path| path.as_ref()),
    );
    let extra_owned: Vec<PathBuf> = extra_roots
        .iter()
        .map(|path| path.as_ref().to_path_buf())
        .collect();
    let pool = UnifiedDbPool::for_db_path(&database_path);
    pool.ensure_migrated()?;

    let scoped = subset.is_some();
    let (already_baselined, existing) = match &subset {
        Some((books, _)) => (true, books.to_vec()),
        None => {
            pool.with_reader(|db| Ok((db.baseline_completed_at()?.is_some(), db.list_comics()?)))?
        }
    };
    if !already_baselined || (!scoped && existing.is_empty()) {
        return scan_library_with_progress(
            &bookshelf_root,
            Some(&database_path),
            &extra_owned,
            on_progress,
        );
    }

    let mut target_locations = std::collections::BTreeSet::new();
    for loc in explicit_locations {
        let trimmed = loc.trim();
        if !trimmed.is_empty() {
            target_locations.insert(trimmed.to_string());
        }
    }

    let mc_path_explicit = mangacon_database_path.map(|path| path.as_ref().to_path_buf());
    if target_locations.is_empty() || mc_path_explicit.is_some() {
        let mc_path = mc_path_explicit
            .clone()
            .unwrap_or_else(|| database_path.clone());
        let plan = collect_mangacon_sync_candidates(
            Some(mc_path.as_path()),
            &database_path,
            &bookshelf_root,
        )?;
        target_locations.extend(plan.changed_locations);
    }

    if target_locations.is_empty() {
        try_sync_mangacon_metadata(mc_path_explicit.as_deref(), &database_path);
        return Ok(ScanLibraryResult {
            scanned: 0,
            added: 0,
            updated: 0,
            unchanged: existing.len(),
            missing: 0,
            failed: 0,
            failed_items: Vec::new(),
            database_path: path_display(&database_path),
            bookshelf_root: path_display(&bookshelf_root),
            comics: pool.with_reader(|db| db.list_comics())?,
            baseline_completed: true,
            established_baseline: false,
        });
    }

    let resolved = match subset {
        Some((_, resolved)) => resolved,
        None => resolve_target_locals_detailed(&bookshelf_root, &extra_owned, &target_locations)?,
    };
    if resolved.needs_full_scan {
        return scan_library_with_progress(
            &bookshelf_root,
            Some(&database_path),
            &extra_owned,
            on_progress,
        );
    }

    let target_locals = resolved.locals;
    let missing_targets = resolved.missing_targets;

    if target_locals.is_empty() && missing_targets.is_empty() {
        try_sync_mangacon_metadata(mc_path_explicit.as_deref(), &database_path);
        return Ok(ScanLibraryResult {
            scanned: 0,
            added: 0,
            updated: 0,
            unchanged: existing.len(),
            missing: 0,
            failed: 0,
            failed_items: Vec::new(),
            database_path: path_display(&database_path),
            bookshelf_root: path_display(&bookshelf_root),
            comics: pool.with_reader(|db| db.list_comics())?,
            baseline_completed: true,
            established_baseline: false,
        });
    }

    let existing_index_map = ExistingComicIndex::build(&existing);
    let (signatures, scan_stamp) = pool.with_reader(|db| {
        let signatures = if scoped {
            let mut signatures = HashMap::new();
            for book in &existing {
                signatures.insert(
                    book.id.clone(),
                    (
                        db.local_fingerprint_for_comic(&book.id)?,
                        db.cheap_signature_for_comic(&book.id)?,
                    ),
                );
            }
            signatures
        } else {
            db.comic_signatures()?
        };
        Ok((signatures, db.now_stamp()))
    })?;
    let mut added = 0;
    let mut updated = 0;
    let mut missing = 0;
    let mut unchanged = existing.len().saturating_sub(target_locals.len());
    let mut failed = 0;
    let mut failed_items = Vec::new();
    let total = target_locals.len();
    let mut pending_commits: Vec<ScannedComicCommit> = Vec::with_capacity(SCAN_BATCH_COMMIT_SIZE);
    let mut pending_cheap_upgrades: Vec<(String, String)> = Vec::new();
    let mut pending_fp_upgrades: Vec<(String, String)> = Vec::new();
    let mut touched_ids: HashSet<String> = HashSet::new();

    for (index, local) in target_locals.iter().enumerate() {
        let progress = ScanProgress {
            scanned: index,
            total,
            current_title: local.title.clone(),
        };
        if !on_progress(&progress) {
            break;
        }

        let result = (|| -> Result<(bool, PreparedScanOutcome)> {
            let Some(existing_idx) = existing_index_map.find(&existing, local) else {
                let mut comic =
                    Comic::from_local_directory(local.title.clone(), local.directory.clone());
                let outcome = prepare_local_scan(
                    &pool,
                    &mut comic,
                    local,
                    None,
                    None,
                    None,
                    &bookshelf_root,
                    &extra_owned,
                    ShelfUpdateMode::TrackNewFolders { is_new_book: true },
                    &scan_stamp,
                )?;
                return Ok((true, outcome));
            };

            let cached_comic = &existing[existing_idx];
            let (previous_fingerprint, stored_cheap) = signatures
                .get(&cached_comic.id)
                .map(|(fp, cheap)| (fp.as_deref(), cheap.as_deref()))
                .unwrap_or((None, None));

            let cheap_raw = if local.cheap_signature.is_empty() {
                cheap_signature(&local.directory)?
            } else {
                local.cheap_signature.clone()
            };
            let cheap_digest = digest_v2(&cheap_raw);
            let same_directory = cached_comic
                .local_path
                .as_ref()
                .is_some_and(|path| same_path(path, &local.directory));
            let cheap_matches = stored_cheap == Some(cheap_digest.as_str())
                || stored_cheap == Some(cheap_raw.as_str());
            if same_directory
                && cheap_matches
                && previous_fingerprint.is_some()
                && cached_comic.scan_status == ScanStatus::Matched
                && cached_comic.chapter_count > 0
            {
                let cheap_upgrade = (stored_cheap != Some(cheap_digest.as_str()))
                    .then(|| (cached_comic.id.clone(), cheap_digest));
                return Ok((
                    false,
                    PreparedScanOutcome::Unchanged {
                        cheap_upgrade,
                        fingerprint_upgrade: None,
                    },
                ));
            }

            let mut comic = pool
                .with_reader(|db| db.get_comic(&cached_comic.id))?
                .unwrap_or_else(|| cached_comic.clone());
            let outcome = prepare_local_scan(
                &pool,
                &mut comic,
                local,
                Some((cheap_raw, cheap_digest)),
                previous_fingerprint,
                stored_cheap,
                &bookshelf_root,
                &extra_owned,
                ShelfUpdateMode::TrackNewFolders { is_new_book: false },
                &scan_stamp,
            )?;
            Ok((false, outcome))
        })();

        match result {
            Ok((_, PreparedScanOutcome::SkippedEmpty)) => {}
            Ok((is_new, PreparedScanOutcome::Commit(mut commit))) => {
                commit.expected_existing = !is_new;
                if is_new {
                    added += 1;
                } else {
                    updated += 1;
                }
                touched_ids.insert(commit.comic.id.clone());
                pending_commits.push(*commit);
                if pending_commits.len() >= SCAN_BATCH_COMMIT_SIZE {
                    flush_scanned_commits_batch(
                        &pool,
                        &mut pending_commits,
                        &mut failed,
                        &mut failed_items,
                    );
                }
            }
            Ok((
                _,
                PreparedScanOutcome::Unchanged {
                    cheap_upgrade,
                    fingerprint_upgrade,
                },
            )) => {
                unchanged += 1;
                if let Some(pair) = cheap_upgrade {
                    pending_cheap_upgrades.push(pair);
                }
                if let Some(pair) = fingerprint_upgrade {
                    pending_fp_upgrades.push(pair);
                }
            }
            Err(error) => {
                failed += 1;
                failed_items.push(ScanFailure {
                    title: local.title.clone(),
                    error: error.to_string(),
                });
            }
        }
    }

    // Mark disappeared targeted comics as `Missing` when their local directory/archive vanished
    if !missing_targets.is_empty() {
        let roots: Vec<_> = std::iter::once(bookshelf_root.as_path())
            .chain(extra_owned.iter().map(PathBuf::as_path))
            .collect();
        let missing_path_keys: HashSet<String> = missing_targets
            .iter()
            .map(|p| normalize_path_key(Path::new(p)))
            .filter(|k| !k.is_empty())
            .collect();
        let missing_names: HashSet<String> = missing_targets
            .iter()
            .filter_map(|p| {
                let path = Path::new(p);
                path.file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .flat_map(|name| {
                let stem = Path::new(&name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(normalize_title)
                    .unwrap_or_default();
                let full = normalize_title(&name);
                [full, stem]
            })
            .filter(|s| !s.is_empty())
            .collect();

        for comic in &existing {
            if touched_ids.contains(&comic.id)
                || comic.scan_status == ScanStatus::Imported
                || comic.scan_status == ScanStatus::Missing
            {
                continue;
            }
            let Some(ref lp) = comic.local_path else {
                continue;
            };
            if !confirmed_missing(lp, &roots) {
                continue;
            }
            let lp_key = normalize_path_key(lp);
            let loc_norm = normalize_title(&comic.location);
            let matched_missing = missing_path_keys.contains(&lp_key)
                || (!loc_norm.is_empty() && missing_names.contains(&loc_norm));
            if !matched_missing {
                continue;
            }
            let mut missing_comic = comic.clone();
            missing_comic.local_path = None;
            missing_comic.chapter_count = 0;
            missing_comic.image_count = 0;
            missing_comic.latest_chapter_title = None;
            missing_comic.scan_status = ScanStatus::Missing;
            touched_ids.insert(missing_comic.id.clone());
            pending_commits.push(ScannedComicCommit {
                expected_existing: true,
                original_cover: comic.cover_path.clone(),
                comic: missing_comic,
                chapters: None,
                fingerprint: None,
                cheap_signature: None,
            });
            missing += 1;
            unchanged = unchanged.saturating_sub(1);
        }
    }

    flush_scanned_commits_batch(&pool, &mut pending_commits, &mut failed, &mut failed_items);
    if !pending_cheap_upgrades.is_empty() || !pending_fp_upgrades.is_empty() {
        let _ = pool.with_writer(|db| {
            if !pending_cheap_upgrades.is_empty() {
                let _ = db.update_cheap_signatures_batch(&pending_cheap_upgrades);
            }
            for (comic_id, fp) in &pending_fp_upgrades {
                let _ = db.update_local_fingerprint_for_comic(comic_id, Some(fp));
            }
            Ok(())
        });
    }

    let _ = on_progress(&ScanProgress {
        scanned: added + updated,
        total,
        current_title: String::new(),
    });
    if !scoped {
        try_sync_mangacon_metadata(mc_path_explicit.as_deref(), &database_path);
    }
    if added > 0 || updated > 0 || missing > 0 {
        pool.notify_write_committed();
    }

    Ok(ScanLibraryResult {
        scanned: target_locals.len(),
        added,
        updated,
        unchanged,
        missing,
        failed,
        failed_items,
        database_path: path_display(&database_path),
        bookshelf_root: path_display(&bookshelf_root),
        comics: if scoped {
            touched_ids.extend(existing.into_iter().map(|book| book.id));
            let mut ids: Vec<_> = touched_ids.into_iter().collect();
            ids.sort();
            pool.with_reader(|db| db.get_comics_by_ids(&ids))?
        } else {
            pool.with_reader(|db| db.list_comics())?
        },
        baseline_completed: true,
        established_baseline: false,
    })
}

/// Targeted incremental sync returning only the changed/added/missing comics (`LibraryDelta`)
/// so the frontend can merge patches by `id` without invalidating unchanged object references.
pub fn sync_targeted_library_delta(
    bookshelf_root: impl AsRef<Path>,
    database_path: Option<impl AsRef<Path>>,
    extra_roots: &[impl AsRef<Path>],
    mangacon_database_path: Option<impl AsRef<Path>>,
    explicit_locations: &[String],
    on_progress: impl FnMut(&ScanProgress) -> bool,
) -> Result<LibraryDelta> {
    let bookshelf_root = bookshelf_root.as_ref().to_path_buf();
    ensure_root_online(&bookshelf_root)?;
    let database_path = resolve_database_path(
        &bookshelf_root,
        database_path.as_ref().map(|path| path.as_ref()),
    );
    let pool = UnifiedDbPool::for_db_path(&database_path);
    pool.ensure_migrated()?;
    let mut resolved = None;
    if mangacon_database_path.is_none()
        && !explicit_locations.is_empty()
        && explicit_locations
            .iter()
            .all(|p| Path::new(p.trim()).is_absolute())
        && pool.with_reader(|db| Ok(db.baseline_completed_at()?.is_some()))?
    {
        let extras: Vec<_> = extra_roots
            .iter()
            .map(|p| p.as_ref().to_path_buf())
            .collect();
        let locations = explicit_locations.iter().cloned().collect();
        let targets = resolve_target_locals_detailed(&bookshelf_root, &extras, &locations)?;
        if !targets.needs_full_scan {
            if targets.locals.is_empty() && targets.missing_targets.is_empty() {
                return Ok(LibraryDelta::default());
            }
            resolved = Some(targets);
        }
    }
    let before = pool.with_reader(|db| match &resolved {
        Some(targets) => {
            let paths: Vec<_> = targets
                .locals
                .iter()
                .map(|l| l.directory.as_path())
                .chain(targets.missing_targets.iter().map(Path::new))
                .collect();
            db.comics_for_local_changes(&paths)
        }
        None => db.list_comics(),
    })?;
    let result = sync_targeted_inner(
        &bookshelf_root,
        Some(&database_path),
        extra_roots,
        mangacon_database_path,
        explicit_locations,
        on_progress,
        resolved.map(|targets| (before.as_slice(), targets)),
    )?;

    let before_map: HashMap<_, _> = before.into_iter().map(|c| (c.id.clone(), c)).collect();
    let mut after_ids: HashSet<String> = HashSet::with_capacity(result.comics.len());
    let mut upserted: Vec<Comic> = Vec::new();
    for comic in result.comics {
        after_ids.insert(comic.id.clone());
        match before_map.get(&comic.id) {
            Some(prev) if prev == &comic => {}
            _ => upserted.push(comic),
        }
    }
    let deleted_ids: Vec<String> = before_map
        .keys()
        .filter(|id| !after_ids.contains(*id))
        .cloned()
        .collect();

    Ok(LibraryDelta {
        failed_items: result.failed_items,
        upserted,
        deleted_ids,
        scanned: result.scanned,
        updated: result.added + result.updated,
        missing: result.missing,
    })
}

struct ResolvedTargetLocals {
    needs_full_scan: bool,
    locals: Vec<crate::domain::LocalManga>,
    missing_targets: Vec<String>,
}

fn build_local_manga_for_entry(path: &Path) -> Option<crate::domain::LocalManga> {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())?;
    if file_name.starts_with('.') || crate::bookshelf::is_transient_dir_name(&file_name) {
        return None;
    }
    if path.is_dir() {
        return Some(crate::domain::LocalManga {
            cheap_signature: String::new(),
            title: file_name,
            directory: path.to_path_buf(),
            chapter_count: 0,
            image_count: 0,
        });
    }
    if path.is_file() && is_archive_file(path) {
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(file_name);
        return Some(crate::domain::LocalManga {
            cheap_signature: String::new(),
            title,
            directory: path.to_path_buf(),
            chapter_count: 0,
            image_count: 0,
        });
    }
    None
}

fn resolve_top_level_path_under_root(target: &Path, root: &Path) -> Option<PathBuf> {
    if same_path(target, root) || !path_is_under(target, root) {
        return None;
    }
    let norm_root = normalize_path_key(root);
    let norm_target = normalize_path_key(target);
    let rel = norm_target
        .strip_prefix(&format!("{norm_root}/"))
        .unwrap_or("");
    let first_seg = rel.split('/').find(|s| !s.is_empty())?;
    // Recover original casing from `target` if possible via strip_prefix
    if let Ok(rel_path) = target.strip_prefix(root) {
        if let Some(first_comp) = rel_path.components().next() {
            return Some(root.join(first_comp.as_os_str()));
        }
    }
    Some(root.join(first_seg))
}

fn resolve_target_locals_detailed(
    bookshelf_root: &Path,
    extra_roots: &[PathBuf],
    target_locations: &std::collections::BTreeSet<String>,
) -> Result<ResolvedTargetLocals> {
    let all_roots: Vec<&Path> = std::iter::once(bookshelf_root)
        .chain(extra_roots.iter().map(PathBuf::as_path))
        .filter(|r| !r.as_os_str().is_empty())
        .collect();

    let mut direct_locals: Vec<crate::domain::LocalManga> =
        Vec::with_capacity(target_locations.len());
    let mut unresolved: Vec<String> = Vec::new();
    let mut missing_targets: Vec<String> = Vec::new();

    for loc in target_locations {
        let trimmed = loc.trim();
        if trimmed.is_empty() {
            continue;
        }
        let loc_path = Path::new(trimmed);
        // Defect #1 guard: Watcher 64KB overflow emits root itself (or `.`) -> fallback full incremental scan!
        if trimmed == "."
            || all_roots.iter().any(|root| same_path(loc_path, root))
        {
            return Ok(ResolvedTargetLocals {
                needs_full_scan: true,
                locals: Vec::new(),
                missing_targets: Vec::new(),
            });
        }

        // Full path under one of the authorized roots (e.g., from LibraryFsWatcher)
        if loc_path.is_absolute() {
            if let Some(top_level) = all_roots
                .iter()
                .find_map(|root| resolve_top_level_path_under_root(loc_path, root))
            {
                if all_roots.iter().any(|root| same_path(&top_level, root)) {
                    return Ok(ResolvedTargetLocals {
                        needs_full_scan: true,
                        locals: Vec::new(),
                        missing_targets: Vec::new(),
                    });
                }
                if let Some(local) = build_local_manga_for_entry(&top_level) {
                    if !direct_locals
                        .iter()
                        .any(|existing| same_path(&existing.directory, &local.directory))
                    {
                        direct_locals.push(local);
                    }
                } else if !top_level.exists() {
                    missing_targets.push(top_level.to_string_lossy().into_owned());
                }
            }
            continue;
        }

        // Relative comic folder or single-file archive name under any root
        let mut found = false;
        for root in &all_roots {
            let candidate = root.join(trimmed);
            if same_path(&candidate, root) {
                return Ok(ResolvedTargetLocals {
                    needs_full_scan: true,
                    locals: Vec::new(),
                    missing_targets: Vec::new(),
                });
            }
            if let Some(local) = build_local_manga_for_entry(&candidate) {
                if !direct_locals
                    .iter()
                    .any(|existing| same_path(&existing.directory, &local.directory))
                {
                    direct_locals.push(local);
                }
                found = true;
            }
        }
        if !found {
            unresolved.push(trimmed.to_string());
        }
    }

    if !unresolved.is_empty() {
        let unresolved_set: HashSet<String> = unresolved.iter().cloned().collect();
        let unresolved_norm: HashSet<String> =
            unresolved.iter().map(|s| normalize_title(s)).collect();
        let mut matched_unresolved_norms: HashSet<String> = HashSet::new();

        for root in &all_roots {
            let Ok(entries) = std::fs::read_dir(root) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(local) = build_local_manga_for_entry(&path) else {
                    continue;
                };
                let raw_name = entry.file_name().to_string_lossy().trim().to_string();
                let title_norm = normalize_title(&local.title);
                let name_norm = normalize_title(&raw_name);
                if unresolved_set.contains(&local.title)
                    || unresolved_set.contains(&raw_name)
                    || unresolved_norm.contains(&title_norm)
                    || unresolved_norm.contains(&name_norm)
                {
                    matched_unresolved_norms.insert(title_norm);
                    matched_unresolved_norms.insert(name_norm);
                    if !direct_locals
                        .iter()
                        .any(|existing| same_path(&existing.directory, &local.directory))
                    {
                        direct_locals.push(local);
                    }
                }
            }
        }

        for item in unresolved {
            let norm = normalize_title(&item);
            if !matched_unresolved_norms.contains(&norm) {
                missing_targets.push(item);
            }
        }
    }

    direct_locals.sort_by(|a, b| a.title.cmp(&b.title));
    Ok(ResolvedTargetLocals {
        needs_full_scan: false,
        locals: direct_locals,
        missing_targets,
    })
}

pub fn scan_chapters_with_progress(
    comic_id: &str,
    comic_directory: impl AsRef<Path>,
    database_path: Option<impl AsRef<Path>>,
) -> Result<Vec<Chapter>> {
    load_or_scan_chapters(comic_id, comic_directory, database_path, true)
}

pub fn load_or_scan_chapters(
    comic_id: &str,
    comic_directory: impl AsRef<Path>,
    database_path: Option<impl AsRef<Path>>,
    force: bool,
) -> Result<Vec<Chapter>> {
    let comic_directory = comic_directory.as_ref();
    let Some(database_path) = database_path else {
        return scan_comic_chapters(comic_id, comic_directory);
    };
    let database_path = database_path.as_ref();
    if database_path.as_os_str().is_empty() {
        return scan_comic_chapters(comic_id, comic_directory);
    }

    let pool = UnifiedDbPool::for_db_path(database_path);
    pool.ensure_migrated()?;
    let (comic_record, stored_fp, baseline_done) = pool.with_reader(|db| {
        Ok((
            db.get_comic(comic_id)?,
            db.local_fingerprint_for_comic(comic_id)?,
            db.baseline_completed_at()?.is_some(),
        ))
    })?;
    if !force {
        if let Some(stored_fp) = stored_fp {
            let current = manga_directory_fingerprint(comic_directory)?;
            if stored_fp == current {
                let mut stored = pool.with_reader(|db| db.list_chapters_for_comic(comic_id))?;
                if !stored.is_empty() {
                    if let Some(ref comic) = comic_record {
                        if backfill_updated_chapters_from_note(
                            &mut stored,
                            comic.shelf_update_note.as_deref(),
                            comic.last_read_chapter_id.as_deref(),
                        ) {
                            return pool.with_writer(|db| {
                                db.commit_chapter_scan(comic_id, &stored, None)
                            });
                        }
                    }
                    return Ok(stored);
                }
            }
        }
    }

    let stored = pool.with_reader(|db| db.list_chapters_for_comic(comic_id))?;
    let reuse = if force { Vec::new() } else { stored.clone() };
    let mut chapters = scan_comic_chapters_reusing(comic_id, comic_directory, &reuse)?;
    merge_chapter_progress(&mut chapters, &stored);
    if !stored.is_empty() && baseline_done {
        let _ = mark_and_count_new_chapter_folders(&stored, &mut chapters, stored.len());
    }
    let stored_had_updated_flags = stored.iter().any(|chapter| chapter.is_updated);
    if let Some(ref comic) = comic_record {
        if !stored_had_updated_flags {
            let _ = backfill_updated_chapters_from_note(
                &mut chapters,
                comic.shelf_update_note.as_deref(),
                comic.last_read_chapter_id.as_deref(),
            );
        }
    }
    let fingerprint = manga_directory_fingerprint(comic_directory).ok();
    pool.with_writer(|db| db.commit_chapter_scan(comic_id, &chapters, fingerprint.as_deref()))
}

pub fn save_read_progress(
    database_path: impl AsRef<Path>,
    comic_id: &str,
    chapter_id: &str,
    page: u32,
) -> Result<Option<Comic>> {
    UnifiedDbPool::for_db_path(database_path)
        .with_writer(|db| db.save_read_progress(comic_id, chapter_id, page))
}

pub fn mark_chapters_read_up_to(
    database_path: impl AsRef<Path>,
    comic_id: &str,
    chapter_id: &str,
) -> Result<Option<Comic>> {
    UnifiedDbPool::for_db_path(database_path)
        .with_writer(|db| db.mark_chapters_read_up_to(comic_id, chapter_id))
}

pub fn update_comic_metadata(
    database_path: impl AsRef<Path>,
    comic_id: &str,
    name: Option<String>,
    author: Option<String>,
    tags: Option<Vec<String>>,
) -> Result<Option<Comic>> {
    UnifiedDbPool::for_db_path(database_path).with_writer(|db| {
        db.update_comic_metadata(
            comic_id,
            name.as_deref(),
            author.as_deref(),
            tags.as_deref(),
        )
    })
}

pub fn update_comic_metadata_with_status(
    database_path: impl AsRef<Path>,
    comic_id: &str,
    name: Option<String>,
    author: Option<String>,
    tags: Option<Vec<String>>,
    series_status: Option<Option<SeriesStatus>>,
) -> Result<Option<Comic>> {
    UnifiedDbPool::for_db_path(database_path).with_writer(|db| {
        db.update_comic_metadata_with_status(
            comic_id,
            name.as_deref(),
            author.as_deref(),
            tags.as_deref(),
            series_status,
        )
    })
}

pub fn set_comic_favorite(
    database_path: impl AsRef<Path>,
    comic_id: &str,
    favorited: bool,
) -> Result<Option<Comic>> {
    UnifiedDbPool::for_db_path(database_path)
        .with_writer(|db| db.set_comic_favorite(comic_id, favorited))
}

pub fn set_reader_prefs(
    database_path: impl AsRef<Path>,
    comic_id: &str,
    reading_direction: ReadingDirection,
    fit_mode: FitMode,
    read_mode: ReadMode,
) -> Result<Option<Comic>> {
    UnifiedDbPool::for_db_path(database_path)
        .with_writer(|db| db.set_reader_prefs(comic_id, reading_direction, fit_mode, read_mode))
}

#[allow(clippy::too_many_arguments)]
pub fn set_reader_prefs_full(
    database_path: impl AsRef<Path>,
    comic_id: &str,
    reading_direction: ReadingDirection,
    fit_mode: FitMode,
    read_mode: ReadMode,
    spread_offset: Option<bool>,
    image_filter: Option<Option<&str>>,
    scroll_width: Option<Option<u32>>,
) -> Result<Option<Comic>> {
    UnifiedDbPool::for_db_path(database_path).with_writer(|db| {
        db.set_reader_prefs_full(
            comic_id,
            reading_direction,
            fit_mode,
            read_mode,
            spread_offset,
            image_filter,
            scroll_width,
        )
    })
}

pub fn clear_comic_progress(
    database_path: impl AsRef<Path>,
    comic_id: &str,
) -> Result<Option<Comic>> {
    UnifiedDbPool::for_db_path(database_path)
        .with_writer(|db| db.clear_read_progress(comic_id))
}

pub fn dismiss_comic_update(
    database_path: impl AsRef<Path>,
    comic_id: &str,
) -> Result<Option<Comic>> {
    UnifiedDbPool::for_db_path(database_path)
        .with_writer(|db| db.dismiss_comic_update(comic_id))
}

pub fn dismiss_all_comic_updates(database_path: impl AsRef<Path>) -> Result<Vec<Comic>> {
    UnifiedDbPool::for_db_path(database_path).with_writer(|db| {
        db.dismiss_all_shelf_updates()?;
        db.list_comics()
    })
}

pub fn delete_library_comic(
    database_path: impl AsRef<Path>,
    comic_id: &str,
) -> Result<()> {
    UnifiedDbPool::for_db_path(database_path).with_writer(|db| db.delete_comic(comic_id))
}

/// Safely deletes a comic's local directory or root archive file (plus its generated cover
/// thumbnail) ONLY after verifying strict containment inside one of the authorized bookshelf roots.
/// Uses Win32 COM `IFileOperation` (`FOFX_RECYCLEONDELETE`) by default so volumes without a Recycle
/// Bin never silently destroy user data.
pub fn delete_comic_disk_artifacts(
    comic: &Comic,
    bookshelf_root: Option<&Path>,
    extra_roots: &[PathBuf],
) -> Result<Option<String>> {
    delete_comic_disk_artifacts_with_options(comic, bookshelf_root, extra_roots, false)
}

/// Safely deletes a comic's disk artifacts with explicit permanent-delete confirmation control.
/// - When `force_permanent_delete == false`: strictly attempts Recycle Bin deletion via
///   `IFileOperation` (`FOFX_RECYCLEONDELETE`). If the target volume does not support the Recycle
///   Bin (e.g. NAS/SMB/removable drive/quota exceeded), refuses silent hard deletion and returns an
///   error prefixed with `RECYCLE_BIN_UNAVAILABLE:`.
/// - When `force_permanent_delete == true`: after strict `is_strictly_inside_allowed_roots` AND
///   non-symlink verification, performs physical deletion.
pub fn delete_comic_disk_artifacts_with_options(
    comic: &Comic,
    bookshelf_root: Option<&Path>,
    extra_roots: &[PathBuf],
    force_permanent_delete: bool,
) -> Result<Option<String>> {
    let mut allowed_roots: Vec<PathBuf> = Vec::new();
    if let Some(root) = bookshelf_root.filter(|p| !p.as_os_str().is_empty()) {
        allowed_roots.push(root.to_path_buf());
    }
    for extra in extra_roots {
        if !extra.as_os_str().is_empty() {
            allowed_roots.push(extra.clone());
        }
    }

    let mut deleted_path: Option<String> = None;
    if let Some(ref target) = comic.local_path {
        if target.exists() || std::fs::symlink_metadata(target).is_ok() {
            if allowed_roots.is_empty() {
                anyhow::bail!("未提供有效的书架根目录，已阻止删除磁盘文件：{}", target.display());
            }
            if !is_strictly_inside_allowed_roots(target, &allowed_roots) {
                anyhow::bail!(
                    "拒绝删除受保护或不在书架根目录内的路径：{}",
                    target.display()
                );
            }
            if target.is_dir() || target.is_file() {
                crate::archive_stream::evict_cached_zip_archives_under(target);
                if force_permanent_delete {
                    permanently_delete_path_checked(target, &allowed_roots)?;
                } else {
                    move_path_to_recycle_bin(target)?;
                }
            }
            deleted_path = Some(path_display(target));
        }
    }

    // Best-effort cleanup of the cached cover thumbnail under `.manga-library/covers/`
    if let Some(ref cover) = comic.cover_path {
        if cover.is_file() {
            let covers_match = allowed_roots.iter().any(|root| {
                let covers_dir = root.join(".manga-library").join("covers");
                path_is_under(cover, &covers_dir) && !same_path(cover, &covers_dir)
            });
            if covers_match {
                let _ = std::fs::remove_file(cover);
            }
        }
    }

    Ok(deleted_path)
}

fn permanently_delete_path_checked(target: &Path, allowed_roots: &[PathBuf]) -> Result<()> {
    if !is_strictly_inside_allowed_roots(target, allowed_roots) {
        anyhow::bail!(
            "拒绝永久删除受保护或不在书架根目录内的路径：{}",
            target.display()
        );
    }
    let sym_meta = std::fs::symlink_metadata(target).map_err(|err| {
        anyhow::anyhow!("无法读取待删除路径属性：{} ({err})", target.display())
    })?;
    if sym_meta.file_type().is_symlink() {
        anyhow::bail!(
            "安全策略拒绝永久递归删除符号链接目标：{}",
            target.display()
        );
    }
    if sym_meta.is_dir() {
        std::fs::remove_dir_all(target).map_err(|err| {
            anyhow::anyhow!(
                "永久删除漫画文件夹失败（可能有文件被占用或正在下载）：{} ({err})",
                target.display()
            )
        })?;
    } else if sym_meta.is_file() {
        std::fs::remove_file(target).map_err(|err| {
            anyhow::anyhow!(
                "永久删除漫画文件失败（可能正被占用）：{} ({err})",
                target.display()
            )
        })?;
    }
    Ok(())
}

fn is_windows_drive_root(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
}

fn is_windows_unc_root(s: &str) -> bool {
    let Some(rest) = s.strip_prefix(r"\\") else {
        return false;
    };
    let trimmed = rest.trim_end_matches('\\');
    let mut parts = trimmed.split('\\').filter(|p| !p.is_empty());
    parts.next().is_some() && parts.next().is_some() && parts.next().is_none()
}

fn prepare_recycle_bin_path(target: &Path) -> PathBuf {
    let abs = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let stripped = strip_windows_verbatim_path(&abs);
    if cfg!(windows) {
        let mut normalized = stripped.to_string_lossy().replace('/', "\\");
        while normalized.ends_with('\\') {
            if normalized == "\\"
                || normalized == r"\\"
                || is_windows_drive_root(&normalized)
            {
                break;
            }
            if is_windows_unc_root(&normalized) && !normalized.ends_with(r"\\") {
                break;
            }
            normalized.pop();
        }
        PathBuf::from(normalized)
    } else {
        let mut normalized = stripped.to_string_lossy().into_owned();
        while normalized.len() > 1 && normalized.ends_with('/') {
            normalized.pop();
        }
        PathBuf::from(normalized)
    }
}

#[cfg(windows)]
#[cfg_attr(not(test), allow(dead_code))]
fn encode_shfileop_double_null_wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain([0u16, 0u16])
        .collect()
}

#[cfg(windows)]
#[allow(dead_code)]
mod win_ifileop {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const CLSID_FILE_OPERATION: Guid = Guid {
        data1: 0x3ad0_5575,
        data2: 0x8857,
        data3: 0x4850,
        data4: [0x92, 0x77, 0x11, 0xb8, 0x5b, 0xdb, 0x8e, 0x09],
    };
    const IID_IFILE_OPERATION: Guid = Guid {
        data1: 0x947a_ab5f,
        data2: 0x0a5c,
        data3: 0x4c13,
        data4: [0xb4, 0xd6, 0x4b, 0xf7, 0x83, 0x6f, 0xc9, 0xf8],
    };
    const IID_ISHELL_ITEM: Guid = Guid {
        data1: 0x4382_6d1e,
        data2: 0xe718,
        data3: 0x42ee,
        data4: [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe],
    };

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const CLSCTX_ALL: u32 = 0x17;
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

    const FOF_SILENT: u32 = 0x0004;
    const FOF_NOCONFIRMATION: u32 = 0x0010;
    const FOF_NOERRORUI: u32 = 0x0400;
    const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;
    const FOFX_EARLYFAILURE: u32 = 0x0010_0000;

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_REMOTE: u32 = 4;

    #[repr(C)]
    struct IUnknownVtbl {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    #[repr(C)]
    struct IFileOperationVtbl {
        base: IUnknownVtbl,
        advise: *const c_void,              // 3
        unadvise: *const c_void,            // 4
        set_operation_flags: unsafe extern "system" fn(*mut c_void, u32) -> i32, // 5
        set_progress_message: *const c_void, // 6
        set_progress_dialog: *const c_void,  // 7
        set_properties: *const c_void,       // 8
        set_owner_window: *const c_void,     // 9
        apply_properties_to_item: *const c_void,  // 10
        apply_properties_to_items: *const c_void, // 11
        rename_item: *const c_void,          // 12
        rename_items: *const c_void,         // 13
        move_item: *const c_void,            // 14
        move_items: *const c_void,           // 15
        copy_item: *const c_void,            // 16
        copy_items: *const c_void,           // 17
        delete_item: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32, // 18
        delete_items: *const c_void,         // 19
        new_item: *const c_void,             // 20
        perform_operations: unsafe extern "system" fn(*mut c_void) -> i32, // 21
        get_any_operations_aborted: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32, // 22
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv_reserved: *const c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHCreateItemFromParsingName(
            psz_path: *const u16,
            pbc: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }

    struct ComObject(*mut c_void);
    impl Drop for ComObject {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let vtbl = *(self.0 as *const *const IUnknownVtbl);
                    ((*vtbl).release)(self.0);
                }
            }
        }
    }

    struct CoInitGuard(bool);
    impl Drop for CoInitGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn detect_drive_type(clean_path: &Path) -> u32 {
        let raw = clean_path.to_string_lossy();
        if raw.starts_with(r"\\") {
            return DRIVE_REMOTE;
        }
        let bytes = raw.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let root = format!("{}:\\", bytes[0] as char);
            let wide = to_wide_null(&root);
            return unsafe { GetDriveTypeW(wide.as_ptr()) };
        }
        0
    }

    fn is_recycle_unavailable_hresult(hr: i32, drive_type: u32) -> bool {
        let code = hr as u32;
        matches!(
            code,
            0x8027_0000 // COPYENGINE_E_USER_CANCELLED (often returned when FOF_NOERRORUI suppresses nuke confirmation)
                | 0x8027_0001 // COPYENGINE_E_CANCELLED
                | 0x8027_0034 // COPYENGINE_E_RECYCLE_PATH_TOO_LONG
                | 0x8027_0035 // COPYENGINE_E_RECYCLE_SIZE_TOO_BIG
                | 0x8027_0036 // COPYENGINE_E_RECYCLE_BIN_NOT_FOUND
                | 0x8027_0037 // COPYENGINE_E_RECYCLE_UNKNOWN_ERROR
        ) || (drive_type == DRIVE_REMOVABLE || drive_type == DRIVE_REMOTE)
    }

    fn run_on_sta(clean_path: &Path, drive_type: u32) -> Result<()> {
        let init_hr =
            unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if init_hr == RPC_E_CHANGED_MODE {
            // Current thread is already MTA; run IFileOperation on a dedicated STA helper thread.
            let owned_path = clean_path.to_path_buf();
            return std::thread::spawn(move || run_on_sta(&owned_path, drive_type))
                .join()
                .map_err(|_| anyhow::anyhow!("回收站 COM 工作线程异常中止"))?;
        }
        if init_hr != S_OK && init_hr != S_FALSE {
            anyhow::bail!("初始化 Windows COM 失败（HRESULT {init_hr:#010x}）");
        }
        let _co_guard = CoInitGuard(true);

        let raw_str = clean_path.to_string_lossy().into_owned();
        let long_str = if raw_str.len() >= 248 && !raw_str.starts_with(r"\\?\") {
            if let Some(rest) = raw_str.strip_prefix(r"\\") {
                format!(r"\\?\UNC\{rest}")
            } else {
                format!(r"\\?\{raw_str}")
            }
        } else {
            raw_str.clone()
        };

        let mut item_ptr: *mut c_void = std::ptr::null_mut();
        let wide_primary = to_wide_null(&long_str);
        let mut item_hr = unsafe {
            SHCreateItemFromParsingName(
                wide_primary.as_ptr(),
                std::ptr::null_mut(),
                &IID_ISHELL_ITEM,
                &mut item_ptr,
            )
        };
        if item_hr < 0 && long_str != raw_str {
            let wide_fallback = to_wide_null(&raw_str);
            item_hr = unsafe {
                SHCreateItemFromParsingName(
                    wide_fallback.as_ptr(),
                    std::ptr::null_mut(),
                    &IID_ISHELL_ITEM,
                    &mut item_ptr,
                )
            };
        }
        if item_hr < 0 || item_ptr.is_null() {
            anyhow::bail!(
                "无法为待删除路径创建 Shell 项（HRESULT {item_hr:#010x}）：{}",
                clean_path.display()
            );
        }
        let item = ComObject(item_ptr);

        let mut op_ptr: *mut c_void = std::ptr::null_mut();
        let create_hr = unsafe {
            CoCreateInstance(
                &CLSID_FILE_OPERATION,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_IFILE_OPERATION,
                &mut op_ptr,
            )
        };
        if create_hr < 0 || op_ptr.is_null() {
            anyhow::bail!("创建 IFileOperation 失败（HRESULT {create_hr:#010x}）");
        }
        let op = ComObject(op_ptr);
        let vtbl = unsafe { &**(op.0 as *const *const IFileOperationVtbl) };

        let flags =
            FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOFX_EARLYFAILURE;
        let flags_hr = unsafe { (vtbl.set_operation_flags)(op.0, flags) };
        if flags_hr < 0 {
            anyhow::bail!("配置 IFileOperation 回收站标志失败（HRESULT {flags_hr:#010x}）");
        }

        let del_hr = unsafe { (vtbl.delete_item)(op.0, item.0, std::ptr::null_mut()) };
        if del_hr < 0 {
            anyhow::bail!("登记待回收项失败（HRESULT {del_hr:#010x}）");
        }

        let perf_hr = unsafe { (vtbl.perform_operations)(op.0) };
        let mut aborted: i32 = 0;
        let _ = unsafe { (vtbl.get_any_operations_aborted)(op.0, &mut aborted) };

        if perf_hr < 0 || aborted != 0 {
            if aborted != 0 || is_recycle_unavailable_hresult(perf_hr, drive_type) {
                anyhow::bail!(
                    "{RECYCLE_BIN_UNAVAILABLE_PREFIX}当前磁盘不支持系统回收站或超出回收站容量配额（HRESULT {perf_hr:#010x}）：{}",
                    clean_path.display()
                );
            }
            anyhow::bail!(
                "无法将漫画移入系统回收站（HRESULT {perf_hr:#010x}，可能有文件被占用或正在下载）：{}",
                clean_path.display()
            );
        }
        Ok(())
    }

    pub(super) fn recycle(target: &Path) -> Result<()> {
        let clean_path = prepare_recycle_bin_path(target);
        let drive_type = detect_drive_type(&clean_path);
        if drive_type == DRIVE_REMOTE {
            anyhow::bail!(
                "{RECYCLE_BIN_UNAVAILABLE_PREFIX}网络共享或映射盘（NAS/SMB）不支持 Windows 系统回收站：{}",
                clean_path.display()
            );
        }
        run_on_sta(&clean_path, drive_type)
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn move_path_to_windows_recycle_bin(target: &Path) -> Result<()> {
    win_ifileop::recycle(target)
}

pub(crate) fn move_path_to_recycle_bin(target: &Path) -> Result<()> {
    #[cfg(test)]
    if TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE.with(|c| c.get()) {
        anyhow::bail!(
            "{RECYCLE_BIN_UNAVAILABLE_PREFIX}模拟该磁盘不支持系统回收站：{}",
            target.display()
        );
    }
    #[cfg(test)]
    if TEST_SIMULATE_RECYCLE_BIN_DESTRUCTIVE_ERR.with(|c| c.get()) {
        if target.is_dir() {
            let _ = std::fs::remove_dir_all(target);
        } else if target.is_file() {
            let _ = std::fs::remove_file(target);
        }
        anyhow::bail!(
            "无法将漫画移入系统回收站（HRESULT 0x80070020，模拟并发清空回收站异常）：{}",
            target.display()
        );
    }

    #[cfg(all(windows, not(test)))]
    {
        move_path_to_windows_recycle_bin(target)
    }
    #[cfg(all(not(windows), not(test)))]
    {
        anyhow::bail!(
            "{RECYCLE_BIN_UNAVAILABLE_PREFIX}当前平台尚不支持移入系统回收站，已保留原件 {}",
            prepare_recycle_bin_path(target).display()
        );
    }
    #[cfg(test)]
    {
        // Only unit-test fixtures simulate successful recycling without using the OS.
        let clean_path = prepare_recycle_bin_path(target);
        #[cfg(windows)]
        {
            let wide = encode_shfileop_double_null_wide(&clean_path);
            debug_assert!(
                wide.len() >= 3 && wide.ends_with(&[0, 0]),
                "UTF-16 wide buffer must be double-null terminated"
            );
            debug_assert!(
                !clean_path.to_string_lossy().starts_with(r"\\?\"),
                "prepared path should normalize verbatim prefix before long-path re-attachment"
            );
        }
        let _ = clean_path;
        if target.is_dir() {
            std::fs::remove_dir_all(target).map_err(|err| {
                anyhow::anyhow!(
                    "无法删除漫画文件夹（可能有文件被占用或正在下载）：{} ({err})",
                    target.display()
                )
            })?;
        } else if target.is_file() {
            std::fs::remove_file(target).map_err(|err| {
                anyhow::anyhow!(
                    "无法删除漫画文件（可能正被占用）：{} ({err})",
                    target.display()
                )
            })?;
        }
        Ok(())
    }
}

fn is_protected_library_artifact(path: &Path) -> bool {
    if path.components().any(|comp| {
        comp.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(".manga-library"))
    }) {
        return true;
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.trim().to_ascii_lowercase();
        if lower.ends_with(".sqlite")
            || lower.ends_with(".sqlite-wal")
            || lower.ends_with(".sqlite-shm")
            || lower.ends_with(".sqlite3")
        {
            return true;
        }
    }
    false
}

fn is_strictly_inside_allowed_roots(target: &Path, allowed_roots: &[PathBuf]) -> bool {
    if allowed_roots.is_empty() || is_protected_library_artifact(target) {
        return false;
    }
    let canon_target = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    if is_protected_library_artifact(&canon_target) {
        return false;
    }

    let mut canon_roots = Vec::with_capacity(allowed_roots.len());
    for root in allowed_roots {
        let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        // Never allow deleting any allowed root itself, an ancestor of any allowed root
        // (protects nested extraRoots inside bookshelfRoot), or anything inside `.manga-library`.
        if same_path(target, root)
            || path_is_under(root, target)
            || same_path(&canon_target, &canon_root)
            || path_is_under(&canon_root, &canon_target)
            || path_is_under(&canon_target, &canon_root.join(".manga-library"))
        {
            return false;
        }
        canon_roots.push(canon_root);
    }

    canon_roots
        .iter()
        .any(|canon_root| path_is_under(&canon_target, canon_root))
}

pub fn delete_library_comic_with_files(
    database_path: impl AsRef<Path>,
    comic_id: &str,
    bookshelf_root: Option<&Path>,
    extra_roots: &[PathBuf],
    mangacon_database_path: Option<&Path>,
    delete_files: bool,
) -> Result<DeleteLibraryComicResult> {
    delete_library_comic_with_files_options(
        database_path,
        comic_id,
        bookshelf_root,
        extra_roots,
        mangacon_database_path,
        delete_files,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn delete_library_comic_with_files_options(
    database_path: impl AsRef<Path>,
    comic_id: &str,
    bookshelf_root: Option<&Path>,
    extra_roots: &[PathBuf],
    mangacon_database_path: Option<&Path>,
    delete_files: bool,
    force_permanent_delete: bool,
) -> Result<DeleteLibraryComicResult> {
    let db_path = database_path.as_ref();
    let pool = UnifiedDbPool::for_db_path(db_path);
    pool.ensure_migrated()?;
    let comic = pool.with_reader(|db| db.get_comic(comic_id))?;
    let (mut removed_mangacon_entries, mut cancelled_tasks) = (0usize, 0usize);
    let mut deleted_disk_path: Option<String> = None;

    let mc_path = resolve_mangacon_database_path_for_library(
        mangacon_database_path.and_then(|p| p.to_str()),
        Some(db_path),
        bookshelf_root,
    );
    let is_same_db = same_path(&mc_path, db_path);

    if let Some(ref found) = comic {
        if delete_files {
            deleted_disk_path = delete_comic_disk_artifacts_with_options(
                found,
                bookshelf_root,
                extra_roots,
                force_permanent_delete,
            )?;
        }

        if is_same_db {
            let (info, effective_folder) = pool.with_writer(|db| {
                db.with_immediate_transaction(|tx| {
                    let info = remove_mangacon_comic_tracking_on_tx(
                        tx,
                        found.source_uri.as_deref().or(Some(found.id.as_str())),
                        Some(found.location.as_str()),
                    )?;
                    delete_comic_on(tx, comic_id)?;
                    let folder = resolve_effective_download_folder(Some(tx));
                    Ok((info, folder))
                })
            })?;
            removed_mangacon_entries = info.removed_entries;
            cancelled_tasks = info.cancelled_tasks;
            cleanup_removed_tracking_artifacts(db_path, &effective_folder, None, &info);
        } else {
            if mc_path.is_file() {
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
                if let Some(uri) = tracking_uri {
                    if let Ok(cancel_res) =
                        cancel_mangacon_tasks(&mc_path, None, Some(uri.to_string()))
                    {
                        cancelled_tasks += cancel_res.cancelled;
                    }
                }
                if let Ok((removed, cancelled)) = remove_mangacon_comic_tracking(
                    &mc_path,
                    found.source_uri.as_deref().or(Some(found.id.as_str())),
                    Some(found.location.as_str()),
                ) {
                    removed_mangacon_entries = removed;
                    cancelled_tasks += cancelled;
                }
            }
            pool.with_writer(|db| db.delete_comic(comic_id))?;
        }
    } else {
        pool.with_writer(|db| db.delete_comic(comic_id))?;
    }

    Ok(DeleteLibraryComicResult {
        deleted_disk_files: deleted_disk_path.is_some(),
        deleted_disk_path,
        removed_mangacon_entries,
        cancelled_tasks,
    })
}

pub fn delete_missing_comics(database_path: impl AsRef<Path>) -> Result<usize> {
    delete_missing_comics_with_mangacon(database_path, None)
}

pub fn delete_missing_comics_with_mangacon(
    database_path: impl AsRef<Path>,
    mangacon_database_path: Option<&Path>,
) -> Result<usize> {
    UnifiedDbPool::for_db_path(database_path)
        .with_writer(|db| delete_missing_comics_on_db(db, mangacon_database_path))
}

pub(crate) fn delete_missing_comics_on_db(
    db: &LibraryDatabase,
    mangacon_database_path: Option<&Path>,
) -> Result<usize> {
    let db_path = db.path();
    let is_same_db = match (mangacon_database_path, db_path.as_deref()) {
        (None, _) => true,
        (Some(mc), Some(lib)) => same_path(mc, lib),
        (Some(_), None) => false,
    };

    if is_same_db {
        let (deleted, removed_infos, effective_folder) = db.with_immediate_transaction(|tx| {
            let mut stmt = tx.prepare(
                "SELECT id, location, source_uri FROM comics WHERE scan_status = 'missing' AND (local_path IS NULL OR TRIM(local_path) = '')",
            )?;
            let missing_rows: Vec<(String, String, Option<String>)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);

            let deleted = tx.execute(
                "DELETE FROM comics WHERE scan_status = 'missing' AND (local_path IS NULL OR TRIM(local_path) = '')",
                [],
            )?;
            let has_cache: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'remote_bind_cache'",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);

            let mut infos = Vec::with_capacity(missing_rows.len());
            for (cid, loc, src_uri) in &missing_rows {
                if has_cache > 0 {
                    tx.execute(
                        "DELETE FROM remote_bind_cache WHERE comic_id = ?1",
                        rusqlite::params![cid],
                    )?;
                }
                let info = remove_mangacon_comic_tracking_on_tx(
                    tx,
                    src_uri.as_deref().or(Some(cid.as_str())),
                    Some(loc.as_str()),
                )?;
                infos.push(info);
            }
            let folder = resolve_effective_download_folder(Some(tx));
            Ok((deleted, infos, folder))
        })?;
        if deleted > 0 {
            crate::mangacon::dedup_index::bump_dedup_index_epoch();
        }
        if let Some(ref p) = db_path {
            for info in &removed_infos {
                cleanup_removed_tracking_artifacts(p, &effective_folder, None, info);
            }
        }
        return Ok(deleted);
    }

    let missing_comics: Vec<Comic> = db
        .list_comics()?
        .into_iter()
        .filter(|comic| {
            comic.scan_status == ScanStatus::Missing
                && comic
                    .local_path
                    .as_ref()
                    .is_none_or(|p| p.to_string_lossy().trim().is_empty())
        })
        .collect();

    let deleted = db.delete_missing_comics()?;

    if !missing_comics.is_empty() {
        if let Some(mc_path) = mangacon_database_path.filter(|p| p.is_file()) {
            for comic in &missing_comics {
                let _ = remove_mangacon_comic_tracking(
                    mc_path,
                    comic.source_uri.as_deref().or(Some(comic.id.as_str())),
                    Some(comic.location.as_str()),
                );
            }
        }
    }

    Ok(deleted)
}

enum LooseDirRetireOutcome {
    Retired,
    KeptCbzBecauseSourceLost,
    RolledBackCbz(anyhow::Error),
}

/// Migrate before retiring the loose pages. A database error leaves both files accessible.
/// Rollback after a recycle failure is safe only when *all* original files still match.
fn retire_packed_loose_dir_safely(
    chapter_dir: &Path,
    output_cbz: &Path,
    original: &[crate::bookshelf::LoosePage],
    allowed_roots: &[PathBuf],
    force_permanent_delete: bool,
    pool: &UnifiedDbPool,
    comic_id: Option<&str>,
) -> Result<LooseDirRetireOutcome> {
    let unchanged = || {
        matches!(crate::bookshelf::loose_page_snapshot(chapter_dir), Ok(Some(pages)) if pages == original)
    };
    if !unchanged() {
        anyhow::bail!("封包期间源目录有变化，已保留 {} 和 {}", chapter_dir.display(), output_cbz.display());
    }
    let migrate = |from: &Path, to: &Path| -> Result<()> {
        if let Some(id) = comic_id {
            let chapter_id = |p: &Path| format!("{id}::{}", p.file_name().unwrap_or_default().to_string_lossy());
            pool.with_writer(|db| {
                db.migrate_packed_chapter_id(id, &chapter_id(from), &chapter_id(to), to)
            }).map_err(|err| anyhow::anyhow!(
                "封包已完成，阅读记录迁移待重试。已保留 {} 和 {}。{err}",
                chapter_dir.display(), output_cbz.display()
            ))?;
        }
        Ok(())
    };
    migrate(chapter_dir, output_cbz)?;
    crate::archive_stream::evict_cached_zip_archives_under(chapter_dir);
    if !unchanged() {
        migrate(output_cbz, chapter_dir)?;
        anyhow::bail!("封包期间源目录有变化，已保留 {} 和 {}", chapter_dir.display(), output_cbz.display());
    }
    // The confirmation can cover a whole library. Prefer recycling on every other drive
    // and only permit permanent removal where this call actually found no recycle bin.
    let remove_res = move_path_to_recycle_bin(chapter_dir).or_else(|err| {
        if !force_permanent_delete
            || !err.to_string().starts_with(RECYCLE_BIN_UNAVAILABLE_PREFIX)
            || !unchanged()
        {
            return Err(err);
        }
        // Delete only pages present in the verified snapshot. An attachment arriving
        // later must survive, even if it prevents removing the now nonempty directory.
        if !is_strictly_inside_allowed_roots(chapter_dir, allowed_roots) {
            anyhow::bail!("原目录不在允许的书架内 {}", chapter_dir.display());
        }
        for page in original {
            std::fs::remove_file(&page.path)?;
        }
        std::fs::remove_dir(chapter_dir)?;
        Ok(())
    });
    match remove_res {
        Ok(()) => Ok(LooseDirRetireOutcome::Retired),
        Err(err) if unchanged() => {
            migrate(output_cbz, chapter_dir)?;
            crate::archive_stream::evict_cached_zip_archive(output_cbz);
            std::fs::remove_file(output_cbz)?;
            Ok(LooseDirRetireOutcome::RolledBackCbz(err))
        }
        Err(err) => {
            // A failed recycle call can still remove some or all pages. Never discard the CBZ.
            eprintln!(
                "[MangaShelf] 原目录已移除或不完整，已保留已校验的 CBZ 防止丢话: {} ({err})",
                output_cbz.display()
            );
            Ok(LooseDirRetireOutcome::KeptCbzBecauseSourceLost)
        }
    }
}

pub fn pack_loose_chapters_to_cbz(
    bookshelf_root: impl AsRef<Path>,
    comic_id: Option<&str>,
    database_path: Option<impl AsRef<Path>>,
    extra_roots: &[impl AsRef<Path>],
    mangacon_database_path: Option<impl AsRef<Path>>,
) -> Result<PackCbzReport> {
    let bookshelf_root = bookshelf_root.as_ref().to_path_buf();
    if bookshelf_root.as_os_str().is_empty() || !bookshelf_root.is_dir() {
        anyhow::bail!("书架根目录不存在: {}", bookshelf_root.display());
    }
    let extra_owned: Vec<PathBuf> = extra_roots
        .iter()
        .map(|p| p.as_ref().to_path_buf())
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    let mut allowed_roots = vec![bookshelf_root.clone()];
    allowed_roots.extend(extra_owned.iter().cloned());

    let db_path = resolve_database_path(
        &bookshelf_root,
        database_path.as_ref().map(|p| p.as_ref()),
    );
    let pool = UnifiedDbPool::for_db_path(&db_path);
    pool.ensure_migrated()?;

    let mc_path: PathBuf = mangacon_database_path
        .map(|p| p.as_ref().to_path_buf())
        .unwrap_or_else(|| db_path.clone());
    let (active_uris, active_locations) = if mc_path.is_file() {
        active_downloading_targets(&mc_path)
    } else {
        (HashSet::new(), HashSet::new())
    };

    struct PackTarget {
        comic: Option<Comic>,
        dir: PathBuf,
        location: String,
    }

    let mut targets: Vec<PackTarget> = Vec::new();
    let target_comic_id = comic_id.map(str::trim).filter(|s| !s.is_empty());
    if let Some(cid) = target_comic_id {
        let Some(comic) = pool.with_reader(|db| db.get_comic(cid))? else {
            anyhow::bail!("未找到指定漫画: {cid}");
        };
        if let Some(ref local_dir) = comic.local_path {
            if local_dir.is_dir() && is_strictly_inside_allowed_roots(local_dir, &allowed_roots) {
                let loc = if comic.location.trim().is_empty() {
                    local_dir
                        .file_name()
                        .map(|n| n.to_string_lossy().trim().to_string())
                        .unwrap_or_default()
                } else {
                    comic.location.clone()
                };
                targets.push(PackTarget {
                    dir: local_dir.clone(),
                    location: loc,
                    comic: Some(comic),
                });
            }
        }
    } else {
        let mut seen_dirs: HashSet<String> = HashSet::new();
        for comic in pool.with_reader(|db| db.list_comics())? {
            if let Some(ref local_dir) = comic.local_path {
                if local_dir.is_dir()
                    && is_strictly_inside_allowed_roots(local_dir, &allowed_roots)
                {
                    let key = crate::domain::normalize_path_key(local_dir);
                    if seen_dirs.insert(key) {
                        let loc = if comic.location.trim().is_empty() {
                            local_dir
                                .file_name()
                                .map(|n| n.to_string_lossy().trim().to_string())
                                .unwrap_or_default()
                        } else {
                            comic.location.clone()
                        };
                        targets.push(PackTarget {
                            dir: local_dir.clone(),
                            location: loc,
                            comic: Some(comic),
                        });
                    }
                }
            }
        }
        for root in &allowed_roots {
            if let Ok(locals) = scan_bookshelf(root) {
                for local in locals {
                    if !local.directory.is_dir()
                        || !is_strictly_inside_allowed_roots(&local.directory, &allowed_roots)
                    {
                        continue;
                    }
                    let key = crate::domain::normalize_path_key(&local.directory);
                    if seen_dirs.insert(key) {
                        targets.push(PackTarget {
                            comic: None,
                            dir: local.directory,
                            location: local.title,
                        });
                    }
                }
            }
        }
    }

    let mut report = PackCbzReport::default();
    let mut affected_locations: Vec<String> = Vec::new();

    for target in targets {
        let dir_name_lower = target
            .dir
            .file_name()
            .map(|n| n.to_string_lossy().trim().to_ascii_lowercase())
            .unwrap_or_default();
        let location_lower = target.location.trim().to_ascii_lowercase();
        let comic_is_active = (!location_lower.is_empty()
            && active_locations.contains(&location_lower))
            || (!dir_name_lower.is_empty() && active_locations.contains(&dir_name_lower))
            || target.comic.as_ref().is_some_and(|c| {
                let id_l = c.id.trim().to_ascii_lowercase();
                let uri_l = c
                    .source_uri
                    .as_deref()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                active_uris.contains(&id_l) || (!uri_l.is_empty() && active_uris.contains(&uri_l))
            });

        let Ok(entries) = std::fs::read_dir(&target.dir) else {
            continue;
        };
        let mut child_dirs: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().trim().to_string();
            if name.is_empty() {
                continue;
            }
            if crate::bookshelf::is_transient_dir_name(&name) {
                report.skipped_active_chapters += 1;
                continue;
            }
            if name.starts_with('.') {
                continue;
            }
            child_dirs.push((name, path));
        }

        if comic_is_active {
            for (_, ch_dir) in &child_dirs {
                let mut imgs = Vec::new();
                if crate::bookshelf::collect_image_pages_public(ch_dir, &mut imgs).is_ok()
                    && !imgs.is_empty()
                {
                    report.skipped_active_chapters += 1;
                }
            }
            continue;
        }

        child_dirs.sort_by(|a, b| crate::bookshelf::natural_cmp_public(&a.0, &b.0));

        let mut comic_packed_chapters = 0usize;
        for (chapter_name, chapter_dir) in child_dirs {
            if !is_strictly_inside_allowed_roots(&chapter_dir, &allowed_roots) {
                continue;
            }
            let Some(loose_images) = crate::bookshelf::loose_page_snapshot(&chapter_dir)? else {
                report.skipped_mixed_chapters += 1;
                continue;
            };
            if loose_images.is_empty() {
                continue;
            }

            let output_cbz = crate::archive_stream::chapter_cbz_path(&chapter_dir);
            if output_cbz.exists() {
                continue;
            }

            let comic_info = crate::comic_info::ComicInfoMetadata {
                series: Some(
                    target
                        .comic
                        .as_ref()
                        .map(|c| c.name.clone())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| target.location.clone()),
                ),
                title: Some(chapter_name.clone()),
                number: crate::bookshelf::chapter_ordinal(&chapter_name),
                writer: target.comic.as_ref().and_then(|c| c.author.clone()),
                tags: target
                    .comic
                    .as_ref()
                    .map(|c| c.tags.clone())
                    .unwrap_or_default(),
                web: target.comic.as_ref().and_then(|c| c.source_uri.clone()),
                page_count: Some(loose_images.len()),
                manga_rtl: target.comic.as_ref().and_then(|c| {
                    if c.reading_direction == ReadingDirection::Rtl {
                        Some(true)
                    } else if c.prefs_customized {
                        Some(false)
                    } else {
                        None
                    }
                }),
                status: target.comic.as_ref().and_then(|c| c.series_status),
            };

            let packed_count = crate::archive_stream::pack_chapter_dir_to_cbz_atomic(
                &chapter_dir,
                &output_cbz,
                &comic_info,
            )?;
            let valid_archive = is_valid_comic_archive_file(&output_cbz);
            let verified_count = crate::bookshelf::count_images_in_archive(&output_cbz).unwrap_or(0);
            if !valid_archive || verified_count != loose_images.len() || verified_count != packed_count {
                anyhow::bail!(
                    "发布后校验失败，未清理原目录 {}，请检查 {}",
                    chapter_dir.display(), output_cbz.display()
                );
            }

            match retire_packed_loose_dir_safely(
                &chapter_dir,
                &output_cbz,
                &loose_images,
                &allowed_roots,
                false,
                &pool,
                target.comic.as_ref().map(|comic| comic.id.as_str()),
            )? {
                LooseDirRetireOutcome::Retired
                | LooseDirRetireOutcome::KeptCbzBecauseSourceLost => {}
                LooseDirRetireOutcome::RolledBackCbz(err) => {
                    if comic_packed_chapters > 0 && !target.location.trim().is_empty() {
                        affected_locations.push(target.location);
                    }
                    if !affected_locations.is_empty() {
                        let _ = sync_targeted_library_with_progress(
                            &bookshelf_root,
                            Some(&db_path),
                            &extra_owned,
                            Some(mc_path.as_path()),
                            &affected_locations,
                            |_| true,
                        );
                    }
                    return Err(err);
                }
            }

            comic_packed_chapters += 1;
        }

        if comic_packed_chapters > 0 {
            report.packed_comics += 1;
            report.packed_chapters += comic_packed_chapters;
            if !target.location.trim().is_empty() {
                affected_locations.push(target.location);
            }
        }
    }

    if report.packed_chapters > 0 && !affected_locations.is_empty() {
        sync_targeted_library_with_progress(
            &bookshelf_root,
            Some(&db_path),
            &extra_owned,
            Some(mc_path.as_path()),
            &affected_locations,
            |_| true,
        )?;
    }

    Ok(report)
}

// Keep pages with the same stem in their original format. Renaming any one of them can
// either overwrite another page or change the reading order (001.bmp, 001.jpg, 001.webp).
fn slim_candidates<'a>(names: impl Iterator<Item = &'a str>) -> HashSet<String> {
    let mut seen = HashSet::new();
    let mut candidates = HashSet::new();
    for name in names.filter(|name| crate::bookshelf::is_image_name_public(name)) {
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        let key = stem.to_lowercase();
        if !seen.insert(key.clone()) {
            candidates.remove(&key);
        } else if ext.eq_ignore_ascii_case("png") || ext.eq_ignore_ascii_case("bmp") {
            candidates.insert(key);
        }
    }
    candidates
}

fn webp_target(name: &str, candidates: &HashSet<String>) -> Option<String> {
    let (stem, _) = name.rsplit_once('.')?;
    candidates.contains(&stem.to_lowercase()).then(|| format!("{stem}.webp"))
}

// WebP cannot represent 16-bit samples, animation or the metadata of arbitrary PNG/BMP
// inputs. Restrict conversion to plain RGB(A) images and leave everything else untouched.
fn simple_png(bytes: &[u8]) -> bool {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.get(24) != Some(&8)
        || !matches!(bytes.get(25), Some(2 | 6))
    {
        return false;
    }
    let mut rest = &bytes[8..];
    while rest.len() >= 12 {
        let size = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
        if size > rest.len() - 12 {
            return false;
        }
        match &rest[4..8] {
            b"IHDR" | b"IDAT" => rest = &rest[size + 12..],
            b"IEND" => return size == 0 && rest.len() == 12,
            _ => return false, // includes acTL/fcTL, iCCP, gAMA, sRGB, eXIf, text and unknown chunks
        }
    }
    false
}

fn simple_bmp(bytes: &[u8]) -> bool {
    bytes.len() >= 54
        && bytes.starts_with(b"BM")
        && bytes[10..14] == 54u32.to_le_bytes()
        && bytes[14..18] == 40u32.to_le_bytes() // BITMAPINFOHEADER, no V4/V5 profile
        && bytes[28..30] == 24u16.to_le_bytes()
        && bytes[30..34] == 0u32.to_le_bytes() // BI_RGB
}

fn lossless_webp_if_smaller(raw: &[u8], name: &str) -> Option<Vec<u8>> {
    use image::{ColorType, ImageEncoder, ImageFormat};

    let ext = name.rsplit_once('.')?.1;
    let format = if ext.eq_ignore_ascii_case("png") && simple_png(raw) {
        ImageFormat::Png
    } else if ext.eq_ignore_ascii_case("bmp") && simple_bmp(raw) {
        ImageFormat::Bmp
    } else {
        return None;
    };
    let source = image::ImageReader::with_format(Cursor::new(raw), format).decode().ok()?;
    if !matches!(source.color(), ColorType::Rgb8 | ColorType::Rgba8) {
        return None;
    }
    if format == ImageFormat::Bmp {
        let stride = (u64::from(source.width()) * 3).next_multiple_of(4);
        if 54 + stride * u64::from(source.height()) != raw.len() as u64 {
            return None;
        }
    }
    let mut encoded = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut encoded)
        .write_image(source.as_bytes(), source.width(), source.height(), source.color().into())
        .ok()?;
    if (encoded.len() as u64) * 100 >= (raw.len() as u64) * 95 {
        return None;
    }
    let decoded = image::load_from_memory_with_format(&encoded, ImageFormat::WebP).ok()?;
    (decoded.width() == source.width()
        && decoded.height() == source.height()
        && decoded.color() == source.color()
        && decoded.as_bytes() == source.as_bytes())
        .then_some(encoded)
}

fn unique_slim_tmp_path(target: &Path, suffix: &str) -> PathBuf {
    let seq = SLIM_TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let pid = std::process::id();
    let mut file_name = target
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("chapter.cbz"));
    file_name.push(format!(".{suffix}-{pid}-{seq}"));
    match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

type SlimWriter = zip::ZipWriter<BufWriter<std::fs::File>>;

// Keep one publication policy for both loose and archived sources. A skipped rewrite
// never changes the chapter, even when permanent retirement was explicitly allowed.
fn build_slim_archive(
    output: &Path,
    write_pages: impl FnOnce(&mut SlimWriter) -> Result<(u64, usize, bool)>,
    publish: impl FnOnce(&Path) -> Result<()>,
) -> Result<Option<(u64, u64)>> {
    let tmp_cbz = unique_slim_tmp_path(output, "cbz.tmp");
    let file = std::fs::File::create_new(&tmp_cbz)?;
    let result = (|| {
        let mut writer = zip::ZipWriter::new(BufWriter::new(file));
        let (before, expected_images, converted) = write_pages(&mut writer)?;
        let mut inner = writer.finish()?;
        inner.flush()?;
        let after = inner.get_ref().metadata()?.len();
        if !converted || expected_images == 0 || after >= before {
            return Ok(None);
        }
        inner.get_ref().sync_all()?;
        drop(inner);
        if !is_valid_zip_archive_content(&tmp_cbz) {
            anyhow::bail!("临时 CBZ 结构校验失败");
        }
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&tmp_cbz)?)?;
        let mut images = 0;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            if entry.is_file() && crate::bookshelf::is_image_name_public(entry.name()) {
                images += 1;
            }
            // Read through EOF to check each CRC, including untouched attachments.
            if std::io::copy(&mut entry, &mut std::io::sink())? != entry.size() {
                anyhow::bail!("临时 CBZ 条目长度校验失败");
            }
        }
        drop(archive);
        if images != expected_images {
            anyhow::bail!("临时 CBZ 页数校验失败");
        }
        publish(&tmp_cbz)?;
        Ok(Some((before, after)))
    })();
    if !matches!(result, Ok(Some(_))) {
        let _ = std::fs::remove_file(tmp_cbz);
    }
    result
}

fn archive_has_png_or_bmp_entries(archive_path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(archive_path) else {
        return false;
    };
    let Ok(archive) = zip::ZipArchive::new(file) else {
        return false;
    };
    !slim_candidates(archive.file_names()).is_empty()
}

/// Lossless WebP `.cbz` slimming workshop:
/// Iterates loose chapter directories and `.cbz` archives containing PNG/BMP pages, losslessly
/// re-encodes PNG/BMP pages via `WebPEncoder::new_lossless` (keeping originals whenever encoded
/// output is `>= 95%` of original bytes or already compact JPG/WebP/AVIF), writes verified
/// `ComicInfo.xml`-embedded `.cbz` archives atomically, migrates reading progress & bookmarks,
/// and reports exact byte savings.
pub fn slim_comics_to_webp_cbz(
    bookshelf_root: impl AsRef<Path>,
    comic_ids: Option<&[String]>,
    database_path: Option<impl AsRef<Path>>,
    extra_roots: &[impl AsRef<Path>],
    mangacon_database_path: Option<impl AsRef<Path>>,
    on_progress: impl FnMut(&WebpSlimProgress),
) -> Result<WebpSlimReport> {
    slim_comics_to_webp_cbz_with_options(
        bookshelf_root,
        comic_ids,
        database_path,
        extra_roots,
        mangacon_database_path,
        false,
        on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn slim_comics_to_webp_cbz_with_options(
    bookshelf_root: impl AsRef<Path>,
    comic_ids: Option<&[String]>,
    database_path: Option<impl AsRef<Path>>,
    extra_roots: &[impl AsRef<Path>],
    mangacon_database_path: Option<impl AsRef<Path>>,
    force_permanent_delete: bool,
    mut on_progress: impl FnMut(&WebpSlimProgress),
) -> Result<WebpSlimReport> {
    let bookshelf_root = bookshelf_root.as_ref().to_path_buf();
    if bookshelf_root.as_os_str().is_empty() || !bookshelf_root.is_dir() {
        anyhow::bail!("书架根目录不存在: {}", bookshelf_root.display());
    }
    let extra_owned: Vec<PathBuf> = extra_roots
        .iter()
        .map(|p| p.as_ref().to_path_buf())
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    let mut allowed_roots = vec![bookshelf_root.clone()];
    allowed_roots.extend(extra_owned.iter().cloned());

    let db_path = resolve_database_path(
        &bookshelf_root,
        database_path.as_ref().map(|p| p.as_ref()),
    );
    let pool = UnifiedDbPool::for_db_path(&db_path);
    pool.ensure_migrated()?;

    let mc_path: PathBuf = mangacon_database_path
        .map(|p| p.as_ref().to_path_buf())
        .unwrap_or_else(|| db_path.clone());
    let (active_uris, active_locations) = if mc_path.is_file() {
        active_downloading_targets(&mc_path)
    } else {
        (HashSet::new(), HashSet::new())
    };

    let selected_comics: Vec<Comic> = pool.with_reader(|db| {
        match comic_ids.filter(|ids| !ids.is_empty()) {
            Some(ids) => {
                let mut list = Vec::new();
                for cid in ids {
                    if let Some(comic) = db.get_comic(cid.trim())? {
                        list.push(comic);
                    }
                }
                Ok(list)
            }
            None => db.list_comics(),
        }
    })?;

    enum SlimWorkKind {
        LooseDir {
            chapter_dir: PathBuf,
            chapter_name: String,
        },
        ExistingCbz {
            archive_path: PathBuf,
            chapter_name: String,
        },
    }

    struct SlimWorkItem {
        comic: Comic,
        kind: SlimWorkKind,
    }

    let mut work_items: Vec<SlimWorkItem> = Vec::new();
    let mut report = WebpSlimReport {
        converted_chapters: 0,
        skipped_chapters: 0,
        skipped_mixed_chapters: 0,
        failed_chapters: 0,
        bytes_before: 0,
        bytes_after: 0,
        saved_bytes: 0,
    };

    let total_comics = selected_comics.len();
    let mut last_scan_emit = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or_else(std::time::Instant::now);

    for (comic_idx, comic) in selected_comics.into_iter().enumerate() {
        if total_comics > 0
            && (comic_idx == 0
                || comic_idx + 1 == total_comics
                || last_scan_emit.elapsed() >= std::time::Duration::from_millis(100))
        {
            last_scan_emit = std::time::Instant::now();
            on_progress(&WebpSlimProgress {
                current: 0,
                total: total_comics,
                comic_title: comic.name.clone(),
                chapter_title: format!("正在扫描章节 ({}/{})", comic_idx + 1, total_comics),
                saved_bytes: 0,
            });
        }
        let Some(ref local_path) = comic.local_path else {
            continue;
        };
        if !is_strictly_inside_allowed_roots(local_path, &allowed_roots) {
            continue;
        }
        let loc_lower = comic.location.trim().to_ascii_lowercase();
        let id_lower = comic.id.trim().to_ascii_lowercase();
        let uri_lower = comic
            .source_uri
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if active_locations.contains(&loc_lower)
            || active_uris.contains(&id_lower)
            || (!uri_lower.is_empty() && active_uris.contains(&uri_lower))
        {
            continue;
        }

        if local_path.is_file() && is_zip_archive(local_path) {
            if archive_has_png_or_bmp_entries(local_path) {
                let chapter_name = local_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&comic.name)
                    .to_string();
                let archive_path = local_path.clone();
                work_items.push(SlimWorkItem {
                    comic,
                    kind: SlimWorkKind::ExistingCbz {
                        archive_path,
                        chapter_name,
                    },
                });
            } else {
                report.skipped_chapters += 1;
            }
            continue;
        }

        if !local_path.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(local_path) else {
            continue;
        };
        let mut children: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().trim().to_string();
            if name.is_empty()
                || name.starts_with('.')
                || crate::bookshelf::is_transient_dir_name(&name)
            {
                continue;
            }
            children.push((name, entry.path()));
        }
        children.sort_by(|a, b| crate::bookshelf::natural_cmp_public(&a.0, &b.0));

        for (name, path) in children {
            if !is_strictly_inside_allowed_roots(&path, &allowed_roots) {
                continue;
            }
            if path.is_dir() {
                work_items.push(SlimWorkItem {
                    comic: comic.clone(),
                    kind: SlimWorkKind::LooseDir {
                        chapter_dir: path,
                        chapter_name: name,
                    },
                });
            } else if path.is_file() && is_zip_archive(&path) {
                if archive_has_png_or_bmp_entries(&path) {
                    let chapter_name = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&name)
                        .to_string();
                    work_items.push(SlimWorkItem {
                        comic: comic.clone(),
                        kind: SlimWorkKind::ExistingCbz {
                            archive_path: path,
                            chapter_name,
                        },
                    });
                } else {
                    report.skipped_chapters += 1;
                }
            }
        }
    }

    let total = work_items.len();
    let mut affected_locations: HashSet<String> = HashSet::new();

    for (idx, item) in work_items.into_iter().enumerate() {
        let chapter_title = match &item.kind {
            SlimWorkKind::LooseDir { chapter_name, .. }
            | SlimWorkKind::ExistingCbz { chapter_name, .. } => chapter_name.clone(),
        };
        on_progress(&WebpSlimProgress {
            current: idx + 1,
            total,
            comic_title: item.comic.name.clone(),
            chapter_title: chapter_title.clone(),
            saved_bytes: report.saved_bytes,
        });

        let build_comic_info = |page_count: usize| crate::comic_info::ComicInfoMetadata {
            series: Some(item.comic.name.clone()),
            title: Some(chapter_title.clone()),
            number: crate::bookshelf::chapter_ordinal(&chapter_title),
            writer: item.comic.author.clone(),
            tags: item.comic.tags.clone(),
            web: item.comic.source_uri.clone(),
            page_count: Some(page_count),
            manga_rtl: if item.comic.reading_direction == ReadingDirection::Rtl {
                Some(true)
            } else if item.comic.prefs_customized {
                Some(false)
            } else {
                None
            },
            status: item.comic.series_status,
        };

        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let result = match item.kind {
            SlimWorkKind::LooseDir { chapter_dir, .. } => {
                let images = match crate::bookshelf::loose_page_snapshot(&chapter_dir) {
                    Ok(Some(images)) => images,
                    Ok(None) => {
                        report.skipped_chapters += 1;
                        report.skipped_mixed_chapters += 1;
                        continue;
                    }
                    Err(_) => {
                        report.failed_chapters += 1;
                        continue;
                    }
                };
                let candidates = slim_candidates(
                    images.iter().filter_map(|page| page.path.file_name()?.to_str()),
                );
                let output_cbz = crate::archive_stream::chapter_cbz_path(&chapter_dir);
                if candidates.is_empty() || output_cbz.exists() {
                    report.skipped_chapters += 1;
                    continue;
                }
                let result = build_slim_archive(
                    &output_cbz,
                    |writer| {
                        let mut before = 0u64;
                        let mut converted = false;
                        for image in &images {
                            let name = image.path.file_name().and_then(|s| s.to_str())
                                .ok_or_else(|| anyhow::anyhow!("无法识别文件名"))?;
                            let mut file = std::fs::File::open(&image.path)?;
                            let size = file.metadata()?.len();
                            before = before.saturating_add(size);
                            if let Some(target) = webp_target(name, &candidates)
                                .filter(|_| size <= 128 * 1024 * 1024)
                            {
                                let mut raw = Vec::new();
                                file.read_to_end(&mut raw)?;
                                if let Some(webp) = lossless_webp_if_smaller(&raw, name) {
                                    writer.start_file(target, options)?;
                                    writer.write_all(&webp)?;
                                    converted = true;
                                } else {
                                    writer.start_file(name, options)?;
                                    writer.write_all(&raw)?;
                                }
                            } else {
                                writer.start_file(name, options)?;
                                if std::io::copy(&mut file, writer)? != size {
                                    anyhow::bail!("图片大小发生变化");
                                }
                            }
                        }
                        let xml = crate::comic_info::generate_comic_info_xml(&build_comic_info(images.len()));
                        writer.start_file("ComicInfo.xml", options)?;
                        writer.write_all(xml.as_bytes())?;
                        Ok((before, images.len(), converted))
                    },
                    |tmp| {
                        if crate::bookshelf::loose_page_snapshot(&chapter_dir)?.as_ref() != Some(&images) {
                            anyhow::bail!("封包期间源目录有变化");
                        }
                        crate::archive_stream::publish_new_cbz(tmp, &output_cbz)?;
                        Ok(())
                    },
                );
                if matches!(result, Ok(Some(_))) {
                    if let LooseDirRetireOutcome::RolledBackCbz(err) = retire_packed_loose_dir_safely(
                        &chapter_dir,
                        &output_cbz,
                        &images,
                        &allowed_roots,
                        force_permanent_delete,
                        &pool,
                        Some(&item.comic.id),
                    )? {
                        if err.to_string().starts_with(RECYCLE_BIN_UNAVAILABLE_PREFIX) {
                            if !affected_locations.is_empty() {
                                let locations: Vec<String> = affected_locations.into_iter().collect();
                                let _ = sync_targeted_library_with_progress(
                                    &bookshelf_root,
                                    Some(&db_path),
                                    &extra_owned,
                                    Some(mc_path.as_path()),
                                    &locations,
                                    |_| true,
                                );
                            }
                            return Err(err);
                        }
                        report.failed_chapters += 1;
                        continue;
                    }
                }
                result
            }
            SlimWorkKind::ExistingCbz { archive_path, .. } => {
                let stamp = || -> Result<_> {
                    let meta = std::fs::symlink_metadata(&archive_path)?;
                    if !meta.is_file() {
                        anyhow::bail!("不是普通压缩包");
                    }
                    Ok((meta.len(), meta.modified()?))
                };
                let Ok(original) = stamp() else {
                    report.failed_chapters += 1;
                    continue;
                };
                build_slim_archive(
                    &archive_path,
                    |writer| {
                        let mut source = zip::ZipArchive::new(std::fs::File::open(&archive_path)?)?;
                        writer.set_raw_comment(source.comment().into());
                        let candidates = slim_candidates(source.file_names());
                        let mut converted = false;
                        let mut image_count = 0usize;
                        let mut has_comic_info = false;
                        for idx in 0..source.len() {
                            let mut entry = source.by_index(idx)?;
                            let name = entry.name().to_owned();
                            has_comic_info |= name.eq_ignore_ascii_case("ComicInfo.xml");
                            if entry.is_file() && crate::bookshelf::is_image_name_public(&name) {
                                image_count += 1;
                                if let Some(target) = webp_target(&name, &candidates)
                                    .filter(|_| !name.contains("__MACOSX") && entry.size() <= 128 * 1024 * 1024)
                                {
                                    let mut raw = Vec::new();
                                    entry.read_to_end(&mut raw)?;
                                    if let Some(webp) = lossless_webp_if_smaller(&raw, &name) {
                                        writer.start_file(target, options)?;
                                        writer.write_all(&webp)?;
                                        converted = true;
                                        continue;
                                    }
                                    // Reopen from the start for a byte-preserving compressed copy.
                                    drop(entry);
                                    writer.raw_copy_file(source.by_index(idx)?)?;
                                    continue;
                                }
                            }
                            writer.raw_copy_file(entry)?;
                        }
                        if !has_comic_info && image_count > 0 {
                            let xml = crate::comic_info::generate_comic_info_xml(&build_comic_info(image_count));
                            writer.start_file("ComicInfo.xml", options)?;
                            writer.write_all(xml.as_bytes())?;
                        }
                        Ok((original.0, image_count, converted))
                    },
                    |tmp| {
                        crate::archive_stream::evict_cached_zip_archive(&archive_path);
                        if stamp()? != original {
                            anyhow::bail!("瘦身期间原压缩包有变化");
                        }
                        // Same-directory rename keeps the original visible until replacement.
                        std::fs::rename(tmp, &archive_path)?;
                        Ok(())
                    },
                )
            }
        };

        match result {
            Ok(Some((before, after))) => {
                report.converted_chapters += 1;
                report.bytes_before = report.bytes_before.saturating_add(before);
                report.bytes_after = report.bytes_after.saturating_add(after);
                report.saved_bytes = report.bytes_before.saturating_sub(report.bytes_after);
                if !item.comic.location.trim().is_empty() {
                    affected_locations.insert(item.comic.location.clone());
                }
            }
            Ok(None) => report.skipped_chapters += 1,
            Err(err) => {
                eprintln!("[MangaShelf] 瘦身失败 {} {}: {err}", item.comic.name, chapter_title);
                report.failed_chapters += 1;
            }
        }
    }

    if report.converted_chapters > 0 && !affected_locations.is_empty() {
        if total > 0 {
            on_progress(&WebpSlimProgress {
                current: total,
                total,
                comic_title: "书库索引".to_string(),
                chapter_title: "正在刷新书库索引…".to_string(),
                saved_bytes: report.saved_bytes,
            });
        }
        let locations: Vec<String> = affected_locations.into_iter().collect();
        sync_targeted_library_with_progress(
            &bookshelf_root,
            Some(&db_path),
            &extra_owned,
            Some(mc_path.as_path()),
            &locations,
            |_| true,
        )?;
    }

    Ok(report)
}

pub fn database_storage_stats(database_path: impl AsRef<Path>) -> Result<DatabaseStorageStats> {
    let pool = UnifiedDbPool::for_db_path(database_path);
    pool.ensure_migrated()?;
    pool.with_reader(|db| db.storage_stats())
}

pub fn compact_library_database(database_path: impl AsRef<Path>) -> Result<DatabaseStorageStats> {
    let pool = UnifiedDbPool::for_db_path(database_path);
    pool.clear_readers();
    let stats = pool.with_writer(|db| db.compact())?;
    pool.clear_readers();
    Ok(stats)
}

pub fn set_comic_cover(
    bookshelf_root: impl AsRef<Path>,
    database_path: impl AsRef<Path>,
    comic_id: &str,
    source: impl AsRef<Path>,
) -> Result<Option<Comic>> {
    let pool = UnifiedDbPool::for_db_path(database_path);
    pool.ensure_migrated()?;
    if pool.with_reader(|db| db.get_comic(comic_id))?.is_none() {
        return Ok(None);
    }
    let cover = cover_or_source(
        bookshelf_root.as_ref(),
        comic_id,
        source.as_ref().to_path_buf(),
    );
    pool.with_writer(|db| db.update_comic_cover(comic_id, Some(&cover)))
}

pub fn cover_candidates(comic_directory: impl AsRef<Path>) -> Result<Vec<String>> {
    list_cover_candidates(comic_directory)
}

pub fn cache_stats(
    bookshelf_root: impl AsRef<Path>,
    extra_roots: &[impl AsRef<Path>],
) -> Result<CacheStats> {
    cache_stats_for_roots(
        std::iter::once(bookshelf_root.as_ref())
            .chain(extra_roots.iter().map(|path| path.as_ref())),
    )
}

pub fn clear_extract_cache(
    bookshelf_root: impl AsRef<Path>,
    extra_roots: &[impl AsRef<Path>],
    max_bytes: Option<u64>,
) -> Result<CacheStats> {
    let limit = max_bytes.or(Some(0));
    let mut freed = 0u64;
    for root in std::iter::once(bookshelf_root.as_ref())
        .chain(extra_roots.iter().map(|path| path.as_ref()))
    {
        freed += prune_extract_cache(root, limit)?.freed_bytes;
    }
    let mut summed = cache_stats(bookshelf_root, extra_roots)?;
    summed.freed_bytes = freed;
    Ok(summed)
}

fn cache_stats_for_roots<'a>(roots: impl Iterator<Item = &'a Path>) -> Result<CacheStats> {
    let mut bytes = 0u64;
    let mut folders = 0usize;
    let mut extract_bytes = 0u64;
    let mut page_thumbs_bytes = 0u64;
    let mut remote_covers_bytes = 0u64;
    let mut dedup_trash_bytes = 0u64;
    for root in roots {
        let stats = extract_cache_stats(root)?;
        bytes += stats.bytes;
        folders += stats.folders;
        extract_bytes += stats.extract_bytes;
        page_thumbs_bytes += stats.page_thumbs_bytes;
        remote_covers_bytes += stats.remote_covers_bytes;
        dedup_trash_bytes += stats.dedup_trash_bytes;
    }
    Ok(CacheStats {
        bytes,
        folders,
        freed_bytes: 0,
        extract_bytes,
        page_thumbs_bytes,
        remote_covers_bytes,
        dedup_trash_bytes,
    })
}

fn cache_root_for(path: &Path, main_root: &Path, extra_roots: &[PathBuf]) -> PathBuf {
    extra_roots
        .iter()
        .find(|root| path_is_under(path, root))
        .cloned()
        .filter(|root| !root.as_os_str().is_empty())
        .unwrap_or_else(|| {
            if path_is_under(path, main_root) {
                main_root.to_path_buf()
            } else {
                path.parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| main_root.to_path_buf())
            }
        })
}

fn flush_scanned_commits_batch(
    pool: &UnifiedDbPool,
    pending: &mut Vec<ScannedComicCommit>,
    failed: &mut usize,
    failed_items: &mut Vec<ScanFailure>,
) {
    if pending.is_empty() {
        return;
    }
    let batch = std::mem::take(pending);
    if pool
        .with_writer(|db| db.commit_scanned_comics_batch(&batch))
        .is_ok()
    {
        return;
    }
    if let Err(pool_err) = pool.with_writer(|db| {
        for item in &batch {
            if let Err(error) = db.commit_scanned_comics_batch(std::slice::from_ref(item)) {
                *failed += 1;
                failed_items.push(ScanFailure {
                    title: item.comic.name.clone(),
                    error: error.to_string(),
                });
            }
        }
        Ok(())
    }) {
        for item in &batch {
            *failed += 1;
            failed_items.push(ScanFailure {
                title: item.comic.name.clone(),
                error: pool_err.to_string(),
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_local_scan(
    pool: &UnifiedDbPool,
    comic: &mut Comic,
    local: &crate::domain::LocalManga,
    precomputed_cheap: Option<(String, String)>,
    previous_fingerprint: Option<&str>,
    stored_cheap: Option<&str>,
    bookshelf_root: &Path,
    extra_roots: &[PathBuf],
    shelf_mode: ShelfUpdateMode,
    scan_stamp: &str,
) -> Result<PreparedScanOutcome> {
    let previous_chapters = comic.chapter_count;
    let original_cover = comic.cover_path.clone();
    let (cheap_raw, cheap_digest) = match precomputed_cheap {
        Some(pair) => pair,
        None => {
            let raw = if local.cheap_signature.is_empty() {
                cheap_signature(&local.directory)?
            } else {
                local.cheap_signature.clone()
            };
            let digest = digest_v2(&raw);
            (raw, digest)
        }
    };
    let same_directory = comic
        .local_path
        .as_ref()
        .is_some_and(|path| same_path(path, &local.directory));
    let cheap_matches =
        stored_cheap == Some(cheap_digest.as_str()) || stored_cheap == Some(cheap_raw.as_str());
    if same_directory
        && cheap_matches
        && previous_fingerprint.is_some()
        && comic.scan_status == ScanStatus::Matched
        && comic.chapter_count > 0
    {
        let cheap_upgrade =
            (stored_cheap != Some(cheap_digest.as_str())).then(|| (comic.id.clone(), cheap_digest));
        return Ok(PreparedScanOutcome::Unchanged {
            cheap_upgrade,
            fingerprint_upgrade: None,
        });
    }

    let fingerprint = manga_directory_fingerprint(&local.directory)?;
    let can_reuse_index = same_directory
        && previous_fingerprint == Some(fingerprint.as_str())
        && comic.scan_status == ScanStatus::Matched
        && comic.chapter_count > 0;

    if can_reuse_index {
        let cheap_upgrade =
            (stored_cheap != Some(cheap_digest.as_str())).then(|| (comic.id.clone(), cheap_digest));
        let fingerprint_upgrade = previous_fingerprint
            .is_some_and(|value| !value.starts_with("v2:"))
            .then(|| (comic.id.clone(), fingerprint));
        return Ok(PreparedScanOutcome::Unchanged {
            cheap_upgrade,
            fingerprint_upgrade,
        });
    }

    let stored = pool.with_reader(|db| db.list_chapters_for_comic(&comic.id))?;
    let mut chapters = scan_comic_chapters_reusing(&comic.id, &local.directory, &stored)?;
    if chapters.is_empty() && comic.scan_status == ScanStatus::Imported {
        return Ok(PreparedScanOutcome::Unchanged {
            cheap_upgrade: None,
            fingerprint_upgrade: None,
        });
    }
    if chapters.is_empty() && previous_fingerprint.is_none() && comic.chapter_count == 0 {
        return Ok(PreparedScanOutcome::SkippedEmpty);
    }
    merge_chapter_progress(&mut chapters, &stored);
    comic.chapter_count = chapters.len();
    comic.image_count = chapters.iter().map(|chapter| chapter.page_count).sum();
    comic.latest_chapter_title = latest_chapter_title(&chapters);

    if comic.name.trim().is_empty() || comic.name == comic.location {
        comic.name = local.title.clone();
    }
    comic.location = local.title.clone();
    comic.local_path = Some(local.directory.clone());

    if let Some(info) = crate::comic_info::read_comic_info_for_comic_path(&local.directory) {
        if comic.author.as_deref().map(str::trim).unwrap_or("").is_empty() {
            if let Some(writer) = info.writer {
                comic.author = Some(writer);
            }
        }
        if comic.series_status.is_none() {
            if let Some(status) = info.status {
                comic.series_status = Some(status);
            }
        }
        for tag in info.tags {
            if !comic
                .tags
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&tag))
            {
                comic.tags.push(tag);
            }
        }
        if previous_fingerprint.is_none() && comic.last_read_at.is_none() {
            if info.manga_rtl == Some(true) && !comic.prefs_customized {
                comic.reading_direction = ReadingDirection::Rtl;
                comic.prefs_customized = true;
            }
            if let Some(series) = info.series.filter(|s| !s.trim().is_empty()) {
                if comic.name.trim().is_empty() || comic.name == local.title {
                    comic.name = series;
                }
            }
        } else if info.manga_rtl == Some(true)
            && !comic.prefs_customized
            && comic.last_read_at.is_none()
        {
            comic.reading_direction = ReadingDirection::Rtl;
            comic.prefs_customized = true;
        }
    }
    if comic
        .cover_path
        .as_ref()
        .is_none_or(|path| !path.exists())
    {
        let cover_root = cache_root_for(&local.directory, bookshelf_root, extra_roots);
        comic.cover_path = find_first_image_page_in(&local.directory, Some(&cover_root))?
            .map(|source| cover_or_source(&cover_root, &comic.id, source))
            .filter(|path| {
                !path.as_os_str().is_empty()
                    && !crate::archive_stream::is_zip_page_token(&path.to_string_lossy())
            });
    }
    comic.scan_status = ScanStatus::Matched;
    if let ShelfUpdateMode::TrackNewFolders { is_new_book } = shelf_mode {
        apply_shelf_update_note(
            comic,
            &stored,
            &mut chapters,
            previous_chapters,
            is_new_book,
            scan_stamp,
        );
    }
    Ok(PreparedScanOutcome::Commit(Box::new(ScannedComicCommit {
        expected_existing: false,
        original_cover,
        comic: comic.clone(),
        chapters: Some(chapters),
        fingerprint: Some(fingerprint),
        cheap_signature: Some(cheap_digest),
    })))
}

fn normalize_title(title: &str) -> String {
    title
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn chapter_path_stem_key(path: &Path) -> String {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .trim();
    if file_name.is_empty() {
        return String::new();
    }
    let stripped = if crate::bookshelf::is_archive_file(path) {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(file_name)
            .trim()
    } else {
        file_name
    };
    stripped.to_lowercase()
}

fn same_chapter_identity_across_pack(previous: &Chapter, current: &Chapter) -> bool {
    if previous.id == current.id || same_path(&previous.path, &current.path) {
        return true;
    }
    if let (Some(pp), Some(cp)) = (previous.path.parent(), current.path.parent()) {
        if same_path(pp, cp) {
            let prev_stem = chapter_path_stem_key(&previous.path);
            let curr_stem = chapter_path_stem_key(&current.path);
            if !prev_stem.is_empty() && prev_stem == curr_stem {
                return true;
            }
        }
    }
    false
}

pub fn merge_chapter_progress(chapters: &mut [Chapter], stored: &[Chapter]) {
    for chapter in chapters.iter_mut() {
        if let Some(previous) = stored
            .iter()
            .find(|item| item.id == chapter.id)
            .or_else(|| stored.iter().find(|item| same_path(&item.path, &chapter.path)))
            .or_else(|| {
                stored
                    .iter()
                    .find(|item| same_chapter_identity_across_pack(item, chapter))
            })
            .or_else(|| stored.iter().find(|item| item.title == chapter.title))
        {
            chapter.read_progress_page = previous.read_progress_page;
            chapter.is_updated = previous.is_updated;
        }
    }
}

fn reconcile_update_note_with_chapters(comic: &mut Comic, chapters: &[Chapter]) {
    if parse_update_note_count(comic.shelf_update_note.as_deref()).is_none() {
        return;
    }
    let actual_updated = chapters.iter().filter(|chapter| chapter.is_updated).count();
    comic.shelf_update_note = if actual_updated > 0 {
        Some(format!("更新了{actual_updated}话"))
    } else {
        None
    };
}

fn apply_shelf_update_note(
    comic: &mut Comic,
    stored: &[Chapter],
    chapters: &mut [Chapter],
    previous_chapters: usize,
    is_new_book: bool,
    stamp: &str,
) {
    if is_new_book {
        comic.shelf_updated_at = Some(stamp.to_string());
        comic.shelf_update_note = Some("新书".to_string());
        return;
    }
    let can_detect_new = !stored.is_empty() || previous_chapters > 0;
    let new_folders = if can_detect_new {
        mark_and_count_new_chapter_folders(stored, chapters, previous_chapters)
    } else {
        0
    };
    if can_detect_new && new_folders > 0 {
        let total_updated = chapters.iter().filter(|chapter| chapter.is_updated).count();
        let badge_count = total_updated.max(new_folders);
        comic.shelf_updated_at = Some(stamp.to_string());
        comic.shelf_update_note = Some(format!("更新了{badge_count}话"));
    } else {
        if !stored.iter().any(|chapter| chapter.is_updated) {
            let _ = backfill_updated_chapters_from_note(
                chapters,
                comic.shelf_update_note.as_deref(),
                comic.last_read_chapter_id.as_deref(),
            );
        }
        reconcile_update_note_with_chapters(comic, chapters);
    }
}

fn mark_and_count_new_chapter_folders(
    stored: &[Chapter],
    chapters: &mut [Chapter],
    previous_chapters: usize,
) -> usize {
    if !stored.is_empty() {
        let mut count = 0;
        for chapter in chapters.iter_mut() {
            let existed = stored
                .iter()
                .any(|previous| same_chapter_identity_across_pack(previous, chapter));
            if !existed {
                chapter.is_updated = true;
                count += 1;
            }
        }
        return count;
    }
    if previous_chapters > 0 && chapters.len() > previous_chapters {
        let added = chapters.len() - previous_chapters;
        for chapter in chapters.iter_mut().rev().take(added) {
            chapter.is_updated = true;
        }
        return added;
    }
    0
}

fn parse_update_note_count(note: Option<&str>) -> Option<usize> {
    let text = note?.trim();
    let digits = text
        .strip_prefix("更新了")
        .or_else(|| text.strip_prefix("新增"))?
        .strip_suffix("话")?
        .trim();
    digits.parse::<usize>().ok().filter(|&n| n > 0)
}

fn backfill_updated_chapters_from_note(
    chapters: &mut [Chapter],
    note: Option<&str>,
    last_read_chapter_id: Option<&str>,
) -> bool {
    if chapters.is_empty() || chapters.iter().any(|chapter| chapter.is_updated) {
        return false;
    }
    let Some(target_count) = parse_update_note_count(note) else {
        return false;
    };
    let mut marked = 0usize;
    for chapter in chapters.iter_mut().rev() {
        if marked >= target_count {
            break;
        }
        if chapter.special_kind == crate::domain::ChapterKind::Regular
            && chapter.read_progress_page == 0
            && last_read_chapter_id != Some(chapter.id.as_str())
        {
            chapter.is_updated = true;
            marked += 1;
        }
    }
    if marked == 0 {
        for chapter in chapters.iter_mut().rev().take(target_count) {
            chapter.is_updated = true;
            marked += 1;
        }
    }
    marked > 0
}

fn latest_chapter_title(chapters: &[Chapter]) -> Option<String> {
    chapters
        .iter()
        .rev()
        .find(|chapter| chapter.special_kind == crate::domain::ChapterKind::Regular)
        .or_else(|| chapters.last())
        .map(|chapter| chapter.title.clone())
}

fn path_display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn scan_creates_library_from_local_folders_and_is_idempotent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("孤独摇滚").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");

        let first = scan_library(&root, Some(&db_path)).expect("first scan");
        assert_eq!(first.scanned, 1);
        assert_eq!(first.added, 1);
        assert_eq!(first.updated, 0);
        assert_eq!(first.comics[0].name, "孤独摇滚");
        assert_eq!(first.comics[0].chapter_count, 1);
        assert_eq!(first.comics[0].scan_status, ScanStatus::Matched);
        assert!(first.comics[0].cover_path.is_some());

        let second = scan_library(&root, Some(&db_path)).expect("second scan");
        assert_eq!(second.added, 0);
        assert_eq!(second.updated, 0);
        assert_eq!(second.unchanged, 1);
        assert_eq!(second.comics.len(), 1);
        assert_eq!(second.comics[0].id, first.comics[0].id);
    }

    #[test]
    fn scan_preserves_progress_and_custom_metadata() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("测试漫画").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        for n in 1..=5 {
            fs::write(chapter.join(format!("{n:03}.jpg")), b"image").expect("page");
        }
        let db_path = temp.path().join("library.sqlite");

        let scanned = scan_library(&root, Some(&db_path)).expect("scan");
        let comic_id = scanned.comics[0].id.clone();
        let chapter_id = format!("{comic_id}::第01话");
        save_read_progress(&db_path, &comic_id, &chapter_id, 4).expect("progress");
        update_comic_metadata(
            &db_path,
            &comic_id,
            Some("自定义书名".into()),
            Some("作者A".into()),
            Some(vec!["标签".into()]),
        )
        .expect("meta");
        set_comic_favorite(&db_path, &comic_id, true).expect("fav");

        fs::write(chapter.join("006.jpg"), b"image").expect("new page");
        let again = scan_library(&root, Some(&db_path)).expect("rescan");
        let comic = &again.comics[0];
        assert_eq!(comic.name, "自定义书名");
        assert_eq!(comic.author.as_deref(), Some("作者A"));
        assert_eq!(comic.tags, vec!["标签"]);
        assert!(comic.favorited);
        assert_eq!(comic.read_progress_page, 4);
        assert_eq!(
            comic.last_read_chapter_id.as_deref(),
            Some(chapter_id.as_str())
        );

        let chapters =
            scan_chapters_with_progress(&comic_id, root.join("测试漫画"), Some(&db_path))
                .expect("chapters");
        assert_eq!(chapters[0].read_progress_page, 4);
    }

    #[test]
    fn scan_marks_missing_without_deleting_user_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let keep = root.join("还在").join("第01话");
        let gone = root.join("已挪走").join("第01话");
        fs::create_dir_all(&keep).expect("keep");
        fs::create_dir_all(&gone).expect("gone");
        fs::write(keep.join("001.jpg"), b"image").expect("keep page");
        fs::write(gone.join("001.jpg"), b"image").expect("gone page");
        let db_path = temp.path().join("library.sqlite");

        scan_library(&root, Some(&db_path)).expect("first");
        fs::remove_dir_all(root.join("已挪走")).expect("move away");
        let after = scan_library(&root, Some(&db_path)).expect("second");

        assert_eq!(after.scanned, 1);
        assert_eq!(after.missing, 1);
        assert!(root.join("还在").join("第01话").join("001.jpg").exists());
        let missing = after
            .comics
            .iter()
            .find(|comic| comic.scan_status == ScanStatus::Missing)
            .expect("missing comic");
        assert_eq!(missing.location, "已挪走");
    }

    #[test]
    fn missing_comic_retains_chapter_progress_when_folder_returns() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let ch1 = root.join("暂移漫画").join("第01话");
        let ch2 = root.join("暂移漫画").join("第02话");
        fs::create_dir_all(&ch1).expect("ch1");
        fs::create_dir_all(&ch2).expect("ch2");
        for n in 1..=9 {
            fs::write(ch1.join(format!("{n:03}.jpg")), b"image").expect("page1");
            fs::write(ch2.join(format!("{n:03}.jpg")), b"image").expect("page2");
        }
        let db_path = temp.path().join("library.sqlite");

        let first = scan_library(&root, Some(&db_path)).expect("first");
        let comic_id = first.comics[0].id.clone();
        let ch1_id = format!("{comic_id}::第01话");
        let ch2_id = format!("{comic_id}::第02话");
        save_read_progress(&db_path, &comic_id, &ch1_id, 8).expect("progress ch1");
        save_read_progress(&db_path, &comic_id, &ch2_id, 3).expect("progress ch2");

        let backup = temp.path().join("暂移漫画-备份");
        fs::rename(root.join("暂移漫画"), &backup).expect("move out");
        let missing_scan = scan_library(&root, Some(&db_path)).expect("missing scan");
        assert_eq!(missing_scan.missing, 1);

        fs::rename(&backup, root.join("暂移漫画")).expect("move back");
        let restored_scan = scan_library(&root, Some(&db_path)).expect("restored scan");
        assert_eq!(restored_scan.missing, 0);
        let chapters = load_or_scan_chapters(
            &comic_id,
            root.join("暂移漫画"),
            Some(&db_path),
            false,
        )
        .expect("chapters");
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].read_progress_page, 8);
        assert_eq!(chapters[1].read_progress_page, 3);
    }

    #[test]
    fn load_library_reads_index_without_scanning() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("已索引").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");
        scan_library(&root, Some(&db_path)).expect("scan");

        fs::write(chapter.join("002.jpg"), b"image").expect("new page not scanned");
        let loaded = load_library(&root, Some(&db_path)).expect("load");
        assert_eq!(loaded.comics.len(), 1);
        assert_eq!(loaded.comics[0].image_count, 1);
    }

    #[test]
    fn matches_legacy_index_entries_by_title() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("婚纱之中待到花火散去").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");

        let db = LibraryDatabase::open(&db_path).expect("db");
        db.migrate().expect("migrate");
        let mut legacy = Comic::from_local_directory("占位", temp.path().join("unused"));
        legacy.id = "cp:hzzsddhhshct".to_string();
        legacy.name = "婚纱之中待到花火散去".to_string();
        legacy.location = "婚纱之中待到花火散去".to_string();
        legacy.local_path = None;
        legacy.scan_status = ScanStatus::Imported;
        db.upsert_comic(&legacy).expect("seed");
        drop(db);

        let scanned = scan_library(&root, Some(&db_path)).expect("scan");
        assert_eq!(scanned.comics.len(), 1);
        assert_eq!(scanned.comics[0].id, "cp:hzzsddhhshct");
        assert_eq!(scanned.comics[0].scan_status, ScanStatus::Matched);
        assert_eq!(scanned.added, 0);
        assert_eq!(scanned.updated, 1);
    }

    #[test]
    fn load_chapters_reuses_index_until_forced() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("索引书").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");
        let scanned = scan_library(&root, Some(&db_path)).expect("scan");
        let comic_id = scanned.comics[0].id.clone();
        let db = LibraryDatabase::open(&db_path).expect("db");
        db.migrate().expect("migrate");
        let mut stored = db.list_chapters_for_comic(&comic_id).expect("stored");
        stored[0].page_count = 99;
        db.replace_chapters_for_comic(&comic_id, &stored)
            .expect("tamper");
        drop(db);

        let cached = load_or_scan_chapters(
            &comic_id,
            root.join("索引书"),
            Some(&db_path),
            false,
        )
        .expect("cached");
        assert_eq!(cached[0].page_count, 99);

        let forced = load_or_scan_chapters(
            &comic_id,
            root.join("索引书"),
            Some(&db_path),
            true,
        )
        .expect("forced");
        assert_eq!(forced[0].page_count, 1);
    }

    #[test]
    fn deletes_missing_comic_from_index_only() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("可删").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");
        let scanned = scan_library(&root, Some(&db_path)).expect("scan");
        let comic_id = scanned.comics[0].id.clone();
        fs::remove_dir_all(root.join("可删")).expect("remove files");
        let after = scan_library(&root, Some(&db_path)).expect("missing");
        assert_eq!(after.missing, 1);
        delete_library_comic(&db_path, &comic_id).expect("delete");
        let loaded = load_library(&root, Some(&db_path)).expect("load");
        assert!(loaded.comics.is_empty());
        assert!(!root.join("可删").exists());
    }

    #[test]
    fn load_does_not_create_missing_bookshelf() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("missing-shelf");
        let loaded = load_library(&root, None::<&Path>).expect("load");
        assert!(!root.exists());
        assert!(loaded.comics.is_empty());
    }

    #[test]
    fn extra_roots_with_same_title_stay_separate() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("main");
        let extra = temp.path().join("extra");
        let main_chapter = root.join("同名").join("第01话");
        let extra_chapter = extra.join("同名").join("第01话");
        fs::create_dir_all(&main_chapter).expect("main");
        fs::create_dir_all(&extra_chapter).expect("extra");
        fs::write(main_chapter.join("001.jpg"), b"image").expect("main page");
        fs::write(extra_chapter.join("001.jpg"), b"image").expect("extra page");
        let db_path = temp.path().join("library.sqlite");

        let scanned = scan_library_with_progress(
            &root,
            Some(&db_path),
            &[extra.as_path()],
            |_| true,
        )
        .expect("scan");
        assert_eq!(scanned.added, 2);
        assert_eq!(scanned.comics.len(), 2);
        let paths: Vec<_> = scanned
            .comics
            .iter()
            .filter_map(|comic| comic.local_path.as_ref())
            .collect();
        assert_eq!(paths.len(), 2);
        assert_ne!(paths[0], paths[1]);
    }

    #[test]
    fn scan_includes_extra_bookshelf_roots() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("main");
        let extra = temp.path().join("extra");
        let main_chapter = root.join("主库漫画").join("第01话");
        let extra_chapter = extra.join("额外漫画").join("第01话");
        fs::create_dir_all(&main_chapter).expect("main");
        fs::create_dir_all(&extra_chapter).expect("extra");
        fs::write(main_chapter.join("001.jpg"), b"image").expect("main page");
        fs::write(extra_chapter.join("001.jpg"), b"image").expect("extra page");
        let db_path = temp.path().join("library.sqlite");

        let scanned = scan_library_with_progress(
            &root,
            Some(&db_path),
            &[extra.as_path()],
            |_| true,
        )
        .expect("scan extras");
        assert_eq!(scanned.added, 2);
        let names: Vec<_> = scanned
            .comics
            .iter()
            .map(|comic| comic.name.as_str())
            .collect();
        assert!(names.contains(&"主库漫画"));
        assert!(names.contains(&"额外漫画"));
    }

    #[test]
    fn rescan_picks_up_new_pages_when_chapter_changes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("变页书").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");
        let first = scan_library(&root, Some(&db_path)).expect("first");
        assert_eq!(first.comics[0].image_count, 1);

        fs::write(chapter.join("002.jpg"), b"image").expect("new page");
        let again = scan_library(&root, Some(&db_path)).expect("rescan");
        assert_eq!(again.comics[0].image_count, 2);
        assert_eq!(again.updated, 1);
    }

    #[test]
    fn baseline_scan_imports_without_marking_recent_updates() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        for name in ["已有甲", "已有乙"] {
            let chapter = root.join(name).join("第01话");
            fs::create_dir_all(&chapter).expect("chapter");
            fs::write(chapter.join("001.jpg"), b"image").expect("page");
        }
        let db_path = temp.path().join("library.sqlite");

        let first = scan_library(&root, Some(&db_path)).expect("first");
        assert_eq!(first.added, 2);
        assert!(first.established_baseline);
        assert!(first.baseline_completed);
        assert!(
            first
                .comics
                .iter()
                .all(|comic| comic.shelf_updated_at.is_none() && comic.shelf_update_note.is_none()),
            "baseline import must not flood 最近更新"
        );

        let unchanged = scan_library(&root, Some(&db_path)).expect("second");
        assert_eq!(unchanged.added, 0);
        assert_eq!(unchanged.updated, 0);
        assert!(!unchanged.established_baseline);
        assert!(unchanged.baseline_completed);
        assert!(unchanged.comics.iter().all(|comic| comic.shelf_updated_at.is_none()));
    }

    #[test]
    fn after_baseline_only_new_book_and_chapter_folders_mark_updates() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("连载书").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");

        let first = scan_library(&root, Some(&db_path)).expect("baseline");
        assert!(first.established_baseline);
        assert!(first.comics[0].shelf_update_note.is_none());

        let second_chapter = root.join("连载书").join("第02话");
        fs::create_dir_all(&second_chapter).expect("chapter 2");
        fs::write(second_chapter.join("001.jpg"), b"image").expect("page");
        let again = scan_library(&root, Some(&db_path)).expect("new chapter");
        assert_eq!(again.updated, 1);
        let note = again.comics[0].shelf_update_note.clone().unwrap_or_default();
        assert_eq!(note, "更新了1话");
        assert!(again.comics[0].shelf_updated_at.is_some());

        let new_book = root.join("新书文件夹").join("第01话");
        fs::create_dir_all(&new_book).expect("new book");
        fs::write(new_book.join("001.jpg"), b"image").expect("page");
        let with_new_book = scan_library(&root, Some(&db_path)).expect("new book");
        let fresh = with_new_book
            .comics
            .iter()
            .find(|comic| comic.name == "新书文件夹")
            .expect("new title");
        assert_eq!(fresh.shelf_update_note.as_deref(), Some("新书"));
        assert!(fresh.shelf_updated_at.is_some());
        let old = with_new_book
            .comics
            .iter()
            .find(|comic| comic.name == "连载书")
            .expect("old title");
        assert_eq!(old.shelf_update_note.as_deref(), Some(note.as_str()));
    }

    #[test]
    fn extra_pages_and_file_writes_do_not_mark_recent_updates() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("旧书").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");
        scan_library(&root, Some(&db_path)).expect("baseline");

        fs::write(chapter.join("002.jpg"), b"image").expect("new page");
        let after_pages = scan_library(&root, Some(&db_path)).expect("pages");
        assert_eq!(after_pages.comics[0].image_count, 2);
        assert!(after_pages.comics[0].shelf_updated_at.is_none());
        assert!(after_pages.comics[0].shelf_update_note.is_none());

        fs::write(chapter.join("001.jpg"), b"image-replaced").expect("touch");
        let after_touch = scan_library(&root, Some(&db_path)).expect("touch");
        assert!(after_touch.comics[0].shelf_updated_at.is_none());
        assert!(after_touch.comics[0].shelf_update_note.is_none());
    }

    #[test]
    fn cancelled_first_scan_does_not_establish_baseline() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        for name in ["甲", "乙", "丙"] {
            let chapter = root.join(name).join("第01话");
            fs::create_dir_all(&chapter).expect("chapter");
            fs::write(chapter.join("001.jpg"), b"image").expect("page");
        }
        let db_path = temp.path().join("library.sqlite");
        let result =
            scan_library_with_progress(&root, Some(&db_path), &[] as &[&Path], |progress| {
                progress.scanned < 1
            })
            .expect("scan");
        assert_eq!(result.added, 1);
        assert!(!result.established_baseline);
        assert!(!result.baseline_completed);
        assert!(result.comics.iter().all(|comic| comic.shelf_updated_at.is_none()));

        let finished = scan_library(&root, Some(&db_path)).expect("finish baseline");
        assert!(finished.established_baseline);
        assert!(finished.baseline_completed);
        assert!(finished.comics.iter().all(|comic| comic.shelf_updated_at.is_none()));
    }

    #[test]
    fn rescan_after_baseline_keeps_page_changes_off_the_update_strip() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let chapter = root.join("变页书").join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");
        let first = scan_library(&root, Some(&db_path)).expect("first");
        assert!(first.comics[0].shelf_updated_at.is_none());

        fs::write(chapter.join("002.jpg"), b"image").expect("new page");
        let again = scan_library(&root, Some(&db_path)).expect("rescan");
        assert_eq!(again.comics[0].image_count, 2);
        assert_eq!(again.updated, 1);
        assert!(again.comics[0].shelf_updated_at.is_none());
    }

    #[test]
    fn scan_progress_can_stop_early() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        for name in ["甲", "乙", "丙"] {
            let chapter = root.join(name).join("第01话");
            fs::create_dir_all(&chapter).expect("chapter");
            fs::write(chapter.join("001.jpg"), b"image").expect("page");
        }
        let db_path = temp.path().join("library.sqlite");
        let result = scan_library_with_progress(
            &root,
            Some(&db_path),
            &[] as &[&Path],
            |progress| progress.scanned < 1,
        )
        .expect("scan");
        assert_eq!(result.added, 1);
        assert!(result.comics.len() <= 2);
    }

    #[test]
    fn targeted_sync_only_scans_updated_mangas() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        for name in ["漫画甲", "漫画乙"] {
            let chapter = root.join(name).join("第01话");
            fs::create_dir_all(&chapter).expect("chapter");
            fs::write(chapter.join("001.jpg"), b"image").expect("page");
        }
        let db_path = temp.path().join("library.sqlite");
        let mc_path = temp.path().join("MangaCon.dat");
        scan_library(&root, Some(&db_path)).expect("baseline");

        let new_chapter = root.join("漫画甲").join("第02话");
        fs::create_dir_all(&new_chapter).expect("new chapter");
        fs::write(new_chapter.join("001.webp"), b"image").expect("page");

        let synced = sync_targeted_library_with_progress(
            &root,
            Some(&db_path),
            &[] as &[&Path],
            Some(&mc_path),
            &["漫画甲".to_string()],
            |_| true,
        )
        .expect("targeted sync");
        assert_eq!(synced.scanned, 1);
        assert_eq!(synced.updated, 1);
        assert_eq!(synced.unchanged, 1);
        let updated = synced
            .comics
            .iter()
            .find(|comic| comic.location == "漫画甲")
            .expect("漫画甲");
        assert_eq!(updated.chapter_count, 2);
        assert_eq!(updated.shelf_update_note.as_deref(), Some("更新了1话"));
    }

    #[test]
    fn marks_updated_chapters_with_badge_and_clears_cover_note_when_read() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let ch1 = root.join("追更漫画").join("第01话");
        fs::create_dir_all(&ch1).expect("ch1");
        fs::write(ch1.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");

        // 1. Baseline scan
        let baseline = scan_library(&root, Some(&db_path)).expect("baseline");
        let comic_id = baseline.comics[0].id.clone();
        assert!(baseline.comics[0].shelf_update_note.is_none());

        // 2. Add two new chapters after baseline
        for name in ["第02话", "第03话"] {
            let dir = root.join("追更漫画").join(name);
            fs::create_dir_all(&dir).expect("new ch");
            fs::write(dir.join("001.jpg"), b"image").expect("page");
        }
        let updated_scan = scan_library(&root, Some(&db_path)).expect("updated scan");
        assert_eq!(
            updated_scan.comics[0].shelf_update_note.as_deref(),
            Some("更新了2话")
        );

        let chapters = load_or_scan_chapters(
            &comic_id,
            root.join("追更漫画"),
            Some(&db_path),
            false,
        )
        .expect("chapters");
        assert_eq!(chapters.len(), 3);
        assert!(!chapters[0].is_updated, "第01话 should not be marked updated");
        assert!(chapters[1].is_updated, "第02话 should be marked updated");
        assert!(chapters[2].is_updated, "第03话 should be marked updated");

        // 3. Read 第02话 -> 第02话 badge clears, 第03话 remains updated, cover note becomes 更新了1话
        let after_ch2 = save_read_progress(&db_path, &comic_id, &chapters[1].id, 0)
            .expect("save ch2")
            .expect("comic after ch2");
        assert_eq!(after_ch2.shelf_update_note.as_deref(), Some("更新了1话"));

        let chapters_after_ch2 = load_or_scan_chapters(
            &comic_id,
            root.join("追更漫画"),
            Some(&db_path),
            false,
        )
        .expect("chapters after ch2");
        assert!(!chapters_after_ch2[1].is_updated);
        assert!(chapters_after_ch2[2].is_updated);

        // 4. Read 第03话 -> all updated chapters read, cover note is cleared
        let after_ch3 = save_read_progress(&db_path, &comic_id, &chapters[2].id, 0)
            .expect("save ch3")
            .expect("comic after ch3");
        assert!(
            after_ch3.shelf_update_note.is_none(),
            "cover update note should be cleared after reading the latest updated chapter"
        );
        let chapters_after_ch3 = load_or_scan_chapters(
            &comic_id,
            root.join("追更漫画"),
            Some(&db_path),
            false,
        )
        .expect("chapters after ch3");
        assert!(chapters_after_ch3.iter().all(|ch| !ch.is_updated));
    }

    #[test]
    fn dismiss_comic_update_and_dismiss_all_preserve_shelf_updated_at() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let ch1 = root.join("漫画A").join("第01话");
        let ch2 = root.join("漫画B").join("第01话");
        fs::create_dir_all(&ch1).expect("ch1");
        fs::create_dir_all(&ch2).expect("ch2");
        fs::write(ch1.join("001.jpg"), b"image").expect("page");
        fs::write(ch2.join("001.jpg"), b"image").expect("page");
        let db_path = temp.path().join("library.sqlite");

        scan_library(&root, Some(&db_path)).expect("baseline");

        let ch1_new = root.join("漫画A").join("第02话");
        let ch2_new = root.join("漫画B").join("第02话");
        fs::create_dir_all(&ch1_new).expect("ch1 new");
        fs::create_dir_all(&ch2_new).expect("ch2 new");
        fs::write(ch1_new.join("001.jpg"), b"image").expect("page");
        fs::write(ch2_new.join("001.jpg"), b"image").expect("page");

        let updated = scan_library(&root, Some(&db_path)).expect("updated");
        let comic_a = updated
            .comics
            .iter()
            .find(|c| c.name == "漫画A")
            .expect("comic A");
        assert_eq!(comic_a.shelf_update_note.as_deref(), Some("更新了1话"));
        let stamp_a = comic_a.shelf_updated_at.clone();
        assert!(stamp_a.is_some());

        let dismissed_a = dismiss_comic_update(&db_path, &comic_a.id)
            .expect("dismiss A")
            .expect("some A");
        assert!(dismissed_a.shelf_update_note.is_none());
        assert_eq!(dismissed_a.shelf_updated_at, stamp_a);
        let chapters_a = load_or_scan_chapters(
            &comic_a.id,
            root.join("漫画A"),
            Some(&db_path),
            false,
        )
        .expect("chapters A");
        assert!(chapters_a.iter().all(|ch| !ch.is_updated));

        let all_after = dismiss_all_comic_updates(&db_path).expect("dismiss all");
        assert!(all_after.iter().all(|c| c.shelf_update_note.is_none()));
        assert!(all_after.iter().all(|c| c.shelf_updated_at.is_some()));
    }

    #[test]
    fn scan_enriches_metadata_and_rtl_from_cbz_comic_info_xml() {
        use std::io::Write;
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("bookshelf");
        let comic_dir = root.join("迷宫饭");
        fs::create_dir_all(&comic_dir).expect("comic dir");
        let cbz_path = comic_dir.join("001.cbz");
        {
            let file = fs::File::create(&cbz_path).expect("create cbz");
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("ComicInfo.xml", opts).expect("xml");
            zip.write_all(
                r#"<ComicInfo><Series>迷宫饭</Series><Title>第1话 水煮大蝎子</Title><Number>1</Number><Writer>九井谅子</Writer><Genre>奇幻, 美食</Genre><Manga>YesAndRightToLeft</Manga></ComicInfo>"#
                    .as_bytes(),
            )
            .expect("write xml");
            zip.start_file("001.png", opts).expect("img");
            zip.write_all(b"\x89PNG\r\n\x1a\n00000000").expect("write img");
            zip.finish().expect("finish");
        }

        let db_path = temp.path().join("library.sqlite");
        let res = scan_library(&root, Some(&db_path)).expect("scan");
        assert_eq!(res.comics.len(), 1);
        let comic = &res.comics[0];
        assert_eq!(comic.author.as_deref(), Some("九井谅子"));
        assert_eq!(comic.tags, vec!["奇幻".to_string(), "美食".to_string()]);
        assert_eq!(comic.reading_direction, ReadingDirection::Rtl);
        assert_eq!(comic.latest_chapter_title.as_deref(), Some("第1话 水煮大蝎子"));
    }

    #[test]
    fn delete_library_comic_removes_disk_files_and_mangacon_tracking_safely() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("shelf");
        let comic_dir = root.join("劣质测试漫画").join("第01话");
        fs::create_dir_all(&comic_dir).expect("comic dir");
        fs::write(comic_dir.join("001.jpg"), b"\xFF\xD8\xFF\xE0fake").expect("img");

        let db_path = temp.path().join("library.sqlite");
        let scan = scan_library(&root, Some(&db_path)).expect("scan");
        assert_eq!(scan.comics.len(), 1);
        let comic_id = scan.comics[0].id.clone();

        // Also seed a MangaCon.dat entry & active task for this comic
        let mc_path = temp.path().join("MangaCon.dat");
        {
            let conn = crate::mangacon::database::open_mangacon_write(&mc_path).expect("mc");
            conn.execute(
                "INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (1, 'cp:badcomic', '劣质测试漫画', '劣质测试漫画', 2)",
                [],
            )
            .expect("insert manga");
            conn.execute(
                "INSERT INTO mc3_tasks(mu, vk, location, order_index) VALUES ('cp:badcomic', 'ch2', '劣质测试漫画\\第02话', 1)",
                [],
            )
            .expect("insert task");
        }

        let res = delete_library_comic_with_files(
            &db_path,
            &comic_id,
            Some(&root),
            &[],
            Some(&mc_path),
            true,
        )
        .expect("delete comic with files");
        assert!(res.deleted_disk_files);
        assert_eq!(res.removed_mangacon_entries, 1);
        assert_eq!(res.cancelled_tasks, 1);
        assert!(
            !root.join("劣质测试漫画").exists(),
            "comic folder must be removed from disk"
        );

        let after = load_library(&root, Some(&db_path)).expect("load after");
        assert!(after.comics.is_empty());

        // Safety guard: deleting a comic whose local_path lies outside bookshelf_root MUST error
        let outside_dir = temp.path().join("important_outside_dir");
        fs::create_dir_all(&outside_dir).expect("outside");
        let unsafe_comic = Comic::from_local_directory("越界测试", outside_dir.clone());
        let err = delete_comic_disk_artifacts(&unsafe_comic, Some(&root), &[]);
        assert!(err.is_err(), "must refuse deleting outside bookshelf root");
        assert!(outside_dir.exists(), "outside dir must remain untouched");
    }

    #[test]
    fn delete_guard_blocks_nested_extra_roots_ancestors_meta_and_sqlite_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let main_root = temp.path().join("shelf");
        let nested_parent = main_root.join("精选");
        let nested_extra = nested_parent.join("VIP");
        let safe_comic_dir = nested_extra.join("可删漫画");
        let meta_dir = main_root.join(".manga-library");
        let sqlite_file = main_root.join("manga-library.sqlite");

        fs::create_dir_all(&safe_comic_dir).expect("safe comic");
        fs::create_dir_all(&meta_dir).expect("meta dir");
        fs::write(&sqlite_file, b"sqlite").expect("sqlite");

        let extras = vec![nested_extra.clone()];

        // 1. Must refuse deleting main_root itself
        let c_root = Comic::from_local_directory("shelf", main_root.clone());
        assert!(delete_comic_disk_artifacts(&c_root, Some(&main_root), &extras).is_err());

        // 2. Must refuse deleting nested extra root itself (even though it sits inside main_root!)
        let c_extra = Comic::from_local_directory("VIP", nested_extra.clone());
        assert!(delete_comic_disk_artifacts(&c_extra, Some(&main_root), &extras).is_err());
        assert!(nested_extra.exists());

        // 3. Must refuse deleting an ancestor of nested extra root!
        let c_ancestor = Comic::from_local_directory("精选", nested_parent.clone());
        assert!(delete_comic_disk_artifacts(&c_ancestor, Some(&main_root), &extras).is_err());
        assert!(nested_parent.exists());

        // 4. Must refuse deleting `.manga-library` or `.sqlite`
        let c_meta = Comic::from_local_directory(".manga-library", meta_dir.clone());
        assert!(delete_comic_disk_artifacts(&c_meta, Some(&main_root), &extras).is_err());
        assert!(meta_dir.exists());

        let c_sqlite = Comic::from_local_directory("db", sqlite_file.clone());
        assert!(delete_comic_disk_artifacts(&c_sqlite, Some(&main_root), &extras).is_err());
        assert!(sqlite_file.exists());

        // 5. Recycle-bin path preparation strips \\?\ and trailing slashes (including canonicalize fallback paths)
        let prepared = prepare_recycle_bin_path(&safe_comic_dir);
        assert!(
            !prepared.to_string_lossy().starts_with(r"\\?\"),
            "prepared path must strip verbatim prefix: {}",
            prepared.display()
        );
        assert!(
            !prepared.to_string_lossy().ends_with(['\\', '/']),
            "prepared path must not end with trailing slash: {}",
            prepared.display()
        );
        #[cfg(windows)]
        {
            // Nonexistent mount paths force canonicalize() fallback to raw path
            let fallback_drive = prepare_recycle_bin_path(Path::new(
                r"\\?\Z:\NonExistentMount\Manga\孤独摇滚\",
            ));
            assert_eq!(
                fallback_drive.to_string_lossy(),
                r"Z:\NonExistentMount\Manga\孤独摇滚"
            );
            let fallback_multi = prepare_recycle_bin_path(Path::new(
                r"Z:/NonExistentMount/Manga/孤独摇滚///\\",
            ));
            assert_eq!(
                fallback_multi.to_string_lossy(),
                r"Z:\NonExistentMount\Manga\孤独摇滚"
            );
            let fallback_unc = prepare_recycle_bin_path(Path::new(
                r"\\?\UNC\NonExistentNas\Share\Manga\孤独摇滚\",
            ));
            assert_eq!(
                fallback_unc.to_string_lossy(),
                r"\\NonExistentNas\Share\Manga\孤独摇滚"
            );
            // Drive root & UNC share root preserve their root backslash
            assert_eq!(
                prepare_recycle_bin_path(Path::new(r"\\?\Z:\")).to_string_lossy(),
                r"Z:\"
            );
            assert_eq!(
                prepare_recycle_bin_path(Path::new(r"\\?\UNC\NonExistentNas\Share\"))
                    .to_string_lossy(),
                r"\\NonExistentNas\Share\"
            );
            let wide = encode_shfileop_double_null_wide(&fallback_drive);
            assert!(wide.len() >= 3 && wide.ends_with(&[0, 0]));
        }

        // 6. Strictly nested comic inside nested_extra IS allowed
        let c_safe = Comic::from_local_directory("可删漫画", safe_comic_dir.clone());
        let deleted = delete_comic_disk_artifacts(&c_safe, Some(&main_root), &extras)
            .expect("safe comic inside nested extra should succeed");
        assert!(deleted.is_some());
        assert!(!safe_comic_dir.exists());
        assert!(nested_extra.exists());
    }

    #[test]
    fn delete_missing_comics_cleans_up_mangacon_tracking_and_tasks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("shelf");
        let keep_ch = root.join("保留漫画").join("第01话");
        let gone_ch = root.join("失效漫画").join("第01话");
        fs::create_dir_all(&keep_ch).expect("keep");
        fs::create_dir_all(&gone_ch).expect("gone");
        fs::write(keep_ch.join("001.jpg"), b"img").expect("keep img");
        fs::write(gone_ch.join("001.jpg"), b"img").expect("gone img");

        let db_path = temp.path().join("library.sqlite");
        scan_library(&root, Some(&db_path)).expect("initial scan");

        // Remove gone comic from disk and rescan so it becomes ScanStatus::Missing
        fs::remove_dir_all(root.join("失效漫画")).expect("remove gone");
        let rescan = scan_library(&root, Some(&db_path)).expect("rescan");
        assert_eq!(rescan.missing, 1);

        // Seed MangaCon.dat with tracking, tasks, and category=1 badge for both comics
        let mc_path = temp.path().join("MangaCon.dat");
        {
            let conn = crate::mangacon::database::open_mangacon_write(&mc_path).expect("mc");
            conn.execute(
                "INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (1, 'cp:gone', '失效漫画', '失效漫画', 2)",
                [],
            )
            .expect("insert gone manga");
            conn.execute(
                "INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (2, 'cp:keep', '保留漫画', '保留漫画', 2)",
                [],
            )
            .expect("insert keep manga");
            conn.execute(
                "INSERT INTO mc3_badges(category, id, value) VALUES (1, 1, 3), (0, 1, 1), (1, 2, 2)",
                [],
            )
            .expect("insert badges");
            conn.execute(
                "INSERT INTO mc3_tasks(mu, vk, location, order_index) VALUES ('cp:gone', 'v2', '失效漫画\\第02话', 1)",
                [],
            )
            .expect("insert gone task");
            conn.execute(
                "INSERT INTO mc3_tasks(mu, vk, location, order_index) VALUES ('cp:keep', 'v2', '保留漫画\\第02话', 2)",
                [],
            )
            .expect("insert keep task");
        }

        let deleted = delete_missing_comics_with_mangacon(&db_path, Some(&mc_path))
            .expect("delete missing");
        assert_eq!(deleted, 1);

        let conn = crate::mangacon::database::open_mangacon_readonly(&mc_path).expect("mc read");
        let remaining_mangas: i64 = conn
            .query_row("SELECT COUNT(*) FROM mc3_mangas", [], |r| r.get(0))
            .expect("mangas count");
        let remaining_tasks: i64 = conn
            .query_row("SELECT COUNT(*) FROM mc3_tasks", [], |r| r.get(0))
            .expect("tasks count");
        let gone_badges: i64 = conn
            .query_row("SELECT COUNT(*) FROM mc3_badges WHERE id = 1", [], |r| r.get(0))
            .expect("gone badges");
        let keep_badges: i64 = conn
            .query_row("SELECT COUNT(*) FROM mc3_badges WHERE id = 2", [], |r| r.get(0))
            .expect("keep badges");

        assert_eq!(remaining_mangas, 1);
        assert_eq!(remaining_tasks, 1);
        assert_eq!(gone_badges, 0, "all badge categories for deleted missing comic must be removed");
        assert_eq!(keep_badges, 1, "active comic badges must stay intact");
    }

    #[test]
    fn comic_info_rtl_marks_reading_direction_and_prefs_customized_on_scan() {
        use std::io::Write;
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("shelf");
        let manga_dir = root.join("日漫RTL测试");
        fs::create_dir_all(&manga_dir).expect("mkdir");
        let cbz_path = manga_dir.join("第01话.cbz");
        {
            let file = fs::File::create(&cbz_path).expect("create cbz");
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("ComicInfo.xml", opts).expect("xml");
            zip.write_all(
                "<ComicInfo><Series>日漫RTL测试</Series><Title>第01话</Title><Manga>YesAndRightToLeft</Manga></ComicInfo>"
                    .as_bytes(),
            )
            .expect("write xml");
            zip.start_file("001.png", opts).expect("img");
            zip.write_all(b"\x89PNG\r\n\x1a\n00000000").expect("write img");
            zip.finish().expect("finish");
        }
        let db_path = temp.path().join("library.sqlite");
        let scanned = scan_library(&root, Some(&db_path)).expect("scan");
        assert_eq!(scanned.comics.len(), 1);
        assert_eq!(scanned.comics[0].reading_direction, ReadingDirection::Rtl);
        assert!(
            scanned.comics[0].prefs_customized,
            "ComicInfo.xml YesAndRightToLeft must mark prefs_customized = true"
        );
    }

    #[test]
    fn pack_loose_chapters_to_cbz_packs_verifies_preserves_progress_and_skips_active() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("shelf");
        let db_path = root.join("manga-library.sqlite");

        // Comic A: two completed chapters (including dot in chapter name) + two transient active dirs
        let comic_a = root.join("孤独摇滚");
        let a_ch1 = comic_a.join("第01话");
        let a_ch2 = comic_a.join("第12.5话");
        let a_dl = comic_a.join("第13话.downloading");
        let a_tmp = comic_a.join(".tmp-staging-1");
        for dir in [&a_ch1, &a_ch2, &a_dl, &a_tmp] {
            fs::create_dir_all(dir).expect("mkdir a");
        }
        let png_img = {
            let mut buf = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                400,
                600,
                image::Rgb([80, 120, 200]),
            ))
            .write_to(&mut buf, image::ImageFormat::Png)
            .expect("encode png");
            buf.into_inner()
        };
        fs::write(a_ch1.join("001.png"), &png_img).expect("a1p1");
        fs::write(a_ch1.join("002.png"), &png_img).expect("a1p2");
        fs::write(a_ch2.join("001.png"), &png_img).expect("a2p1");
        fs::write(a_ch2.join("002.png"), &png_img).expect("a2p2");
        fs::write(a_ch2.join("003.png"), &png_img).expect("a2p3");
        fs::write(a_dl.join("001.png"), &png_img).expect("adl");
        fs::write(a_tmp.join("001.png"), &png_img).expect("atmp");

        // Comic B: currently has an active unfinished task in MangaCon.dat -> must be skipped
        let comic_b = root.join("正在下载漫");
        let b_ch1 = comic_b.join("第01话");
        fs::create_dir_all(&b_ch1).expect("mkdir b");
        fs::write(b_ch1.join("001.png"), &png_img).expect("b1p1");
        fs::write(b_ch1.join("002.png"), &png_img).expect("b1p2");

        // Baseline scan + seed metadata, reading progress, and bookmark on Comic A
        let scan = scan_library(&root, Some(&db_path)).expect("initial scan");
        let comic_a_rec = scan
            .comics
            .iter()
            .find(|c| c.location == "孤独摇滚")
            .expect("comic A")
            .clone();
        let comic_b_rec = scan
            .comics
            .iter()
            .find(|c| c.location == "正在下载漫")
            .expect("comic B")
            .clone();
        update_comic_metadata(
            &db_path,
            &comic_a_rec.id,
            None,
            Some("はまじあき".into()),
            Some(vec!["音乐".into(), "日常".into()]),
        )
        .expect("update meta");
        let old_ch1_id = format!("{}::第01话", comic_a_rec.id);
        save_read_progress(&db_path, &comic_a_rec.id, &old_ch1_id, 1).expect("save progress");
        {
            let db = LibraryDatabase::open(&db_path).expect("db");
            db.toggle_bookmark(&comic_a_rec.id, &old_ch1_id, "第01话", 1, Some("名场面"))
                .expect("bookmark");
        }

        // Seed MangaCon.dat marking Comic B as actively downloading
        let mc_path = temp.path().join("MangaCon.dat");
        {
            let conn = crate::mangacon::database::open_mangacon_write(&mc_path).expect("mc");
            conn.execute(
                "INSERT INTO mc3_tasks(mu, vk, location, order_index, finished_tick) VALUES ('cp:activeb', 'v2', '正在下载漫\\第02话', 1, NULL)",
                [],
            )
            .expect("insert active task");
        }

        // Whole-shelf pack
        let report = pack_loose_chapters_to_cbz(
            &root,
            None,
            Some(&db_path),
            &[] as &[&Path],
            Some(&mc_path),
        )
        .expect("pack whole shelf");
        assert_eq!(report.packed_comics, 1);
        assert_eq!(report.packed_chapters, 2);
        assert_eq!(
            report.skipped_active_chapters, 3,
            "must count .downloading + .tmp-* in Comic A and active chapter in Comic B"
        );

        let cbz_1 = comic_a.join("第01话.cbz");
        let cbz_2 = comic_a.join("第12.5话.cbz");
        assert!(cbz_1.is_file(), "第01话.cbz must exist");
        assert!(cbz_2.is_file(), "第12.5话.cbz must exist (preserving dot in name)");
        assert!(!a_ch1.exists(), "original loose dir 第01话 must be moved out");
        assert!(!a_ch2.exists(), "original loose dir 第12.5话 must be moved out");
        assert!(a_dl.exists(), ".downloading dir must NOT be touched");
        assert!(a_tmp.exists(), ".tmp-* dir must NOT be touched");
        assert!(b_ch1.exists(), "actively downloading Comic B must NOT be packed");

        // Verify Stored compression + embedded ComicInfo.xml + exact image count
        {
            let file = fs::File::open(&cbz_1).expect("open cbz1");
            let mut archive = zip::ZipArchive::new(file).expect("zip");
            let mut image_count = 0usize;
            for i in 0..archive.len() {
                let entry = archive.by_index(i).expect("entry");
                assert_eq!(
                    entry.compression(),
                    zip::CompressionMethod::Stored,
                    "CBZ must be lossless Stored"
                );
                if crate::bookshelf::is_image_name_public(entry.name()) {
                    image_count += 1;
                }
            }
            assert_eq!(image_count, 2);
        }
        let info = crate::comic_info::read_comic_info_from_zip(&cbz_2).expect("read ComicInfo");
        assert_eq!(info.series.as_deref(), Some("孤独摇滚"));
        assert_eq!(info.title.as_deref(), Some("第12.5话"));
        assert_eq!(info.number, Some(12.5));
        assert_eq!(info.writer.as_deref(), Some("はまじあき"));
        assert_eq!(info.page_count, Some(3));
        assert_eq!(info.tags, vec!["日常".to_string(), "音乐".to_string()]);

        // Verify DB index refreshed, reading progress & bookmark preserved, and NO false update badge
        let db = LibraryDatabase::open(&db_path).expect("db reopen");
        let refreshed_a = db.get_comic(&comic_a_rec.id).expect("get a").expect("a");
        assert_eq!(refreshed_a.chapter_count, 2);
        assert_eq!(refreshed_a.image_count, 5);
        assert!(
            refreshed_a.shelf_update_note.is_none(),
            "packing existing chapters to CBZ must NOT create a spurious update badge"
        );
        let expected_new_ch1_id = format!("{}::第01话.cbz", comic_a_rec.id);
        assert_eq!(
            refreshed_a.last_read_chapter_id.as_deref(),
            Some(expected_new_ch1_id.as_str())
        );
        let chapters_a = db.list_chapters_for_comic(&comic_a_rec.id).expect("ch a");
        assert_eq!(chapters_a[0].read_progress_page, 1);
        let bookmarks_a = db.list_bookmarks(&comic_a_rec.id).expect("bm a");
        assert_eq!(bookmarks_a.len(), 1);
        assert_eq!(bookmarks_a[0].chapter_id, expected_new_ch1_id);

        // Now finish Comic B's task and pack ONLY Comic B via `comic_id = Some(...)`
        {
            let conn = crate::mangacon::database::open_mangacon_write(&mc_path).expect("mc");
            conn.execute("UPDATE mc3_tasks SET finished_tick = 1700000000", [])
                .expect("finish task");
        }
        let report_b = pack_loose_chapters_to_cbz(
            &root,
            Some(&comic_b_rec.id),
            Some(&db_path),
            &[] as &[&Path],
            Some(&mc_path),
        )
        .expect("pack comic B");
        assert_eq!(
            report_b,
            PackCbzReport {
                packed_comics: 1,
                packed_chapters: 1,
                skipped_active_chapters: 0,
                skipped_mixed_chapters: 0,
            }
        );
        assert!(comic_b.join("第01话.cbz").is_file());
        assert!(!b_ch1.exists());
    }

    #[test]
    fn hot_scan_skips_get_comic_sql_when_unchanged_and_batches_initial_scan() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("shelf");
        let db_path = root.join("manga-library.sqlite");

        // Create 110 comics (> SCAN_BATCH_COMMIT_SIZE = 100) including nested level-2 volume/chapter dirs
        for i in 0..110usize {
            let chapter_dir = if i == 0 {
                root.join(format!("漫画_{i:03}")).join("第01卷").join("第01话")
            } else {
                root.join(format!("漫画_{i:03}")).join("第01话")
            };
            fs::create_dir_all(&chapter_dir).expect("mkdir");
            fs::write(chapter_dir.join("001.jpg"), b"img").expect("write page");
        }

        let first = scan_library(&root, Some(&db_path)).expect("initial batched scan");
        assert_eq!(first.added, 110);
        assert_eq!(first.updated, 0);
        assert_eq!(first.failed, 0);
        assert_eq!(first.comics.len(), 110);

        // Reset per-comic SQL counter (thread-local) and run hot scan -> ZERO `db.get_comic` queries!
        crate::db::TEST_GET_COMIC_CALLS.with(|c| c.set(0));
        let second = scan_library(&root, Some(&db_path)).expect("hot scan");
        let get_comic_calls = crate::db::TEST_GET_COMIC_CALLS.with(|c| c.get());
        assert_eq!(second.added, 0);
        assert_eq!(second.updated, 0);
        assert_eq!(second.unchanged, 110);
        assert_eq!(
            get_comic_calls, 0,
            "unchanged hot scan must execute 0 per-comic db.get_comic queries"
        );

        // Mutate an image inside level-2 nested directory `漫画_000/第01卷/第01话/` -> ONLY that comic updates!
        fs::write(
            root.join("漫画_000").join("第01卷").join("第01话").join("002.jpg"),
            b"img2",
        )
        .expect("add nested image");
        crate::db::TEST_GET_COMIC_CALLS.with(|c| c.set(0));
        let third = scan_library(&root, Some(&db_path)).expect("nested incremental scan");
        let nested_calls = crate::db::TEST_GET_COMIC_CALLS.with(|c| c.get());
        assert_eq!(third.updated, 1);
        assert_eq!(third.unchanged, 109);
        assert_eq!(
            nested_calls, 1,
            "only the single mutated comic should query db.get_comic"
        );
    }

    #[test]
    fn unified_single_db_delete_comic_and_delete_missing_are_acid_atomic() {
        use crate::mangacon::database::{
            import_parsed_manga_and_queue, ImportMangaConSectionInput, ImportMangaConUrlRequest,
            ImportMangaConVolumeInput,
        };

        let temp = tempfile::tempdir().expect("tempdir");
        let shelf = temp.path().join("unified_delete_shelf");
        fs::create_dir_all(&shelf).unwrap();
        let unified_db = shelf.join("manga-library.sqlite");

        let db = LibraryDatabase::open(&unified_db).unwrap();
        db.migrate().unwrap();
        drop(db);

        let import_one = |uri: &str, name: &str| {
            import_parsed_manga_and_queue(
                &unified_db,
                ImportMangaConUrlRequest {
                    uri: uri.to_string(),
                    name: name.to_string(),
                    domain: None,
                    location: None,
                    authors: vec!["Author".to_string()],
                    finished: Some(false),
                    cover_url: None,
                    canonical_url: None,
                    sections: vec![ImportMangaConSectionInput {
                        name: None,
                        volumes: vec![ImportMangaConVolumeInput {
                            key: "ch1".to_string(),
                            title: "第01话".to_string(),
                        }],
                    }],
                    selected_volume_keys: vec!["ch1".to_string()],
                    add_to_favorites: true,
                    prefer_native_webp: Some(true),
                    library_database_path: Some(unified_db.to_string_lossy().to_string()),
                    favorite_in_library: Some(false),
                    collection_id: None,
                    tags: Some(vec!["测试".to_string()]),
                    skip_backup: Some(true),
                },
            )
            .expect("import")
        };

        let res1 = import_one("copy:del-one", "删除测试甲");
        let res2 = import_one("mhg:del-two", "删除测试乙");
        let comic1_id = res1.library_comic_id.expect("comic1 id");
        let comic2_id = res2.library_comic_id.expect("comic2 id");
        let mid1 = res1.manga_id.expect("mid1");
        let mid2 = res2.manga_id.expect("mid2");

        // Add category=1 update badges for both comics AND inject a delete-failure trigger on `comics`
        {
            let conn = rusqlite::Connection::open(&unified_db).unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO mc3_badges(category, id, value) VALUES (1, ?1, 2)",
                rusqlite::params![mid1],
            )
            .unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO mc3_badges(category, id, value) VALUES (1, ?1, 3)",
                rusqlite::params![mid2],
            )
            .unwrap();
            conn.execute_batch(
                r#"
                CREATE TRIGGER fail_comics_delete
                BEFORE DELETE ON comics
                BEGIN
                    SELECT RAISE(ABORT, 'simulated delete comic failure');
                END;
                "#,
            )
            .unwrap();
        }

        // 1. Delete fails on `comics` -> MUST roll back mc3_* deletions in the same transaction!
        let err = delete_library_comic_with_files(
            &unified_db,
            &comic1_id,
            Some(&shelf),
            &[],
            None,
            false,
        )
        .expect_err("trigger failure must abort unified delete");
        assert!(err.to_string().contains("simulated delete comic failure"));

        {
            let conn = rusqlite::Connection::open(&unified_db).unwrap();
            let c1: i64 = conn
                .query_row("SELECT COUNT(*) FROM comics WHERE id = ?1", rusqlite::params![&comic1_id], |r| r.get(0))
                .unwrap();
            let m1: i64 = conn
                .query_row("SELECT COUNT(*) FROM mc3_mangas WHERE uri = 'copy:del-one'", [], |r| r.get(0))
                .unwrap();
            let t1: i64 = conn
                .query_row("SELECT COUNT(*) FROM mc3_tasks WHERE mu = 'copy:del-one'", [], |r| r.get(0))
                .unwrap();
            let b1: i64 = conn
                .query_row("SELECT COUNT(*) FROM mc3_badges WHERE id = ?1", rusqlite::params![mid1], |r| r.get(0))
                .unwrap();
            assert_eq!((c1, m1, t1, b1), (1, 1, 1, 1), "mc3_* & comics must all roll back intact");
            conn.execute_batch("DROP TRIGGER fail_comics_delete;").unwrap();
        }

        // 2. Drop trigger -> delete atomically removes Comic 1 from BOTH comics and mc3_*
        let del_res = delete_library_comic_with_files(
            &unified_db,
            &comic1_id,
            Some(&shelf),
            &[],
            None,
            false,
        )
        .expect("acid delete commit");
        assert_eq!(del_res.removed_mangacon_entries, 1);
        assert_eq!(del_res.cancelled_tasks, 1);

        {
            let conn = rusqlite::Connection::open(&unified_db).unwrap();
            let c1: i64 = conn
                .query_row("SELECT COUNT(*) FROM comics WHERE id = ?1", rusqlite::params![&comic1_id], |r| r.get(0))
                .unwrap();
            let m1: i64 = conn
                .query_row("SELECT COUNT(*) FROM mc3_mangas WHERE uri = 'copy:del-one'", [], |r| r.get(0))
                .unwrap();
            let v1: i64 = conn
                .query_row("SELECT COUNT(*) FROM mc3_volumes WHERE mid = ?1", rusqlite::params![mid1], |r| r.get(0))
                .unwrap();
            let t1: i64 = conn
                .query_row("SELECT COUNT(*) FROM mc3_tasks WHERE mu = 'copy:del-one'", [], |r| r.get(0))
                .unwrap();
            let b1: i64 = conn
                .query_row("SELECT COUNT(*) FROM mc3_badges WHERE id = ?1", rusqlite::params![mid1], |r| r.get(0))
                .unwrap();
            assert_eq!((c1, m1, v1, t1, b1), (0, 0, 0, 0, 0));

            // Mark Comic 2 as missing (matching scanner's mark_missing semantics: scan_status='missing' & local_path=NULL)
            // and verify `delete_missing_comics_with_mangacon(..., None)` cleans both sides atomically.
            conn.execute(
                "UPDATE comics SET scan_status = 'missing', local_path = NULL WHERE id = ?1",
                rusqlite::params![&comic2_id],
            )
            .unwrap();
        }

        let missing_deleted = delete_missing_comics_with_mangacon(&unified_db, None)
            .expect("delete missing unified");
        assert_eq!(missing_deleted, 1);

        let conn = rusqlite::Connection::open(&unified_db).unwrap();
        for table in ["comics", "mc3_mangas", "mc3_volumes", "mc3_tasks", "mc3_badges", "mc3_tags"] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 0, "table {table} must be empty after deleting missing comic");
        }
    }

    #[test]
    fn delete_refuses_silent_hard_delete_when_recycle_bin_unavailable_until_forced() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("nas_shelf");
        let ch = root.join("网络盘漫画").join("第01话");
        fs::create_dir_all(&ch).expect("mkdir");
        fs::write(ch.join("001.jpg"), b"img").expect("img");
        let db_path = root.join("manga-library.sqlite");

        let scanned = scan_library(&root, Some(&db_path)).expect("scan");
        let comic_id = scanned.comics[0].id.clone();

        // Simulate NAS/SMB volume where Recycle Bin is unavailable
        TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE.with(|c| c.set(true));
        let err = delete_library_comic_with_files_options(
            &db_path,
            &comic_id,
            Some(&root),
            &[],
            None,
            true,
            false,
        )
        .expect_err("must fail with RECYCLE_BIN_UNAVAILABLE when force_permanent_delete is false");
        TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE.with(|c| c.set(false));

        assert!(
            err.to_string().starts_with(RECYCLE_BIN_UNAVAILABLE_PREFIX),
            "expected RECYCLE_BIN_UNAVAILABLE prefix, got: {err}"
        );
        assert!(
            root.join("网络盘漫画").is_dir(),
            "comic folder MUST NOT be silently destroyed when Recycle Bin is unavailable"
        );
        let still_there = load_library(&root, Some(&db_path)).expect("load");
        assert_eq!(still_there.comics.len(), 1);

        // Now user confirms permanent deletion -> succeeds cleanly
        TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE.with(|c| c.set(true));
        let forced = delete_library_comic_with_files_options(
            &db_path,
            &comic_id,
            Some(&root),
            &[],
            None,
            true,
            true,
        )
        .expect("forced permanent delete should succeed");
        TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE.with(|c| c.set(false));

        assert!(forced.deleted_disk_files);
        assert!(!root.join("网络盘漫画").exists());
        let after = load_library(&root, Some(&db_path)).expect("load after");
        assert!(after.comics.is_empty());
    }

    #[test]
    fn targeted_sync_delta_handles_root_overflow_single_archive_and_disappeared_comics() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("shelf");
        let ch1 = root.join("原有漫画").join("第01话");
        fs::create_dir_all(&ch1).expect("mkdir ch1");
        fs::write(ch1.join("001.jpg"), b"img").expect("img");
        let db_path = root.join("manga-library.sqlite");

        scan_library(&root, Some(&db_path)).expect("baseline");

        // 1. Drop a single-file `.cbz` directly into bookshelf root
        let single_cbz = root.join("单行本.cbz");
        {
            let file = fs::File::create(&single_cbz).expect("create cbz");
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("001.jpg", opts).expect("start");
            zip.write_all(b"img").expect("write");
            zip.finish().expect("finish");
        }
        let delta_add = sync_targeted_library_delta(
            &root,
            Some(&db_path),
            &[] as &[&Path],
            None::<&Path>,
            &[single_cbz.to_string_lossy().into_owned()],
            |_| true,
        )
        .expect("delta single archive");
        assert_eq!(delta_add.updated, 1);
        assert!(
            delta_add.upserted.iter().any(|c| c.name == "单行本"),
            "single root archive must be indexed by targeted sync"
        );

        // 2. Delete 原有漫画 externally -> targeted sync marks it Missing in delta
        fs::remove_dir_all(root.join("原有漫画")).expect("rm 原有漫画");
        let delta_missing = sync_targeted_library_delta(
            &root,
            Some(&db_path),
            &[] as &[&Path],
            None::<&Path>,
            &[root.join("原有漫画").to_string_lossy().into_owned()],
            |_| true,
        )
        .expect("delta missing");
        assert_eq!(delta_missing.missing, 1);
        assert!(delta_missing
            .upserted
            .iter()
            .any(|c| c.location == "原有漫画" && c.scan_status == ScanStatus::Missing));

        // 3. Watcher 64KB overflow emits `root` itself -> falls back to full incremental scan
        // and MUST NEVER ingest `root` itself as a comic!
        let new_book = root.join("溢出新书").join("第01话");
        fs::create_dir_all(&new_book).expect("mkdir new");
        fs::write(new_book.join("001.jpg"), b"img").expect("img");
        let delta_overflow = sync_targeted_library_delta(
            &root,
            Some(&db_path),
            &[] as &[&Path],
            None::<&Path>,
            &[root.to_string_lossy().into_owned()],
            |_| true,
        )
        .expect("delta overflow");
        assert!(delta_overflow.upserted.iter().any(|c| c.name == "溢出新书"));
        let all_comics = load_library(&root, Some(&db_path)).expect("load").comics;
        assert!(
            !all_comics
                .iter()
                .any(|c| c.local_path.as_deref().is_some_and(|p| same_path(p, &root))),
            "overflow root path must NEVER be indexed as a single comic"
        );
    }

    #[test]
    fn pack_keeps_both_copies_if_reading_history_migration_fails() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let db_path = temp.path().join("db.sqlite");
        let dir = root.join("manga/01");
        fs::create_dir_all(&dir).unwrap();
        image::RgbImage::new(64, 64).save(dir.join("001.bmp")).unwrap();
        let scan = scan_library(&root, Some(&db_path)).unwrap();
        let comic = &scan.comics[0].id;
        let chapter = format!("{comic}::01");
        let db = LibraryDatabase::open(&db_path).unwrap();
        db.toggle_bookmark(comic, &chapter, "01", 0, Some("keep")).unwrap();
        db.connection().execute(
            "INSERT INTO reading_history(comic_id, chapter_id, read_date) VALUES (?1, ?2, '2026-01-02')",
            rusqlite::params![comic, chapter],
        ).unwrap();
        db.connection().execute_batch(
            "CREATE TRIGGER block_history BEFORE UPDATE ON reading_history
             BEGIN SELECT RAISE(ABORT, 'stop'); END;"
        ).unwrap();
        let error = pack_loose_chapters_to_cbz(
            &root, Some(comic), Some(&db_path), &[] as &[&Path], None::<&Path>,
        ).unwrap_err();
        assert!(error.to_string().contains("迁移待重试"));
        assert!(dir.join("001.bmp").is_file());
        assert!(is_valid_comic_archive_file(&root.join("manga/01.cbz")));
        assert_eq!(db.list_chapters_for_comic(comic).unwrap()[0].id, chapter);
        let bookmark: String = db.connection().query_row(
            "SELECT chapter_id FROM bookmarks WHERE note = 'keep'", [], |row| row.get(0)
        ).unwrap();
        assert_eq!(bookmark, chapter);
        crate::archive_stream::evict_cached_zip_archives_under(&root);
        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn slim_skips_jpg_low_gain_collisions_and_mixed_dirs_even_with_permanent_retirement() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("shelf");
        let db = temp.path().join("library.sqlite");
        let comic = root.join("A");
        for ch in ["01", "02", "03", "04", "05", "06"] {
            fs::create_dir_all(comic.join(ch)).unwrap();
        }
        let image = image::RgbImage::from_pixel(64, 64, image::Rgb([10, 20, 30]));
        image.save(comic.join("01/page.jpg")).unwrap();
        image::RgbImage::new(8, 8).save(comic.join("02/page.bmp")).unwrap();
        let tiny = fs::read(comic.join("02/page.bmp")).unwrap();
        assert!(lossless_webp_if_smaller(&tiny, "page.bmp").is_some());
        for ch in ["03", "04", "05", "06"] {
            image.save(comic.join(ch).join("page.bmp")).unwrap();
        }
        image.save(comic.join("03/page.webp")).unwrap();
        fs::write(comic.join("04/notes.txt"), b"notes").unwrap();
        fs::write(comic.join("05/ComicInfo.xml"), b"original").unwrap();
        fs::create_dir(comic.join("06/sub")).unwrap();
        image.save(comic.join("06/sub/second.png")).unwrap();
        scan_library(&root, Some(&db)).unwrap();
        let report = slim_comics_to_webp_cbz_with_options(
            &root, None, Some(&db), &[] as &[&Path], None::<&Path>, true, |_| {},
        ).unwrap();
        assert_eq!(report.converted_chapters, 0);
        assert_eq!(report.skipped_chapters, 6);
        assert_eq!(report.skipped_mixed_chapters, 3);
        assert_eq!((report.failed_chapters, report.saved_bytes), (0, 0));
        assert!(comic.join("01/page.jpg").is_file());
        assert_eq!(fs::read(comic.join("02/page.bmp")).unwrap(), tiny);
        assert!(comic.join("03/page.bmp").is_file() && comic.join("03/page.webp").is_file());
        for ch in ["01", "02", "03"] {
            // A pre-existing destination must never be overwritten by the manual packer.
            fs::write(comic.join(format!("{ch}.cbz")), b"keep").unwrap();
        }
        let packed = pack_loose_chapters_to_cbz(
            &root, None, Some(&db), &[] as &[&Path], None::<&Path>,
        ).unwrap();
        assert_eq!(packed.skipped_mixed_chapters, 3);
        assert_eq!(packed.packed_chapters, 0);
        assert_eq!(fs::read(comic.join("01.cbz")).unwrap(), b"keep");
        assert_eq!(fs::read(comic.join("04/notes.txt")).unwrap(), b"notes");
        assert_eq!(fs::read(comic.join("05/ComicInfo.xml")).unwrap(), b"original");
        assert!(comic.join("06/sub/second.png").is_file());
        UnifiedDbPool::evict_path(&db);
    }

    #[test]
    fn slim_verifies_rgba_pixels_and_rejects_animation_or_profile_chunks() {
        let source = image::RgbaImage::from_fn(256, 256, |x, y| {
            if x % 5 == 0 {
                image::Rgba([0, 0, 0, 0])
            } else {
                image::Rgba([x as u8, y as u8, 96, 140])
            }
        });
        let mut png = Cursor::new(Vec::new());
        source.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = png.into_inner();
        let webp = lossless_webp_if_smaller(&png, "alpha.png").expect("eligible RGBA page");
        assert_eq!(image::load_from_memory(&webp).unwrap().to_rgba8(), source);
        assert!(lossless_webp_if_smaller(&png, "wrong.bmp").is_none());
        for kind in [b"acTL", b"iCCP", b"gAMA", b"eXIf"] {
            let mut with_chunk = png.clone();
            with_chunk.splice(33..33, [0u8; 12]);
            with_chunk[37..41].copy_from_slice(kind);
            assert!(!simple_png(&with_chunk));
        }
    }

    #[test]
    fn slim_comics_to_webp_cbz_losslessly_shrinks_bmp_and_preserves_progress_and_skips_compact_jpg() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("slim_shelf");
        let db_path = root.join("manga-library.sqlite");

        // Create an uncompressed BMP image (large raw RGB bitmap -> huge lossless WebP savings!)
        let bmp_bytes = {
            let mut img = image::RgbImage::new(512, 512);
            for (x, y, pixel) in img.enumerate_pixels_mut() {
                *pixel = image::Rgb([
                    ((x / 32) * 16) as u8,
                    ((y / 32) * 16) as u8,
                    (((x + y) / 64) * 20) as u8,
                ]);
            }
            let mut buf = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut buf, image::ImageFormat::Bmp)
                .expect("encode bmp");
            buf.into_inner()
        };
        let jpg_bytes = {
            let img = image::RgbImage::from_pixel(400, 600, image::Rgb([100, 140, 180]));
            let mut buf = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut buf, image::ImageFormat::Jpeg)
                .expect("encode jpg");
            buf.into_inner()
        };

        // Comic 1: loose chapter with BMP + existing CBZ with BMP + already-compact JPG CBZ
        let comic_dir = root.join("瘦身测试漫");
        let ch1_loose = comic_dir.join("第01话");
        fs::create_dir_all(&ch1_loose).expect("mkdir ch1");
        fs::write(ch1_loose.join("001.bmp"), &bmp_bytes).expect("write bmp");
        fs::write(ch1_loose.join("002.jpg"), &jpg_bytes).expect("write jpg");

        let ch2_bmp_cbz = comic_dir.join("第02话.cbz");
        {
            let file = fs::File::create(&ch2_bmp_cbz).expect("create ch2");
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("001.bmp", opts).expect("start bmp");
            zip.write_all(&bmp_bytes).expect("write bmp");
            zip.start_file("ComicInfo.xml", opts).unwrap();
            zip.write_all(b"<ComicInfo><Title>Custom Title</Title></ComicInfo>").unwrap();
            zip.start_file("extras/notes.txt", opts).unwrap();
            zip.write_all(b"keep me").unwrap();
            zip.finish().expect("finish");
        }
        let ch2_size_before = fs::metadata(&ch2_bmp_cbz).expect("meta").len();

        let ch3_jpg_cbz = comic_dir.join("第03话.cbz");
        {
            let file = fs::File::create(&ch3_jpg_cbz).expect("create ch3");
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("001.jpg", opts).expect("start jpg");
            zip.write_all(&jpg_bytes).expect("write jpg");
            zip.finish().expect("finish");
        }

        let scan = scan_library(&root, Some(&db_path)).expect("scan");
        let comic_id = scan.comics[0].id.clone();
        let old_ch1_id = format!("{comic_id}::第01话");
        save_read_progress(&db_path, &comic_id, &old_ch1_id, 1).expect("save progress");

        let mut progress_events = 0usize;
        let report = slim_comics_to_webp_cbz(
            &root,
            Some(std::slice::from_ref(&comic_id)),
            Some(&db_path),
            &[] as &[&Path],
            None::<&Path>,
            |_| {
                progress_events += 1;
            },
        )
        .expect("slim webp");

        assert_eq!(report.converted_chapters, 2, "loose ch1 + bmp ch2 must convert");
        assert_eq!(report.skipped_chapters, 1, "compact jpg ch3 must be skipped");
        assert_eq!(report.failed_chapters, 0);
        assert!(report.saved_bytes > 0, "must report positive saved bytes");
        assert_eq!(report.saved_bytes, report.bytes_before - report.bytes_after);
        assert!(progress_events >= 2);

        let ch1_cbz = comic_dir.join("第01话.cbz");
        assert!(ch1_cbz.is_file());
        assert!(!ch1_loose.exists());
        assert!(crate::bookshelf::is_valid_comic_archive_file(&ch1_cbz));
        assert!(crate::bookshelf::is_valid_comic_archive_file(&ch2_bmp_cbz));
        {
            let mut archive = zip::ZipArchive::new(fs::File::open(&ch2_bmp_cbz).unwrap()).unwrap();
            for (name, expected) in [
                ("ComicInfo.xml", "<ComicInfo><Title>Custom Title</Title></ComicInfo>"),
                ("extras/notes.txt", "keep me"),
            ] {
                let mut contents = String::new();
                archive.by_name(name).unwrap().read_to_string(&mut contents).unwrap();
                assert_eq!(contents, expected);
            }
        }
        assert!(
            fs::metadata(&ch2_bmp_cbz).expect("meta after").len() < ch2_size_before,
            "existing BMP cbz must strictly shrink after lossless WebP slimming"
        );

        // Verify progress migrated seamlessly from loose dir id -> .cbz id
        let db = LibraryDatabase::open(&db_path).expect("reopen");
        let updated_comic = db.get_comic(&comic_id).expect("get").expect("some");
        assert_eq!(
            updated_comic.last_read_chapter_id.as_deref(),
            Some(format!("{comic_id}::第01话.cbz").as_str())
        );
    }

    #[test]
    fn slim_comics_flushes_already_converted_comic_before_returning_recycle_unavailable_and_uses_pool(
    ) {
        struct ResetRecycleSimGuard;
        impl Drop for ResetRecycleSimGuard {
            fn drop(&mut self) {
                TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE.with(|c| c.set(false));
            }
        }
        let _guard = ResetRecycleSimGuard;

        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("partial_slim_shelf");
        let db_path = root.join("manga-library.sqlite");

        let bmp_bytes = {
            let mut img = image::RgbImage::new(256, 256);
            for (x, y, pixel) in img.enumerate_pixels_mut() {
                *pixel = image::Rgb([
                    ((x / 16) * 16) as u8,
                    ((y / 16) * 16) as u8,
                    (((x + y) / 32) * 16) as u8,
                ]);
            }
            let mut buf = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut buf, image::ImageFormat::Bmp)
                .expect("encode bmp");
            buf.into_inner()
        };

        let comic_a_dir = root.join("瘦身甲");
        let ch_a = comic_a_dir.join("第01话");
        fs::create_dir_all(&ch_a).expect("mkdir a");
        fs::write(ch_a.join("001.bmp"), &bmp_bytes).expect("write a bmp");

        let comic_b_dir = root.join("瘦身乙");
        let ch_b = comic_b_dir.join("第01话");
        fs::create_dir_all(&ch_b).expect("mkdir b");
        fs::write(ch_b.join("001.bmp"), &bmp_bytes).expect("write b bmp");

        let pool = UnifiedDbPool::for_db_path(&db_path);
        let gen_before_scan = pool.generation();
        let scan = scan_library(&root, Some(&db_path)).expect("scan");
        let gen_after_scan = pool.generation();
        assert!(
            gen_after_scan > gen_before_scan,
            "scan_library must serialize writes via UnifiedDbPool and advance pool generation"
        );

        let comic_a_id = scan
            .comics
            .iter()
            .find(|c| c.location == "瘦身甲")
            .expect("comic A")
            .id
            .clone();
        let comic_b_id = scan
            .comics
            .iter()
            .find(|c| c.location == "瘦身乙")
            .expect("comic B")
            .id
            .clone();

        // Comic A converts cleanly on item 1; item 2 simulates RECYCLE_BIN_UNAVAILABLE mid-batch
        let chapter_b = format!("{comic_b_id}::第01话");
        pool.with_writer(|db| {
            db.toggle_bookmark(&comic_b_id, &chapter_b, "第01话", 0, Some("rollback"))
        }).unwrap();
        let ordered_ids = vec![comic_a_id.clone(), comic_b_id.clone()];
        let err = slim_comics_to_webp_cbz_with_options(
            &root,
            Some(&ordered_ids),
            Some(&db_path),
            &[] as &[&Path],
            None::<&Path>,
            false,
            |progress| {
                if progress.current == 2 {
                    TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE.with(|c| c.set(true));
                }
            },
        )
        .expect_err("mid-batch recycle bin failure must return RECYCLE_BIN_UNAVAILABLE");
        TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE.with(|c| c.set(false));

        assert!(
            err.to_string().starts_with(RECYCLE_BIN_UNAVAILABLE_PREFIX),
            "unexpected error: {err}"
        );

        // Comic B must remain intact and rolled back
        assert!(ch_b.is_dir(), "comic B loose chapter must remain intact");
        assert!(
            !comic_b_dir.join("第01话.cbz").exists(),
            "comic B partial cbz must be rolled back"
        );
        let bookmark = || pool.with_reader(|db| Ok(db.connection().query_row(
            "SELECT chapter_id FROM bookmarks WHERE note = 'rollback'", [], |r| r.get::<_, String>(0)
        )?)).unwrap();
        assert_eq!(bookmark(), chapter_b);
        assert_eq!(
            pool.with_reader(|db| db.list_chapters_for_comic(&comic_b_id)).unwrap()[0].id,
            chapter_b
        );

        // Comic A must already be converted on disk AND flushed to SQLite before returning Err
        let ch_a_cbz = comic_a_dir.join("第01话.cbz");
        assert!(ch_a_cbz.is_file(), "comic A cbz must exist");
        assert!(!ch_a.exists(), "comic A loose dir must be recycled");

        assert!(
            pool.generation() > gen_after_scan,
            "partial-batch flush + chapter migration must advance UnifiedDbPool generation"
        );

        let chapters_a = pool
            .with_reader(|db| db.list_chapters_for_comic(&comic_a_id))
            .expect("read comic A chapters");
        assert_eq!(chapters_a.len(), 1);
        assert!(
            same_path(&chapters_a[0].path, &ch_a_cbz),
            "comic A chapter path in DB must be refreshed to .cbz before mid-batch Err returns, got {}",
            chapters_a[0].path.display()
        );

        let comic_a_after = pool
            .with_reader(|db| db.get_comic(&comic_a_id))
            .expect("read comic A")
            .expect("comic A exists");
        if let Some(ref cover) = comic_a_after.cover_path {
            assert!(
                cover.is_file(),
                "comic A refreshed cover must exist on disk, got {}",
                cover.display()
            );
            assert!(
                !path_is_under(cover, &ch_a),
                "comic A cover must not point inside deleted loose dir"
            );
        }

        // Only a separately confirmed retry may remove verified loose pages without recycling.
        TEST_SIMULATE_RECYCLE_BIN_UNAVAILABLE.with(|c| c.set(true));
        let confirmed = slim_comics_to_webp_cbz_with_options(
            &root, Some(std::slice::from_ref(&comic_b_id)), Some(&db_path),
            &[] as &[&Path], None::<&Path>, true, |_| {},
        ).unwrap();
        assert_eq!(confirmed.converted_chapters, 1);
        assert!(!ch_b.exists());
        assert!(comic_b_dir.join("第01话.cbz").is_file());
        assert_eq!(bookmark(), format!("{chapter_b}.cbz"));

        crate::archive_stream::evict_cached_zip_archives_under(&root);
        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn slim_comics_to_webp_cbz_preserves_verified_cbz_when_recycle_fails_destructively() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("书架");
        let db_path = root.join("manga-library.sqlite");

        let mut bmp_bytes = Vec::new();
        let img = image::RgbImage::from_fn(24, 24, |x, y| {
            image::Rgb([(x * 9) as u8, (y * 9) as u8, 64])
        });
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut bmp_bytes), image::ImageFormat::Bmp)
            .expect("encode bmp");

        let comic_dir = root.join("防误删测试漫");
        let ch_dir = comic_dir.join("第01话");
        fs::create_dir_all(&ch_dir).expect("mkdir ch");
        fs::write(ch_dir.join("001.bmp"), &bmp_bytes).expect("write bmp");

        let scan = scan_library(&root, Some(&db_path)).expect("scan");
        let comic_id = scan.comics[0].id.clone();

        TEST_SIMULATE_RECYCLE_BIN_DESTRUCTIVE_ERR.with(|c| c.set(true));
        let report = slim_comics_to_webp_cbz_with_options(
            &root,
            Some(std::slice::from_ref(&comic_id)),
            Some(&db_path),
            &[] as &[&Path],
            None::<&Path>,
            false,
            |_| {},
        )
        .expect("destructive recycle error must keep verified cbz instead of losing chapter");
        TEST_SIMULATE_RECYCLE_BIN_DESTRUCTIVE_ERR.with(|c| c.set(false));

        let cbz_path = comic_dir.join("第01话.cbz");
        assert!(
            cbz_path.is_file(),
            "verified cbz MUST NOT be deleted when recycle bin error already removed source dir"
        );
        assert!(!ch_dir.exists(), "simulated destructive recycle removed source dir");
        assert_eq!(report.converted_chapters, 1);
        assert_eq!(report.failed_chapters, 0);

        let pool = UnifiedDbPool::for_db_path(&db_path);
        let chapters = pool
            .with_reader(|db| db.list_chapters_for_comic(&comic_id))
            .expect("list chapters");
        assert_eq!(chapters.len(), 1);
        assert!(same_path(&chapters[0].path, &cbz_path));

        crate::archive_stream::evict_cached_zip_archives_under(&root);
        UnifiedDbPool::evict_path(&db_path);
    }

    #[test]
    fn packing_loose_chapter_to_cbz_does_not_inflate_update_badge_and_reconciles_deleted_chapters() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("书架");
        let db_path = root.join("manga-library.sqlite");
        let comic_dir = root.join("前往地上测试");

        for ch in ["第01话", "第02话"] {
            let dir = comic_dir.join(ch);
            fs::create_dir_all(&dir).expect("mkdir initial");
            fs::write(dir.join("001.webp"), b"RIFF0000WEBP").expect("write page");
        }
        let baseline = scan_library(&root, Some(&db_path)).expect("baseline scan");
        assert!(baseline.comics[0].shelf_update_note.is_none());

        // Add 2 genuinely new chapters -> badge should be 更新了2话
        for ch in ["第03话", "第04话"] {
            let dir = comic_dir.join(ch);
            fs::create_dir_all(&dir).expect("mkdir new");
            fs::write(dir.join("001.webp"), b"RIFF0000WEBP").expect("write page");
        }
        let after_new = scan_library(&root, Some(&db_path)).expect("scan after new");
        assert_eq!(
            after_new.comics[0].shelf_update_note.as_deref(),
            Some("更新了2话")
        );

        // Simulate packing 第01话 -> 第01话.cbz on disk WITHOUT calling migrate_packed_chapter_id
        // (e.g. FS watcher races ahead of DB migration). Must NOT inflate badge to 更新了3话.
        let ch1_dir = comic_dir.join("第01话");
        let ch1_cbz = comic_dir.join("第01话.cbz");
        crate::archive_stream::pack_chapter_dir_to_cbz_atomic(
            &ch1_dir,
            &ch1_cbz,
            &crate::comic_info::ComicInfoMetadata::default(),
        )
        .expect("pack ch1");
        fs::remove_dir_all(&ch1_dir).expect("remove loose ch1");

        let after_pack = scan_library(&root, Some(&db_path)).expect("scan after pack");
        assert_eq!(
            after_pack.comics[0].shelf_update_note.as_deref(),
            Some("更新了2话"),
            "converting an existing loose chapter to .cbz must not be miscounted as a new chapter"
        );

        // Removing one updated chapter (第04话) must reconcile badge down to 更新了1话
        fs::remove_dir_all(comic_dir.join("第04话")).expect("remove ch4");
        let after_drop_one = scan_library(&root, Some(&db_path)).expect("scan after drop one");
        assert_eq!(
            after_drop_one.comics[0].shelf_update_note.as_deref(),
            Some("更新了1话"),
            "badge count must shrink to match remaining updated chapters"
        );

        // Removing the last updated chapter (第03话) must clear badge completely
        fs::remove_dir_all(comic_dir.join("第03话")).expect("remove ch3");
        let after_drop_all = scan_library(&root, Some(&db_path)).expect("scan after drop all");
        assert!(
            after_drop_all.comics[0].shelf_update_note.is_none(),
            "badge must clear when zero updated chapters remain"
        );

        crate::archive_stream::evict_cached_zip_archives_under(&root);
        UnifiedDbPool::evict_path(&db_path);
    }
}
