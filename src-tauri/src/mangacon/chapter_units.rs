//! Unified local chapter unit recognizer supporting both loose image directories
//! and comic archive chapters (`.cbz`, `.zip`, `.cbr`, `.rar`, `.7z`, `.cb7`, `.epub`).
//!
//! Provides real ZIP Central Directory EOCD + image-entry verification, streaming
//! first-image dimension sampling from archives (without extracting to disk),
//! archive/directory rescue copies, and shared chapter statistics helpers so
//! `batch_bind`, `dedup_bind`, `database`, and `parser` share one acyclic layer.

use anyhow::{Context, Result};
use std::{
    fs,
    io::{Cursor, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use crate::{
    bookshelf::{
        chapter_ordinal, classify_chapter_kind, is_archive_file, is_image_file,
        is_transient_dir_name,
    },
    domain::ChapterKind,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChapterUnitKind {
    Directory,
    Archive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalChapterUnit {
    pub title: String,
    pub path: PathBuf,
    pub kind: ChapterUnitKind,
}

#[derive(Debug, Clone, Default)]
pub struct ChapterStatsSummary {
    pub total_chapters: usize,
    pub regular_chapter_count: usize,
    pub tankobon_count: usize,
    pub max_regular_ordinal: Option<f64>,
    pub fractional_split_count: usize,
    pub latest_chapter_title: Option<String>,
}

pub fn summarize_chapter_titles<'a>(
    titles: impl IntoIterator<Item = &'a str>,
) -> ChapterStatsSummary {
    let mut summary = ChapterStatsSummary::default();
    let mut best_ord: Option<f64> = None;
    let mut best_title: Option<String> = None;
    let mut first_nonempty: Option<String> = None;

    for raw in titles {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if first_nonempty.is_none() {
            first_nonempty = Some(t.to_string());
        }
        summary.total_chapters += 1;
        let kind = classify_chapter_kind(t);
        let ord = chapter_ordinal(t).map(|v| v as f64);
        match kind {
            ChapterKind::Volume => {
                summary.tankobon_count += 1;
            }
            ChapterKind::Regular => {
                summary.regular_chapter_count += 1;
                if let Some(o) = ord {
                    let frac = (o - o.trunc()).abs();
                    if frac > 0.05 && frac < 0.95 {
                        summary.fractional_split_count += 1;
                    }
                    if best_ord.is_none_or(|prev| o >= prev) {
                        best_ord = Some(o);
                        best_title = Some(t.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    // Fallback when a comic only has tankobon volumes (e.g. `第1卷..第10卷`) and 0 `话`
    if summary.regular_chapter_count == 0 && summary.tankobon_count > 0 {
        summary.regular_chapter_count = summary.tankobon_count;
    }
    summary.max_regular_ordinal = best_ord;
    summary.latest_chapter_title = best_title.or(first_nonempty);
    summary
}

pub(crate) fn source_quality_tier_bonus(uri: Option<&str>, tankobon_count: usize) -> f64 {
    let prefix = uri
        .and_then(|u| u.split(':').next())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let base = match prefix.as_str() {
        // CopyManga serves `.c1500x.` (1500px wide) clean WebP/JPG originals without watermarks
        "cp" => 18.0,
        // Manhuagui serves structured chapters + often includes official tankobon (`单行本`) volumes
        "mhg" => 10.0,
        "dm5" | "bz" => 6.0,
        _ => 0.0,
    };
    let tankobon_bonus = if tankobon_count > 0 {
        (tankobon_count.min(20) as f64) * 0.6 + 6.0
    } else {
        0.0
    };
    base + tankobon_bonus
}

pub fn is_zip_family_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .is_some_and(|ext| matches!(ext.as_str(), "cbz" | "zip" | "epub"))
}

pub fn is_archive_image_entry_name(entry_name: &str) -> bool {
    let normalized = entry_name.replace('\\', "/");
    if normalized.ends_with('/') {
        return false;
    }
    for seg in normalized.split('/') {
        if seg.eq_ignore_ascii_case("__MACOSX") || seg.starts_with('.') {
            return false;
        }
    }
    let ext = Path::new(&normalized)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "avif"
    )
}

/// Checks whether a ZIP-family archive (`.cbz` / `.zip` / `.epub`) contains a valid
/// End-Of-Central-Directory (EOCD / Zip64 EOCD) signature AND at least 1 image entry.
pub fn is_valid_zip_archive_with_images(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let file_len = meta.len();
    // Minimum valid ZIP file is 22 bytes (empty EOCD)
    if file_len < 22 {
        return false;
    }

    // Verify real ZIP End-Of-Central-Directory signature in the tail (max comment 65535 + 22 bytes)
    let tail_window = file_len.min(65_557);
    let seek_pos = file_len - tail_window;
    if file.seek(SeekFrom::Start(seek_pos)).is_err() {
        return false;
    }
    let mut tail = vec![0u8; tail_window as usize];
    if file.read_exact(&mut tail).is_err() {
        return false;
    }
    let has_eocd = tail
        .windows(4)
        .rev()
        .any(|w| w == b"PK\x05\x06" || w == b"PK\x06\x07");
    if !has_eocd {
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
            if !entry.is_dir() && is_archive_image_entry_name(entry.name()) {
                return true;
            }
        }
    }
    false
}

/// Verifies whether `path` is a non-transient, structurally valid chapter archive.
/// - `.cbz` / `.zip` / `.epub`: verifies real ZIP EOCD signature + >= 1 image entry.
/// - `.7z` / `.cb7`: verifies 7-Zip header magic (`7z\xbc\xaf`).
/// - `.rar` / `.cbr`: verifies RAR4/RAR5 magic (`Rar!\x1a\x07`) or falls back to ZIP EOCD check
///   for misnamed ZIP archives carrying `.cbr`.
pub fn is_valid_chapter_archive(path: &Path) -> bool {
    if !path.is_file() || !is_archive_file(path) {
        return false;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .trim();
    if name.is_empty() || name.starts_with('.') || is_transient_dir_name(name) {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if matches!(ext.as_str(), "cbz" | "zip" | "epub") {
        return is_valid_zip_archive_with_images(path);
    }

    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 8];
    let Ok(read_len) = file.read(&mut head) else {
        return false;
    };
    if read_len < 4 {
        return false;
    }

    match ext.as_str() {
        "7z" | "cb7" => head.starts_with(b"7z\xbc\xaf"),
        "rar" | "cbr" => {
            if read_len >= 6 && head.starts_with(b"Rar!\x1a\x07") {
                true
            } else if head.starts_with(b"PK\x03\x04") {
                drop(file);
                is_valid_zip_archive_with_images(path)
            } else {
                false
            }
        }
        _ => false,
    }
}

pub fn directory_contains_image_or_archive(path: &Path) -> Result<bool> {
    let entry_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if is_transient_dir_name(entry_name) {
        return Ok(false);
    }
    if path.is_file() {
        return Ok(is_image_file(path) || is_valid_chapter_archive(path));
    }
    if !path.is_dir() {
        return Ok(false);
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let child = entry.path();
        let child_name = entry.file_name().to_string_lossy().into_owned();
        if child_name.starts_with('.') || is_transient_dir_name(&child_name) {
            continue;
        }
        if child.is_dir() {
            if directory_contains_image_or_archive(&child)? {
                return Ok(true);
            }
        } else if is_image_file(&child) || is_valid_chapter_archive(&child) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Enumerates all valid local chapter units inside `manga_dir`, recognizing BOTH
/// loose chapter subdirectories (containing images) and valid chapter archive files.
pub fn list_local_chapter_units(manga_dir: &Path) -> Vec<LocalChapterUnit> {
    if !manga_dir.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(manga_dir) else {
        return Vec::new();
    };
    let mut units = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let raw_name = entry.file_name().to_string_lossy().trim().to_string();
        if raw_name.is_empty() || raw_name.starts_with('.') || is_transient_dir_name(&raw_name) {
            continue;
        }
        if path.is_dir() {
            if directory_contains_image_or_archive(&path).unwrap_or(false) {
                units.push(LocalChapterUnit {
                    title: raw_name,
                    path,
                    kind: ChapterUnitKind::Directory,
                });
            }
        } else if is_valid_chapter_archive(&path) {
            let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            units.push(LocalChapterUnit {
                title: stem.to_string(),
                path,
                kind: ChapterUnitKind::Archive,
            });
        }
    }
    units.sort_by(|a, b| a.path.cmp(&b.path));
    units
}

/// Streams image headers directly from a `.cbz` / `.zip` / `.epub` archive (zero extraction to disk)
/// to sample interior page resolution and byte size for cross-source quality scoring.
pub fn collect_archive_image_samples(
    archive_path: &Path,
    widths: &mut Vec<u32>,
    heights: &mut Vec<u32>,
    byte_sizes: &mut Vec<u64>,
    detected_ext: &mut Option<String>,
) {
    if !is_zip_family_archive(archive_path) {
        return;
    }
    let Ok(file) = fs::File::open(archive_path) else {
        return;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return;
    };

    let mut image_entries: Vec<(String, usize)> = Vec::new();
    for idx in 0..archive.len() {
        if let Ok(entry) = archive.by_index(idx) {
            if !entry.is_dir() && is_archive_image_entry_name(entry.name()) {
                image_entries.push((entry.name().to_string(), idx));
            }
        }
    }
    if image_entries.is_empty() {
        return;
    }
    image_entries.sort_by(|a, b| a.0.cmp(&b.0));

    // Skip page 0 (cover/credit splash) when >= 4 pages exist so we measure real interior pages
    let slice = if image_entries.len() >= 4 {
        &image_entries[1..image_entries.len().min(4)]
    } else {
        &image_entries[..image_entries.len().min(2)]
    };

    for (entry_name, idx) in slice {
        let Ok(entry) = archive.by_index(*idx) else {
            continue;
        };
        let uncompressed_size = entry.size();
        // Read up to 16MB into memory (or full page) so ImageReader can decode header dimensions cleanly
        let mut buf = Vec::with_capacity(uncompressed_size.min(512 * 1024) as usize);
        if entry.take(16 * 1024 * 1024).read_to_end(&mut buf).is_err() {
            continue;
        }
        if let Ok(reader) = image::ImageReader::new(Cursor::new(&buf)).with_guessed_format() {
            if let Ok((w, h)) = reader.into_dimensions() {
                if w > 100 && h > 100 {
                    widths.push(w);
                    heights.push(h);
                    byte_sizes.push(uncompressed_size.max(buf.len() as u64));
                    if detected_ext.is_none() {
                        *detected_ext = Path::new(entry_name)
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_ascii_uppercase());
                    }
                }
            }
        }
    }
}

/// Resolves a collision-free destination path inside `dest_parent` for a file or directory name.
pub fn unique_dest_path_in_dir(dest_parent: &Path, src_path: &Path) -> Result<PathBuf> {
    let file_name = src_path
        .file_name()
        .context("源章节路径缺少文件名")?
        .to_string_lossy()
        .into_owned();
    let direct = dest_parent.join(&file_name);
    if !direct.exists() {
        return Ok(direct);
    }

    if src_path.is_file() {
        let stem = src_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&file_name);
        let ext = src_path.extension().and_then(|e| e.to_str());
        for suffix in 2..=999usize {
            let candidate_name = match ext {
                Some(e) if !e.is_empty() => format!("{stem}_{suffix}.{e}"),
                _ => format!("{stem}_{suffix}"),
            };
            let candidate = dest_parent.join(candidate_name);
            if !candidate.exists() {
                return Ok(candidate);
            }
        }
    } else {
        for suffix in 2..=999usize {
            let candidate = dest_parent.join(format!("{file_name}_{suffix}"));
            if !candidate.exists() {
                return Ok(candidate);
            }
        }
    }
    anyhow::bail!("目标目录中存在过多重名章节文件: {}", direct.display())
}

/// A copy lives on the destination volume. The original stays intact even if the
/// transaction fails after publishing the copy, including failure at COMMIT.
pub(crate) struct StagedChapterCopy {
    staging_dir: PathBuf,
    staged: PathBuf,
    destination: PathBuf,
    published: bool,
    committed: bool,
}

impl StagedChapterCopy {
    pub(crate) fn stage(source: &Path, destination: PathBuf) -> Result<Self> {
        anyhow::ensure!(!destination.try_exists()?, "目标章节已存在：{}", destination.display());
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let staging_dir = destination
            .parent()
            .context("缺少主本目录")?
            .join(format!(".tmp-dedup-{}-{nonce}", std::process::id()));
        let staged = staging_dir.join(destination.file_name().context("缺少章节名")?);
        fs::create_dir(&staging_dir)?;
        let copy = Self {
            staging_dir,
            staged,
            destination,
            published: false,
            committed: false,
        };
        copy_verified(source, &copy.staged)
            .with_context(|| format!("暂存独有章节失败：{}", source.display()))?;
        Ok(copy)
    }

    pub(crate) fn staging_dir(&self) -> &Path {
        &self.staging_dir
    }

    pub(crate) fn publish(&mut self) -> Result<()> {
        anyhow::ensure!(
            !self.destination.try_exists()?,
            "目标章节已存在：{}",
            self.destination.display()
        );
        crate::archive_stream::evict_cached_zip_archives_under(&self.staging_dir);
        fs::rename(&self.staged, &self.destination)
            .with_context(|| format!("写入主本失败：{}", self.destination.display()))?;
        self.published = true;
        Ok(())
    }

    pub(crate) fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for StagedChapterCopy {
    fn drop(&mut self) {
        if !self.published {
            crate::archive_stream::evict_cached_zip_archives_under(&self.staging_dir);
        }
        if self.published && !self.committed {
            crate::archive_stream::evict_cached_zip_archives_under(&self.destination);
            if let Err(err) = fs::rename(&self.destination, &self.staged) {
                eprintln!("回滚去重副本失败：{}，{err}", self.destination.display());
            }
        }
        if let Err(err) = fs::remove_dir_all(&self.staging_dir) {
            eprintln!("清理去重暂存目录失败：{}，{err}", self.staging_dir.display());
        }
    }
}

fn copy_verified(source: &Path, target: &Path) -> Result<()> {
    let before = fs::symlink_metadata(source)?;
    if before.is_dir() {
        fs::create_dir(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_verified(&entry.path(), &target.join(entry.file_name()))?;
        }
    } else {
        anyhow::ensure!(before.is_file(), "无法复制特殊文件：{}", source.display());
        let mut reader = fs::File::open(source)?;
        let mut writer = fs::File::create_new(target)?;
        let bytes = std::io::copy(&mut reader, &mut writer)?;
        writer.sync_all()?;
        anyhow::ensure!(
            before.len() == bytes && writer.metadata()?.len() == bytes,
            "复制后文件长度不符：{}",
            source.display()
        );
    }
    let after = fs::symlink_metadata(source)?;
    anyhow::ensure!(
        before.modified().ok() == after.modified().ok() && before.len() == after.len(),
        "复制期间源文件发生变化：{}",
        source.display()
    );
    Ok(())
}

/// Standalone move for callers without a database transaction.
pub fn move_chapter_unit_to_dir(unit: &LocalChapterUnit, winner_dir: &Path) -> Result<PathBuf> {
    let dest = unique_dest_path_in_dir(winner_dir, &unit.path)?;
    if fs::rename(&unit.path, &dest).is_err() {
        let mut copy = StagedChapterCopy::stage(&unit.path, dest.clone())?;
        copy.publish()?;
        copy.commit();
        match unit.kind {
            ChapterUnitKind::Archive => fs::remove_file(&unit.path)?,
            ChapterUnitKind::Directory => fs::remove_dir_all(&unit.path)?,
        }
    }
    Ok(dest)
}

#[cfg(test)]
pub(crate) fn write_test_zip_archive(path: &Path, entries: &[(&str, &[u8])]) {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = fs::File::create(path).expect("create test zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    for (name, data) in entries {
        writer.start_file(*name, options).expect("start zip entry");
        writer.write_all(data).expect("write zip entry");
    }
    writer.finish().expect("finish test zip");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba([120, 180, 220, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode png");
        out
    }

    #[test]
    fn validates_real_zip_eocd_and_rejects_truncated_or_empty_archives() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let png = make_test_png(320, 480);

        let valid_cbz = tmp.path().join("第01话.cbz");
        write_test_zip_archive(&valid_cbz, &[("0001.png", &png)]);
        assert!(is_valid_chapter_archive(&valid_cbz));

        // Truncated fake header (previously bypassed `len() > 0`!) must be rejected
        let truncated_cbz = tmp.path().join("第02话.cbz");
        fs::write(&truncated_cbz, b"PK\x03\x04truncated_payload").unwrap();
        assert!(!is_valid_chapter_archive(&truncated_cbz));

        // Structurally valid ZIP with zero image entries (e.g. only ComicInfo.xml) must be rejected
        let no_img_cbz = tmp.path().join("第03话.cbz");
        write_test_zip_archive(&no_img_cbz, &[("ComicInfo.xml", b"<ComicInfo/>")]);
        assert!(!is_valid_chapter_archive(&no_img_cbz));

        // Valid 7z/cb7 magic passes, garbage fails
        let valid_cb7 = tmp.path().join("第04话.cb7");
        fs::write(&valid_cb7, b"7z\xbc\xaf\x27\x1c\x00\x04payload").unwrap();
        assert!(is_valid_chapter_archive(&valid_cb7));

        let bad_cb7 = tmp.path().join("第05话.cb7");
        fs::write(&bad_cb7, b"not-a-7z-file").unwrap();
        assert!(!is_valid_chapter_archive(&bad_cb7));
    }

    #[test]
    fn enumerates_mixed_directories_and_archives_and_samples_cbz_dimensions() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let manga_dir = tmp.path().join("测试漫");
        let png = make_test_png(1200, 1800);

        fs::create_dir_all(manga_dir.join("第01话")).unwrap();
        fs::write(manga_dir.join("第01话").join("0001.png"), &png).unwrap();

        fs::create_dir_all(manga_dir.join("第03话.downloading")).unwrap();
        fs::write(manga_dir.join("第03话.downloading").join("0001.png"), &png).unwrap();

        let cbz_path = manga_dir.join("第02话.cbz");
        write_test_zip_archive(&cbz_path, &[("0001.png", &png), ("0002.png", &png)]);

        let units = list_local_chapter_units(&manga_dir);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].title, "第01话");
        assert_eq!(units[0].kind, ChapterUnitKind::Directory);
        assert_eq!(units[1].title, "第02话");
        assert_eq!(units[1].kind, ChapterUnitKind::Archive);

        let mut widths = Vec::new();
        let mut heights = Vec::new();
        let mut bytes = Vec::new();
        let mut ext = None;
        collect_archive_image_samples(&cbz_path, &mut widths, &mut heights, &mut bytes, &mut ext);
        assert_eq!(widths, vec![1200, 1200]);
        assert_eq!(heights, vec![1800, 1800]);
        assert_eq!(ext.as_deref(), Some("PNG"));
    }

    #[test]
    fn rollback_after_publication_removes_only_the_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let target = tmp.path().join("target");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("page.jpg"), b"page").unwrap();
        {
            let mut staged = StagedChapterCopy::stage(&source, target.clone()).unwrap();
            staged.publish().unwrap();
            assert_eq!(fs::read(target.join("page.jpg")).unwrap(), b"page");
        }
        assert_eq!(fs::read(source.join("page.jpg")).unwrap(), b"page");
        assert!(!target.exists());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn moves_archive_chapter_unit_without_overwriting_existing_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let loser = tmp.path().join("loser");
        let winner = tmp.path().join("winner");
        fs::create_dir_all(&loser).unwrap();
        fs::create_dir_all(&winner).unwrap();

        let png = make_test_png(200, 300);
        let src_cbz = loser.join("第05话.cbz");
        write_test_zip_archive(&src_cbz, &[("0001.png", &png)]);
        // Pre-populate collision file in winner
        let existing_cbz = winner.join("第05话.cbz");
        write_test_zip_archive(&existing_cbz, &[("0001.png", &png)]);

        let unit = LocalChapterUnit {
            title: "第05话".to_string(),
            path: src_cbz.clone(),
            kind: ChapterUnitKind::Archive,
        };
        let moved = move_chapter_unit_to_dir(&unit, &winner).expect("move archive");
        assert_eq!(
            moved.file_name().and_then(|s| s.to_str()),
            Some("第05话_2.cbz")
        );
        assert!(moved.is_file());
        assert!(existing_cbz.is_file());
        assert!(!src_cbz.exists());
    }
}
