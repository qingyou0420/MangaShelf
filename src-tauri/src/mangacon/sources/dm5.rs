//! DM5 (`dm5`, 动漫屋) source module: metadata, chapter catalog, and `chapterfun.ashx`
//! image array decoding.

use anyhow::{anyhow, bail, Result};
use std::collections::HashSet;

use crate::{
    mangacon::{
        database::source_label_for_uri,
        parser::{
            clean_html_text, effective_site_domain, encode_uri_component, extract_between,
            extract_js_var, extract_tag_inner, http_get_text, normalize_asset_url,
            parse_eval_image_array, ChapterImageBatch, MangaUrlTarget, ParsedMangaSection,
            ParsedMangaUrlResult, ParsedMangaVolume,
        },
    },
    matcher::sanitize_windows_folder_name,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dm5ChapterPageMeta {
    pub cid: String,
    pub mid: String,
    pub page_count: usize,
    pub dt: String,
    pub sign: String,
}

pub fn parse_dm5_manga_html(
    html: &str,
    manga_key: &str,
    domain: &str,
) -> Result<ParsedMangaUrlResult> {
    let url = format!("https://{domain}/manhua-{manga_key}/");
    let name = extract_between(html, "class=\"banner_detail_form\"", "class=\"tip\"")
        .and_then(|b| extract_between(&b, "class=\"title\"", "</p>"))
        .map(|s| {
            let inner = s.trim_start_matches('>').split("<span").next().unwrap_or(&s);
            clean_html_text(inner)
        })
        .filter(|s| !s.is_empty())
        .or_else(|| extract_tag_inner(html, "h1").map(|s| clean_html_text(&s)))
        .ok_or_else(|| anyhow!("未能从动漫屋页面提取漫画标题"))?;

    let mut authors = Vec::new();
    if let Some(author_block) = extract_between(html, "作者：", "</p>")
        .or_else(|| extract_between(html, "作者:", "</p>"))
    {
        for chunk in author_block.split("<a").skip(1) {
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

    let finished = if html.contains(">已完结<") || html.contains(">已完結<") {
        Some(true)
    } else if html.contains(">连载中<") || html.contains(">連載中<") {
        Some(false)
    } else {
        None
    };

    let cover_url = extract_between(html, "class=\"banner_detail_form\"", "class=\"info\"")
        .and_then(|b| extract_between(&b, "src=\"", "\""))
        .map(|u| normalize_asset_url(&u, &url));

    let mut sections = Vec::new();
    let mut seen = HashSet::new();
    for chunk in html.split("id=\"detail-list-select-").skip(1) {
        let ul_block = chunk.split("</ul>").next().unwrap_or(chunk);
        let mut volumes = Vec::new();
        for a_chunk in ul_block.split("<a ").skip(1) {
            let Some(end_a) = a_chunk.find("</a>") else {
                continue;
            };
            let a_tag = &a_chunk[..end_a];
            let Some(href) = extract_between(a_tag, "href=\"/m", "/") else {
                continue;
            };
            let key: String = href.chars().take_while(|c| c.is_ascii_digit()).collect();
            if key.is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            let title = if let Some(gt) = a_tag.find('>') {
                let inner = a_tag[gt + 1..]
                    .split("<span>")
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
        if !volumes.is_empty() {
            sections.push(ParsedMangaSection {
                name: None,
                volumes,
            });
        }
    }

    if sections.is_empty() {
        bail!("未能在动漫屋页面解析到任何章节");
    }

    let last_update = sections
        .first()
        .and_then(|s| s.volumes.first())
        .map(|v| v.title.clone());
    let total_chapters = sections.iter().map(|s| s.volumes.len()).sum();
    let uri = format!("dm5:{manga_key}");
    let location = sanitize_windows_folder_name(&name);

    Ok(ParsedMangaUrlResult {
        source_label: source_label_for_uri(&uri),
        uri,
        source_key: "dm5".to_string(),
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
        sections,
        dedupe_match: None,
        similar_matches: Vec::new(),
    })
}

pub fn parse_dm5_chapter_meta(html: &str, volume_key: &str) -> Dm5ChapterPageMeta {
    let cid = extract_js_var(html, "DM5_CID").unwrap_or_else(|| volume_key.to_string());
    let mid = extract_js_var(html, "COMIC_MID").unwrap_or_default();
    let page_count: usize = extract_js_var(html, "DM5_IMAGE_COUNT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let dt = extract_js_var(html, "DM5_VIEWSIGN_DT").unwrap_or_default();
    let sign = extract_js_var(html, "DM5_VIEWSIGN").unwrap_or_default();
    Dm5ChapterPageMeta {
        cid,
        mid,
        page_count,
        dt,
        sign,
    }
}

pub(crate) fn fetch_dm5(
    target: &MangaUrlTarget,
    canonical_domain: &str,
) -> Result<ParsedMangaUrlResult> {
    let domain = effective_site_domain(target, canonical_domain);
    let url = format!("https://{domain}/manhua-{}/", target.manga_key);
    let html = http_get_text(
        &url,
        Some(&format!("https://{domain}/")),
        &[("Cookie", "isAdult=1")],
    )?;
    parse_dm5_manga_html(&html, &target.manga_key, &domain)
}

pub(crate) fn resolve_dm5_chapter_images(
    _manga_key: &str,
    host: &str,
    volume_key: &str,
) -> Result<ChapterImageBatch> {
    let page_url = format!("https://{host}/m{volume_key}/");
    let html = http_get_text(&page_url, Some(&format!("https://{host}/")), &[])?;
    let meta = parse_dm5_chapter_meta(&html, volume_key);

    let mut images = Vec::new();
    let mut page = 1usize;
    while page <= meta.page_count {
        let fun_url = format!(
            "https://{host}/m{}/chapterfun.ashx?cid={}&key=&_cid={}&_mid={}&_dt={}&_sign={}&page={page}",
            meta.cid,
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
        bail!("未能在动漫屋章节解析到图片");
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
    fn offline_fixture_parses_dm5_metadata_and_chapterfun_images() {
        let html = r#"
            <div class="banner_detail_form">
              <img src="//cdn.dm5.cn/cover/titan.jpg" />
              <div class="info">
                <p class="title">进击的巨人<span>完结</span></p>
                <p class="subtitle">作者：<a href="/search?title=isayama">谏山创</a></p>
                <span class="tip">已完结</span>
              </div>
            </div>
            <span>>已完结<</span>
            <ul id="detail-list-select-1">
              <li><a href="/m100234/">第01话<span>(45P)</span></a></li>
              <li><a href="/m100235/">第02话<span>(40P)</span></a></li>
            </ul>
        "#;
        let parsed = parse_dm5_manga_html(html, "jinjidejuren", "www.dm5.cn").expect("parse dm5");
        assert_eq!(parsed.uri, "dm5:jinjidejuren");
        assert_eq!(parsed.name, "进击的巨人");
        assert_eq!(parsed.authors, vec!["谏山创"]);
        assert_eq!(parsed.finished, Some(true));
        assert_eq!(parsed.total_chapters, 2);
        assert_eq!(
            parsed.cover_url.as_deref(),
            Some("https://cdn.dm5.cn/cover/titan.jpg")
        );

        let chapter_html = r#"
            <script>
                var DM5_CID = 100234;
                var COMIC_MID = 5566;
                var DM5_IMAGE_COUNT = 2;
                var DM5_VIEWSIGN_DT = '2026-12-06 10:00:00';
                var DM5_VIEWSIGN = 'abc123sign';
            </script>
        "#;
        let meta = parse_dm5_chapter_meta(chapter_html, "100234");
        assert_eq!(meta.cid, "100234");
        assert_eq!(meta.mid, "5566");
        assert_eq!(meta.page_count, 2);
        assert_eq!(meta.dt, "2026-12-06 10:00:00");
        assert_eq!(meta.sign, "abc123sign");

        // Packed Dean Edwards `chapterfun.ashx` payload
        let ashx_js = r#"eval(function(p,a,c,k,e,d){return p;}('0 1="2://3.4.5/6/";0 7=["8.9","a.9"];0 b="c=d&e=f";',16,16,'var|pix|https|manhua1025|cdn|dm5|100234|d|01|jpg|02|q|cid|100234|key|tok99'.split('|'),0,{}))"#;
        let imgs = parse_eval_image_array(ashx_js).expect("parse dm5 ashx");
        assert_eq!(
            imgs,
            vec![
                "https://manhua1025.cdn.dm5/100234/01.jpg?cid=100234&key=tok99".to_string(),
                "https://manhua1025.cdn.dm5/100234/02.jpg?cid=100234&key=tok99".to_string(),
            ]
        );
    }
}
