use crate::{
    bookshelf::{is_zip_archive, natural_cmp_public},
    domain::{Comic, ReadingDirection, SeriesStatus},
};
use anyhow::Result;
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_COMIC_INFO_BYTES: u64 = 512 * 1024;
static COMIC_INFO_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComicInfoMetadata {
    pub series: Option<String>,
    pub title: Option<String>,
    pub number: Option<f32>,
    pub writer: Option<String>,
    pub tags: Vec<String>,
    pub web: Option<String>,
    pub page_count: Option<usize>,
    pub manga_rtl: Option<bool>,
    pub status: Option<SeriesStatus>,
}

pub fn escape_xml_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

pub fn generate_comic_info_xml(meta: &ComicInfoMetadata) -> String {
    let mut lines = Vec::with_capacity(12);
    lines.push(r#"<?xml version="1.0" encoding="utf-8"?>"#.to_string());
    lines.push(
        r#"<ComicInfo xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#
            .to_string(),
    );

    if let Some(title) = meta.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("  <Title>{}</Title>", escape_xml_text(title)));
    }
    if let Some(series) = meta.series.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("  <Series>{}</Series>", escape_xml_text(series)));
    }
    if let Some(number) = meta.number {
        if number.is_finite() {
            let formatted = if (number - number.trunc()).abs() < 1e-4 {
                format!("{}", number.trunc() as i64)
            } else {
                format!("{number}")
            };
            lines.push(format!("  <Number>{formatted}</Number>"));
        }
    }
    if let Some(writer) = meta.writer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("  <Writer>{}</Writer>", escape_xml_text(writer)));
    }
    let clean_tags: Vec<String> = {
        let mut set = BTreeSet::new();
        for tag in &meta.tags {
            let trimmed = tag.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_string());
            }
        }
        set.into_iter().collect()
    };
    if !clean_tags.is_empty() {
        let joined = clean_tags.join(", ");
        lines.push(format!("  <Tags>{}</Tags>", escape_xml_text(&joined)));
    }
    if let Some(web) = meta.web.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("  <Web>{}</Web>", escape_xml_text(web)));
    }
    if let Some(page_count) = meta.page_count {
        lines.push(format!("  <PageCount>{page_count}</PageCount>"));
    }
    if let Some(manga_rtl) = meta.manga_rtl {
        let val = if manga_rtl { "YesAndRightToLeft" } else { "No" };
        lines.push(format!("  <Manga>{val}</Manga>"));
    }
    if let Some(status) = meta.status {
        let val = match status {
            SeriesStatus::Ongoing => "Ongoing",
            SeriesStatus::Completed => "Completed",
        };
        lines.push(format!("  <Status>{val}</Status>"));
    }

    lines.push("</ComicInfo>".to_string());
    lines.join("\n")
}

/// Atomically writes or merges a `Comic`'s catalog metadata into `<comic_dir>/ComicInfo.xml`,
/// preserving any unknown existing XML child elements (such as `<Summary>`, `<Publisher>`,
/// `<Year>`, `<Characters>`, `<Notes>`, etc.).
pub fn write_comic_info_to_directory(comic_dir: &Path, comic: &Comic) -> Result<PathBuf> {
    if !comic_dir.is_dir() {
        anyhow::bail!("漫画目录不存在或不是文件夹: {}", comic_dir.display());
    }
    let target_xml = comic_dir.join("ComicInfo.xml");
    let existing_xml = fs::read_to_string(&target_xml).ok();
    let merged_xml = merge_comic_into_xml(existing_xml.as_deref(), comic);

    let seq = COMIC_INFO_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = comic_dir.join(format!(".tmp-comicinfo-{pid}-{seq}.xml"));
    if let Err(err) = fs::write(&tmp_path, merged_xml.as_bytes()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&tmp_path, &target_xml) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(target_xml)
}

pub fn merge_comic_into_xml(existing_xml: Option<&str>, comic: &Comic) -> String {
    const MANAGED_TAGS: &[&str] = &[
        "series",
        "writer",
        "tags",
        "web",
        "manga",
        "status",
        "seriesstatus",
    ];

    let preserved_blocks = existing_xml
        .map(|xml| extract_unmanaged_xml_elements(xml, MANAGED_TAGS))
        .unwrap_or_default();

    let mut lines = Vec::with_capacity(14 + preserved_blocks.len());
    lines.push(r#"<?xml version="1.0" encoding="utf-8"?>"#.to_string());
    lines.push(
        r#"<ComicInfo xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#
            .to_string(),
    );

    let series_name = comic.name.trim();
    if !series_name.is_empty() {
        lines.push(format!("  <Series>{}</Series>", escape_xml_text(series_name)));
    }
    if let Some(writer) = comic.author.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("  <Writer>{}</Writer>", escape_xml_text(writer)));
    }
    let clean_tags: Vec<String> = {
        let mut set = BTreeSet::new();
        for tag in &comic.tags {
            let trimmed = tag.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_string());
            }
        }
        set.into_iter().collect()
    };
    if !clean_tags.is_empty() {
        lines.push(format!(
            "  <Tags>{}</Tags>",
            escape_xml_text(&clean_tags.join(", "))
        ));
    }
    if let Some(status) = comic.series_status {
        let val = match status {
            SeriesStatus::Ongoing => "Ongoing",
            SeriesStatus::Completed => "Completed",
        };
        lines.push(format!("  <Status>{val}</Status>"));
    }
    if let Some(web) = comic
        .source_uri
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.to_ascii_lowercase().starts_with("local:"))
    {
        lines.push(format!("  <Web>{}</Web>", escape_xml_text(web)));
    }
    let manga_val = match comic.reading_direction {
        ReadingDirection::Rtl => "YesAndRightToLeft",
        ReadingDirection::Ltr => "No",
    };
    lines.push(format!("  <Manga>{manga_val}</Manga>"));

    for block in preserved_blocks {
        for sub_line in block.lines() {
            let trimmed = sub_line.trim();
            if !trimmed.is_empty() {
                lines.push(format!("  {trimmed}"));
            }
        }
    }

    lines.push("</ComicInfo>".to_string());
    lines.join("\n")
}

fn extract_unmanaged_xml_elements(xml: &str, managed_tags_lower: &[&str]) -> Vec<String> {
    let lower = xml.to_ascii_lowercase();
    let Some(root_open) = lower.find("<comicinfo") else {
        return Vec::new();
    };
    let Some(root_gt_rel) = lower[root_open..].find('>') else {
        return Vec::new();
    };
    let body_start = root_open + root_gt_rel + 1;
    let body_end = lower[body_start..]
        .rfind("</comicinfo>")
        .map(|rel| body_start + rel)
        .unwrap_or(xml.len());
    if body_start >= body_end {
        return Vec::new();
    }

    let body = &xml[body_start..body_end];
    let body_lower = &lower[body_start..body_end];
    let bytes = body.as_bytes();
    let mut cursor = 0usize;
    let mut kept = Vec::new();

    while cursor < body.len() {
        let Some(lt_rel) = body[cursor..].find('<') else {
            break;
        };
        let start = cursor + lt_rel;
        if body[start..].starts_with("<!--") {
            if let Some(end_rel) = body[start + 4..].find("-->") {
                cursor = start + 4 + end_rel + 3;
                continue;
            }
            break;
        }
        if bytes.get(start + 1).is_some_and(|&b| b == b'/' || b == b'?' || b == b'!') {
            if let Some(gt_rel) = body[start..].find('>') {
                cursor = start + gt_rel + 1;
                continue;
            }
            break;
        }
        let name_start = start + 1;
        let mut name_end = name_start;
        while name_end < body.len()
            && !matches!(
                bytes[name_end],
                b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n'
            )
        {
            name_end += 1;
        }
        let tag_lower = &body_lower[name_start..name_end];
        if tag_lower.is_empty() {
            cursor = start + 1;
            continue;
        }
        let Some(open_gt_rel) = body[name_end..].find('>') else {
            break;
        };
        let open_gt = name_end + open_gt_rel;
        let is_self_closing = bytes.get(open_gt.saturating_sub(1)) == Some(&b'/');
        let element_end = if is_self_closing {
            open_gt + 1
        } else {
            let close_pat = format!("</{tag_lower}>");
            if let Some(close_rel) = body_lower[open_gt + 1..].find(&close_pat) {
                open_gt + 1 + close_rel + close_pat.len()
            } else {
                open_gt + 1
            }
        };
        if !managed_tags_lower.contains(&tag_lower) {
            let fragment = body[start..element_end].trim();
            if !fragment.is_empty() {
                kept.push(fragment.to_string());
            }
        }
        cursor = element_end;
    }

    kept
}

pub fn parse_comic_info_xml(xml: &str) -> ComicInfoMetadata {
    let series = extract_xml_tag(xml, "Series");
    let title = extract_xml_tag(xml, "Title");
    let number = extract_xml_tag(xml, "Number").and_then(|raw| raw.trim().parse::<f32>().ok());
    let writer = extract_xml_tag(xml, "Writer")
        .or_else(|| extract_xml_tag(xml, "Penciller"))
        .or_else(|| extract_xml_tag(xml, "Author"));
    let web = extract_xml_tag(xml, "Web");
    let page_count =
        extract_xml_tag(xml, "PageCount").and_then(|raw| raw.trim().parse::<usize>().ok());

    let mut tag_set = BTreeSet::new();
    for field in ["Genre", "Tags"] {
        if let Some(raw) = extract_xml_tag(xml, field) {
            for token in raw.split([',', ';', '，', '；', '/']) {
                let cleaned = token.trim();
                if !cleaned.is_empty() {
                    tag_set.insert(cleaned.to_string());
                }
            }
        }
    }

    let manga_rtl = extract_xml_tag(xml, "Manga").and_then(|val| {
        let lower = val.trim().to_ascii_lowercase();
        if lower == "yesandrighttoleft" || lower == "rtl" {
            Some(true)
        } else if lower == "no" || lower == "ltr" {
            Some(false)
        } else {
            None
        }
    });

    let status = extract_xml_tag(xml, "Status")
        .or_else(|| extract_xml_tag(xml, "SeriesStatus"))
        .and_then(|val| {
            let lower = val.trim().to_ascii_lowercase();
            if lower == "completed" || lower == "finished" || lower == "ended" || val.contains("完结") || val.contains("完結") {
                Some(SeriesStatus::Completed)
            } else if lower == "ongoing" || lower == "continuing" || val.contains("连载") || val.contains("連載") {
                Some(SeriesStatus::Ongoing)
            } else {
                None
            }
        });

    ComicInfoMetadata {
        series,
        title,
        number,
        writer,
        tags: tag_set.into_iter().collect(),
        web,
        page_count,
        manga_rtl,
        status,
    }
}

pub fn read_comic_info_from_zip(archive_path: &Path) -> Option<ComicInfoMetadata> {
    if !archive_path.is_file() || !is_zip_archive(archive_path) {
        return None;
    }
    let file = fs::File::open(archive_path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut target_index = None;
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        if !entry.is_file() || entry.size() > MAX_COMIC_INFO_BYTES {
            continue;
        }
        let is_comic_info = Path::new(entry.name())
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("ComicInfo.xml"));
        if is_comic_info {
            target_index = Some(index);
            if !entry.name().contains('/') && !entry.name().contains('\\') {
                break;
            }
        }
    }
    let idx = target_index?;
    let entry = archive.by_index(idx).ok()?;
    let mut xml = String::new();
    entry
        .take(MAX_COMIC_INFO_BYTES)
        .read_to_string(&mut xml)
        .ok()?;
    let parsed = parse_comic_info_xml(&xml);
    has_meaningful_fields(&parsed).then_some(parsed)
}

pub fn read_comic_info_from_file(xml_path: &Path) -> Option<ComicInfoMetadata> {
    let meta = fs::metadata(xml_path).ok()?;
    if !meta.is_file() || meta.len() > MAX_COMIC_INFO_BYTES {
        return None;
    }
    let file = fs::File::open(xml_path).ok()?;
    let mut xml = String::new();
    file.take(MAX_COMIC_INFO_BYTES)
        .read_to_string(&mut xml)
        .ok()?;
    let parsed = parse_comic_info_xml(&xml);
    has_meaningful_fields(&parsed).then_some(parsed)
}

pub fn read_comic_info_for_comic_path(comic_path: &Path) -> Option<ComicInfoMetadata> {
    if comic_path.is_file() {
        return read_comic_info_from_zip(comic_path);
    }
    if !comic_path.is_dir() {
        return None;
    }

    let direct_xml = comic_path.join("ComicInfo.xml");
    if let Some(info) = read_comic_info_from_file(&direct_xml) {
        return Some(info);
    }

    let entries = fs::read_dir(comic_path).ok()?;
    let mut child_zips: Vec<PathBuf> = Vec::new();
    let mut child_dirs: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if path.is_file() && is_zip_archive(&path) {
            child_zips.push(path);
        } else if path.is_dir() {
            child_dirs.push(path);
        }
    }

    let sort_paths = |list: &mut Vec<PathBuf>| {
        list.sort_by(|a, b| {
            let an = a.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            let bn = b.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            natural_cmp_public(an, bn)
        });
    };
    sort_paths(&mut child_zips);
    for archive in child_zips.into_iter().take(3) {
        if let Some(info) = read_comic_info_from_zip(&archive) {
            return Some(info);
        }
    }

    sort_paths(&mut child_dirs);
    for dir in child_dirs.into_iter().take(3) {
        if let Some(info) = read_comic_info_from_file(&dir.join("ComicInfo.xml")) {
            return Some(info);
        }
    }

    None
}

fn has_meaningful_fields(info: &ComicInfoMetadata) -> bool {
    info.series.is_some()
        || info.title.is_some()
        || info.number.is_some()
        || info.writer.is_some()
        || !info.tags.is_empty()
        || info.web.is_some()
        || info.page_count.is_some()
        || info.manga_rtl.is_some()
        || info.status.is_some()
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let lower_xml = xml.to_ascii_lowercase();
    let lower_tag = tag.to_ascii_lowercase();
    let open_prefix = format!("<{lower_tag}");
    let close_tag = format!("</{lower_tag}>");

    let mut search_from = 0usize;
    while let Some(rel_pos) = lower_xml[search_from..].find(&open_prefix) {
        let tag_start = search_from + rel_pos;
        let after_name = tag_start + open_prefix.len();
        let Some(next_byte) = lower_xml.as_bytes().get(after_name).copied() else {
            break;
        };
        if !matches!(next_byte, b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/') {
            search_from = after_name;
            continue;
        }
        let Some(gt_rel) = lower_xml[after_name..].find('>') else {
            break;
        };
        let gt_pos = after_name + gt_rel;
        if lower_xml.as_bytes().get(gt_pos.saturating_sub(1)) == Some(&b'/') {
            search_from = gt_pos + 1;
            continue;
        }
        let content_start = gt_pos + 1;
        let Some(close_rel) = lower_xml[content_start..].find(&close_tag) else {
            break;
        };
        let content_end = content_start + close_rel;
        let raw_inner = xml.get(content_start..content_end)?.trim();
        let stripped = if let Some(cdata) = raw_inner
            .strip_prefix("<![CDATA[")
            .and_then(|s| s.strip_suffix("]]>"))
        {
            cdata.trim().to_string()
        } else {
            decode_xml_entities(raw_inner)
        };
        let cleaned = stripped.trim();
        if !cleaned.is_empty() {
            return Some(cleaned.to_string());
        }
        search_from = content_end + close_tag.len();
    }
    None
}

fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx + 1..];
        if let Some(semi_idx) = after_amp.find(';') {
            let entity = &after_amp[..semi_idx];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
            } else {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
            rest = &after_amp[semi_idx + 1..];
        } else {
            out.push_str(&rest[amp_idx..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parses_comic_info_xml_fields_and_entities() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<ComicInfo xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <Series>孤独摇滚 &amp; 乐队日常</Series>
  <Title>第12.5话 特别篇</Title>
  <Number>12.5</Number>
  <Writer>はまじあき</Writer>
  <Genre>音乐, 四格</Genre>
  <Tags>日常; 青春, 音乐</Tags>
  <Manga>YesAndRightToLeft</Manga>
</ComicInfo>"#;

        let parsed = parse_comic_info_xml(xml);
        assert_eq!(parsed.series.as_deref(), Some("孤独摇滚 & 乐队日常"));
        assert_eq!(parsed.title.as_deref(), Some("第12.5话 特别篇"));
        assert_eq!(parsed.number, Some(12.5));
        assert_eq!(parsed.writer.as_deref(), Some("はまじあき"));
        assert_eq!(parsed.tags, vec!["四格", "日常", "青春", "音乐"]);
        assert_eq!(parsed.manga_rtl, Some(true));
    }

    #[test]
    fn reads_comic_info_from_cbz_archive() {
        let temp = tempfile::tempdir().expect("tempdir");
        let cbz_path = temp.path().join("001.cbz");
        {
            let file = fs::File::create(&cbz_path).expect("create cbz");
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("ComicInfo.xml", options).expect("start xml");
            zip.write_all(
                r#"<ComicInfo><Series>迷宫饭</Series><Title>第1话 水煮大蝎子</Title><Number>1</Number><Penciller>九井谅子</Penciller><Genre>奇幻, 美食</Genre><Manga>YesAndRightToLeft</Manga></ComicInfo>"#
                    .as_bytes(),
            )
            .expect("write xml");
            zip.start_file("001.png", options).expect("start img");
            zip.write_all(b"\x89PNG\r\n\x1a\n00000000").expect("write img");
            zip.finish().expect("finish zip");
        }

        let info = read_comic_info_from_zip(&cbz_path).expect("read comic info");
        assert_eq!(info.series.as_deref(), Some("迷宫饭"));
        assert_eq!(info.title.as_deref(), Some("第1话 水煮大蝎子"));
        assert_eq!(info.number, Some(1.0));
        assert_eq!(info.writer.as_deref(), Some("九井谅子"));
        assert_eq!(info.tags, vec!["奇幻", "美食"]);
        assert_eq!(info.manga_rtl, Some(true));
    }

    #[test]
    fn generates_and_roundtrips_escaped_comic_info_xml() {
        let meta = ComicInfoMetadata {
            series: Some("孤独摇滚 & <乐队> \"日常\" 'Special'".to_string()),
            title: Some("第12.5话 <Live & Rock>".to_string()),
            number: Some(12.5),
            writer: Some("はまじあき & Co.".to_string()),
            tags: vec!["音乐".to_string(), "青春 & 日常".to_string()],
            web: Some("cp:bocchi?a=1&b=2".to_string()),
            page_count: Some(24),
            manga_rtl: Some(true),
            status: Some(SeriesStatus::Ongoing),
        };

        let xml = generate_comic_info_xml(&meta);
        assert!(xml.contains("&amp;"), "must escape ampersands: {xml}");
        assert!(xml.contains("&lt;乐队&gt;"), "must escape angle brackets: {xml}");
        assert!(xml.contains("&quot;日常&quot;"), "must escape double quotes: {xml}");
        assert!(xml.contains("&apos;Special&apos;"), "must escape single quotes: {xml}");
        assert!(xml.contains("<PageCount>24</PageCount>"));
        assert!(xml.contains("<Web>cp:bocchi?a=1&amp;b=2</Web>"));
        assert!(xml.contains("<Manga>YesAndRightToLeft</Manga>"));

        let parsed = parse_comic_info_xml(&xml);
        assert_eq!(parsed.series, meta.series);
        assert_eq!(parsed.title, meta.title);
        assert_eq!(parsed.number, Some(12.5));
        assert_eq!(parsed.writer, meta.writer);
        assert_eq!(parsed.web, meta.web);
        assert_eq!(parsed.page_count, Some(24));
        assert_eq!(parsed.manga_rtl, Some(true));
        assert_eq!(parsed.status, Some(SeriesStatus::Ongoing));
        assert_eq!(parsed.tags, vec!["青春 & 日常".to_string(), "音乐".to_string()]);
    }

    #[test]
    fn write_comic_info_to_directory_merges_and_preserves_unknown_xml_fields() {
        let temp = tempfile::tempdir().expect("tempdir");
        let comic_dir = temp.path().join("孤独摇滚");
        fs::create_dir_all(&comic_dir).expect("mkdir");
        fs::write(
            comic_dir.join("ComicInfo.xml"),
            r#"<?xml version="1.0" encoding="utf-8"?>
<ComicInfo>
  <Series>旧书名</Series>
  <Writer>旧作者</Writer>
  <Summary>吉他英雄的青春物语</Summary>
  <Publisher>芳文社</Publisher>
  <Year>2022</Year>
  <LanguageISO>zh</LanguageISO>
</ComicInfo>"#,
        )
        .expect("seed xml");

        let mut comic = Comic::from_local_directory("孤独摇滚！", comic_dir.clone());
        comic.author = Some("滨路晶".to_string());
        comic.tags = vec!["音乐".to_string(), "日常".to_string()];
        comic.series_status = Some(SeriesStatus::Completed);
        comic.source_uri = Some("cp:guduyaogun".to_string());
        comic.reading_direction = ReadingDirection::Rtl;

        let written = write_comic_info_to_directory(&comic_dir, &comic).expect("write xml");
        assert!(written.is_file());
        let raw = fs::read_to_string(&written).expect("read xml");
        assert!(raw.contains("<Summary>吉他英雄的青春物语</Summary>"), "{raw}");
        assert!(raw.contains("<Publisher>芳文社</Publisher>"), "{raw}");
        assert!(raw.contains("<Year>2022</Year>"), "{raw}");
        assert!(raw.contains("<LanguageISO>zh</LanguageISO>"), "{raw}");
        assert!(!raw.contains("旧书名"), "managed field should be replaced: {raw}");
        assert!(!raw.contains("旧作者"), "managed field should be replaced: {raw}");

        let parsed = parse_comic_info_xml(&raw);
        assert_eq!(parsed.series.as_deref(), Some("孤独摇滚！"));
        assert_eq!(parsed.writer.as_deref(), Some("滨路晶"));
        assert_eq!(parsed.tags, vec!["日常".to_string(), "音乐".to_string()]);
        assert_eq!(parsed.web.as_deref(), Some("cp:guduyaogun"));
        assert_eq!(parsed.manga_rtl, Some(true));
        assert_eq!(parsed.status, Some(SeriesStatus::Completed));

        // Verify no atomic temp files were left behind
        let leftovers: Vec<_> = fs::read_dir(&comic_dir)
            .expect("readdir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".tmp-"))
            .collect();
        assert!(leftovers.is_empty());
    }
}
