use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const RECYCLE_BIN_UNAVAILABLE_PREFIX: &str = "RECYCLE_BIN_UNAVAILABLE:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanStatus {
    Pending,
    Missing,
    Matched,
    Imported,
    Error,
}

impl ScanStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Missing => "missing",
            Self::Matched => "matched",
            Self::Imported => "imported",
            Self::Error => "error",
        }
    }

    pub fn from_db_value(value: &str) -> Self {
        match value {
            "missing" => Self::Missing,
            "matched" => Self::Matched,
            "imported" => Self::Imported,
            "error" => Self::Error,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SeriesStatus {
    Ongoing,
    Completed,
}

impl SeriesStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ongoing => "ongoing",
            Self::Completed => "completed",
        }
    }

    pub fn from_db_value(value: &str) -> Option<Self> {
        match value.trim() {
            "ongoing" => Some(Self::Ongoing),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChapterKind {
    Regular,
    Volume,
    MachineTranslation,
    Other,
}

impl ChapterKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Volume => "volume",
            Self::MachineTranslation => "machine_translation",
            Self::Other => "other",
        }
    }

    pub fn from_db_value(value: &str) -> Self {
        match value {
            "regular" => Self::Regular,
            "volume" => Self::Volume,
            "machine_translation" => Self::MachineTranslation,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ReadingDirection {
    #[default]
    Ltr,
    Rtl,
}

impl ReadingDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
        }
    }

    pub fn from_db_value(value: &str) -> Self {
        match value {
            "rtl" => Self::Rtl,
            _ => Self::Ltr,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum FitMode {
    Width,
    Height,
    #[default]
    Contain,
    Original,
}

impl FitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Width => "width",
            Self::Height => "height",
            Self::Contain => "contain",
            Self::Original => "original",
        }
    }

    pub fn from_db_value(value: &str) -> Self {
        match value {
            "width" => Self::Width,
            "height" => Self::Height,
            "original" => Self::Original,
            _ => Self::Contain,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ReadMode {
    #[default]
    Page,
    Scroll,
    Spread,
}

impl ReadMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Scroll => "scroll",
            Self::Spread => "spread",
        }
    }

    pub fn from_db_value(value: &str) -> Self {
        match value {
            "scroll" => Self::Scroll,
            "spread" => Self::Spread,
            _ => Self::Page,
        }
    }
}

fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comic {
    pub id: String,
    pub name: String,
    pub location: String,
    pub author: Option<String>,
    pub tags: Vec<String>,
    pub local_path: Option<PathBuf>,
    pub cover_path: Option<PathBuf>,
    pub chapter_count: usize,
    pub image_count: usize,
    pub latest_chapter_title: Option<String>,
    pub read_progress_page: u32,
    pub last_read_chapter_id: Option<String>,
    pub last_read_chapter_title: Option<String>,
    pub last_read_at: Option<String>,
    pub last_read_chapter_ordinal: Option<f32>,
    pub last_read_chapter_pages: u32,
    pub scan_status: ScanStatus,
    pub favorited: bool,
    pub reading_direction: ReadingDirection,
    pub fit_mode: FitMode,
    pub read_mode: ReadMode,
    #[serde(default)]
    pub spread_offset: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_width: Option<u32>,
    #[serde(default)]
    pub prefs_customized: bool,
    #[serde(default)]
    pub shelf_updated_at: Option<String>,
    #[serde(default)]
    pub shelf_update_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_status: Option<SeriesStatus>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub bookmark_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collection_ids: Vec<String>,
}

impl Comic {
    pub fn from_local_directory(title: impl Into<String>, directory: PathBuf) -> Self {
        let title = title.into();
        let id = local_comic_id(&directory);
        Self {
            id,
            name: title.clone(),
            location: title,
            author: None,
            tags: Vec::new(),
            local_path: Some(directory),
            cover_path: None,
            chapter_count: 0,
            image_count: 0,
            latest_chapter_title: None,
            read_progress_page: 0,
            last_read_chapter_id: None,
            last_read_chapter_title: None,
            last_read_at: None,
            last_read_chapter_ordinal: None,
            last_read_chapter_pages: 0,
            scan_status: ScanStatus::Matched,
            favorited: false,
            reading_direction: ReadingDirection::Ltr,
            fit_mode: FitMode::Contain,
            read_mode: ReadMode::Page,
            spread_offset: false,
            image_filter: None,
            scroll_width: None,
            prefs_customized: false,
            shelf_updated_at: None,
            shelf_update_note: None,
            source_uri: None,
            series_status: None,
            bookmark_count: 0,
            collection_ids: Vec::new(),
        }
    }

    pub fn title(&self) -> &str {
        if self.name.is_empty() {
            &self.location
        } else {
            &self.name
        }
    }
}

pub fn local_comic_id(path: &Path) -> String {
    let normalized = normalize_path_key(path);
    format!("local:{normalized}")
}

pub fn strip_windows_verbatim_prefix(raw: &str) -> String {
    if let Some(rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
        .or_else(|| raw.strip_prefix("//?/UNC/"))
        .or_else(|| raw.strip_prefix("//?/unc/"))
    {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
    {
        return rest.to_string();
    }
    raw.to_string()
}

pub fn strip_windows_verbatim_path(path: &Path) -> PathBuf {
    PathBuf::from(strip_windows_verbatim_prefix(&path.to_string_lossy()))
}

pub fn normalize_path_key(path: &Path) -> String {
    strip_windows_verbatim_prefix(&path.to_string_lossy())
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

pub fn same_path(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        normalize_path_key(left) == normalize_path_key(right)
    } else {
        left == right
    }
}

pub fn path_is_under(child: &Path, parent: &Path) -> bool {
    let child_key = normalize_path_key(child);
    let parent_key = normalize_path_key(parent);
    if child_key.is_empty() || parent_key.is_empty() {
        return false;
    }
    child_key == parent_key || child_key.starts_with(&format!("{parent_key}/"))
}

pub fn chapter_title_from_id(comic_id: &str, chapter_id: Option<&str>) -> Option<String> {
    let chapter_id = chapter_id?;
    let prefix = format!("{comic_id}::");
    chapter_id
        .strip_prefix(&prefix)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    pub id: String,
    pub comic_id: String,
    pub title: String,
    pub path: PathBuf,
    pub ordinal: Option<f32>,
    pub page_count: usize,
    pub read_progress_page: u32,
    pub special_kind: ChapterKind,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub is_updated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalManga {
    pub title: String,
    pub directory: PathBuf,
    pub chapter_count: usize,
    pub image_count: usize,
    #[serde(default)]
    pub cheap_signature: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanLibraryResult {
    pub scanned: usize,
    pub added: usize,
    pub updated: usize,
    #[serde(default)]
    pub unchanged: usize,
    pub missing: usize,
    #[serde(default)]
    pub failed: usize,
    #[serde(default)]
    pub failed_items: Vec<ScanFailure>,
    pub database_path: String,
    pub bookshelf_root: String,
    pub comics: Vec<Comic>,
    #[serde(default)]
    pub baseline_completed: bool,
    #[serde(default)]
    pub established_baseline: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanFailure {
    pub title: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub scanned: usize,
    pub total: usize,
    pub current_title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractProgress {
    pub current: usize,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStats {
    pub bytes: u64,
    pub folders: usize,
    pub freed_bytes: u64,
    #[serde(default)]
    pub extract_bytes: u64,
    #[serde(default)]
    pub page_thumbs_bytes: u64,
    #[serde(default)]
    pub remote_covers_bytes: u64,
    #[serde(default)]
    pub dedup_trash_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseStorageStats {
    pub file_bytes: u64,
    pub free_bytes: u64,
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteLibraryComicResult {
    pub deleted_disk_files: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_disk_path: Option<String>,
    pub removed_mangacon_entries: usize,
    pub cancelled_tasks: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadLibraryResult {
    pub database_path: String,
    pub bookshelf_root: String,
    pub comics: Vec<Comic>,
    #[serde(default)]
    pub baseline_completed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageBookmark {
    pub id: i64,
    pub comic_id: String,
    pub chapter_id: String,
    pub chapter_title: String,
    pub page_index: u32,
    pub note: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComicCollection {
    pub id: String,
    pub name: String,
    pub sort_order: i64,
    pub comic_count: usize,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterPageMeta {
    pub src: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackCbzReport {
    pub packed_comics: usize,
    pub packed_chapters: usize,
    pub skipped_active_chapters: usize,
    #[serde(default)]
    pub skipped_mixed_chapters: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingHistoryEntry {
    pub id: i64,
    pub comic_id: String,
    pub comic_name: String,
    #[serde(default)]
    pub cover_path: Option<String>,
    pub chapter_id: String,
    pub chapter_title: String,
    pub page_index: u32,
    pub total_pages: u32,
    pub read_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorStatEntry {
    pub author: String,
    pub comic_count: usize,
    pub read_comic_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagStatEntry {
    pub tag: String,
    pub comic_count: usize,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryDelta {
    #[serde(default)]
    pub failed_items: Vec<ScanFailure>,
    pub upserted: Vec<Comic>,
    pub deleted_ids: Vec<String>,
    pub scanned: usize,
    pub updated: usize,
    pub missing: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanServerConfig {
    pub enabled: bool,
    pub port: u16,
    pub pin: Option<String>,
    pub allow_progress_sync: bool,
}

impl Default for LanServerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 18765,
            pin: None,
            allow_progress_sync: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanServerStatus {
    pub running: bool,
    #[serde(default)]
    pub waiting_for_library: bool,
    pub port: u16,
    pub pin_enabled: bool,
    pub pin: Option<String>,
    pub allow_progress_sync: bool,
    pub urls: Vec<String>,
    pub opds_urls: Vec<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebpSlimProgress {
    pub current: usize,
    pub total: usize,
    pub comic_title: String,
    pub chapter_title: String,
    pub saved_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebpSlimReport {
    pub converted_chapters: usize,
    #[serde(default)]
    pub skipped_mixed_chapters: usize,
    pub skipped_chapters: usize,
    pub failed_chapters: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub saved_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyReadBucket {
    pub date: String,
    pub chapters_touched: usize,
    pub pages_read: usize,
    #[serde(default)]
    pub reading_seconds: u64,
}

pub type DailyReadingPoint = DailyReadBucket;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingInsights {
    pub total_comics: usize,
    pub completed_comics: usize,
    pub reading_comics: usize,
    pub unread_comics: usize,
    pub favorited_comics: usize,
    pub total_chapters: usize,
    pub read_chapters: usize,
    pub total_bookmarks: usize,
    #[serde(default)]
    pub total_reading_seconds: u64,
    #[serde(default)]
    pub week_reading_seconds: u64,
    #[serde(default)]
    pub month_reading_seconds: u64,
    pub recent_history: Vec<ReadingHistoryEntry>,
    pub top_authors: Vec<AuthorStatEntry>,
    pub top_tags: Vec<TagStatEntry>,
    pub daily_activity: Vec<DailyReadBucket>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryBackupExportReport {
    pub file_path: String,
    pub comic_count: usize,
    pub collection_count: usize,
    pub bookmark_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryBackupImportReport {
    pub restored_comics: usize,
    pub restored_collections: usize,
    pub restored_bookmarks: usize,
    #[serde(default)]
    pub skipped_chapter_records: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_comic_id_normalizes_windows_paths() {
        let left = local_comic_id(Path::new(r"E:\书架\孤独摇滚"));
        let right = local_comic_id(Path::new(r"e:/书架/孤独摇滚/"));
        let verbatim = local_comic_id(Path::new(r"\\?\E:\书架\孤独摇滚\"));
        assert_eq!(left, right);
        assert_eq!(left, verbatim);
        assert!(left.starts_with("local:"));

        assert_eq!(
            normalize_path_key(Path::new(r"\\?\UNC\NasServer\Manga\孤独摇滚\")),
            normalize_path_key(Path::new(r"\\nasserver\manga\孤独摇滚"))
        );
        assert_eq!(
            normalize_path_key(Path::new(r"\\?\UNC\NasServer\Manga\孤独摇滚")),
            "//nasserver/manga/孤独摇滚"
        );
        assert_eq!(
            normalize_path_key(Path::new(r"\\?\D:\Books\Test")),
            "d:/books/test"
        );
    }

    #[test]
    fn comic_serializes_with_frontend_friendly_field_names() {
        let comic =
            Comic::from_local_directory("若世界處於黑夜", PathBuf::from(r"E:\书架\若世界處於黑夜"));
        let value = serde_json::to_value(&comic).expect("serialize comic");

        assert_eq!(value["name"], "若世界處於黑夜");
        assert_eq!(value["readProgressPage"], 0);
        assert_eq!(value["scanStatus"], "matched");
        assert_eq!(value["favorited"], false);
        assert_eq!(value["readingDirection"], "ltr");
        assert_eq!(value["fitMode"], "contain");
        assert!(value.get("source_uri").is_none());
        assert!(value.get("sourceUri").is_none());
        assert!(value.get("seriesStatus").is_none());
        assert_eq!(value["lastReadChapterTitle"], serde_json::Value::Null);
    }

    #[test]
    fn chapter_title_strips_comic_id_prefix() {
        let comic_id = r"local:e:/书架/孤独摇滚";
        let chapter_id = format!("{comic_id}::第01话");
        assert_eq!(
            chapter_title_from_id(comic_id, Some(&chapter_id)).as_deref(),
            Some("第01话")
        );
        assert_eq!(chapter_title_from_id(comic_id, Some("unrelated")), None);
    }

    #[test]
    fn v41_shared_contracts_serialize_with_camel_case_fields() {
        assert_eq!(RECYCLE_BIN_UNAVAILABLE_PREFIX, "RECYCLE_BIN_UNAVAILABLE:");

        let delta = LibraryDelta {
            failed_items: Vec::new(),
            upserted: vec![Comic::from_local_directory(
                "迷宫饭",
                PathBuf::from(r"E:\书架\迷宫饭"),
            )],
            deleted_ids: vec!["local:e:/书架/已删".into()],
            scanned: 2,
            updated: 1,
            missing: 1,
        };
        let delta_json = serde_json::to_value(&delta).expect("serialize delta");
        assert_eq!(delta_json["deletedIds"][0], "local:e:/书架/已删");
        assert_eq!(delta_json["scanned"], 2);

        let point: DailyReadingPoint = DailyReadBucket {
            date: "2026-12-06".into(),
            chapters_touched: 3,
            pages_read: 42,
            reading_seconds: 615,
        };
        let point_json = serde_json::to_value(&point).expect("serialize point");
        assert_eq!(point_json["readingSeconds"], 615);

        let insights = ReadingInsights {
            total_reading_seconds: 1200,
            week_reading_seconds: 600,
            month_reading_seconds: 900,
            daily_activity: vec![point],
            ..ReadingInsights::default()
        };
        let insights_json = serde_json::to_value(&insights).expect("serialize insights");
        assert_eq!(insights_json["totalReadingSeconds"], 1200);
        assert_eq!(insights_json["weekReadingSeconds"], 600);
        assert_eq!(insights_json["monthReadingSeconds"], 900);

        let lan_cfg = LanServerConfig {
            enabled: true,
            port: 18462,
            pin: Some("1234".into()),
            allow_progress_sync: true,
        };
        let lan_cfg_json = serde_json::to_value(&lan_cfg).expect("serialize lan cfg");
        assert_eq!(lan_cfg_json["allowProgressSync"], true);

        let lan_status = LanServerStatus {
            running: true,
            waiting_for_library: false,
            port: 18462,
            pin_enabled: true,
            pin: Some("1234".into()),
            allow_progress_sync: true,
            urls: vec!["http://192.168.1.10:18462".into()],
            opds_urls: vec!["http://192.168.1.10:18462/opds".into()],
            last_error: None,
        };
        let lan_status_json = serde_json::to_value(&lan_status).expect("serialize lan status");
        assert_eq!(lan_status_json["pinEnabled"], true);
        assert_eq!(lan_status_json["opdsUrls"][0], "http://192.168.1.10:18462/opds");

        let slim_progress = WebpSlimProgress {
            current: 2,
            total: 10,
            comic_title: "迷宫饭".into(),
            chapter_title: "第01话".into(),
            saved_bytes: 2048,
        };
        let slim_progress_json = serde_json::to_value(&slim_progress).expect("serialize progress");
        assert_eq!(slim_progress_json["comicTitle"], "迷宫饭");
        assert_eq!(slim_progress_json["chapterTitle"], "第01话");
        assert_eq!(slim_progress_json["savedBytes"], 2048);

        let slim_report = WebpSlimReport {
            converted_chapters: 8,
            skipped_mixed_chapters: 0,
            skipped_chapters: 1,
            failed_chapters: 0,
            bytes_before: 10_000,
            bytes_after: 4_000,
            saved_bytes: 6_000,
        };
        let slim_report_json = serde_json::to_value(&slim_report).expect("serialize report");
        assert_eq!(slim_report_json["convertedChapters"], 8);
        assert_eq!(slim_report_json["bytesBefore"], 10_000);
        assert_eq!(slim_report_json["bytesAfter"], 4_000);
        assert_eq!(slim_report_json["savedBytes"], 6_000);
    }
}
