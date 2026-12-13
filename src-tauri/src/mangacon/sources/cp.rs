//! CopyManga (`cp`) source module: metadata, chapter catalog, chapter image decryption,
//! and site-wide recent update feed parsing.

use anyhow::{anyhow, bail, Context, Result};
use std::{collections::HashSet, time::Duration};

use crate::{
    mangacon::{
        crypto_utils::decrypt_copymanga_results,
        database::source_label_for_uri,
        parser::{
            clean_html_text, extract_between, extract_tag_inner, http_get_text,
            normalize_asset_url, ChapterImageBatch, MangaUrlTarget, ParsedMangaSection,
            ParsedMangaUrlResult, ParsedMangaVolume,
        },
    },
    matcher::sanitize_windows_folder_name,
};

pub fn fetch_copymanga_recent_updates_feed() -> HashSet<String> {
    let mut collected = HashSet::new();
    for (idx, offset) in [0usize, 50].into_iter().enumerate() {
        if idx > 0 {
            std::thread::sleep(Duration::from_millis(750));
        }
        for host in ["www.copy20.com", "www.copy4000.com"] {
            let url =
                format!("https://{host}/comics?ordering=-datetime_updated&offset={offset}&limit=50");
            if let Ok(html) = http_get_text(&url, Some(&format!("https://{host}/")), &[]) {
                let page_set = parse_copymanga_recent_updates_html(&html);
                if !page_set.is_empty() {
                    collected.extend(page_set);
                    break;
                }
            }
        }
    }
    collected
}

pub fn parse_copymanga_recent_updates_html(html: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    let unescaped = html
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"");
    for marker in [
        "{'path_word': '",
        "{'path_word':'",
        "{\"path_word\": \"",
        "{\"path_word\":\"",
    ] {
        let quote = if marker.ends_with('\'') { '\'' } else { '"' };
        for chunk in unescaped.split(marker).skip(1) {
            if let Some(end_idx) = chunk.find(quote) {
                let slug = chunk[..end_idx].trim();
                if !slug.is_empty()
                    && slug
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    set.insert(format!("cp:{slug}"));
                }
            }
        }
    }
    for chunk in unescaped.split("href=\"/comic/").skip(1) {
        if let Some(end_idx) = chunk.find(['"', '/', '?']) {
            let slug = chunk[..end_idx].trim();
            if !slug.is_empty()
                && slug
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                set.insert(format!("cp:{slug}"));
            }
        }
    }
    set
}

pub(crate) fn fetch_copymanga(
    target: &MangaUrlTarget,
    canonical_domain: &str,
) -> Result<ParsedMangaUrlResult> {
    let mut hosts_to_try = vec!["www.copy20.com".to_string(), "www.copy4000.com".to_string()];
    if !canonical_domain.is_empty()
        && !canonical_domain.contains("2025copy.com")
        && !hosts_to_try
            .iter()
            .any(|h| h.eq_ignore_ascii_case(canonical_domain))
    {
        hosts_to_try.push(canonical_domain.to_string());
    }
    if let Some(user_host) = &target.user_host {
        if !user_host.contains("2025copy.com")
            && !hosts_to_try
                .iter()
                .any(|h| h.eq_ignore_ascii_case(user_host))
        {
            hosts_to_try.insert(0, user_host.clone());
        }
    }

    let mut last_err = None;
    for (idx, host) in hosts_to_try.into_iter().enumerate() {
        if idx > 0 {
            std::thread::sleep(Duration::from_millis(600));
        }
        let detail_url = format!("https://{host}/comic/{}", target.manga_key);
        match http_get_text(&detail_url, Some(&format!("https://{host}/")), &[]) {
            Ok(html) => {
                let chapters_url = format!(
                    "https://{host}/comicdetail/{}/chapters",
                    target.manga_key
                );
                let dnt = extract_copymanga_dnt(&html);
                let headers = [
                    ("dnts", dnt.as_str()),
                    ("X-Requested-With", "XMLHttpRequest"),
                    ("Accept", "application/json, text/plain, */*"),
                ];
                match http_get_text(&chapters_url, Some(&detail_url), &headers).and_then(
                    |chapters_json_text| {
                        parse_copymanga_html_and_chapters(
                            &target.manga_key,
                            &detail_url,
                            &html,
                            &chapters_json_text,
                        )
                    },
                ) {
                    Ok(res) => return Ok(res),
                    Err(err) => {
                        last_err = Some(err);
                    }
                }
            }
            Err(err) => {
                last_err = Some(err);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow!("无法连接拷贝漫画服务器")))
}

pub(crate) fn extract_copymanga_dnt(html: &str) -> String {
    for id_pat in ["id=\"dnt\"", "id='dnt'"] {
        if let Some(pos) = html.find(id_pat) {
            let tag_rest = &html[pos..];
            let end_tag = tag_rest.find('>').unwrap_or(tag_rest.len().min(120));
            let tag_slice = &tag_rest[..end_tag];
            if let Some(val) = extract_between(tag_slice, "value=\"", "\"")
                .or_else(|| extract_between(tag_slice, "value='", "'"))
            {
                return val.trim().to_string();
            }
        }
    }
    String::new()
}

pub fn parse_copymanga_html_and_chapters(
    manga_key: &str,
    canonical_url: &str,
    html: &str,
    chapters_response_text: &str,
) -> Result<ParsedMangaUrlResult> {
    let raw_name = extract_tag_inner(html, "h6")
        .ok_or_else(|| anyhow!("未能从拷贝漫画页面提取漫画标题"))?;
    let name = clean_html_text(&raw_name);
    if name.is_empty() {
        bail!("拷贝漫画标题为空");
    }

    let ccz = extract_between(html, "var ccz = '", "'")
        .or_else(|| extract_between(html, "var ccz = \"", "\""))
        .or_else(|| extract_between(html, "var ccz='", "'"))
        .or_else(|| extract_between(html, "ccz = '", "'"))
        .ok_or_else(|| anyhow!("未能从拷贝漫画页面提取解密密钥 (ccz)"))?;

    let mut authors = Vec::new();
    for chunk in html.split("href=\"/author/").skip(1) {
        if let Some(after_quote) = chunk.find('>') {
            let rest = &chunk[after_quote + 1..];
            if let Some(end_a) = rest.find("</a>") {
                let author = clean_html_text(&rest[..end_a]);
                if !author.is_empty() && !authors.contains(&author) {
                    authors.push(author);
                }
            }
        }
    }

    let mut aliases = Vec::new();
    for marker in ["別名：", "别名：", "別名:", "别名:"] {
        if let Some(after) = html.split(marker).nth(1) {
            if let Some(val_block) = extract_between(after, ">", "<")
                .or_else(|| after.split('<').next().map(String::from))
            {
                let cleaned = clean_html_text(&val_block);
                for part in cleaned.split([',', '，', '/', '、', ';', '；']) {
                    let p = part.trim();
                    if !p.is_empty() && p != name && !aliases.iter().any(|x| x == p) {
                        aliases.push(p.to_string());
                    }
                }
            }
            if !aliases.is_empty() {
                break;
            }
        }
    }

    let finished = if html.contains(">已完結<") || html.contains(">已完结<") {
        Some(true)
    } else if html.contains(">連載中<") || html.contains(">连载中<") {
        Some(false)
    } else {
        None
    };

    let cover_url = extract_between(html, "class=\"comicParticulars-left-img\"", "</div>")
        .and_then(|block| {
            extract_between(&block, "data-src=\"", "\"")
                .or_else(|| extract_between(&block, "src=\"", "\""))
        })
        .map(|u| normalize_asset_url(&u, canonical_url));

    let resp_json: serde_json::Value = serde_json::from_str(chapters_response_text)
        .context("解析拷贝漫画章节接口 JSON 失败")?;
    let encrypted_results = resp_json
        .get("results")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            let msg = resp_json
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("未返回 results 字段");
            anyhow!("拷贝漫画章节接口返回异常: {msg}")
        })?;

    let decrypted_json_str = decrypt_copymanga_results(encrypted_results, &ccz)?;
    let decrypted_val: serde_json::Value =
        serde_json::from_str(&decrypted_json_str).context("解析解密后的拷贝漫画章节数据失败")?;

    let groups_obj = decrypted_val
        .get("groups")
        .and_then(|v| v.as_object())
        .ok_or_else(|| anyhow!("拷贝漫画章节数据缺少 groups 字段"))?;

    let mut sections = Vec::new();
    let mut last_update = None;

    for (_group_key, group_val) in groups_obj {
        let group_name = group_val
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != "默認" && s != "默认");

        let mut volumes = Vec::new();
        if let Some(chapters_arr) = group_val.get("chapters").and_then(|v| v.as_array()) {
            for ch in chapters_arr {
                let Some(id) = ch.get("id").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(title) = ch.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let clean_title = clean_html_text(title);
                if id.trim().is_empty() || clean_title.is_empty() {
                    continue;
                }
                last_update = Some(clean_title.clone());
                volumes.push(ParsedMangaVolume {
                    key: id.trim().to_string(),
                    title: clean_title,
                    already_downloaded: false,
                    already_queued: false,
                });
            }
        }
        if !volumes.is_empty() {
            sections.push(ParsedMangaSection {
                name: group_name,
                volumes,
            });
        }
    }

    if sections.is_empty() {
        bail!("未能在拷贝漫画页面解析到任何可下载章节");
    }

    let total_chapters = sections.iter().map(|s| s.volumes.len()).sum();
    let uri = format!("cp:{manga_key}");
    let location = sanitize_windows_folder_name(&name);

    Ok(ParsedMangaUrlResult {
        source_label: source_label_for_uri(&uri),
        uri,
        source_key: "cp".to_string(),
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

pub fn parse_copymanga_chapter_html(html: &str, referer: &str) -> Result<ChapterImageBatch> {
    let cct = extract_between(html, "var cct = '", "'")
        .or_else(|| extract_between(html, "var cct = \"", "\""))
        .or_else(|| extract_between(html, "var cct='", "'"))
        .ok_or_else(|| anyhow!("未能在拷贝漫画章节页面提取解密密钥 (cct)"))?;
    let content_key = extract_between(html, "var contentKey = '", "'")
        .or_else(|| extract_between(html, "var contentKey = \"", "\""))
        .or_else(|| extract_between(html, "var contentKey='", "'"))
        .ok_or_else(|| anyhow!("未能在拷贝漫画章节页面提取 contentKey"))?;

    if content_key.trim().is_empty() {
        bail!("拷贝漫画当前代理节点 IP 已被站方临时限流（contentKey 为空，通常持续约 1 小时），请在 Clash 中切换其他代理节点后点击「重试失败任务」");
    }

    let decrypted_str = decrypt_copymanga_results(&content_key, &cct)?;
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(&decrypted_str).context("解析拷贝漫画解密图片 JSON 失败")?;
    let images: Vec<String> = arr
        .iter()
        .filter_map(|item| item.get("url").and_then(|v| v.as_str()))
        .map(|u| u.replace(".c800x.", ".c1500x."))
        .collect();
    if images.is_empty() {
        bail!("拷贝漫画章节图片列表为空");
    }
    Ok(ChapterImageBatch {
        images,
        referer: referer.to_string(),
    })
}

pub(crate) fn resolve_copymanga_chapter_images(
    manga_key: &str,
    host: &str,
    volume_key: &str,
) -> Result<ChapterImageBatch> {
    let mut hosts_to_try = vec!["www.copy20.com".to_string(), "www.copy4000.com".to_string()];
    if !host.is_empty()
        && !host.contains("2025copy.com")
        && !hosts_to_try.iter().any(|h| h.eq_ignore_ascii_case(host))
    {
        hosts_to_try.insert(0, host.to_string());
    }

    let mut saw_empty_content_key = false;
    for (idx, h) in hosts_to_try.into_iter().enumerate() {
        if idx > 0 {
            std::thread::sleep(Duration::from_millis(800));
        }
        let referer = format!("https://{h}/comic/{manga_key}");
        let page_url = format!("https://{h}/comic/{manga_key}/chapter/{volume_key}");
        if let Ok(html) = http_get_text(&page_url, Some(&referer), &[("Cookie", "webp=1")]) {
            match parse_copymanga_chapter_html(&html, &referer) {
                Ok(batch) => return Ok(batch),
                Err(err) => {
                    if err.to_string().contains("contentKey 为空") {
                        saw_empty_content_key = true;
                    }
                }
            }
        }
    }

    if saw_empty_content_key {
        bail!("拷贝漫画当前代理节点 IP 已被站方临时限流（contentKey 为空，通常持续约 1 小时），请在 Clash 中切换其他代理节点后点击「重试失败任务」");
    }
    bail!("无法从拷贝漫画获取章节图片列表，请检查代理节点后点击「重试失败任务」")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mangacon::crypto_utils::encrypt_copymanga_results_for_test;

    #[test]
    fn offline_fixture_parses_copymanga_metadata_and_encrypted_chapters() {
        let key = "xxxmanga.woo.key";
        let iv = "0123456789abcdef";
        let chapters_plain = r#"{
            "groups": {
                "default": {
                    "name": "默認",
                    "chapters": [
                        {"id": "uuid-ch-1", "name": "第01话 旅途开始"},
                        {"id": "uuid-ch-2", "name": "第02话 魔法使"}
                    ]
                },
                "tankobon": {
                    "name": "单行本",
                    "chapters": [
                        {"id": "uuid-vol-1", "name": "第01卷"}
                    ]
                }
            }
        }"#;
        let encrypted = encrypt_copymanga_results_for_test(chapters_plain, key, iv);
        let chapters_api_json = serde_json::json!({
            "code": 200,
            "message": "OK",
            "results": encrypted
        })
        .to_string();

        let html = format!(
            r#"
            <html>
            <body>
                <span id="dnt" value="7"></span>
                <div class="comicParticulars-left-img"><img data-src="//img.copy20.com/cover/frieren.jpg" /></div>
                <h6>葬送的芙莉莲</h6>
                <li>別名：<span>葬送的芙莉蓮 / Sousou no Frieren</span></li>
                <li>作者：<a href="/author/yamada">山田钟人</a><a href="/author/abe">阿部司</a></li>
                <li>狀態：<span>連載中</span></li>
                <script>var ccz = '{key}';</script>
            </body>
            </html>
            "#
        );

        let parsed = parse_copymanga_html_and_chapters(
            "zangsongdefulilian",
            "https://www.copy20.com/comic/zangsongdefulilian",
            &html,
            &chapters_api_json,
        )
        .expect("parse cp fixture");
        assert_eq!(parsed.uri, "cp:zangsongdefulilian");
        assert_eq!(parsed.name, "葬送的芙莉莲");
        assert_eq!(parsed.authors, vec!["山田钟人", "阿部司"]);
        assert_eq!(parsed.aliases, vec!["葬送的芙莉蓮", "Sousou no Frieren"]);
        assert_eq!(parsed.finished, Some(false));
        assert_eq!(
            parsed.cover_url.as_deref(),
            Some("https://img.copy20.com/cover/frieren.jpg")
        );
        assert_eq!(parsed.total_chapters, 3);
        assert_eq!(extract_copymanga_dnt(&html), "7");
    }

    #[test]
    fn offline_fixture_parses_copymanga_chapter_images_and_upgrades_resolution() {
        let key = "xxxmanga.woo.key";
        let iv = "abcdef0123456789";
        let img_json = r#"[
            {"url": "https://hi77-overseas.mangafuna.xyz/p/001.jpg.c800x.webp"},
            {"url": "https://hi77-overseas.mangafuna.xyz/p/002.jpg.c800x.webp"}
        ]"#;
        let content_key = encrypt_copymanga_results_for_test(img_json, key, iv);
        let html = format!(
            r#"<script>var cct = '{key}'; var contentKey = '{content_key}';</script>"#
        );

        let batch = parse_copymanga_chapter_html(
            &html,
            "https://www.copy20.com/comic/zangsongdefulilian",
        )
        .expect("parse cp chapter");
        assert_eq!(batch.images.len(), 2);
        assert_eq!(
            batch.images[0],
            "https://hi77-overseas.mangafuna.xyz/p/001.jpg.c1500x.webp"
        );
        assert_eq!(
            batch.images[1],
            "https://hi77-overseas.mangafuna.xyz/p/002.jpg.c1500x.webp"
        );

        // Empty contentKey signals IP rate limit
        let limited_html = format!(r#"<script>var cct = '{key}'; var contentKey = '';</script>"#);
        let err = parse_copymanga_chapter_html(&limited_html, "https://www.copy20.com/")
            .unwrap_err()
            .to_string();
        assert!(err.contains("contentKey 为空"));
    }
}
