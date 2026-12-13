//! Online manga discovery engine (CopyManga + Manhuagui ranking, latest updates,
//! category browsing, and cross-site keyword search) with real-time library deduplication
//! and local 320px cover thumbnail caching.

use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use crate::{
    cover::get_or_fetch_remote_covers,
    mangacon::{
        batch_bind::parse_manhuagui_search_html,
        crypto_utils::python_dict_list_to_json,
        database::source_label_for_uri,
        dedup_index::{DedupeMatchInfo, DedupeStatus, LibraryDedupeIndex, SimilarLibraryMatch},
        parser::{
            clean_html_text, encode_uri_component, extract_between, fast_http_get_text,
            page_http_get_text, page_http_get_text_with_retry,
            read_package_domains_from_mangacon_db,
        },
        similarity::same_manga_similarity,
    },
};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverQuery {
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub keyword: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub theme: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default = "default_page")]
    pub page: u32,
    #[serde(default = "default_hide_existing")]
    pub hide_existing: bool,
}

fn default_mode() -> String {
    "ranking".to_string()
}

fn default_source() -> String {
    "all".to_string()
}

fn default_page() -> u32 {
    1
}

fn default_hide_existing() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverSourceVariant {
    pub uri: String,
    pub source_key: String,
    pub source_label: String,
    pub canonical_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverComicItem {
    pub uri: String,
    pub source_key: String,
    pub source_label: String,
    pub canonical_url: String,
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_local_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popularity: Option<u64>,
    #[serde(default)]
    pub sources: Vec<DiscoverSourceVariant>,
    pub dedupe: DedupeMatchInfo,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub similar_matches: Vec<SimilarLibraryMatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverCatalogResponse {
    pub items: Vec<DiscoverComicItem>,
    pub page: u32,
    pub has_more: bool,
    pub total_before_filter: usize,
    pub hidden_duplicate_count: usize,
    #[serde(default)]
    pub site_warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct RawDiscoverHit {
    uri: String,
    source_key: String,
    canonical_url: String,
    name: String,
    aliases: Vec<String>,
    authors: Vec<String>,
    cover_url: Option<String>,
    latest_hint: Option<String>,
    finished: Option<bool>,
    popularity: Option<u64>,
}

struct SiteFetchOutcome {
    hits: Vec<RawDiscoverHit>,
    has_more: bool,
    warning: Option<String>,
}

pub fn discover_online_catalog(
    query: &DiscoverQuery,
    mangacon_db_path: Option<&Path>,
    library_db_path: Option<&Path>,
    bookshelf_root: Option<&Path>,
) -> DiscoverCatalogResponse {
    let active_extras = crate::mangacon::worker_state::get_active_extra_bookshelf_roots();
    discover_online_catalog_with_extras(
        query,
        mangacon_db_path,
        library_db_path,
        bookshelf_root,
        &active_extras,
    )
}

pub fn discover_online_catalog_with_extras(
    query: &DiscoverQuery,
    mangacon_db_path: Option<&Path>,
    library_db_path: Option<&Path>,
    bookshelf_root: Option<&Path>,
    extra_roots: &[PathBuf],
) -> DiscoverCatalogResponse {
    let page = query.page.max(1);
    let source = query.source.trim().to_ascii_lowercase();
    let want_cp = source.is_empty() || source == "all" || source == "cp";
    let want_mhg = source.is_empty() || source == "all" || source == "mhg";

    let package_domains = mangacon_db_path
        .and_then(|p| read_package_domains_from_mangacon_db(p).ok())
        .unwrap_or_default();
    let cp_pref = package_domains.get("cp").map(String::as_str);
    let mhg_pref = package_domains.get("mhg").map(String::as_str);

    let mut cp_outcome = SiteFetchOutcome {
        hits: Vec::new(),
        has_more: false,
        warning: None,
    };
    let mut mhg_outcome = SiteFetchOutcome {
        hits: Vec::new(),
        has_more: false,
        warning: None,
    };

    std::thread::scope(|scope| {
        let cp_job = want_cp.then(|| scope.spawn(|| fetch_copymanga_discover(query, page, cp_pref)));
        let mhg_job =
            want_mhg.then(|| scope.spawn(|| fetch_manhuagui_discover(query, page, mhg_pref)));

        if let Some(h) = cp_job {
            if let Ok(out) = h.join() {
                cp_outcome = out;
            }
        }
        if let Some(h) = mhg_job {
            if let Ok(out) = h.join() {
                mhg_outcome = out;
            }
        }
    });

    let mut site_warnings = Vec::new();
    if let Some(w) = cp_outcome.warning {
        site_warnings.push(w);
    }
    if let Some(w) = mhg_outcome.warning {
        site_warnings.push(w);
    }

    let has_more = cp_outcome.has_more || mhg_outcome.has_more;
    let merged = merge_cross_site_hits(cp_outcome.hits, mhg_outcome.hits);
    let dedupe_index = LibraryDedupeIndex::get_or_load_cached_with_extras(
        mangacon_db_path,
        library_db_path,
        bookshelf_root,
        extra_roots,
    );

    let mut annotated: Vec<DiscoverComicItem> = merged
        .into_iter()
        .map(|mut item| {
            let mut best_dedupe =
                dedupe_index.check(&item.uri, &item.name, &item.aliases, &item.authors);
            if best_dedupe.status == DedupeStatus::New {
                for variant in &item.sources {
                    if variant.uri == item.uri {
                        continue;
                    }
                    let alt = dedupe_index.check(
                        &variant.uri,
                        &item.name,
                        &item.aliases,
                        &item.authors,
                    );
                    if alt.status != DedupeStatus::New {
                        best_dedupe = alt;
                        break;
                    }
                }
            }
            item.dedupe = best_dedupe;
            item.similar_matches = dedupe_index.find_similar_matches(
                &item.uri,
                &item.name,
                &item.aliases,
                &item.authors,
                4,
            );
            item
        })
        .collect();

    let total_before_filter = annotated.len();
    let mut hidden_duplicate_count = 0usize;
    if query.hide_existing {
        annotated.retain(|item| {
            let is_definite_existing = matches!(
                item.dedupe.status,
                DedupeStatus::InLibrary | DedupeStatus::InQueue
            ) || (item.dedupe.status == DedupeStatus::SuspectedDuplicate
                && item.dedupe.similarity.unwrap_or(0.0) >= 0.92);
            if is_definite_existing {
                hidden_duplicate_count += 1;
                false
            } else {
                true
            }
        });
    }

    if let Some(root) = bookshelf_root.filter(|p| !p.as_os_str().is_empty()) {
        let cover_jobs: Vec<(String, Option<String>)> = annotated
            .iter()
            .filter_map(|item| {
                let url = item.cover_url.as_ref()?.trim();
                if url.is_empty() {
                    return None;
                }
                Some((url.to_string(), Some(item.canonical_url.clone())))
            })
            .collect();
        let cached = get_or_fetch_remote_covers(root, &cover_jobs);
        for item in &mut annotated {
            if let Some(ref url) = item.cover_url {
                if let Some(local) = cached.get(url.trim()) {
                    item.cover_local_path = Some(local.clone());
                }
            }
        }
    }

    DiscoverCatalogResponse {
        items: annotated,
        page,
        has_more,
        total_before_filter,
        hidden_duplicate_count,
        site_warnings,
    }
}

fn merge_cross_site_hits(
    cp_hits: Vec<RawDiscoverHit>,
    mhg_hits: Vec<RawDiscoverHit>,
) -> Vec<DiscoverComicItem> {
    let mut items: Vec<DiscoverComicItem> = Vec::with_capacity(cp_hits.len() + mhg_hits.len());

    let make_variant = |hit: &RawDiscoverHit| DiscoverSourceVariant {
        uri: hit.uri.clone(),
        source_key: hit.source_key.clone(),
        source_label: source_label_for_uri(&hit.uri),
        canonical_url: hit.canonical_url.clone(),
        latest_hint: hit.latest_hint.clone(),
        finished: hit.finished,
        cover_url: hit.cover_url.clone(),
    };

    let to_item = |hit: RawDiscoverHit| -> DiscoverComicItem {
        let variant = make_variant(&hit);
        DiscoverComicItem {
            source_label: source_label_for_uri(&hit.uri),
            uri: hit.uri,
            source_key: hit.source_key,
            canonical_url: hit.canonical_url,
            name: hit.name,
            aliases: hit.aliases,
            authors: hit.authors,
            cover_url: hit.cover_url,
            cover_local_path: None,
            latest_hint: hit.latest_hint,
            finished: hit.finished,
            popularity: hit.popularity,
            sources: vec![variant],
            dedupe: DedupeMatchInfo::brand_new(),
            similar_matches: Vec::new(),
        }
    };

    // Interleave unmatched mhg items cleanly after merging same-manga matches into cp items
    for hit in cp_hits {
        items.push(to_item(hit));
    }

    let mut unmatched_mhg: Vec<DiscoverComicItem> = Vec::new();
    for hit in mhg_hits {
        let mut merged_into: Option<usize> = None;
        let mut best_sim = 0.0f32;
        for (idx, existing) in items.iter().enumerate() {
            if let Some((sim, _)) = same_manga_similarity(
                &existing.name,
                &existing.aliases,
                &existing.authors,
                Some(&existing.uri),
                &hit.name,
                &hit.aliases,
                &hit.authors,
                Some(&hit.uri),
            ) {
                if sim >= 0.90 && sim > best_sim {
                    best_sim = sim;
                    merged_into = Some(idx);
                }
            }
        }

        if let Some(idx) = merged_into {
            let target = &mut items[idx];
            if !target.sources.iter().any(|s| s.uri == hit.uri) {
                target.sources.push(make_variant(&hit));
            }
            for alias in std::iter::once(hit.name).chain(hit.aliases) {
                if !alias.eq_ignore_ascii_case(&target.name)
                    && !target.aliases.iter().any(|a| a == &alias)
                {
                    target.aliases.push(alias);
                }
            }
            for author in hit.authors {
                if !target.authors.iter().any(|a| a == &author) {
                    target.authors.push(author);
                }
            }
            if target.latest_hint.is_none() {
                target.latest_hint = hit.latest_hint;
            }
            if target.finished.is_none() {
                target.finished = hit.finished;
            }
            if target.cover_url.is_none() {
                target.cover_url = hit.cover_url;
            }
        } else {
            unmatched_mhg.push(to_item(hit));
        }
    }

    if items.is_empty() {
        return unmatched_mhg;
    }
    if unmatched_mhg.is_empty() {
        return items;
    }

    // Interleave 2 cp items : 1 mhg item so both sites are visible without drowning cp 1500px originals
    let mut combined = Vec::with_capacity(items.len() + unmatched_mhg.len());
    let mut cp_iter = items.into_iter();
    let mut mhg_iter = unmatched_mhg.into_iter();
    loop {
        let mut progressed = false;
        for _ in 0..2 {
            if let Some(c) = cp_iter.next() {
                combined.push(c);
                progressed = true;
            }
        }
        if let Some(m) = mhg_iter.next() {
            combined.push(m);
            progressed = true;
        }
        if !progressed {
            break;
        }
    }
    combined
}

// ============================================================================
// CopyManga (`cp`) Discovery Fetcher & Parsers
// ============================================================================

fn copymanga_hosts(preferred_host: Option<&str>) -> Vec<String> {
    let mut hosts = vec!["www.copy20.com".to_string(), "www.copy4000.com".to_string()];
    if let Some(pref) = preferred_host.map(str::trim).filter(|s| !s.is_empty()) {
        if !pref.contains("2025copy.com") && !hosts.iter().any(|h| h.eq_ignore_ascii_case(pref)) {
            hosts.push(pref.to_string());
        }
    }
    hosts
}

fn map_cp_region(region: Option<&str>) -> Option<&'static str> {
    match region?.trim().to_ascii_lowercase().as_str() {
        "japan" => Some("0"),
        "korea" => Some("1"),
        "west" => Some("2"),
        _ => None,
    }
}

fn build_copymanga_catalog_params(query: &DiscoverQuery, page: u32, limit: usize) -> String {
    let mode = query.mode.trim().to_ascii_lowercase();
    let offset = (page.saturating_sub(1) as usize) * limit;
    let ordering = if mode == "latest" {
        "-datetime_updated"
    } else {
        "-popular"
    };
    let mut params = format!("ordering={ordering}&offset={offset}&limit={limit}");
    if let Some(region_code) = map_cp_region(query.region.as_deref()) {
        params.push_str(&format!("&region={region_code}"));
    }
    if let Some(theme) = map_cp_theme(query.theme.as_deref()) {
        params.push_str(&format!("&theme={theme}"));
    } else if query
        .region
        .as_deref()
        .is_some_and(|r| r.eq_ignore_ascii_case("china"))
    {
        params.push_str("&theme=guochan");
    }
    if let Some(st) = map_cp_status(query.status.as_deref()) {
        params.push_str(&format!("&status={st}"));
    }
    params
}

fn map_cp_theme(theme: Option<&str>) -> Option<&'static str> {
    match theme?.trim().to_ascii_lowercase().as_str() {
        "rexue" => Some("rexue"),
        "qihuan" => Some("qihuan"),
        "lianai" => Some("aiqing"),
        "gaoxiao" => Some("huanlexiang"),
        "xuanyi" => Some("xuanyi"),
        "kehuan" => Some("kehuan"),
        "xiaoyuan" => Some("xiaoyuan"),
        "yishijie" => Some("yishijie"),
        "maoxian" => Some("maoxian"),
        "kongbu" => Some("kongbu"),
        "shenghuo" => Some("shenghuo"),
        _ => None,
    }
}

fn map_cp_status(status: Option<&str>) -> Option<&'static str> {
    match status?.trim().to_ascii_lowercase().as_str() {
        "ongoing" => Some("0"),
        "completed" => Some("1"),
        _ => None,
    }
}

fn fetch_copymanga_discover(
    query: &DiscoverQuery,
    page: u32,
    preferred_host: Option<&str>,
) -> SiteFetchOutcome {
    let hosts = copymanga_hosts(preferred_host);
    let mode = query.mode.trim().to_ascii_lowercase();
    let keyword = query.keyword.as_deref().map(str::trim).unwrap_or("");
    let limit = 24usize;
    let offset = (page.saturating_sub(1) as usize) * limit;

    if mode == "search" && !keyword.is_empty() {
        let encoded = encode_uri_component(keyword);
        for host in hosts {
            let url = format!(
                "https://{host}/api/kb/web/searchcl/comics?offset={offset}&platform=2&limit={limit}&q={encoded}&q_type="
            );
            let referer = format!("https://{host}/search");
            if let Ok(text) = fast_http_get_text(
                &url,
                Some(&referer),
                &[
                    ("Accept", "application/json, text/javascript, */*; q=0.01"),
                    ("X-Requested-With", "XMLHttpRequest"),
                ],
            ) {
                if let Ok((hits, has_more)) =
                    parse_copymanga_discover_search_json(&text, &host, offset, limit)
                {
                    return SiteFetchOutcome {
                        hits,
                        has_more,
                        warning: None,
                    };
                }
            }
        }
        return SiteFetchOutcome {
            hits: Vec::new(),
            has_more: false,
            warning: Some("拷贝漫画搜索接口连接超时或返回异常".to_string()),
        };
    }

    let params = build_copymanga_catalog_params(query, page, limit);

    for host in hosts {
        let url = format!("https://{host}/comics?{params}");
        let referer = format!("https://{host}/comics");
        if let Ok(html) = page_http_get_text(&url, Some(&referer), &[]) {
            let (hits, has_more) = parse_copymanga_catalog_html(&html, &host);
            if !hits.is_empty() || html.contains("exemptComic") {
                return SiteFetchOutcome {
                    hits,
                    has_more,
                    warning: None,
                };
            }
        }
    }

    SiteFetchOutcome {
        hits: Vec::new(),
        has_more: false,
        warning: Some("拷贝漫画榜单/分类页暂时无法连接，请检查网络或代理设置".to_string()),
    }
}

pub(crate) fn parse_copymanga_discover_search_json(
    json_text: &str,
    host: &str,
    offset: usize,
    limit: usize,
) -> anyhow::Result<(Vec<RawDiscoverHit>, bool)> {
    let v: serde_json::Value = serde_json::from_str(json_text)?;
    let results = v.get("results").unwrap_or(&v);
    let total = results.get("total").and_then(|t| t.as_u64()).unwrap_or(0) as usize;
    let list = results
        .get("list")
        .and_then(|l| l.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::with_capacity(list.len());
    let mut seen = HashSet::new();
    for item in list {
        let Some(pw) = item.get("path_word").and_then(|s| s.as_str()) else {
            continue;
        };
        let pw = pw.trim();
        if pw.is_empty() || !seen.insert(pw.to_string()) {
            continue;
        }
        let name = item
            .get("name")
            .and_then(|s| s.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let mut aliases = Vec::new();
        if let Some(alias) = item.get("alias").and_then(|s| s.as_str()) {
            for part in alias.split([',', '，', '/', '、', ';']) {
                let p = part.trim();
                if !p.is_empty() && p != name && !aliases.iter().any(|x| x == p) {
                    aliases.push(p.to_string());
                }
            }
        }
        let mut authors = Vec::new();
        if let Some(arr) = item.get("author").and_then(|a| a.as_array()) {
            for a in arr {
                if let Some(an) = a.get("name").and_then(|s| s.as_str()) {
                    let t = an.trim();
                    if !t.is_empty() && !authors.iter().any(|x| x == t) {
                        authors.push(t.to_string());
                    }
                }
            }
        }
        let cover_url = item
            .get("cover")
            .and_then(|s| s.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let popularity = item.get("popular").and_then(|p| p.as_u64());
        let latest_hint = item
            .get("datetime_updated")
            .and_then(|s| s.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|d| format!("更新 {d}"));

        out.push(RawDiscoverHit {
            uri: format!("cp:{pw}"),
            source_key: "cp".to_string(),
            canonical_url: format!("https://{host}/comic/{pw}"),
            name,
            aliases,
            authors,
            cover_url,
            latest_hint,
            finished: None,
            popularity,
        });
    }

    let has_more = if total > 0 {
        offset + out.len() < total
    } else {
        out.len() >= limit
    };
    Ok((out, has_more))
}

pub(crate) fn parse_copymanga_catalog_html(html: &str, host: &str) -> (Vec<RawDiscoverHit>, bool) {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // Strategy A: Embedded `list="[...]"` attribute on `<div class="row exemptComic-box" list="...">`
    if let Some(raw_list) = extract_between(html, " list=\"[", "]\"")
        .or_else(|| extract_between(html, "\tlist=\"[", "]\""))
    {
        let unescaped = format!(
            "[{}]",
            raw_list
                .replace("&quot;", "\"")
                .replace("&#x27;", "'")
                .replace("&#39;", "'")
                .replace("&amp;", "&")
        );
        if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&unescaped) {
            for item in arr {
                push_cp_catalog_json_item(&item, host, &mut seen, &mut out);
            }
        } else {
            // CopyManga often renders Python dict repr with single quotes: `[{'name': '...', 'path_word': '...'}]`
            let json_like = python_dict_list_to_json(&unescaped);
            if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&json_like) {
                for item in arr {
                    push_cp_catalog_json_item(&item, host, &mut seen, &mut out);
                }
            }
        }
    }

    // Strategy B: Fallback DOM scrape of `<div class="... exemptComicItem` cards
    if out.is_empty() {
        for chunk in html.split("exemptComicItem").skip(1) {
            let card = chunk.split("exemptComicItem").next().unwrap_or(chunk);
            let Some(slug_raw) = extract_between(card, "href=\"/comic/", "\"") else {
                continue;
            };
            let slug = slug_raw
                .split(['/', '?', '#'])
                .next()
                .unwrap_or("")
                .trim();
            if slug.is_empty() || !seen.insert(slug.to_string()) {
                continue;
            }
            let name = extract_between(card, "class=\"twoLines\"", "</p>")
                .and_then(|s| s.split_once('>').map(|(_, rest)| clean_html_text(rest)))
                .or_else(|| extract_between(card, "title=\"", "\"").map(|s| clean_html_text(&s)))
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let cover_url = extract_between(card, "data-src=\"", "\"")
                .or_else(|| extract_between(card, "src=\"", "\""))
                .filter(|u| u.starts_with("http"));
            let mut authors = Vec::new();
            if let Some(a_block) = extract_between(card, "exemptComicItem-txt-span", "</span>") {
                for part in a_block.split("<a").skip(1) {
                    if let Some(gt) = part.find('>') {
                        if let Some(end_a) = part[gt + 1..].find("</a>") {
                            let au = clean_html_text(&part[gt + 1..gt + 1 + end_a]);
                            if !au.is_empty() && !authors.contains(&au) {
                                authors.push(au);
                            }
                        }
                    }
                }
            }
            out.push(RawDiscoverHit {
                uri: format!("cp:{slug}"),
                source_key: "cp".to_string(),
                canonical_url: format!("https://{host}/comic/{slug}"),
                name,
                aliases: Vec::new(),
                authors,
                cover_url,
                latest_hint: None,
                finished: None,
                popularity: None,
            });
        }
    }

    let has_more = out.len() >= 20 || html.contains("page-all") || html.contains("class=\"next\"");
    (out, has_more)
}

fn push_cp_catalog_json_item(
    item: &serde_json::Value,
    host: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<RawDiscoverHit>,
) {
    let Some(pw) = item.get("path_word").and_then(|v| v.as_str()) else {
        return;
    };
    let pw = pw.trim();
    if pw.is_empty() || !seen.insert(pw.to_string()) {
        return;
    }
    let name = item
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if name.is_empty() {
        return;
    }
    let mut authors = Vec::new();
    if let Some(arr) = item.get("author").and_then(|v| v.as_array()) {
        for a in arr {
            if let Some(an) = a.get("name").and_then(|s| s.as_str()) {
                let t = an.trim();
                if !t.is_empty() && !authors.iter().any(|x| x == t) {
                    authors.push(t.to_string());
                }
            }
        }
    }
    let cover_url = item
        .get("cover")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let popularity = item.get("popular").and_then(|v| v.as_u64());
    let latest_hint = item
        .get("datetime_updated")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|d| format!("更新 {d}"));

    out.push(RawDiscoverHit {
        uri: format!("cp:{pw}"),
        source_key: "cp".to_string(),
        canonical_url: format!("https://{host}/comic/{pw}"),
        name,
        aliases: Vec::new(),
        authors,
        cover_url,
        latest_hint,
        finished: None,
        popularity,
    });
}

// ============================================================================
// Manhuagui (`mhg`) Discovery Fetcher & Parsers
// ============================================================================

fn manhuagui_hosts(preferred_host: Option<&str>) -> Vec<String> {
    let mut hosts = vec![
        "www.manhuagui.com".to_string(),
        "tw.manhuagui.com".to_string(),
    ];
    if let Some(pref) = preferred_host.map(str::trim).filter(|s| !s.is_empty()) {
        if !hosts.iter().any(|h| h.eq_ignore_ascii_case(pref)) {
            hosts.push(pref.to_string());
        }
    }
    hosts
}

fn map_mhg_region(region: Option<&str>) -> Option<&'static str> {
    match region?.trim().to_ascii_lowercase().as_str() {
        "japan" => Some("japan"),
        "korea" => Some("korea"),
        "china" => Some("china"),
        "west" => Some("europe"),
        _ => None,
    }
}

fn map_mhg_theme(theme: Option<&str>) -> Option<&'static str> {
    match theme?.trim().to_ascii_lowercase().as_str() {
        "rexue" => Some("rexue"),
        "qihuan" => Some("mohuan"),
        "lianai" => Some("aiqing"),
        "gaoxiao" => Some("gaoxiao"),
        "xuanyi" => Some("xuanyi"),
        "kehuan" => Some("kehuan"),
        "xiaoyuan" => Some("xiaoyuan"),
        "yishijie" => Some("qihuan"),
        "maoxian" => Some("maoxian"),
        "kongbu" => Some("kongbu"),
        "shenghuo" => Some("shenghuo"),
        _ => None,
    }
}

fn map_mhg_status(status: Option<&str>) -> Option<&'static str> {
    match status?.trim().to_ascii_lowercase().as_str() {
        "ongoing" => Some("lianzai"),
        "completed" => Some("wanjie"),
        _ => None,
    }
}

fn fetch_manhuagui_discover(
    query: &DiscoverQuery,
    page: u32,
    preferred_host: Option<&str>,
) -> SiteFetchOutcome {
    let hosts = manhuagui_hosts(preferred_host);
    let mode = query.mode.trim().to_ascii_lowercase();
    let keyword = query.keyword.as_deref().map(str::trim).unwrap_or("");

    if mode == "search" && !keyword.is_empty() {
        let encoded = encode_uri_component(keyword);
        let path = if page <= 1 {
            format!("/s/{encoded}.html")
        } else {
            format!("/s/{encoded}_p{page}.html")
        };
        if let Some(host) = hosts.into_iter().next() {
            let url = format!("https://{host}{path}");
            let referer = format!("https://{host}/");
            if let Ok(html) = page_http_get_text_with_retry(&url, Some(&referer), &[], 2) {
                if html.contains("book-result")
                    || html.contains("manhuagui")
                    || html.contains("mhgui")
                {
                    let parsed_hits = parse_manhuagui_search_html(&html);
                    let hits: Vec<RawDiscoverHit> = parsed_hits
                        .into_iter()
                        .map(|h| {
                            let id = h.uri.strip_prefix("mhg:").unwrap_or(&h.uri);
                            RawDiscoverHit {
                                canonical_url: format!("https://{host}/comic/{id}/"),
                                uri: h.uri,
                                source_key: h.source_key,
                                name: h.name,
                                aliases: h.aliases,
                                authors: h.authors,
                                cover_url: h.cover_url,
                                latest_hint: h.latest_hint,
                                finished: h.finished,
                                popularity: None,
                            }
                        })
                        .collect();
                    let has_more = html.contains(&format!("_p{}.html", page + 1))
                        || hits.len() >= 18;
                    return SiteFetchOutcome {
                        hits,
                        has_more,
                        warning: None,
                    };
                }
            }
        }
        return SiteFetchOutcome {
            hits: Vec::new(),
            has_more: false,
            warning: Some("漫画柜搜索超时（请检查代理节点是否放行 manhuagui.com）".to_string()),
        };
    }

    let mut segs: Vec<&str> = Vec::new();
    if let Some(r) = map_mhg_region(query.region.as_deref()) {
        segs.push(r);
    }
    if let Some(t) = map_mhg_theme(query.theme.as_deref()) {
        segs.push(t);
    }
    if let Some(s) = map_mhg_status(query.status.as_deref()) {
        segs.push(s);
    }

    let sort = if mode == "latest" { "update" } else { "view" };
    let path = if segs.is_empty() {
        if page <= 1 {
            format!("/list/{sort}.html")
        } else {
            format!("/list/{sort}_p{page}.html")
        }
    } else {
        let joined = segs.join("_");
        if page <= 1 {
            format!("/list/{joined}/{sort}.html")
        } else {
            format!("/list/{joined}/{sort}_p{page}.html")
        }
    };

    if let Some(host) = hosts.into_iter().next() {
        let url = format!("https://{host}{path}");
        let referer = format!("https://{host}/");
        if let Ok(html) = page_http_get_text_with_retry(&url, Some(&referer), &[], 2) {
            let (hits, has_more) = parse_manhuagui_catalog_html(&html, &host, page);
            if !hits.is_empty() || html.contains("contList") || html.contains("/comic/") {
                return SiteFetchOutcome {
                    hits,
                    has_more,
                    warning: None,
                };
            }
        }
    }

    SiteFetchOutcome {
        hits: Vec::new(),
        has_more: false,
        warning: Some("漫画柜榜单/分类页连接超时（当前节点可能被盾墙拦截）".to_string()),
    }
}

pub(crate) fn parse_manhuagui_catalog_html(
    html: &str,
    host: &str,
    page: u32,
) -> (Vec<RawDiscoverHit>, bool) {
    let scope_html = html
        .find("id=\"contList\"")
        .map(|idx| &html[idx..])
        .unwrap_or(html);
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for li_chunk in scope_html.split("<li").skip(1) {
        let Some(gt) = li_chunk.find('>') else {
            continue;
        };
        let rest = &li_chunk[gt + 1..];
        let Some(li_end) = rest.find("</li>") else {
            continue;
        };
        let li = &rest[..li_end];
        let Some(id_raw) = extract_between(li, "href=\"/comic/", "/") else {
            continue;
        };
        let digits: String = id_raw.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() || !seen.insert(digits.clone()) {
            continue;
        }

        let name = extract_between(li, "class=\"ell\"", "</p>")
            .and_then(|p| extract_between(&p, "title=\"", "\""))
            .or_else(|| extract_between(li, "title=\"", "\""))
            .map(|s| clean_html_text(&s))
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }

        let cover_url = extract_between(li, "class=\"bcover\"", "</a>")
            .and_then(|b| {
                extract_between(&b, "data-src=\"", "\"")
                    .or_else(|| extract_between(&b, "src=\"", "\""))
            })
            .map(|u| {
                if u.starts_with("//") {
                    format!("https:{u}")
                } else {
                    u
                }
            })
            .filter(|u| u.starts_with("http"));

        let latest_hint = extract_between(li, "<span class=\"tt\">", "</span>")
            .map(|s| clean_html_text(&s))
            .filter(|s| !s.is_empty());

        let finished = if li.contains("class=\"fd\"")
            || latest_hint
                .as_deref()
                .is_some_and(|t| t.contains("[完]") || t.contains("全一") || t.contains("已完结"))
        {
            Some(true)
        } else if li.contains("class=\"sl\"") {
            Some(false)
        } else {
            None
        };

        out.push(RawDiscoverHit {
            uri: format!("mhg:{digits}"),
            source_key: "mhg".to_string(),
            canonical_url: format!("https://{host}/comic/{digits}/"),
            name,
            aliases: Vec::new(),
            authors: Vec::new(),
            cover_url,
            latest_hint,
            finished,
            popularity: None,
        });
    }

    let has_more = html.contains(&format!("_p{}.html", page + 1))
        || html.contains("下一页")
        || html.contains("下一頁")
        || out.len() >= 36;
    (out, has_more)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_copymanga_search_json_and_catalog_python_list() {
        let search_json = r#"{
            "code": 200,
            "results": {
                "total": 45,
                "list": [
                    {
                        "name": "葬送的芙莉莲",
                        "alias": "葬送のフリーレン,芙莉莲",
                        "path_word": "zangsongdefulilian",
                        "cover": "https://hi77-overseas.mangafuna.xyz/cover.jpg",
                        "author": [{"name": "山田钟人"}, {"name": "阿部司"}],
                        "popular": 987654,
                        "datetime_updated": "2026-11-18"
                    }
                ]
            }
        }"#;
        let (hits, has_more) =
            parse_copymanga_discover_search_json(search_json, "www.copy20.com", 0, 24)
                .expect("parse search");
        assert_eq!(hits.len(), 1);
        assert!(has_more);
        assert_eq!(hits[0].uri, "cp:zangsongdefulilian");
        assert_eq!(hits[0].authors, vec!["山田钟人", "阿部司"]);
        assert_eq!(hits[0].aliases, vec!["葬送のフリーレン", "芙莉莲"]);
        assert_eq!(hits[0].popularity, Some(987654));

        let catalog_html = r#"
        <div class="row exemptComic-box" list="[{'name': '坂本日常', 'path_word': 'sakamotodays', 'cover': 'https://cdn.example/s.jpg', 'author': [{'name': '铃木祐斗'}], 'popular': 55500, 'datetime_updated': '2026-11-19', 'free': True}]"></div>
        <li class="next"><a href="?offset=24">下一页</a></li>
        "#;
        let (cat_hits, cat_more) = parse_copymanga_catalog_html(catalog_html, "www.copy20.com");
        assert_eq!(cat_hits.len(), 1);
        assert!(cat_more);
        assert_eq!(cat_hits[0].uri, "cp:sakamotodays");
        assert_eq!(cat_hits[0].name, "坂本日常");
        assert_eq!(cat_hits[0].authors, vec!["铃木祐斗"]);
    }

    #[test]
    fn parses_manhuagui_catalog_and_merges_cross_site_duplicates() {
        let mhg_html = r#"
        <ul id="contList" class="cont-list cf">
          <li>
            <a class="bcover" href="/comic/38022/" title="葬送的芙莉蓮">
              <img data-src="//cf.hamreus.com/cpic/b/38022.jpg" alt="葬送的芙莉蓮" />
              <span class="sl"></span>
              <span class="tt">更新至136话</span>
            </a>
            <p class="ell"><a href="/comic/38022/" title="葬送的芙莉蓮">葬送的芙莉蓮</a></p>
          </li>
          <li>
            <a class="bcover" href="/comic/49001/" title="怪兽8号">
              <img src="//cf.hamreus.com/cpic/b/49001.jpg" alt="怪兽8号" />
              <span class="fd"></span>
              <span class="tt">全129话[完]</span>
            </a>
            <p class="ell"><a href="/comic/49001/" title="怪兽8号">怪兽8号</a></p>
          </li>
        </ul>
        <a href="/list/view_p2.html">下一页</a>
        "#;
        let (mhg_hits, has_more) =
            parse_manhuagui_catalog_html(mhg_html, "www.manhuagui.com", 1);
        assert_eq!(mhg_hits.len(), 2);
        assert!(has_more);
        assert_eq!(mhg_hits[0].uri, "mhg:38022");
        assert_eq!(
            mhg_hits[0].cover_url.as_deref(),
            Some("https://cf.hamreus.com/cpic/b/38022.jpg")
        );
        assert_eq!(mhg_hits[0].finished, Some(false));
        assert_eq!(mhg_hits[1].finished, Some(true));

        let cp_hits = vec![RawDiscoverHit {
            uri: "cp:zangsongdefulilian".to_string(),
            source_key: "cp".to_string(),
            canonical_url: "https://www.copy20.com/comic/zangsongdefulilian".to_string(),
            name: "葬送的芙莉莲".to_string(),
            aliases: vec![],
            authors: vec!["山田钟人".to_string()],
            cover_url: Some("https://cdn.cp/f.jpg".to_string()),
            latest_hint: Some("更新 2026-11-18".to_string()),
            finished: Some(false),
            popularity: Some(900000),
        }];

        let merged = merge_cross_site_hits(cp_hits, mhg_hits);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].uri, "cp:zangsongdefulilian");
        assert_eq!(merged[0].sources.len(), 2);
        assert_eq!(merged[0].sources[1].uri, "mhg:38022");
        assert_eq!(merged[1].uri, "mhg:49001");
    }

    #[test]
    fn builds_copymanga_catalog_params_with_numeric_region_codes() {
        let make_query = |mode: &str, region: Option<&str>| DiscoverQuery {
            mode: mode.to_string(),
            source: "all".to_string(),
            keyword: None,
            region: region.map(str::to_string),
            theme: None,
            status: None,
            page: 1,
            hide_existing: true,
        };

        let jp = build_copymanga_catalog_params(&make_query("latest", Some("japan")), 1, 24);
        assert!(jp.contains("ordering=-datetime_updated"));
        assert!(jp.contains("&region=0"));
        assert!(!jp.contains("&top="));

        let kr = build_copymanga_catalog_params(&make_query("latest", Some("korea")), 1, 24);
        assert!(kr.contains("ordering=-datetime_updated"));
        assert!(kr.contains("&region=1"));
        assert!(!kr.contains("&top="));

        let west = build_copymanga_catalog_params(&make_query("ranking", Some("west")), 2, 24);
        assert!(west.contains("ordering=-popular"));
        assert!(west.contains("offset=24"));
        assert!(west.contains("&region=2"));

        let cn = build_copymanga_catalog_params(&make_query("latest", Some("china")), 1, 24);
        assert!(cn.contains("&theme=guochan"));
        assert!(!cn.contains("&region="));
    }
}
