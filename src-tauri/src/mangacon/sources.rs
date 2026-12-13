//! Pluggable `MangaSource` trait registry decoupling URL recognition, metadata parsing,
//! and chapter image resolution across the 4 core Chinese manga sources (`cp`, `mhg`, `dm5`, `bz`),
//! with graceful retirement detection for deprecated outer sites (`nt`, `park`, `bato`, `1234`).

pub mod bz;
pub mod cp;
pub mod dm5;
pub mod mhg;

use anyhow::{bail, Result};

use crate::mangacon::parser::{ChapterImageBatch, MangaUrlTarget, ParsedMangaUrlResult};

pub const RETIRED_SOURCE_KEYS: &[&str] = &["nt", "park", "bato", "1234"];
pub const RETIRED_SOURCE_MESSAGE: &str =
    "该外围图源已精简下线，当前支持拷贝漫画、漫画柜、动漫屋与包子漫画";

pub fn is_retired_source_key(key: &str) -> bool {
    let trimmed = key.trim();
    RETIRED_SOURCE_KEYS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(trimmed))
}

/// Detects URLs belonging to the 4 retired outer sources (`nt`, `park`, `bato`, `1234`)
/// so the UI can show a clear retirement notice instead of a generic unsupported-URL error.
pub fn detect_retired_source_url(host_lower: &str, path: &str) -> Option<&'static str> {
    if host_lower.contains("1234") && path.contains("/comic/") {
        return Some("1234");
    }
    if host_lower.contains("bato")
        || matches!(
            host_lower,
            "dto.to" | "mto.to" | "hto.to" | "wto.to" | "fto.to" | "jto.to"
        )
    {
        return Some("bato");
    }
    if host_lower.contains("manganato") || host_lower.contains("natomanga") {
        return Some("nt");
    }
    if host_lower.contains("mangapark") {
        return Some("park");
    }
    None
}

pub trait MangaSource: Send + Sync {
    fn key(&self) -> &'static str;
    fn label(&self) -> &'static str;
    fn default_domain(&self) -> &'static str;
    fn match_url(&self, host: &str, host_lower: &str, path: &str) -> Option<MangaUrlTarget>;
    fn fetch_manga(
        &self,
        target: &MangaUrlTarget,
        canonical_domain: &str,
    ) -> Result<ParsedMangaUrlResult>;
    fn resolve_chapter_images(
        &self,
        manga_key: &str,
        host: &str,
        volume_key: &str,
    ) -> Result<ChapterImageBatch>;
}

fn extract_segment_after(path: &str, prefix: &str) -> Option<String> {
    let idx = path.find(prefix)?;
    let rest = &path[idx + prefix.len()..];
    let seg = rest
        .trim_matches('/')
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if seg.is_empty() {
        None
    } else {
        Some(seg.to_string())
    }
}

pub struct CopyMangaSource;
impl MangaSource for CopyMangaSource {
    fn key(&self) -> &'static str {
        "cp"
    }
    fn label(&self) -> &'static str {
        "拷贝漫画"
    }
    fn default_domain(&self) -> &'static str {
        "www.copy20.com"
    }
    fn match_url(&self, host: &str, host_lower: &str, path: &str) -> Option<MangaUrlTarget> {
        if !host_lower.contains("copy") {
            return None;
        }
        let key = extract_segment_after(path, "/comic/")?;
        Some(MangaUrlTarget {
            source_key: "cp".to_string(),
            manga_key: key,
            user_host: Some(host.to_string()),
            path_hint: Some(path.to_string()),
        })
    }
    fn fetch_manga(
        &self,
        target: &MangaUrlTarget,
        canonical_domain: &str,
    ) -> Result<ParsedMangaUrlResult> {
        cp::fetch_copymanga(target, canonical_domain)
    }
    fn resolve_chapter_images(
        &self,
        manga_key: &str,
        host: &str,
        volume_key: &str,
    ) -> Result<ChapterImageBatch> {
        cp::resolve_copymanga_chapter_images(manga_key, host, volume_key)
    }
}

pub struct ManhuaguiSource;
impl MangaSource for ManhuaguiSource {
    fn key(&self) -> &'static str {
        "mhg"
    }
    fn label(&self) -> &'static str {
        "漫画柜"
    }
    fn default_domain(&self) -> &'static str {
        "www.manhuagui.com"
    }
    fn match_url(&self, host: &str, host_lower: &str, path: &str) -> Option<MangaUrlTarget> {
        if !host_lower.contains("manhuagui") && !host_lower.contains("mhgui") {
            return None;
        }
        let seg = extract_segment_after(path, "/comic/")?;
        let digits: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        Some(MangaUrlTarget {
            source_key: "mhg".to_string(),
            manga_key: digits,
            user_host: Some(host.to_string()),
            path_hint: Some(path.to_string()),
        })
    }
    fn fetch_manga(
        &self,
        target: &MangaUrlTarget,
        canonical_domain: &str,
    ) -> Result<ParsedMangaUrlResult> {
        mhg::fetch_manhuagui(target, canonical_domain)
    }
    fn resolve_chapter_images(
        &self,
        manga_key: &str,
        host: &str,
        volume_key: &str,
    ) -> Result<ChapterImageBatch> {
        mhg::resolve_manhuagui_chapter_images(manga_key, host, volume_key)
    }
}

pub struct Dm5Source;
impl MangaSource for Dm5Source {
    fn key(&self) -> &'static str {
        "dm5"
    }
    fn label(&self) -> &'static str {
        "动漫屋"
    }
    fn default_domain(&self) -> &'static str {
        "www.dm5.com"
    }
    fn match_url(&self, host: &str, host_lower: &str, path: &str) -> Option<MangaUrlTarget> {
        if !host_lower.contains("dm5.") {
            return None;
        }
        let rest = path.strip_prefix("/manhua-")?;
        let key = rest.split('/').next().unwrap_or("").trim();
        if key.is_empty() {
            return None;
        }
        Some(MangaUrlTarget {
            source_key: "dm5".to_string(),
            manga_key: key.to_string(),
            user_host: Some(host.to_string()),
            path_hint: Some(path.to_string()),
        })
    }
    fn fetch_manga(
        &self,
        target: &MangaUrlTarget,
        canonical_domain: &str,
    ) -> Result<ParsedMangaUrlResult> {
        dm5::fetch_dm5(target, canonical_domain)
    }
    fn resolve_chapter_images(
        &self,
        manga_key: &str,
        host: &str,
        volume_key: &str,
    ) -> Result<ChapterImageBatch> {
        dm5::resolve_dm5_chapter_images(manga_key, host, volume_key)
    }
}

pub struct MangabzSource;
impl MangaSource for MangabzSource {
    fn key(&self) -> &'static str {
        "bz"
    }
    fn label(&self) -> &'static str {
        "包子漫画"
    }
    fn default_domain(&self) -> &'static str {
        "www.mangabz.com"
    }
    fn match_url(&self, host: &str, host_lower: &str, path: &str) -> Option<MangaUrlTarget> {
        if !host_lower.contains("mangabz.") {
            return None;
        }
        let first_seg = path.trim_matches('/').split('/').next().unwrap_or("");
        let digits = first_seg.strip_suffix("bz")?;
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some(MangaUrlTarget {
            source_key: "bz".to_string(),
            manga_key: digits.to_string(),
            user_host: Some(host.to_string()),
            path_hint: Some(path.to_string()),
        })
    }
    fn fetch_manga(
        &self,
        target: &MangaUrlTarget,
        canonical_domain: &str,
    ) -> Result<ParsedMangaUrlResult> {
        bz::fetch_mangabz(target, canonical_domain)
    }
    fn resolve_chapter_images(
        &self,
        manga_key: &str,
        host: &str,
        volume_key: &str,
    ) -> Result<ChapterImageBatch> {
        bz::resolve_mangabz_chapter_images(manga_key, host, volume_key)
    }
}

static COPYMANGA_SOURCE: CopyMangaSource = CopyMangaSource;
static MANHUAGUI_SOURCE: ManhuaguiSource = ManhuaguiSource;
static DM5_SOURCE: Dm5Source = Dm5Source;
static MANGABZ_SOURCE: MangabzSource = MangabzSource;

pub static MANGA_SOURCES: &[&dyn MangaSource] = &[
    &COPYMANGA_SOURCE,
    &MANHUAGUI_SOURCE,
    &DM5_SOURCE,
    &MANGABZ_SOURCE,
];

pub fn find_source_by_key(key: &str) -> Option<&'static dyn MangaSource> {
    let trimmed = key.trim().to_ascii_lowercase();
    MANGA_SOURCES.iter().copied().find(|s| s.key() == trimmed)
}

pub fn match_url_across_sources(host: &str, path: &str) -> Option<MangaUrlTarget> {
    let host_lower = host.to_ascii_lowercase();
    for src in MANGA_SOURCES {
        if let Some(target) = src.match_url(host, &host_lower, path) {
            return Some(target);
        }
    }
    None
}

pub fn dispatch_fetch_manga(
    target: &MangaUrlTarget,
    canonical_domain: &str,
) -> Result<ParsedMangaUrlResult> {
    if is_retired_source_key(&target.source_key) {
        bail!("{RETIRED_SOURCE_MESSAGE}");
    }
    let Some(source) = find_source_by_key(&target.source_key) else {
        bail!("不支持的漫画源: {}", target.source_key);
    };
    source.fetch_manga(target, canonical_domain)
}

pub fn dispatch_resolve_chapter_images(
    source_key: &str,
    manga_key: &str,
    host: &str,
    volume_key: &str,
) -> Result<ChapterImageBatch> {
    if is_retired_source_key(source_key) {
        bail!("{RETIRED_SOURCE_MESSAGE}");
    }
    let Some(source) = find_source_by_key(source_key) else {
        bail!("暂不支持直接下载该漫画源章节: {source_key}");
    };
    source.resolve_chapter_images(manga_key, host, volume_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_covers_four_core_chinese_sources_and_retires_outer_sites() {
        assert_eq!(MANGA_SOURCES.len(), 4);
        assert_eq!(
            match_url_across_sources("www.copy20.com", "/comic/haizeiwang")
                .unwrap()
                .uri_pair(),
            ("cp", "haizeiwang")
        );
        assert_eq!(
            match_url_across_sources("www.manhuagui.com", "/comic/42335/")
                .unwrap()
                .uri_pair(),
            ("mhg", "42335")
        );
        assert_eq!(
            match_url_across_sources("www.dm5.com", "/manhua-jinjidejuren/")
                .unwrap()
                .uri_pair(),
            ("dm5", "jinjidejuren")
        );
        assert_eq!(
            match_url_across_sources("www.mangabz.com", "/9876bz/")
                .unwrap()
                .uri_pair(),
            ("bz", "9876")
        );

        // Retired outer sources are detected cleanly and not active
        assert!(match_url_across_sources("www.wmh1234.com", "/comic/15892.html").is_none());
        assert!(match_url_across_sources("bato.to", "/series/123456/title-slug").is_none());
        assert!(match_url_across_sources("chapmanganato.to", "/manga-oa952283").is_none());
        assert!(match_url_across_sources("mangapark.net", "/title/74763-en-chainsaw-man").is_none());

        assert_eq!(detect_retired_source_url("www.wmh1234.com", "/comic/15892.html"), Some("1234"));
        assert_eq!(detect_retired_source_url("bato.to", "/series/123456/title-slug"), Some("bato"));
        assert_eq!(detect_retired_source_url("chapmanganato.to", "/manga-oa952283"), Some("nt"));
        assert_eq!(detect_retired_source_url("mangapark.net", "/title/74763-en-chainsaw-man"), Some("park"));

        for key in ["nt", "park", "bato", "1234"] {
            assert!(is_retired_source_key(key));
            let err = dispatch_resolve_chapter_images(key, "k", "host", "v")
                .unwrap_err()
                .to_string();
            assert_eq!(err, RETIRED_SOURCE_MESSAGE);
        }
    }

    impl MangaUrlTarget {
        fn uri_pair(&self) -> (&str, &str) {
            (&self.source_key, &self.manga_key)
        }
    }
}
