//! Unified cross-database deduplication index combining `manga-library.sqlite`
//! (`comics` + `remote_bind_cache`) and `MangaCon.dat` (`mc3_mangas` + `mc3_tasks`)
//! so online discovery and URL imports detect exact & cross-site duplicates in milliseconds.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::UNIX_EPOCH,
};

use crate::{
    domain::normalize_path_key,
    mangacon::{
        batch_bind::RemoteBindCandidate,
        database::{open_mangacon_readonly, with_library_readonly},
        similarity::{
            extract_char_bigrams, extract_core_before_subtitle, normalize_match_key,
            same_manga_similarity, similar_title_match, strip_decorative_brackets,
        },
    },
};

type DedupIndexCacheStore = Mutex<Vec<(DedupeIndexCacheKey, Arc<LibraryDedupeIndex>)>>;

static DEDUP_INDEX_EPOCH: AtomicU64 = AtomicU64::new(1);
static DEDUP_INDEX_CACHE: OnceLock<DedupIndexCacheStore> = OnceLock::new();
const MAX_CACHED_INDEXES: usize = 4;

/// Increments the global deduplication index version epoch so any cached `Arc<LibraryDedupeIndex>`
/// rebuilds automatically on the next lookup after library or MangaCon mutations.
pub fn bump_dedup_index_epoch() -> u64 {
    DEDUP_INDEX_EPOCH.fetch_add(1, Ordering::SeqCst) + 1
}

pub fn current_dedup_index_epoch() -> u64 {
    DEDUP_INDEX_EPOCH.load(Ordering::SeqCst)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    main_mtime_nanos: u128,
    main_len: u64,
    wal_mtime_nanos: u128,
    wal_len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DedupeIndexCacheKey {
    mangacon_db: Option<(String, Option<FileStamp>)>,
    library_db: Option<(String, Option<FileStamp>)>,
    bookshelf_root: Option<(String, Option<u128>)>,
    extra_roots: Vec<(String, Option<u128>)>,
    epoch: u64,
}

fn read_file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    let main_mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut wal_os = path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    let (wal_mtime_nanos, wal_len) = std::fs::metadata(&wal_path)
        .ok()
        .map(|wm| {
            let mt = wm
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            (mt, wm.len())
        })
        .unwrap_or((0, 0));
    Some(FileStamp {
        main_mtime_nanos,
        main_len: meta.len(),
        wal_mtime_nanos,
        wal_len,
    })
}

fn read_dir_mtime_nanos(path: &Path) -> Option<u128> {
    let meta = std::fs::metadata(path).ok()?;
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
}

fn build_cache_key(
    mangacon_db_path: Option<&Path>,
    library_db_path: Option<&Path>,
    bookshelf_root: Option<&Path>,
    extra_roots: &[PathBuf],
) -> DedupeIndexCacheKey {
    let mangacon_db = mangacon_db_path.and_then(|p| {
        let key = normalize_path_key(p);
        (!key.is_empty()).then(|| (key, read_file_stamp(p)))
    });
    let library_db = library_db_path.and_then(|p| {
        let key = normalize_path_key(p);
        (!key.is_empty()).then(|| (key, read_file_stamp(p)))
    });
    let bookshelf = bookshelf_root.and_then(|p| {
        let key = normalize_path_key(p);
        (!key.is_empty()).then(|| (key, read_dir_mtime_nanos(p)))
    });
    let mut extras: Vec<(String, Option<u128>)> = extra_roots
        .iter()
        .filter_map(|p| {
            let key = normalize_path_key(p);
            (!key.is_empty()).then(|| (key, read_dir_mtime_nanos(p)))
        })
        .collect();
    extras.sort_by(|a, b| a.0.cmp(&b.0));
    extras.dedup_by(|a, b| a.0 == b.0);
    DedupeIndexCacheKey {
        mangacon_db,
        library_db,
        bookshelf_root: bookshelf,
        extra_roots: extras,
        epoch: current_dedup_index_epoch(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimilarLibraryMatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comic_id: Option<String>,
    pub title: String,
    pub location: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default)]
    pub chapter_count: usize,
    #[serde(default)]
    pub in_active_queue: bool,
    pub similarity: f32,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DedupeStatus {
    New,
    InQueue,
    InLibrary,
    SuspectedDuplicate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DedupeMatchInfo {
    pub status: DedupeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_comic_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_uri: Option<String>,
    #[serde(default)]
    pub matched_chapter_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl DedupeMatchInfo {
    pub fn brand_new() -> Self {
        Self {
            status: DedupeStatus::New,
            matched_comic_id: None,
            matched_title: None,
            matched_location: None,
            matched_uri: None,
            matched_chapter_count: 0,
            similarity: None,
            reason: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct IndexedLibraryEntry {
    pub comic_id: Option<String>,
    pub name: String,
    pub location: String,
    pub uri: Option<String>,
    pub aliases: Vec<String>,
    pub authors: Vec<String>,
    pub chapter_count: usize,
    pub in_active_queue: bool,
}

#[derive(Debug, Clone)]
struct PrecomputedEntry {
    norm_keys: Vec<String>,
    #[allow(dead_code)]
    norm_authors: HashSet<String>,
    bigrams: HashSet<(char, char)>,
}

#[derive(Debug, Default)]
pub struct LibraryDedupeIndex {
    entries: Vec<IndexedLibraryEntry>,
    precomputed: Vec<PrecomputedEntry>,
    by_uri: HashMap<String, usize>,
    by_norm_key: HashMap<String, Vec<usize>>,
    by_core_key: HashMap<String, Vec<usize>>,
    by_author: HashMap<String, Vec<usize>>,
    by_bigram: HashMap<(char, char), Vec<usize>>,
    by_first_char: HashMap<char, Vec<usize>>,
    short_entries: Vec<usize>,
    active_queue_uris: HashSet<String>,
}

impl LibraryDedupeIndex {
    pub fn from_entries(entries: Vec<IndexedLibraryEntry>) -> Self {
        let mut index = Self::default();
        for entry in entries {
            index.push_entry(entry);
        }
        index
    }

    pub fn load(mangacon_db_path: Option<&Path>, library_db_path: Option<&Path>) -> Self {
        Self::load_with_bookshelf(mangacon_db_path, library_db_path, None)
    }

    pub fn get_or_load_cached(
        mangacon_db_path: Option<&Path>,
        library_db_path: Option<&Path>,
        bookshelf_root: Option<&Path>,
    ) -> Arc<Self> {
        Self::get_or_load_cached_with_extras(mangacon_db_path, library_db_path, bookshelf_root, &[])
    }

    pub fn get_or_load_cached_with_extras(
        mangacon_db_path: Option<&Path>,
        library_db_path: Option<&Path>,
        bookshelf_root: Option<&Path>,
        extra_roots: &[PathBuf],
    ) -> Arc<Self> {
        let cache_key =
            build_cache_key(mangacon_db_path, library_db_path, bookshelf_root, extra_roots);
        let cache_slot = DEDUP_INDEX_CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(guard) = cache_slot.lock() {
            if let Some((_, existing)) = guard.iter().find(|(k, _)| *k == cache_key) {
                return Arc::clone(existing);
            }
        }
        let built = Arc::new(Self::load_with_bookshelf_and_extras(
            mangacon_db_path,
            library_db_path,
            bookshelf_root,
            extra_roots,
        ));
        if let Ok(mut guard) = cache_slot.lock() {
            guard.retain(|(k, _)| *k != cache_key);
            guard.push((cache_key, Arc::clone(&built)));
            if guard.len() > MAX_CACHED_INDEXES {
                let overflow = guard.len() - MAX_CACHED_INDEXES;
                guard.drain(0..overflow);
            }
        }
        built
    }

    pub fn load_with_bookshelf(
        mangacon_db_path: Option<&Path>,
        library_db_path: Option<&Path>,
        bookshelf_root: Option<&Path>,
    ) -> Self {
        Self::load_with_bookshelf_and_extras(mangacon_db_path, library_db_path, bookshelf_root, &[])
    }

    pub fn load_with_bookshelf_and_extras(
        mangacon_db_path: Option<&Path>,
        library_db_path: Option<&Path>,
        bookshelf_root: Option<&Path>,
        extra_roots: &[PathBuf],
    ) -> Self {
        let mut index = Self::default();

        // 1. Collect active unfinished download task URIs & locations from MangaCon.dat
        let mut active_queue_uris: HashSet<String> = HashSet::new();
        let mut active_queue_locations: HashSet<String> = HashSet::new();
        let mut mc_entries: Vec<(String, String, String, Vec<String>)> = Vec::new();

        if let Some(mc_path) = mangacon_db_path.filter(|p| p.is_file()) {
            if let Ok(conn) = open_mangacon_readonly(mc_path) {
                if table_exists(&conn, "mc3_tasks") {
                    if let Ok(mut stmt) = conn.prepare(
                        "SELECT DISTINCT mu, location FROM mc3_tasks WHERE finished_tick IS NULL",
                    ) {
                        if let Ok(rows) = stmt.query_map([], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        }) {
                            for (mu, loc) in rows.flatten() {
                                let u = mu.trim().to_ascii_lowercase();
                                if !u.is_empty() {
                                    active_queue_uris.insert(u);
                                }
                                let manga_loc = loc
                                    .replace('/', "\\")
                                    .split('\\')
                                    .next()
                                    .unwrap_or("")
                                    .trim()
                                    .to_lowercase();
                                if !manga_loc.is_empty() {
                                    active_queue_locations.insert(manga_loc);
                                }
                            }
                        }
                    }
                }

                let mut authors_by_mid: HashMap<i64, Vec<String>> = HashMap::new();
                if table_exists(&conn, "mc3_tags") && table_exists(&conn, "mc3_tag_names") {
                    if let Ok(mut stmt) = conn.prepare(
                        "SELECT t.mid, n.name FROM mc3_tags t JOIN mc3_tag_names n ON n.rowid = t.tid",
                    ) {
                        if let Ok(rows) = stmt.query_map([], |r| {
                            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                        }) {
                            for (mid, author) in rows.flatten() {
                                let a = author.trim();
                                if !a.is_empty() {
                                    authors_by_mid.entry(mid).or_default().push(a.to_string());
                                }
                            }
                        }
                    }
                }

                if table_exists(&conn, "mc3_mangas") {
                    if let Ok(mut stmt) =
                        conn.prepare("SELECT rowid, uri, name, location FROM mc3_mangas")
                    {
                        if let Ok(rows) = stmt.query_map([], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                            ))
                        }) {
                            for (mid, uri, name, location) in rows.flatten() {
                                let u = uri.trim().to_string();
                                let n = name.trim().to_string();
                                let loc = location.trim().to_string();
                                if !u.is_empty() || !n.is_empty() {
                                    mc_entries.push((
                                        u,
                                        n,
                                        loc,
                                        authors_by_mid.remove(&mid).unwrap_or_default(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        index.active_queue_uris = active_queue_uris.clone();

        // 2. Load local library comics + cached remote bind aliases from manga-library.sqlite
        let mut seen_mc_uris: HashSet<String> = HashSet::new();
        let mut seen_mc_locs: HashSet<String> = HashSet::new();

        if let Some(lib_path) = library_db_path.filter(|p| p.is_file()) {
            let _ = with_library_readonly(lib_path, |conn| {
                let mut cached_aliases: HashMap<String, (Vec<String>, Vec<String>)> =
                    HashMap::new();
                if table_exists(conn, "remote_bind_cache") {
                    if let Ok(mut stmt) = conn.prepare(
                        "SELECT comic_id, cp_candidate_json, mhg_candidate_json FROM remote_bind_cache",
                    ) {
                        if let Ok(rows) = stmt.query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, Option<String>>(1)?,
                                r.get::<_, Option<String>>(2)?,
                            ))
                        }) {
                            for (cid, cp_j, mhg_j) in rows.flatten() {
                                let mut aliases = Vec::new();
                                let mut authors = Vec::new();
                                for raw_json in [cp_j, mhg_j].into_iter().flatten() {
                                    if let Ok(cand) =
                                        serde_json::from_str::<RemoteBindCandidate>(&raw_json)
                                    {
                                        if cand.similarity >= 0.85 {
                                            aliases.push(cand.name);
                                            aliases.extend(cand.aliases);
                                            authors.extend(cand.authors);
                                        }
                                    }
                                }
                                if !aliases.is_empty() || !authors.is_empty() {
                                    cached_aliases.insert(cid, (aliases, authors));
                                }
                            }
                        }
                    }
                }

                if table_exists(conn, "comics") {
                    let has_source_uri = column_exists(conn, "comics", "source_uri");
                    let sql = if has_source_uri {
                        r#"
                        SELECT id, name, location, COALESCE(source_uri, ''), COALESCE(author, ''),
                               COALESCE(chapter_count, 0), COALESCE(scan_status, 'matched')
                        FROM comics
                        WHERE COALESCE(scan_status, 'matched') <> 'missing'
                        "#
                    } else {
                        r#"
                        SELECT id, name, location, '', COALESCE(author, ''),
                               COALESCE(chapter_count, 0), COALESCE(scan_status, 'matched')
                        FROM comics
                        WHERE COALESCE(scan_status, 'matched') <> 'missing'
                        "#
                    };

                    if let Ok(mut stmt) = conn.prepare(sql) {
                        if let Ok(rows) = stmt.query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, i64>(5).unwrap_or(0).max(0) as usize,
                                r.get::<_, String>(6)?,
                            ))
                        }) {
                            for (id, name, location, source_uri, author_str, ch_count, status) in
                                rows.flatten()
                            {
                                let effective_uri = {
                                    let s = source_uri.trim();
                                    if !s.is_empty()
                                        && !s.to_ascii_lowercase().starts_with("local:")
                                        && s.contains(':')
                                    {
                                        Some(s.to_string())
                                    } else if !id.to_ascii_lowercase().starts_with("local:")
                                        && id.contains(':')
                                    {
                                        Some(id.clone())
                                    } else {
                                        None
                                    }
                                };
                                if let Some(ref u) = effective_uri {
                                    seen_mc_uris.insert(u.to_ascii_lowercase());
                                }
                                if !location.trim().is_empty() {
                                    seen_mc_locs.insert(location.trim().to_lowercase());
                                }

                                let mut authors: Vec<String> = author_str
                                    .split(['/', ',', '，', ';', '；'])
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(String::from)
                                    .collect();
                                let mut aliases = Vec::new();
                                if !location.trim().is_empty()
                                    && !location.trim().eq_ignore_ascii_case(name.trim())
                                {
                                    aliases.push(location.trim().to_string());
                                }
                                if let Some((extra_aliases, extra_authors)) =
                                    cached_aliases.remove(&id)
                                {
                                    aliases.extend(extra_aliases);
                                    authors.extend(extra_authors);
                                }

                                let in_active_queue = status == "imported"
                                    || effective_uri
                                        .as_deref()
                                        .is_some_and(|u| active_queue_uris.contains(&u.to_ascii_lowercase()))
                                    || active_queue_locations
                                        .contains(&location.trim().to_lowercase());

                                index.push_entry(IndexedLibraryEntry {
                                    comic_id: Some(id),
                                    name: name.trim().to_string(),
                                    location: location.trim().to_string(),
                                    uri: effective_uri,
                                    aliases,
                                    authors,
                                    chapter_count: ch_count,
                                    in_active_queue,
                                });
                            }
                        }
                    }
                }
                Ok(())
            });
        }

        // 3. Add tracked MangaCon entries not yet present in manga-library.sqlite
        for (uri, name, location, authors) in mc_entries {
            let uri_lower = uri.to_ascii_lowercase();
            let loc_lower = location.to_lowercase();
            if (!uri_lower.is_empty() && seen_mc_uris.contains(&uri_lower))
                || (!loc_lower.is_empty() && seen_mc_locs.contains(&loc_lower))
            {
                continue;
            }
            let in_active_queue = active_queue_uris.contains(&uri_lower)
                || active_queue_locations.contains(&loc_lower);
            let mut aliases = Vec::new();
            if !location.is_empty() && !location.eq_ignore_ascii_case(&name) {
                aliases.push(location.clone());
            }
            index.push_entry(IndexedLibraryEntry {
                comic_id: None,
                name: if name.is_empty() { location.clone() } else { name },
                location: location.clone(),
                uri: if uri.is_empty() { None } else { Some(uri) },
                aliases,
                authors,
                chapter_count: 0,
                in_active_queue,
            });
            if !loc_lower.is_empty() {
                seen_mc_locs.insert(loc_lower);
            }
        }

        // 4. Fallback: include top-level manga folders/archives on disk under bookshelf_root and extra_roots
        //    even if the user hasn't re-scanned them into manga-library.sqlite yet.
        for root in bookshelf_root
            .into_iter()
            .chain(extra_roots.iter().map(PathBuf::as_path))
            .filter(|p| p.is_dir())
        {
            if let Ok(entries) = std::fs::read_dir(root) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let raw_name = entry.file_name().to_string_lossy().trim().to_string();
                    if raw_name.is_empty() || raw_name.starts_with('.') {
                        continue;
                    }
                    let title = if path.is_dir() {
                        raw_name
                    } else if path.is_file() {
                        let ext = path
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if !matches!(ext.as_str(), "cbz" | "zip" | "cbr" | "rar" | "7z" | "cb7" | "epub") {
                            continue;
                        }
                        path.file_stem()
                            .and_then(|s| s.to_str())
                            .map(str::trim)
                            .unwrap_or("")
                            .to_string()
                    } else {
                        continue;
                    };
                    if title.is_empty() {
                        continue;
                    }
                    let loc_lower = title.to_lowercase();
                    if seen_mc_locs.contains(&loc_lower) {
                        continue;
                    }
                    seen_mc_locs.insert(loc_lower);
                    index.push_entry(IndexedLibraryEntry {
                        comic_id: None,
                        name: title.clone(),
                        location: title,
                        uri: None,
                        aliases: Vec::new(),
                        authors: Vec::new(),
                        chapter_count: 0,
                        in_active_queue: false,
                    });
                }
            }
        }

        index
    }

    fn push_entry(&mut self, entry: IndexedLibraryEntry) {
        let idx = self.entries.len();
        if let Some(ref uri) = entry.uri {
            let u = uri.trim().to_ascii_lowercase();
            if !u.is_empty() {
                self.by_uri.entry(u).or_insert(idx);
            }
        }

        let cleaned_name = strip_decorative_brackets(&entry.name);
        let cleaned_loc = strip_decorative_brackets(&entry.location);
        let mut norm_keys: Vec<String> = Vec::new();
        let mut entry_bigrams: HashSet<(char, char)> = HashSet::new();
        let mut is_short_entry = false;

        for raw in std::iter::once(entry.name.as_str())
            .chain(std::iter::once(entry.location.as_str()))
            .chain(std::iter::once(cleaned_name.as_str()))
            .chain(std::iter::once(cleaned_loc.as_str()))
            .chain(entry.aliases.iter().map(String::as_str))
        {
            let norm = normalize_match_key(raw);
            if norm.is_empty() {
                continue;
            }
            let char_len = norm.chars().count();
            if !norm_keys.contains(&norm) {
                if char_len >= 1 {
                    let bucket = self.by_norm_key.entry(norm.clone()).or_default();
                    if bucket.last().copied() != Some(idx) {
                        bucket.push(idx);
                    }
                }
                if char_len <= 2 {
                    is_short_entry = true;
                    if let Some(first_ch) = norm.chars().next() {
                        let bucket = self.by_first_char.entry(first_ch).or_default();
                        if bucket.last().copied() != Some(idx) {
                            bucket.push(idx);
                        }
                    }
                }
                for bg in extract_char_bigrams(&norm) {
                    entry_bigrams.insert(bg);
                }
                norm_keys.push(norm);
            }
            let core = extract_core_before_subtitle(raw);
            if core.chars().count() >= 3 {
                let bucket = self.by_core_key.entry(core).or_default();
                if bucket.last().copied() != Some(idx) {
                    bucket.push(idx);
                }
            }
        }

        if (is_short_entry || entry_bigrams.is_empty())
            && self.short_entries.last().copied() != Some(idx)
        {
            self.short_entries.push(idx);
        }
        for &bg in &entry_bigrams {
            let bucket = self.by_bigram.entry(bg).or_default();
            if bucket.last().copied() != Some(idx) {
                bucket.push(idx);
            }
        }

        let mut norm_authors = HashSet::new();
        for author in &entry.authors {
            let norm_a = normalize_match_key(author);
            if norm_a.chars().count() >= 2 && norm_authors.insert(norm_a.clone()) {
                let bucket = self.by_author.entry(norm_a).or_default();
                if bucket.last().copied() != Some(idx) {
                    bucket.push(idx);
                }
            }
        }

        self.precomputed.push(PrecomputedEntry {
            norm_keys,
            norm_authors,
            bigrams: entry_bigrams,
        });
        self.entries.push(entry);
    }

    fn collect_candidates(
        &self,
        name: &str,
        aliases: &[String],
        authors: &[String],
        already_checked: Option<&HashSet<usize>>,
    ) -> Vec<usize> {
        let mut selected: HashSet<usize> = HashSet::new();
        let mut query_bigrams: HashSet<(char, char)> = HashSet::new();
        let mut query_first_chars: HashSet<char> = HashSet::new();

        let cleaned_query = strip_decorative_brackets(name);
        for raw in std::iter::once(name)
            .chain(std::iter::once(cleaned_query.as_str()))
            .chain(aliases.iter().map(String::as_str))
        {
            let norm = normalize_match_key(raw);
            if norm.is_empty() {
                continue;
            }
            if let Some(first_ch) = norm.chars().next() {
                query_first_chars.insert(first_ch);
            }
            if let Some(bucket) = self.by_norm_key.get(&norm) {
                for &idx in bucket {
                    if already_checked.is_none_or(|c| !c.contains(&idx)) {
                        selected.insert(idx);
                    }
                }
            }
            let core = extract_core_before_subtitle(raw);
            if core.chars().count() >= 3 {
                if let Some(bucket) = self.by_core_key.get(&core) {
                    for &idx in bucket {
                        if already_checked.is_none_or(|c| !c.contains(&idx)) {
                            selected.insert(idx);
                        }
                    }
                }
            }
            for bg in extract_char_bigrams(&norm) {
                query_bigrams.insert(bg);
            }
        }

        for ch in &query_first_chars {
            if let Some(bucket) = self.by_first_char.get(ch) {
                for &idx in bucket {
                    if already_checked.is_none_or(|c| !c.contains(&idx)) {
                        selected.insert(idx);
                    }
                }
            }
        }

        for author in authors {
            let norm_a = normalize_match_key(author);
            if norm_a.chars().count() >= 2 {
                if let Some(bucket) = self.by_author.get(&norm_a) {
                    for &idx in bucket {
                        if already_checked.is_none_or(|c| !c.contains(&idx)) {
                            selected.insert(idx);
                        }
                    }
                }
            }
        }

        if !query_bigrams.is_empty() {
            let q_bg_len = query_bigrams.len();
            let mut hit_counts: HashMap<usize, u16> = HashMap::new();
            for bg in &query_bigrams {
                if let Some(bucket) = self.by_bigram.get(bg) {
                    for &idx in bucket {
                        if already_checked.is_some_and(|c| c.contains(&idx))
                            || selected.contains(&idx)
                        {
                            continue;
                        }
                        let counter = hit_counts.entry(idx).or_insert(0);
                        *counter = counter.saturating_add(1);
                    }
                }
            }
            for (idx, count) in hit_counts {
                let meta = &self.precomputed[idx];
                let entry_bg_len = meta.bigrams.len();
                let required = 2u16.min(q_bg_len.min(entry_bg_len).max(1) as u16);
                if count >= required && (!meta.bigrams.is_empty() || !meta.norm_keys.is_empty()) {
                    selected.insert(idx);
                }
            }
        }

        for &idx in &self.short_entries {
            if already_checked.is_none_or(|c| !c.contains(&idx)) {
                selected.insert(idx);
            }
        }

        let mut out: Vec<usize> = selected.into_iter().collect();
        out.sort_unstable();
        out
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn precomputed_bigram_count(&self, entry_idx: usize) -> usize {
        self.precomputed
            .get(entry_idx)
            .map(|p| p.bigrams.len() + p.norm_keys.len() + p.norm_authors.len())
            .unwrap_or(0)
    }

    pub fn check(
        &self,
        uri: &str,
        name: &str,
        aliases: &[String],
        authors: &[String],
    ) -> DedupeMatchInfo {
        let uri_trimmed = uri.trim();
        let uri_lower = uri_trimmed.to_ascii_lowercase();

        // Tier 1: Exact URI match
        if !uri_lower.is_empty() {
            if let Some(&idx) = self.by_uri.get(&uri_lower) {
                let entry = &self.entries[idx];
                let status = if entry.in_active_queue || self.active_queue_uris.contains(&uri_lower)
                {
                    DedupeStatus::InQueue
                } else {
                    DedupeStatus::InLibrary
                };
                return DedupeMatchInfo {
                    status,
                    matched_comic_id: entry.comic_id.clone(),
                    matched_title: Some(entry.name.clone()),
                    matched_location: Some(entry.location.clone()),
                    matched_uri: entry.uri.clone(),
                    matched_chapter_count: entry.chapter_count,
                    similarity: Some(1.0),
                    reason: Some(if status == DedupeStatus::InQueue {
                        "该漫画源已在下载队列中".to_string()
                    } else {
                        "书库已关联同一漫画源".to_string()
                    }),
                };
            }
            if self.active_queue_uris.contains(&uri_lower) {
                return DedupeMatchInfo {
                    status: DedupeStatus::InQueue,
                    matched_comic_id: None,
                    matched_title: Some(name.trim().to_string()),
                    matched_location: None,
                    matched_uri: Some(uri_trimmed.to_string()),
                    matched_chapter_count: 0,
                    similarity: Some(1.0),
                    reason: Some("该漫画源已在下载队列中".to_string()),
                };
            }
        }

        // Tier 2: Fast exact normalized key hit (skipping same-site distinct IDs via same_manga_similarity)
        let uri_opt = if uri_trimmed.is_empty() {
            None
        } else {
            Some(uri_trimmed)
        };
        let mut best: Option<(usize, f32, String)> = None;
        let mut checked_indices: HashSet<usize> = HashSet::new();

        let cleaned_query = strip_decorative_brackets(name);
        for raw in std::iter::once(name)
            .chain(std::iter::once(cleaned_query.as_str()))
            .chain(aliases.iter().map(String::as_str))
        {
            let norm = normalize_match_key(raw);
            if let Some(bucket) = self.by_norm_key.get(&norm) {
                for &idx in bucket {
                    if !checked_indices.insert(idx) {
                        continue;
                    }
                    let entry = &self.entries[idx];
                    if let Some((sim, reason)) = same_manga_similarity(
                        name,
                        aliases,
                        authors,
                        uri_opt,
                        &entry.name,
                        &entry.aliases,
                        &entry.authors,
                        entry.uri.as_deref(),
                    ) {
                        if best.as_ref().is_none_or(|b| sim > b.1) {
                            best = Some((idx, sim, reason));
                        }
                    }
                }
            }
        }

        // Tier 3: Sub-millisecond 2-gram inverted bucket candidate scan when no >= 0.97 hit found yet
        if best.as_ref().is_none_or(|b| b.1 < 0.97) {
            let candidates =
                self.collect_candidates(name, aliases, authors, Some(&checked_indices));
            for idx in candidates {
                let entry = &self.entries[idx];
                if let Some((sim, reason)) = same_manga_similarity(
                    name,
                    aliases,
                    authors,
                    uri_opt,
                    &entry.name,
                    &entry.aliases,
                    &entry.authors,
                    entry.uri.as_deref(),
                ) {
                    if sim >= 0.74 && best.as_ref().is_none_or(|b| sim > b.1) {
                        best = Some((idx, sim, reason));
                    }
                }
            }
        }

        if let Some((idx, sim, reason)) = best {
            let entry = &self.entries[idx];
            let status = if entry.in_active_queue {
                DedupeStatus::InQueue
            } else if sim >= 0.965 {
                DedupeStatus::InLibrary
            } else {
                DedupeStatus::SuspectedDuplicate
            };
            return DedupeMatchInfo {
                status,
                matched_comic_id: entry.comic_id.clone(),
                matched_title: Some(entry.name.clone()),
                matched_location: Some(entry.location.clone()),
                matched_uri: entry.uri.clone(),
                matched_chapter_count: entry.chapter_count,
                similarity: Some((sim * 100.0).round() / 100.0),
                reason: Some(reason),
            };
        }

        DedupeMatchInfo::brand_new()
    }

    /// Finds top similar-named comics already in the bookshelf/queue so the UI can warn
    /// the user before downloading and let them decide whether to continue.
    pub fn find_similar_matches(
        &self,
        uri: &str,
        name: &str,
        aliases: &[String],
        authors: &[String],
        max_results: usize,
    ) -> Vec<SimilarLibraryMatch> {
        if max_results == 0 || (uri.trim().is_empty() && name.trim().is_empty()) {
            return Vec::new();
        }
        let uri_trimmed = uri.trim();
        let uri_opt = if uri_trimmed.is_empty() {
            None
        } else {
            Some(uri_trimmed)
        };

        let mut candidate_indices = self.collect_candidates(name, aliases, authors, None);
        let uri_lower = uri_trimmed.to_ascii_lowercase();
        if !uri_lower.is_empty() {
            if let Some(&idx) = self.by_uri.get(&uri_lower) {
                if candidate_indices.binary_search(&idx).is_err() {
                    candidate_indices.push(idx);
                }
            }
        }

        let mut scored: Vec<SimilarLibraryMatch> = Vec::new();
        for idx in candidate_indices {
            let entry = &self.entries[idx];
            if let Some((sim, reason)) = similar_title_match(
                name,
                aliases,
                authors,
                uri_opt,
                &entry.name,
                &entry.aliases,
                &entry.authors,
                entry.uri.as_deref(),
            ) {
                scored.push(SimilarLibraryMatch {
                    comic_id: entry.comic_id.clone(),
                    title: entry.name.clone(),
                    location: entry.location.clone(),
                    uri: entry.uri.clone(),
                    chapter_count: entry.chapter_count,
                    in_active_queue: entry.in_active_queue,
                    similarity: (sim * 100.0).round() / 100.0,
                    reason,
                });
            }
        }

        scored.sort_by(|a, b| {
            b.similarity
                .partial_cmp(&a.similarity)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.chapter_count.cmp(&a.chapter_count))
                .then_with(|| a.title.cmp(&b.title))
        });

        let mut deduped = Vec::with_capacity(max_results.min(scored.len()));
        let mut seen_keys = HashSet::new();
        for item in scored {
            let key = item
                .comic_id
                .clone()
                .unwrap_or_else(|| item.location.to_lowercase());
            if seen_keys.insert(key) {
                deduped.push(item);
                if deduped.len() >= max_results {
                    break;
                }
            }
        }
        deduped
    }
}

fn table_exists(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get::<_, i64>(0),
    )
    .map(|c| c > 0)
    .unwrap_or(false)
}

fn column_exists(conn: &Connection, table: &str, col: &str) -> bool {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) else {
        return false;
    };
    let names: Vec<String> = rows.flatten().collect();
    names.iter().any(|name| name.eq_ignore_ascii_case(col))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_exact_t2s_alias_fuzzy_and_spinoff_guard() {
        let index = LibraryDedupeIndex::from_entries(vec![
            IndexedLibraryEntry {
                comic_id: Some("local:e:/书架/精灵幻想记".to_string()),
                name: "精灵幻想记".to_string(),
                location: "精灵幻想记".to_string(),
                uri: Some("cp:jinglinghuanxiangji".to_string()),
                aliases: vec!["精霊幻想記".to_string()],
                authors: vec!["北山结莉".to_string()],
                chapter_count: 68,
                in_active_queue: false,
            },
            IndexedLibraryEntry {
                comic_id: Some("local:e:/书架/迷宫饭".to_string()),
                name: "迷宫饭".to_string(),
                location: "迷宫饭".to_string(),
                uri: Some("mhg:17882".to_string()),
                aliases: vec![],
                authors: vec!["九井谅子".to_string()],
                chapter_count: 97,
                in_active_queue: true,
            },
        ]);

        // Exact URI in active queue -> InQueue
        let queued = index.check("mhg:17882", "迷宫饭", &[], &[]);
        assert_eq!(queued.status, DedupeStatus::InQueue);
        assert_eq!(queued.matched_title.as_deref(), Some("迷宫饭"));

        // Cross-site Traditional Chinese exact title -> InLibrary
        let t2s = index.check("mhg:26901", "精靈幻想記", &[], &[]);
        assert_eq!(t2s.status, DedupeStatus::InLibrary);
        assert_eq!(t2s.matched_chapter_count, 68);

        // Cross-site subtitle variant -> SuspectedDuplicate
        let subtitled = index.check(
            "mhg:26901",
            "精靈幻想記~在這個世界與你相遇~",
            &[],
            &[],
        );
        assert_eq!(subtitled.status, DedupeStatus::SuspectedDuplicate);

        // Sequel / spinoff guard -> New (never false-positive!)
        let spinoff = index.check("mhg:99999", "精灵幻想记 外传", &[], &[]);
        assert_eq!(spinoff.status, DedupeStatus::New);

        // Same-site distinct ID -> New
        let distinct_same_site = index.check("cp:other_id", "精灵幻想记", &[], &[]);
        assert_eq!(distinct_same_site.status, DedupeStatus::New);

        // Brand-new comic -> New
        let fresh = index.check("cp:bocchi", "孤独摇滚", &[], &["滨路晶".to_string()]);
        assert_eq!(fresh.status, DedupeStatus::New);

        // Spinoff IS surfaced by find_similar_matches so pre-download confirmation warns user
        let similar_spinoff = index.find_similar_matches("mhg:99999", "精灵幻想记 外传", &[], &[], 5);
        assert_eq!(similar_spinoff.len(), 1);
        assert_eq!(similar_spinoff[0].title, "精灵幻想记");

        // Unscanned bookshelf folder fallback catches local folders not yet in SQLite
        let temp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(temp.path().join("葬送的芙莉莲")).expect("dir");
        let disk_idx = LibraryDedupeIndex::load_with_bookshelf(None, None, Some(temp.path()));
        let disk_hit = disk_idx.check("cp:frieren", "葬送的芙莉蓮", &[], &[]);
        assert_eq!(disk_hit.status, DedupeStatus::InLibrary);
    }

    #[test]
    fn cached_versioned_index_reuses_arc_and_invalidates_on_epoch_and_bigram_recall_works() {
        let temp = tempfile::tempdir().expect("tempdir");
        let shelf = temp.path().join("shelf");
        std::fs::create_dir_all(shelf.join("孤独摇滚")).expect("mkdir");

        // Guard against parallel test threads calling `bump_dedup_index_epoch()` between the two reads
        let (idx1, idx2) = loop {
            let epoch_before = current_dedup_index_epoch();
            let a = LibraryDedupeIndex::get_or_load_cached(None, None, Some(&shelf));
            let b = LibraryDedupeIndex::get_or_load_cached(None, None, Some(&shelf));
            if current_dedup_index_epoch() == epoch_before {
                break (a, b);
            }
        };
        assert!(
            Arc::ptr_eq(&idx1, &idx2),
            "repeated calls with unchanged epoch and timestamps must reuse cached Arc"
        );
        assert_eq!(idx1.entry_count(), 1);
        assert!(idx1.precomputed_bigram_count(0) > 0);

        bump_dedup_index_epoch();
        let idx3 = LibraryDedupeIndex::get_or_load_cached(None, None, Some(&shelf));
        assert!(
            !Arc::ptr_eq(&idx1, &idx3),
            "bump_dedup_index_epoch() must invalidate cached Arc and rebuild"
        );

        // Large-scale 2-gram inverted index recall test (2,500 entries)
        let mut entries = Vec::with_capacity(2_505);
        for i in 0..2_500usize {
            entries.push(IndexedLibraryEntry {
                comic_id: Some(format!("local:e:/shelf/book_{i:04}")),
                name: format!("随机占位漫画第{i:04}号"),
                location: format!("随机占位漫画第{i:04}号"),
                uri: Some(format!("cp:placeholder_{i}")),
                aliases: vec![],
                authors: vec![format!("作者{i}")],
                chapter_count: 10,
                in_active_queue: false,
            });
        }
        entries.push(IndexedLibraryEntry {
            comic_id: Some("local:e:/shelf/slime".to_string()),
            name: "关于我转生变成史莱姆这档事".to_string(),
            location: "关于我转生变成史莱姆这档事".to_string(),
            uri: Some("cp:slime".to_string()),
            aliases: vec!["転生したらスライムだった件".to_string()],
            authors: vec!["伏濑".to_string()],
            chapter_count: 120,
            in_active_queue: false,
        });
        let big = LibraryDedupeIndex::from_entries(entries);

        let hit = big.check("mhg:88888", "關於我轉生變成史萊姆這檔事", &[], &[]);
        assert_eq!(hit.status, DedupeStatus::InLibrary);
        assert_eq!(hit.matched_chapter_count, 120);

        let similar = big.find_similar_matches("mhg:77777", "转生变成史莱姆", &[], &[], 5);
        assert!(
            similar.iter().any(|m| m.title == "关于我转生变成史莱姆这档事"),
            "2-gram bucket recall must surface similar slime match: {similar:?}"
        );
    }

    #[test]
    fn recalls_one_and_two_char_short_titles_symmetrically_without_authors_and_scans_extra_roots() {
        let index = LibraryDedupeIndex::from_entries(vec![
            IndexedLibraryEntry {
                comic_id: Some("local:e:/shelf/86".to_string()),
                name: "86".to_string(),
                location: "86".to_string(),
                uri: Some("cp:eightysix".to_string()),
                aliases: vec![],
                authors: vec![],
                chapter_count: 25,
                in_active_queue: false,
            },
            IndexedLibraryEntry {
                comic_id: Some("local:e:/shelf/wangzhe".to_string()),
                name: "王者".to_string(),
                location: "王者".to_string(),
                uri: Some("cp:wangzhe".to_string()),
                aliases: vec![],
                authors: vec![],
                chapter_count: 40,
                in_active_queue: false,
            },
            IndexedLibraryEntry {
                comic_id: Some("local:e:/shelf/qihun".to_string()),
                name: "棋魂".to_string(),
                location: "棋魂".to_string(),
                uri: Some("cp:qihun".to_string()),
                aliases: vec![],
                authors: vec![],
                chapter_count: 189,
                in_active_queue: false,
            },
            IndexedLibraryEntry {
                comic_id: Some("local:e:/shelf/long86".to_string()),
                name: "剑风传奇".to_string(),
                location: "剑风传奇".to_string(),
                uri: Some("cp:berserk".to_string()),
                aliases: vec![],
                authors: vec![],
                chapter_count: 375,
                in_active_queue: false,
            },
        ]);

        // Querying long subtitled title against 2-char indexed `86` (NO author!) must recall!
        let m86 = index.find_similar_matches("mhg:8601", "86-不存在的战区-", &[], &[], 5);
        assert!(
            m86.iter().any(|m| m.title == "86"),
            "2-char indexed title `86` must be recalled for `86-不存在的战区-`: {m86:?}"
        );

        // Querying `王者天下` against 2-char indexed `王者` (NO author!) must recall!
        let m_king = index.find_similar_matches("mhg:777", "王者天下", &[], &[], 5);
        assert!(
            m_king.iter().any(|m| m.title == "王者"),
            "2-char indexed title `王者` must be recalled for `王者天下`: {m_king:?}"
        );

        // Querying `棋魂` against `棋魂 [完全版]` exact-clean match
        let m_hikaru = index.check("mhg:188", "棋魂 (完全版)", &[], &[]);
        assert_eq!(m_hikaru.status, DedupeStatus::InLibrary);

        // Extra roots fallback scan
        let tmp = tempfile::tempdir().unwrap();
        let primary = tmp.path().join("primary");
        let extra = tmp.path().join("extra");
        std::fs::create_dir_all(&primary).unwrap();
        std::fs::create_dir_all(extra.join("棋魂")).unwrap();
        let idx = LibraryDedupeIndex::get_or_load_cached_with_extras(
            None,
            None,
            Some(&primary),
            std::slice::from_ref(&extra),
        );
        let hit = idx.check("mhg:qihun", "棋魂", &[], &[]);
        assert_eq!(hit.status, DedupeStatus::InLibrary);
    }
}
