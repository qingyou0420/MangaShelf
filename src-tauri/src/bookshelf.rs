use crate::domain::{CacheStats, Chapter, ChapterKind, ExtractProgress, LocalManga};
use anyhow::Result;
use std::{
    cmp::Ordering,
    collections::HashMap,
    fs,
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering as AtomicOrdering},
        Arc, Mutex, OnceLock,
    },
    time::{SystemTime, UNIX_EPOCH},
};

const SKIP_DIR_NAMES: &[&str] = &[
    ".manga-library",
    ".mangacon-companion",
    ".dedup_trash",
    "dedup-trash",
];
pub const DEDUP_TRASH_SUBDIR: &str = "dedup-trash";
const EXTRACT_COMPLETE_MARKER: &str = ".complete";
const ZIP_EOCD_SIGNATURE: &[u8; 4] = b"PK\x05\x06";
const SEVEN_ZIP_MAGIC: &[u8; 6] = &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];
const RAR4_MAGIC: &[u8; 7] = &[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00];
const RAR5_MAGIC: &[u8; 8] = &[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalChapterUnit {
    pub title: String,
    pub path: PathBuf,
    pub is_archive: bool,
}

static EXTRACT_KEY_LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
static EXTRACT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn is_transient_dir_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.starts_with(".tmp-")
        || lower.ends_with(".downloading")
        || lower.contains(".cbz.tmp-")
}

pub fn scan_bookshelf(root: impl AsRef<Path>) -> Result<Vec<LocalManga>> {
    let root = root.as_ref();
    if !root.exists() {
        return Ok(Vec::new());
    }

    let mut mangas = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let title = entry.file_name().to_string_lossy().trim().to_string();
        if title.is_empty() || should_skip_name(&title) {
            continue;
        }

        if path.is_dir() {
            mangas.push(LocalManga {
                cheap_signature: String::new(),
                title,
                directory: path,
                chapter_count: 0,
                image_count: 0,
            });
            continue;
        }

        if path.is_file() && is_archive_file(&path) {
            mangas.push(LocalManga {
                cheap_signature: String::new(),
                title: file_stem_title(&path).unwrap_or(title),
                directory: path,
                chapter_count: 0,
                image_count: 0,
            });
        }
    }

    mangas.sort_by(|a, b| a.title.cmp(&b.title));
    Ok(mangas)
}

pub fn match_local_manga(title: &str, library: &[LocalManga]) -> Option<LocalManga> {
    let target = normalize_title(title);
    library
        .iter()
        .find(|manga| normalize_title(&manga.title) == target)
        .cloned()
}

const MAX_CHEAP_SIGNATURE_DEPTH: usize = 4;

pub fn cheap_signature(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    let metadata = fs::metadata(path)?;
    if path.is_file() {
        return Ok(format!(
            "file|{}|{}",
            metadata.len(),
            modified_tick(&metadata)
        ));
    }

    let mut parts = vec![format!(
        "dir|{}|{}",
        metadata.len(),
        modified_tick(&metadata)
    )];
    if path.is_dir() {
        let mut children = Vec::new();
        collect_cheap_signature_recursive(path, "", 0, &mut children)?;
        children.sort();
        parts.extend(children);
    }
    Ok(parts.join("\n"))
}

fn collect_cheap_signature_recursive(
    dir: &Path,
    rel_prefix: &str,
    depth: usize,
    out: &mut Vec<String>,
) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if depth == 0 => return Err(err.into()),
        Err(_) => return Ok(()),
    };
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().to_string();
        if should_skip_name(&name) {
            continue;
        }
        let child = entry.path();
        let file_type = entry.file_type().ok();
        let child_meta = if file_type.as_ref().is_none_or(|ft| ft.is_dir() || ft.is_symlink()) {
            // Query the actual inode metadata for directories/symlinks because NTFS lazily flushes
            // directory mtimes in parent B-tree `FindNextFileW` records.
            match fs::metadata(&child) {
                Ok(meta) => meta,
                Err(_) => continue,
            }
        } else {
            match entry.metadata() {
                Ok(meta) => meta,
                Err(_) => continue,
            }
        };
        let rel = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        let is_dir = child_meta.is_dir();
        let kind = if is_dir { "d" } else { "f" };
        out.push(format!(
            "{kind}|{rel}|{}|{}",
            child_meta.len(),
            modified_tick(&child_meta)
        ));
        if is_dir && depth + 1 < MAX_CHEAP_SIGNATURE_DEPTH {
            let _ = collect_cheap_signature_recursive(&child, &rel, depth + 1, out);
        }
    }
    Ok(())
}

pub fn scan_comic_chapters(comic_id: &str, comic_dir: impl AsRef<Path>) -> Result<Vec<Chapter>> {
    scan_comic_chapters_reusing(comic_id, comic_dir, &[])
}

pub fn scan_comic_chapters_reusing(
    comic_id: &str,
    comic_dir: impl AsRef<Path>,
    stored: &[Chapter],
) -> Result<Vec<Chapter>> {
    let comic_dir = comic_dir.as_ref();
    if !comic_dir.exists() {
        return Ok(Vec::new());
    }

    if comic_dir.is_file() && is_archive_file(comic_dir) {
        let (page_count, fingerprint) = inspect_chapter_reusing(comic_dir, stored, true)?;
        if page_count == 0 {
            return Ok(Vec::new());
        }
        let stem_title = file_stem_title(comic_dir).unwrap_or_else(|| "全一册".to_string());
        let mut record = chapter_record_with_fingerprint(
            comic_id,
            stem_title,
            comic_dir.to_path_buf(),
            page_count,
            comic_dir,
            fingerprint,
        );
        enrich_archive_chapter_from_comic_info(comic_dir, stored, &mut record);
        return Ok(vec![record]);
    }

    if !comic_dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut chapters = Vec::new();
    for entry in fs::read_dir(comic_dir)? {
        let entry = entry?;
        let path = entry.path();
        let title = entry.file_name().to_string_lossy().trim().to_string();
        if title.is_empty() || should_skip_name(&title) {
            continue;
        }

        if path.is_dir() {
            let (page_count, fingerprint) = inspect_chapter_reusing(&path, stored, false)?;
            if page_count == 0 {
                continue;
            }
            chapters.push(chapter_record_with_fingerprint(
                comic_id,
                title,
                path,
                page_count,
                comic_dir,
                fingerprint,
            ));
        } else if path.is_file() && is_archive_file(&path) {
            let (page_count, fingerprint) = inspect_chapter_reusing(&path, stored, true)?;
            if page_count == 0 {
                continue;
            }
            let archive_title = file_stem_title(&path).unwrap_or(title);
            let mut record = chapter_record_with_fingerprint(
                comic_id,
                archive_title,
                path.clone(),
                page_count,
                comic_dir,
                fingerprint,
            );
            enrich_archive_chapter_from_comic_info(&path, stored, &mut record);
            chapters.push(record);
        }
    }

    if chapters.is_empty() {
        let (page_count, fingerprint) = inspect_chapter_reusing(comic_dir, stored, false)?;
        if page_count > 0 {
            let title = comic_dir
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("全一册")
                .to_string();
            chapters.push(chapter_record_with_fingerprint(
                comic_id,
                title,
                comic_dir.to_path_buf(),
                page_count,
                comic_dir,
                fingerprint,
            ));
        }
    }

    assign_finale_ordinals(&mut chapters);

    chapters.sort_by(|a, b| {
        chapter_kind_rank(a.special_kind)
            .cmp(&chapter_kind_rank(b.special_kind))
            .then_with(|| {
                a.ordinal
                    .unwrap_or(f32::MAX)
                    .partial_cmp(&b.ordinal.unwrap_or(f32::MAX))
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| natural_cmp(&a.title, &b.title))
    });

    Ok(chapters)
}

pub fn list_chapter_pages(chapter_path: impl AsRef<Path>) -> Result<Vec<String>> {
    list_chapter_pages_with_progress(chapter_path, None::<&Path>, |_| {})
}

pub fn list_chapter_pages_with_progress(
    chapter_path: impl AsRef<Path>,
    bookshelf_root: Option<impl AsRef<Path>>,
    on_progress: impl FnMut(crate::domain::ExtractProgress),
) -> Result<Vec<String>> {
    let chapter_path = chapter_path.as_ref();
    if !chapter_path.exists() {
        return Ok(Vec::new());
    }

    if chapter_path.is_file() && is_streaming_zip_archive(chapter_path) {
        return crate::archive_stream::list_zip_page_tokens(chapter_path);
    }

    if chapter_path.is_file() && is_archive_file(chapter_path) {
        let root = bookshelf_root.as_ref().map(|path| path.as_ref());
        return list_archive_pages(chapter_path, root, on_progress);
    }

    let mut pages = Vec::new();
    collect_image_pages(chapter_path, &mut pages)?;
    pages.sort_by(|a, b| compare_page_paths(a.as_path(), b.as_path()));

    Ok(pages
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}

pub fn find_first_image_page(path: impl AsRef<Path>) -> Result<Option<PathBuf>> {
    find_first_image_page_in(path, None)
}

pub fn find_first_image_page_in(
    path: impl AsRef<Path>,
    cache_root: Option<&Path>,
) -> Result<Option<PathBuf>> {
    let path = path.as_ref();
    if !path.exists() {
        return Ok(None);
    }

    if path.is_file() && is_streaming_zip_archive(path) {
        return Ok(crate::archive_stream::find_first_zip_image_token(path)?.map(PathBuf::from));
    }

    if path.is_file() && is_archive_file(path) {
        let root = resolve_cover_preview_root(path, cache_root);
        return extract_first_archive_image(path, Some(&root));
    }

    let mut pages = Vec::new();
    collect_image_pages(path, &mut pages)?;
    pages.sort_by(|a, b| compare_page_paths(a.as_path(), b.as_path()));
    if let Some(page) = pages.into_iter().next() {
        return Ok(Some(page));
    }

    if path.is_dir() {
        let mut archives = Vec::new();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            if should_skip_name(&name) {
                continue;
            }
            let child = entry.path();
            if child.is_file() && is_archive_file(&child) {
                archives.push(child);
            }
        }
        archives.sort_by(|a, b| compare_page_paths(a, b));
        for archive in archives {
            if is_streaming_zip_archive(&archive) {
                if let Some(token) = crate::archive_stream::find_first_zip_image_token(&archive)? {
                    return Ok(Some(PathBuf::from(token)));
                }
                continue;
            }
            let root = resolve_cover_preview_root(&archive, cache_root);
            if let Some(page) = extract_first_archive_image(&archive, Some(&root))? {
                return Ok(Some(page));
            }
        }
    }

    Ok(None)
}

fn resolve_cover_preview_root(archive_path: &Path, explicit_root: Option<&Path>) -> PathBuf {
    if let Some(root) = explicit_root.filter(|r| !r.as_os_str().is_empty()) {
        return root.to_path_buf();
    }
    let parent = archive_path.parent().unwrap_or_else(|| Path::new("."));
    // Check if parent or grandparent is already a bookshelf root (contains .manga-library or index db).
    for dir in [Some(parent), parent.parent()].into_iter().flatten() {
        if dir.join(".manga-library").is_dir()
            || dir.join("manga-library.sqlite").is_file()
            || dir.join("mangacon-companion.sqlite").is_file()
        {
            return dir.to_path_buf();
        }
    }
    // When archive is inside a comic directory (e.g., <bookshelf>/<comic>/<chapter>.cbz),
    // prefer the parent of the comic directory (<bookshelf>) only when grandparent is not a bare drive root.
    parent
        .parent()
        .filter(|grandparent| {
            !grandparent.as_os_str().is_empty() && grandparent.parent().is_some()
        })
        .unwrap_or(parent)
        .to_path_buf()
}

pub fn manga_directory_fingerprint(path: impl AsRef<Path>) -> Result<String> {
    Ok(digest_v2(&listing_fingerprint(path)?))
}

pub fn listing_fingerprint(path: impl AsRef<Path>) -> Result<String> {
    let root = path.as_ref();
    if !root.exists() {
        return Ok(String::new());
    }

    if root.is_file() && is_archive_file(root) {
        return archive_fingerprint(root);
    }

    let mut entries = Vec::new();
    let mut direct_images = 0usize;
    let mut nested_archives = Vec::new();
    collect_fingerprint_and_counts(
        root,
        root,
        &mut entries,
        &mut direct_images,
        &mut nested_archives,
    )?;
    entries.sort();
    Ok(entries.join("\n"))
}

pub fn digest_v2(listing: &str) -> String {
    format!("v2:{:016x}", fnv1a64(listing.as_bytes()))
}

pub(crate) fn fnv1a64(data: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325;
    for byte in data {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn inspect_chapter_reusing(
    path: &Path,
    stored: &[Chapter],
    archive: bool,
) -> Result<(usize, Option<String>)> {
    if archive {
        let listing = archive_fingerprint(path)?;
        let digest = digest_v2(&listing);
        if let Some(previous) = stored.iter().find(|chapter| {
            chapter.fingerprint.as_deref() == Some(digest.as_str())
                && same_entry(&chapter.path, path)
        }) {
            return Ok((previous.page_count, Some(digest)));
        }
        return Ok((count_images_in_archive(path)?, Some(digest)));
    }

    if !path.is_dir() {
        return Ok((0, None));
    }

    let mut entries = Vec::new();
    let mut direct_images = 0usize;
    let mut nested_archives = Vec::new();
    collect_fingerprint_and_counts(
        path,
        path,
        &mut entries,
        &mut direct_images,
        &mut nested_archives,
    )?;
    entries.sort();
    let listing = entries.join("\n");
    let digest = digest_v2(&listing);

    if let Some(previous) = stored.iter().find(|chapter| {
        chapter.fingerprint.as_deref() == Some(digest.as_str())
            && same_entry(&chapter.path, path)
    }) {
        return Ok((previous.page_count, Some(digest)));
    }

    let mut total_images = direct_images;
    for nested_archive in nested_archives {
        total_images += count_images_in_archive(&nested_archive)?;
    }
    Ok((total_images, Some(digest)))
}

fn same_entry(left: &Path, right: &Path) -> bool {
    left == right
        || left
            .to_string_lossy()
            .replace('\\', "/")
            .eq_ignore_ascii_case(&right.to_string_lossy().replace('\\', "/"))
}

fn chapter_record_with_fingerprint(
    comic_id: &str,
    title: String,
    path: PathBuf,
    page_count: usize,
    comic_dir: &Path,
    fingerprint: Option<String>,
) -> Chapter {
    let relative = path
        .strip_prefix(comic_dir)
        .ok()
        .map(|value| value.to_string_lossy().replace('\\', "/"))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ".".into());
    Chapter {
        id: format!("{comic_id}::{relative}"),
        comic_id: comic_id.to_string(),
        title: title.clone(),
        path,
        ordinal: chapter_ordinal(&title),
        page_count,
        read_progress_page: 0,
        special_kind: classify_chapter_kind(&title),
        fingerprint,
        is_updated: false,
    }
}

pub(crate) fn collect_image_pages_public(path: &Path, pages: &mut Vec<PathBuf>) -> Result<()> {
    collect_image_pages(path, pages)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LoosePage {
    pub path: PathBuf,
    bytes: u64,
    modified: SystemTime,
}

/// A directory may only be retired if the entire original fits the image-only CBZ.
/// Refuse links, nested paths and sidecars (including the user's own ComicInfo.xml).
/// Recheck this snapshot before retiring a directory that may have changed during packing.
pub(crate) fn loose_page_snapshot(dir: &Path) -> io::Result<Option<Vec<LoosePage>>> {
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Ok(None);
    }
    let mut pages = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file()
            || !is_image_file(&path)
            || entry.file_name().to_str().is_none_or(|s| s.contains('\\'))
        {
            return Ok(None);
        }
        pages.push(LoosePage {
            path,
            bytes: meta.len(),
            modified: meta.modified()?,
        });
    }
    pages.sort_by(|a, b| compare_page_paths(&a.path, &b.path).then(a.path.cmp(&b.path)));
    Ok(Some(pages))
}

fn collect_image_pages(path: &Path, pages: &mut Vec<PathBuf>) -> Result<()> {
    if !path.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let child = entry?.path();
        let name = child
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if child.is_dir() {
            if should_skip_name(name) {
                continue;
            }
            collect_image_pages(&child, pages)?;
        } else if child.is_file() && is_image_file(&child) {
            pages.push(child);
        }
    }
    Ok(())
}

fn collect_fingerprint_and_counts(
    root: &Path,
    path: &Path,
    entries: &mut Vec<String>,
    direct_images: &mut usize,
    nested_archives: &mut Vec<PathBuf>,
) -> Result<()> {
    if path.is_file() && is_archive_file(path) {
        entries.push(archive_fingerprint(path)?);
        nested_archives.push(path.to_path_buf());
        return Ok(());
    }
    if !path.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let child = entry?.path();
        let name = child
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if should_skip_name(name) {
            continue;
        }
        if child.is_dir() {
            collect_fingerprint_and_counts(root, &child, entries, direct_images, nested_archives)?;
        } else if child.is_file() && is_image_file(&child) {
            let metadata = fs::metadata(&child)?;
            let relative = child.strip_prefix(root).unwrap_or(child.as_path());
            entries.push(format!(
                "{}|{}|{}",
                relative.to_string_lossy().replace('\\', "/"),
                metadata.len(),
                modified_tick(&metadata)
            ));
            *direct_images += 1;
        } else if child.is_file() && is_archive_file(&child) {
            entries.push(archive_fingerprint(&child)?);
            nested_archives.push(child);
        }
    }
    Ok(())
}

fn archive_fingerprint(path: &Path) -> Result<String> {
    let metadata = fs::metadata(path)?;
    Ok(format!(
        "{}|{}|{}",
        path.to_string_lossy().replace('\\', "/"),
        metadata.len(),
        modified_tick(&metadata)
    ))
}

fn modified_tick(metadata: &fs::Metadata) -> u128 {
    metadata
        .modified()
        .unwrap_or(SystemTime::UNIX_EPOCH)
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

pub(crate) fn compare_page_paths_public(a: &Path, b: &Path) -> Ordering {
    compare_page_paths(a, b)
}

fn compare_page_paths(a: &Path, b: &Path) -> Ordering {
    let a_name = a
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let b_name = b
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();

    natural_cmp(a_name, b_name).then_with(|| a.to_string_lossy().cmp(&b.to_string_lossy()))
}

pub fn natural_cmp_public(a: &str, b: &str) -> Ordering {
    natural_cmp(a, b)
}

fn enrich_archive_chapter_from_comic_info(
    archive_path: &Path,
    stored: &[Chapter],
    record: &mut Chapter,
) {
    if !is_zip_archive(archive_path) {
        return;
    }
    if let Some(previous) = stored.iter().find(|ch| {
        ch.fingerprint.is_some()
            && ch.fingerprint == record.fingerprint
            && same_entry(&ch.path, archive_path)
    }) {
        record.title = previous.title.clone();
        record.ordinal = previous.ordinal;
        record.special_kind = previous.special_kind;
        return;
    }
    let Some(info) = crate::comic_info::read_comic_info_from_zip(archive_path) else {
        return;
    };
    let stem_is_numeric_only = !record.title.is_empty()
        && record
            .title
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '_');
    if stem_is_numeric_only {
        if let Some(xml_title) = info.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            record.title = xml_title.to_string();
            record.special_kind = classify_chapter_kind(&record.title);
            record.ordinal = chapter_ordinal(&record.title).or(info.number);
            return;
        }
    }
    if record.ordinal.is_none() || (stem_is_numeric_only && info.number.is_some()) {
        if let Some(num) = info.number {
            record.ordinal = Some(num);
        }
    }
}

fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut a_index = 0;
    let mut b_index = 0;

    loop {
        let a_token = next_natural_token(a, a_index);
        let b_token = next_natural_token(b, b_index);

        let (a_digits, a_part, next_a) = match a_token {
            Some(token) => token,
            None => {
                return if b_token.is_none() {
                    Ordering::Equal
                } else {
                    Ordering::Less
                }
            }
        };
        let (b_digits, b_part, next_b) = match b_token {
            Some(token) => token,
            None => return Ordering::Greater,
        };

        let ordering = if a_digits && b_digits {
            compare_number_tokens(a_part, b_part)
        } else {
            a_part
                .to_ascii_lowercase()
                .cmp(&b_part.to_ascii_lowercase())
        };

        if ordering != Ordering::Equal {
            return ordering;
        }

        a_index = next_a;
        b_index = next_b;
    }
}

fn next_natural_token(value: &str, start: usize) -> Option<(bool, &str, usize)> {
    let bytes = value.as_bytes();
    if start >= bytes.len() {
        return None;
    }

    let is_digit = bytes[start].is_ascii_digit();
    let mut end = start + 1;
    while end < bytes.len() && bytes[end].is_ascii_digit() == is_digit {
        end += 1;
    }

    Some((is_digit, &value[start..end], end))
}

fn compare_number_tokens(a: &str, b: &str) -> Ordering {
    let a_trimmed = a.trim_start_matches('0');
    let b_trimmed = b.trim_start_matches('0');
    let a_number = if a_trimmed.is_empty() { "0" } else { a_trimmed };
    let b_number = if b_trimmed.is_empty() { "0" } else { b_trimmed };

    a_number
        .len()
        .cmp(&b_number.len())
        .then_with(|| a_number.cmp(b_number))
        .then_with(|| a.len().cmp(&b.len()))
}

#[cfg(test)]
fn inspect_manga_directory(path: &Path) -> Result<(usize, usize)> {
    let mut chapter_count = 0;
    let mut image_count = 0;
    let direct_images = count_images_in_directory(path)?;

    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let child = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if should_skip_name(&name) {
            continue;
        }
        if child.is_dir() {
            let images = count_images_recursive(&child)?;
            if images > 0 {
                chapter_count += 1;
                image_count += images;
            }
        } else if child.is_file() && is_archive_file(&child) {
            let images = count_images_in_archive(&child)?;
            if images > 0 {
                chapter_count += 1;
                image_count += images;
            }
        }
    }

    if image_count == 0 && direct_images > 0 {
        chapter_count = 1;
        image_count = direct_images;
    }

    Ok((chapter_count, image_count))
}

fn count_images_recursive(path: &Path) -> Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let child = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if should_skip_name(&name) {
            continue;
        }
        if child.is_dir() {
            count += count_images_recursive(&child)?;
        } else if is_image_file(&child) {
            count += 1;
        } else if is_archive_file(&child) {
            count += count_images_in_archive(&child)?;
        }
    }
    Ok(count)
}

#[cfg(test)]
fn count_images_in_directory(path: &Path) -> Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(path)? {
        let child: PathBuf = entry?.path();
        if child.is_file() && is_image_file(&child) {
            count += 1;
        }
    }
    Ok(count)
}

pub fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "avif"
            )
        })
}

pub fn is_archive_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "zip" | "cbz" | "epub" | "rar" | "cbr" | "7z" | "cb7"
            )
        })
}

pub fn is_zip_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "zip" | "cbz"))
}

pub fn is_epub_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("epub"))
}

pub fn is_streaming_zip_archive(path: &Path) -> bool {
    is_zip_archive(path) || is_epub_archive(path)
}

pub fn is_rar_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "rar" | "cbr"))
}

pub fn is_seven_zip_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "7z" | "cb7"))
}

pub fn is_external_extract_archive(path: &Path) -> bool {
    is_rar_archive(path) || is_seven_zip_archive(path)
}

/// Verifies ZIP EOCD (`PK\x05\x06`) signature in tail AND valid ZIP central directory with at
/// least 1 readable image entry, regardless of filename extension (supports atomic `.cbz.tmp`
/// staging files before rename).
pub fn is_valid_zip_archive_content(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};

    if !path.is_file() {
        return false;
    }
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let file_len = meta.len();
    if file_len < 16 {
        return false;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let tail_len = file_len.min(65_557) as usize;
    if file.seek(SeekFrom::End(-(tail_len as i64))).is_err() {
        return false;
    }
    let mut tail = vec![0u8; tail_len];
    if file.read_exact(&mut tail).is_err() {
        return false;
    }
    if !tail.windows(4).any(|w| w == ZIP_EOCD_SIGNATURE) {
        return false;
    }
    if file.seek(SeekFrom::Start(0)).is_err() {
        return false;
    }
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return false;
    };
    for idx in 0..archive.len() {
        if let Ok(entry) = archive.by_index(idx) {
            let name = entry.name();
            if entry.is_file() && !name.contains("__MACOSX") && is_image_name(name) {
                return true;
            }
        }
    }
    false
}

/// Validates that `path` is a genuine, non-truncated comic archive:
/// - `.cbz`/`.zip`/`.epub`: verifies ZIP EOCD (`PK\x05\x06`) signature in tail AND valid ZIP
///   central directory with at least 1 readable image entry.
/// - `.7z`/`.cb7`: verifies 7z 6-byte magic header (`37 7A BC AF 27 1C`).
/// - `.rar`/`.cbr`: verifies RAR4 or RAR5 magic signature.
pub fn is_valid_comic_archive_file(path: &Path) -> bool {
    use std::io::Read;

    if !path.is_file() || !is_archive_file(path) {
        return false;
    }
    if is_streaming_zip_archive(path) {
        return is_valid_zip_archive_content(path);
    }
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let file_len = meta.len();
    if file_len < 16 {
        return false;
    }

    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 8];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    if is_seven_zip_archive(path) {
        return file_len >= 32 && &header[..6] == SEVEN_ZIP_MAGIC;
    }
    if is_rar_archive(path) {
        return &header[..7] == RAR4_MAGIC || &header[..8] == RAR5_MAGIC;
    }
    false
}

/// Enumerates all local chapter units under `comic_dir`, recognizing BOTH loose-image chapter
/// subdirectories AND valid chapter archive files (`.cbz`/`.zip`/`.epub`/`.7z`/`.cb7`/`.rar`/`.cbr`).
/// Shared by bookshelf scanning, batch-binding, deduplication, and WebP slimming.
pub fn enumerate_local_chapter_units(comic_dir: &Path) -> Result<Vec<LocalChapterUnit>> {
    if !comic_dir.exists() {
        return Ok(Vec::new());
    }
    if comic_dir.is_file() {
        if is_valid_comic_archive_file(comic_dir) {
            let title = file_stem_title(comic_dir).unwrap_or_else(|| "全一册".to_string());
            return Ok(vec![LocalChapterUnit {
                title,
                path: comic_dir.to_path_buf(),
                is_archive: true,
            }]);
        }
        return Ok(Vec::new());
    }
    if !comic_dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut units: Vec<LocalChapterUnit> = Vec::new();
    for entry in fs::read_dir(comic_dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().trim().to_string();
        if name.is_empty() || should_skip_name(&name) {
            continue;
        }
        if path.is_dir() {
            if count_images_recursive(&path).unwrap_or(0) > 0 {
                units.push(LocalChapterUnit {
                    title: name,
                    path,
                    is_archive: false,
                });
            }
        } else if path.is_file() && is_valid_comic_archive_file(&path) {
            let title = file_stem_title(&path).unwrap_or(name);
            units.push(LocalChapterUnit {
                title,
                path,
                is_archive: true,
            });
        }
    }

    if units.is_empty() {
        let mut direct_pages = Vec::new();
        collect_image_pages(comic_dir, &mut direct_pages)?;
        if !direct_pages.is_empty() {
            let title = comic_dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("全一册")
                .to_string();
            units.push(LocalChapterUnit {
                title,
                path: comic_dir.to_path_buf(),
                is_archive: false,
            });
        }
    }

    units.sort_by(|a, b| {
        chapter_ordinal(&a.title)
            .unwrap_or(f32::MAX)
            .partial_cmp(&chapter_ordinal(&b.title).unwrap_or(f32::MAX))
            .unwrap_or(Ordering::Equal)
            .then_with(|| natural_cmp(&a.title, &b.title))
    });
    Ok(units)
}

enum RarCli {
    SevenZip(PathBuf),
    Unrar(PathBuf),
}

fn find_seven_zip_cli() -> Option<PathBuf> {
    const SEVEN_ZIP: &[&str] = &[
        r"C:\Program Files\7-Zip\7z.exe",
        r"C:\Program Files (x86)\7-Zip\7z.exe",
    ];
    for candidate in SEVEN_ZIP {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    lookup_on_path("7z.exe").or_else(|| lookup_on_path("7z"))
}

fn find_rar_cli() -> Option<RarCli> {
    if let Some(path) = find_seven_zip_cli() {
        return Some(RarCli::SevenZip(path));
    }

    const UNRAR: &[&str] = &[
        r"C:\Program Files\WinRAR\UnRAR.exe",
        r"C:\Program Files (x86)\WinRAR\UnRAR.exe",
        r"C:\Program Files\WinRAR\WinRAR.exe",
        r"C:\Program Files (x86)\WinRAR\WinRAR.exe",
    ];
    for candidate in UNRAR {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(RarCli::Unrar(path));
        }
    }
    lookup_on_path("UnRAR.exe")
        .or_else(|| lookup_on_path("unrar"))
        .map(RarCli::Unrar)
}

fn find_external_archive_cli(archive_path: &Path) -> Result<RarCli> {
    if is_seven_zip_archive(archive_path) {
        return find_seven_zip_cli()
            .map(RarCli::SevenZip)
            .ok_or_else(seven_zip_unavailable);
    }
    find_rar_cli().ok_or_else(rar_unavailable)
}

fn lookup_on_path(name: &str) -> Option<PathBuf> {
    let output = run_hidden(Command::new("where").arg(name)).ok()?;
    if !output.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    let path = PathBuf::from(line);
    path.is_file().then_some(path)
}

fn run_hidden(command: &mut Command) -> io::Result<std::process::Output> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.output()
}

fn rar_unavailable() -> anyhow::Error {
    anyhow::anyhow!("无法解压 rar/cbr：未找到 7-Zip 或 WinRAR。安装其中之一后即可阅读。")
}

fn seven_zip_unavailable() -> anyhow::Error {
    anyhow::anyhow!("无法解压 7z/cb7：未找到 7-Zip（7z.exe）。安装 7-Zip 后即可阅读。")
}

fn list_rar_image_names(archive_path: &Path) -> Result<Vec<String>> {
    let cli = find_external_archive_cli(archive_path)?;
    let output = match &cli {
        RarCli::SevenZip(tool) => run_hidden(
            Command::new(tool)
                .arg("l")
                .arg("-slt")
                .arg("-ba")
                .arg("-sccUTF-8")
                .arg(archive_path),
        )?,
        RarCli::Unrar(tool) => run_hidden(Command::new(tool).arg("lb").arg(archive_path))?,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "列出压缩包内容失败：{}",
            stderr.trim().chars().take(180).collect::<String>()
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let names = match cli {
        RarCli::SevenZip(_) => parse_seven_zip_list(&stdout),
        RarCli::Unrar(_) => stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && is_image_name(line))
            .map(str::to_string)
            .collect(),
    };
    Ok(names)
}

fn parse_seven_zip_list(stdout: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut current_path: Option<String> = None;
    let mut is_folder = false;
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            if let Some(path) = current_path.take() {
                if !is_folder && is_image_name(&path) {
                    names.push(path);
                }
            }
            is_folder = false;
            continue;
        }
        if let Some(value) = line.strip_prefix("Path = ") {
            current_path = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("Folder = ") {
            is_folder = value != "-";
        }
    }
    if let Some(path) = current_path {
        if !is_folder && is_image_name(&path) {
            names.push(path);
        }
    }
    names
}

fn extract_rar_archive(archive_path: &Path, dest: &Path) -> Result<()> {
    let cli = find_external_archive_cli(archive_path)?;
    fs::create_dir_all(dest)?;
    let output = match cli {
        RarCli::SevenZip(tool) => run_hidden(
            Command::new(tool)
                .arg("x")
                .arg("-y")
                .arg("-sccUTF-8")
                .arg(format!("-o{}", dest.display()))
                .arg(archive_path),
        )?,
        RarCli::Unrar(tool) => run_hidden(
            Command::new(tool)
                .arg("x")
                .arg("-y")
                .arg(archive_path)
                .arg(dest),
        )?,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "解压压缩包失败：{}",
            stderr.trim().chars().take(180).collect::<String>()
        );
    }
    Ok(())
}

fn extract_first_rar_image(
    archive_path: &Path,
    dest_parent: Option<&Path>,
) -> Result<Option<PathBuf>> {
    let mut names = list_rar_image_names(archive_path)?;
    names.sort_by(|a, b| natural_cmp(a, b));
    let Some(name) = names.into_iter().next() else {
        return Ok(None);
    };
    let parent = dest_parent.unwrap_or_else(|| Path::new("."));
    let out_dir = parent.join(".manga-library").join("cover-preview");
    fs::create_dir_all(&out_dir)?;
    let file_name = Path::new(&name)
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("cover.jpg"));
    let archive_hash = fnv1a64(archive_path.to_string_lossy().as_bytes());
    let out_path = out_dir.join(format!(
        "{archive_hash:016x}-{}",
        sanitize_component(&file_name.to_string_lossy())
    ));
    let key_lock = lock_for_extract_cache(&out_path);
    let _guard = key_lock.lock().unwrap_or_else(|err| err.into_inner());
    if out_path.is_file() && fs::metadata(&out_path).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(Some(out_path));
    }
    let nonce = EXTRACT_TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let staging = out_dir.join(format!(
        ".tmp-preview-{archive_hash:016x}-{}-{nonce}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let extract_res = extract_rar_named(archive_path, &staging, &name);
    if let Err(err) = extract_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }
    let extracted = find_extracted_file(&staging, &file_name.to_string_lossy())
        .or_else(|| find_first_file(&staging));
    if let Some(extracted) = extracted {
        if extracted != out_path {
            let tmp_file = out_dir.join(format!(
                ".tmp-file-{archive_hash:016x}-{}-{nonce}",
                std::process::id()
            ));
            if fs::copy(&extracted, &tmp_file).is_ok() {
                if fs::rename(&tmp_file, &out_path).is_err() {
                    let _ = fs::remove_file(&tmp_file);
                }
            } else {
                let _ = fs::remove_file(&tmp_file);
            }
        }
    }
    let _ = fs::remove_dir_all(&staging);
    if out_path.is_file() {
        Ok(Some(out_path))
    } else {
        Ok(None)
    }
}

fn extract_rar_named(archive_path: &Path, dest: &Path, name: &str) -> Result<()> {
    let cli = find_external_archive_cli(archive_path)?;
    let output = match cli {
        RarCli::SevenZip(tool) => run_hidden(
            Command::new(tool)
                .arg("e")
                .arg("-y")
                .arg("-sccUTF-8")
                .arg(format!("-o{}", dest.display()))
                .arg(archive_path)
                .arg(name),
        )?,
        RarCli::Unrar(tool) => run_hidden(
            Command::new(tool)
                .arg("e")
                .arg("-y")
                .arg(archive_path)
                .arg(name)
                .arg(dest),
        )?,
    };
    if !output.status.success() {
        extract_rar_archive(archive_path, dest)?;
    }
    Ok(())
}

fn find_extracted_file(root: &Path, file_name: &str) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(file_name))
            {
                return Some(path);
            }
        }
    }
    None
}

fn find_first_file(root: &Path) -> Option<PathBuf> {
    let mut pages = Vec::new();
    collect_image_pages(root, &mut pages).ok()?;
    pages.sort_by(|a, b| compare_page_paths(a, b));
    pages.into_iter().next()
}

fn should_skip_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.starts_with('.')
        || is_transient_dir_name(trimmed)
        || SKIP_DIR_NAMES
            .iter()
            .any(|skip| trimmed.eq_ignore_ascii_case(skip))
}

fn file_stem_title(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
}

fn normalize_title(title: &str) -> String {
    title
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn classify_chapter_kind(title: &str) -> ChapterKind {
    let trimmed = title.trim();
    if trimmed.contains("机翻") || trimmed.contains("機翻") {
        return ChapterKind::MachineTranslation;
    }
    if is_explicit_extra_title(trimmed) {
        return ChapterKind::Other;
    }
    if is_regular_chapter_label(trimmed) {
        return ChapterKind::Regular;
    }
    if trimmed.contains('卷') || trimmed.contains('巻') {
        return ChapterKind::Volume;
    }
    ChapterKind::Other
}

pub fn is_finale_chapter_title(title: &str) -> bool {
    let trimmed = title.trim();
    ["最终话", "最終話", "最终回", "最終回", "大结局", "大結局"]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

fn is_explicit_extra_title(trimmed: &str) -> bool {
    const EXTRA_KEYWORDS: &[&str] = &[
        "番外",
        "外传",
        "外傳",
        "特别篇",
        "特別篇",
        "特别短篇",
        "特別短篇",
        "附录",
        "附錄",
        "特典",
        "人气投票",
        "人氣投票",
        "设定资料",
        "設定資料",
        "设定集",
        "設定集",
        "宣传",
        "宣傳",
        "预告",
        "預告",
        "休刊",
        "插画集",
        "插畫集",
        "贺图",
        "賀圖",
    ];
    EXTRA_KEYWORDS.iter().any(|kw| trimmed.contains(kw)) || trimmed == "短篇"
}

fn is_regular_chapter_label(trimmed: &str) -> bool {
    if is_finale_chapter_title(trimmed) {
        return true;
    }
    if let Some(after_di) = trimmed.strip_prefix('第') {
        let after_di = after_di.trim_start();
        if let Some((_, rest)) =
            parse_leading_number(after_di).or_else(|| parse_chinese_number(after_di))
        {
            let suffix = rest.trim_start();
            if suffix.starts_with(['话', '話', '回', '集', '章', '幕', '夜']) {
                return true;
            }
            if let Some(after_part) = suffix.strip_prefix('部') {
                let after_part = after_part.trim_start();
                if let Some(after_second_di) = after_part.strip_prefix('第') {
                    let after_second_di = after_second_di.trim_start();
                    if let Some((_, rest2)) = parse_leading_number(after_second_di)
                        .or_else(|| parse_chinese_number(after_second_di))
                    {
                        if rest2
                            .trim_start()
                            .starts_with(['话', '話', '回', '集', '章', '幕', '夜'])
                        {
                            return true;
                        }
                    }
                }
            }
        }
    }
    if let Some((_, rest)) = parse_leading_number(trimmed).or_else(|| parse_chinese_number(trimmed))
    {
        if rest.trim_start().starts_with(['话', '話', '回']) {
            return true;
        }
    }
    false
}

pub fn assign_finale_ordinals(chapters: &mut [Chapter]) {
    let max_regular = chapters
        .iter()
        .filter(|ch| ch.special_kind == ChapterKind::Regular)
        .filter_map(|ch| ch.ordinal)
        .fold(0.0_f32, f32::max);
    for ch in chapters.iter_mut() {
        if ch.special_kind == ChapterKind::Regular
            && ch.ordinal.is_none()
            && is_finale_chapter_title(&ch.title)
        {
            ch.ordinal = Some(max_regular.floor() + 1.0);
        }
    }
}

fn chapter_kind_rank(kind: ChapterKind) -> u8 {
    match kind {
        ChapterKind::Regular => 0,
        ChapterKind::MachineTranslation => 1,
        ChapterKind::Volume => 2,
        ChapterKind::Other => 3,
    }
}

pub fn chapter_ordinal(title: &str) -> Option<f32> {
    if let Some(marked) = extract_marked_ordinal(title) {
        return Some(marked);
    }
    if let Some(unprefixed) = extract_unprefixed_unit_ordinal(title) {
        return Some(unprefixed);
    }
    extract_first_number(title)
}

fn sub_part_offset(suffix_after_unit: &str, base_num: f32) -> f32 {
    if (base_num - base_num.trunc()).abs() >= 1e-4 {
        return 0.0;
    }
    let s = suffix_after_unit
        .trim()
        .trim_start_matches(['·', '-', '_', ':', '：', '(', '（', '[', '【'])
        .trim_end_matches([')', '）', ']', '】'])
        .trim();
    if s.starts_with("前篇") || s.starts_with("前編") || s == "上" || s.starts_with("上篇") {
        0.01
    } else if s.starts_with("中篇") || s.starts_with("中編") || s == "中" {
        0.02
    } else if s.starts_with("后篇")
        || s.starts_with("後篇")
        || s.starts_with("后編")
        || s.starts_with("後編")
        || s == "下"
        || s.starts_with("下篇")
    {
        0.03
    } else {
        0.0
    }
}

fn extract_marked_ordinal(title: &str) -> Option<f32> {
    let mut part_prefix: Option<f32> = None;
    for (idx, _) in title.match_indices('第') {
        let after = title[idx + '第'.len_utf8()..].trim_start();
        if let Some((num, rest)) =
            parse_leading_number(after).or_else(|| parse_chinese_number(after))
        {
            let suffix = rest.trim_start();
            if suffix.starts_with('部') {
                part_prefix = Some(num);
                continue;
            }
            if let Some(unit) = suffix
                .chars()
                .next()
                .filter(|c| ['话', '話', '卷', '巻', '回', '集', '章', '册', '冊', '季', '期', '幕', '夜'].contains(c))
            {
                let after_unit = &suffix[unit.len_utf8()..];
                let base = match part_prefix {
                    Some(p) if p >= 2.0 => (p - 1.0) * 1000.0 + num,
                    _ => num,
                };
                return Some(base + sub_part_offset(after_unit, num));
            }
        }
    }

    let lower = title.to_ascii_lowercase();
    for prefix in ["chapter", "episode", "volume", "ch", "ep", "vol"] {
        for (idx, _) in lower.match_indices(prefix) {
            if idx > 0 && lower.as_bytes()[idx - 1].is_ascii_alphabetic() {
                continue;
            }
            let after = &title[idx + prefix.len()..];
            let trimmed = after.trim_start_matches([' ', '.', '-', '_']);
            if let Some((num, rest)) = parse_leading_number(trimmed) {
                return Some(num + sub_part_offset(rest, num));
            }
        }
    }

    None
}

fn extract_unprefixed_unit_ordinal(title: &str) -> Option<f32> {
    let trimmed = title.trim();
    let (num, rest) =
        parse_leading_number(trimmed).or_else(|| parse_chinese_number(trimmed))?;
    let suffix = rest.trim_start();
    let unit = suffix
        .chars()
        .next()
        .filter(|c| ['话', '話', '回', '卷', '巻', '集', '章'].contains(c))?;
    let after_unit = &suffix[unit.len_utf8()..];
    Some(num + sub_part_offset(after_unit, num))
}

fn parse_leading_number(input: &str) -> Option<(f32, &str)> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return None;
    }
    let mut end = 1;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end + 1 < bytes.len() && bytes[end] == b'.' && bytes[end + 1].is_ascii_digit() {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
    }
    let num = input[..end].parse::<f32>().ok()?;
    Some((num, &input[end..]))
}

fn extract_first_number(title: &str) -> Option<f32> {
    for (idx, ch) in title.char_indices() {
        if ch.is_ascii_digit() {
            if let Some((num, _)) = parse_leading_number(&title[idx..]) {
                return Some(num);
            }
        }
    }
    None
}

fn parse_chinese_number(input: &str) -> Option<(f32, &str)> {
    let mut total = 0u32;
    let mut section = 0u32;
    let mut current = 0u32;
    let mut consumed = 0usize;

    for ch in input.chars() {
        let digit = match ch {
            '零' | '〇' => Some(0),
            '一' => Some(1),
            '二' | '两' | '兩' => Some(2),
            '三' => Some(3),
            '四' => Some(4),
            '五' => Some(5),
            '六' => Some(6),
            '七' => Some(7),
            '八' => Some(8),
            '九' => Some(9),
            _ => None,
        };
        if let Some(d) = digit {
            current = d;
            consumed += ch.len_utf8();
            continue;
        }
        let unit = match ch {
            '十' => Some(10),
            '百' => Some(100),
            '千' => Some(1000),
            _ => None,
        };
        if let Some(u) = unit {
            if current == 0 && u == 10 && section == 0 && total == 0 {
                current = 1;
            }
            section += current * u;
            current = 0;
            consumed += ch.len_utf8();
            continue;
        }
        if ch == '万' || ch == '萬' {
            section += current;
            total += section.max(1) * 10_000;
            section = 0;
            current = 0;
            consumed += ch.len_utf8();
            continue;
        }
        break;
    }

    if consumed == 0 {
        return None;
    }
    let value = total + section + current;
    Some((value as f32, &input[consumed..]))
}

pub(crate) fn count_images_in_archive(path: &Path) -> Result<usize> {
    if is_external_extract_archive(path) {
        return Ok(list_rar_image_names(path).map(|names| names.len()).unwrap_or(1));
    }
    crate::archive_stream::count_zip_images(path)
}

fn list_archive_pages(
    archive_path: &Path,
    bookshelf_root: Option<&Path>,
    on_progress: impl FnMut(ExtractProgress),
) -> Result<Vec<String>> {
    let cache = archive_extract_dir(archive_path, bookshelf_root)?;
    extract_archive_images(archive_path, &cache, on_progress)?;
    if let Some(root) = bookshelf_root {
        let _ = prune_extract_cache(root, None);
    }
    let mut pages = Vec::new();
    collect_image_pages(&cache, &mut pages)?;
    pages.sort_by(|a, b| compare_page_paths(a.as_path(), b.as_path()));
    Ok(pages
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}

fn archive_extract_dir(archive_path: &Path, bookshelf_root: Option<&Path>) -> Result<PathBuf> {
    let metadata = fs::metadata(archive_path)?;
    let root = resolve_cover_preview_root(archive_path, bookshelf_root);
    Ok(root.join(".manga-library").join("extract").join(format!(
        "{:016x}",
        fnv1a64(
            format!(
                "{}|{}|{}",
                archive_path.to_string_lossy(),
                metadata.len(),
                modified_tick(&metadata)
            )
            .as_bytes(),
        ),
    )))
}

fn extract_first_archive_image(
    archive_path: &Path,
    dest_parent: Option<&Path>,
) -> Result<Option<PathBuf>> {
    if is_external_extract_archive(archive_path) {
        return extract_first_rar_image(archive_path, dest_parent);
    }
    let file = fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut names: Vec<(usize, String)> = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        if entry.is_file() && is_image_name(entry.name()) {
            names.push((index, entry.name().to_string()));
        }
    }
    names.sort_by(|a, b| natural_cmp(&a.1, &b.1));
    let Some((index, name)) = names.into_iter().next() else {
        return Ok(None);
    };
    let parent = dest_parent.unwrap_or_else(|| Path::new("."));
    let out_dir = parent.join(".manga-library").join("cover-preview");
    fs::create_dir_all(&out_dir)?;
    let Some(relative) = sanitized_archive_relative(&name) else {
        return Ok(None);
    };
    let file_name = relative
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("cover.jpg"));
    let out_path = out_dir.join(format!(
        "{:016x}-{}",
        fnv1a64(archive_path.to_string_lossy().as_bytes()),
        sanitize_component(&file_name.to_string_lossy())
    ));
    let key_lock = lock_for_extract_cache(&out_path);
    let _guard = key_lock.lock().unwrap_or_else(|err| err.into_inner());
    if !out_path.is_file() {
        let nonce = EXTRACT_TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let tmp_path = out_dir.join(format!(".tmp-zip-preview-{}-{nonce}", std::process::id()));
        let mut entry = archive.by_index(index)?;
        let mut output = fs::File::create(&tmp_path)?;
        if let Err(err) = io::copy(&mut entry, &mut output) {
            drop(output);
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        drop(output);
        if fs::rename(&tmp_path, &out_path).is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
    }
    Ok(Some(out_path))
}

fn lock_for_extract_cache(cache: &Path) -> Arc<Mutex<()>> {
    let key = crate::domain::normalize_path_key(cache);
    let map = EXTRACT_KEY_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|err| err.into_inner());
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn is_complete_extract_cache(cache: &Path) -> bool {
    cache.is_dir()
        && cache.join(EXTRACT_COMPLETE_MARKER).is_file()
        && count_images_recursive(cache).unwrap_or(0) > 0
}

fn extract_archive_images(
    archive_path: &Path,
    cache: &Path,
    mut on_progress: impl FnMut(ExtractProgress),
) -> Result<()> {
    let key_lock = lock_for_extract_cache(cache);
    let _guard = key_lock.lock().unwrap_or_else(|err| err.into_inner());

    if is_complete_extract_cache(cache) {
        return Ok(());
    }

    let parent = cache
        .parent()
        .ok_or_else(|| anyhow::anyhow!("无法确定压缩包缓存父目录: {}", cache.display()))?;
    fs::create_dir_all(parent)?;

    let cache_key = cache
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("archive");
    let nonce = EXTRACT_TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let tmp_dir = parent.join(format!(".tmp-{cache_key}-{}-{nonce}", std::process::id()));

    struct TempDirCleanupGuard {
        path: PathBuf,
        active: bool,
    }
    impl Drop for TempDirCleanupGuard {
        fn drop(&mut self) {
            if self.active && self.path.exists() {
                let _ = fs::remove_dir_all(&self.path);
            }
        }
    }

    if tmp_dir.exists() {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
    fs::create_dir_all(&tmp_dir)?;
    let mut cleanup_guard = TempDirCleanupGuard {
        path: tmp_dir.clone(),
        active: true,
    };

    if is_external_extract_archive(archive_path) {
        extract_rar_archive(archive_path, &tmp_dir)?;
        let total = count_images_recursive(&tmp_dir).unwrap_or(0);
        if total == 0 {
            anyhow::bail!("压缩包中未包含可读取的图片");
        }
        on_progress(ExtractProgress {
            current: total,
            total,
        });
    } else {
        let file = fs::File::open(archive_path)?;
        let mut archive = zip::ZipArchive::new(file)?;
        let total = archive.len();
        let mut current = 0usize;
        let mut used_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            if !entry.is_file() || !is_image_name(entry.name()) {
                continue;
            }
            let Some(relative) = sanitized_archive_relative(entry.name()) else {
                continue;
            };
            let out_path = unique_extract_output_path(&tmp_dir, &relative, &mut used_paths);
            if let Some(out_parent) = out_path.parent() {
                fs::create_dir_all(out_parent)?;
            }
            let mut output = fs::File::create(&out_path)?;
            io::copy(&mut entry, &mut output)?;
            current += 1;
            on_progress(ExtractProgress { current, total });
        }
    }

    fs::write(tmp_dir.join(EXTRACT_COMPLETE_MARKER), b"ok")?;

    if cache.exists() {
        let _ = fs::remove_dir_all(cache);
    }
    fs::rename(&tmp_dir, cache)?;
    cleanup_guard.active = false;
    Ok(())
}

fn unique_extract_output_path(
    cache: &Path,
    relative: &Path,
    used_paths: &mut std::collections::HashSet<String>,
) -> PathBuf {
    let base_candidate = cache.join(relative);
    let base_key = base_candidate.to_string_lossy().to_lowercase();
    if used_paths.insert(base_key) {
        return base_candidate;
    }

    let parent = base_candidate.parent().unwrap_or(cache);
    let stem = base_candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("page");
    let ext = base_candidate
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("jpg");

    for suffix in 2usize.. {
        let candidate = parent.join(format!("{stem}_{suffix}.{ext}"));
        let key = candidate.to_string_lossy().to_lowercase();
        if used_paths.insert(key) {
            return candidate;
        }
    }
    unreachable!()
}

pub(crate) fn is_image_name_public(name: &str) -> bool {
    is_image_name(name)
}

fn is_image_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "avif"
            )
        })
}

fn sanitized_archive_relative(name: &str) -> Option<PathBuf> {
    let mut parts = Vec::new();
    for part in name.replace('\\', "/").split('/') {
        let trimmed = part.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            continue;
        }
        parts.push(sanitize_component(trimmed));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.into_iter().collect())
    }
}

fn is_windows_reserved_device_name(stem: &str) -> bool {
    matches!(
        stem.trim().to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn sanitize_component(value: &str) -> String {
    let mut sanitized = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_control() {
            continue;
        }
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            sanitized.push('_');
        } else {
            sanitized.push(ch);
        }
    }
    let cleaned = sanitized
        .trim()
        .trim_end_matches(['.', ' '])
        .trim()
        .to_string();
    if cleaned.is_empty() {
        return "item".to_string();
    }
    let stem = cleaned.split('.').next().unwrap_or(&cleaned);
    if is_windows_reserved_device_name(stem) {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

pub fn list_cover_candidates(comic_dir: impl AsRef<Path>) -> Result<Vec<String>> {
    let comic_dir = comic_dir.as_ref();
    let mut candidates = Vec::new();
    if let Some(first) = find_first_image_page(comic_dir)? {
        candidates.push(first.to_string_lossy().into_owned());
    }
    if comic_dir.is_dir() {
        let mut children = Vec::new();
        for entry in fs::read_dir(comic_dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            if should_skip_name(&name) {
                continue;
            }
            children.push(entry.path());
        }
        children.sort_by(|a, b| compare_page_paths(a, b));
        for child in children {
            if candidates.len() >= 48 {
                break;
            }
            if let Some(page) = find_first_image_page(&child)? {
                let display = page.to_string_lossy().into_owned();
                if !candidates.iter().any(|existing| existing == &display) {
                    candidates.push(display);
                }
            }
        }
    }
    Ok(candidates)
}

const DEFAULT_CACHE_LIMIT: u64 = 2 * 1024 * 1024 * 1024;

pub fn extract_cache_stats(root: impl AsRef<Path>) -> Result<CacheStats> {
    let root = root.as_ref();
    let folders = collect_extract_dirs(root)?;
    let extract_dir_bytes: u64 = folders.iter().map(|item| item.1).sum();
    let meta_dir = root.join(".manga-library");
    let (cover_preview_bytes, cover_preview_files) =
        crate::cover::dir_bytes_and_files(&meta_dir.join("cover-preview"));
    // Both generations contain user originals. Report them separately from reclaimable cache.
    let (dedup_trash_bytes, _) =
        crate::cover::dir_bytes_and_files(&meta_dir.join(DEDUP_TRASH_SUBDIR));
    let (legacy_dedup_trash_bytes, _) =
        crate::cover::dir_bytes_and_files(&root.join(".dedup_trash"));
    let total_dedup_trash_bytes = dedup_trash_bytes.saturating_add(legacy_dedup_trash_bytes);
    let extract_bytes = extract_dir_bytes.saturating_add(cover_preview_bytes);
    let (page_thumbs_bytes, page_thumbs_files) =
        crate::cover::dir_bytes_and_files(&meta_dir.join("page-thumbs"));
    let (remote_covers_bytes, remote_covers_files) =
        crate::cover::dir_bytes_and_files(&meta_dir.join("remote-covers"));
    let bytes = extract_bytes
        .saturating_add(page_thumbs_bytes)
        .saturating_add(remote_covers_bytes);
    let extra_buckets = usize::from(page_thumbs_files > 0)
        + usize::from(remote_covers_files > 0)
        + usize::from(cover_preview_files > 0);
    Ok(CacheStats {
        bytes,
        folders: folders.len() + extra_buckets,
        freed_bytes: 0,
        extract_bytes,
        page_thumbs_bytes,
        remote_covers_bytes,
        dedup_trash_bytes: total_dedup_trash_bytes,
    })
}

pub fn prune_extract_cache(
    root: impl AsRef<Path>,
    max_bytes: Option<u64>,
) -> Result<CacheStats> {
    let root = root.as_ref();
    let limit = max_bytes.unwrap_or(DEFAULT_CACHE_LIMIT);
    let mut folders = collect_extract_dirs(root)?;
    folders.sort_by_key(|item| item.2);
    let mut bytes: u64 = folders.iter().map(|item| item.1).sum();
    let mut freed = 0u64;
    for (path, size, _) in folders {
        if bytes <= limit {
            break;
        }
        if fs::remove_dir_all(&path).is_ok() {
            bytes = bytes.saturating_sub(size);
            freed += size;
        }
    }

    // Also prune cover-preview, thumbnail & remote-cover caches under `.manga-library` using LRU caps
    let meta_dir = root.join(".manga-library");
    let preview_limit = if limit == 0 { 0 } else { 64 * 1024 * 1024 };
    let thumb_limit = if limit == 0 { 0 } else { 300 * 1024 * 1024 };
    let remote_cover_limit = if limit == 0 { 0 } else { 150 * 1024 * 1024 };
    freed += crate::cover::prune_cache_dir_lru(&meta_dir.join("cover-preview"), preview_limit, None);
    freed += crate::cover::prune_cache_dir_lru(&meta_dir.join("page-thumbs"), thumb_limit, None);
    freed +=
        crate::cover::prune_cache_dir_lru(&meta_dir.join("remote-covers"), remote_cover_limit, None);

    let mut remaining = extract_cache_stats(root)?;
    remaining.freed_bytes = freed;
    Ok(remaining)
}

fn collect_extract_dirs(root: &Path) -> Result<Vec<(PathBuf, u64, SystemTime)>> {
    let extract = root.join(".manga-library").join("extract");
    let mut found = Vec::new();
    if !extract.is_dir() {
        return Ok(found);
    }
    for entry in fs::read_dir(&extract)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if is_transient_dir_name(&name) {
            continue;
        }
        let child = entry.path();
        if child.is_dir() {
            let size = dir_size(&child).unwrap_or(0);
            let modified = fs::metadata(&child)
                .and_then(|meta| meta.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            found.push((child, size, modified));
        }
    }
    Ok(found)
}

fn dir_size(path: &Path) -> Result<u64> {
    let mut total = 0u64;
    if path.is_file() {
        return Ok(fs::metadata(path)?.len());
    }
    if !path.is_dir() {
        return Ok(0);
    }
    for entry in fs::read_dir(path)? {
        let child = entry?.path();
        if child.is_dir() {
            total += dir_size(&child)?;
        } else if child.is_file() {
            total += fs::metadata(&child)?.len();
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn detects_chapter_folders_counts_images_and_matches_local_manga() {
        let temp = tempfile::tempdir().expect("tempdir");
        let manga = temp.path().join("孤独摇滚");
        let chapter = manga.join("第001话");
        fs::create_dir_all(&chapter).expect("chapter dir");
        fs::write(chapter.join("001.jpg"), b"image").expect("jpg");
        fs::write(chapter.join("002.png"), b"image").expect("png");
        fs::write(chapter.join("readme.txt"), b"skip").expect("txt");

        let library = scan_bookshelf(temp.path()).expect("bookshelf scan");
        let found = match_local_manga("孤独摇滚", &library).expect("local match");

        assert_eq!(found.title, "孤独摇滚");
        let (chapter_count, image_count) =
            inspect_manga_directory(&found.directory).expect("inspect");
        assert_eq!(chapter_count, 1);
        assert_eq!(image_count, 2);
    }

    #[test]
    fn treats_flat_image_folder_as_single_chapter() {
        let temp = tempfile::tempdir().expect("tempdir");
        let comic_dir = temp.path().join("单册");
        fs::create_dir_all(&comic_dir).expect("comic dir");
        fs::write(comic_dir.join("02.png"), b"image").expect("page");
        fs::write(comic_dir.join("01.jpg"), b"image").expect("page");

        let chapters = scan_comic_chapters("local:flat", &comic_dir).expect("scan");
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].page_count, 2);
        assert_eq!(chapters[0].title, "单册");
    }

    #[test]
    fn scans_chapter_records_and_classifies_special_kinds() {
        let temp = tempfile::tempdir().expect("tempdir");
        let comic_dir = temp.path().join("测试漫画");
        for name in ["第01话", "第6话", "第10话", "第01卷机翻", "第02卷", "番外"] {
            let chapter = comic_dir.join(name);
            fs::create_dir_all(&chapter).expect("chapter dir");
            fs::write(chapter.join("001.jpg"), b"image").expect("image");
        }

        let chapters = scan_comic_chapters("local:test", &comic_dir).expect("chapter scan");

        assert_eq!(chapters.len(), 6);
        assert_eq!(chapters[0].title, "第01话");
        assert_eq!(chapters[0].special_kind, ChapterKind::Regular);
        assert_eq!(chapters[1].title, "第6话");
        assert_eq!(chapters[2].title, "第10话");
        assert_eq!(chapters[3].special_kind, ChapterKind::MachineTranslation);
        assert_eq!(chapters[4].special_kind, ChapterKind::Volume);
        assert_eq!(chapters[5].special_kind, ChapterKind::Other);
    }

    #[test]
    fn parses_decimal_chinese_and_prefixed_chapter_ordinals() {
        assert_eq!(chapter_ordinal("第12.5话"), Some(12.5));
        assert_eq!(chapter_ordinal("[2026] 第03话"), Some(3.0));
        assert_eq!(chapter_ordinal("100女友 第05话"), Some(5.0));
        assert_eq!(chapter_ordinal("第一话"), Some(1.0));
        assert_eq!(chapter_ordinal("第十二话"), Some(12.0));
        assert_eq!(chapter_ordinal("Ch.10.5 番外"), Some(10.5));
        assert_eq!(chapter_ordinal("番外"), None);
    }

    #[test]
    fn classifies_unprefixed_hui_multipart_and_split_chapters_accurately() {
        assert_eq!(classify_chapter_kind("89话"), ChapterKind::Regular);
        assert_eq!(classify_chapter_kind("14话前篇"), ChapterKind::Regular);
        assert_eq!(classify_chapter_kind("第01回"), ChapterKind::Regular);
        assert_eq!(classify_chapter_kind("第2部第1回"), ChapterKind::Regular);
        assert_eq!(
            classify_chapter_kind("第5.5话（1卷扉页）"),
            ChapterKind::Regular
        );
        assert_eq!(classify_chapter_kind("最终话"), ChapterKind::Regular);
        assert_eq!(
            classify_chapter_kind("第1回官方人气投票"),
            ChapterKind::Other
        );
        assert_eq!(classify_chapter_kind("特别篇第1话"), ChapterKind::Other);
        assert_eq!(classify_chapter_kind("角色创作密话"), ChapterKind::Other);

        let p1 = chapter_ordinal("14话前篇").unwrap();
        let p2 = chapter_ordinal("14话中篇").unwrap();
        let p3 = chapter_ordinal("14话后篇").unwrap();
        assert!(14.0 < p1 && p1 < p2 && p2 < p3 && p3 < 14.1);

        let u1 = chapter_ordinal("第14话(上)").unwrap();
        let u2 = chapter_ordinal("第14话(中)").unwrap();
        let u3 = chapter_ordinal("第14话(下)").unwrap();
        assert!(14.0 < u1 && u1 < u2 && u2 < u3 && u3 < 14.1);

        // Story subtitle with 上/下 must NOT receive split offset
        assert_eq!(chapter_ordinal("第03话 上学路上"), Some(3.0));
        assert_eq!(chapter_ordinal("第2部第1回"), Some(1001.0));
        assert_eq!(chapter_ordinal("第2部第9回"), Some(1009.0));
    }

    #[test]
    fn lists_chapter_pages_in_reading_order() {
        let temp = tempfile::tempdir().expect("tempdir");
        let chapter = temp.path().join("第01话");
        let nested = chapter.join("extra");
        fs::create_dir_all(&nested).expect("chapter dirs");
        fs::write(chapter.join("10.png"), b"image").expect("image");
        fs::write(chapter.join("2.png"), b"image").expect("image");
        fs::write(chapter.join("1.jpg"), b"image").expect("image");
        fs::write(chapter.join("notes.txt"), b"skip").expect("text");
        fs::write(nested.join("11.webp"), b"image").expect("image");

        let pages = list_chapter_pages(&chapter).expect("list pages");

        assert_eq!(pages.len(), 4);
        assert!(pages[0].ends_with("1.jpg"));
        assert!(pages[1].ends_with("2.png"));
        assert!(pages[2].ends_with("10.png"));
        assert!(pages[3].ends_with("11.webp"));
    }

    #[test]
    fn finds_first_image_page_for_local_cover_fallback() {
        let temp = tempfile::tempdir().expect("tempdir");
        let chapter = temp.path().join("chapter-01");
        fs::create_dir_all(&chapter).expect("chapter dir");
        fs::write(chapter.join("010.jpg"), b"image").expect("late page");
        fs::write(chapter.join("001.png"), b"image").expect("first page");

        let cover = find_first_image_page(temp.path())
            .expect("find cover")
            .expect("cover page");

        assert_eq!(
            cover.file_name().and_then(|name| name.to_str()),
            Some("001.png")
        );
    }

    #[test]
    fn manga_directory_fingerprint_changes_when_chapter_contents_change() {
        let temp = tempfile::tempdir().expect("tempdir");
        let chapter = temp.path().join("chapter-01");
        fs::create_dir_all(&chapter).expect("chapter dir");
        fs::write(chapter.join("001.jpg"), b"image").expect("first page");

        let before = manga_directory_fingerprint(temp.path()).expect("initial fingerprint");
        fs::write(chapter.join("002.jpg"), b"image").expect("second page");
        let after = manga_directory_fingerprint(temp.path()).expect("changed fingerprint");

        assert_ne!(before, after);
    }

    #[test]
    fn cheap_signature_includes_immediate_children() {
        let temp = tempfile::tempdir().expect("tempdir");
        let comic = temp.path().join("漫画");
        let chapter = comic.join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");

        let before = cheap_signature(&comic).expect("before");
        let extra = comic.join("第02话");
        fs::create_dir_all(&extra).expect("new chapter");
        fs::write(extra.join("001.jpg"), b"image").expect("page");
        let after = cheap_signature(&comic).expect("after");
        assert_ne!(before, after);
        assert!(after.contains("第02话"));
    }

    #[test]
    fn cheap_signature_changes_when_chapter_file_is_replaced() {
        let temp = tempfile::tempdir().expect("tempdir");
        let comic = temp.path().join("漫画");
        let chapter = comic.join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let before = cheap_signature(&comic).expect("before");
        fs::write(chapter.join("001.jpg"), b"image-replaced").expect("replace");
        let after = cheap_signature(&comic).expect("after");
        assert_ne!(before, after);
    }

    #[test]
    fn skips_hidden_cache_directories_during_scan() {
        let temp = tempfile::tempdir().expect("tempdir");
        let manga = temp.path().join("可见漫画");
        let chapter = manga.join("第01话");
        fs::create_dir_all(&chapter).expect("chapter");
        fs::write(chapter.join("001.jpg"), b"image").expect("page");
        let cache = temp.path().join(".manga-library").join("extract");
        fs::create_dir_all(&cache).expect("cache");
        fs::write(cache.join("001.jpg"), b"image").expect("cached page");

        let library = scan_bookshelf(temp.path()).expect("scan");
        assert_eq!(library.len(), 1);
        assert_eq!(library[0].title, "可见漫画");
    }

    #[test]
    fn treats_cbz_file_as_chapter_and_lists_streaming_zip_tokens() {
        let temp = tempfile::tempdir().expect("tempdir");
        let comic_dir = temp.path().join("压缩漫画");
        fs::create_dir_all(&comic_dir).expect("comic dir");
        let archive_path = comic_dir.join("第01话.cbz");
        write_zip_with_images(&archive_path, &["02.png", "01.jpg"]).expect("zip");

        let chapters = scan_comic_chapters("local:zip", &comic_dir).expect("scan");
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].title, "第01话");
        assert_eq!(chapters[0].page_count, 2);

        let pages = list_chapter_pages_with_progress(&archive_path, Some(temp.path()), |_| {})
            .expect("pages");
        assert_eq!(pages.len(), 2);
        assert!(pages[0].starts_with("zip://"));
        assert_eq!(
            crate::archive_stream::parse_zip_page_token(&pages[0]).map(|(_, e)| e),
            Some("01.jpg".to_string())
        );
        assert_eq!(
            crate::archive_stream::parse_zip_page_token(&pages[1]).map(|(_, e)| e),
            Some("02.png".to_string())
        );
        assert!(
            !temp.path().join(".manga-library").join("extract").exists(),
            "streaming ZIP/CBZ listing must NOT extract pages to .manga-library/extract"
        );

        // Verify archive cover preview returns a virtual zip:// token with zero disk extraction
        let preview = find_first_image_page_in(&comic_dir, Some(temp.path()))
            .expect("find preview")
            .expect("preview exists");
        let preview_str = preview.to_string_lossy();
        assert!(
            preview_str.starts_with("zip://")
                && crate::archive_stream::parse_zip_page_token(&preview_str)
                    .is_some_and(|(_, e)| e == "01.jpg"),
            "expected virtual zip token, got: {preview_str}"
        );
        assert!(!comic_dir.join(".manga-library").exists());
        assert!(!temp
            .path()
            .join(".manga-library")
            .join("cover-preview")
            .exists());
    }

    #[test]
    fn preserves_cjk_archive_page_names_without_collision() {
        let temp = tempfile::tempdir().expect("tempdir");
        let comic_dir = temp.path().join("中文页名漫画");
        fs::create_dir_all(&comic_dir).expect("comic dir");
        let archive_path = comic_dir.join("第01卷.cbz");
        write_zip_with_images(
            &archive_path,
            &["00_扉页.jpg", "一.jpg", "二.jpg", "三.jpg", "后记.jpg"],
        )
        .expect("zip");

        let pages = list_chapter_pages(&archive_path).expect("pages");
        assert_eq!(pages.len(), 5, "all 5 CJK pages must survive listing");
        assert!(pages.iter().all(|p| p.starts_with("zip://")));
    }

    #[test]
    fn atomic_archive_extract_heals_incomplete_cache_cleans_failures_and_handles_concurrency() {
        let temp = tempfile::tempdir().expect("tempdir");
        let comic_dir = temp.path().join("原子解压漫画");
        fs::create_dir_all(&comic_dir).expect("comic dir");
        let archive_path = comic_dir.join("第01话.cbz");
        write_zip_with_images(&archive_path, &["01.jpg", "02.jpg", "03.jpg"]).expect("zip");

        // 1. Seed a legacy/partial cache directory WITHOUT `.complete` marker containing only 1 page
        let cache_dir = archive_extract_dir(&archive_path, Some(temp.path())).expect("cache dir");
        fs::create_dir_all(&cache_dir).expect("mkdir partial cache");
        fs::write(cache_dir.join("01.jpg"), b"partial").expect("write partial page");
        assert!(!is_complete_extract_cache(&cache_dir));

        // 2. Concurrent callers invoking atomic `extract_archive_images` heal partial cache cleanly
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let archive = archive_path.clone();
                    let cache = cache_dir.clone();
                    scope.spawn(move || {
                        extract_archive_images(&archive, &cache, |_| {})
                            .expect("concurrent extract")
                    })
                })
                .collect();
            for handle in handles {
                handle.join().expect("join");
            }
        });
        assert!(is_complete_extract_cache(&cache_dir));
        assert_eq!(count_images_recursive(&cache_dir).expect("count"), 3);

        // Ensure no leftover `.tmp-*` directories exist under `.manga-library/extract`
        let extract_parent = cache_dir.parent().expect("extract parent");
        let leftover_tmps: Vec<_> = fs::read_dir(extract_parent)
            .expect("read extract parent")
            .flatten()
            .filter(|e| is_transient_dir_name(&e.file_name().to_string_lossy()))
            .collect();
        assert!(leftover_tmps.is_empty(), "no .tmp-* folders should remain after extraction");

        // 3. Corrupt archive fails cleanly and leaves neither cache dir nor `.tmp-*` dir
        let bad_archive = comic_dir.join("损坏.cbz");
        fs::write(&bad_archive, b"not a valid zip file").expect("write bad zip");
        let bad_cache = archive_extract_dir(&bad_archive, Some(temp.path())).expect("bad cache");
        assert!(extract_archive_images(&bad_archive, &bad_cache, |_| {}).is_err());
        assert!(!bad_cache.exists(), "failed extract must never publish cache dir");
        let leftover_after_fail: Vec<_> = fs::read_dir(extract_parent)
            .expect("read extract parent after fail")
            .flatten()
            .filter(|e| is_transient_dir_name(&e.file_name().to_string_lossy()))
            .collect();
        assert!(leftover_after_fail.is_empty(), "failed extract must auto-clean .tmp-* dir");
    }

    #[test]
    fn recognizes_7z_cb7_and_epub_archive_formats() {
        for ext in ["zip", "cbz", "epub", "rar", "cbr", "7z", "cb7", "EPUB", "CB7"] {
            let path = PathBuf::from(format!("book.{ext}"));
            assert!(is_archive_file(&path), "should accept .{ext}");
        }
        assert!(is_streaming_zip_archive(Path::new("a.zip")));
        assert!(is_streaming_zip_archive(Path::new("a.cbz")));
        assert!(is_streaming_zip_archive(Path::new("a.epub")));
        assert!(!is_streaming_zip_archive(Path::new("a.7z")));
        assert!(!is_streaming_zip_archive(Path::new("a.cb7")));
        assert!(is_seven_zip_archive(Path::new("a.7z")));
        assert!(is_seven_zip_archive(Path::new("a.cb7")));
        assert!(is_external_extract_archive(Path::new("a.7z")));
        assert!(is_external_extract_archive(Path::new("a.cb7")));
        assert!(is_external_extract_archive(Path::new("a.rar")));
        assert!(is_external_extract_archive(Path::new("a.cbr")));
        assert!(!is_archive_file(Path::new("chapter.cbz.tmp-123-1")));
        assert!(is_transient_dir_name("chapter.cbz.tmp-123-1"));

        let temp = tempfile::tempdir().expect("tempdir");
        fs::write(temp.path().join("漫画A.epub"), b"dummy").expect("epub");
        fs::write(temp.path().join("漫画B.cb7"), b"dummy").expect("cb7");
        fs::write(temp.path().join("漫画C.7z"), b"dummy").expect("7z");
        let found = scan_bookshelf(temp.path()).expect("scan");
        let titles: Vec<&str> = found.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(titles, vec!["漫画A", "漫画B", "漫画C"]);
    }

    #[test]
    fn scans_and_counts_skip_tmp_and_downloading_directories() {
        let temp = tempfile::tempdir().expect("tempdir");
        let manga = temp.path().join("正常漫画");
        let ch1 = manga.join("第01话");
        let ch2_downloading = manga.join("第02话.downloading");
        let tmp_chapter = manga.join(".tmp-cache-99");
        let root_downloading = temp.path().join("未完成书.downloading").join("第01话");
        let root_tmp = temp.path().join(".tmp-root-1").join("第01话");

        for dir in [&ch1, &ch2_downloading, &tmp_chapter, &root_downloading, &root_tmp] {
            fs::create_dir_all(dir).expect("mkdir");
            fs::write(dir.join("001.jpg"), b"image").expect("img");
        }

        let shelf = scan_bookshelf(temp.path()).expect("scan bookshelf");
        assert_eq!(shelf.len(), 1);
        assert_eq!(shelf[0].title, "正常漫画");

        let chapters = scan_comic_chapters("local:test", &manga).expect("scan chapters");
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].title, "第01话");

        let (chapter_count, image_count) = inspect_manga_directory(&manga).expect("inspect");
        assert_eq!(chapter_count, 1);
        assert_eq!(image_count, 1);
        assert_eq!(count_images_recursive(&manga).expect("count"), 1);

        let sig = cheap_signature(&manga).expect("sig");
        assert!(!sig.contains(".downloading"));
        assert!(!sig.contains(".tmp-cache-99"));

        let covers = list_cover_candidates(&manga).expect("covers");
        assert!(covers.iter().all(|p| !p.contains(".downloading") && !p.contains(".tmp-")));
    }

    #[test]
    fn cheap_signature_recurses_into_level2_chapter_dirs_and_ignores_transient_dirs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let manga = temp.path().join("多层漫画");
        let nested_ch = manga.join("第01卷").join("第01话");
        fs::create_dir_all(&nested_ch).expect("mkdir");
        fs::write(nested_ch.join("001.jpg"), b"img1").expect("p1");

        let sig1 = cheap_signature(&manga).expect("sig1");
        assert!(sig1.contains("第01卷/第01话/001.jpg"));

        // Adding ignored directories (.manga-library / *.downloading / .tmp-*) must NOT change signature
        fs::create_dir_all(manga.join(".manga-library")).expect("mkdir ml");
        fs::write(manga.join(".manga-library").join("x.jpg"), b"skip").expect("ml");
        fs::create_dir_all(manga.join("第01卷").join("第02话.downloading")).expect("mkdir dl");
        fs::write(
            manga.join("第01卷").join("第02话.downloading").join("001.jpg"),
            b"dl",
        )
        .expect("dl");
        fs::create_dir_all(manga.join("第01卷").join(".tmp-staging")).expect("mkdir tmp");
        fs::write(
            manga.join("第01卷").join(".tmp-staging").join("001.jpg"),
            b"tmp",
        )
        .expect("tmp");
        let sig_after_ignored = cheap_signature(&manga).expect("sig after ignored");
        assert!(
            !sig_after_ignored.contains(".manga-library")
                && !sig_after_ignored.contains(".downloading")
                && !sig_after_ignored.contains(".tmp-staging"),
            "transient and .manga-library dirs must be excluded from cheap_signature: {sig_after_ignored}"
        );

        // Adding a new image inside `漫画/第01卷/第01话/` MUST change cheap_signature
        fs::write(nested_ch.join("002.jpg"), b"img2").expect("p2");
        let sig_after_add = cheap_signature(&manga).expect("sig after add");
        assert_ne!(
            sig_after_ignored, sig_after_add,
            "adding an image inside a level-2 chapter dir must invalidate cheap_signature"
        );
        assert!(sig_after_add.contains("第01卷/第01话/002.jpg"));

        // Removing the image MUST change signature again
        fs::remove_file(nested_ch.join("002.jpg")).expect("rm p2");
        let sig_after_rm = cheap_signature(&manga).expect("sig after rm");
        assert_ne!(sig_after_add, sig_after_rm);
        assert!(!sig_after_rm.contains("第01卷/第01话/002.jpg"));
    }

    fn write_zip_with_images(path: &Path, names: &[&str]) -> Result<()> {
        let file = fs::File::create(path)?;
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for name in names {
            zip.start_file(*name, options)?;
            zip.write_all(b"image")?;
        }
        zip.finish()?;
        Ok(())
    }

    #[test]
    fn validates_comic_archives_and_enumerates_mixed_units() {
        let temp = tempfile::tempdir().expect("tempdir");
        let comic_dir = temp.path().join("混合章节漫");
        let ch1_dir = comic_dir.join("第01话");
        fs::create_dir_all(&ch1_dir).expect("mkdir ch1");
        fs::write(ch1_dir.join("001.jpg"), b"img").expect("img");

        let ch2_cbz = comic_dir.join("第02话.cbz");
        write_zip_with_images(&ch2_cbz, &["001.jpg", "002.png"]).expect("valid cbz");

        let corrupt_cbz = comic_dir.join("第03话.cbz");
        fs::write(&corrupt_cbz, b"truncated zip without eocd").expect("corrupt cbz");

        let empty_cbz = comic_dir.join("第04话.cbz");
        write_zip_with_images(&empty_cbz, &["ComicInfo.xml"]).expect("imageless cbz");

        let valid_7z = temp.path().join("vol.7z");
        let mut seven_z_bytes = SEVEN_ZIP_MAGIC.to_vec();
        seven_z_bytes.extend_from_slice(&[0u8; 32]);
        fs::write(&valid_7z, &seven_z_bytes).expect("7z");
        let bad_7z = temp.path().join("bad.7z");
        fs::write(&bad_7z, vec![0u8; 40]).expect("bad 7z");

        let valid_rar = temp.path().join("vol.cbr");
        let mut rar_bytes = RAR5_MAGIC.to_vec();
        rar_bytes.extend_from_slice(&[0u8; 24]);
        fs::write(&valid_rar, &rar_bytes).expect("rar");

        assert!(is_valid_comic_archive_file(&ch2_cbz));
        assert!(!is_valid_comic_archive_file(&corrupt_cbz));
        assert!(!is_valid_comic_archive_file(&empty_cbz));
        assert!(is_valid_comic_archive_file(&valid_7z));
        assert!(!is_valid_comic_archive_file(&bad_7z));
        assert!(is_valid_comic_archive_file(&valid_rar));

        let units = enumerate_local_chapter_units(&comic_dir).expect("enumerate");
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].title, "第01话");
        assert!(!units[0].is_archive);
        assert_eq!(units[1].title, "第02话");
        assert!(units[1].is_archive);
    }

    #[test]
    fn cache_keeps_recovery_data_in_both_trash_layouts() {
        let temp = tempfile::tempdir().expect("tempdir");
        let preview_dir = temp.path().join(".manga-library").join("cover-preview");
        let trash_dir = temp.path().join(".manga-library").join(DEDUP_TRASH_SUBDIR).join("dup1");
        let legacy_dir = temp.path().join(".dedup_trash");
        fs::create_dir_all(&preview_dir).expect("mkdir preview");
        fs::create_dir_all(&trash_dir).expect("mkdir trash");
        fs::create_dir_all(&legacy_dir).expect("mkdir legacy");
        fs::write(preview_dir.join("p.jpg"), vec![1u8; 500]).expect("write p");
        fs::write(trash_dir.join("old.jpg"), vec![2u8; 700]).expect("write t");
        fs::write(trash_dir.join("manifest.json"), b"{}").unwrap();
        fs::write(legacy_dir.join("legacy.jpg"), b"old").unwrap();

        let stats = extract_cache_stats(temp.path()).expect("stats");
        assert_eq!(stats.extract_bytes, 500);
        assert_eq!(stats.dedup_trash_bytes, 705);
        assert_eq!(stats.bytes, 500);
        assert_eq!(stats.folders, 1);

        let cleared = prune_extract_cache(temp.path(), Some(0)).expect("clear");
        assert_eq!(cleared.freed_bytes, 500);
        assert_eq!(cleared.dedup_trash_bytes, 705);
        assert_eq!(cleared.bytes, 0);
        assert_eq!(cleared.folders, 0);
        assert!(!preview_dir.join("p.jpg").exists());
        assert_eq!(fs::read(trash_dir.join("old.jpg")).unwrap(), vec![2u8; 700]);
        assert_eq!(fs::read(trash_dir.join("manifest.json")).unwrap(), b"{}");
        assert_eq!(fs::read(legacy_dir.join("legacy.jpg")).unwrap(), b"old");
    }
}
