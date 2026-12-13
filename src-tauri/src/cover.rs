use crate::{
    archive_stream::{
        detect_image_mime_type, is_zip_page_token, parse_avif_dimensions, parse_zip_page_token,
        read_zip_entry_bytes,
    },
    bookshelf::fnv1a64,
    domain::normalize_path_key,
};
use anyhow::Result;
use image::codecs::jpeg::JpegEncoder;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufWriter, Cursor, Read},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const COVER_MAX_WIDTH: u32 = 480;
const COVER_JPEG_QUALITY: u8 = 88;
const PAGE_THUMB_MAX_WIDTH: u32 = 220;
const PAGE_THUMB_JPEG_QUALITY: u8 = 82;
const REMOTE_COVER_MAX_WIDTH: u32 = 320;
const REMOTE_COVER_JPEG_QUALITY: u8 = 82;
const REMOTE_COVER_CACHE_MAX_BYTES: u64 = 150 * 1024 * 1024;
const REMOTE_COVER_ACCEPT_HEADER: &str = "image/webp,image/apng,image/png,image/jpeg,*/*;q=0.8";

static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

fn open_image_by_magic(path: &Path) -> Result<image::DynamicImage> {
    let raw = path.to_string_lossy();
    if let Some((archive_path, entry_name)) = parse_zip_page_token(&raw) {
        let bytes = read_zip_entry_bytes(&archive_path, &entry_name)?;
        let img = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()?
            .decode()?;
        return Ok(img);
    }
    let img = image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()?;
    Ok(img)
}

fn unique_temp_path_for(dest: &Path) -> PathBuf {
    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let stem = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("thumb");
    dest.with_file_name(format!(".{stem}.{pid}.{seq}.tmp"))
}

fn is_avif_payload(bytes: &[u8], hint_name: &str) -> bool {
    if parse_avif_dimensions(bytes).is_some() {
        return true;
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"avif" || brand == b"avis" {
            return true;
        }
        if (brand == b"mif1" || brand == b"miaf")
            && detect_image_mime_type(bytes, hint_name) == "image/avif"
        {
            return true;
        }
    }
    false
}

fn write_bytes_atomically(dest: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = unique_temp_path_for(dest);
    if let Err(err) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    if let Err(err) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        if dest
            .metadata()
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
        {
            return Ok(());
        }
        return Err(err.into());
    }
    Ok(())
}

fn write_jpeg_atomically(dest: &Path, rgb: &image::RgbImage, quality: u8) -> Result<()> {
    let tmp = unique_temp_path_for(dest);
    if let Err(err) = save_rgb_jpeg_with_quality(&tmp, rgb, quality) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        if dest
            .metadata()
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
        {
            return Ok(());
        }
        return Err(err.into());
    }
    Ok(())
}

pub fn write_cover_thumbnail(
    bookshelf_root: impl AsRef<Path>,
    comic_id: &str,
    source: impl AsRef<Path>,
) -> Result<PathBuf> {
    let source = source.as_ref();
    let dir = bookshelf_root
        .as_ref()
        .join(".manga-library")
        .join("covers");
    std::fs::create_dir_all(&dir)?;
    let comic_prefix = cover_stem(comic_id);
    let src_hash = source_stem(source);
    let dest_jpg = dir.join(format!("{comic_prefix}-{src_hash}.jpg"));
    let dest_avif = dir.join(format!("{comic_prefix}-{src_hash}.avif"));

    let raw_source = source.to_string_lossy();
    let parsed_zip = parse_zip_page_token(&raw_source);
    let freshness_target = parsed_zip
        .as_ref()
        .map(|(archive_path, _)| archive_path.clone())
        .unwrap_or_else(|| source.to_path_buf());

    if freshness_target.is_file() {
        if let Ok(src_meta) = std::fs::metadata(&freshness_target) {
            for candidate in [&dest_jpg, &dest_avif] {
                if candidate.is_file() {
                    if let Ok(dst_meta) = std::fs::metadata(candidate) {
                        if dst_meta.len() > 0 && dst_meta.modified().ok() >= src_meta.modified().ok()
                        {
                            return Ok(candidate.to_path_buf());
                        }
                    }
                }
            }
        }
    }

    let (raw_bytes, hint_name) = if let Some((ref archive_path, ref entry_name)) = parsed_zip {
        (
            read_zip_entry_bytes(archive_path, entry_name)?,
            entry_name.clone(),
        )
    } else {
        (std::fs::read(source)?, raw_source.into_owned())
    };

    match image::ImageReader::new(Cursor::new(&raw_bytes))
        .with_guessed_format()
        .and_then(|reader| reader.decode().map_err(std::io::Error::other))
    {
        Ok(image) => {
            let resized = image.resize(
                COVER_MAX_WIDTH,
                COVER_MAX_WIDTH.saturating_mul(4),
                image::imageops::FilterType::CatmullRom,
            );
            let rgb = resized.to_rgb8();
            write_jpeg_atomically(&dest_jpg, &rgb, COVER_JPEG_QUALITY)?;
            cleanup_previous_covers(&dir, &comic_prefix, &dest_jpg);
            Ok(dest_jpg)
        }
        Err(decode_err) => {
            if is_avif_payload(&raw_bytes, &hint_name) {
                write_bytes_atomically(&dest_avif, &raw_bytes)?;
                cleanup_previous_covers(&dir, &comic_prefix, &dest_avif);
                return Ok(dest_avif);
            }
            Err(decode_err.into())
        }
    }
}

pub fn cover_or_source(bookshelf_root: &Path, comic_id: &str, source: PathBuf) -> PathBuf {
    match write_cover_thumbnail(bookshelf_root, comic_id, &source) {
        Ok(dest) => dest,
        Err(_) => {
            // Never leak a raw `zip://` virtual token into DB `cover_path`
            if is_zip_page_token(&source.to_string_lossy()) {
                PathBuf::new()
            } else {
                source
            }
        }
    }
}

/// Writes a 480px JPEG cover thumbnail directly from in-memory image bytes (e.g. downloaded
/// online cover during one-click import) so newly queued comics show real cover art immediately.
/// Preserves raw AVIF bytes atomically as `<hash>.avif` for native WebView2 rendering when
/// `image` does not decode AVIF.
pub fn write_cover_thumbnail_from_bytes(
    bookshelf_root: impl AsRef<Path>,
    comic_id: &str,
    bytes: &[u8],
) -> Result<PathBuf> {
    let dir = bookshelf_root
        .as_ref()
        .join(".manga-library")
        .join("covers");
    std::fs::create_dir_all(&dir)?;
    let comic_prefix = cover_stem(comic_id);
    let content_hash = format!("{:016x}", fnv1a64(bytes));
    let dest_jpg = dir.join(format!("{comic_prefix}-{content_hash}.jpg"));
    let dest_avif = dir.join(format!("{comic_prefix}-{content_hash}.avif"));
    for candidate in [&dest_jpg, &dest_avif] {
        if candidate.is_file()
            && std::fs::metadata(candidate)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        {
            return Ok(candidate.to_path_buf());
        }
    }

    match image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .and_then(|reader| reader.decode().map_err(std::io::Error::other))
    {
        Ok(image) => {
            let resized = image.resize(
                COVER_MAX_WIDTH,
                COVER_MAX_WIDTH.saturating_mul(4),
                image::imageops::FilterType::CatmullRom,
            );
            let rgb = resized.to_rgb8();
            write_jpeg_atomically(&dest_jpg, &rgb, COVER_JPEG_QUALITY)?;
            cleanup_previous_covers(&dir, &comic_prefix, &dest_jpg);
            Ok(dest_jpg)
        }
        Err(decode_err) => {
            if is_avif_payload(bytes, "cover.avif") {
                write_bytes_atomically(&dest_avif, bytes)?;
                cleanup_previous_covers(&dir, &comic_prefix, &dest_avif);
                return Ok(dest_avif);
            }
            Err(decode_err.into())
        }
    }
}

/// Downloads (or reuses cached) 320px JPEG cover thumbnails for online discovery cards into
/// `<bookshelf_root>/.manga-library/remote-covers/<hash>.jpg` using 6 parallel workers, keeping
/// strict CSP intact (`asset://` local files instead of external `https://` or huge base64 blobs).
pub fn get_or_fetch_remote_covers(
    bookshelf_root: impl AsRef<Path>,
    items: &[(String, Option<String>)],
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if items.is_empty() {
        return out;
    }
    let cache_dir = bookshelf_root
        .as_ref()
        .join(".manga-library")
        .join("remote-covers");
    if std::fs::create_dir_all(&cache_dir).is_err() {
        return out;
    }

    let mut seen_urls = HashSet::new();
    let mut misses: Vec<(String, Option<String>, PathBuf)> = Vec::new();
    for (raw_url, referer) in items {
        let url = raw_url.trim();
        if url.is_empty() || !seen_urls.insert(url.to_string()) {
            continue;
        }
        let hash = fnv1a64(url.as_bytes());
        let dest = cache_dir.join(format!("{hash:016x}.jpg"));
        if dest
            .metadata()
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
        {
            out.insert(url.to_string(), dest.to_string_lossy().into_owned());
        } else {
            misses.push((url.to_string(), referer.clone(), dest));
        }
    }

    if !misses.is_empty() {
        let worker_count = misses.len().clamp(1, 6);
        let next_pos = AtomicUsize::new(0);
        let out_mtx = Mutex::new(&mut out);
        let misses_ref = &misses;
        let next_ref = &next_pos;
        let out_ref = &out_mtx;

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(move || {
                    let agent = crate::mangacon::parser::shared_image_http_agent();
                    loop {
                        let pos = next_ref.fetch_add(1, Ordering::SeqCst);
                        if pos >= misses_ref.len() {
                            break;
                        }
                        let (ref url, ref referer, ref dest) = misses_ref[pos];
                        if let Ok(saved) =
                            fetch_and_cache_remote_cover(&agent, url, referer.as_deref(), dest)
                        {
                            if let Ok(mut guard) = out_ref.lock() {
                                guard.insert(url.clone(), saved.to_string_lossy().into_owned());
                            }
                        }
                    }
                });
            }
        });

        let (total_bytes, _) = dir_bytes_and_files(&cache_dir);
        if total_bytes > REMOTE_COVER_CACHE_MAX_BYTES {
            let _ = prune_cache_dir_lru(
                &cache_dir,
                REMOTE_COVER_CACHE_MAX_BYTES * 8 / 10,
                None,
            );
        }
    }

    out
}

fn fetch_and_cache_remote_cover(
    agent: &ureq::Agent,
    url: &str,
    referer: Option<&str>,
    dest: &Path,
) -> Result<PathBuf> {
    let mut req = agent
        .get(url)
        .set("Accept", REMOTE_COVER_ACCEPT_HEADER);
    if let Some(r) = referer {
        req = req.set("Referer", r);
    }
    let resp = req.call()?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(4 * 1024 * 1024)
        .read_to_end(&mut bytes)?;
    let image = image::load_from_memory(&bytes)?;
    let resized = image.resize(
        REMOTE_COVER_MAX_WIDTH,
        REMOTE_COVER_MAX_WIDTH.saturating_mul(4),
        image::imageops::FilterType::Triangle,
    );
    let rgb = resized.to_rgb8();
    write_jpeg_atomically(dest, &rgb, REMOTE_COVER_JPEG_QUALITY)?;
    Ok(dest.to_path_buf())
}

pub fn dir_bytes_and_files(dir: &Path) -> (u64, usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut total_bytes = 0u64;
    let mut total_files = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Ok(meta) = std::fs::metadata(&path) {
                total_bytes += meta.len();
                total_files += 1;
            }
        } else if path.is_dir() {
            let (b, f) = dir_bytes_and_files(&path);
            total_bytes += b;
            total_files += f;
        }
    }
    (total_bytes, total_files)
}

pub fn prune_cache_dir_lru(dir: &Path, max_bytes: u64, max_age_secs: Option<u64>) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Ok(meta) = std::fs::metadata(&path) {
                let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                files.push((path, meta.len(), mtime));
            }
        }
    }

    let now = SystemTime::now();
    let mut freed = 0u64;
    let mut kept = Vec::with_capacity(files.len());
    for (path, size, mtime) in files {
        let expired = max_age_secs.is_some_and(|secs| {
            now.duration_since(mtime)
                .map(|age| age > Duration::from_secs(secs))
                .unwrap_or(false)
        });
        if expired && std::fs::remove_file(&path).is_ok() {
            freed += size;
            continue;
        }
        kept.push((path, size, mtime));
    }

    let mut total_bytes: u64 = kept.iter().map(|(_, s, _)| *s).sum();
    if total_bytes > max_bytes {
        kept.sort_by_key(|(_, _, mtime)| *mtime);
        for (path, size, _) in kept {
            if total_bytes <= max_bytes {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total_bytes = total_bytes.saturating_sub(size);
                freed += size;
            }
        }
    }

    freed
}

/// Generates (or reuses cached) lightweight 220px JPEG micro-thumbnails for reader overview grids
/// and progress scrubbers, preventing multi-GB full-resolution bitmap decodes on large chapters.
pub fn get_or_create_page_thumbnails(
    bookshelf_root: impl AsRef<Path>,
    page_paths: &[String],
) -> Vec<String> {
    if page_paths.is_empty() {
        return Vec::new();
    }
    let thumb_dir = bookshelf_root
        .as_ref()
        .join(".manga-library")
        .join("page-thumbs");
    if std::fs::create_dir_all(&thumb_dir).is_err() {
        return page_paths.to_vec();
    }

    enum ThumbJob {
        File(PathBuf),
        ZipEntry {
            archive_path: PathBuf,
            entry_name: String,
            raw_token: String,
        },
    }

    let mut out: Vec<Option<String>> = vec![None; page_paths.len()];
    let mut misses: Vec<(usize, ThumbJob, PathBuf)> = Vec::new();

    for (idx, raw) in page_paths.iter().enumerate() {
        if let Some((archive_path, entry_name)) = parse_zip_page_token(raw) {
            let Ok(meta) = std::fs::metadata(&archive_path) else {
                out[idx] = Some(raw.clone());
                continue;
            };
            if !meta.is_file() {
                out[idx] = Some(raw.clone());
                continue;
            }
            let mtime_secs = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let key_str = format!(
                "zip|{}|{}|{}|{}",
                normalize_path_key(&archive_path),
                entry_name,
                meta.len(),
                mtime_secs
            );
            let hash = fnv1a64(key_str.as_bytes());
            let dest = thumb_dir.join(format!("{hash:016x}.jpg"));
            if dest
                .metadata()
                .map(|m| m.is_file() && m.len() > 0)
                .unwrap_or(false)
            {
                out[idx] = Some(dest.to_string_lossy().into_owned());
            } else {
                misses.push((
                    idx,
                    ThumbJob::ZipEntry {
                        archive_path,
                        entry_name,
                        raw_token: raw.clone(),
                    },
                    dest,
                ));
            }
            continue;
        }

        let src = PathBuf::from(raw);
        let Ok(meta) = std::fs::metadata(&src) else {
            out[idx] = Some(raw.clone());
            continue;
        };
        if !meta.is_file() {
            out[idx] = Some(raw.clone());
            continue;
        }
        let mtime_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let key_str = format!(
            "{}|{}|{}",
            src.to_string_lossy().replace('\\', "/").to_lowercase(),
            meta.len(),
            mtime_secs
        );
        let hash = fnv1a64(key_str.as_bytes());
        let dest = thumb_dir.join(format!("{hash:016x}.jpg"));
        if dest
            .metadata()
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
        {
            out[idx] = Some(dest.to_string_lossy().into_owned());
        } else {
            misses.push((idx, ThumbJob::File(src), dest));
        }
    }

    if !misses.is_empty() {
        let worker_count = misses.len().clamp(1, 4);
        let next_pos = AtomicUsize::new(0);
        let results_mtx = Mutex::new(&mut out);
        let misses_ref = &misses;
        let next_ref = &next_pos;
        let results_ref = &results_mtx;

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(move || loop {
                    let pos = next_ref.fetch_add(1, Ordering::SeqCst);
                    if pos >= misses_ref.len() {
                        break;
                    }
                    let (orig_idx, ref job, ref dest) = misses_ref[pos];
                    let resolved = match job {
                        ThumbJob::File(src) => write_single_page_thumbnail(src, dest)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|_| src.to_string_lossy().into_owned()),
                        ThumbJob::ZipEntry {
                            archive_path,
                            entry_name,
                            raw_token,
                        } => write_single_zip_page_thumbnail(archive_path, entry_name, dest)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|_| raw_token.clone()),
                    };
                    if let Ok(mut guard) = results_ref.lock() {
                        guard[orig_idx] = Some(resolved);
                    }
                });
            }
        });
    }

    out.into_iter()
        .enumerate()
        .map(|(idx, val)| val.unwrap_or_else(|| page_paths[idx].clone()))
        .collect()
}

fn write_single_page_thumbnail(src: &Path, dest: &Path) -> Result<PathBuf> {
    let image = open_image_by_magic(src)?;
    let resized = image.resize(
        PAGE_THUMB_MAX_WIDTH,
        PAGE_THUMB_MAX_WIDTH.saturating_mul(6),
        image::imageops::FilterType::Triangle,
    );
    let rgb = resized.to_rgb8();
    write_jpeg_atomically(dest, &rgb, PAGE_THUMB_JPEG_QUALITY)?;
    Ok(dest.to_path_buf())
}

fn write_single_zip_page_thumbnail(
    archive_path: &Path,
    entry_name: &str,
    dest: &Path,
) -> Result<PathBuf> {
    let bytes = read_zip_entry_bytes(archive_path, entry_name)?;
    let image = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .decode()?;
    let resized = image.resize(
        PAGE_THUMB_MAX_WIDTH,
        PAGE_THUMB_MAX_WIDTH.saturating_mul(6),
        image::imageops::FilterType::Triangle,
    );
    let rgb = resized.to_rgb8();
    write_jpeg_atomically(dest, &rgb, PAGE_THUMB_JPEG_QUALITY)?;
    Ok(dest.to_path_buf())
}

fn save_rgb_jpeg_with_quality(dest: &Path, rgb: &image::RgbImage, quality: u8) -> Result<()> {
    let file = File::create(dest)?;
    let mut writer = BufWriter::new(file);
    let mut encoder = JpegEncoder::new_with_quality(&mut writer, quality);
    encoder.encode(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(())
}

fn cover_stem(comic_id: &str) -> String {
    format!("{:016x}", fnv1a64(comic_id.as_bytes()))
}

fn source_stem(source: &Path) -> String {
    let raw = source.to_string_lossy();
    let canonical_key = if let Some((archive_path, entry_name)) = parse_zip_page_token(&raw) {
        format!(
            "zip://{}::{}",
            normalize_path_key(&archive_path),
            entry_name.to_lowercase()
        )
    } else {
        raw.replace('\\', "/").to_lowercase()
    };
    format!("{:016x}", fnv1a64(canonical_key.as_bytes()))
}

fn cleanup_previous_covers(dir: &Path, comic_prefix: &str, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let legacy_name = format!("{comic_prefix}.jpg");
    let dash_prefix = format!("{comic_prefix}-");
    for entry in entries.flatten() {
        let path = entry.path();
        if path == keep {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name == legacy_name
            || (name.starts_with(&dash_prefix)
                && (name.ends_with(".jpg") || name.ends_with(".avif")))
        {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    #[test]
    fn writes_jpeg_thumbnail_and_reuses_unchanged_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("page.png");
        RgbImage::from_pixel(800, 1200, image::Rgb([30, 50, 80]))
            .save(&source)
            .expect("png");

        let first = write_cover_thumbnail(temp.path(), "local:test", &source).expect("thumb");
        assert_eq!(first.extension().and_then(|ext| ext.to_str()), Some("jpg"));
        let thumb = image::open(&first).expect("open thumb");
        assert!(thumb.width() <= COVER_MAX_WIDTH);
        assert!(thumb.height() > 0);

        let first_len = std::fs::metadata(&first).expect("meta").len();
        let second = write_cover_thumbnail(temp.path(), "local:test", &source).expect("reuse");
        assert_eq!(first, second);
        assert_eq!(std::fs::metadata(&second).expect("meta").len(), first_len);
    }

    #[test]
    fn switching_cover_source_generates_distinct_thumbnail_and_removes_old_one() {
        let temp = tempfile::tempdir().expect("tempdir");
        let page1 = temp.path().join("001.png");
        let page2 = temp.path().join("002.png");
        RgbImage::from_pixel(600, 900, image::Rgb([200, 40, 40]))
            .save(&page2)
            .expect("png2");
        RgbImage::from_pixel(600, 900, image::Rgb([40, 40, 200]))
            .save(&page1)
            .expect("png1");

        let first = write_cover_thumbnail(temp.path(), "local:test", &page1).expect("first");
        assert!(first.exists());

        let second = write_cover_thumbnail(temp.path(), "local:test", &page2).expect("second");
        assert_ne!(first, second);
        assert!(second.exists());
        assert!(
            !first.exists(),
            "previous cover thumbnail should be cleaned up"
        );
    }

    #[test]
    fn falls_back_when_source_is_not_an_image() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("page.jpg");
        std::fs::write(&source, b"not-an-image").expect("write");
        let result = cover_or_source(temp.path(), "local:bad", source.clone());
        assert_eq!(result, source);
    }

    #[test]
    fn generates_and_reuses_page_thumbnails_deterministically() {
        let temp = tempfile::tempdir().expect("tempdir");
        let p1 = temp.path().join("0001.png");
        let p2 = temp.path().join("0002.png");
        RgbImage::from_pixel(1200, 1800, image::Rgb([120, 140, 160]))
            .save(&p1)
            .expect("p1");
        RgbImage::from_pixel(1200, 1800, image::Rgb([80, 90, 100]))
            .save(&p2)
            .expect("p2");

        let inputs = vec![
            p1.to_string_lossy().into_owned(),
            p2.to_string_lossy().into_owned(),
        ];
        let thumbs1 = get_or_create_page_thumbnails(temp.path(), &inputs);
        assert_eq!(thumbs1.len(), 2);
        assert_ne!(thumbs1[0], inputs[0]);
        let decoded = image::open(&thumbs1[0]).expect("open page thumb");
        assert!(decoded.width() <= PAGE_THUMB_MAX_WIDTH);

        let thumbs2 = get_or_create_page_thumbnails(temp.path(), &inputs);
        assert_eq!(thumbs1, thumbs2);
    }

    #[test]
    fn writes_cover_thumbnail_from_bytes_and_prunes_cache_lru() {
        let temp = tempfile::tempdir().expect("tempdir");
        let img = image::DynamicImage::ImageRgb8(RgbImage::from_pixel(
            700,
            1000,
            image::Rgb([50, 90, 140]),
        ));
        let mut encoded = std::io::Cursor::new(Vec::new());
        img.write_to(&mut encoded, image::ImageFormat::Png)
            .expect("encode png");

        let cover = write_cover_thumbnail_from_bytes(temp.path(), "local:bytes-test", encoded.get_ref())
            .expect("write cover from bytes");
        assert!(cover.is_file());
        let decoded = image::open(&cover).expect("open cover");
        assert!(decoded.width() <= COVER_MAX_WIDTH);

        let cache_dir = temp.path().join(".manga-library").join("remote-covers");
        std::fs::create_dir_all(&cache_dir).expect("mkdir");
        std::fs::write(cache_dir.join("a.jpg"), vec![1u8; 600]).expect("a");
        std::fs::write(cache_dir.join("b.jpg"), vec![2u8; 600]).expect("b");
        let (bytes_before, files_before) = dir_bytes_and_files(&cache_dir);
        assert_eq!(bytes_before, 1200);
        assert_eq!(files_before, 2);

        let freed = prune_cache_dir_lru(&cache_dir, 700, None);
        assert_eq!(freed, 600);
        let (bytes_after, files_after) = dir_bytes_and_files(&cache_dir);
        assert_eq!(bytes_after, 600);
        assert_eq!(files_after, 1);
    }

    #[test]
    fn decodes_mismatched_extension_png_and_webp_files_for_cover_and_page_thumbs() {
        let temp = tempfile::tempdir().expect("tempdir");

        // Real PNG saved with a misleading `.jpg` extension
        let png_as_jpg = temp.path().join("fake_png.jpg");
        let img1 = image::DynamicImage::ImageRgb8(RgbImage::from_pixel(
            640,
            960,
            image::Rgb([220, 60, 90]),
        ));
        let mut png_buf = std::io::Cursor::new(Vec::new());
        img1.write_to(&mut png_buf, image::ImageFormat::Png)
            .expect("encode png");
        std::fs::write(&png_as_jpg, png_buf.into_inner()).expect("write png_as_jpg");

        // Real WebP saved with a misleading `.jpg` extension
        let webp_as_jpg = temp.path().join("fake_webp.jpg");
        let img2 = image::DynamicImage::ImageRgb8(RgbImage::from_pixel(
            640,
            960,
            image::Rgb([40, 180, 120]),
        ));
        let mut webp_buf = std::io::Cursor::new(Vec::new());
        img2.write_to(&mut webp_buf, image::ImageFormat::WebP)
            .expect("encode webp");
        std::fs::write(&webp_as_jpg, webp_buf.into_inner()).expect("write webp_as_jpg");

        // Both must succeed for cover thumbnails
        let cover_png =
            write_cover_thumbnail(temp.path(), "local:png-as-jpg", &png_as_jpg).expect("png cover");
        let cover_webp = write_cover_thumbnail(temp.path(), "local:webp-as-jpg", &webp_as_jpg)
            .expect("webp cover");
        assert!(open_image_by_magic(&cover_png).expect("decode png cover").width() <= COVER_MAX_WIDTH);
        assert!(open_image_by_magic(&cover_webp).expect("decode webp cover").width() <= COVER_MAX_WIDTH);

        // Both must succeed for reader page thumbnails (must NOT fall back to original source paths)
        let inputs = vec![
            png_as_jpg.to_string_lossy().into_owned(),
            webp_as_jpg.to_string_lossy().into_owned(),
        ];
        let thumbs = get_or_create_page_thumbnails(temp.path(), &inputs);
        assert_eq!(thumbs.len(), 2);
        assert_ne!(thumbs[0], inputs[0], "PNG-in-.jpg page must generate a thumbnail");
        assert_ne!(thumbs[1], inputs[1], "WebP-in-.jpg page must generate a thumbnail");
        assert!(
            open_image_by_magic(Path::new(&thumbs[0]))
                .expect("decode png page thumb")
                .width()
                <= PAGE_THUMB_MAX_WIDTH
        );
        assert!(
            open_image_by_magic(Path::new(&thumbs[1]))
                .expect("decode webp page thumb")
                .width()
                <= PAGE_THUMB_MAX_WIDTH
        );

        // Remote cover Accept header must not advertise undecodable image/avif
        assert!(!REMOTE_COVER_ACCEPT_HEADER.contains("image/avif"));
        assert!(REMOTE_COVER_ACCEPT_HEADER.contains("image/webp"));
    }

    #[test]
    fn unique_temp_paths_prevent_concurrent_cover_write_collisions() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("concurrent.png");
        RgbImage::from_pixel(600, 900, image::Rgb([90, 120, 210]))
            .save(&source)
            .expect("save png");

        let t1 = unique_temp_path_for(&temp.path().join("same.jpg"));
        let t2 = unique_temp_path_for(&temp.path().join("same.jpg"));
        assert_ne!(t1, t2, "consecutive temp paths must be distinct");

        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..6)
                .map(|_| {
                    let root = temp.path().to_path_buf();
                    let src = source.clone();
                    scope.spawn(move || {
                        write_cover_thumbnail(&root, "local:concurrent-test", &src)
                            .expect("concurrent cover write must succeed")
                    })
                })
                .collect();
            for handle in handles {
                let path = handle.join().expect("join");
                assert!(path.is_file());
            }
        });

        let covers_dir = temp.path().join(".manga-library").join("covers");
        let leftovers: Vec<_> = std::fs::read_dir(&covers_dir)
            .expect("read covers dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no .tmp files should remain after concurrent writes");
    }

    #[test]
    fn generates_cover_and_page_thumbnails_from_zip_tokens_without_extraction() {
        use std::io::Write;
        let temp = tempfile::tempdir().expect("tempdir");
        let cbz = temp.path().join("孤独摇滚").join("第01话.cbz");
        std::fs::create_dir_all(cbz.parent().unwrap()).expect("mkdir");

        let img1 = image::DynamicImage::ImageRgb8(RgbImage::from_pixel(
            900,
            1350,
            image::Rgb([220, 80, 120]),
        ));
        let mut png_buf = std::io::Cursor::new(Vec::new());
        img1.write_to(&mut png_buf, image::ImageFormat::Png)
            .expect("encode png");

        let img2 = image::DynamicImage::ImageRgb8(RgbImage::from_pixel(
            1000,
            1500,
            image::Rgb([60, 160, 210]),
        ));
        let mut webp_buf = std::io::Cursor::new(Vec::new());
        img2.write_to(&mut webp_buf, image::ImageFormat::WebP)
            .expect("encode webp");

        {
            let file = File::create(&cbz).expect("create cbz");
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("001.png", opts).expect("start 1");
            zip.write_all(png_buf.get_ref()).expect("write 1");
            zip.start_file("002.jpg", opts).expect("start 2");
            zip.write_all(webp_buf.get_ref()).expect("write 2");
            zip.finish().expect("finish");
        }

        let token1 = crate::archive_stream::build_zip_page_token(&cbz, "001.png");
        let token2 = crate::archive_stream::build_zip_page_token(&cbz, "002.jpg");

        let cover = write_cover_thumbnail(temp.path(), "local:zip-cover", Path::new(&token1))
            .expect("cover from zip token");
        assert!(cover.is_file());
        assert!(open_image_by_magic(&cover).expect("decode cover").width() <= COVER_MAX_WIDTH);

        let thumbs = get_or_create_page_thumbnails(temp.path(), &[token1.clone(), token2.clone()]);
        assert_eq!(thumbs.len(), 2);
        assert_ne!(thumbs[0], token1);
        assert_ne!(thumbs[1], token2);
        assert!(open_image_by_magic(Path::new(&thumbs[0])).unwrap().width() <= PAGE_THUMB_MAX_WIDTH);
        assert!(open_image_by_magic(Path::new(&thumbs[1])).unwrap().width() <= PAGE_THUMB_MAX_WIDTH);

        // Deterministic cache hit on second call
        let thumbs_again = get_or_create_page_thumbnails(temp.path(), &[token1, token2]);
        assert_eq!(thumbs, thumbs_again);

        assert!(
            !temp.path().join(".manga-library").join("extract").exists(),
            "zip thumbnail generation must NOT extract archive to disk"
        );
        crate::archive_stream::evict_cached_zip_archives_under(temp.path());
    }

    #[test]
    fn preserves_avif_covers_from_disk_and_zip_without_leaking_zip_tokens() {
        use std::io::Write;
        let temp = tempfile::tempdir().expect("tempdir");

        // Build minimal valid ISOBMFF AVIF payload (ftyp=avif + meta/iprp/ipco/ispe 800x1200)
        fn make_box(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = ((8 + payload.len()) as u32).to_be_bytes().to_vec();
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            out
        }
        let ftyp = make_box(b"ftyp", b"avif\0\0\0\0mif1avif");
        let mut ispe_payload = vec![0u8; 4];
        ispe_payload.extend_from_slice(&800u32.to_be_bytes());
        ispe_payload.extend_from_slice(&1200u32.to_be_bytes());
        let ipco = make_box(b"ipco", &make_box(b"ispe", &ispe_payload));
        let iprp = make_box(b"iprp", &ipco);
        let mut meta_payload = vec![0u8; 4];
        meta_payload.extend_from_slice(&iprp);
        let mut avif_bytes = ftyp;
        avif_bytes.extend_from_slice(&make_box(b"meta", &meta_payload));

        // 1. Loose .avif file -> saved atomically as `.manga-library/covers/<hash>.avif`
        let loose_avif = temp.path().join("cover.avif");
        std::fs::write(&loose_avif, &avif_bytes).expect("write avif");
        let saved_loose = write_cover_thumbnail(temp.path(), "local:avif-loose", &loose_avif)
            .expect("loose avif cover");
        assert_eq!(saved_loose.extension().and_then(|e| e.to_str()), Some("avif"));
        assert_eq!(std::fs::read(&saved_loose).expect("read saved"), avif_bytes);

        // 2. AVIF inside `.cbz` -> extracted atomically as `.avif` (NOT raw `zip://`!)
        let cbz = temp.path().join("avif_book.cbz");
        {
            let file = File::create(&cbz).expect("create cbz");
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("001.avif", opts).expect("start avif");
            zip.write_all(&avif_bytes).expect("write avif");
            zip.start_file("bad.jpg", opts).expect("start bad");
            zip.write_all(b"corrupt-non-image").expect("write bad");
            zip.finish().expect("finish");
        }
        let avif_token = crate::archive_stream::build_zip_page_token(&cbz, "001.avif");
        let saved_zip_avif = cover_or_source(temp.path(), "local:avif-zip", PathBuf::from(&avif_token));
        assert!(saved_zip_avif.is_file());
        assert_eq!(
            saved_zip_avif.extension().and_then(|e| e.to_str()),
            Some("avif")
        );
        assert!(!is_zip_page_token(&saved_zip_avif.to_string_lossy()));
        assert_eq!(std::fs::read(&saved_zip_avif).expect("read zip avif"), avif_bytes);

        // 3. Corrupt zip entry MUST NEVER leak raw `zip://` token through `cover_or_source`
        let bad_token = crate::archive_stream::build_zip_page_token(&cbz, "bad.jpg");
        let bad_result = cover_or_source(temp.path(), "local:bad-zip", PathBuf::from(&bad_token));
        assert!(
            !is_zip_page_token(&bad_result.to_string_lossy()),
            "cover_or_source must never return raw zip:// token"
        );
        assert!(bad_result.as_os_str().is_empty());

        crate::archive_stream::evict_cached_zip_archives_under(temp.path());
    }
}
