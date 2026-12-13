//! Mangabz (`bz`, 包子漫画 / Mangabz) source module: metadata, chapter catalog,
//! and `chapterimage.ashx` image array decoding.

use anyhow::{anyhow, bail, Result};
use std::collections::HashSet;

use crate::{
    mangacon::{
        database::source_label_for_uri,
        parser::{
            clean_html_text, effective_site_domain, encode_uri_component, extract_between,
            extract_js_var, http_get_text, normalize_asset_url, parse_eval_image_array,
            ChapterImageBatch, MangaUrlTarget, ParsedMangaSection, ParsedMangaUrlResult,
            ParsedMangaVolume,
        },
    },
    matcher::sanitize_windows_folder_name,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MangabzChapterPageMeta {
    pub cid: String,
    pub mid: String,
    pub curl: String,
    pub page_count: usize,
    pub dt: String,
    pub sign: String,
}

pub fn parse_mangabz_manga_html(
    html: &str,
    manga_key: &str,
    domain: &str,
) -> Result<ParsedMangaUrlResult> {
    let url = format!("https://{domain}/{manga_key}bz/");
    let name = extract_between(html, "class=\"detail-info-title\"", "</p>")
        .map(|s| clean_html_text(s.trim_start_matches('>')))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("未能从 Mangabz 页面提取漫画标题"))?;

    let mut authors = Vec::new();
    if let Some(tip_block) = extract_between(html, "class=\"detail-info-tip\"", "</p>") {
        if let Some(author_span) = extract_between(&tip_block, "作者：", "</span>")
            .or_else(|| extract_between(&tip_block, "作者:", "</span>"))
        {
            for chunk in author_span.split("<a").skip(1) {
                if let Some(gt) = chunk.find('>') {
                    if let Some(end_a) = chunk[gt + 1..].find("</a>") {
                        let a = clean_html_text(&chunk[gt + 1..gt + 1 + end_a]);
                        if !a.is_empty() && !authors.contains(&a) {
                            authors.push(a);
                        }
                    }
                }
            }
        }
    }

    let finished = if html.contains(">已完结<") || html.contains(">已完結<") {
        Some(true)
    } else if html.contains(">连载中<") || html.contains(">連載中<") {
        Some(false)
    } else {
        None
    };

    let cover_url = extract_between(html, "class=\"detail-info-cover\"", ">")
        .and_then(|b| extract_between(&b, "src=\"", "\""))
        .map(|u| normalize_asset_url(&u, &url));

    let mut volumes = Vec::new();
    let mut seen = HashSet::new();
    for chunk in html.split("class=\"detail-list-form-item").skip(1) {
        let Some(end_a) = chunk.find("</a>") else {
            continue;
        };
        let a_tag = &chunk[..end_a];
        let Some(href) = extract_between(a_tag, "href=\"/m", "/") else {
            continue;
        };
        let key: String = href.chars().take_while(|c| c.is_ascii_digit()).collect();
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        let title = if let Some(gt) = a_tag.find('>') {
            let inner = a_tag[gt + 1..]
                .split("<span")
                .next()
                .unwrap_or(&a_tag[gt + 1..]);
            clean_html_text(inner)
        } else {
            String::new()
        };
        if !title.is_empty() {
            volumes.push(ParsedMangaVolume {
                key,
                title,
                already_downloaded: false,
                already_queued: false,
            });
        }
    }

    if volumes.is_empty() {
        bail!("未能在 Mangabz 页面解析到任何章节");
    }

    let last_update = volumes.first().map(|v| v.title.clone());
    let total_chapters = volumes.len();
    let uri = format!("bz:{manga_key}");
    let location = sanitize_windows_folder_name(&name);

    Ok(ParsedMangaUrlResult {
        source_label: source_label_for_uri(&uri),
        uri,
        source_key: "bz".to_string(),
        manga_key: manga_key.to_string(),
        domain: Some(domain.to_string()),
        canonical_url: url,
        name,
        aliases: Vec::new(),
        location,
        authors,
        finished,
        cover_url,
        cover_data_url: None,
        last_update,
        already_in_favorites: false,
        existing_manga_id: None,
        total_chapters,
        downloaded_chapters: 0,
        sections: vec![ParsedMangaSection {
            name: None,
            volumes,
        }],
        dedupe_match: None,
        similar_matches: Vec::new(),
    })
}

pub fn parse_mangabz_chapter_meta(html: &str, volume_key: &str) -> MangabzChapterPageMeta {
    let cid = extract_js_var(html, "MANGABZ_CID").unwrap_or_else(|| volume_key.to_string());
    let mid = extract_js_var(html, "COMIC_MID").unwrap_or_default();
    let curl = extract_js_var(html, "MANGABZ_CURL").unwrap_or_else(|| format!("/m{cid}/"));
    let page_count: usize = extract_js_var(html, "MANGABZ_IMAGE_COUNT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let dt = extract_js_var(html, "MANGABZ_VIEWSIGN_DT").unwrap_or_default();
    let sign = extract_js_var(html, "MANGABZ_VIEWSIGN").unwrap_or_default();
    MangabzChapterPageMeta {
        cid,
        mid,
        curl,
        page_count,
        dt,
        sign,
    }
}

pub(crate) fn fetch_mangabz(
    target: &MangaUrlTarget,
    canonical_domain: &str,
) -> Result<ParsedMangaUrlResult> {
    let domain = effective_site_domain(target, canonical_domain);
    let url = format!("https://{domain}/{}bz/", target.manga_key);
    let html = http_get_text(
        &url,
        Some(&format!("https://{domain}/")),
        &[("Cookie", "mangabz_lang=2")],
    )?;
    parse_mangabz_manga_html(&html, &target.manga_key, &domain)
}

pub(crate) fn resolve_mangabz_chapter_images(
    _manga_key: &str,
    host: &str,
    volume_key: &str,
) -> Result<ChapterImageBatch> {
    let page_url = format!("https://{host}/m{volume_key}/");
    let html = http_get_text(&page_url, Some(&format!("https://{host}/")), &[])?;
    let meta = parse_mangabz_chapter_meta(&html, volume_key);

    let mut images = Vec::new();
    let mut page = 1usize;
    while page <= meta.page_count {
        let fun_url = format!(
            "https://{host}{}chapterimage.ashx?cid={}&key=&_cid={}&_mid={}&_dt={}&_sign={}&page={page}",
            meta.curl,
            meta.cid,
            meta.cid,
            meta.mid,
            encode_uri_component(&meta.dt),
            meta.sign,
        );
        let js = http_get_text(
            &fun_url,
            Some(&page_url),
            &[("X-Requested-With", "XMLHttpRequest")],
        )?;
        let batch = parse_eval_image_array(&js)?;
        if batch.is_empty() {
            break;
        }
        page += batch.len();
        for img in batch {
            if !images.contains(&img) {
                images.push(img);
            }
        }
    }

    if images.is_empty() {
        bail!("未能在 Mangabz 章节解析到图片");
    }
    Ok(ChapterImageBatch {
        images,
        referer: page_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_fixture_parses_mangabz_metadata_and_chapterimage_ashx() {
        let html = r#"
            <img class="detail-info-cover" src="https://img.mangabz.com/9876.jpg" />
            <p class="detail-info-title">迷宫饭</p>
            <p class="detail-info-tip"><span>作者：<a href="/author/1">九井谅子</a></span><span>>连载中<</span></p>
            <a class="detail-list-form-item" href="/m55501/">第10话<span>(22P)</span></a>
            <a class="detail-list-form-item" href="/m55500/">第09话<span>(24P)</span></a>
        "#;
        let parsed = parse_mangabz_manga_html(html, "9876", "m.mangabz.com").expect("parse bz");
        assert_eq!(parsed.uri, "bz:9876");
        assert_eq!(parsed.domain.as_deref(), Some("m.mangabz.com"));
        assert_eq!(parsed.name, "迷宫饭");
        assert_eq!(parsed.authors, vec!["九井谅子"]);
        assert_eq!(parsed.finished, Some(false));
        assert_eq!(parsed.total_chapters, 2);
        assert_eq!(parsed.sections[0].volumes[0].key, "55501");

        let ch_html = r#"
            <script>
                var MANGABZ_CID = 55501;
                var COMIC_MID = 9876;
                var MANGABZ_CURL = "/m55501/";
                var MANGABZ_IMAGE_COUNT = 2;
                var MANGABZ_VIEWSIGN_DT = "2026-12-06 11:00:00";
                var MANGABZ_VIEWSIGN = "bzsign77";
            </script>
        "#;
        let meta = parse_mangabz_chapter_meta(ch_html, "55501");
        assert_eq!(meta.cid, "55501");
        assert_eq!(meta.mid, "9876");
        assert_eq!(meta.curl, "/m55501/");
        assert_eq!(meta.page_count, 2);
        assert_eq!(meta.sign, "bzsign77");

        let ashx_js = r#"eval(function(p,a,c,k,e,d){return p;}('0 1=["2://3.4.5/6/7.8","2://3.4.5/6/9.8"];',10,10,'var|d|https|image|mangabz|com|55501|1_1001|jpg|2_1002'.split('|'),0,{}))"#;
        let imgs = parse_eval_image_array(ashx_js).expect("parse bz ashx");
        assert_eq!(
            imgs,
            vec![
                "https://image.mangabz.com/55501/1_1001.jpg".to_string(),
                "https://image.mangabz.com/55501/2_1002.jpg".to_string(),
            ]
        );
    }
}
