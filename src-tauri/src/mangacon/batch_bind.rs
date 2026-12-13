//! Batch dual-site remote source discovery (CopyManga + Manhuagui), mirror latency
//! probing with per-site circuit breaker (`SiteSearchRuntime`), and seamless in-place
//! remote binding (`apply_batch_bind_comics`).

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    bookshelf::{chapter_ordinal, classify_chapter_kind},
    domain::ChapterKind,
    mangacon::{
        chapter_units::{
            list_local_chapter_units, source_quality_tier_bonus, summarize_chapter_titles,
        },
        database::{
            backup_database, column_exists, enable_continue_last_session_tasks,
            ensure_mangacon_schema_if_missing, next_task_order_index,
            normalize_chapter_title_for_gap, open_mangacon_readonly,
            source_label_for_uri, sync_badge_value, sync_comic_remote_metadata_on,
            sync_download_folder_in_tx_if_changed, table_exists, with_library_readonly,
            with_library_write_tx, with_mangacon_write_tx,
        },
        parser::{
            clean_html_text, encode_uri_component, extract_between, fast_http_get_text,
            fetch_cover_bytes, fetch_remote_manga_by_uri, read_package_domains_from_mangacon_db,
            sanitize_windows_folder_name, ParsedMangaSection, ParsedMangaUrlResult,
        },
        similarity::{same_manga_similarity, to_simplified_folded},
    },
};

// ============================================================================
// Public DTOs (Serialized to Frontend in camelCase)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBindCandidate {
    pub uri: String,
    pub source_key: String,
    pub source_label: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub authors: Vec<String>,
    pub finished: Option<bool>,
    pub total_chapters: usize,
    pub regular_chapter_count: usize,
    pub tankobon_count: usize,
    pub max_regular_ordinal: Option<f64>,
    pub latest_chapter: Option<String>,
    pub cover_url: Option<String>,
    pub similarity: f32,
    pub quality_tier_note: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnlinkedComicBindItem {
    pub comic_id: String,
    pub name: String,
    pub location: String,
    pub local_chapter_count: usize,
    pub latest_local_chapter: Option<String>,
    pub is_likely_doujin_or_oneshot: bool,
    pub scan_state: String,
    pub recommended_uri: Option<String>,
    pub selection_reason: Option<String>,
    pub confidence: f32,
    pub duplicate_tracked_name: Option<String>,
    pub duplicate_tracked_uri: Option<String>,
    pub cp_candidate: Option<RemoteBindCandidate>,
    pub mhg_candidate: Option<RemoteBindCandidate>,
    pub error_message: Option<String>,
    #[serde(default)]
    pub partial_sites: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchBindScanProgress {
    pub running: bool,
    pub scanned_count: usize,
    pub total_count: usize,
    pub matched_count: usize,
    pub current_comic_name: String,
    #[serde(default)]
    pub site_warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchBindStateReport {
    pub total_unlinked: usize,
    pub matched_ready_count: usize,
    pub duplicate_of_tracked_count: usize,
    pub unscanned_count: usize,
    pub no_match_count: usize,
    #[serde(default)]
    pub partial_count: usize,
    pub progress: BatchBindScanProgress,
    pub items: Vec<UnlinkedComicBindItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchBindSelection {
    pub comic_id: String,
    pub location: String,
    pub target_uri: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyBatchBindRequest {
    pub selections: Vec<BatchBindSelection>,
    pub queue_new_remote_chapters: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyBatchBindResult {
    pub backup_path: String,
    pub bound_count: usize,
    pub failed_count: usize,
    pub new_remote_chapters_marked: usize,
    pub queued_tasks: usize,
    pub launched_downloader: bool,
    pub affected_locations: Vec<String>,
    pub errors: Vec<String>,
}

// ============================================================================
// Remote Bind Cache Schema
// ============================================================================

const REMOTE_BIND_SEARCH_ENGINE_VER: i64 = 2;

pub(crate) fn ensure_remote_bind_cache_table(lib_conn: &Connection) -> Result<()> {
    lib_conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS remote_bind_cache (
            comic_id TEXT PRIMARY KEY,
            location TEXT NOT NULL,
            scan_state TEXT NOT NULL,
            recommended_uri TEXT,
            selection_reason TEXT,
            confidence REAL NOT NULL DEFAULT 0,
            duplicate_tracked_name TEXT,
            duplicate_tracked_uri TEXT,
            cp_candidate_json TEXT,
            mhg_candidate_json TEXT,
            cp_parsed_json TEXT,
            mhg_parsed_json TEXT,
            error_message TEXT,
            updated_at INTEGER NOT NULL DEFAULT 0,
            search_engine_ver INTEGER NOT NULL DEFAULT 2,
            partial_sites INTEGER NOT NULL DEFAULT 0
        );
        "#,
    )?;
    if !column_exists(lib_conn, "remote_bind_cache", "search_engine_ver").unwrap_or(false) {
        let _ = lib_conn.execute(
            "ALTER TABLE remote_bind_cache ADD COLUMN search_engine_ver INTEGER NOT NULL DEFAULT 1",
            [],
        );
    }
    if !column_exists(lib_conn, "remote_bind_cache", "partial_sites").unwrap_or(false) {
        let _ = lib_conn.execute(
            "ALTER TABLE remote_bind_cache ADD COLUMN partial_sites INTEGER NOT NULL DEFAULT 1",
            [],
        );
    }
    let _ = lib_conn.execute(
        "DELETE FROM remote_bind_cache WHERE COALESCE(search_engine_ver, 1) < ?1",
        params![REMOTE_BIND_SEARCH_ENGINE_VER],
    );
    Ok(())
}

// ============================================================================
// Cross-Site Remote Search (CopyManga + Manhuagui) & Best-Source Matcher
// ============================================================================

#[derive(Debug, Clone)]
pub struct RawSearchHit {
    pub uri: String,
    pub source_key: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub authors: Vec<String>,
    pub finished: Option<bool>,
    pub latest_hint: Option<String>,
    pub cover_url: Option<String>,
}

pub fn parse_copymanga_search_json(json_text: &str) -> Result<Vec<RawSearchHit>> {
    let val: serde_json::Value =
        serde_json::from_str(json_text).context("解析拷贝漫画搜索 JSON 失败")?;
    let Some(list) = val
        .get("results")
        .and_then(|r| r.get("list"))
        .and_then(|l| l.as_array())
    else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let Some(path_word) = item
            .get("path_word")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(name) = item
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let aliases: Vec<String> = item
            .get("alias")
            .and_then(|v| v.as_str())
            .map(|raw| {
                raw.split([',', '，', '/'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let authors: Vec<String> = item
            .get("author")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let cover_url = item
            .get("cover")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        out.push(RawSearchHit {
            uri: format!("cp:{path_word}"),
            source_key: "cp".to_string(),
            name: name.to_string(),
            aliases,
            authors,
            finished: None,
            latest_hint: None,
            cover_url,
        });
    }
    Ok(out)
}

struct SiteRuntimeInner {
    hosts: Vec<String>,
    consecutive_failures: usize,
    circuit_open_until: Option<Instant>,
    ever_succeeded: bool,
    last_request_started: Option<Instant>,
}

struct SiteSearchRuntime {
    inner: Mutex<SiteRuntimeInner>,
    min_interval: Duration,
}

struct SiteSearchOutcome {
    hits: Vec<RawSearchHit>,
    site_unavailable: bool,
}

impl SiteSearchRuntime {
    fn new(
        default_hosts: &[&str],
        preferred_host: Option<&str>,
        skip_2025copy: bool,
        min_interval: Duration,
    ) -> Self {
        let mut hosts: Vec<String> = default_hosts.iter().map(|s| (*s).to_string()).collect();
        if let Some(h) = preferred_host
            .map(str::trim)
            .filter(|s| !s.is_empty() && (!skip_2025copy || !s.contains("2025copy.com")))
        {
            if let Some(pos) = hosts.iter().position(|x| x.eq_ignore_ascii_case(h)) {
                if pos > 0 {
                    let existing = hosts.remove(pos);
                    hosts.insert(0, existing);
                }
            } else {
                hosts.insert(0, h.to_string());
            }
        }
        Self {
            inner: Mutex::new(SiteRuntimeInner {
                hosts,
                consecutive_failures: 0,
                circuit_open_until: None,
                ever_succeeded: false,
                last_request_started: None,
            }),
            min_interval,
        }
    }

    fn all_hosts(&self) -> Vec<String> {
        self.inner
            .lock()
            .map(|g| g.hosts.clone())
            .unwrap_or_default()
    }

    fn preferred_host(&self) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.hosts.first().cloned())
    }

    fn is_circuit_open(&self) -> bool {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.circuit_open_until)
            .is_some_and(|until| Instant::now() < until)
    }

    fn acquire_hosts(&self) -> Option<Vec<String>> {
        let (hosts_to_try, wait_until) = {
            let Ok(mut guard) = self.inner.lock() else {
                return None;
            };
            let now = Instant::now();
            if let Some(until) = guard.circuit_open_until {
                if now < until {
                    return None;
                }
                // Half-open single-worker recovery probe: push window forward so other workers
                // do not pile onto a still-dead host while this worker tests primary mirror.
                guard.circuit_open_until = Some(now + Duration::from_secs(30));
                let probe_hosts: Vec<String> = guard.hosts.first().cloned().into_iter().collect();
                let target = guard
                    .last_request_started
                    .map(|t| (t + self.min_interval).max(now))
                    .unwrap_or(now);
                guard.last_request_started = Some(target);
                (probe_hosts, target)
            } else {
                let target = guard
                    .last_request_started
                    .map(|t| (t + self.min_interval).max(now))
                    .unwrap_or(now);
                guard.last_request_started = Some(target);
                (guard.hosts.clone(), target)
            }
        };

        loop {
            if BATCH_BIND_STOP.load(Ordering::SeqCst) {
                return None;
            }
            let now = Instant::now();
            if now >= wait_until {
                break;
            }
            std::thread::sleep((wait_until - now).min(Duration::from_millis(50)));
        }

        if hosts_to_try.is_empty() {
            None
        } else {
            Some(hosts_to_try)
        }
    }

    fn record_success(&self, succeeded_host: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.consecutive_failures = 0;
            guard.circuit_open_until = None;
            guard.ever_succeeded = true;
            if let Some(pos) = guard
                .hosts
                .iter()
                .position(|h| h.eq_ignore_ascii_case(succeeded_host))
            {
                if pos > 0 {
                    let h = guard.hosts.remove(pos);
                    guard.hosts.insert(0, h);
                }
            }
        }
    }

    fn record_all_failed(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.consecutive_failures += 1;
            if !guard.ever_succeeded || guard.consecutive_failures >= 3 {
                guard.circuit_open_until = Some(Instant::now() + Duration::from_secs(30));
            }
        }
    }

    fn trip_immediately(&self, cooldown: Duration) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.consecutive_failures = guard.consecutive_failures.max(3);
            guard.circuit_open_until = Some(Instant::now() + cooldown);
        }
    }
}

fn preflight_probe_sites(
    cp_runtime: &SiteSearchRuntime,
    mhg_runtime: &SiteSearchRuntime,
) -> (bool, bool) {
    let cp_hosts = cp_runtime.all_hosts();
    let mhg_hosts = mhg_runtime.all_hosts();
    let mut cp_best: Option<(String, Duration)> = None;
    let mut mhg_best: Option<(String, Duration)> = None;

    std::thread::scope(|scope| {
        let cp_jobs: Vec<_> = cp_hosts
            .into_iter()
            .map(|host| {
                scope.spawn(move || {
                    let started = Instant::now();
                    let url = format!(
                        "https://{host}/api/kb/web/searchcl/comics?offset=0&platform=2&limit=1&q=a&q_type="
                    );
                    let referer = format!("https://{host}/search");
                    let ok = fast_http_get_text(
                        &url,
                        Some(&referer),
                        &[
                            ("Accept", "application/json, text/javascript, */*; q=0.01"),
                            ("X-Requested-With", "XMLHttpRequest"),
                        ],
                    )
                    .ok()
                    .and_then(|t| parse_copymanga_search_json(&t).ok())
                    .is_some();
                    (host, ok, started.elapsed())
                })
            })
            .collect();

        let mhg_jobs: Vec<_> = mhg_hosts
            .into_iter()
            .map(|host| {
                scope.spawn(move || {
                    let started = Instant::now();
                    let url = format!("https://{host}/s/a.html");
                    let referer = format!("https://{host}/");
                    let ok = fast_http_get_text(&url, Some(&referer), &[])
                        .ok()
                        .is_some_and(|html| {
                            html.contains("book-result")
                                || html.contains("manhuagui")
                                || html.contains("mhgui")
                        });
                    (host, ok, started.elapsed())
                })
            })
            .collect();

        for job in cp_jobs {
            if let Ok((host, true, elapsed)) = job.join() {
                if cp_best.as_ref().is_none_or(|(_, prev)| elapsed < *prev) {
                    cp_best = Some((host, elapsed));
                }
            }
        }
        for job in mhg_jobs {
            if let Ok((host, true, elapsed)) = job.join() {
                if mhg_best.as_ref().is_none_or(|(_, prev)| elapsed < *prev) {
                    mhg_best = Some((host, elapsed));
                }
            }
        }
    });

    let cp_ok = if let Some((ref fastest, _)) = cp_best {
        cp_runtime.record_success(fastest);
        true
    } else {
        cp_runtime.trip_immediately(Duration::from_secs(30));
        false
    };

    let mhg_ok = if let Some((ref fastest, _)) = mhg_best {
        mhg_runtime.record_success(fastest);
        true
    } else {
        mhg_runtime.trip_immediately(Duration::from_secs(30));
        false
    };

    (cp_ok, mhg_ok)
}

fn search_copymanga_with_runtime(query: &str, runtime: &SiteSearchRuntime) -> SiteSearchOutcome {
    let encoded = encode_uri_component(query.trim());
    if encoded.is_empty() {
        return SiteSearchOutcome {
            hits: Vec::new(),
            site_unavailable: false,
        };
    }
    let Some(hosts) = runtime.acquire_hosts() else {
        return SiteSearchOutcome {
            hits: Vec::new(),
            site_unavailable: true,
        };
    };

    for host in hosts {
        if BATCH_BIND_STOP.load(Ordering::SeqCst) {
            return SiteSearchOutcome {
                hits: Vec::new(),
                site_unavailable: true,
            };
        }
        let url = format!(
            "https://{host}/api/kb/web/searchcl/comics?offset=0&platform=2&limit=8&q={encoded}&q_type="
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
            if let Ok(hits) = parse_copymanga_search_json(&text) {
                runtime.record_success(&host);
                return SiteSearchOutcome {
                    hits,
                    site_unavailable: false,
                };
            }
        }
    }

    runtime.record_all_failed();
    SiteSearchOutcome {
        hits: Vec::new(),
        site_unavailable: true,
    }
}

pub fn search_copymanga_candidates(query: &str, preferred_host: Option<&str>) -> Vec<RawSearchHit> {
    let runtime = SiteSearchRuntime::new(
        &["www.copy20.com", "www.copy4000.com"],
        preferred_host,
        true,
        Duration::ZERO,
    );
    search_copymanga_with_runtime(query, &runtime).hits
}

pub fn parse_manhuagui_search_html(html: &str) -> Vec<RawSearchHit> {
    let Some(block_idx) = html.find("class=\"book-result\"") else {
        return Vec::new();
    };
    let block = &html[block_idx..];
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for li in block.split("<li class=\"cf\">").skip(1) {
        let li_body = li.split("</li>").next().unwrap_or(li);
        let Some(dt_block) = extract_between(li_body, "<dt>", "</dt>") else {
            continue;
        };
        let Some(id_raw) = extract_between(&dt_block, "href=\"/comic/", "/") else {
            continue;
        };
        let manga_key: String = id_raw.chars().take_while(|c| c.is_ascii_digit()).collect();
        if manga_key.is_empty() || !seen.insert(manga_key.clone()) {
            continue;
        }
        let name = extract_between(&dt_block, "title=\"", "\"")
            .map(|s| clean_html_text(&s))
            .unwrap_or_else(|| clean_html_text(&dt_block));
        if name.is_empty() {
            continue;
        }

        let mut aliases = Vec::new();
        if let Some(small) = extract_between(&dt_block, "<small>", "</small>") {
            let cleaned = clean_html_text(&small)
                .trim_matches(['(', ')', '（', '）'])
                .trim()
                .to_string();
            if !cleaned.is_empty() {
                for part in cleaned.split([',', '，', '/']) {
                    let p = part.trim();
                    if !p.is_empty() && !aliases.iter().any(|x| x == p) {
                        aliases.push(p.to_string());
                    }
                }
            }
        }
        if let Some(alias_dd) = extract_between(li_body, "别名：</strong>", "</span>")
            .or_else(|| extract_between(li_body, "別名：</strong>", "</span>"))
        {
            for a_chunk in alias_dd.split("<a").skip(1) {
                if let Some(gt) = a_chunk.find('>') {
                    let rest = &a_chunk[gt + 1..];
                    if let Some(end_a) = rest.find("</a>") {
                        let al = clean_html_text(&rest[..end_a]);
                        if !al.is_empty() && !aliases.iter().any(|x| x == &al) {
                            aliases.push(al);
                        }
                    }
                }
            }
        }

        let mut authors = Vec::new();
        if let Some(author_dd) = extract_between(li_body, "作者：</strong>", "</span>") {
            for a_chunk in author_dd.split("<a").skip(1) {
                if let Some(gt) = a_chunk.find('>') {
                    let rest = &a_chunk[gt + 1..];
                    if let Some(end_a) = rest.find("</a>") {
                        let au = clean_html_text(&rest[..end_a]);
                        if !au.is_empty() && !authors.iter().any(|x| x == &au) {
                            authors.push(au);
                        }
                    }
                }
            }
        }

        let finished = if li_body.contains(">已完结<") || li_body.contains(">已完結<") {
            Some(true)
        } else if li_body.contains(">连载中<") || li_body.contains(">連載中<") {
            Some(false)
        } else {
            None
        };

        let latest_hint = extract_between(li_body, "更新至 [", "]")
            .map(|s| clean_html_text(&s))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                extract_between(li_body, "<span class=\"tt\">", "</span>")
                    .map(|s| clean_html_text(&s))
                    .filter(|s| !s.is_empty())
            });

        let cover_url = extract_between(li_body, "class=\"bcover\"", "</a>")
            .and_then(|b| extract_between(&b, "src=\"", "\""))
            .map(|u| {
                if u.starts_with("//") {
                    format!("https:{u}")
                } else {
                    u
                }
            });

        out.push(RawSearchHit {
            uri: format!("mhg:{manga_key}"),
            source_key: "mhg".to_string(),
            name,
            aliases,
            authors,
            finished,
            latest_hint,
            cover_url,
        });
    }

    out
}

fn search_manhuagui_with_runtime(query: &str, runtime: &SiteSearchRuntime) -> SiteSearchOutcome {
    let encoded = encode_uri_component(query.trim());
    if encoded.is_empty() {
        return SiteSearchOutcome {
            hits: Vec::new(),
            site_unavailable: false,
        };
    }
    let Some(hosts) = runtime.acquire_hosts() else {
        return SiteSearchOutcome {
            hits: Vec::new(),
            site_unavailable: true,
        };
    };

    for host in hosts {
        if BATCH_BIND_STOP.load(Ordering::SeqCst) {
            return SiteSearchOutcome {
                hits: Vec::new(),
                site_unavailable: true,
            };
        }
        let url = format!("https://{host}/s/{encoded}.html");
        let referer = format!("https://{host}/");
        if let Ok(html) = fast_http_get_text(&url, Some(&referer), &[]) {
            if html.contains("book-result")
                || html.contains("manhuagui")
                || html.contains("mhgui")
            {
                let hits = parse_manhuagui_search_html(&html);
                runtime.record_success(&host);
                return SiteSearchOutcome {
                    hits,
                    site_unavailable: false,
                };
            }
        }
    }

    runtime.record_all_failed();
    SiteSearchOutcome {
        hits: Vec::new(),
        site_unavailable: true,
    }
}

pub fn search_manhuagui_candidates(
    query: &str,
    preferred_host: Option<&str>,
) -> Vec<RawSearchHit> {
    let runtime = SiteSearchRuntime::new(
        &["www.manhuagui.com", "tw.manhuagui.com"],
        preferred_host,
        false,
        Duration::ZERO,
    );
    search_manhuagui_with_runtime(query, &runtime).hits
}

fn contains_comiket_event_code(raw: &str) -> bool {
    let chars: Vec<char> = raw.chars().collect();
    let len = chars.len();
    for i in 0..len {
        let open = chars[i];
        let expected_close = match open {
            '(' => ')',
            '（' => '）',
            '[' => ']',
            '【' => '】',
            _ => continue,
        };
        if i + 4 >= len {
            continue;
        }
        if !matches!(chars[i + 1], 'c' | 'C') {
            continue;
        }
        let mut digit_end = i + 2;
        while digit_end < len && chars[digit_end].is_ascii_digit() && digit_end - (i + 2) < 4 {
            digit_end += 1;
        }
        let digit_count = digit_end - (i + 2);
        if (2..=3).contains(&digit_count)
            && digit_end < len
            && chars[digit_end] == expected_close
        {
            return true;
        }
    }
    false
}

pub fn is_likely_doujin_or_oneshot_title(title: &str, _local_chapter_count: usize) -> bool {
    let t = title.trim();
    if t.is_empty() {
        return false;
    }
    if contains_comiket_event_code(t) {
        return true;
    }
    let folded_lower = to_simplified_folded(t).to_lowercase();
    folded_lower.contains("comic1")
        || folded_lower.contains("同人")
        || folded_lower.contains("短篇")
        || folded_lower.contains("单篇")
        || folded_lower.contains("oneshot")
        || folded_lower.contains("one-shot")
        || folded_lower.contains("one shot")
}

pub fn build_search_queries_for_title(title: &str) -> Vec<String> {
    let simplified = to_simplified_folded(title).trim().to_string();
    let mut queries = Vec::new();
    if !simplified.is_empty() {
        queries.push(simplified.clone());
    }

    let segments: Vec<&str> = simplified
        .split([
            '~', '～', '—', '－', '-', '：', ':', '（', '(', '）', ')', '【', '[', '】', ']', '、',
            '，', ',', '！', '!', '？', '?', '《', '》',
        ])
        .map(str::trim)
        .filter(|s| s.chars().count() >= 3)
        .collect();

    // Add first segment (main prefix, e.g. `Clevatess` or `F级冒险者的崛起`) and longest segment
    if let Some(&first_seg) = segments.first() {
        if !queries.iter().any(|q| q == first_seg) {
            queries.push(first_seg.to_string());
        }
    }
    if let Some(&longest_seg) = segments.iter().max_by_key(|s| s.chars().count()) {
        if !queries.iter().any(|q| q == longest_seg) {
            queries.push(longest_seg.to_string());
        }
    }

    queries.truncate(3);
    queries
}

fn pick_best_hit_for_comic(
    local_name: &str,
    local_authors: &[String],
    pivot_aliases: &[String],
    pivot_authors: &[String],
    hits: &[RawSearchHit],
) -> Option<(RawSearchHit, f32)> {
    let mut combined_authors: Vec<String> = local_authors.to_vec();
    for a in pivot_authors {
        if !combined_authors.iter().any(|x| x == a) {
            combined_authors.push(a.clone());
        }
    }

    let mut best: Option<(RawSearchHit, f32)> = None;
    for hit in hits {
        if let Some((sim, _reason)) = same_manga_similarity(
            local_name,
            pivot_aliases,
            &combined_authors,
            None,
            &hit.name,
            &hit.aliases,
            &hit.authors,
            Some(&hit.uri),
        ) {
            if sim >= 0.72 && best.as_ref().is_none_or(|(_, prev_sim)| sim > *prev_sim) {
                best = Some((hit.clone(), sim));
            }
        }
    }
    best
}

fn build_lightweight_remote_candidate(hit: RawSearchHit, similarity: f32) -> RemoteBindCandidate {
    let hint_stats = summarize_chapter_titles(hit.latest_hint.as_deref());
    let tier_bonus = source_quality_tier_bonus(Some(&hit.uri), 0);
    let effective_ep = hint_stats.max_regular_ordinal.unwrap_or(0.0);
    let score = effective_ep * 100.0 + tier_bonus + (similarity as f64) * 35.0;
    let quality_tier_note = if hit.source_key == "cp" {
        "1500px 原图级 · 无站方水印".to_string()
    } else {
        "漫画柜标准连载源".to_string()
    };

    RemoteBindCandidate {
        source_label: source_label_for_uri(&hit.uri),
        uri: hit.uri,
        source_key: hit.source_key,
        name: hit.name,
        aliases: hit.aliases,
        authors: hit.authors,
        finished: hit.finished,
        total_chapters: 0,
        regular_chapter_count: 0,
        tankobon_count: 0,
        max_regular_ordinal: hint_stats.max_regular_ordinal,
        latest_chapter: hit.latest_hint,
        cover_url: hit.cover_url,
        similarity,
        quality_tier_note,
        score,
    }
}

fn build_enriched_remote_candidate(
    hit: RawSearchHit,
    similarity: f32,
    preferred_host: Option<&str>,
    package_domains: &HashMap<String, String>,
) -> (RemoteBindCandidate, Option<ParsedMangaUrlResult>) {
    let parsed_opt = fetch_remote_manga_by_uri(&hit.uri, preferred_host, package_domains).ok();
    let (stats, finished, authors, cover_url) = if let Some(ref parsed) = parsed_opt {
        let all_titles: Vec<&str> = parsed
            .sections
            .iter()
            .flat_map(|s| s.volumes.iter().map(|v| v.title.as_str()))
            .collect();
        let st = summarize_chapter_titles(all_titles);
        let mut merged_authors = hit.authors.clone();
        for a in &parsed.authors {
            if !merged_authors.iter().any(|x| x == a) {
                merged_authors.push(a.clone());
            }
        }
        (
            st,
            parsed.finished.or(hit.finished),
            merged_authors,
            parsed.cover_url.clone().or(hit.cover_url.clone()),
        )
    } else {
        let cand = build_lightweight_remote_candidate(hit, similarity);
        return (cand, None);
    };

    let split_ratio = if stats.regular_chapter_count > 0 {
        stats.fractional_split_count as f64 / stats.regular_chapter_count as f64
    } else {
        0.0
    };
    let effective_ep = if split_ratio >= 0.15 {
        stats
            .max_regular_ordinal
            .unwrap_or(stats.regular_chapter_count as f64 * 0.5)
    } else {
        stats
            .max_regular_ordinal
            .unwrap_or(stats.regular_chapter_count as f64)
            .max(stats.regular_chapter_count as f64 * 0.85)
    };

    let tier_bonus = source_quality_tier_bonus(Some(&hit.uri), stats.tankobon_count);
    let score = effective_ep * 100.0
        + (stats.regular_chapter_count as f64) * 12.0
        + tier_bonus
        + (similarity as f64) * 35.0;

    let quality_tier_note = if hit.source_key == "cp" {
        "1500px 原图级 · 无站方水印".to_string()
    } else if stats.tankobon_count > 0 {
        format!("含 {} 卷单行本 + 正篇连载", stats.tankobon_count)
    } else {
        "漫画柜标准连载源".to_string()
    };

    let cand = RemoteBindCandidate {
        source_label: source_label_for_uri(&hit.uri),
        uri: hit.uri,
        source_key: hit.source_key,
        name: hit.name,
        aliases: hit.aliases,
        authors,
        finished,
        total_chapters: stats.total_chapters,
        regular_chapter_count: stats.regular_chapter_count,
        tankobon_count: stats.tankobon_count,
        max_regular_ordinal: stats.max_regular_ordinal,
        latest_chapter: stats.latest_chapter_title.or(hit.latest_hint),
        cover_url,
        similarity,
        quality_tier_note,
        score,
    };

    (cand, parsed_opt)
}

fn choose_best_remote_candidate(
    cp: Option<&RemoteBindCandidate>,
    mhg: Option<&RemoteBindCandidate>,
) -> (Option<String>, Option<String>, f32) {
    match (cp, mhg) {
        (Some(c), Some(m)) => {
            let c_ord = c.max_regular_ordinal.unwrap_or(c.regular_chapter_count as f64);
            let m_ord = m.max_regular_ordinal.unwrap_or(m.regular_chapter_count as f64);
            if c.score >= m.score {
                let reason = if c_ord - m_ord >= 1.0 && c.regular_chapter_count >= m.regular_chapter_count {
                    format!(
                        "双站同书 · 拷贝漫画更新领先（{} · {} 话 vs 漫画柜 {} · {} 话）且 1500px 原图画质更优",
                        c.latest_chapter.as_deref().unwrap_or("-"),
                        c.total_chapters,
                        m.latest_chapter.as_deref().unwrap_or("-"),
                        m.total_chapters
                    )
                } else {
                    format!(
                        "双站同书话数相近（拷贝 {} 话 / 漫画柜 {} 话）· 优选拷贝漫画 1500px 无水印高画质源",
                        c.total_chapters, m.total_chapters
                    )
                };
                (Some(c.uri.clone()), Some(reason), c.similarity.max(m.similarity))
            } else {
                let reason = if m_ord - c_ord >= 1.0 {
                    format!(
                        "双站同书 · 漫画柜更新话数更多（{} · {} 话 vs 拷贝 {} · {} 话）",
                        m.latest_chapter.as_deref().unwrap_or("-"),
                        m.total_chapters,
                        c.latest_chapter.as_deref().unwrap_or("-"),
                        c.total_chapters
                    )
                } else {
                    format!(
                        "双站同书 · 漫画柜收录更全（共 {} 话{} vs 拷贝 {} 话）",
                        m.total_chapters,
                        if m.tankobon_count > 0 {
                            format!("含 {} 卷单行本", m.tankobon_count)
                        } else {
                            String::new()
                        },
                        c.total_chapters
                    )
                };
                (Some(m.uri.clone()), Some(reason), m.similarity.max(c.similarity))
            }
        }
        (Some(c), None) => {
            let reason = if c.total_chapters > 0 {
                format!(
                    "匹配拷贝漫画《{}》（共 {} 话 · 1500px 原图源）",
                    c.name, c.total_chapters
                )
            } else {
                format!("单站命中拷贝漫画《{}》（1500px 无水印原图源）", c.name)
            };
            (Some(c.uri.clone()), Some(reason), c.similarity)
        }
        (None, Some(m)) => {
            let reason = if m.total_chapters > 0 {
                format!("匹配漫画柜《{}》（共 {} 话）", m.name, m.total_chapters)
            } else if let Some(ref lat) = m.latest_chapter {
                format!("单站命中漫画柜《{}》（更新至 {}）", m.name, lat)
            } else {
                format!("单站命中漫画柜《{}》", m.name)
            };
            (Some(m.uri.clone()), Some(reason), m.similarity)
        }
        (None, None) => (None, None, 0.0),
    }
}

// ============================================================================
// Background Batch Bind Scanner + Stateful Cache + Atomic Batch Binder
// ============================================================================

static BATCH_BIND_RUNNING: AtomicBool = AtomicBool::new(false);
static BATCH_BIND_STOP: AtomicBool = AtomicBool::new(false);
static BATCH_BIND_PROGRESS: OnceLock<Mutex<BatchBindScanProgress>> = OnceLock::new();

fn batch_bind_progress_slot() -> &'static Mutex<BatchBindScanProgress> {
    BATCH_BIND_PROGRESS.get_or_init(|| {
        Mutex::new(BatchBindScanProgress {
            running: false,
            scanned_count: 0,
            total_count: 0,
            matched_count: 0,
            current_comic_name: String::new(),
            site_warning: None,
        })
    })
}

pub fn get_batch_bind_progress() -> BatchBindScanProgress {
    let mut p = batch_bind_progress_slot()
        .lock()
        .map(|g| g.clone())
        .unwrap_or(BatchBindScanProgress {
            running: false,
            scanned_count: 0,
            total_count: 0,
            matched_count: 0,
            current_comic_name: String::new(),
            site_warning: None,
        });
    p.running = BATCH_BIND_RUNNING.load(Ordering::SeqCst);
    p
}

pub fn is_batch_bind_running() -> bool {
    BATCH_BIND_RUNNING.load(Ordering::SeqCst)
}

pub fn stop_batch_bind_scan() {
    if BATCH_BIND_RUNNING.load(Ordering::SeqCst) {
        BATCH_BIND_STOP.store(true, Ordering::SeqCst);
    }
}

pub fn clear_batch_bind_site_warning() {
    if let Ok(mut p) = batch_bind_progress_slot().lock() {
        p.site_warning = None;
    }
}

#[derive(Clone)]
struct TrackedRef {
    uri: String,
    name: String,
    location: String,
    authors: Vec<String>,
}

fn load_tracked_refs(mangacon_db_path: &Path) -> Vec<TrackedRef> {
    let mut out = Vec::new();
    if !mangacon_db_path.is_file() {
        return out;
    }
    let Ok(mc_conn) = open_mangacon_readonly(mangacon_db_path) else {
        return out;
    };
    if !table_exists(&mc_conn, "mc3_mangas").unwrap_or(false) {
        return out;
    }
    let mut authors_by_mid: HashMap<i64, Vec<String>> = HashMap::new();
    if table_exists(&mc_conn, "mc3_tags").unwrap_or(false)
        && table_exists(&mc_conn, "mc3_tag_names").unwrap_or(false)
    {
        if let Ok(mut st) = mc_conn
            .prepare("SELECT t.mid, n.name FROM mc3_tags t JOIN mc3_tag_names n ON n.rowid = t.tid")
        {
            if let Ok(rows) =
                st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            {
                for (mid, a) in rows.flatten() {
                    authors_by_mid.entry(mid).or_default().push(a);
                }
            }
        }
    }
    if let Ok(mut st) = mc_conn.prepare("SELECT rowid, uri, name, location FROM mc3_mangas") {
        if let Ok(rows) = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        }) {
            for (mid, uri, name, location) in rows.flatten() {
                out.push(TrackedRef {
                    uri: uri.trim().to_string(),
                    name: name.trim().to_string(),
                    location: location.trim().to_string(),
                    authors: authors_by_mid.remove(&mid).unwrap_or_default(),
                });
            }
        }
    }
    out
}

fn format_site_warning(cp_open: bool, mhg_open: bool) -> Option<String> {
    match (cp_open, mhg_open) {
        (true, true) => Some(
            "拷贝漫画与漫画柜当前均连接超时，已自动熔断跳过无效等待，请检查网络或系统代理节点"
                .to_string(),
        ),
        (false, true) => Some(
            "检测到漫画柜连接超时（当前代理节点握手失败），已自动熔断跳过超时等待，仅用拷贝漫画极速搜源；节点恢复后可一键补齐双站比对"
                .to_string(),
        ),
        (true, false) => Some(
            "检测到拷贝漫画连接超时，已自动熔断跳过超时等待，仅用漫画柜搜源；节点恢复后可一键补齐双站比对"
                .to_string(),
        ),
        (false, false) => None,
    }
}

pub fn get_batch_bind_state(
    mangacon_db_path: &Path,
    library_db_path: &Path,
) -> Result<BatchBindStateReport> {
    if !library_db_path.is_file() {
        return Ok(BatchBindStateReport {
            total_unlinked: 0,
            matched_ready_count: 0,
            duplicate_of_tracked_count: 0,
            unscanned_count: 0,
            no_match_count: 0,
            partial_count: 0,
            progress: get_batch_bind_progress(),
            items: Vec::new(),
        });
    }

    let tracked = load_tracked_refs(mangacon_db_path);
    let tracked_uris: HashSet<String> = tracked.iter().map(|t| t.uri.to_ascii_lowercase()).collect();
    let tracked_locs: HashSet<String> = tracked.iter().map(|t| t.location.to_lowercase()).collect();

    #[allow(clippy::type_complexity)]
    type CacheEntryRow = (
        String,
        Option<String>,
        Option<String>,
        f32,
        Option<String>,
        Option<String>,
        Option<RemoteBindCandidate>,
        Option<RemoteBindCandidate>,
        Option<String>,
        bool,
    );
    type ComicSummaryRow = (String, String, String, String, usize, Option<String>);
    let (mut cache_map, comic_rows): (HashMap<String, CacheEntryRow>, Vec<ComicSummaryRow>) =
        with_library_readonly(library_db_path, |lib_conn| {
            let mut cache_map: HashMap<String, CacheEntryRow> = HashMap::new();
            if table_exists(lib_conn, "remote_bind_cache").unwrap_or(false) {
                let mut c_stmt = lib_conn.prepare(
                    r#"
                    SELECT comic_id, scan_state, recommended_uri, selection_reason, confidence,
                           duplicate_tracked_name, duplicate_tracked_uri,
                           cp_candidate_json, mhg_candidate_json, error_message,
                           COALESCE(partial_sites, 0)
                    FROM remote_bind_cache
                    "#,
                )?;
                let rows = c_stmt.query_map([], |r| {
                    let cp_j: Option<String> = r.get(7)?;
                    let mhg_j: Option<String> = r.get(8)?;
                    let partial_raw: i64 = r.get(10)?;
                    Ok((
                        r.get::<_, String>(0)?,
                        (
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, f64>(4)? as f32,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                            cp_j.and_then(|s| serde_json::from_str(&s).ok()),
                            mhg_j.and_then(|s| serde_json::from_str(&s).ok()),
                            r.get::<_, Option<String>>(9)?,
                            partial_raw != 0,
                        ),
                    ))
                })?;
                for (cid, entry) in rows.flatten() {
                    cache_map.insert(cid, entry);
                }
            }

            let mut stmt = lib_conn.prepare(
                r#"
                SELECT id, name, location, COALESCE(source_uri, ''), COALESCE(chapter_count, 0), latest_chapter_title
                FROM comics
                WHERE COALESCE(scan_status, 'matched') <> 'missing'
                ORDER BY chapter_count DESC, name ASC
                "#,
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?.max(0) as usize,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?;
            let mut comic_rows = Vec::new();
            for row in rows {
                comic_rows.push(row?);
            }
            Ok((cache_map, comic_rows))
        })?;

    let mut items = Vec::new();
    for (cid, name, location, source_uri, ch_count, latest_ch) in comic_rows {
        let loc_clean = location.trim();
        let uri_clean = source_uri.trim();
        if tracked_locs.contains(&loc_clean.to_lowercase())
            || (!uri_clean.is_empty() && tracked_uris.contains(&uri_clean.to_ascii_lowercase()))
        {
            continue;
        }

        let is_doujin = is_likely_doujin_or_oneshot_title(&name, ch_count);

        if let Some((
            state,
            rec_uri,
            reason,
            conf,
            dup_name,
            dup_uri,
            cp_cand,
            mhg_cand,
            err_msg,
            partial_sites,
        )) = cache_map.remove(&cid)
        {
            items.push(UnlinkedComicBindItem {
                comic_id: cid,
                name,
                location,
                local_chapter_count: ch_count,
                latest_local_chapter: latest_ch,
                is_likely_doujin_or_oneshot: is_doujin,
                scan_state: state,
                recommended_uri: rec_uri,
                selection_reason: reason,
                confidence: conf,
                duplicate_tracked_name: dup_name,
                duplicate_tracked_uri: dup_uri,
                cp_candidate: cp_cand,
                mhg_candidate: mhg_cand,
                error_message: err_msg,
                partial_sites,
            });
        } else {
            // Even before remote scan, check if local title matches an already-tracked comic in `mc3_mangas`!
            let local_dup = tracked.iter().find_map(|t| {
                same_manga_similarity(&name, &[], &[], None, &t.name, &[], &t.authors, Some(&t.uri))
                    .map(|(sim, why)| (t, sim, why))
            });
            if let Some((t_ref, sim, why)) = local_dup {
                items.push(UnlinkedComicBindItem {
                    comic_id: cid,
                    name,
                    location,
                    local_chapter_count: ch_count,
                    latest_local_chapter: latest_ch,
                    is_likely_doujin_or_oneshot: is_doujin,
                    scan_state: "duplicate_of_tracked".to_string(),
                    recommended_uri: Some(t_ref.uri.clone()),
                    selection_reason: Some(format!(
                        "与已追更《{}》（{}）为同书（{}），建议在「跨源同书去重」一键择优合并",
                        t_ref.name,
                        source_label_for_uri(&t_ref.uri),
                        why
                    )),
                    confidence: sim,
                    duplicate_tracked_name: Some(t_ref.name.clone()),
                    duplicate_tracked_uri: Some(t_ref.uri.clone()),
                    cp_candidate: None,
                    mhg_candidate: None,
                    error_message: None,
                    partial_sites: false,
                });
            } else {
                items.push(UnlinkedComicBindItem {
                    comic_id: cid,
                    name,
                    location,
                    local_chapter_count: ch_count,
                    latest_local_chapter: latest_ch,
                    is_likely_doujin_or_oneshot: is_doujin,
                    scan_state: "unscanned".to_string(),
                    recommended_uri: None,
                    selection_reason: None,
                    confidence: 0.0,
                    duplicate_tracked_name: None,
                    duplicate_tracked_uri: None,
                    cp_candidate: None,
                    mhg_candidate: None,
                    error_message: None,
                    partial_sites: false,
                });
            }
        }
    }

    // Sort: matched first (by confidence & local_chapter_count), then duplicate_of_tracked, then unscanned, then no_match
    items.sort_by(|a, b| {
        let rank = |s: &str| match s {
            "matched" => 0,
            "duplicate_of_tracked" => 1,
            "unscanned" => 2,
            "error" => 3,
            _ => 4,
        };
        rank(&a.scan_state)
            .cmp(&rank(&b.scan_state))
            .then_with(|| {
                b.confidence
                    .partial_cmp(&a.confidence)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.local_chapter_count.cmp(&a.local_chapter_count))
    });

    let total_unlinked = items.len();
    let matched_ready_count = items.iter().filter(|i| i.scan_state == "matched").count();
    let duplicate_of_tracked_count = items
        .iter()
        .filter(|i| i.scan_state == "duplicate_of_tracked")
        .count();
    let unscanned_count = items.iter().filter(|i| i.scan_state == "unscanned").count();
    let no_match_count = items
        .iter()
        .filter(|i| i.scan_state == "no_match" || i.scan_state == "error")
        .count();
    let partial_count = items
        .iter()
        .filter(|i| i.partial_sites && i.scan_state == "matched")
        .count();

    Ok(BatchBindStateReport {
        total_unlinked,
        matched_ready_count,
        duplicate_of_tracked_count,
        unscanned_count,
        no_match_count,
        partial_count,
        progress: get_batch_bind_progress(),
        items,
    })
}

pub fn start_batch_bind_scan(
    mangacon_db_path: PathBuf,
    library_db_path: PathBuf,
    only_unscanned: bool,
    skip_doujin_oneshots: bool,
    limit: Option<usize>,
) -> Result<BatchBindScanProgress> {
    if BATCH_BIND_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(get_batch_bind_progress());
    }
    BATCH_BIND_STOP.store(false, Ordering::SeqCst);

    let state = get_batch_bind_state(&mangacon_db_path, &library_db_path)?;
    let mut targets: Vec<UnlinkedComicBindItem> = state
        .items
        .into_iter()
        .filter(|item| {
            if skip_doujin_oneshots && item.is_likely_doujin_or_oneshot {
                return false;
            }
            if only_unscanned {
                item.scan_state == "unscanned"
                    || item.scan_state == "error"
                    || (item.partial_sites && item.scan_state == "matched")
            } else {
                item.scan_state != "duplicate_of_tracked"
            }
        })
        .collect();

    if only_unscanned {
        targets.sort_by(|a, b| {
            let prio = |s: &str| match s {
                "unscanned" => 0usize,
                "error" => 1usize,
                _ => 2usize,
            };
            prio(&a.scan_state)
                .cmp(&prio(&b.scan_state))
                .then_with(|| b.local_chapter_count.cmp(&a.local_chapter_count))
        });
    }

    if let Some(max_n) = limit {
        targets.truncate(max_n);
    }

    let initial_total = targets.len();
    if let Ok(mut p) = batch_bind_progress_slot().lock() {
        *p = BatchBindScanProgress {
            running: initial_total > 0,
            scanned_count: 0,
            total_count: initial_total,
            matched_count: 0,
            current_comic_name: if initial_total > 0 {
                "正在并行探测拷贝漫画 / 漫画柜镜像节点…".to_string()
            } else {
                String::new()
            },
            site_warning: None,
        };
    }

    if initial_total == 0 {
        BATCH_BIND_RUNNING.store(false, Ordering::SeqCst);
        return Ok(get_batch_bind_progress());
    }

    let scan_epoch = crate::mangacon::worker_state::current_worker_epoch();
    std::thread::spawn(move || {
        let package_domains =
            read_package_domains_from_mangacon_db(&mangacon_db_path).unwrap_or_default();
        let cp_host = package_domains.get("cp").cloned();
        let mhg_host = package_domains.get("mhg").cloned();
        let tracked = load_tracked_refs(&mangacon_db_path);
        let tracked_by_uri: HashMap<String, TrackedRef> = tracked
            .iter()
            .map(|t| (t.uri.to_ascii_lowercase(), t.clone()))
            .collect();

        let cp_runtime = SiteSearchRuntime::new(
            &["www.copy20.com", "www.copy4000.com"],
            cp_host.as_deref(),
            true,
            Duration::from_millis(220),
        );
        let mhg_runtime = SiteSearchRuntime::new(
            &["www.manhuagui.com", "tw.manhuagui.com"],
            mhg_host.as_deref(),
            false,
            Duration::from_millis(260),
        );

        let (cp_ok, mhg_ok) = preflight_probe_sites(&cp_runtime, &mhg_runtime);

        if BATCH_BIND_STOP.load(Ordering::SeqCst) {
            BATCH_BIND_RUNNING.store(false, Ordering::SeqCst);
            BATCH_BIND_STOP.store(false, Ordering::SeqCst);
            if let Ok(mut p) = batch_bind_progress_slot().lock() {
                p.running = false;
            }
            return;
        }

        if !cp_ok && !mhg_ok {
            BATCH_BIND_RUNNING.store(false, Ordering::SeqCst);
            BATCH_BIND_STOP.store(false, Ordering::SeqCst);
            if let Ok(mut p) = batch_bind_progress_slot().lock() {
                p.running = false;
                p.total_count = 0;
                p.current_comic_name.clear();
                p.site_warning = Some(
                    "拷贝漫画与漫画柜均连接超时，请检查网络或系统代理（如切换代理节点）后重试"
                        .to_string(),
                );
            }
            return;
        }

        if only_unscanned && !(cp_ok && mhg_ok) {
            targets.retain(|item| item.scan_state == "unscanned" || item.scan_state == "error");
        }

        let total = targets.len();
        if total == 0 {
            BATCH_BIND_RUNNING.store(false, Ordering::SeqCst);
            BATCH_BIND_STOP.store(false, Ordering::SeqCst);
            if let Ok(mut p) = batch_bind_progress_slot().lock() {
                p.running = false;
                p.total_count = 0;
                p.current_comic_name.clear();
                p.site_warning = format_site_warning(!cp_ok, !mhg_ok);
            }
            return;
        }

        if let Ok(mut p) = batch_bind_progress_slot().lock() {
            p.total_count = total;
            p.site_warning = format_site_warning(!cp_ok, !mhg_ok);
            p.current_comic_name = "正在 4 线程极速检索…".to_string();
        }

        let cache_ready = with_library_write_tx(&library_db_path, |tx| {
            ensure_remote_bind_cache_table(tx)
        })
        .is_ok();

        let worker_count = total.clamp(1, 4);
        let next_idx = AtomicUsize::new(0);
        let done_count = AtomicUsize::new(0);
        let matched_count = AtomicUsize::new(0);

        let targets_ref = &targets;
        let cp_rt_ref = &cp_runtime;
        let mhg_rt_ref = &mhg_runtime;
        let tracked_ref = &tracked_by_uri;
        let pkg_ref = &package_domains;
        let lib_db_path_ref = &library_db_path;
        let next_ref = &next_idx;
        let done_ref = &done_count;
        let matched_ref = &matched_count;

        let is_stopped = || {
            BATCH_BIND_STOP.load(Ordering::SeqCst)
                || crate::mangacon::worker_state::current_worker_epoch() != scan_epoch
        };

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(move || loop {
                    if is_stopped() {
                        break;
                    }
                    let idx = next_ref.fetch_add(1, Ordering::SeqCst);
                    if idx >= total {
                        break;
                    }
                    let item = &targets_ref[idx];

                    if let Ok(mut p) = batch_bind_progress_slot().lock() {
                        p.current_comic_name = item.name.clone();
                        p.site_warning = format_site_warning(
                            cp_rt_ref.is_circuit_open(),
                            mhg_rt_ref.is_circuit_open(),
                        );
                    }

                    let queries = build_search_queries_for_title(&item.name);
                    let mut cp_hits = Vec::new();
                    let mut mhg_hits = Vec::new();
                    let mut cp_reached = false;
                    let mut mhg_reached = false;

                    // Primary query concurrently across CopyManga + Manhuagui
                    if let Some(q0) = queries.first() {
                        std::thread::scope(|inner| {
                            let cp_h =
                                inner.spawn(|| search_copymanga_with_runtime(q0, cp_rt_ref));
                            let mhg_h =
                                inner.spawn(|| search_manhuagui_with_runtime(q0, mhg_rt_ref));
                            if let Ok(out) = cp_h.join() {
                                if !out.site_unavailable {
                                    cp_reached = true;
                                }
                                cp_hits = out.hits;
                            }
                            if let Ok(out) = mhg_h.join() {
                                if !out.site_unavailable {
                                    mhg_reached = true;
                                }
                                mhg_hits = out.hits;
                            }
                        });
                    }

                    if is_stopped() {
                        break;
                    }

                    // At most 1 fallback segment query, gated by circuit breaker
                    if let Some(fallback_q) = queries.get(1) {
                        let need_cp = !cp_rt_ref.is_circuit_open()
                            && pick_best_hit_for_comic(&item.name, &[], &[], &[], &cp_hits)
                                .is_none();
                        let need_mhg = !mhg_rt_ref.is_circuit_open()
                            && pick_best_hit_for_comic(&item.name, &[], &[], &[], &mhg_hits)
                                .is_none();
                        if need_cp || need_mhg {
                            std::thread::scope(|inner| {
                                let cp_h = need_cp.then(|| {
                                    inner.spawn(|| {
                                        search_copymanga_with_runtime(fallback_q, cp_rt_ref)
                                    })
                                });
                                let mhg_h = need_mhg.then(|| {
                                    inner.spawn(|| {
                                        search_manhuagui_with_runtime(fallback_q, mhg_rt_ref)
                                    })
                                });
                                if let Some(h) = cp_h {
                                    if let Ok(out) = h.join() {
                                        if !out.site_unavailable {
                                            cp_reached = true;
                                        }
                                        cp_hits.extend(out.hits);
                                    }
                                }
                                if let Some(h) = mhg_h {
                                    if let Ok(out) = h.join() {
                                        if !out.site_unavailable {
                                            mhg_reached = true;
                                        }
                                        mhg_hits.extend(out.hits);
                                    }
                                }
                            });
                        }
                    }

                    if BATCH_BIND_STOP.load(Ordering::SeqCst) {
                        break;
                    }

                    let mut best_cp = pick_best_hit_for_comic(&item.name, &[], &[], &[], &cp_hits);
                    let mut best_mhg =
                        pick_best_hit_for_comic(&item.name, &[], &[], &[], &mhg_hits);

                    // Cross-Site Pivot Search only if the target site is online
                    if best_mhg.is_none() && !mhg_rt_ref.is_circuit_open() {
                        if let Some((cp_hit, _)) = best_cp.as_ref() {
                            if let Some(pivot_q) = cp_hit
                                .authors
                                .first()
                                .or_else(|| cp_hit.aliases.first())
                            {
                                let out = search_manhuagui_with_runtime(pivot_q, mhg_rt_ref);
                                if !out.site_unavailable {
                                    mhg_reached = true;
                                }
                                let mut pivot_aliases = cp_hit.aliases.clone();
                                pivot_aliases.push(cp_hit.name.clone());
                                best_mhg = pick_best_hit_for_comic(
                                    &item.name,
                                    &[],
                                    &pivot_aliases,
                                    &cp_hit.authors,
                                    &out.hits,
                                );
                            }
                        }
                    } else if best_cp.is_none() && !cp_rt_ref.is_circuit_open() {
                        if let Some((mhg_hit, _)) = best_mhg.as_ref() {
                            if let Some(pivot_q) = mhg_hit
                                .authors
                                .first()
                                .or_else(|| mhg_hit.aliases.first())
                            {
                                let out = search_copymanga_with_runtime(pivot_q, cp_rt_ref);
                                if !out.site_unavailable {
                                    cp_reached = true;
                                }
                                let mut pivot_aliases = mhg_hit.aliases.clone();
                                pivot_aliases.push(mhg_hit.name.clone());
                                best_cp = pick_best_hit_for_comic(
                                    &item.name,
                                    &[],
                                    &pivot_aliases,
                                    &mhg_hit.authors,
                                    &out.hits,
                                );
                            }
                        }
                    }

                    if BATCH_BIND_STOP.load(Ordering::SeqCst) {
                        break;
                    }

                    // Check if either hit URI is already tracked BEFORE any detail-page fetch
                    let existing_tracked = best_cp
                        .as_ref()
                        .and_then(|(c, _)| tracked_ref.get(&c.uri.to_ascii_lowercase()))
                        .or_else(|| {
                            best_mhg
                                .as_ref()
                                .and_then(|(m, _)| tracked_ref.get(&m.uri.to_ascii_lowercase()))
                        });

                    // Lazy enrichment: ONLY fetch full detail pages during scan when BOTH sites matched
                    // an untracked comic and need chapter-count tiebreaking!
                    let (cp_cand, mhg_cand, cp_parsed_json, mhg_parsed_json) =
                        if best_cp.is_some() && best_mhg.is_some() && existing_tracked.is_none() {
                            let cp_pref = cp_rt_ref.preferred_host();
                            let mhg_pref = mhg_rt_ref.preferred_host();
                            let mut cp_enriched = None;
                            let mut mhg_enriched = None;
                            std::thread::scope(|inner| {
                                let cp_job = best_cp.map(|(hit, sim)| {
                                    let pref = cp_pref.as_deref();
                                    inner.spawn(move || {
                                        build_enriched_remote_candidate(hit, sim, pref, pkg_ref)
                                    })
                                });
                                let mhg_job = best_mhg.map(|(hit, sim)| {
                                    let pref = mhg_pref.as_deref();
                                    inner.spawn(move || {
                                        build_enriched_remote_candidate(hit, sim, pref, pkg_ref)
                                    })
                                });
                                if let Some(j) = cp_job {
                                    cp_enriched = j.join().ok();
                                }
                                if let Some(j) = mhg_job {
                                    mhg_enriched = j.join().ok();
                                }
                            });
                            let c_cand = cp_enriched.as_ref().map(|(c, _)| c.clone());
                            let m_cand = mhg_enriched.as_ref().map(|(c, _)| c.clone());
                            let c_json = cp_enriched
                                .and_then(|(_, p)| p)
                                .and_then(|p| serde_json::to_string(&p).ok());
                            let m_json = mhg_enriched
                                .and_then(|(_, p)| p)
                                .and_then(|p| serde_json::to_string(&p).ok());
                            (c_cand, m_cand, c_json, m_json)
                        } else {
                            let c_cand = best_cp
                                .map(|(hit, sim)| build_lightweight_remote_candidate(hit, sim));
                            let m_cand = best_mhg
                                .map(|(hit, sim)| build_lightweight_remote_candidate(hit, sim));
                            (c_cand, m_cand, None, None)
                        };

                    if is_stopped() {
                        break;
                    }

                    let (rec_uri, reason, conf) =
                        choose_best_remote_candidate(cp_cand.as_ref(), mhg_cand.as_ref());
                    let site_partial = !queries.is_empty() && (!cp_reached || !mhg_reached);

                    let (scan_state, dup_name, dup_uri, final_reason, err_msg, partial_flag) =
                        if let Some(t_ref) = existing_tracked {
                            (
                                "duplicate_of_tracked".to_string(),
                                Some(t_ref.name.clone()),
                                Some(t_ref.uri.clone()),
                                Some(format!(
                                    "远程匹配到已追更《{}》（{}），建议前往「跨源同书去重」一键合并",
                                    t_ref.name,
                                    source_label_for_uri(&t_ref.uri)
                                )),
                                None,
                                0i64,
                            )
                        } else if rec_uri.is_some() {
                            matched_ref.fetch_add(1, Ordering::SeqCst);
                            let adjusted_reason = if site_partial {
                                reason.map(|r| format!("{r}（另一站连接超时未参与比价）"))
                            } else {
                                reason
                            };
                            (
                                "matched".to_string(),
                                None,
                                None,
                                adjusted_reason,
                                None,
                                i64::from(site_partial),
                            )
                        } else if site_partial {
                            let missing_label = match (cp_reached, mhg_reached) {
                                (true, false) => "拷贝漫画未命中，漫画柜连接超时未完成检索",
                                (false, true) => "漫画柜未命中，拷贝漫画连接超时未完成检索",
                                _ => "双站连接超时未完成检索",
                            };
                            (
                                "error".to_string(),
                                None,
                                None,
                                Some(format!("{missing_label}；恢复网络后可一键重扫")),
                                Some(missing_label.to_string()),
                                1i64,
                            )
                        } else {
                            (
                                "no_match".to_string(),
                                None,
                                None,
                                Some("拷贝漫画与漫画柜均未检索到同名/同作者连载条目".to_string()),
                                None,
                                0i64,
                            )
                        };

                    if cache_ready {
                        let now_ts = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        let cp_j = cp_cand
                            .as_ref()
                            .and_then(|c| serde_json::to_string(c).ok());
                        let mhg_j = mhg_cand
                            .as_ref()
                            .and_then(|m| serde_json::to_string(m).ok());
                        let _ = with_library_write_tx(lib_db_path_ref, |tx| {
                            tx.execute(
                                r#"
                                INSERT INTO remote_bind_cache (
                                    comic_id, location, scan_state, recommended_uri, selection_reason,
                                    confidence, duplicate_tracked_name, duplicate_tracked_uri,
                                    cp_candidate_json, mhg_candidate_json, cp_parsed_json, mhg_parsed_json,
                                    error_message, updated_at, search_engine_ver, partial_sites
                                )
                                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                                ON CONFLICT(comic_id) DO UPDATE SET
                                    location = excluded.location,
                                    scan_state = excluded.scan_state,
                                    recommended_uri = excluded.recommended_uri,
                                    selection_reason = excluded.selection_reason,
                                    confidence = excluded.confidence,
                                    duplicate_tracked_name = excluded.duplicate_tracked_name,
                                    duplicate_tracked_uri = excluded.duplicate_tracked_uri,
                                    cp_candidate_json = excluded.cp_candidate_json,
                                    mhg_candidate_json = excluded.mhg_candidate_json,
                                    cp_parsed_json = excluded.cp_parsed_json,
                                    mhg_parsed_json = excluded.mhg_parsed_json,
                                    error_message = excluded.error_message,
                                    updated_at = excluded.updated_at,
                                    search_engine_ver = excluded.search_engine_ver,
                                    partial_sites = excluded.partial_sites
                                "#,
                                params![
                                    item.comic_id,
                                    item.location,
                                    scan_state,
                                    rec_uri,
                                    final_reason,
                                    conf as f64,
                                    dup_name,
                                    dup_uri,
                                    cp_j,
                                    mhg_j,
                                    cp_parsed_json,
                                    mhg_parsed_json,
                                    err_msg,
                                    now_ts,
                                    REMOTE_BIND_SEARCH_ENGINE_VER,
                                    partial_flag,
                                ],
                            )?;
                            Ok(())
                        });
                    }

                    let done_now = done_ref.fetch_add(1, Ordering::SeqCst) + 1;
                    let matched_now = matched_ref.load(Ordering::SeqCst);
                    let snapshot = if let Ok(mut p) = batch_bind_progress_slot().lock() {
                        p.scanned_count = done_now;
                        p.matched_count = matched_now;
                        p.site_warning = format_site_warning(
                            cp_rt_ref.is_circuit_open(),
                            mhg_rt_ref.is_circuit_open(),
                        );
                        Some(p.clone())
                    } else {
                        None
                    };
                    if let Some(snap) = snapshot {
                        crate::mangacon::worker_state::emit_batch_bind_progress_event(&snap, true);
                    }
                });
            }
        });

        BATCH_BIND_RUNNING.store(false, Ordering::SeqCst);
        BATCH_BIND_STOP.store(false, Ordering::SeqCst);
        if done_count.load(Ordering::SeqCst) > 0 {
            crate::mangacon::dedup_index::bump_dedup_index_epoch();
        }
        let final_snapshot = if let Ok(mut p) = batch_bind_progress_slot().lock() {
            p.running = false;
            p.site_warning = format_site_warning(
                cp_runtime.is_circuit_open(),
                mhg_runtime.is_circuit_open(),
            );
            Some(p.clone())
        } else {
            None
        };
        if let Some(snap) = final_snapshot {
            crate::mangacon::worker_state::emit_batch_bind_progress_event(&snap, false);
        }
    });

    Ok(get_batch_bind_progress())
}

pub fn apply_batch_bind_comics(
    mangacon_db_path: &Path,
    library_db_path: &Path,
    bookshelf_root: &Path,
    request: ApplyBatchBindRequest,
) -> Result<ApplyBatchBindResult> {
    if request.selections.is_empty() {
        bail!("请至少选择一部要绑定追更的漫画");
    }

    let backup_path = backup_database(mangacon_db_path)?;
    let package_domains =
        read_package_domains_from_mangacon_db(mangacon_db_path).unwrap_or_default();

    // Load cached `ParsedMangaUrlResult` payloads, real `comics.local_path` (for `extra_roots`),
    // and existing `chapters` titles via `UnifiedDbPool` readonly connection before network fetch.
    let mut cached_parsed_by_comic: HashMap<String, (Option<String>, Option<String>)> =
        HashMap::new();
    let mut comic_local_paths_by_id: HashMap<String, PathBuf> = HashMap::new();
    let mut comic_local_paths_by_loc: HashMap<String, PathBuf> = HashMap::new();
    let mut db_chapters_by_comic_id: HashMap<String, Vec<String>> = HashMap::new();
    let mut db_chapters_by_loc: HashMap<String, Vec<String>> = HashMap::new();
    if library_db_path.is_file() {
        let _ = with_library_readonly(library_db_path, |lib_conn| {
            if table_exists(lib_conn, "remote_bind_cache").unwrap_or(false) {
                if let Ok(mut st) = lib_conn.prepare(
                    "SELECT comic_id, cp_parsed_json, mhg_parsed_json FROM remote_bind_cache",
                ) {
                    if let Ok(rows) = st.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    }) {
                        for (cid, cp_p, mhg_p) in rows.flatten() {
                            cached_parsed_by_comic.insert(cid, (cp_p, mhg_p));
                        }
                    }
                }
            }
            if table_exists(lib_conn, "comics").unwrap_or(false) {
                if let Ok(mut st) =
                    lib_conn.prepare("SELECT id, location, local_path FROM comics")
                {
                    if let Ok(rows) = st.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    }) {
                        for (cid, loc, lp_opt) in rows.flatten() {
                            if let Some(lp) = lp_opt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                let pb = PathBuf::from(lp);
                                comic_local_paths_by_id.insert(cid, pb.clone());
                                let loc_key = loc.trim().to_lowercase();
                                if !loc_key.is_empty() {
                                    comic_local_paths_by_loc.entry(loc_key).or_insert(pb);
                                }
                            }
                        }
                    }
                }
                if table_exists(lib_conn, "chapters").unwrap_or(false) {
                    if let Ok(mut st) = lib_conn.prepare(
                        "SELECT ch.comic_id, COALESCE(c.location, ''), ch.title FROM chapters ch LEFT JOIN comics c ON c.id = ch.comic_id",
                    ) {
                        if let Ok(rows) = st.query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        }) {
                            for (cid, loc, title) in rows.flatten() {
                                let t = title.trim().to_string();
                                if t.is_empty() {
                                    continue;
                                }
                                db_chapters_by_comic_id
                                    .entry(cid)
                                    .or_default()
                                    .push(t.clone());
                                let loc_key = loc.trim().to_lowercase();
                                if !loc_key.is_empty() {
                                    db_chapters_by_loc.entry(loc_key).or_default().push(t);
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        });
    }

    let valid_selections: Vec<BatchBindSelection> = request
        .selections
        .into_iter()
        .filter(|s| !s.target_uri.trim().is_empty())
        .collect();

    let slots: Vec<Mutex<Option<Result<ParsedMangaUrlResult>>>> = (0..valid_selections.len())
        .map(|_| Mutex::new(None))
        .collect();
    let mut uncached_indices = Vec::new();

    for (idx, sel) in valid_selections.iter().enumerate() {
        let target_uri = sel.target_uri.trim();
        let cached_pair = cached_parsed_by_comic.get(&sel.comic_id);
        let parsed_from_cache = if target_uri.starts_with("cp:") {
            cached_pair
                .and_then(|(cp_j, _)| cp_j.as_deref())
                .and_then(|s| serde_json::from_str::<ParsedMangaUrlResult>(s).ok())
                .filter(|p| p.uri.eq_ignore_ascii_case(target_uri) && !p.sections.is_empty())
        } else if target_uri.starts_with("mhg:") {
            cached_pair
                .and_then(|(_, mhg_j)| mhg_j.as_deref())
                .and_then(|s| serde_json::from_str::<ParsedMangaUrlResult>(s).ok())
                .filter(|p| p.uri.eq_ignore_ascii_case(target_uri) && !p.sections.is_empty())
        } else {
            None
        };

        if let Some(p) = parsed_from_cache {
            if let Ok(mut g) = slots[idx].lock() {
                *g = Some(Ok(p));
            }
        } else {
            uncached_indices.push(idx);
        }
    }

    // Fetch uncached chapter lists concurrently across up to 6 workers with polite per-site pacing
    if !uncached_indices.is_empty() {
        let worker_count = uncached_indices.len().clamp(1, 6);
        let q_idx = AtomicUsize::new(0);
        let cp_pacer = Mutex::new(None::<Instant>);
        let mhg_pacer = Mutex::new(None::<Instant>);
        let sel_ref = &valid_selections;
        let idx_ref = &uncached_indices;
        let slots_ref = &slots;
        let pkg_ref = &package_domains;
        let q_ref = &q_idx;
        let cp_pacer_ref = &cp_pacer;
        let mhg_pacer_ref = &mhg_pacer;

        let pace_site = |pacer: &Mutex<Option<Instant>>, interval: Duration| {
            let wait_until = if let Ok(mut guard) = pacer.lock() {
                let now = Instant::now();
                let target = guard.map(|t| (t + interval).max(now)).unwrap_or(now);
                *guard = Some(target);
                Some(target)
            } else {
                None
            };
            if let Some(target) = wait_until {
                let now = Instant::now();
                if target > now {
                    std::thread::sleep(target - now);
                }
            }
        };

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(move || loop {
                    let pos = q_ref.fetch_add(1, Ordering::SeqCst);
                    if pos >= idx_ref.len() {
                        break;
                    }
                    let slot_i = idx_ref[pos];
                    let target_uri = sel_ref[slot_i].target_uri.trim();
                    if target_uri.starts_with("cp:") {
                        pace_site(cp_pacer_ref, Duration::from_millis(180));
                    } else if target_uri.starts_with("mhg:") {
                        pace_site(mhg_pacer_ref, Duration::from_millis(200));
                    }
                    let res = fetch_remote_manga_by_uri(target_uri, None, pkg_ref);
                    if let Ok(mut g) = slots_ref[slot_i].lock() {
                        *g = Some(res);
                    }
                });
            }
        });
    }

    let mut resolved_items: Vec<(BatchBindSelection, ParsedMangaUrlResult)> = Vec::new();
    let mut errors = Vec::new();

    for (idx, sel) in valid_selections.into_iter().enumerate() {
        let target_uri = sel.target_uri.trim().to_string();
        let res_opt = slots[idx].lock().ok().and_then(|mut g| g.take());
        match res_opt {
            Some(Ok(parsed)) if !parsed.sections.is_empty() => {
                resolved_items.push((sel, parsed));
            }
            Some(Ok(_)) => {
                errors.push(format!("{} ({})：远端未返回可用章节", sel.location, target_uri));
            }
            Some(Err(err)) => {
                errors.push(format!("{} ({})：{:#}", sel.location, target_uri, err));
            }
            None => {
                errors.push(format!("{} ({})：章节列表解析任务异常中断", sel.location, target_uri));
            }
        }
    }

    // Scan existing local chapter units OUTSIDE the SQLite write lock so heavy disk I/O
    // never blocks `UnifiedDbPool`, resolving real `comics.local_path` (for `extra_roots`)
    // and falling back to `chapters` table titles if disk scan returns empty.
    let download_folder = bookshelf_root.to_path_buf();
    let active_extra_roots = crate::mangacon::worker_state::get_active_extra_bookshelf_roots();
    struct PreparedBindItem {
        sel: BatchBindSelection,
        parsed: ParsedMangaUrlResult,
        manga_location: String,
        disk_norm_titles: HashSet<String>,
        max_local_ord: Option<f64>,
    }
    let mut prepared_items: Vec<PreparedBindItem> = Vec::with_capacity(resolved_items.len());
    for (sel, parsed) in resolved_items {
        let manga_location = sel.location.trim().to_string();
        if manga_location.is_empty() {
            continue;
        }
        let loc_lower = manga_location.to_lowercase();
        let manga_dir = comic_local_paths_by_id
            .get(&sel.comic_id)
            .filter(|p| p.is_dir())
            .cloned()
            .or_else(|| {
                comic_local_paths_by_loc
                    .get(&loc_lower)
                    .filter(|p| p.is_dir())
                    .cloned()
            })
            .or_else(|| {
                active_extra_roots
                    .iter()
                    .map(|r| r.join(&manga_location))
                    .find(|p| p.is_dir())
            })
            .unwrap_or_else(|| download_folder.join(&manga_location));

        let mut disk_norm_titles: HashSet<String> = HashSet::new();
        let mut disk_raw_titles: Vec<String> = Vec::new();
        for unit in list_local_chapter_units(&manga_dir) {
            if !unit.title.is_empty() {
                disk_norm_titles.insert(normalize_chapter_title_for_gap(&unit.title));
                disk_raw_titles.push(unit.title);
            }
        }
        if disk_raw_titles.is_empty() {
            if let Some(db_titles) = db_chapters_by_comic_id
                .get(&sel.comic_id)
                .or_else(|| db_chapters_by_loc.get(&loc_lower))
            {
                for title in db_titles {
                    if !title.is_empty() {
                        disk_norm_titles.insert(normalize_chapter_title_for_gap(title));
                        disk_raw_titles.push(title.clone());
                    }
                }
            }
        }
        let local_stats = summarize_chapter_titles(disk_raw_titles.iter().map(String::as_str));
        let max_local_ord = local_stats.max_regular_ordinal;
        prepared_items.push(PreparedBindItem {
            sel,
            parsed,
            manga_location,
            disk_norm_titles,
            max_local_ord,
        });
    }

    let is_same_db = crate::domain::same_path(mangacon_db_path, library_db_path);
    let now_tick = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    type MetadataSyncItem = (String, String, String, Vec<String>, Option<bool>);
    type BindTxOutcome = (
        usize,
        usize,
        usize,
        BTreeSet<String>,
        Vec<(i64, String, String)>,
        Vec<MetadataSyncItem>,
    );
    let run_bind_tx = |tx: &rusqlite::Transaction<'_>| -> Result<BindTxOutcome> {
        ensure_mangacon_schema_if_missing(tx)?;
        sync_download_folder_in_tx_if_changed(tx, mangacon_db_path);
        let mut next_order = next_task_order_index(tx)?;

        let mut bound_count = 0usize;
        let mut new_remote_chapters_marked = 0usize;
        let mut queued_tasks = 0usize;
        let mut affected_locations = BTreeSet::new();
        let mut covers_to_fetch: Vec<(i64, String, String)> = Vec::new();
        let mut metadata_syncs: Vec<MetadataSyncItem> = Vec::new();

        for item in &prepared_items {
            let sel = &item.sel;
            let parsed = &item.parsed;
            let manga_location = &item.manga_location;
            let disk_norm_titles = &item.disk_norm_titles;
            let max_local_ord = item.max_local_ord;

        let status_code: i64 = match parsed.finished {
            Some(true) => 1,
            Some(false) => 2,
            None => 2,
        };

        let existing_mid: Option<i64> = tx
            .query_row(
                "SELECT rowid FROM mc3_mangas WHERE LOWER(uri) = LOWER(?1) LIMIT 1",
                params![parsed.uri],
                |r| r.get(0),
            )
            .optional()?;

        let mid = if let Some(mid) = existing_mid {
            tx.execute(
                "UPDATE mc3_mangas SET name = ?1, location = ?2, status = ?3, update_tick = ?4 WHERE rowid = ?5",
                params![parsed.name.trim(), manga_location, status_code, now_tick, mid],
            )?;
            mid
        } else {
            tx.execute(
                "INSERT INTO mc3_mangas(uri, name, domain, groups, location, status, order_tick, update_tick) VALUES (?1, ?2, ?3, '[]', ?4, ?5, ?6, ?6)",
                params![
                    parsed.uri.trim(),
                    parsed.name.trim(),
                    parsed.domain.as_deref(),
                    manga_location,
                    status_code,
                    now_tick,
                ],
            )?;
            tx.last_insert_rowid()
        };

        // Disambiguate duplicate chapter titles inside `parsed.sections`
        let effective_titles = disambiguate_section_titles(&parsed.sections);
        let mut groups_json = Vec::new();

        for section in &parsed.sections {
            let mut section_vids = Vec::with_capacity(section.volumes.len());
            for vol in &section.volumes {
                let eff_title = effective_titles
                    .get(&vol.key)
                    .map(String::as_str)
                    .unwrap_or(vol.title.trim());
                let norm_vol = normalize_chapter_title_for_gap(eff_title);
                let vol_kind = classify_chapter_kind(eff_title);
                let vol_ord = chapter_ordinal(eff_title).map(|v| v as f64);

                // Determine whether this remote chapter is genuinely NEWER than local chapters
                // (so we never re-download older episodes whose title formatting slightly differed or tankobons!)
                let already_on_disk = if disk_norm_titles.contains(&norm_vol) {
                    true
                } else if vol_kind != ChapterKind::Regular {
                    // Do not auto-flag tankobon volumes or extras as unread updates during initial bind
                    true
                } else if let (Some(v_ord), Some(l_ord)) = (vol_ord, max_local_ord) {
                    // Only chapters strictly after the highest local regular chapter are flagged as new updates!
                    v_ord <= l_ord + 1e-4
                } else {
                    !disk_norm_titles.is_empty()
                };

                let desired_status: i64 = if already_on_disk { 0 } else { 1 };
                let vid = if let Some(existing_vid) = tx
                    .query_row(
                        "SELECT rowid FROM mc3_volumes WHERE mid = ?1 AND key = ?2",
                        params![mid, vol.key],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()?
                {
                    tx.execute(
                        "UPDATE mc3_volumes SET title = ?1 WHERE rowid = ?2",
                        params![eff_title, existing_vid],
                    )?;
                    existing_vid
                } else {
                    tx.execute(
                        "INSERT INTO mc3_volumes(mid, key, title, status) VALUES (?1, ?2, ?3, ?4)",
                        params![mid, vol.key, eff_title, desired_status],
                    )?;
                    if desired_status == 1 {
                        new_remote_chapters_marked += 1;
                    }
                    tx.last_insert_rowid()
                };

                if !already_on_disk && request.queue_new_remote_chapters {
                    let already_in_tasks: bool = tx
                        .query_row(
                            "SELECT 1 FROM mc3_tasks WHERE mu = ?1 AND vk = ?2 LIMIT 1",
                            params![parsed.uri, vol.key],
                            |_| Ok(true),
                        )
                        .optional()?
                        .unwrap_or(false);
                    if !already_in_tasks {
                        let ch_folder = sanitize_windows_folder_name(eff_title);
                        let task_loc = format!("{}\\{}", manga_location, ch_folder);
                        let extra = serde_json::json!({ "mid": mid, "vid": vid }).to_string();
                        tx.execute(
                            "INSERT INTO mc3_tasks(mu, domain, vk, location, extra, order_index) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![
                                parsed.uri,
                                parsed.domain.as_deref(),
                                vol.key,
                                task_loc,
                                extra,
                                next_order
                            ],
                        )?;
                        let _ = tx.execute(
                            "UPDATE mc3_volumes SET status = 0 WHERE rowid = ?1",
                            params![vid],
                        );
                        next_order += 1;
                        queued_tasks += 1;
                    }
                }

                section_vids.push(vid);
            }

            let clean_sec = section
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "默認" && *s != "默认");
            if let Some(sec_name) = clean_sec {
                groups_json.push(serde_json::json!({
                    "name": sec_name,
                    "volumes": section_vids,
                }));
            } else {
                groups_json.push(serde_json::json!({
                    "volumes": section_vids,
                }));
            }
        }

        let groups_str = serde_json::to_string(&groups_json)?;
        tx.execute(
            "UPDATE mc3_mangas SET groups = ?1 WHERE rowid = ?2",
            params![groups_str, mid],
        )?;

        for author in &parsed.authors {
            let trimmed = author.trim();
            if trimmed.is_empty() {
                continue;
            }
            tx.execute(
                "INSERT OR IGNORE INTO mc3_tag_names(name) VALUES (?1)",
                params![trimmed],
            )?;
            if let Some(tid) = tx
                .query_row(
                    "SELECT rowid FROM mc3_tag_names WHERE name = ?1",
                    params![trimmed],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
            {
                tx.execute(
                    "INSERT OR IGNORE INTO mc3_tags(mid, tid) VALUES (?1, ?2)",
                    params![mid, tid],
                )?;
            }
        }

        sync_badge_value(tx, mid)?;
        if let Some(cover_url) = parsed.cover_url.as_ref() {
            covers_to_fetch.push((mid, cover_url.clone(), parsed.canonical_url.clone()));
        }
        metadata_syncs.push((
            sel.comic_id.clone(),
            manga_location.clone(),
            parsed.uri.clone(),
            parsed.authors.clone(),
            parsed.finished,
        ));
        affected_locations.insert(manga_location.clone());
        bound_count += 1;
    }

    if queued_tasks > 0 {
        enable_continue_last_session_tasks(tx)?;
    }

    // Single-DB ACID: update `comics` metadata & clear `remote_bind_cache` in the EXACT SAME transaction!
        if is_same_db {
            let has_cache = table_exists(tx, "remote_bind_cache").unwrap_or(false);
            for (comic_id, loc, uri, authors, finished) in &metadata_syncs {
                sync_comic_remote_metadata_on(tx, loc, uri, authors, *finished)?;
                if has_cache {
                    tx.execute(
                        "DELETE FROM remote_bind_cache WHERE comic_id = ?1",
                        params![comic_id],
                    )?;
                }
            }
        }

        Ok((
            bound_count,
            new_remote_chapters_marked,
            queued_tasks,
            affected_locations,
            covers_to_fetch,
            metadata_syncs,
        ))
    };

    let (
        bound_count,
        new_remote_chapters_marked,
        queued_tasks,
        affected_locations,
        covers_to_fetch,
        metadata_syncs,
    ) = if is_same_db {
        with_library_write_tx(library_db_path, run_bind_tx)?
    } else {
        with_mangacon_write_tx(mangacon_db_path, run_bind_tx)?
    };
    crate::mangacon::dedup_index::bump_dedup_index_epoch();

    // Legacy dual-DB fallback when separate MangaCon.dat and library DB paths are supplied
    if !is_same_db && library_db_path.is_file() && !metadata_syncs.is_empty() {
        let _ = with_library_write_tx(library_db_path, |lib_tx| {
            let has_cache = table_exists(lib_tx, "remote_bind_cache").unwrap_or(false);
            for (comic_id, loc, uri, authors, finished) in &metadata_syncs {
                let _ = sync_comic_remote_metadata_on(lib_tx, loc, uri, authors, *finished);
                if has_cache {
                    let _ = lib_tx.execute(
                        "DELETE FROM remote_bind_cache WHERE comic_id = ?1",
                        params![comic_id],
                    );
                }
            }
            Ok(())
        });
    }

    // Best-effort background cover caching for legacy MangaCon3/Covers/<mid>
    if !covers_to_fetch.is_empty() && !is_same_db {
        if let Some(parent_dir) = mangacon_db_path.parent().map(Path::to_path_buf) {
            std::thread::spawn(move || {
                let covers_dir = parent_dir.join("Covers");
                let _ = fs::create_dir_all(&covers_dir);
                for (mid, cover_url, canonical_url) in covers_to_fetch.into_iter().take(40) {
                    let dest = covers_dir.join(mid.to_string());
                    if !dest.exists() {
                        if let Ok(bytes) = fetch_cover_bytes(&cover_url, Some(&canonical_url)) {
                            if let Ok(img) = image::load_from_memory(&bytes) {
                                let _ = img.save_with_format(&dest, image::ImageFormat::Png);
                            }
                        }
                    }
                }
            });
        }
    }

    let launched_downloader = if queued_tasks > 0 {
        crate::mangacon::database::spawn_native_task_downloader(mangacon_db_path.to_path_buf());
        true
    } else {
        false
    };

    let failed_count = errors.len();
    Ok(ApplyBatchBindResult {
        backup_path: backup_path.to_string_lossy().into_owned(),
        bound_count,
        failed_count,
        new_remote_chapters_marked,
        queued_tasks,
        launched_downloader,
        affected_locations: affected_locations.into_iter().collect(),
        errors,
    })
}

fn disambiguate_section_titles(sections: &[ParsedMangaSection]) -> HashMap<String, String> {
    let mut seen_counts: HashMap<String, usize> = HashMap::new();
    let mut map = HashMap::new();
    for sec in sections {
        for vol in &sec.volumes {
            if map.contains_key(&vol.key) {
                continue;
            }
            let base = sanitize_windows_folder_name(&vol.title).to_lowercase();
            let count = seen_counts
                .entry(base)
                .and_modify(|c| *c += 1)
                .or_insert(1);
            let eff = if *count > 1 {
                format!("{} ({})", vol.title.trim(), count)
            } else {
                vol.title.trim().to_string()
            };
            map.insert(vol.key.clone(), eff);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_copymanga_and_manhuagui_search_responses() {
        let cp_json = r#"{
            "code": 200,
            "results": {
                "total": 1,
                "list": [{
                    "name": "入間同學入魔了",
                    "alias": "入间同学入魔了,魔入りました！入間くん",
                    "path_word": "rujiantongxuerumole",
                    "cover": "https://example.com/c.jpg",
                    "author": [{"name": "西修"}]
                }]
            }
        }"#;
        let cp_hits = parse_copymanga_search_json(cp_json).expect("cp search json");
        assert_eq!(cp_hits.len(), 1);
        assert_eq!(cp_hits[0].uri, "cp:rujiantongxuerumole");
        assert_eq!(cp_hits[0].authors, vec!["西修"]);
        assert!(cp_hits[0]
            .aliases
            .contains(&"魔入りました！入間くん".to_string()));

        let mhg_html = r#"
            <div class="book-result">
                <ul>
                    <li class="cf">
                        <div class="book-cover">
                            <a class="bcover" href="/comic/23394/" title="入间同学入魔了">
                                <img src="//cf.mhgui.com/cpic/b/23394.jpg" />
                                <span class="tt">更新至第463话</span>
                            </a>
                        </div>
                        <div class="book-detail">
                            <dl>
                                <dt><a title="入间同学入魔了" href="/comic/23394/">入间同学入魔了</a><small>(<a href="/comic/23394/">魔入りました！入間くん</a>)</small></dt>
                                <dd class="tags status"><span><strong>状态：</strong><span class="red">连载中</span>。最近于 [ 2026-11-06 ] 更新至 [ <a href="/comic/23394/999.html">第463话</a> ]。</span></dd>
                                <dd class="tags"><span><strong>作者：</strong><a href="/author/1/">西修</a></span></dd>
                                <dd class="tags"><span><strong>别名：</strong><a href="/comic/23394/">入间くん</a></span></dd>
                            </dl>
                        </div>
                    </li>
                </ul>
            </div>
        "#;
        let mhg_hits = parse_manhuagui_search_html(mhg_html);
        assert_eq!(mhg_hits.len(), 1);
        assert_eq!(mhg_hits[0].uri, "mhg:23394");
        assert_eq!(mhg_hits[0].finished, Some(false));
        assert_eq!(mhg_hits[0].latest_hint.as_deref(), Some("第463话"));
        assert_eq!(mhg_hits[0].authors, vec!["西修"]);
        assert!(mhg_hits[0]
            .aliases
            .contains(&"魔入りました！入間くん".to_string()));
    }

    #[test]
    fn site_runtime_circuit_breaker_and_lightweight_candidate_work_cleanly() {
        BATCH_BIND_STOP.store(false, Ordering::SeqCst);
        let rt = SiteSearchRuntime::new(
            &["www.manhuagui.com", "tw.manhuagui.com"],
            None,
            false,
            Duration::ZERO,
        );
        assert!(!rt.is_circuit_open());
        assert_eq!(
            rt.acquire_hosts().unwrap(),
            vec!["www.manhuagui.com".to_string(), "tw.manhuagui.com".to_string()]
        );

        // First failure before any success trips circuit immediately
        rt.record_all_failed();
        assert!(rt.is_circuit_open());
        assert!(rt.acquire_hosts().is_none());

        // Simulate cooldown expiry -> single-worker half-open probe returns primary host while re-arming circuit
        rt.trip_immediately(Duration::ZERO);
        let probe = rt.acquire_hosts().expect("half-open probe");
        assert_eq!(probe, vec!["www.manhuagui.com".to_string()]);
        assert!(
            rt.acquire_hosts().is_none(),
            "concurrent workers must not pile onto half-open probe"
        );

        // Recording success on mirror #2 closes circuit and promotes mirror #2 to index 0
        rt.record_success("tw.manhuagui.com");
        assert!(!rt.is_circuit_open());
        assert_eq!(rt.preferred_host().as_deref(), Some("tw.manhuagui.com"));

        // Lightweight single-site candidate avoids false `regular_chapter_count = 1` from `latest_hint`
        let mhg_light = build_lightweight_remote_candidate(
            RawSearchHit {
                uri: "mhg:43210".to_string(),
                source_key: "mhg".to_string(),
                name: "测试漫画".to_string(),
                aliases: vec![],
                authors: vec!["山田".to_string()],
                finished: Some(false),
                latest_hint: Some("第128话".to_string()),
                cover_url: None,
            },
            0.96,
        );
        assert_eq!(mhg_light.total_chapters, 0);
        assert_eq!(mhg_light.regular_chapter_count, 0);
        assert_eq!(mhg_light.max_regular_ordinal, Some(128.0));

        let (uri, reason, _) = choose_best_remote_candidate(None, Some(&mhg_light));
        assert_eq!(uri.as_deref(), Some("mhg:43210"));
        assert!(reason.as_deref().unwrap_or("").contains("更新至 第128话"));
    }

    #[test]
    fn tightened_doujin_filter_allows_author_brackets_and_matches_explicit_markers() {
        // Normal `[Author] Title` folders must NOT be falsely skipped as doujinshi!
        assert!(!is_likely_doujin_or_oneshot_title("[滨路晶] 孤独摇滚", 12));
        assert!(!is_likely_doujin_or_oneshot_title("[九井谅子] 迷宫饭", 0));
        assert!(!is_likely_doujin_or_oneshot_title("【汉化组】葬送的芙莉莲", 80));

        // Explicit doujin / event / oneshot markers MUST match
        assert!(is_likely_doujin_or_oneshot_title("(C99) 某社团作品", 1));
        assert!(is_likely_doujin_or_oneshot_title("（C104）夏日合志", 1));
        assert!(is_likely_doujin_or_oneshot_title("[C102] 东方幻想", 1));
        assert!(is_likely_doujin_or_oneshot_title("[COMIC1☆23] 限定本", 1));
        assert!(is_likely_doujin_or_oneshot_title("某作品 同人志", 1));
        assert!(is_likely_doujin_or_oneshot_title("名作短篇集", 3));
        assert!(is_likely_doujin_or_oneshot_title("单篇漫画测试", 1));
        assert!(is_likely_doujin_or_oneshot_title("Frieren Oneshot", 1));
    }

    #[test]
    fn batch_bind_recognizes_cbz_packed_local_chapters_without_redownloading() {
        let tmp = tempfile::tempdir().unwrap();
        let shelf = tmp.path().join("shelf");
        let manga_dir = shelf.join("已封包连载漫");
        fs::create_dir_all(&manga_dir).unwrap();

        let valid_png = b"\x89PNG\r\n\x1a\n0000000000000001";
        for n in 1..=10 {
            crate::mangacon::chapter_units::write_test_zip_archive(
                &manga_dir.join(format!("第{n:02}话.cbz")),
                &[("0001.png", valid_png)],
            );
        }

        let db_path = shelf.join("manga-library.sqlite");
        let lib_db = crate::db::LibraryDatabase::open(&db_path).unwrap();
        lib_db.migrate().unwrap();
        let comic_id = "local:e:/shelf/packed";
        lib_db
            .connection()
            .execute(
                "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count) VALUES (?1, '已封包连载漫', '已封包连载漫', ?1, ?2, 10)",
                params![comic_id, manga_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
        ensure_remote_bind_cache_table(lib_db.connection()).unwrap();

        // Pre-populate cached remote chapters 1..=11 so apply_batch_bind_comics runs completely offline
        let cached_parsed = ParsedMangaUrlResult {
            uri: "cp:packed_series".to_string(),
            source_key: "cp".to_string(),
            source_label: "拷贝漫画".to_string(),
            manga_key: "packed_series".to_string(),
            domain: None,
            canonical_url: "https://www.copy20.com/comic/packed_series".to_string(),
            name: "已封包连载漫".to_string(),
            aliases: vec![],
            location: "已封包连载漫".to_string(),
            authors: vec!["测试作者".to_string()],
            finished: Some(false),
            cover_url: None,
            cover_data_url: None,
            last_update: Some("第11话".to_string()),
            already_in_favorites: false,
            existing_manga_id: None,
            total_chapters: 11,
            downloaded_chapters: 0,
            sections: vec![ParsedMangaSection {
                name: None,
                volumes: (1..=11)
                    .map(|n| crate::mangacon::parser::ParsedMangaVolume {
                        key: format!("v{n}"),
                        title: format!("第{n:02}话"),
                        already_downloaded: false,
                        already_queued: false,
                    })
                    .collect(),
            }],
            dedupe_match: None,
            similar_matches: vec![],
        };
        lib_db
            .connection()
            .execute(
                "INSERT INTO remote_bind_cache(comic_id, location, scan_state, recommended_uri, cp_parsed_json, updated_at) VALUES (?1, '已封包连载漫', 'matched', 'cp:packed_series', ?2, 100)",
                params![comic_id, serde_json::to_string(&cached_parsed).unwrap()],
            )
            .unwrap();
        drop(lib_db);

        let res = apply_batch_bind_comics(
            &db_path,
            &db_path,
            &shelf,
            ApplyBatchBindRequest {
                selections: vec![BatchBindSelection {
                    comic_id: comic_id.to_string(),
                    location: "已封包连载漫".to_string(),
                    target_uri: "cp:packed_series".to_string(),
                }],
                queue_new_remote_chapters: false,
            },
        )
        .expect("apply batch bind on cbz comic");

        assert_eq!(res.bound_count, 1);
        assert_eq!(
            res.new_remote_chapters_marked, 1,
            "only 第11话 should be marked new; existing 第01..10话.cbz must NOT be marked as missing/unread!"
        );
    }

    #[test]
    fn apply_batch_bind_uses_extra_root_local_path_and_chapters_fallback_without_requeueing() {
        let tmp = tempfile::tempdir().unwrap();
        let main_shelf = tmp.path().join("main_shelf");
        let extra_root = tmp.path().join("extra_drive_root");
        let db_path = main_shelf.join(".manga-library").join("manga-library.sqlite");
        let extra_comic_dir = extra_root.join("外盘连载漫");
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        fs::create_dir_all(&extra_comic_dir).unwrap();

        // Chapters 1..=10 live ONLY on `extra_root` (NOT under `main_shelf`)
        for i in 1..=10 {
            crate::mangacon::chapter_units::write_test_zip_archive(
                &extra_comic_dir.join(format!("第{i:02}话.cbz")),
                &[("001.jpg", b"\xFF\xD8\xFF\xE0fakejpeg")],
            );
        }

        let lib_db = crate::db::LibraryDatabase::open(&db_path).unwrap();
        lib_db.migrate().unwrap();
        ensure_remote_bind_cache_table(lib_db.connection()).unwrap();

        // Comic 1: exists on `extra_root` via `comics.local_path`
        let cid_extra = "local:extra_root_series";
        lib_db
            .connection()
            .execute(
                "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count, scan_status) VALUES (?1, '外盘连载漫', '外盘连载漫', ?1, ?2, 10, 'matched')",
                params![cid_extra, extra_comic_dir.to_string_lossy().as_ref()],
            )
            .unwrap();

        // Comic 2: offline/unmounted directory, but `chapters` table already knows 第01..05话
        let cid_db_fallback = "local:offline_db_fallback";
        let missing_dir = extra_root.join("离线回退漫");
        lib_db
            .connection()
            .execute(
                "INSERT INTO comics(id, name, location, source_uri, local_path, chapter_count, scan_status) VALUES (?1, '离线回退漫', '离线回退漫', ?1, ?2, 5, 'matched')",
                params![cid_db_fallback, missing_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
        for i in 1..=5 {
            lib_db
                .connection()
                .execute(
                    "INSERT INTO chapters(id, comic_id, title, path, ordinal, page_count) VALUES (?1, ?2, ?3, ?4, ?5, 10)",
                    params![
                        format!("{cid_db_fallback}::ch{i}"),
                        cid_db_fallback,
                        format!("第{i:02}话"),
                        missing_dir.join(format!("第{i:02}话.cbz")).to_string_lossy().as_ref(),
                        i as f64
                    ],
                )
                .unwrap();
        }

        let make_parsed = |uri: &str, name: &str, max_ep: usize| ParsedMangaUrlResult {
            source_key: "cp".to_string(),
            source_label: "拷贝漫画".to_string(),
            uri: uri.to_string(),
            manga_key: uri.trim_start_matches("cp:").to_string(),
            domain: Some("www.copy20.com".to_string()),
            canonical_url: format!("https://www.copy20.com/comic/{}", uri.trim_start_matches("cp:")),
            name: name.to_string(),
            location: name.to_string(),
            aliases: vec![],
            authors: vec!["作者".to_string()],
            finished: Some(false),
            cover_url: None,
            cover_data_url: None,
            last_update: Some(format!("第{max_ep:02}话")),
            already_in_favorites: false,
            existing_manga_id: None,
            total_chapters: max_ep,
            downloaded_chapters: 0,
            sections: vec![ParsedMangaSection {
                name: None,
                volumes: (1..=max_ep)
                    .map(|n| crate::mangacon::parser::ParsedMangaVolume {
                        key: format!("v{n}"),
                        title: format!("第{n:02}话"),
                        already_downloaded: false,
                        already_queued: false,
                    })
                    .collect(),
            }],
            dedupe_match: None,
            similar_matches: vec![],
        };

        lib_db
            .connection()
            .execute(
                "INSERT INTO remote_bind_cache(comic_id, location, scan_state, recommended_uri, cp_parsed_json, updated_at) VALUES (?1, '外盘连载漫', 'matched', 'cp:extra_series', ?2, 100)",
                params![cid_extra, serde_json::to_string(&make_parsed("cp:extra_series", "外盘连载漫", 11)).unwrap()],
            )
            .unwrap();
        lib_db
            .connection()
            .execute(
                "INSERT INTO remote_bind_cache(comic_id, location, scan_state, recommended_uri, cp_parsed_json, updated_at) VALUES (?1, '离线回退漫', 'matched', 'cp:offline_series', ?2, 100)",
                params![cid_db_fallback, serde_json::to_string(&make_parsed("cp:offline_series", "离线回退漫", 6)).unwrap()],
            )
            .unwrap();
        drop(lib_db);

        let res = apply_batch_bind_comics(
            &db_path,
            &db_path,
            &main_shelf,
            ApplyBatchBindRequest {
                selections: vec![
                    BatchBindSelection {
                        comic_id: cid_extra.to_string(),
                        location: "外盘连载漫".to_string(),
                        target_uri: "cp:extra_series".to_string(),
                    },
                    BatchBindSelection {
                        comic_id: cid_db_fallback.to_string(),
                        location: "离线回退漫".to_string(),
                        target_uri: "cp:offline_series".to_string(),
                    },
                ],
                queue_new_remote_chapters: false,
            },
        )
        .expect("apply batch bind for extra_root & db-fallback comics");

        assert_eq!(res.bound_count, 2);
        assert_eq!(
            res.new_remote_chapters_marked, 2,
            "only 第11话 (extra_root) and 第06话 (chapters table fallback) should be marked new!"
        );
    }
}
