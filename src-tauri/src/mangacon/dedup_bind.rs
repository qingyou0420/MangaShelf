use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    bookshelf::scan_comic_chapters,
    domain::{path_is_under, Chapter, ChapterKind},
    mangacon::{
        batch_bind::RemoteBindCandidate,
        chapter_units::{
            collect_archive_image_samples, list_local_chapter_units, source_quality_tier_bonus,
            ChapterUnitKind, StagedChapterCopy,
        },
        database::{
            backup_database, column_exists, directory_contains_image, is_gap_image_file,
            normalize_chapter_title_for_gap, open_mangacon_readonly,
            source_label_for_uri, table_exists, with_library_readonly, with_library_write_tx,
            with_mangacon_write_tx,
        },
        parser::sanitize_windows_folder_name,
        worker_state::stop_and_wait_native_workers,
    },
};

pub use crate::mangacon::chapter_units::{summarize_chapter_titles, ChapterStatsSummary};

pub const DEDUP_TRASH_REL_DIR: &str = ".manga-library/dedup-trash";

// ============================================================================
// Public DTOs (Serialized to Frontend in camelCase)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateMemberInfo {
    pub comic_id: String,
    pub name: String,
    pub location: String,
    pub local_path: Option<String>,
    pub on_disk: bool,
    pub tracked_in_mangacon: bool,
    pub manga_con_id: Option<i64>,
    pub source_uri: Option<String>,
    pub source_label: String,
    pub authors: Vec<String>,
    pub favorited: bool,
    pub chapter_count: usize,
    pub regular_chapter_count: usize,
    pub tankobon_count: usize,
    pub max_regular_ordinal: Option<f64>,
    pub latest_chapter_title: Option<String>,
    pub image_count: usize,
    pub sampled_width: u32,
    pub sampled_height: u32,
    pub avg_page_kb: u32,
    pub image_format: Option<String>,
    pub quality_label: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub group_id: String,
    pub canonical_title: String,
    pub confidence: f32,
    pub match_reason: String,
    pub recommended_winner_id: String,
    pub recommended_remote_uri: Option<String>,
    pub winner_reason: String,
    pub members: Vec<DuplicateMemberInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateScanReport {
    pub groups: Vec<DuplicateGroup>,
    pub trash_dir_path: String,
    pub trashed_folder_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeduplicateGroupPlan {
    pub group_id: String,
    pub winner_comic_id: String,
    pub loser_comic_ids: Vec<String>,
    pub preferred_remote_uri: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteDeduplicateRequest {
    pub plans: Vec<DeduplicateGroupPlan>,
    pub move_loser_folders_to_trash: bool,
    pub merge_missing_chapters: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteDeduplicateResult {
    pub backup_path: Option<String>,
    pub groups_processed: usize,
    pub removed_mangacon_entries: usize,
    pub removed_library_comics: usize,
    pub moved_folders_to_trash: usize,
    pub rescued_chapters: usize,
    pub rebound_winners: usize,
    pub trash_dir_path: String,
    pub affected_locations: Vec<String>,
    #[serde(default)]
    pub trash_move_errors: Vec<String>,
}

// ============================================================================
// 1. OS-Native CJK T2S + Variant Kanji Folding + Sequel/Spinoff Guard
//    (Extracted into `crate::mangacon::similarity` for shared reuse)
// ============================================================================

pub use crate::mangacon::similarity::{
    bigram_dice_similarity, extract_core_before_subtitle, extract_sequel_or_spinoff_tag,
    normalize_match_key, same_manga_similarity, to_simplified_folded,
};
use crate::mangacon::similarity::split_remote_uri;

// ============================================================================
// 2. Chapter Completeness & Local Image Quality Scoring Engine
// ============================================================================

#[derive(Debug, Clone, Default)]
struct SampledImageQuality {
    avg_width: u32,
    avg_height: u32,
    avg_page_kb: u32,
    format: Option<String>,
}

fn sample_local_comic_image_quality(comic_dir: &Path) -> SampledImageQuality {
    let mut widths = Vec::new();
    let mut heights = Vec::new();
    let mut byte_sizes = Vec::new();
    let mut detected_ext: Option<String> = None;

    if comic_dir.is_file() {
        collect_archive_image_samples(
            comic_dir,
            &mut widths,
            &mut heights,
            &mut byte_sizes,
            &mut detected_ext,
        );
    } else if comic_dir.is_dir() {
        let units = list_local_chapter_units(comic_dir);
        if units.is_empty() {
            collect_dir_image_samples(
                comic_dir,
                &mut widths,
                &mut heights,
                &mut byte_sizes,
                &mut detected_ext,
            );
        } else {
            for unit in units.iter().rev().take(3) {
                match unit.kind {
                    ChapterUnitKind::Directory => collect_dir_image_samples(
                        &unit.path,
                        &mut widths,
                        &mut heights,
                        &mut byte_sizes,
                        &mut detected_ext,
                    ),
                    ChapterUnitKind::Archive => collect_archive_image_samples(
                        &unit.path,
                        &mut widths,
                        &mut heights,
                        &mut byte_sizes,
                        &mut detected_ext,
                    ),
                }
                if widths.len() >= 6 {
                    break;
                }
            }
        }
    } else {
        return SampledImageQuality::default();
    }

    if widths.is_empty() {
        return SampledImageQuality::default();
    }
    let count = widths.len() as u64;
    let avg_w = (widths.iter().map(|&v| v as u64).sum::<u64>() / count) as u32;
    let avg_h = (heights.iter().map(|&v| v as u64).sum::<u64>() / count) as u32;
    let avg_kb = if byte_sizes.is_empty() {
        0
    } else {
        (byte_sizes.iter().sum::<u64>() / (byte_sizes.len() as u64) / 1024) as u32
    };
    SampledImageQuality {
        avg_width: avg_w,
        avg_height: avg_h,
        avg_page_kb: avg_kb,
        format: detected_ext,
    }
}

fn collect_dir_image_samples(
    dir: &Path,
    widths: &mut Vec<u32>,
    heights: &mut Vec<u32>,
    byte_sizes: &mut Vec<u64>,
    detected_ext: &mut Option<String>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut imgs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_gap_image_file(p))
        .collect();
    imgs.sort();
    // Skip page 0 (cover/credit splash) when >= 3 pages exist so we measure real interior pages
    let slice = if imgs.len() >= 4 {
        &imgs[1..imgs.len().min(4)]
    } else {
        &imgs[..imgs.len().min(2)]
    };
    for img_path in slice {
        if let Ok((w, h)) = image::image_dimensions(img_path) {
            if w > 100 && h > 100 {
                widths.push(w);
                heights.push(h);
                if let Ok(meta) = fs::metadata(img_path) {
                    byte_sizes.push(meta.len());
                }
                if detected_ext.is_none() {
                    *detected_ext = img_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_uppercase());
                }
            }
        }
    }
}

fn compute_member_score(
    on_disk: bool,
    tracked_in_mangacon: bool,
    source_uri: Option<&str>,
    stats: &ChapterStatsSummary,
    img: &SampledImageQuality,
) -> f64 {
    if !on_disk && stats.total_chapters == 0 {
        return if tracked_in_mangacon { 1.0 } else { 0.0 };
    }

    // Detect if this source splits chapters into `.1/.2` parts (`fractional_split_count`)
    let split_ratio = if stats.regular_chapter_count > 0 {
        stats.fractional_split_count as f64 / stats.regular_chapter_count as f64
    } else {
        0.0
    };
    let effective_ep = if split_ratio >= 0.15 {
        // When split into .1/.2 parts, `max_regular_ordinal` is the truer story progress metric
        stats
            .max_regular_ordinal
            .unwrap_or(stats.regular_chapter_count as f64 * 0.5)
    } else {
        stats
            .max_regular_ordinal
            .unwrap_or(stats.regular_chapter_count as f64)
            .max(stats.regular_chapter_count as f64 * 0.85)
    };

    // Primary weight: latest episode & regular chapter count (`更新话数更多`)
    let chapter_points = effective_ep * 100.0 + (stats.regular_chapter_count as f64) * 12.0;

    // Secondary weight: measured pixel resolution + bitrate + source quality tier (`质量更好`)
    let megapixels = (img.avg_width as f64 * img.avg_height as f64) / 1_000_000.0;
    let res_points = (megapixels.min(4.0)) * 22.0;
    let effective_kb = match img.format.as_deref() {
        Some("WEBP") => img.avg_page_kb as f64 * 2.1,
        _ => img.avg_page_kb as f64,
    };
    let bitrate_points = (effective_kb / 250.0).min(12.0);
    let tier_points = source_quality_tier_bonus(source_uri, stats.tankobon_count);
    let disk_bonus = if on_disk { 30.0 } else { -500.0 };
    let tracked_bonus = if tracked_in_mangacon { 8.0 } else { 0.0 };

    chapter_points + res_points + bitrate_points + tier_points + disk_bonus + tracked_bonus
}

fn explain_winner_reason(winner: &DuplicateMemberInfo, runner_up: &DuplicateMemberInfo) -> String {
    if winner.on_disk && !runner_up.on_disk {
        return format!(
            "保留有本地章节文件的《{}》（另一条仅为无本地目录的旧追更记录）",
            winner.name
        );
    }

    let w_ord = winner
        .max_regular_ordinal
        .unwrap_or(winner.regular_chapter_count as f64);
    let r_ord = runner_up
        .max_regular_ordinal
        .unwrap_or(runner_up.regular_chapter_count as f64);

    if w_ord - r_ord >= 1.0 && winner.regular_chapter_count >= runner_up.regular_chapter_count {
        return format!(
            "{}更新话数领先（最新 {} · 共 {} 话 vs {} · {} 话）",
            winner.source_label,
            winner.latest_chapter_title.as_deref().unwrap_or("-"),
            winner.chapter_count,
            runner_up.latest_chapter_title.as_deref().unwrap_or("-"),
            runner_up.chapter_count,
        );
    }

    if winner.regular_chapter_count > runner_up.regular_chapter_count + 1 {
        return format!(
            "{}收录话数更完整（正篇 {} 话 / 总计 {} 话 vs 正篇 {} 话）",
            winner.source_label,
            winner.regular_chapter_count,
            winner.chapter_count,
            runner_up.regular_chapter_count,
        );
    }

    let w_mp = (winner.sampled_width as u64) * (winner.sampled_height as u64);
    let r_mp = (runner_up.sampled_width as u64) * (runner_up.sampled_height as u64);
    if w_mp > r_mp + 150_000 {
        return format!(
            "话数相近，{}画质分辨率更高（{}×{} vs {}×{}）",
            winner.source_label,
            winner.sampled_width,
            winner.sampled_height,
            runner_up.sampled_width,
            runner_up.sampled_height,
        );
    }

    if winner.tankobon_count > runner_up.tankobon_count {
        return format!(
            "话数相近，{}额外收录 {} 卷单行本且源质量更优",
            winner.source_label, winner.tankobon_count
        );
    }

    if winner.tracked_in_mangacon && !runner_up.tracked_in_mangacon {
        return format!(
            "话数与画质相当，优先保留已绑定{}追更源的目录",
            winner.source_label
        );
    }

    format!(
        "综合话数（{} 话）与图源质量评分更优（{}）",
        winner.chapter_count, winner.source_label
    )
}

// ============================================================================
// 3. Cross-Site Duplicate Scanner & Safe Lossless One-Click Deduplicator
// ============================================================================

#[derive(Debug, Clone)]
struct RawComicNode {
    comic_id: String,
    name: String,
    location: String,
    local_path: Option<PathBuf>,
    on_disk: bool,
    tracked_in_mangacon: bool,
    manga_con_id: Option<i64>,
    source_uri: Option<String>,
    authors: Vec<String>,
    aliases: Vec<String>,
    favorited: bool,
    chapter_titles: Vec<String>,
    image_count: usize,
}

pub fn resolve_dedup_trash_dir(bookshelf_root: &Path) -> PathBuf {
    bookshelf_root.join(".manga-library").join("dedup-trash")
}

/// Resolves a same-volume `.manga-library/dedup-trash` directory for `source_dir` so
/// cross-drive `extra_roots` comics can be moved atomically via `fs::rename` without
/// hitting `ERROR_NOT_SAME_DEVICE`.
pub(crate) fn resolve_dedup_trash_dir_for_source(
    source_dir: &Path,
    bookshelf_root: &Path,
    extra_roots: &[PathBuf],
) -> PathBuf {
    if crate::domain::path_is_under(source_dir, bookshelf_root) {
        return resolve_dedup_trash_dir(bookshelf_root);
    }
    if let Some(matched_extra) = extra_roots
        .iter()
        .find(|root| crate::domain::path_is_under(source_dir, root))
    {
        return resolve_dedup_trash_dir(matched_extra);
    }
    if let Some(parent) = source_dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        return resolve_dedup_trash_dir(parent);
    }
    resolve_dedup_trash_dir(bookshelf_root)
}

fn count_trashed_folders(trash_dir: &Path) -> usize {
    fs::read_dir(trash_dir)
        .map(|entries| entries.flatten().filter(|e| e.path().is_dir()).count())
        .unwrap_or(0)
}

pub fn scan_duplicate_comics(
    mangacon_db_path: &Path,
    library_db_path: &Path,
    bookshelf_root: &Path,
) -> Result<DuplicateScanReport> {
    let trash_dir = resolve_dedup_trash_dir(bookshelf_root);
    let trashed_folder_count = count_trashed_folders(&trash_dir);

    // 1. Load MangaCon tracked entries (`mc3_mangas` + `mc3_volumes` + `mc3_tags`)
    #[derive(Clone)]
    struct McEntry {
        mid: i64,
        uri: String,
        name: String,
        location: String,
        authors: Vec<String>,
        vol_titles: Vec<String>,
    }

    let mut mc_entries: Vec<McEntry> = Vec::new();
    if mangacon_db_path.is_file() {
        if let Ok(mc_conn) = open_mangacon_readonly(mangacon_db_path) {
            if table_exists(&mc_conn, "mc3_mangas").unwrap_or(false) {
                let mut authors_by_mid: HashMap<i64, Vec<String>> = HashMap::new();
                if table_exists(&mc_conn, "mc3_tags").unwrap_or(false)
                    && table_exists(&mc_conn, "mc3_tag_names").unwrap_or(false)
                {
                    if let Ok(mut stmt) = mc_conn.prepare(
                        "SELECT t.mid, n.name FROM mc3_tags t JOIN mc3_tag_names n ON n.rowid = t.tid",
                    ) {
                        if let Ok(rows) = stmt.query_map([], |r| {
                            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                        }) {
                            for (mid, author) in rows.flatten() {
                                let a = author.trim();
                                if !a.is_empty() {
                                    let list = authors_by_mid.entry(mid).or_default();
                                    if !list.iter().any(|x| x == a) {
                                        list.push(a.to_string());
                                    }
                                }
                            }
                        }
                    }
                }

                let mut vols_by_mid: HashMap<i64, Vec<String>> = HashMap::new();
                if table_exists(&mc_conn, "mc3_volumes").unwrap_or(false) {
                    if let Ok(mut stmt) =
                        mc_conn.prepare("SELECT mid, title FROM mc3_volumes ORDER BY rowid")
                    {
                        if let Ok(rows) = stmt.query_map([], |r| {
                            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                        }) {
                            for (mid, title) in rows.flatten() {
                                vols_by_mid.entry(mid).or_default().push(title);
                            }
                        }
                    }
                }

                if let Ok(mut stmt) =
                    mc_conn.prepare("SELECT rowid, uri, name, location FROM mc3_mangas")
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
                            mc_entries.push(McEntry {
                                mid,
                                uri: uri.trim().to_string(),
                                name: name.trim().to_string(),
                                location: location.trim().to_string(),
                                authors: authors_by_mid.remove(&mid).unwrap_or_default(),
                                vol_titles: vols_by_mid.remove(&mid).unwrap_or_default(),
                            });
                        }
                    }
                }
            }
        }
    }

    let mut mc_by_uri: HashMap<String, usize> = HashMap::new();
    let mut mc_by_loc_lower: HashMap<String, usize> = HashMap::new();
    for (idx, m) in mc_entries.iter().enumerate() {
        mc_by_uri.insert(m.uri.to_ascii_lowercase(), idx);
        mc_by_loc_lower.insert(m.location.to_lowercase(), idx);
    }

    // 2. Load Library comics (`manga-library.sqlite`) + cached aliases
    let mut nodes: Vec<RawComicNode> = Vec::new();
    let mut matched_mc_indices: HashSet<usize> = HashSet::new();

    if library_db_path.is_file() {
        with_library_readonly(library_db_path, |lib_conn| {
            let mut cached_aliases: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
            if table_exists(lib_conn, "remote_bind_cache").unwrap_or(false) {
                if let Ok(mut c_stmt) = lib_conn.prepare(
                    "SELECT comic_id, cp_candidate_json, mhg_candidate_json FROM remote_bind_cache",
                ) {
                    if let Ok(rows) = c_stmt.query_map([], |r| {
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
                                if let Ok(cand) = serde_json::from_str::<RemoteBindCandidate>(&raw_json)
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

            if table_exists(lib_conn, "comics").unwrap_or(false) {
                let mut ch_by_comic: HashMap<String, Vec<String>> = HashMap::new();
                if table_exists(lib_conn, "chapters").unwrap_or(false) {
                    let mut ch_stmt =
                        lib_conn.prepare("SELECT comic_id, title FROM chapters ORDER BY ordinal ASC, id ASC")?;
                    let ch_rows = ch_stmt.query_map([], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })?;
                    for row in ch_rows.flatten() {
                        ch_by_comic.entry(row.0).or_default().push(row.1);
                    }
                }

                let has_source_uri = column_exists(lib_conn, "comics", "source_uri").unwrap_or(false);
                let sql = if has_source_uri {
                    r#"
                    SELECT id, name, location, local_path, COALESCE(source_uri, ''), COALESCE(author, ''),
                           COALESCE(favorited, 0), COALESCE(image_count, 0), COALESCE(scan_status, 'matched')
                    FROM comics
                    WHERE COALESCE(scan_status, 'matched') <> 'missing'
                    "#
                } else {
                    r#"
                    SELECT id, name, location, local_path, '', COALESCE(author, ''),
                           COALESCE(favorited, 0), COALESCE(image_count, 0), COALESCE(scan_status, 'matched')
                    FROM comics
                    WHERE COALESCE(scan_status, 'matched') <> 'missing'
                    "#
                };

                let mut stmt = lib_conn.prepare(sql)?;
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)? != 0,
                        r.get::<_, i64>(7)?.max(0) as usize,
                    ))
                })?;

                for row in rows {
                    let (cid, name, location, local_path_str, source_uri_raw, author_raw, fav, img_cnt) =
                        row?;
                    let explicit_uri = if !source_uri_raw.trim().is_empty()
                        && !source_uri_raw.to_ascii_lowercase().starts_with("local:")
                        && source_uri_raw.contains(':')
                    {
                        Some(source_uri_raw.trim().to_string())
                    } else if !cid.to_ascii_lowercase().starts_with("local:") && cid.contains(':') {
                        Some(cid.trim().to_string())
                    } else {
                        None
                    };

                    let mc_idx = explicit_uri
                        .as_deref()
                        .and_then(|u| mc_by_uri.get(&u.to_ascii_lowercase()).copied())
                        .or_else(|| mc_by_loc_lower.get(&location.trim().to_lowercase()).copied());

                    let mut authors: Vec<String> = author_raw
                        .split(['/', '|', '、', ','])
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect();
                    let mut aliases = Vec::new();

                    let (tracked_in_mc, manga_con_id, resolved_uri) = if let Some(idx) = mc_idx {
                        matched_mc_indices.insert(idx);
                        let m = &mc_entries[idx];
                        for a in &m.authors {
                            if !authors.iter().any(|x| x == a) {
                                authors.push(a.clone());
                            }
                        }
                        if m.name != name {
                            aliases.push(m.name.clone());
                        }
                        (true, Some(m.mid), Some(m.uri.clone()))
                    } else {
                        (false, None, explicit_uri)
                    };

                    if let Some((c_al, c_au)) = cached_aliases.remove(&cid) {
                        aliases.extend(c_al);
                        for a in c_au {
                            if !authors.iter().any(|x| x == &a) {
                                authors.push(a);
                            }
                        }
                    }

                    let resolved_dir = local_path_str
                        .as_deref()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| bookshelf_root.join(location.trim()));
                    let on_disk = resolved_dir.exists();
                    let mut ch_titles = ch_by_comic.remove(&cid).unwrap_or_default();
                    if ch_titles.is_empty() {
                        if let Some(idx) = mc_idx {
                            ch_titles = mc_entries[idx].vol_titles.clone();
                        }
                    }

                    nodes.push(RawComicNode {
                        comic_id: cid,
                        name: name.trim().to_string(),
                        location: location.trim().to_string(),
                        local_path: Some(resolved_dir),
                        on_disk,
                        tracked_in_mangacon: tracked_in_mc,
                        manga_con_id,
                        source_uri: resolved_uri,
                        authors,
                        aliases,
                        favorited: fav,
                        chapter_titles: ch_titles,
                        image_count: img_cnt,
                    });
                }
            }
            Ok(())
        })?;
    }

    // 3. Also append `mc3_mangas`-only entries not present in `manga-library.sqlite`
    // (e.g. ghost favorites whose folder wasn't downloaded or was renamed)
    for (idx, m) in mc_entries.iter().enumerate() {
        if matched_mc_indices.contains(&idx) {
            continue;
        }
        let candidate_dir = bookshelf_root.join(&m.location);
        let on_disk = candidate_dir.is_dir() && directory_contains_image(&candidate_dir).unwrap_or(false);
        nodes.push(RawComicNode {
            comic_id: format!("mc_only:{}", m.uri),
            name: m.name.clone(),
            location: m.location.clone(),
            local_path: if on_disk { Some(candidate_dir) } else { None },
            on_disk,
            tracked_in_mangacon: true,
            manga_con_id: Some(m.mid),
            source_uri: Some(m.uri.clone()),
            authors: m.authors.clone(),
            aliases: Vec::new(),
            favorited: false,
            chapter_titles: m.vol_titles.clone(),
            image_count: 0,
        });
    }

    // 4. Pairwise duplicate detection with O(N) inverted candidate recall buckets (covering names,
    //    core titles, authors, AND alias first-chars + 2-grams) and O(1) Union-Find site-set conflict guards.
    let n = nodes.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let mut comp_sites: Vec<HashMap<String, HashSet<String>>> = vec![HashMap::new(); n];
    for (idx, node) in nodes.iter().enumerate() {
        if let Some((scheme, key)) = split_remote_uri(node.source_uri.as_deref()) {
            comp_sites[idx]
                .entry(scheme.to_ascii_lowercase())
                .or_default()
                .insert(key.to_ascii_lowercase());
        }
    }
    let mut best_edge: HashMap<usize, (f32, String)> = HashMap::new();

    fn find_root(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }

    // Build inverted candidate recall buckets in O(N) instead of O(N^2) pairwise scanning
    let mut norm_buckets: HashMap<String, Vec<usize>> = HashMap::with_capacity(n);
    let mut core_buckets: HashMap<String, Vec<usize>> = HashMap::with_capacity(n);
    let mut author_buckets: HashMap<String, Vec<usize>> = HashMap::new();
    let mut bigram_buckets: HashMap<(char, char), Vec<usize>> = HashMap::new();
    let mut short_first_char_buckets: HashMap<char, Vec<usize>> = HashMap::new();
    let mut short_node_indices: Vec<usize> = Vec::new();
    let mut node_norm_keys: Vec<Vec<String>> = Vec::with_capacity(n);
    let mut node_bigrams: Vec<Vec<(char, char)>> = Vec::with_capacity(n);
    let mut node_norm_authors: Vec<Vec<String>> = Vec::with_capacity(n);

    for (idx, item) in nodes.iter().enumerate() {
        let mut keys: Vec<String> = Vec::new();
        let mut bgs_set: HashSet<(char, char)> = HashSet::new();
        let mut is_short = false;
        let clean_name = crate::mangacon::similarity::strip_decorative_brackets(&item.name);

        for raw in std::iter::once(item.name.as_str())
            .chain(std::iter::once(clean_name.as_str()))
            .chain(item.aliases.iter().map(String::as_str))
        {
            let norm = normalize_match_key(raw);
            if norm.is_empty() {
                continue;
            }
            let char_len = norm.chars().count();
            if !keys.contains(&norm) {
                if char_len >= 1 {
                    let b = norm_buckets.entry(norm.clone()).or_default();
                    if b.last().copied() != Some(idx) {
                        b.push(idx);
                    }
                }
                if char_len <= 2 {
                    is_short = true;
                    if let Some(ch) = norm.chars().next() {
                        let b = short_first_char_buckets.entry(ch).or_default();
                        if b.last().copied() != Some(idx) {
                            b.push(idx);
                        }
                    }
                }
                for bg in crate::mangacon::similarity::extract_char_bigrams(&norm) {
                    bgs_set.insert(bg);
                }
                keys.push(norm);
            }
            let core = extract_core_before_subtitle(raw);
            if core.chars().count() >= 3 {
                let b = core_buckets.entry(core).or_default();
                if b.last().copied() != Some(idx) {
                    b.push(idx);
                }
            }
        }

        if is_short {
            short_node_indices.push(idx);
        }

        let bgs: Vec<(char, char)> = bgs_set.into_iter().collect();
        for &bg in &bgs {
            let b = bigram_buckets.entry(bg).or_default();
            if b.last().copied() != Some(idx) {
                b.push(idx);
            }
        }

        let mut authors_norm = Vec::new();
        for a in &item.authors {
            let na = normalize_match_key(a);
            if na.chars().count() >= 2 && !authors_norm.contains(&na) {
                let b = author_buckets.entry(na.clone()).or_default();
                if b.last().copied() != Some(idx) {
                    b.push(idx);
                }
                authors_norm.push(na);
            }
        }

        node_norm_keys.push(keys);
        node_bigrams.push(bgs);
        node_norm_authors.push(authors_norm);
    }

    let mut candidate_hits: HashMap<usize, u16> = HashMap::new();
    let mut direct_candidates: HashSet<usize> = HashSet::new();

    for i in 0..n {
        if node_norm_keys[i].is_empty() {
            continue;
        }
        direct_candidates.clear();
        candidate_hits.clear();

        for key in &node_norm_keys[i] {
            if let Some(bucket) = norm_buckets.get(key) {
                for &j in bucket {
                    if j > i {
                        direct_candidates.insert(j);
                    }
                }
            }
            if let Some(ch) = key.chars().next() {
                if let Some(bucket) = short_first_char_buckets.get(&ch) {
                    for &j in bucket {
                        if j > i {
                            direct_candidates.insert(j);
                        }
                    }
                }
            }
        }
        if node_norm_keys[i].iter().any(|k| k.chars().count() <= 2) {
            for &j in &short_node_indices {
                if j > i {
                    direct_candidates.insert(j);
                }
            }
        }
        let core_i = extract_core_before_subtitle(&nodes[i].name);
        if core_i.chars().count() >= 3 {
            if let Some(bucket) = core_buckets.get(&core_i) {
                for &j in bucket {
                    if j > i {
                        direct_candidates.insert(j);
                    }
                }
            }
        }
        for na in &node_norm_authors[i] {
            if let Some(bucket) = author_buckets.get(na) {
                for &j in bucket {
                    if j > i {
                        direct_candidates.insert(j);
                    }
                }
            }
        }

        let i_bg_len = node_bigrams[i].len();
        for &bg in &node_bigrams[i] {
            if let Some(bucket) = bigram_buckets.get(&bg) {
                for &j in bucket {
                    if j > i && !direct_candidates.contains(&j) {
                        let c = candidate_hits.entry(j).or_insert(0);
                        *c = c.saturating_add(1);
                    }
                }
            }
        }
        for (j, hits) in candidate_hits.drain() {
            // Symmetric threshold eliminates `i < j` ordering asymmetry for 1~2 char titles
            let required = 2u16.min(i_bg_len.min(node_bigrams[j].len()).max(1) as u16);
            if hits >= required {
                direct_candidates.insert(j);
            }
        }

        for &j in &direct_candidates {
            if node_norm_keys[j].is_empty() {
                continue;
            }
            if let Some((sim, reason)) = same_manga_similarity(
                &nodes[i].name,
                &nodes[i].aliases,
                &nodes[i].authors,
                nodes[i].source_uri.as_deref(),
                &nodes[j].name,
                &nodes[j].aliases,
                &nodes[j].authors,
                nodes[j].source_uri.as_deref(),
            ) {
                let ri = find_root(&mut parent, i);
                let rj = find_root(&mut parent, j);
                if ri != rj {
                    // O(1) connected-component conflict guard: never merge two distinct remote IDs
                    // from the same site via a 3rd unlinked bridge node.
                    let conflict_same_site = {
                        let (smaller, larger) = if comp_sites[ri].len() <= comp_sites[rj].len() {
                            (&comp_sites[ri], &comp_sites[rj])
                        } else {
                            (&comp_sites[rj], &comp_sites[ri])
                        };
                        smaller.iter().any(|(scheme, keys_a)| {
                            larger.get(scheme).is_some_and(|keys_b| {
                                keys_a.iter().any(|ka| keys_b.iter().any(|kb| kb != ka))
                            })
                        })
                    };
                    if !conflict_same_site {
                        parent[rj] = ri;
                        let moved_sites = std::mem::take(&mut comp_sites[rj]);
                        for (scheme, keys) in moved_sites {
                            comp_sites[ri].entry(scheme).or_default().extend(keys);
                        }
                        if let Some(old_edge) = best_edge.remove(&rj) {
                            let entry = best_edge.entry(ri).or_insert(old_edge.clone());
                            if old_edge.0 > entry.0 {
                                *entry = old_edge;
                            }
                        }
                        let entry = best_edge.entry(ri).or_insert((sim, reason.clone()));
                        if sim > entry.0 {
                            *entry = (sim, reason);
                        }
                    }
                }
            }
        }
    }

    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    for idx in 0..n {
        let r = find_root(&mut parent, idx);
        clusters.entry(r).or_default().push(idx);
    }

    let mut groups: Vec<DuplicateGroup> = Vec::new();
    for (root_idx, member_indices) in clusters {
        if member_indices.len() < 2 {
            continue;
        }
        // Skip clusters where NONE of the members are on disk
        if !member_indices.iter().any(|&i| nodes[i].on_disk) {
            continue;
        }

        let (confidence, match_reason) = best_edge
            .remove(&root_idx)
            .unwrap_or((1.0, "繁简/异体字同名".to_string()));

        let mut members: Vec<DuplicateMemberInfo> = member_indices
            .into_iter()
            .map(|idx| {
                let node = &nodes[idx];
                let stats = summarize_chapter_titles(node.chapter_titles.iter().map(String::as_str));
                let img = if node.on_disk {
                    node.local_path
                        .as_deref()
                        .map(sample_local_comic_image_quality)
                        .unwrap_or_default()
                } else {
                    SampledImageQuality::default()
                };
                let score = compute_member_score(
                    node.on_disk,
                    node.tracked_in_mangacon,
                    node.source_uri.as_deref(),
                    &stats,
                    &img,
                );
                let source_label = match node.source_uri.as_deref() {
                    Some(u) => source_label_for_uri(u),
                    None => "未绑定本地".to_string(),
                };
                let quality_label = if !node.on_disk {
                    "无本地目录（仅追更记录）".to_string()
                } else if img.avg_width > 0 && img.avg_height > 0 {
                    format!(
                        "{}×{} · {} KB/页 {}",
                        img.avg_width,
                        img.avg_height,
                        img.avg_page_kb,
                        img.format.as_deref().unwrap_or("")
                    )
                    .trim()
                    .to_string()
                } else {
                    format!("共 {} 页图片", node.image_count)
                };

                DuplicateMemberInfo {
                    comic_id: node.comic_id.clone(),
                    name: node.name.clone(),
                    location: node.location.clone(),
                    local_path: node
                        .local_path
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                    on_disk: node.on_disk,
                    tracked_in_mangacon: node.tracked_in_mangacon,
                    manga_con_id: node.manga_con_id,
                    source_uri: node.source_uri.clone(),
                    source_label,
                    authors: node.authors.clone(),
                    favorited: node.favorited,
                    chapter_count: stats.total_chapters,
                    regular_chapter_count: stats.regular_chapter_count,
                    tankobon_count: stats.tankobon_count,
                    max_regular_ordinal: stats.max_regular_ordinal,
                    latest_chapter_title: stats.latest_chapter_title,
                    image_count: node.image_count,
                    sampled_width: img.avg_width,
                    sampled_height: img.avg_height,
                    avg_page_kb: img.avg_page_kb,
                    image_format: img.format,
                    quality_label,
                    score,
                }
            })
            .collect();

        // Always prioritize members that actually exist on disk (`on_disk == true`) over
        // ghost `mc3_mangas` entries with no local directory (`on_disk == false`), then rank by score.
        members.sort_by(|a, b| {
            b.on_disk.cmp(&a.on_disk).then_with(|| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        });

        let winner = &members[0];
        let runner_up = &members[1];
        let winner_reason = explain_winner_reason(winner, runner_up);
        let recommended_remote_uri = winner
            .source_uri
            .clone()
            .or_else(|| members.iter().find_map(|m| m.source_uri.clone()));
        let canonical_title = to_simplified_folded(&winner.name);
        let group_id = format!("dup:{}", normalize_match_key(&winner.name));

        groups.push(DuplicateGroup {
            group_id,
            canonical_title,
            confidence,
            match_reason,
            recommended_winner_id: winner.comic_id.clone(),
            recommended_remote_uri,
            winner_reason,
            members,
        });
    }

    groups.sort_by(|a, b| {
        b.confidence
            .partial_cmp(&a.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.members[0].chapter_count.cmp(&a.members[0].chapter_count))
    });

    Ok(DuplicateScanReport {
        groups,
        trash_dir_path: trash_dir.to_string_lossy().into_owned(),
        trashed_folder_count,
    })
}

struct PendingTrashMove {
    from_dir: PathBuf,
    trash_dir: PathBuf,
    target_trash: PathBuf,
    winner_loc: String,
    loser_id: String,
}

struct DedupExecutionAcc {
    groups_processed: usize,
    removed_mangacon_entries: usize,
    removed_library_comics: usize,
    rescued_chapters: usize,
    rebound_winners: usize,
    affected_locations: BTreeSet<String>,
    pending_trash_moves: Vec<PendingTrashMove>,
    copies: Vec<StagedChapterCopy>,
}

#[derive(Default)]
struct ChapterTargets {
    by_title: HashMap<String, Vec<Chapter>>,
}

impl ChapterTargets {
    fn add(&mut self, chapter: Chapter) {
        self.by_title
            .entry(normalize_chapter_title_for_gap(&chapter.title))
            .or_default()
            .push(chapter);
    }

    // Only old records without a title may fall back to an exact, unique ordinal.
    fn resolve(&self, title: &str, ordinal: Option<f64>) -> Result<&Chapter> {
        if !title.trim().is_empty() {
            let key = normalize_chapter_title_for_gap(title);
            return match self.by_title.get(&key).map(Vec::as_slice) {
                Some([chapter]) => Ok(chapter),
                Some(_) => bail!("主本中有多个同名章节「{title}」，无法确定阅读记录归属"),
                None => bail!("主本缺少「{title}」，请先补齐章节或开启独有正篇抢救"),
            };
        }
        let ordinal = ordinal.context("阅读记录缺少章节标题与序号")?;
        let mut matches = self.by_title.values().flatten().filter(|ch| {
            ch.special_kind == ChapterKind::Regular && ch.ordinal.map(f64::from) == Some(ordinal)
        });
        let first = matches.next();
        ensure!(
            first.is_some() && matches.next().is_none(),
            "主本无法唯一匹配第 {ordinal} 话"
        );
        first.context("无法匹配阅读记录")
    }

    fn stage_missing(
        &mut self,
        conn: &Connection,
        winner_id: &str,
        winner_dir: &Path,
        loser_dir: &Path,
        copies: &mut Vec<StagedChapterCopy>,
    ) -> Result<()> {
        for chapter in scan_comic_chapters(winner_id, loser_dir)? {
            if chapter.special_kind != ChapterKind::Regular
                || self
                    .by_title
                    .contains_key(&normalize_chapter_title_for_gap(&chapter.title))
            {
                continue;
            }
            ensure!(
                winner_dir.is_dir()
                    && chapter.path != loser_dir
                    && !self
                        .by_title
                        .values()
                        .flatten()
                        .any(|ch| ch.path == winner_dir),
                "无法向单文件或散页主本合并独有章节「{}」",
                chapter.title
            );
            let dest = winner_dir.join(chapter.path.file_name().context("缺少章节名")?);
            let copy = StagedChapterCopy::stage(&chapter.path, dest.clone())?;
            // Scan the copy with exactly the reader's ID rules, including archive extensions.
            let mut staged = scan_comic_chapters(winner_id, copy.staging_dir())?;
            ensure!(
                staged.len() == 1
                    && staged[0].id == chapter.id
                    && staged[0].page_count == chapter.page_count,
                "暂存章节校验失败：{}",
                chapter.path.display()
            );
            let mut target = staged.swap_remove(0);
            target.path = dest;
            register_target(conn, &target, 0)?;
            self.add(target);
            copies.push(copy);
        }
        Ok(())
    }
}

fn register_target(conn: &Connection, ch: &Chapter, progress: i64) -> Result<()> {
    let pages = ch.page_count as i64;
    ensure!(pages > 0, "目标章节「{}」没有可读页面", ch.title);
    // Single-page chapters use 1 as their read flag. Comic/page indices always start at 0.
    let stored = progress.clamp(0, (pages - 1).max(1));
    let changed = conn.prepare_cached(
        "INSERT INTO chapters (id, comic_id, title, path, ordinal, page_count,
                               read_progress_page, special_kind, fingerprint)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(id) DO UPDATE SET
           read_progress_page = MAX(chapters.read_progress_page, excluded.read_progress_page),
           is_updated = CASE WHEN excluded.read_progress_page > 0 THEN 0 ELSE chapters.is_updated END
         WHERE chapters.comic_id = excluded.comic_id"
    )?.execute(params![
        ch.id, ch.comic_id, ch.title, ch.path.to_string_lossy(), ch.ordinal, pages,
        stored, ch.special_kind.as_str(), ch.fingerprint
    ])?;
    ensure!(changed == 1, "主本章节标识冲突：{}", ch.title);
    Ok(())
}

fn merge_chapter_annotations(
    conn: &Connection,
    loser_id: &str,
    old_id: &str,
    ch: &Chapter,
) -> Result<()> {
    let pages = ch.page_count as i64;
    let invalid_bookmark: bool = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM bookmarks WHERE comic_id = ?1 AND chapter_id = ?2
                       AND (page_index < 0 OR page_index >= ?3))",
        )?
        .query_row(params![loser_id, old_id, pages], |r| r.get(0))?;
    ensure!(
        !invalid_bookmark,
        "书签页超出主本「{}」的页数，请先核对版本",
        ch.title
    );
    conn.prepare_cached(
        "INSERT INTO bookmarks (comic_id, chapter_id, chapter_title, page_index, note, created_at)
         SELECT ?3, ?4, ?5, page_index, note, created_at FROM bookmarks
         WHERE comic_id = ?1 AND chapter_id = ?2
         ON CONFLICT(comic_id, chapter_id, page_index) DO UPDATE SET
           note = CASE
             WHEN COALESCE(bookmarks.note, '') = '' THEN excluded.note
             WHEN COALESCE(excluded.note, '') = '' OR bookmarks.note = excluded.note THEN bookmarks.note
             ELSE bookmarks.note || char(10) || excluded.note END,
           created_at = MIN(bookmarks.created_at, excluded.created_at)"
    )?.execute(params![loser_id, old_id, ch.comic_id, ch.id, ch.title])?;
    conn.prepare_cached(
        "INSERT INTO reading_history (comic_id, chapter_id, chapter_title, page_index,
                                    max_page_index, total_pages, read_date, read_at)
         SELECT ?3, ?4, ?5, MIN(MAX(page_index, 0), ?6 - 1),
                MIN(MAX(max_page_index, page_index, 0), ?6 - 1), ?6, read_date, read_at
         FROM reading_history WHERE comic_id = ?1 AND chapter_id = ?2
         ON CONFLICT(comic_id, chapter_id, read_date) DO UPDATE SET
           page_index = CASE WHEN excluded.read_at > reading_history.read_at
                             THEN excluded.page_index ELSE reading_history.page_index END,
           max_page_index = MAX(reading_history.max_page_index, excluded.max_page_index),
           total_pages = excluded.total_pages,
           read_at = MAX(reading_history.read_at, excluded.read_at)",
    )?
    .execute(params![
        loser_id,
        old_id,
        ch.comic_id,
        ch.id,
        ch.title,
        pages
    ])?;
    Ok(())
}

fn merge_reading_data(
    conn: &Connection,
    loser_id: &str,
    winner_id: &str,
    targets: &ChapterTargets,
) -> Result<()> {
    conn.execute(
        "INSERT INTO collection_comics (collection_id, comic_id, added_at)
         SELECT collection_id, ?2, added_at FROM collection_comics WHERE comic_id = ?1
         ON CONFLICT(collection_id, comic_id) DO UPDATE SET
           added_at = MIN(collection_comics.added_at, excluded.added_at)",
        params![loser_id, winner_id],
    )?;
    // Materialize the old IDs before inserting back into the same tables.
    let referenced = conn
        .prepare(
            "WITH refs(id, title) AS (
           SELECT id, title FROM chapters WHERE comic_id = ?1 AND read_progress_page > 0
           UNION ALL SELECT chapter_id, chapter_title FROM bookmarks WHERE comic_id = ?1
           UNION ALL SELECT chapter_id, chapter_title FROM reading_history WHERE comic_id = ?1
         )
         SELECT refs.id, COALESCE(NULLIF(ch.title, ''), MAX(refs.title)),
                COALESCE(ch.read_progress_page, 0)
         FROM refs LEFT JOIN chapters ch ON ch.id = refs.id AND ch.comic_id = ?1
         GROUP BY refs.id",
        )?
        .query_map([loser_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (old_id, title, progress) in referenced {
        let ch = targets.resolve(&title, None)?;
        register_target(conn, ch, progress)?;
        merge_chapter_annotations(conn, loser_id, &old_id, ch)?;
    }
    let (old_id, title, ordinal, page, read_at) = conn.query_row(
        "SELECT c.last_read_chapter_id, COALESCE(NULLIF(ch.title, ''), c.last_read_chapter_title, ''),
                COALESCE(ch.ordinal, c.last_read_chapter_ordinal), c.read_progress_page, c.last_read_at
         FROM comics c LEFT JOIN chapters ch ON ch.id = c.last_read_chapter_id AND ch.comic_id = c.id
         WHERE c.id = ?1",
        [loser_id],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?,
                 r.get::<_, Option<f64>>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<String>>(4)?)),
    )?;
    if old_id.is_some() || !title.is_empty() || ordinal.is_some() || page > 0 {
        let ch = targets.resolve(&title, ordinal)?;
        let pages = ch.page_count as i64;
        let page = page.clamp(0, pages - 1);
        register_target(conn, ch, if pages == 1 { 1 } else { page })?;
        conn.execute(
            "UPDATE comics SET last_read_chapter_id = ?2, last_read_chapter_title = ?3,
                               last_read_chapter_ordinal = ?4, last_read_chapter_pages = ?5,
                               read_progress_page = ?6
             WHERE id = ?1 AND (
                (last_read_chapter_id IS NULL AND last_read_chapter_ordinal IS NULL)
                OR (?4 IS NOT NULL AND (last_read_chapter_ordinal IS NULL OR ?4 > last_read_chapter_ordinal))
                OR (last_read_chapter_id = ?2 AND ?6 > read_progress_page))",
            params![winner_id, ch.id, ch.title, ch.ordinal, pages, page],
        )?;
    }
    if let Some(read_at) = read_at {
        conn.execute(
            "UPDATE comics SET last_read_at = ?2 WHERE id = ?1
             AND (last_read_at IS NULL OR last_read_at < ?2)",
            params![winner_id, read_at],
        )?;
    }
    Ok(())
}

fn execute_dedup_plans_on_conns(
    lib_conn: &Connection,
    mc_conn: Option<&Connection>,
    bookshelf_root: &Path,
    extra_roots: &[PathBuf],
    request: &ExecuteDeduplicateRequest,
    stamp: u64,
) -> Result<DedupExecutionAcc> {
    let mut acc = DedupExecutionAcc {
        groups_processed: 0,
        removed_mangacon_entries: 0,
        removed_library_comics: 0,
        rescued_chapters: 0,
        rebound_winners: 0,
        affected_locations: BTreeSet::new(),
        pending_trash_moves: Vec::new(),
        copies: Vec::new(),
    };
    let has_remote_bind_cache = table_exists(lib_conn, "remote_bind_cache").unwrap_or(false);
    let has_mc_mangas = mc_conn.is_some_and(|mc| table_exists(mc, "mc3_mangas").unwrap_or(false));
    let mc_active = mc_conn.filter(|_| has_mc_mangas);

    for plan in &request.plans {
        if plan.loser_comic_ids.is_empty() {
            continue;
        }

        // Load Winner info from `comics` (with fallback for `mc_only:<uri>` entries)
        type WinnerDbRow = (
            Option<String>,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            bool,
        );
        let winner_row: Option<WinnerDbRow> = if let Some(w_uri) =
            plan.winner_comic_id.strip_prefix("mc_only:")
        {
            let mc_info: Option<(String, String)> = if let Some(mc) = mc_active {
                mc.query_row(
                    "SELECT name, location FROM mc3_mangas WHERE LOWER(uri) = LOWER(?1) LIMIT 1",
                    params![w_uri.trim()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
            } else {
                None
            };
            let mc_loc_hint = mc_info.as_ref().map(|(_, loc)| loc.as_str()).unwrap_or("");
            let from_comics: Option<WinnerDbRow> = lib_conn
                .query_row(
                    r#"
                    SELECT id, name, location, local_path, source_uri, author,
                           COALESCE(favorited, 0) != 0
                    FROM comics
                    WHERE LOWER(id) = LOWER(?1)
                       OR LOWER(COALESCE(source_uri, '')) = LOWER(?1)
                       OR (?2 <> '' AND LOWER(location) = LOWER(?2))
                    LIMIT 1
                    "#,
                    params![w_uri.trim(), mc_loc_hint],
                    |r| {
                        Ok((
                            Some(r.get(0)?),
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                        ))
                    },
                )
                .optional()?;
            from_comics.or_else(|| {
                mc_info.map(|(mc_name, mc_loc)| {
                    (
                        None,
                        mc_name,
                        mc_loc,
                        None,
                        Some(w_uri.trim().to_string()),
                        None,
                        false,
                    )
                })
            })
        } else {
            lib_conn
                .query_row(
                    r#"
                    SELECT id, name, location, local_path, source_uri, author, COALESCE(favorited, 0) != 0
                    FROM comics
                    WHERE id = ?1
                    "#,
                    params![plan.winner_comic_id],
                    |r| {
                        Ok((
                            Some(r.get(0)?),
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                        ))
                    },
                )
                .optional()?
        };

        let Some((
            db_winner_id,
            _winner_name,
            winner_loc,
            winner_local_path_opt,
            winner_source_uri_opt,
            winner_author_opt,
            mut merged_fav,
        )) = winner_row
        else {
            bail!("未找到主本 {}，请重新扫描", plan.winner_comic_id);
        };

        let winner_dir = winner_local_path_opt
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| bookshelf_root.join(&winner_loc));
        let winner_id = db_winner_id.as_deref().context("主本未入库，请重新扫描")?;
        ensure!(winner_dir.try_exists()?, "主本路径不可用：{}", winner_dir.display());
        acc.affected_locations.insert(winner_loc.clone());

        let mut merged_author = winner_author_opt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let mut inherited_remote_uri = plan.preferred_remote_uri.clone().or_else(|| {
            winner_source_uri_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty() && !s.to_ascii_lowercase().starts_with("local:") && s.contains(':')
                })
                .map(String::from)
        });
        let mut merged_tags: BTreeSet<String> = BTreeSet::new();

        if let Some(ref db_wid) = db_winner_id {
            if table_exists(lib_conn, "comic_tags").unwrap_or(false) {
                let mut t_stmt = lib_conn.prepare("SELECT tag FROM comic_tags WHERE comic_id = ?1")?;
                let rows = t_stmt.query_map(params![db_wid], |r| r.get::<_, String>(0))?;
                for t in rows.flatten() {
                    merged_tags.insert(t);
                }
            }
        }

        // A ghost can still have a missing library row with bookmarks and collections.
        // Route it through the same migration as any other loser before deleting it.
        let mut loser_ids = plan.loser_comic_ids.clone();
        for id in &plan.loser_comic_ids {
            if let Some(uri) = id.strip_prefix("mc_only:") {
                let mut stmt = lib_conn.prepare(
                    "SELECT id FROM comics WHERE id <> ?1 AND scan_status = 'missing'
                     AND (LOWER(id) = LOWER(?2) OR LOWER(source_uri) = LOWER(?2))",
                )?;
                for row in stmt.query_map(params![winner_id, uri.trim()], |r| r.get::<_, String>(0))? {
                    let missing_id = row?;
                    if !loser_ids.contains(&missing_id) {
                        loser_ids.push(missing_id);
                    }
                }
            }
        }

        // Build the whole group's destination index before remapping the first annotation.
        let mut targets = ChapterTargets::default();
        for ch in scan_comic_chapters(winner_id, &winner_dir)? {
            targets.add(ch);
        }
        let copies_before = acc.copies.len();
        for loser_id in &loser_ids {
            if loser_id.starts_with("mc_only:") || loser_id == winner_id {
                continue;
            }
            let (loc, path, missing) = lib_conn.query_row(
                "SELECT location, local_path, scan_status = 'missing' FROM comics WHERE id = ?1",
                [loser_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, bool>(2)?)),
            ).with_context(|| format!("未找到待合并书目 {loser_id}，请重新扫描"))?;
            let loser_dir = path.map(PathBuf::from).unwrap_or_else(|| bookshelf_root.join(&loc));
            if missing && !loser_dir.try_exists()? {
                continue;
            }
            let source = fs::canonicalize(&loser_dir)
                .with_context(|| format!("待合并路径不可用：{}", loser_dir.display()))?;
            let dest = fs::canonicalize(&winner_dir)?;
            ensure!(
                !path_is_under(&source, &dest) && !path_is_under(&dest, &source),
                "主本与副本路径重叠：{}、{}", winner_dir.display(), loser_dir.display()
            );
            if request.merge_missing_chapters {
                targets.stage_missing(lib_conn, winner_id, &winner_dir, &loser_dir, &mut acc.copies)
                    .with_context(|| format!("《{loc}》抢救章节失败"))?;
            }
        }
        acc.rescued_chapters += acc.copies.len() - copies_before;

        for loser_id in &loser_ids {
            if loser_id == &plan.winner_comic_id
                || db_winner_id.as_deref().is_some_and(|wid| wid == loser_id)
            {
                continue;
            }

            // Case A: `mc_only:<uri>` ghost entry in `mc3_mangas`
            if let Some(ghost_uri_raw) = loser_id.strip_prefix("mc_only:") {
                let ghost_uri = ghost_uri_raw.trim();
                if !ghost_uri.is_empty() && inherited_remote_uri.is_none() {
                    inherited_remote_uri = Some(ghost_uri.to_string());
                }
                if let Some(mc) = mc_active {
                    let keep_uri = inherited_remote_uri.as_deref().unwrap_or("");
                    if !ghost_uri.eq_ignore_ascii_case(keep_uri) {
                        acc.removed_mangacon_entries += remove_mangacon_entry_by_uri(mc, ghost_uri)?;
                    } else {
                        let updated = mc.execute(
                            "UPDATE mc3_mangas SET location = ?1 WHERE LOWER(uri) = LOWER(?2) AND location <> ?1",
                            params![winner_loc, ghost_uri],
                        )?;
                        if updated > 0 {
                            acc.rebound_winners += 1;
                        }
                    }
                }
                continue;
            }

            // Case B: Library comic row
            type LoserDbRow = (
                String,
                Option<String>,
                Option<String>,
                Option<String>,
                bool,
            );
            let loser_row: Option<LoserDbRow> = lib_conn
                .query_row(
                    r#"
                    SELECT location, local_path, source_uri, author, COALESCE(favorited, 0) != 0
                    FROM comics
                    WHERE id = ?1
                    "#,
                    params![loser_id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                        ))
                    },
                )
                .optional()?;

            let Some((
                loser_loc,
                loser_local_path_opt,
                loser_source_uri_opt,
                loser_author_opt,
                loser_fav,
            )) = loser_row
            else {
                continue;
            };

            merged_fav |= loser_fav;
            if merged_author.is_none() {
                merged_author = loser_author_opt
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
            }
            let loser_remote_uri = loser_source_uri_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty() && !s.to_ascii_lowercase().starts_with("local:") && s.contains(':')
                })
                .map(String::from);
            if inherited_remote_uri.is_none() {
                inherited_remote_uri = loser_remote_uri.clone();
            }
            merge_reading_data(lib_conn, loser_id, winner_id, &targets)
                .with_context(|| format!("无法合并《{loser_loc}》的阅读记录"))?;

            if table_exists(lib_conn, "comic_tags").unwrap_or(false) {
                let mut t_stmt = lib_conn.prepare("SELECT tag FROM comic_tags WHERE comic_id = ?1")?;
                let rows = t_stmt.query_map(params![loser_id], |r| r.get::<_, String>(0))?;
                for t in rows.flatten() {
                    merged_tags.insert(t);
                }
            }

            let loser_dir = loser_local_path_opt
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| bookshelf_root.join(&loser_loc));

            // Reconcile `mc3_mangas` / `mc3_volumes` / `mc3_tasks` / `mc3_badges` for Loser
            if let Some(mc) = mc_active {
                let keep_uri = inherited_remote_uri.as_deref().unwrap_or("");
                if let Some(ref l_uri) = loser_remote_uri {
                    if !l_uri.eq_ignore_ascii_case(keep_uri) {
                        acc.removed_mangacon_entries += remove_mangacon_entry_by_uri(mc, l_uri)?;
                    } else {
                        // Loser held the winning remote URI -> repoint its `location` to Winner!
                        mc.execute(
                            "UPDATE mc3_mangas SET location = ?1 WHERE uri = ?2",
                            params![winner_loc, l_uri],
                        )?;
                        acc.rebound_winners += 1;
                    }
                }
                // Also check if `mc3_mangas` had an entry matching `loser_loc` under another URI
                let extra_uris: Vec<String> = {
                    let mut st = mc.prepare("SELECT uri FROM mc3_mangas WHERE location = ?1")?;
                    let r = st.query_map(params![loser_loc], |row| row.get::<_, String>(0))?;
                    r.flatten().collect()
                };
                for u in extra_uris {
                    if !u.eq_ignore_ascii_case(keep_uri) {
                        acc.removed_mangacon_entries += remove_mangacon_entry_by_uri(mc, &u)?;
                    } else {
                        mc.execute(
                            "UPDATE mc3_mangas SET location = ?1 WHERE uri = ?2",
                            params![winner_loc, u],
                        )?;
                        acc.rebound_winners += 1;
                    }
                }
            }

            // Queue Loser folder move into a same-volume `.manga-library\dedup-trash` AFTER SQLite transaction commits
            if request.move_loser_folders_to_trash && loser_dir.exists() && loser_dir != winner_dir {
                let source_trash_dir =
                    resolve_dedup_trash_dir_for_source(&loser_dir, bookshelf_root, extra_roots);
                let safe_name = sanitize_windows_folder_name(&loser_loc);
                let mut target_trash = source_trash_dir.join(&safe_name);
                if target_trash.exists() {
                    target_trash = source_trash_dir.join(format!("{safe_name}_{stamp}"));
                }
                acc.pending_trash_moves.push(PendingTrashMove {
                    from_dir: loser_dir,
                    trash_dir: source_trash_dir,
                    target_trash,
                    winner_loc: winner_loc.clone(),
                    loser_id: loser_id.clone(),
                });
            }

            // Remove Loser comic from `comics` (foreign_keys = ON cascades chapters & comic_tags)
            if has_remote_bind_cache {
                lib_conn.execute(
                    "DELETE FROM remote_bind_cache WHERE comic_id = ?1",
                    params![loser_id],
                )?;
            }
            acc.removed_library_comics +=
                lib_conn.execute("DELETE FROM comics WHERE id = ?1", params![loser_id])?;
            acc.affected_locations.insert(loser_loc);
        }

        // Ensure Winner in `mc3_mangas` points to `winner_loc` if `inherited_remote_uri` exists
        if let (Some(mc), Some(ref keep_uri)) = (mc_active, &inherited_remote_uri) {
            let updated = mc.execute(
                "UPDATE mc3_mangas SET location = ?1 WHERE LOWER(uri) = LOWER(?2) AND location <> ?1",
                params![winner_loc, keep_uri],
            )?;
            if updated > 0 {
                acc.rebound_winners += 1;
            }
            // Remove any other stale URI in `mc3_mangas` still pointing to `winner_loc`
            let other_winner_uris: Vec<String> = {
                let mut st = mc.prepare(
                    "SELECT uri FROM mc3_mangas WHERE location = ?1 AND LOWER(uri) <> LOWER(?2)",
                )?;
                let r = st.query_map(params![winner_loc, keep_uri], |row| row.get::<_, String>(0))?;
                r.flatten().collect()
            };
            for u in other_winner_uris {
                acc.removed_mangacon_entries += remove_mangacon_entry_by_uri(mc, &u)?;
            }
        }

        // Persist merged metadata & reading progress onto Winner in `comics`
        if let Some(ref db_wid) = db_winner_id {
            lib_conn.execute(
                r#"
                UPDATE comics
                SET favorited = ?1,
                    author = COALESCE(?2, author),
                    source_uri = CASE WHEN ?3 IS NOT NULL THEN ?3 ELSE source_uri END,
                    scan_status = CASE WHEN ?4 <> 0 THEN 'matched' ELSE scan_status END,
                    updated_at = CURRENT_TIMESTAMP
                WHERE id = ?5
                "#,
                params![
                    i64::from(merged_fav),
                    merged_author,
                    inherited_remote_uri,
                    i64::from(winner_dir.is_dir()),
                    db_wid
                ],
            )?;

            if table_exists(lib_conn, "comic_tags").unwrap_or(false) {
                for tag in &merged_tags {
                    lib_conn.execute(
                        "INSERT OR IGNORE INTO comic_tags(comic_id, tag) VALUES (?1, ?2)",
                        params![db_wid, tag],
                    )?;
                }
            }
        }

        acc.groups_processed += 1;
    }

    for copy in &mut acc.copies {
        copy.publish()?;
    }
    Ok(acc)
}

pub fn execute_deduplicate_comics(
    mangacon_db_path: &Path,
    library_db_path: &Path,
    bookshelf_root: &Path,
    request: ExecuteDeduplicateRequest,
) -> Result<ExecuteDeduplicateResult> {
    let trash_dir = resolve_dedup_trash_dir(bookshelf_root);
    if request.plans.is_empty() {
        return Ok(ExecuteDeduplicateResult {
            backup_path: None,
            groups_processed: 0,
            removed_mangacon_entries: 0,
            removed_library_comics: 0,
            moved_folders_to_trash: 0,
            rescued_chapters: 0,
            rebound_winners: 0,
            trash_dir_path: trash_dir.to_string_lossy().into_owned(),
            affected_locations: Vec::new(),
            trash_move_errors: Vec::new(),
        });
    }

    stop_and_wait_native_workers(Duration::from_secs(3));

    let is_same_db = crate::domain::same_path(mangacon_db_path, library_db_path);
    let backup_path = if mangacon_db_path.is_file() {
        Some(
            backup_database(mangacon_db_path)?
                .to_string_lossy()
                .into_owned(),
        )
    } else {
        None
    };

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let extra_roots = crate::mangacon::worker_state::get_active_extra_bookshelf_roots();

    let mut acc = if is_same_db {
        // Unified single-DB ACID mode via `UnifiedDbPool`: ONE writer lock, ONE IMMEDIATE transaction
        with_library_write_tx(library_db_path, |tx| {
            execute_dedup_plans_on_conns(
                tx,
                Some(tx),
                bookshelf_root,
                &extra_roots,
                &request,
                stamp,
            )
        })
    } else {
        with_library_write_tx(library_db_path, |lib_tx| {
            if mangacon_db_path.is_file() {
                with_mangacon_write_tx(mangacon_db_path, |mc_tx| {
                    execute_dedup_plans_on_conns(
                        lib_tx,
                        Some(mc_tx),
                        bookshelf_root,
                        &extra_roots,
                        &request,
                        stamp,
                    )
                })
            } else {
                execute_dedup_plans_on_conns(
                    lib_tx,
                    None,
                    bookshelf_root,
                    &extra_roots,
                    &request,
                    stamp,
                )
            }
        })
    }.map_err(|err| anyhow::anyhow!("本批去重未完成，原目录已保留。{err:#}"))?;

    for copy in &mut acc.copies {
        copy.commit();
    }
    drop(acc.copies);
    let mut moved_folders_to_trash = 0usize;
    let mut trash_move_errors: Vec<String> = Vec::new();
    for item in acc.pending_trash_moves {
        let PendingTrashMove {
            from_dir,
            trash_dir: source_trash_dir,
            target_trash,
            winner_loc,
            loser_id,
        } = item;

        let move_result = (|| -> Result<()> {
            fs::create_dir_all(&source_trash_dir)?;
            ensure!(!target_trash.try_exists()?, "回收目录重名：{}", target_trash.display());
            crate::archive_stream::evict_cached_zip_archives_under(&from_dir);
            fs::rename(&from_dir, &target_trash)?;
            Ok(())
        })();
        if let Err(err) = move_result {
            // Keep the original in place. Falling back to the system recycle bin
            // can remove the only copy on unsupported volumes.
            trash_move_errors.push(format!("未移入回收目录，原件保留在 {}。{err:#}", from_dir.display()));
            continue;
        }
        moved_folders_to_trash += 1;
        let manifest_entry = serde_json::json!({
            "timestamp": stamp,
            "winnerLocation": winner_loc,
            "loserComicId": loser_id,
            "originalPath": from_dir.to_string_lossy(),
            "trashPath": target_trash.to_string_lossy(),
        });
        let manifest_path = source_trash_dir.join(format!("manifest_{stamp}.jsonl"));
        if let Err(err) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&manifest_path)
            .and_then(|mut f| {
                use std::io::Write;
                writeln!(f, "{manifest_entry}")?;
                f.sync_all()
            })
        {
            trash_move_errors.push(format!(
                "回收清单写入失败，原目录 {} 已移至 {}。{err}",
                from_dir.display(), target_trash.display()
            ));
        }
    }

    crate::mangacon::dedup_index::bump_dedup_index_epoch();

    Ok(ExecuteDeduplicateResult {
        backup_path,
        groups_processed: acc.groups_processed,
        removed_mangacon_entries: acc.removed_mangacon_entries,
        removed_library_comics: acc.removed_library_comics,
        moved_folders_to_trash,
        rescued_chapters: acc.rescued_chapters,
        rebound_winners: acc.rebound_winners,
        trash_dir_path: trash_dir.to_string_lossy().into_owned(),
        affected_locations: acc.affected_locations.into_iter().collect(),
        trash_move_errors,
    })
}

fn remove_mangacon_entry_by_uri(mc_conn: &Connection, uri: &str) -> Result<usize> {
    let mid_opt: Option<i64> = mc_conn
        .query_row(
            "SELECT rowid FROM mc3_mangas WHERE LOWER(uri) = LOWER(?1) LIMIT 1",
            params![uri.trim()],
            |r| r.get(0),
        )
        .optional()?;
    let Some(mid) = mid_opt else {
        return Ok(0);
    };
    if table_exists(mc_conn, "mc3_volumes").unwrap_or(false) {
        mc_conn.execute("DELETE FROM mc3_volumes WHERE mid = ?1", params![mid])?;
    }
    if table_exists(mc_conn, "mc3_tags").unwrap_or(false) {
        mc_conn.execute("DELETE FROM mc3_tags WHERE mid = ?1", params![mid])?;
    }
    if table_exists(mc_conn, "mc3_badges").unwrap_or(false) {
        mc_conn.execute("DELETE FROM mc3_badges WHERE id = ?1", params![mid])?;
    }
    if table_exists(mc_conn, "mc3_tasks").unwrap_or(false) {
        mc_conn.execute(
            "DELETE FROM mc3_tasks WHERE LOWER(mu) = LOWER(?1) AND finished_tick IS NULL",
            params![uri.trim()],
        )?;
    }
    let deleted = mc_conn.execute("DELETE FROM mc3_mangas WHERE rowid = ?1", params![mid])?;
    Ok(deleted)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn dedup_rejects_missing_and_ambiguous_progress_targets() {
        let tmp = TempDir::new().unwrap();
        for title in ["第1话", "第01话", "第3话"] {
            fs::create_dir(tmp.path().join(title)).unwrap();
            fs::write(tmp.path().join(title).join("1.jpg"), b"page").unwrap();
        }
        let mut targets = ChapterTargets::default();
        for ch in scan_comic_chapters("winner", tmp.path()).unwrap() {
            targets.add(ch);
        }
        assert!(targets.resolve("第1话", Some(1.0)).is_err());
        assert!(targets.resolve("", Some(1.0)).is_err());
        assert!(targets.resolve("", Some(2.0)).is_err());
        assert!(targets.resolve("第2话", Some(3.0)).is_err());
        assert_eq!(targets.resolve("第03話", None).unwrap().id, "winner::第3话");
    }

    #[test]
    fn dedup_merges_same_chapter_history_progress_and_bookmark_notes() {
        let tmp = TempDir::new().unwrap();
        let db = crate::db::LibraryDatabase::open(tmp.path().join("test.sqlite")).unwrap();
        db.migrate().unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO comics(id, name, location, source_uri, last_read_chapter_id,
               last_read_chapter_ordinal, read_progress_page, last_read_at) VALUES
               ('a','A','A','a','a::第1话',1,1,'2026-01-01'),
               ('b','B','B','b','b::第01话',1,3,'2026-01-02');
             INSERT INTO chapters(id, comic_id, title, path, ordinal, page_count, read_progress_page)
               VALUES ('a::第1话','a','第1话','a',1,4,1), ('b::第01话','b','第01话','b',1,4,3);
             INSERT INTO bookmarks(comic_id,chapter_id,page_index,note)
               VALUES ('a','a::第1话',1,'主本备注'), ('b','b::第01话',1,'副本备注');
             INSERT INTO reading_history(comic_id,chapter_id,page_index,max_page_index,read_date,read_at)
               VALUES ('a','a::第1话',1,2,'2026-01-02','2026-01-02 10:00:00'),
                      ('b','b::第01话',3,3,'2026-01-02','2026-01-02 11:00:00');",
        ).unwrap();
        let mut targets = ChapterTargets::default();
        let dir = tmp.path().join("第1话");
        fs::create_dir(&dir).unwrap();
        for i in 1..=4 {
            fs::write(dir.join(format!("{i}.jpg")), b"page").unwrap();
        }
        for ch in scan_comic_chapters("a", tmp.path()).unwrap() {
            targets.add(ch);
        }
        merge_reading_data(conn, "b", "a", &targets).unwrap();
        conn.execute("DELETE FROM comics WHERE id = 'b'", []).unwrap();
        let merged: (i64, i64, String, i64, i64, String) = conn.query_row(
            "SELECT c.read_progress_page, ch.read_progress_page, c.last_read_at,
                    h.page_index, h.max_page_index, b.note
             FROM comics c JOIN chapters ch ON ch.id = c.last_read_chapter_id
             JOIN bookmarks b ON b.chapter_id = ch.id JOIN reading_history h ON h.chapter_id = ch.id
             WHERE c.id = 'a'",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        ).unwrap();
        assert_eq!(merged, (3, 3, "2026-01-02".into(), 3, 3, "主本备注\n副本备注".into()));
    }

    #[test]
    fn normalizes_t2s_and_variant_kanji_and_guards_sequels() {
        // Exact Traditional/Simplified + TW/HK variant kanji folding
        let (sim1, _) = same_manga_similarity(
            "在遍地都是喪屍的世界裡唯獨我不被襲擊",
            &[],
            &[],
            Some("cp:zbddsjsdsjlwdwbbxj"),
            "在遍地都是丧尸的世界里唯独我不被袭击",
            &[],
            &[],
            None,
        )
        .expect("should match variant kanji");
        assert!((sim1 - 1.0).abs() < 1e-4);

        // Censored / slightly different translated titles across CopyManga & Manhuagui
        let (sim2, reason2) = same_manga_similarity(
            "被開除的鍊金術師、用成人玩具拯救世界～讓一切魔獸高潮的男人～",
            &[],
            &[],
            None,
            "被开除的链金术师、用玩具拯救世界～让一切魔兽起飞的男人～",
            &[],
            &[],
            Some("mhg:55324"),
        )
        .expect("should match censored translation variant");
        assert!(sim2 >= 0.78, "sim2={sim2}, reason={reason2}");

        // Alias / shared-author cross-site match even with totally different localized titles
        let (sim3, _) = same_manga_similarity(
            "古見同學是溝通魯蛇",
            &["古见同学有交流障碍症".to_string()],
            &["小田智仁".to_string()],
            Some("cp:gujian"),
            "古见同学有交流障碍症",
            &[],
            &["小田智仁".to_string()],
            Some("mhg:20515"),
        )
        .expect("alias match");
        assert!(sim3 >= 0.95);

        // Sequel / spinoff guard MUST reject merging sequels or spinoffs!
        assert!(same_manga_similarity(
            "東京食屍鬼",
            &[],
            &[],
            None,
            "東京食屍鬼re",
            &[],
            &[],
            None
        )
        .is_none());
        assert!(same_manga_similarity(
            "我獨自升級",
            &[],
            &[],
            Some("cp:woduzishenji"),
            "我獨自升級 ：諸神黃昏",
            &[],
            &[],
            None
        )
        .is_none());
        assert!(same_manga_similarity(
            "藍色監獄",
            &["BLUE LOCK".to_string()],
            &["金城宗幸".to_string()],
            Some("mhg:32303"),
            "藍色監獄-凪外傳",
            &[],
            &["金城宗幸".to_string()],
            Some("cp:lsjyzwz"),
        )
        .is_none());

        // Same-site distinct ID guard MUST reject two separate entries on CopyManga
        assert!(same_manga_similarity(
            "連環殺手降臨異世界",
            &[],
            &[],
            Some("cp:yishijieshashou"),
            "連環殺手降臨異世界",
            &[],
            &[],
            Some("cp:lhssjlysjysjdld"),
        )
        .is_none());

        // Unrelated light-novel titles sharing common tropes (`魔王大人`) MUST NOT match
        assert!(same_manga_similarity(
            "打工吧魔王大人",
            &[],
            &[],
            None,
            "重來吧、魔王大人！",
            &[],
            &[],
            None,
        )
        .is_none());
    }

    #[test]
    fn scans_and_executes_safe_deduplication_with_progress_and_chapter_rescue() {
        let tmp = TempDir::new().expect("tempdir");
        let shelf_root = tmp.path().join("shelf");
        fs::create_dir_all(&shelf_root).expect("shelf");
        let mc_path = tmp.path().join("MangaCon.dat");
        let lib_path = shelf_root.join("manga-library.sqlite");

        // Create two duplicate manga directories on disk:
        // 1. CopyManga folder (Traditional): 2 chapters (`第1话`, `第2话`), plus user read progress on ch 2
        let cp_dir = shelf_root.join("入間同學入魔了");
        for ch in ["第1话", "第2话"] {
            let d = cp_dir.join(ch);
            fs::create_dir_all(&d).unwrap();
            let img = image::RgbImage::new(800, 1200);
            img.save(d.join("0001.png")).unwrap();
        }
        // 2. Manhuagui folder (Simplified): 4 chapters (`第2话`, `第3话`, `第4话`, `第5话` — lacks `第1话` which will be rescued!)
        let mhg_dir = shelf_root.join("入间同学入魔了");
        for ch in ["第2话", "第3话", "第4话", "第5话"] {
            let d = mhg_dir.join(ch);
            fs::create_dir_all(&d).unwrap();
            let img = image::RgbImage::new(1000, 1500);
            img.save(d.join("0001.png")).unwrap();
        }

        // Seed MangaCon.dat
        let mc = Connection::open(&mc_path).unwrap();
        mc.execute_batch(
            r#"
            CREATE TABLE mc3_config(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
            CREATE TABLE mc3_mangas(uri TEXT PRIMARY KEY, name TEXT NOT NULL, domain TEXT, groups TEXT, location TEXT NOT NULL, status INTEGER, order_tick INTEGER NOT NULL DEFAULT 0, update_tick INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE mc3_volumes(mid INTEGER NOT NULL, key TEXT NOT NULL, title TEXT NOT NULL, status INTEGER, PRIMARY KEY(mid, key));
            CREATE TABLE mc3_tasks(mu TEXT NOT NULL, domain TEXT, vk TEXT NOT NULL, location TEXT NOT NULL, extra TEXT, errors INTEGER, order_index INTEGER, finished_tick INTEGER);
            CREATE TABLE mc3_badges(category INTEGER NOT NULL, id INTEGER NOT NULL, value INTEGER NOT NULL, PRIMARY KEY(category, id)) WITHOUT ROWID;
            INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (1, 'cp:rujian', '入間同學入魔了', '入間同學入魔了', 2);
            INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (2, 'mhg:23394', '入间同学入魔了', '入间同学入魔了', 2);
            "#,
        )
        .unwrap();
        drop(mc);

        // Seed manga-library.sqlite
        let lib_db = crate::db::LibraryDatabase::open(&lib_path).unwrap();
        lib_db.migrate().unwrap();
        drop(lib_db);
        let lib = Connection::open(&lib_path).unwrap();
        lib.execute(
            "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count, image_count, favorited, last_read_chapter_ordinal, read_progress_page, scan_status) VALUES ('cp:rujian', '入間同學入魔了', '入間同學入魔了', 'cp:rujian', ?1, 2, 2, 1, 2.0, 15, 'matched')",
            params![cp_dir.to_string_lossy().into_owned()],
        )
        .unwrap();
        lib.execute(
            "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count, image_count, favorited, scan_status) VALUES ('mhg:23394', '入间同学入魔了', '入间同学入魔了', 'mhg:23394', ?1, 4, 4, 0, 'matched')",
            params![mhg_dir.to_string_lossy().into_owned()],
        )
        .unwrap();
        lib.execute(
            "INSERT INTO comic_tags(comic_id, tag) VALUES ('cp:rujian', '必看搞笑')",
            [],
        )
        .unwrap();
        for (idx, ch) in ["第1话", "第2话"].iter().enumerate() {
            lib.execute(
                "INSERT INTO chapters(id, comic_id, title, path, ordinal, page_count, special_kind) VALUES (?1, 'cp:rujian', ?2, ?3, ?4, 20, 'regular')",
                params![format!("cp:{ch}"), ch, cp_dir.join(ch).to_string_lossy().into_owned(), (idx + 1) as f64],
            )
            .unwrap();
        }
        for (ord, ch) in [(2.0, "第2话"), (3.0, "第3话"), (4.0, "第4话"), (5.0, "第5话")] {
            lib.execute(
                "INSERT INTO chapters(id, comic_id, title, path, ordinal, page_count, special_kind) VALUES (?1, 'mhg:23394', ?2, ?3, ?4, 20, 'regular')",
                params![format!("mhg:{ch}"), ch, mhg_dir.join(ch).to_string_lossy().into_owned(), ord],
            )
            .unwrap();
        }
        drop(lib);

        let report = scan_duplicate_comics(&mc_path, &lib_path, &shelf_root).expect("scan dups");
        assert_eq!(report.groups.len(), 1);
        let grp = &report.groups[0];
        // `mhg:23394` has 4 chapters (up to 第5话) + 1000x1500 resolution -> MUST win!
        assert_eq!(grp.recommended_winner_id, "mhg:23394");

        let exec_res = execute_deduplicate_comics(
            &mc_path,
            &lib_path,
            &shelf_root,
            ExecuteDeduplicateRequest {
                plans: vec![DeduplicateGroupPlan {
                    group_id: grp.group_id.clone(),
                    winner_comic_id: "mhg:23394".to_string(),
                    loser_comic_ids: vec!["cp:rujian".to_string()],
                    preferred_remote_uri: grp.recommended_remote_uri.clone(),
                }],
                move_loser_folders_to_trash: true,
                merge_missing_chapters: true,
            },
        )
        .expect("exec dedup");

        assert_eq!(exec_res.groups_processed, 1);
        assert_eq!(exec_res.removed_mangacon_entries, 1);
        assert_eq!(exec_res.removed_library_comics, 1);
        assert_eq!(exec_res.moved_folders_to_trash, 1);
        assert_eq!(exec_res.rescued_chapters, 1);
        // Unique `第1话` rescued into Winner folder!
        assert!(mhg_dir.join("第1话").is_dir());
        // Loser folder moved into `.manga-library\dedup-trash`!
        assert!(!cp_dir.exists());
        assert_eq!(count_trashed_folders(&resolve_dedup_trash_dir(&shelf_root)), 1);

        // Winner inherited `favorited = 1`, tag `必看搞笑`, and reading progress ordinal `2.0`!
        let lib_after = Connection::open(&lib_path).unwrap();
        let (fav, read_ord): (i64, Option<f64>) = lib_after
            .query_row(
                "SELECT favorited, last_read_chapter_ordinal FROM comics WHERE id = 'mhg:23394'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(fav, 1);
        assert_eq!(read_ord, Some(2.0));
        let tag_cnt: i64 = lib_after
            .query_row(
                "SELECT COUNT(*) FROM comic_tags WHERE comic_id = 'mhg:23394' AND tag = '必看搞笑'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tag_cnt, 1);
    }

    #[test]
    fn matches_inline_bracket_subtitles_while_blocking_daily_and_colon_spinoffs() {
        // Inline `【...】` in main title + differing `~...~` subtitles MUST match
        let (sim_parry, _) = same_manga_similarity(
            "我要【招架】一切~逆向誤解的世界最強想成為冒險者~",
            &[],
            &[],
            Some("cp:woyaozhaojiayiqie"),
            "我要【招架】一切～没有自知之明的世界最强想成为冒险者～",
            &[],
            &[],
            Some("mhg:39112"),
        )
        .expect("inline bracket title with subtitles should match");
        assert!(sim_parry >= 0.90);

        // Daily-life 4-koma spinoff (`的日常`) MUST NOT merge with main series
        assert!(same_manga_similarity(
            "異世界悠閑農家",
            &[],
            &[],
            Some("cp:yishijieyouxiannongjia"),
            "異世界悠閒農家的日常",
            &[],
            &[],
            None,
        )
        .is_none());

        // Two entries that BOTH end with `的日常` MUST still match
        let (sim_daily, _) = same_manga_similarity(
            "男子高中生的日常",
            &[],
            &[],
            Some("cp:dknichijou"),
            "男子高中生的日常",
            &[],
            &[],
            Some("mhg:1234"),
        )
        .expect("same daily-life series across sites should match");
        assert!((sim_daily - 1.0).abs() < 1e-4);

        // Bare base title vs colon-subtitle spinoff MUST NOT merge
        assert!(same_manga_similarity(
            "哥布林殺手",
            &[],
            &[],
            Some("cp:gebulinshashou"),
            "哥布林杀手：人生的一日",
            &[],
            &[],
            None,
        )
        .is_none());
        assert!(same_manga_similarity(
            "哥布林殺手",
            &[],
            &[],
            Some("cp:gebulinshashou"),
            "哥布林杀手：崭新的某一天",
            &[],
            &[],
            None,
        )
        .is_none());
    }

    #[test]
    fn never_picks_off_disk_ghost_over_local_folder_and_reconciles_ghost_cleanly() {
        let tmp = TempDir::new().expect("tempdir");
        let shelf_root = tmp.path().join("shelf");
        fs::create_dir_all(&shelf_root).expect("shelf");
        let mc_path = tmp.path().join("MangaCon.dat");
        let lib_path = shelf_root.join("manga-library.sqlite");

        // Local folder has 14 chapters on disk (`异世界悠闲农家`)
        let local_dir = shelf_root.join("异世界悠闲农家");
        for idx in 1..=14 {
            let d = local_dir.join(format!("第{idx}话"));
            fs::create_dir_all(&d).unwrap();
            let img = image::RgbImage::new(900, 1300);
            img.save(d.join("0001.png")).unwrap();
        }

        // Ghost `mc3_mangas` entry (`異世界悠閑農家`, `on_disk = false`) has 218 remote volume titles!
        let mc = Connection::open(&mc_path).unwrap();
        mc.execute_batch(
            r#"
            CREATE TABLE mc3_config(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
            CREATE TABLE mc3_mangas(uri TEXT PRIMARY KEY, name TEXT NOT NULL, domain TEXT, groups TEXT, location TEXT NOT NULL, status INTEGER, order_tick INTEGER NOT NULL DEFAULT 0, update_tick INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE mc3_volumes(mid INTEGER NOT NULL, key TEXT NOT NULL, title TEXT NOT NULL, status INTEGER, PRIMARY KEY(mid, key));
            CREATE TABLE mc3_tasks(mu TEXT NOT NULL, domain TEXT, vk TEXT NOT NULL, location TEXT NOT NULL, extra TEXT, errors INTEGER, order_index INTEGER, finished_tick INTEGER);
            CREATE TABLE mc3_badges(category INTEGER NOT NULL, id INTEGER NOT NULL, value INTEGER NOT NULL, PRIMARY KEY(category, id)) WITHOUT ROWID;
            INSERT INTO mc3_mangas(rowid, uri, name, location, status) VALUES (1, 'cp:yishijieyouxiannongjia', '異世界悠閑農家', '異世界悠閑農家', 2);
            "#,
        )
        .unwrap();
        for idx in 1..=218 {
            mc.execute(
                "INSERT INTO mc3_volumes(mid, key, title, status) VALUES (1, ?1, ?2, 2)",
                params![format!("v{idx}"), format!("第{idx}话")],
            )
            .unwrap();
        }
        drop(mc);

        let lib_db = crate::db::LibraryDatabase::open(&lib_path).unwrap();
        lib_db.migrate().unwrap();
        drop(lib_db);
        let lib = Connection::open(&lib_path).unwrap();
        // On-disk unlinked folder row
        lib.execute(
            "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count, image_count, scan_status) VALUES ('local:nongjia', '异世界悠闲农家', '异世界悠闲农家', 'local:nongjia', ?1, 14, 14, 'matched')",
            params![local_dir.to_string_lossy().into_owned()],
        )
        .unwrap();
        // Also an orphan `'missing'` row from the old deleted folder!
        lib.execute(
            "INSERT INTO comics(id, name, location, source_uri, chapter_count, image_count, scan_status) VALUES ('cp:yishijieyouxiannongjia', '異世界悠閑農家', '異世界悠閑農家', 'cp:yishijieyouxiannongjia', 0, 0, 'missing')",
            [],
        )
        .unwrap();
        for idx in 1..=14 {
            let ch = format!("第{idx}话");
            lib.execute(
                "INSERT INTO chapters(id, comic_id, title, path, ordinal, page_count, special_kind) VALUES (?1, 'local:nongjia', ?2, ?3, ?4, 1, 'regular')",
                params![format!("local:{idx}"), ch, local_dir.join(&ch).to_string_lossy().into_owned(), idx as f64],
            )
            .unwrap();
        }
        drop(lib);

        let report = scan_duplicate_comics(&mc_path, &lib_path, &shelf_root).expect("scan");
        assert_eq!(report.groups.len(), 1);
        let grp = &report.groups[0];
        // CRITICAL: On-disk `local:nongjia` MUST win over `!on_disk` `mc_only:cp:yishijieyouxiannongjia`!
        assert_eq!(grp.recommended_winner_id, "local:nongjia");
        assert_eq!(
            grp.recommended_remote_uri.as_deref(),
            Some("cp:yishijieyouxiannongjia")
        );

        let exec_res = execute_deduplicate_comics(
            &mc_path,
            &lib_path,
            &shelf_root,
            ExecuteDeduplicateRequest {
                plans: vec![DeduplicateGroupPlan {
                    group_id: grp.group_id.clone(),
                    winner_comic_id: grp.recommended_winner_id.clone(),
                    loser_comic_ids: vec!["mc_only:cp:yishijieyouxiannongjia".to_string()],
                    preferred_remote_uri: grp.recommended_remote_uri.clone(),
                }],
                move_loser_folders_to_trash: true,
                merge_missing_chapters: true,
            },
        )
        .expect("exec");

        assert_eq!(exec_res.groups_processed, 1);
        assert!(exec_res.rebound_winners >= 1);
        assert_eq!(exec_res.removed_library_comics, 1); // orphan 'missing' row deleted!

        // Re-scanning MUST now find 0 duplicate groups because `mc3_mangas` was rebound to `异世界悠闲农家`!
        let report_after =
            scan_duplicate_comics(&mc_path, &lib_path, &shelf_root).expect("scan after");
        assert_eq!(report_after.groups.len(), 0);
    }

    #[test]
    fn scan_duplicate_comics_uses_alias_buckets_and_blocks_same_site_bridge_union() {
        let temp = tempfile::tempdir().expect("tempdir");
        let shelf = temp.path().join("shelf");
        let mc_path = temp.path().join("MangaCon.dat");
        let lib_path = temp.path().join("manga-library.sqlite");

        let dir_a = shelf.join("葬送的芙莉莲");
        let dir_b = shelf.join("Frieren");
        let dir_bridge = shelf.join("孤独摇滚_桥");
        let dir_cp1 = shelf.join("孤独摇滚_A");
        let dir_cp2 = shelf.join("孤独摇滚_B");
        for d in [&dir_a, &dir_b, &dir_bridge, &dir_cp1, &dir_cp2] {
            let ch = d.join("第01话");
            fs::create_dir_all(&ch).expect("mkdir");
            fs::write(ch.join("001.jpg"), b"\xFF\xD8\xFF\xE0fake").expect("img");
        }

        let lib_db = crate::db::LibraryDatabase::open(&lib_path).expect("lib open");
        lib_db.migrate().expect("migrate");

        let mut ca = crate::domain::Comic::from_local_directory("葬送的芙莉莲", dir_a.clone());
        ca.source_uri = Some("cp:frieren".into());
        let mut cb = crate::domain::Comic::from_local_directory("Frieren", dir_b.clone());
        cb.source_uri = Some("mhg:55555".into());

        // Same-site distinct IDs with an unlinked bridge sharing identical title
        let mut c_cp1 = crate::domain::Comic::from_local_directory("孤独摇滚", dir_cp1.clone());
        c_cp1.source_uri = Some("cp:bocchi_1".into());
        let c_bridge = crate::domain::Comic::from_local_directory("孤独摇滚", dir_bridge.clone());
        let mut c_cp2 = crate::domain::Comic::from_local_directory("孤独摇滚", dir_cp2.clone());
        c_cp2.source_uri = Some("cp:bocchi_2".into());

        for c in [&ca, &cb, &c_cp1, &c_bridge, &c_cp2] {
            lib_db.upsert_comic(c).expect("upsert");
        }
        drop(lib_db);

        // Seed remote_bind_cache alias on `cb` (`Frieren` -> alias `葬送的芙莉莲`)
        let lib_conn = Connection::open(&lib_path).expect("open lib raw");
        crate::mangacon::batch_bind::ensure_remote_bind_cache_table(&lib_conn)
            .expect("bind cache table");
        let cand = RemoteBindCandidate {
            uri: "mhg:55555".into(),
            source_key: "mhg".into(),
            source_label: "漫画柜".into(),
            name: "葬送的芙莉莲".into(),
            aliases: vec!["Frieren".into()],
            authors: vec![],
            finished: Some(false),
            total_chapters: 100,
            regular_chapter_count: 100,
            tankobon_count: 0,
            max_regular_ordinal: Some(100.0),
            latest_chapter: Some("第100话".into()),
            cover_url: None,
            similarity: 0.99,
            quality_tier_note: String::new(),
            score: 100.0,
        };
        let cand_json = serde_json::to_string(&cand).expect("json");
        lib_conn
            .execute(
                "INSERT INTO remote_bind_cache (comic_id, location, scan_state, mhg_candidate_json) VALUES (?1, ?2, 'matched', ?3)",
                params![cb.id, cb.location, cand_json],
            )
            .expect("insert cache");
        drop(lib_conn);

        let _mc_conn = crate::mangacon::database::open_mangacon_write(&mc_path).expect("mc");
        let report = scan_duplicate_comics(&mc_path, &lib_path, &shelf).expect("scan dup");

        // `葬送的芙莉莲` and `Frieren` MUST be recalled via alias inverted bucket and grouped!
        assert!(
            report.groups.iter().any(|g| {
                g.members.iter().any(|m| m.comic_id == ca.id)
                    && g.members.iter().any(|m| m.comic_id == cb.id)
            }),
            "alias bucket must recall cross-language duplicate group: {:?}",
            report.groups
        );

        // Same-site distinct URIs `cp:bocchi_1` and `cp:bocchi_2` MUST NEVER land in the same group
        assert!(
            !report.groups.iter().any(|g| {
                g.members.iter().any(|m| m.source_uri.as_deref() == Some("cp:bocchi_1"))
                    && g.members.iter().any(|m| m.source_uri.as_deref() == Some("cp:bocchi_2"))
            }),
            "Union-Find component URI guard must block same-site bridge merge"
        );
    }

    #[test]
    fn unified_single_db_deduplicate_commits_both_sides_in_one_transaction() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let shelf = tmp.path().join("dedup_unified_shelf");
        let win_dir = shelf.join("统一去重测试A");
        let lose_dir = shelf.join("统一去重测试B");
        fs::create_dir_all(win_dir.join("第02话")).unwrap();
        fs::create_dir_all(lose_dir.join("第01话")).unwrap();
        image::RgbImage::new(1000, 1400)
            .save(win_dir.join("第02话").join("001.png"))
            .unwrap();
        image::RgbImage::new(600, 900)
            .save(lose_dir.join("第01话").join("001.png"))
            .unwrap();

        let unified_db = shelf.join("manga-library.sqlite");
        let db = crate::db::LibraryDatabase::open(&unified_db).unwrap();
        db.migrate().unwrap();
        {
            let conn = db.connection();
            conn.execute(
                "INSERT INTO mc3_config(key, value) VALUES ('download_folder', ?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![shelf.to_string_lossy().to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO mc3_mangas(uri, name, location, status) VALUES ('mhg:win1', '统一去重测试', '统一去重测试A', 2)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO mc3_mangas(uri, name, location, status) VALUES ('cp:lose1', '统一去重测试', '统一去重测试B', 2)",
                [],
            )
            .unwrap();
            let lose_mid: i64 = conn
                .query_row("SELECT rowid FROM mc3_mangas WHERE uri = 'cp:lose1'", [], |r| r.get(0))
                .unwrap();
            conn.execute(
                "INSERT INTO mc3_volumes(mid, key, title, status) VALUES (?1, 'k1', '第01话', 1)",
                params![lose_mid],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO mc3_tasks(mu, vk, location, order_index) VALUES ('cp:lose1', 'k1', '统一去重测试B\\第01话', 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO comics(id, name, location, local_path, source_uri, favorited, scan_status, image_count, chapter_count) VALUES ('mhg:win1', '统一去重测试', '统一去重测试A', ?1, 'mhg:win1', 0, 'matched', 1, 1)",
                params![win_dir.to_string_lossy().to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO chapters(id, comic_id, title, path, ordinal, page_count, special_kind) VALUES ('win-ch2', 'mhg:win1', '第02话', ?1, 2.0, 10, 'regular')",
                params![win_dir.join("第02话").to_string_lossy().to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO comics(id, name, location, local_path, source_uri, favorited, scan_status, image_count, chapter_count, last_read_chapter_ordinal, read_progress_page) VALUES ('cp:lose1', '统一去重测试', '统一去重测试B', ?1, 'cp:lose1', 1, 'matched', 1, 1, 2.0, 5)",
                params![lose_dir.to_string_lossy().to_string()],
            )
            .unwrap();
        }
        drop(db);

        let build_req = || ExecuteDeduplicateRequest {
            plans: vec![DeduplicateGroupPlan {
                group_id: "grp-unified".to_string(),
                winner_comic_id: "mhg:win1".to_string(),
                loser_comic_ids: vec!["cp:lose1".to_string()],
                preferred_remote_uri: Some("mhg:win1".to_string()),
            }],
            move_loser_folders_to_trash: true,
            merge_missing_chapters: true,
        };

        // 1. Trigger failure on `DELETE FROM comics` must roll back `mc3_*` deletions AND keep loser folder intact
        {
            let conn = Connection::open(&unified_db).unwrap();
            conn.execute_batch(
                r#"
                CREATE TRIGGER fail_dedup_delete
                BEFORE DELETE ON comics
                BEGIN
                    SELECT RAISE(ABORT, 'simulated dedup delete failure');
                END;
                "#,
            )
            .unwrap();
        }
        let err = execute_deduplicate_comics(&unified_db, &unified_db, &shelf, build_req())
            .expect_err("trigger failure must abort unified dedup");
        assert!(err.to_string().contains("simulated dedup delete failure"));
        assert!(lose_dir.is_dir(), "loser folder must NOT move to trash on rollback");
        assert!(lose_dir.join("第01话/001.png").is_file());
        assert!(!win_dir.join("第01话").exists());
        assert_eq!(fs::read_dir(&win_dir).unwrap().count(), 1);
        {
            let conn = Connection::open(&unified_db).unwrap();
            let loser_mc: i64 = conn
                .query_row("SELECT COUNT(*) FROM mc3_mangas WHERE uri = 'cp:lose1'", [], |r| r.get(0))
                .unwrap();
            let loser_tasks: i64 = conn
                .query_row("SELECT COUNT(*) FROM mc3_tasks WHERE mu = 'cp:lose1'", [], |r| r.get(0))
                .unwrap();
            let loser_comics: i64 = conn
                .query_row("SELECT COUNT(*) FROM comics WHERE id = 'cp:lose1'", [], |r| r.get(0))
                .unwrap();
            assert_eq!((loser_comics, loser_mc, loser_tasks), (1, 1, 1));
            conn.execute_batch("DROP TRIGGER fail_dedup_delete;").unwrap();
        }

        // 2. Drop trigger -> unified dedup commits BOTH comics and mc3_* atomically
        let res = execute_deduplicate_comics(&unified_db, &unified_db, &shelf, build_req())
            .expect("unified dedup");

        assert_eq!(res.groups_processed, 1);
        assert_eq!(res.removed_library_comics, 1);
        assert_eq!(res.removed_mangacon_entries, 1);
        assert!(win_dir.join("第01话").is_dir());
        assert!(!lose_dir.exists());

        let conn = Connection::open(&unified_db).unwrap();
        let loser_comics: i64 = conn
            .query_row("SELECT COUNT(*) FROM comics WHERE id = 'cp:lose1'", [], |r| r.get(0))
            .unwrap();
        let loser_mc: i64 = conn
            .query_row("SELECT COUNT(*) FROM mc3_mangas WHERE uri = 'cp:lose1'", [], |r| r.get(0))
            .unwrap();
        let loser_tasks: i64 = conn
            .query_row("SELECT COUNT(*) FROM mc3_tasks WHERE mu = 'cp:lose1'", [], |r| r.get(0))
            .unwrap();
        let (win_fav, win_ord): (i64, Option<f64>) = conn
            .query_row(
                "SELECT favorited, last_read_chapter_ordinal FROM comics WHERE id = 'mhg:win1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((loser_comics, loser_mc, loser_tasks), (0, 0, 0));
        assert_eq!(win_fav, 1);
        assert_eq!(win_ord, Some(2.0));
    }

    #[test]
    fn dedup_samples_cbz_resolution_and_rescues_unique_cbz_chapters_and_handles_short_titles() {
        let tmp = TempDir::new().unwrap();
        let shelf = tmp.path().join("shelf");
        let win_dir = shelf.join("测试CBZ胜者");
        let lose_dir = shelf.join("测试CBZ败者");
        fs::create_dir_all(&win_dir).unwrap();
        fs::create_dir_all(&lose_dir).unwrap();

        let make_png = |w: u32, h: u32| -> Vec<u8> {
            let mut out = Vec::new();
            let img = image::RgbaImage::from_pixel(w, h, image::Rgba([50, 100, 150, 255]));
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                .unwrap();
            out
        };
        let hi_png = make_png(1500, 2100);
        let lo_png = make_png(800, 1120);

        // Winner has 第01话.cbz (1500px), Loser has 第01话.cbz (800px) + unique 第02话.cbz!
        crate::mangacon::chapter_units::write_test_zip_archive(
            &win_dir.join("第01话.cbz"),
            &[("0001.png", &hi_png)],
        );
        crate::mangacon::chapter_units::write_test_zip_archive(
            &lose_dir.join("第01话.cbz"),
            &[("0001.png", &lo_png)],
        );
        crate::mangacon::chapter_units::write_test_zip_archive(
            &lose_dir.join("第02话.cbz"),
            &[("0001.png", &lo_png)],
        );

        let win_q = sample_local_comic_image_quality(&win_dir);
        let lose_q = sample_local_comic_image_quality(&lose_dir);
        assert_eq!(win_q.avg_width, 1500);
        assert_eq!(lose_q.avg_width, 800);
        assert_eq!(win_q.format.as_deref(), Some("PNG"));

        let unified_db = shelf.join("manga-library.sqlite");
        let db = crate::db::LibraryDatabase::open(&unified_db).unwrap();
        db.migrate().unwrap();
        db.connection()
            .execute(
                "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count, image_count, scan_status) VALUES ('cp:cbz_win', '棋魂', '测试CBZ胜者', 'cp:cbz_win', ?1, 1, 1, 'matched')",
                params![win_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
        db.connection()
            .execute(
                "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count, image_count, scan_status) VALUES ('mhg:cbz_lose', '棋魂 (台版)', '测试CBZ败者', 'mhg:cbz_lose', ?1, 2, 2, 'matched')",
                params![lose_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
        drop(db);

        // Scan detects the 2-char short title duplicate group (`棋魂` vs `棋魂 (台版)`)
        let scan = scan_duplicate_comics(&unified_db, &unified_db, &shelf).expect("scan cbz dup");
        assert_eq!(scan.groups.len(), 1);
        let group = &scan.groups[0];
        assert!(group.members.iter().any(|m| m.sampled_width == 1500));
        assert!(group.members.iter().any(|m| m.sampled_width == 800));

        // Execute dedup: winner keeps its own 第01话.cbz AND rescues loser's unique 第02话.cbz!
        let exec = execute_deduplicate_comics(
            &unified_db,
            &unified_db,
            &shelf,
            ExecuteDeduplicateRequest {
                plans: vec![DeduplicateGroupPlan {
                    group_id: group.group_id.clone(),
                    winner_comic_id: "cp:cbz_win".to_string(),
                    loser_comic_ids: vec!["mhg:cbz_lose".to_string()],
                    preferred_remote_uri: Some("cp:cbz_win".to_string()),
                }],
                move_loser_folders_to_trash: true,
                merge_missing_chapters: true,
            },
        )
        .expect("exec cbz dedup");

        assert!(exec.trash_move_errors.is_empty(), "{:?}", exec.trash_move_errors);
        assert_eq!(exec.rescued_chapters, 1);
        assert!(win_dir.join("第01话.cbz").is_file());
        assert!(
            win_dir.join("第02话.cbz").is_file(),
            "loser unique .cbz chapter must be rescued into winner directory"
        );
        assert!(!lose_dir.exists());
    }

    #[test]
    fn dedup_bind_trashes_extra_root_loser_into_same_root_dedup_trash() {
        let tmp = tempfile::tempdir().unwrap();
        let main_shelf = tmp.path().join("main_shelf");
        let extra_root = tmp.path().join("extra_drive_root");
        let unified_db = main_shelf.join(".manga-library").join("manga-library.sqlite");
        fs::create_dir_all(unified_db.parent().unwrap()).unwrap();

        let win_dir = main_shelf.join("跨根胜者漫");
        let lose_dir = extra_root.join("外盘重复漫");
        fs::create_dir_all(&win_dir).unwrap();
        fs::create_dir_all(&lose_dir).unwrap();

        let make_png = |w: u32, h: u32| -> Vec<u8> {
            let mut out = Vec::new();
            let img = image::RgbaImage::from_pixel(w, h, image::Rgba([50, 100, 150, 255]));
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                .unwrap();
            out
        };
        crate::mangacon::chapter_units::write_test_zip_archive(
            &win_dir.join("第01话.cbz"),
            &[("001.png", &make_png(1400, 2000))],
        );
        crate::mangacon::chapter_units::write_test_zip_archive(
            &lose_dir.join("第01话.cbz"),
            &[("001.png", &make_png(800, 1200))],
        );

        let db = crate::db::LibraryDatabase::open(&unified_db).unwrap();
        db.migrate().unwrap();
        db.connection()
            .execute(
                "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count, image_count, scan_status) VALUES ('cp:cross_win', '跨根测试漫', '跨根胜者漫', 'cp:cross_win', ?1, 1, 1, 'matched')",
                params![win_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
        db.connection()
            .execute(
                "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count, image_count, scan_status) VALUES ('mhg:cross_lose', '跨根测试漫', '外盘重复漫', 'mhg:cross_lose', ?1, 1, 1, 'matched')",
                params![lose_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
        drop(db);

        crate::mangacon::worker_state::set_active_extra_bookshelf_roots(std::slice::from_ref(
            &extra_root,
        ));
        let exec = execute_deduplicate_comics(
            &unified_db,
            &unified_db,
            &main_shelf,
            ExecuteDeduplicateRequest {
                plans: vec![DeduplicateGroupPlan {
                    group_id: "g_cross".to_string(),
                    winner_comic_id: "cp:cross_win".to_string(),
                    loser_comic_ids: vec!["mhg:cross_lose".to_string()],
                    preferred_remote_uri: Some("cp:cross_win".to_string()),
                }],
                move_loser_folders_to_trash: true,
                merge_missing_chapters: false,
            },
        )
        .expect("exec cross-root dedup");
        crate::mangacon::worker_state::set_active_extra_bookshelf_roots(&[]);

        assert_eq!(exec.moved_folders_to_trash, 1);
        assert!(
            exec.trash_move_errors.is_empty(),
            "unexpected trash move errors: {:?}",
            exec.trash_move_errors
        );
        assert!(!lose_dir.exists());
        assert!(
            extra_root
                .join(".manga-library")
                .join("dedup-trash")
                .join("外盘重复漫")
                .is_dir(),
            "extra_root loser must be moved into same-root `.manga-library/dedup-trash` to guarantee same-volume atomic rename"
        );
        assert!(
            !main_shelf
                .join(".manga-library")
                .join("dedup-trash")
                .join("外盘重复漫")
                .exists()
        );
    }
}
