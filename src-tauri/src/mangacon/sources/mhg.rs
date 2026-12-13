//! Manhuagui (`mhg`) source module: metadata, LZString `__VIEWSTATE` chapter catalog,
//! Dean Edwards chapter image decoding, and 30-day recent updates feed parsing.

use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, HashSet};

use crate::{
    mangacon::{
        crypto_utils::{lz_string_decompress_from_base64, unpack_dean_edwards_from_html},
        database::source_label_for_uri,
        parser::{
            clean_html_text, encode_uri_preserve_slashes, extract_between,
            extract_input_value_by_id, extract_tag_inner, normalize_asset_url,
            page_http_get_text_with_retry, page_metadata_http_agent, ChapterImageBatch,
            MangaUrlTarget, ParsedMangaSection, ParsedMangaUrlResult, ParsedMangaVolume,
        },
    },
    matcher::sanitize_windows_folder_name,
};

/// Fetches Manhuagui's 30-day recent updates feed (`/update/d30.html`, fallback `/update/`).
/// Fails fast on transport/TLS timeouts instead of stalling across multiple URLs on the same IP.
pub fn try_fetch_manhuagui_recent_updates_feed() -> Result<HashMap<String, String>> {
    let agent = page_metadata_http_agent();
    let urls = [
        "https://www.manhuagui.com/update/d30.html",
        "https://www.manhuagui.com/update/",
    ];
    let mut last_err = None;
    for url in urls {
        for attempt in 0..2 {
            let resp = agent
                .get(url)
                .set(
                    "Accept",
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                )
                .set("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
                .set("Referer", "https://www.manhuagui.com/")
                .call();
            match resp {
                Ok(ok_resp) => {
                    if let Ok(html) = ok_resp.into_string() {
                        let map = parse_manhuagui_recent_updates_html(&html);
                        if !map.is_empty() {
                            return Ok(map);
                        }
                    }
                    break;
                }
                Err(ureq::Error::Transport(tp)) => {
                    if attempt == 0 {
                        std::thread::sleep(std::time::Duration::from_millis(450));
                        continue;
                    }
                    return Err(anyhow!("连接漫画柜更新索引超时或被拦截: {tp}"));
                }
                Err(status_err) => {
                    last_err = Some(anyhow!("漫画柜更新索引返回异常: {status_err}"));
                    break;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("未能解析漫画柜最近更新索引")))
}

pub fn fetch_manhuagui_recent_updates_feed() -> HashMap<String, String> {
    try_fetch_manhuagui_recent_updates_feed().unwrap_or_default()
}

pub fn parse_manhuagui_recent_updates_html(html: &str) -> HashMap<String, String> {
    let mut feed = HashMap::new();
    for li_chunk in html.split("<li>").skip(1) {
        let Some(li_end) = li_chunk.find("</li>") else {
            continue;
        };
        let li = &li_chunk[..li_end];
        let Some(id_raw) = extract_between(li, "href=\"/comic/", "/") else {
            continue;
        };
        let digits: String = id_raw.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            continue;
        }
        let tt = extract_between(li, "<span class=\"tt\">", "</span>")
            .map(|s| clean_html_text(&s))
            .unwrap_or_default();
        let uri = format!("mhg:{digits}");
        feed.entry(uri).or_insert(tt);
    }
    feed
}

fn normalize_mhg_feed_tt(raw: &str) -> String {
    let mut s = raw.trim();
    for suffix in ["[完]", "（完）", "(完)"] {
        if let Some(rest) = s.strip_suffix(suffix) {
            s = rest.trim();
        }
    }
    for prefix in ["更新至：", "更新至:", "更新至", "共", "第"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim();
        }
    }
    if let Some(rest) = s.strip_prefix('第') {
        s = rest.trim();
    }
    let trimmed_zeros = s.trim_start_matches('0');
    if trimmed_zeros.is_empty() {
        "0".to_string()
    } else {
        trimmed_zeros.to_lowercase()
    }
}

pub fn manhuagui_feed_tt_matches_existing(feed_tt: &str, existing_titles: &[String]) -> bool {
    let nt = normalize_mhg_feed_tt(feed_tt);
    if nt.is_empty() {
        return false;
    }
    existing_titles.iter().any(|title| {
        let nv = normalize_mhg_feed_tt(title);
        if nv == nt {
            return true;
        }
        let Some(rest) = nv.strip_prefix(&nt) else {
            return false;
        };
        let Some(first_rest) = rest.chars().next() else {
            return true;
        };
        // Never treat "10话" as matching "1" or "12.5话" as matching "12"
        if nt.ends_with(|c: char| c.is_ascii_digit())
            && (first_rest.is_ascii_digit() || first_rest == '.')
        {
            return false;
        }
        let rest_trimmed = rest.trim_start_matches([' ', '\t', ':', '：', '-', '—', '(', '（']);
        // Never treat existing split part ("12话 前篇" / "12话(上)") as covering a generic/later feed tag
        if rest_trimmed.starts_with('前')
            || rest_trimmed.starts_with('中')
            || rest_trimmed.starts_with('后')
            || rest_trimmed.starts_with('上')
            || rest_trimmed.starts_with('下')
        {
            return false;
        }
        matches!(first_rest, ' ' | '\t' | ':' | '：' | '-' | '—')
    })
}

pub(crate) fn fetch_manhuagui(
    target: &MangaUrlTarget,
    canonical_domain: &str,
) -> Result<ParsedMangaUrlResult> {
    let url = format!("https://{canonical_domain}/comic/{}/", target.manga_key);
    let html = page_http_get_text_with_retry(&url, Some(&format!("https://{canonical_domain}/")), &[], 2)
        .with_context(|| {
            "连接漫画柜超时（当前 Clash 代理节点 IP 可能被漫画柜屏蔽，建议将 manhuagui.com 与 hamreus.com 固定分流到台湾/香港/日本/新加坡节点）"
        })?;
    parse_manhuagui_html(&target.manga_key, &url, &html)
}

pub fn parse_manhuagui_html(
    manga_key: &str,
    canonical_url: &str,
    html: &str,
) -> Result<ParsedMangaUrlResult> {
    let raw_name =
        extract_tag_inner(html, "h1").ok_or_else(|| anyhow!("未能从漫画柜页面提取漫画标题"))?;
    let name = clean_html_text(&raw_name);
    if name.is_empty() {
        bail!("漫画柜漫画标题为空");
    }

    let mut aliases = Vec::new();
    if let Some(title_block) = extract_between(html, "class=\"book-title\"", "</div>") {
        if let Some(h2) = extract_tag_inner(&title_block, "h2") {
            let cleaned = clean_html_text(&h2);
            for part in cleaned.split([',', '，', '/', '、', ';', '；']) {
                let p = part.trim();
                if !p.is_empty() && p != name && !aliases.iter().any(|x| x == p) {
                    aliases.push(p.to_string());
                }
            }
        }
    }
    if let Some(alias_block) = extract_between(html, "漫画别名：", "</span>")
        .or_else(|| extract_between(html, "漫畫別名：", "</span>"))
    {
        let cleaned = clean_html_text(&alias_block);
        for part in cleaned.split([',', '，', '/', '、', ';', '；']) {
            let p = part.trim();
            if !p.is_empty() && p != name && !aliases.iter().any(|x| x == p) {
                aliases.push(p.to_string());
            }
        }
    }

    let mut authors = Vec::new();
    if let Some(author_block) = extract_between(html, "漫画作者：", "</span>")
        .or_else(|| extract_between(html, "漫畫作者：", "</span>"))
    {
        for chunk in author_block.split("<a").skip(1) {
            if let Some(gt) = chunk.find('>') {
                let rest = &chunk[gt + 1..];
                if let Some(end_a) = rest.find("</a>") {
                    let a = clean_html_text(&rest[..end_a]);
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

    let cover_url = extract_between(html, "class=\"hcover\"", "</div>")
        .and_then(|block| extract_between(&block, "src=\"", "\""))
        .map(|u| normalize_asset_url(&u, canonical_url));

    // Check `#__VIEWSTATE` for LZString-compressed chapter HTML
    let viewstate = extract_input_value_by_id(html, "__VIEWSTATE");
    let chapter_html = if let Some(vs) = viewstate.filter(|s| !s.trim().is_empty()) {
        lz_string_decompress_from_base64(vs.trim())
            .ok_or_else(|| anyhow!("解压漫画柜 __VIEWSTATE 章节列表失败"))?
    } else {
        html.to_string()
    };

    let sections = parse_manhuagui_chapter_sections(&chapter_html, manga_key);
    if sections.is_empty() {
        if html.contains("版权方的要求") || html.contains("版權方的要求") {
            bail!("该漫画在漫画柜已下架或无可用章节");
        }
        bail!("未能在漫画柜页面解析到任何章节");
    }

    let last_update = sections
        .first()
        .and_then(|s| s.volumes.first())
        .map(|v| v.title.clone());
    let total_chapters = sections.iter().map(|s| s.volumes.len()).sum();
    let uri = format!("mhg:{manga_key}");
    let location = sanitize_windows_folder_name(&name);

    Ok(ParsedMangaUrlResult {
        source_label: source_label_for_uri(&uri),
        uri,
        source_key: "mhg".to_string(),
        manga_key: manga_key.to_string(),
        domain: None,
        canonical_url: canonical_url.to_string(),
        name,
        aliases,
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

fn parse_manhuagui_chapter_sections(chapter_html: &str, manga_key: &str) -> Vec<ParsedMangaSection> {
    let mut sections = Vec::new();
    let mut seen = HashSet::new();
    let parts: Vec<&str> = chapter_html.split("<h4").collect();

    if parts.len() > 1 {
        for raw_part in parts.into_iter().skip(1) {
            let Some(gt_idx) = raw_part.find('>') else {
                continue;
            };
            let part = &raw_part[gt_idx + 1..];
            let h4_head = part.split("</h4>").next().unwrap_or("");
            let section_name = extract_between(h4_head, "<span>", "</span>")
                .or_else(|| Some(h4_head.to_string()))
                .map(|s| clean_html_text(&s))
                .filter(|s| !s.is_empty());
            let scoped = part
                .find("chapter-list")
                .and_then(|start| {
                    let rest = &part[start..];
                    rest.rfind("</ul></div>")
                        .map(|end| &rest[..end + "</ul></div>".len()])
                        .or(Some(rest))
                })
                .unwrap_or(part);
            let volumes = extract_manhuagui_links(scoped, manga_key, &mut seen);
            if !volumes.is_empty() {
                sections.push(ParsedMangaSection {
                    name: section_name,
                    volumes,
                });
            }
        }
    }

    if sections.is_empty() {
        let volumes = extract_manhuagui_links(chapter_html, manga_key, &mut seen);
        if !volumes.is_empty() {
            sections.push(ParsedMangaSection {
                name: None,
                volumes,
            });
        }
    }

    sections
}

fn extract_manhuagui_links(
    html: &str,
    manga_key: &str,
    seen: &mut HashSet<String>,
) -> Vec<ParsedMangaVolume> {
    let mut volumes = Vec::new();
    for chunk in html.split("<a ").skip(1) {
        let Some(tag_end) = chunk.find("</a>") else {
            continue;
        };
        let a_tag = &chunk[..tag_end];
        let Some(href) = extract_between(a_tag, "href=\"", "\"") else {
            continue;
        };
        let Some(after_comic) = href.strip_prefix("/comic/") else {
            continue;
        };
        let Some((mid, file_part)) = after_comic.split_once('/') else {
            continue;
        };
        if !manga_key.is_empty() && mid.trim() != manga_key.trim() {
            continue;
        }
        let Some(vid) = file_part.strip_suffix(".html") else {
            continue;
        };
        if vid.is_empty() || !vid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let title = extract_between(a_tag, "title=\"", "\"")
            .map(|t| clean_html_text(&t))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| {
                if let Some(gt) = a_tag.find('>') {
                    clean_html_text(&a_tag[gt + 1..])
                } else {
                    String::new()
                }
            });
        if title.is_empty() || !seen.insert(vid.to_string()) {
            continue;
        }
        volumes.push(ParsedMangaVolume {
            key: vid.to_string(),
            title,
            already_downloaded: false,
            already_queued: false,
        });
    }
    volumes
}

pub(crate) fn resolve_manhuagui_chapter_images(
    manga_key: &str,
    host: &str,
    volume_key: &str,
) -> Result<ChapterImageBatch> {
    let page_url = format!("https://{host}/comic/{manga_key}/{volume_key}.html");
    let referer = format!("https://{host}/comic/{manga_key}/");
    let html = page_http_get_text_with_retry(&page_url, Some(&referer), &[], 2).with_context(|| {
        "连接漫画柜章节页超时（当前 Clash 代理节点 IP 可能被漫画柜/hamreus 图床拦截，请在 Clash 中将 manhuagui.com 与 hamreus.com 固定到台湾/香港/日本/新加坡节点后点击「继续未完队列」或「重试失败章节」）"
    })?;
    parse_manhuagui_chapter_html(&html, &referer)
}

pub fn parse_manhuagui_chapter_html(html: &str, referer: &str) -> Result<ChapterImageBatch> {
    let unpacked = unpack_dean_edwards_from_html(html)?;
    let json_str = extract_between(&unpacked, "SMH.imgData(", ").preInit()")
        .ok_or_else(|| anyhow!("未能在漫画柜章节页面提取 SMH.imgData"))?;
    let val: serde_json::Value =
        serde_json::from_str(&json_str).context("解析漫画柜 SMH.imgData JSON 失败")?;

    let path = val
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("SMH.imgData 缺少 path 字段"))?;
    let files = val
        .get("files")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("SMH.imgData 缺少 files 数组"))?;
    let sl = val
        .get("sl")
        .ok_or_else(|| anyhow!("SMH.imgData 缺少 sl 签名对象"))?;

    let e_val = sl
        .get("e")
        .map(|v| {
            if let Some(n) = v.as_i64() {
                n.to_string()
            } else {
                v.as_str().unwrap_or_default().to_string()
            }
        })
        .unwrap_or_default();
    let m_val = sl
        .get("m")
        .and_then(|v| v.as_str())
        .unwrap_or_default();

    let encoded_path = encode_uri_preserve_slashes(path);
    let mut images = Vec::with_capacity(files.len());
    for item in files {
        let Some(file_name) = item.as_str() else {
            continue;
        };
        let encoded_file = encode_uri_preserve_slashes(file_name);
        images.push(format!(
            "https://eu.hamreus.com{encoded_path}{encoded_file}?e={e_val}&m={m_val}"
        ));
    }

    if images.is_empty() {
        bail!("漫画柜章节图片列表为空");
    }

    Ok(ChapterImageBatch {
        images,
        referer: referer.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_fixture_parses_manhuagui_metadata_and_chapter_images() {
        let html = r#"
            <html>
            <body>
                <div class="book-title"><h1>迷宫饭</h1><h2>Dungeon Meshi</h2></div>
                <div class="hcover"><img src="//cf.mhgui.com/cpic/b/17882.jpg" /></div>
                <ul class="detail-list">
                    <li><span>漫画作者：<a href="/author/9">九井谅子</a></span></li>
                    <li><span>漫画状态：<span>已完结</span></span></li>
                </ul>
                <h4><span>单话</span></h4>
                <div class="chapter-list">
                    <ul>
                        <li><a href="/comic/17882/700002.html" title="第97话 完结"><span>第97话</span></a></li>
                        <li><a href="/comic/17882/700001.html" title="第01话"><span>第01话</span></a></li>
                    </ul>
                </div>
            </body>
            </html>
        "#;
        let parsed =
            parse_manhuagui_html("17882", "https://www.manhuagui.com/comic/17882/", html)
                .expect("parse mhg fixture");
        assert_eq!(parsed.uri, "mhg:17882");
        assert_eq!(parsed.name, "迷宫饭");
        assert_eq!(parsed.aliases, vec!["Dungeon Meshi"]);
        assert_eq!(parsed.authors, vec!["九井谅子"]);
        assert_eq!(parsed.finished, Some(true));
        assert_eq!(parsed.total_chapters, 2);
        assert_eq!(parsed.sections[0].volumes[0].key, "700002");

        let ch_html = r#"
            <script type="text/javascript">
            window["\x65\x76\x61\x6c"](function(p,a,c,k,e,d){return p;}('0.1({"2":"/3/4/5/","6":["7.8.9","a.8.9"],"b":{"c":d,"e":"f"}}).g()',17,17,'SMH|imgData|path|ps3|17882|第97话|files|001|jpg|webp|002|sl|e|1794656860|m|sig97|preInit'.split('|'),0,{}))
            </script>
        "#;
        let batch = parse_manhuagui_chapter_html(ch_html, "https://www.manhuagui.com/comic/17882/")
            .expect("parse mhg chapter");
        assert_eq!(batch.images.len(), 2);
        assert!(batch.images[0].ends_with("/001.jpg.webp?e=1794656860&m=sig97"));
        assert!(batch.images[1].ends_with("/002.jpg.webp?e=1794656860&m=sig97"));
    }
}
