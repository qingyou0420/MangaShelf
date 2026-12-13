//! OS-native CJK Traditional-to-Simplified conversion, variant kanji folding,
//! sequel/spinoff guard, and 7-tier cross-site manga title similarity scoring.

use std::collections::HashSet;

#[cfg(windows)]
fn os_traditional_to_simplified(input: &str) -> String {
    #[link(name = "kernel32")]
    extern "system" {
        fn LCMapStringEx(
            lp_locale_name: *const u16,
            dw_map_flags: u32,
            lp_src_str: *const u16,
            cch_src: i32,
            lp_dest_str: *mut u16,
            cch_dest: i32,
            lp_version_information: *const core::ffi::c_void,
            lp_reserved: *mut core::ffi::c_void,
            sort_handle: isize,
        ) -> i32;
    }

    const LCMAP_SIMPLIFIED_CHINESE: u32 = 0x0200_0000;
    if input.is_empty() {
        return String::new();
    }
    let src: Vec<u16> = input.encode_utf16().collect();
    if src.is_empty() {
        return String::new();
    }
    let locale: [u16; 6] = [
        b'z' as u16,
        b'h' as u16,
        b'-' as u16,
        b'C' as u16,
        b'N' as u16,
        0,
    ];
    // SAFETY: `locale` is NUL-terminated UTF-16 `"zh-CN\0"`, and `src` is a valid UTF-16 slice
    // with explicit length `src.len() as i32`. First call queries buffer size; second writes into `dst`.
    unsafe {
        let needed = LCMapStringEx(
            locale.as_ptr(),
            LCMAP_SIMPLIFIED_CHINESE,
            src.as_ptr(),
            src.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
        );
        if needed <= 0 {
            return input.to_string();
        }
        let mut dst = vec![0u16; needed as usize];
        let written = LCMapStringEx(
            locale.as_ptr(),
            LCMAP_SIMPLIFIED_CHINESE,
            src.as_ptr(),
            src.len() as i32,
            dst.as_mut_ptr(),
            needed,
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
        );
        if written <= 0 {
            return input.to_string();
        }
        String::from_utf16_lossy(&dst[..written as usize])
    }
}

#[cfg(not(windows))]
fn os_traditional_to_simplified(input: &str) -> String {
    input.to_string()
}

fn fold_cjk_char(ch: char) -> char {
    if ('\u{FF01}'..='\u{FF5E}').contains(&ch) {
        if let Some(ascii) = char::from_u32(ch as u32 - 0xFEE0) {
            return ascii;
        }
    }
    match ch {
        '裡' | '裏' => '里',
        '屍' => '尸',
        '夥' => '伙',
        '藉' => '借',
        '於' => '于',
        '後' => '后',
        '覆' => '复',
        '鍊' | '錬' => '炼',
        '託' => '托',
        '遊' => '游',
        '臺' | '檯' | '颱' => '台',
        '妳' => '你',
        '線' | '綫' => '线',
        '貓' => '猫',
        '雞' | '鷄' => '鸡',
        '髒' => '脏',
        '髮' | '發' => '发',
        '麵' => '面',
        '鬥' | '鬭' | '闘' => '斗',
        '鬆' => '松',
        '穀' => '谷',
        '醜' => '丑',
        '鹹' => '咸',
        '麽' | '麼' => '么',
        '隻' => '只',
        '餘' => '余',
        '徵' => '征',
        '慾' => '欲',
        '嚐' => '尝',
        '迴' => '回',
        '甦' => '苏',
        '昇' => '升',
        '妝' | '粧' => '妆',
        '鉤' | '鈎' => '钩',
        '鍾' | '鐘' => '钟',
        '製' => '制',
        '剋' => '克',
        '樑' => '梁',
        '剣' | '劍' => '剑',
        '悪' | '惡' => '恶',
        '転' | '轉' => '转',
        '異' => '异',
        '獣' | '獸' => '兽',
        '竜' | '龍' => '龙',
        '姫' => '姬',
        '嬢' => '娘',
        '様' | '樣' => '样',
        '戦' | '戰' => '战',
        '鉄' | '鐵' => '铁',
        '銀' => '银',
        '黒' => '黑',
        '桜' | '櫻' => '樱',
        '駅' | '驛' => '驿',
        '処' | '處' => '处',
        '帰' | '歸' => '归',
        '変' | '變' => '变',
        '戀' => '恋',
        '姉' => '姐',
        '學' => '学',
        '園' => '园',
        '語' => '语',
        '險' | '険' => '险',
        '雙' | '双' => '双',
        '強' => '强',
        '術' => '术',
        '間' => '间',
        '俠' | '侠' => '侠',
        '敗' => '败',
        '詠' => '咏',
        '獨' | '独' => '独',
        '級' => '级',
        '獵' | '猟' => '猎',
        '殺' | '杀' => '杀',
        '驅' | '駆' => '驱',
        '墮' | '堕' => '堕',
        '聖' | '圣' => '圣',
        '賢' => '贤',
        '孫' => '孙',
        '職' => '职',
        '無' => '无',
        '與' | '与' => '与',
        '傭' => '佣',
        '邊' | '辺' => '边',
        '藥' | '薬' => '药',
        '師' => '师',
        '陰' => '阴',
        '陽' => '阳',
        '記' => '记',
        '紀' => '纪',
        '喪' => '丧',
        '襲' => '袭',
        '擊' | '撃' => '击',
        '歡' | '歓' => '欢',
        '樂' | '楽' => '乐',
        '宮' => '宫',
        '電' => '电',
        '鋸' => '锯',
        '納' => '纳',
        _ => ch,
    }
}

pub fn to_simplified_folded(raw: &str) -> String {
    let t2s = os_traditional_to_simplified(raw);
    let mut folded: String = t2s.chars().map(fold_cjk_char).collect();
    for (from, to) in [
        ("链金术", "炼金术"),
        ("計畫", "计划"),
        ("計划", "计划"),
        ("画划", "计划"),
        ("崩坯", "崩坏"),
        ("转生战机", "转生战记"),
    ] {
        if folded.contains(from) {
            folded = folded.replace(from, to);
        }
    }
    folded
}

pub fn normalize_match_key(raw: &str) -> String {
    to_simplified_folded(raw)
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Strips leading/trailing decorative annotations like `[汉化] 书名 (完结)` or `书名【台版】`
/// while preserving inline emphasis brackets inside light-novel titles (e.g. `我要【招架】一切`).
pub fn strip_decorative_brackets(raw: &str) -> String {
    let folded = to_simplified_folded(raw);
    let mut s = folded.trim();

    loop {
        let mut changed = false;
        // Strip leading bracket group `[...]`, `【...】`, `(...)`, `（...）`
        for (open, close) in [('(', ')'), ('（', '）'), ('[', ']'), ('【', '】')] {
            if let Some(rest) = s.strip_prefix(open) {
                if let Some(end_idx) = rest.find(close) {
                    let after = rest[end_idx + close.len_utf8()..].trim();
                    if normalize_match_key(after).chars().count() >= 2 {
                        s = after;
                        changed = true;
                        break;
                    }
                }
            }
        }
        // Strip trailing bracket group `[...]`, `【...】`, `(...)`, `（...）`
        for (open, close) in [('(', ')'), ('（', '）'), ('[', ']'), ('【', '】')] {
            if let Some(before_close) = s.strip_suffix(close) {
                if let Some(open_idx) = before_close.rfind(open) {
                    let before = before_close[..open_idx].trim();
                    if normalize_match_key(before).chars().count() >= 2 {
                        s = before;
                        changed = true;
                        break;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    s.to_string()
}

fn find_subtitle_split_index(trimmed: &str) -> Option<(usize, usize)> {
    let explicit_delimiters = ['~', '～', '—', '－', '─', '：', ':', '（', '('];
    let mut best: Option<(usize, usize)> = trimmed
        .find(explicit_delimiters)
        .map(|idx| (idx, trimmed[idx..].chars().next().map_or(1, char::len_utf8)));

    // Also treat ` -` / `-` after a CJK char or whitespace (e.g. `蓝色监狱 -凪-`, `Blue Lock - Episode Nagi`)
    // as a subtitle delimiter without splitting hyphenated words like `Re-Zero`.
    for (idx, ch) in trimmed.char_indices() {
        if ch == '-' {
            let prev_char = trimmed[..idx].chars().next_back();
            let next_char = trimmed[idx + 1..].chars().next();
            let prev_ok = prev_char.is_some_and(|c| c.is_whitespace() || is_cjk_char(c))
                || (prev_char.is_some() && next_char.is_some_and(is_cjk_char));
            let next_ok = next_char.is_some();
            if prev_ok && next_ok {
                if best.is_none_or(|(b_idx, _)| idx < b_idx) {
                    best = Some((idx, 1));
                }
                break;
            }
        }
    }
    best
}

pub fn extract_core_before_subtitle(raw: &str) -> String {
    let folded = to_simplified_folded(raw);
    let trimmed = folded.trim();
    if let Some((idx, _)) = find_subtitle_split_index(trimmed) {
        let prefix = trimmed[..idx].trim();
        let norm_prefix = normalize_match_key(prefix);
        if norm_prefix.chars().count() >= 3 {
            return norm_prefix;
        }
    }
    normalize_match_key(trimmed)
}

pub fn extract_subtitle_key(raw: &str) -> Option<String> {
    let folded = to_simplified_folded(raw);
    let trimmed = folded.trim();
    let (idx, delim_len) = find_subtitle_split_index(trimmed)?;
    let prefix = trimmed[..idx].trim();
    if normalize_match_key(prefix).chars().count() < 3 {
        return None;
    }
    let rest = trimmed[idx + delim_len..].trim();
    let norm_sub = normalize_match_key(rest);
    if norm_sub.is_empty() {
        return None;
    }
    if has_cjk(&norm_sub) || norm_sub.chars().count() >= 2 {
        Some(norm_sub)
    } else {
        None
    }
}

pub fn has_distinct_non_empty_subtitles(a: &str, b: &str) -> bool {
    match (extract_subtitle_key(a), extract_subtitle_key(b)) {
        (Some(sa), Some(sb)) => sa != sb && bigram_dice_similarity(&sa, &sb) < 0.45,
        _ => false,
    }
}

fn has_subtitle_delimiter(raw: &str) -> bool {
    let folded = to_simplified_folded(raw);
    find_subtitle_split_index(folded.trim()).is_some()
}

pub fn longest_common_substring_chars(a: &str, b: &str) -> usize {
    let ca: Vec<char> = a.chars().collect();
    let cb: Vec<char> = b.chars().collect();
    if ca.is_empty() || cb.is_empty() {
        return 0;
    }
    let mut prev = vec![0usize; cb.len() + 1];
    let mut curr = vec![0usize; cb.len() + 1];
    let mut best = 0usize;
    for &x in &ca {
        for (j, &y) in cb.iter().enumerate() {
            if x == y {
                curr[j + 1] = prev[j] + 1;
                if curr[j + 1] > best {
                    best = curr[j + 1];
                }
            } else {
                curr[j + 1] = 0;
            }
        }
        std::mem::swap(&mut prev, &mut curr);
        curr.fill(0);
    }
    best
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(is_cjk_char)
}

fn is_ascii_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
}

fn contains_bounded_ascii_token(haystack: &str, token: &str) -> bool {
    let mut search_from = 0usize;
    while let Some(rel) = haystack[search_from..].find(token) {
        let start = search_from + rel;
        let end = start + token.len();
        let left_ok = haystack[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ascii_word_char(c));
        let right_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_ascii_word_char(c));
        if left_ok && right_ok {
            return true;
        }
        search_from = start + 1;
    }
    false
}

/// Detects sequel, spinoff, fanbook, or special-edition markers so two distinct works
/// in the same franchise are NEVER merged as duplicates.
pub fn extract_sequel_or_spinoff_tag(title: &str) -> Option<String> {
    let folded = to_simplified_folded(title).to_lowercase();
    let trimmed = folded.trim();

    for marker in [
        "外传",
        "前传",
        "续篇",
        "四格",
        "4格",
        "画集",
        "公式书",
        "设定集",
        "同人志",
        "全彩版",
        "条漫版",
        "彩色版",
        "短篇集",
        "アンソロジー",
        "episode of",
        "组队任务",
        "诸神黄昏",
        "失意的魔术师",
        "共和国篇",
        "学园篇",
        "人生的一日",
        "大乱斗",
        "小剧场",
        "第二部",
        "第2部",
        "第三部",
        "第3部",
        "第四部",
        "第4部",
        "第五部",
        "第5部",
        "第六部",
        "第6部",
        "第七部",
        "第7部",
        "第八部",
        "第8部",
        "第九部",
        "第9部",
        "第二季",
        "第2季",
        "第三季",
        "第3季",
        "第四季",
        "第4季",
        "第五季",
        "第5季",
        "第六季",
        "第6季",
        "第七季",
        "第7季",
        "第八季",
        "第8季",
        "第九季",
        "第9季",
        "2nd",
        "3rd",
    ] {
        if trimmed.contains(marker) {
            return Some(marker.to_string());
        }
    }

    // Season N / Part N / S2..S9 (bounded ASCII tokens to avoid matching e.g. `ps2` or `party`)
    for n in 2..=9u8 {
        for pat in [
            format!("season {n}"),
            format!("season{n}"),
            format!("part {n}"),
            format!("part{n}"),
            format!("s{n}"),
        ] {
            if contains_bounded_ascii_token(trimmed, &pat) {
                return Some(pat);
            }
        }
    }

    // Unicode Roman numerals Ⅱ / Ⅲ / Ⅳ
    for (glyph, tag) in [('Ⅱ', "roman:ii"), ('Ⅲ', "roman:iii"), ('Ⅳ', "roman:iv")] {
        if title.contains(glyph) {
            return Some(tag.to_string());
        }
    }

    // ASCII Roman numerals II / III / IV (require a non-empty prefix before the numeral so
    // standalone words don't accidentally match, and require non-ASCII-alphanumeric boundaries)
    for (numeral, tag) in [("iii", "roman:iii"), ("iv", "roman:iv"), ("ii", "roman:ii")] {
        let mut search_from = 0usize;
        while let Some(rel) = trimmed[search_from..].find(numeral) {
            let start = search_from + rel;
            let end = start + numeral.len();
            let left_char = trimmed[..start].chars().next_back();
            let right_char = trimmed[end..].chars().next();
            let left_ok = left_char.is_some_and(|c| !is_ascii_word_char(c));
            let right_ok = right_char.is_none_or(|c| !is_ascii_word_char(c));
            if left_ok && right_ok {
                return Some(tag.to_string());
            }
            search_from = start + 1;
        }
    }

    if trimmed.ends_with("的日常")
        || trimmed.contains("的日常~")
        || trimmed.contains("的日常～")
        || trimmed.contains("的日常:")
        || trimmed.contains("的日常：")
    {
        return Some("的日常".to_string());
    }
    if trimmed.ends_with("日记") && trimmed.chars().count() >= 5 {
        return Some("日记".to_string());
    }

    if trimmed.contains(" if ")
        || trimmed.contains("if篇")
        || trimmed.ends_with(" if")
        || trimmed.contains("了if ")
    {
        return Some("if".to_string());
    }

    if trimmed.ends_with("re") && !trimmed.ends_with("care") && !trimmed.ends_with("more") {
        let without_re = trimmed.trim_end_matches("re").trim();
        if without_re
            .chars()
            .last()
            .is_some_and(|c| !c.is_ascii_alphabetic())
        {
            return Some("re".to_string());
        }
    }
    for tail in [" 解", " 异", " 改", " 零"] {
        if trimmed.ends_with(tail) {
            return Some(tail.trim().to_string());
        }
    }

    None
}

pub fn extract_char_bigrams(norm: &str) -> HashSet<(char, char)> {
    char_bigrams(norm)
}

fn char_bigrams(norm: &str) -> HashSet<(char, char)> {
    let chars: Vec<char> = norm.chars().collect();
    if chars.len() < 2 {
        let mut s = HashSet::new();
        if let Some(&c) = chars.first() {
            s.insert((c, '_'));
        }
        return s;
    }
    let mut set = HashSet::with_capacity(chars.len() - 1);
    for pair in chars.windows(2) {
        set.insert((pair[0], pair[1]));
    }
    set
}

fn strip_common_isekai_tropes(norm: &str) -> String {
    let mut out = norm.to_string();
    for trope in [
        "异世界",
        "转生",
        "冒险者",
        "地下城",
        "魔王大人",
        "勇者队伍",
        "最强",
        "无双",
        "大小姐",
        "恶役千金",
    ] {
        out = out.replace(trope, "");
    }
    out
}

pub fn bigram_dice_similarity(a: &str, b: &str) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let ba = char_bigrams(a);
    let bb = char_bigrams(b);
    if ba.is_empty() || bb.is_empty() {
        return 0.0;
    }
    let inter = ba.intersection(&bb).count();
    (2.0 * inter as f32) / ((ba.len() + bb.len()) as f32)
}

pub(crate) fn split_remote_uri(uri: Option<&str>) -> Option<(&str, &str)> {
    let u = uri?.trim();
    if u.is_empty() || u.to_ascii_lowercase().starts_with("local:") {
        return None;
    }
    let (scheme, key) = u.split_once(':')?;
    if scheme.trim().is_empty() || key.trim().is_empty() {
        return None;
    }
    Some((scheme.trim(), key.trim()))
}

pub(crate) fn authors_overlap(a_authors: &[String], b_authors: &[String]) -> bool {
    if a_authors.is_empty() || b_authors.is_empty() {
        return false;
    }
    let a_norm: HashSet<String> = a_authors
        .iter()
        .map(|s| normalize_match_key(s))
        .filter(|s| s.chars().count() >= 2)
        .collect();
    if a_norm.is_empty() {
        return false;
    }
    b_authors
        .iter()
        .map(|s| normalize_match_key(s))
        .any(|k| k.chars().count() >= 2 && a_norm.contains(&k))
}

#[allow(clippy::too_many_arguments)]
pub fn same_manga_similarity(
    a_name: &str,
    a_aliases: &[String],
    a_authors: &[String],
    a_uri: Option<&str>,
    b_name: &str,
    b_aliases: &[String],
    b_authors: &[String],
    b_uri: Option<&str>,
) -> Option<(f32, String)> {
    if let (Some((sa, ka)), Some((sb, kb))) = (split_remote_uri(a_uri), split_remote_uri(b_uri)) {
        if sa.eq_ignore_ascii_case(sb) {
            if ka.eq_ignore_ascii_case(kb) {
                return Some((1.0, "同一漫画源重复记录".to_string()));
            }
            return None;
        }
    }

    let tag_a = extract_sequel_or_spinoff_tag(a_name);
    let tag_b = extract_sequel_or_spinoff_tag(b_name);
    if tag_a != tag_b {
        return None;
    }

    let key_a = normalize_match_key(a_name);
    let key_b = normalize_match_key(b_name);
    if key_a.is_empty() || key_b.is_empty() {
        return None;
    }

    if key_a == key_b {
        return Some((1.0, "繁简/异体字同名".to_string()));
    }

    let clean_a = normalize_match_key(&strip_decorative_brackets(a_name));
    let clean_b = normalize_match_key(&strip_decorative_brackets(b_name));
    if !clean_a.is_empty() && clean_a == clean_b && clean_a.chars().count() >= 2 {
        return Some((0.98, "去除括号标注后同名".to_string()));
    }

    let mut all_keys_a: HashSet<String> = HashSet::new();
    all_keys_a.insert(key_a.clone());
    for al in a_aliases {
        let al_tag = extract_sequel_or_spinoff_tag(al);
        if al_tag == tag_a || (tag_a.is_some() && al_tag.is_none()) {
            let k = normalize_match_key(al);
            if k.chars().count() >= 2 {
                all_keys_a.insert(k);
            }
        }
    }
    let mut all_keys_b: HashSet<String> = HashSet::new();
    all_keys_b.insert(key_b.clone());
    for al in b_aliases {
        let al_tag = extract_sequel_or_spinoff_tag(al);
        if al_tag == tag_b || (tag_b.is_some() && al_tag.is_none()) {
            let k = normalize_match_key(al);
            if k.chars().count() >= 2 {
                all_keys_b.insert(k);
            }
        }
    }
    if all_keys_a.intersection(&all_keys_b).next().is_some() {
        return Some((0.97, "跨站别名/原名一致".to_string()));
    }

    let distinct_subtitles = has_distinct_non_empty_subtitles(a_name, b_name);
    let cap_for_subtitles = |sim: f32, reason: String| -> (f32, String) {
        if distinct_subtitles {
            (
                sim.min(0.84),
                "主标题一致（不同副标题，需人工确认）".to_string(),
            )
        } else {
            (sim, reason)
        }
    };

    let core_a = extract_core_before_subtitle(a_name);
    let core_b = extract_core_before_subtitle(b_name);
    let both_subtitled = has_subtitle_delimiter(a_name) && has_subtitle_delimiter(b_name);
    let tilde_subtitled = a_name.contains(['~', '～']) || b_name.contains(['~', '～']);
    if core_a == core_b && core_a.chars().count() >= 4 && (both_subtitled || tilde_subtitled) {
        return Some(cap_for_subtitles(
            0.93,
            "主标题一致（含副标题差异）".to_string(),
        ));
    }

    let shared_author = authors_overlap(a_authors, b_authors);
    let mut max_dice = bigram_dice_similarity(&key_a, &key_b);
    for ka in &all_keys_a {
        for kb in &all_keys_b {
            let d = bigram_dice_similarity(ka, kb);
            if d > max_dice {
                max_dice = d;
            }
        }
    }

    if shared_author && max_dice >= 0.42 {
        return Some(cap_for_subtitles(
            (0.88 + max_dice * 0.10).min(0.96),
            "同作者跨站异译同书".to_string(),
        ));
    }

    let min_len = key_a.chars().count().min(key_b.chars().count());
    let max_len = key_a.chars().count().max(key_b.chars().count());
    if min_len >= 5 && (max_len as f32) <= (min_len as f32) * 1.45 && max_dice >= 0.74 {
        let stripped_a = strip_common_isekai_tropes(&key_a);
        let stripped_b = strip_common_isekai_tropes(&key_b);
        let non_trope_dice = if stripped_a.chars().count() >= 3 && stripped_b.chars().count() >= 3 {
            bigram_dice_similarity(&stripped_a, &stripped_b)
        } else {
            max_dice
        };
        if non_trope_dice >= 0.60 {
            return Some(cap_for_subtitles(
                max_dice,
                "跨站译名微差同书".to_string(),
            ));
        }
    }

    None
}

/// Broader "similar title" matcher used for pre-download warnings so the user can inspect
/// existing bookshelf titles with similar names (different translations, subtitles, spinoffs,
/// colored/remake editions) and decide whether to proceed downloading.
#[allow(clippy::too_many_arguments)]
pub fn similar_title_match(
    a_name: &str,
    a_aliases: &[String],
    a_authors: &[String],
    a_uri: Option<&str>,
    b_name: &str,
    b_aliases: &[String],
    b_authors: &[String],
    b_uri: Option<&str>,
) -> Option<(f32, String)> {
    if let Some(exact) = same_manga_similarity(
        a_name, a_aliases, a_authors, a_uri, b_name, b_aliases, b_authors, b_uri,
    ) {
        return Some(exact);
    }

    let key_a = normalize_match_key(a_name);
    let key_b = normalize_match_key(b_name);
    if key_a.is_empty() || key_b.is_empty() {
        return None;
    }

    let clean_a = normalize_match_key(&strip_decorative_brackets(a_name));
    let clean_b = normalize_match_key(&strip_decorative_brackets(b_name));
    if !clean_a.is_empty() && clean_a == clean_b && clean_a.chars().count() >= 2 {
        let tag_diff =
            extract_sequel_or_spinoff_tag(a_name) != extract_sequel_or_spinoff_tag(b_name);
        return Some((
            if tag_diff { 0.88 } else { 0.96 },
            if tag_diff {
                "同系列衍生/版本差异（书名主体一致）".to_string()
            } else {
                "去除括号标注后同名".to_string()
            },
        ));
    }

    let mut keys_a: Vec<String> = vec![key_a.clone()];
    if !clean_a.is_empty() && clean_a != key_a {
        keys_a.push(clean_a.clone());
    }
    for al in a_aliases {
        let k = normalize_match_key(al);
        if k.chars().count() >= 2 && !keys_a.contains(&k) {
            keys_a.push(k);
        }
    }

    let mut keys_b: Vec<String> = vec![key_b.clone()];
    if !clean_b.is_empty() && clean_b != key_b {
        keys_b.push(clean_b.clone());
    }
    for al in b_aliases {
        let k = normalize_match_key(al);
        if k.chars().count() >= 2 && !keys_b.contains(&k) {
            keys_b.push(k);
        }
    }

    // 1. Exact alias or cleaned-name overlap (even across same-site alternate IDs / editions)
    for ka in &keys_a {
        if keys_b.iter().any(|kb| kb == ka) {
            let tag_diff =
                extract_sequel_or_spinoff_tag(a_name) != extract_sequel_or_spinoff_tag(b_name);
            return Some((
                if tag_diff { 0.88 } else { 0.95 },
                if tag_diff {
                    "同系列不同版本/外传".to_string()
                } else {
                    "书名或别名一致".to_string()
                },
            ));
        }
    }

    let distinct_subtitles = has_distinct_non_empty_subtitles(a_name, b_name);
    let maybe_cap = |sim: f32, reason: String| -> (f32, String) {
        if distinct_subtitles {
            (sim.min(0.84), reason)
        } else {
            (sim, reason)
        }
    };

    // 2. Core title before subtitle (`:`, `：`, `~`, `（`, `[`, etc.) matches (>= 3 chars)
    let core_a = extract_core_before_subtitle(a_name);
    let core_b = extract_core_before_subtitle(b_name);
    if core_a == core_b && core_a.chars().count() >= 3 {
        let tag_diff =
            extract_sequel_or_spinoff_tag(a_name) != extract_sequel_or_spinoff_tag(b_name);
        return Some(maybe_cap(
            if tag_diff { 0.85 } else { 0.90 },
            if tag_diff {
                "同系列外传/续作或不同版本".to_string()
            } else {
                "主标题一致（副标题/标注不同）".to_string()
            },
        ));
    }

    // 3. Containment check (e.g. "迷宫饭" inside "迷宫饭 全彩版" or "关于我转生变成史莱姆" vs "转生史莱姆")
    for ka in &keys_a {
        for kb in &keys_b {
            let (shorter, longer) = if ka.chars().count() <= kb.chars().count() {
                (ka, kb)
            } else {
                (kb, ka)
            };
            let min_required = if has_cjk(shorter) { 3 } else { 5 };
            let short_len = shorter.chars().count();
            if short_len >= min_required && longer.contains(shorter.as_str()) {
                let stripped_short = strip_common_isekai_tropes(shorter);
                let meaningful_len = stripped_short.chars().count();
                if meaningful_len >= min_required || (!has_cjk(shorter) && short_len >= 5) {
                    let ratio = (short_len as f32) / (longer.chars().count().max(1) as f32);
                    let sim = (0.76 + ratio * 0.14).min(0.90);
                    return Some(maybe_cap(sim, "书名包含相同核心词".to_string()));
                }
            } else if short_len == 2 && longer.starts_with(shorter.as_str()) {
                // Short 2-char titles (e.g. `86` vs `86-不存在的战区-`, `王者` vs `王者天下`, `棋魂` vs `棋魂完全版`)
                let raw_longer_has_delim =
                    has_subtitle_delimiter(a_name) || has_subtitle_delimiter(b_name);
                if raw_longer_has_delim || has_cjk(shorter) {
                    let ratio = (short_len as f32) / (longer.chars().count().max(1) as f32);
                    let sim = (0.74 + ratio * 0.12).min(0.86);
                    return Some(maybe_cap(sim, "短书名前缀/副标题相近".to_string()));
                }
            }
        }
    }

    // 4. Shared author + moderate title overlap, or high non-trope Dice / long common substring
    let shared_author = authors_overlap(a_authors, b_authors);
    let mut best_sim = 0.0f32;
    let mut best_reason = String::new();

    for ka in &keys_a {
        let sa = strip_common_isekai_tropes(ka);
        for kb in &keys_b {
            let sb = strip_common_isekai_tropes(kb);
            let raw_dice = bigram_dice_similarity(ka, kb);

            if shared_author && raw_dice >= 0.25 {
                let sim = (0.78 + raw_dice * 0.14).min(0.92);
                if sim > best_sim {
                    best_sim = sim;
                    best_reason = "同作者且书名相近".to_string();
                }
                continue;
            }

            let min_len = ka.chars().count().min(kb.chars().count());
            if min_len < 4 {
                continue;
            }
            if sa.chars().count() < 2 || sb.chars().count() < 2 {
                continue;
            }
            let non_trope_dice = bigram_dice_similarity(&sa, &sb);
            let lcs = longest_common_substring_chars(&sa, &sb);

            if non_trope_dice >= 0.50 {
                let sim = non_trope_dice.clamp(0.55, 0.86);
                if sim > best_sim {
                    best_sim = sim;
                    best_reason = "书名相似（可能为不同译名或同系列）".to_string();
                }
            } else if lcs >= 4 && raw_dice >= 0.36 {
                let sim = (0.58 + raw_dice * 0.30).clamp(0.60, 0.84);
                if sim > best_sim {
                    best_sim = sim;
                    best_reason = "包含相同核心书名片段".to_string();
                }
            }
        }
    }

    if best_sim >= 0.55 {
        Some(maybe_cap(best_sim, best_reason))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_title_match_detects_brackets_subtitles_spinoffs_and_alt_translations() {
        // Decorative brackets match exactly even in same_manga_similarity
        let bracket = same_manga_similarity(
            "[汉化] 迷宫饭 (完结)",
            &[],
            &[],
            None,
            "迷宫饭",
            &[],
            &[],
            None,
        );
        assert!(bracket.is_some());
        assert!(bracket.unwrap().0 >= 0.965);

        // Sequel / spinoff is NOT merged by same_manga_similarity, but IS flagged by similar_title_match
        assert!(same_manga_similarity("鬼灭之刃", &[], &[], None, "鬼灭之刃 外传", &[], &[], None).is_none());
        let spinoff = similar_title_match("鬼灭之刃", &[], &[], None, "鬼灭之刃 外传", &[], &[], None);
        assert!(spinoff.is_some());

        // Different translation with shared core words
        let alt_trans = similar_title_match(
            "关于我转生变成史莱姆这档事",
            &[],
            &[],
            None,
            "转生变成史莱姆",
            &[],
            &[],
            None,
        );
        assert!(alt_trans.is_some());

        // Unrelated isekai titles sharing only generic tropes must NOT false-trigger
        let unrelated = similar_title_match(
            "异世界转生冒险者",
            &[],
            &[],
            None,
            "异世界转生恶役千金",
            &[],
            &[],
            None,
        );
        assert!(unrelated.is_none());
    }

    #[test]
    fn sequel_spinoff_guard_covers_roman_part_season_s2_and_caps_distinct_subtitles() {
        // Extended sequel / spinoff markers
        assert!(extract_sequel_or_spinoff_tag("东京喰种 II").is_some());
        assert!(extract_sequel_or_spinoff_tag("JOJO III").is_some());
        assert!(extract_sequel_or_spinoff_tag("魔装学园 IV").is_some());
        assert!(extract_sequel_or_spinoff_tag("作品 Ⅱ").is_some());
        assert!(extract_sequel_or_spinoff_tag("进击的巨人 Part 2").is_some());
        assert!(extract_sequel_or_spinoff_tag("一拳超人 Season 2").is_some());
        assert!(extract_sequel_or_spinoff_tag("鬼灭之刃 S2").is_some());
        assert!(extract_sequel_or_spinoff_tag("间谍过家家 第2季").is_some());
        assert!(extract_sequel_or_spinoff_tag("葬送的芙莉莲 前传").is_some());
        assert!(extract_sequel_or_spinoff_tag("进击的巨人 续篇").is_some());
        assert!(extract_sequel_or_spinoff_tag("蓝色监狱 外传").is_some());

        // Must NOT false-match English words containing `ii`/`iv`/`s2`
        assert!(extract_sequel_or_spinoff_tag("Civil War").is_none());
        assert!(extract_sequel_or_spinoff_tag("Alive").is_none());
        assert!(extract_sequel_or_spinoff_tag("PS2 冒险记").is_none());

        // Sequel & base title must NEVER merge in same_manga_similarity
        assert!(same_manga_similarity("东京喰种", &[], &[], None, "东京喰种 II", &[], &[], None).is_none());
        assert!(same_manga_similarity("进击的巨人", &[], &[], None, "进击的巨人 Part 2", &[], &[], None).is_none());
        assert!(same_manga_similarity("鬼灭之刃", &[], &[], None, "鬼灭之刃 S2", &[], &[], None).is_none());
        assert!(same_manga_similarity("间谍过家家", &[], &[], None, "间谍过家家 第2季", &[], &[], None).is_none());

        // Distinct non-empty subtitles MUST cap similarity at <= 0.84 (confirmation, never >= 0.92 silent hide)
        let sub_pair = same_manga_similarity(
            "蓝色监狱 -凪-",
            &[],
            &["金城宗幸".to_string()],
            Some("cp:bluelock_nagi"),
            "蓝色监狱 -玲王-",
            &[],
            &["金城宗幸".to_string()],
            Some("mhg:12345"),
        )
        .expect("should still flag for manual confirmation");
        assert!(
            sub_pair.0 <= 0.84 + 1e-5,
            "distinct subtitles must cap similarity at 0.84, got {}",
            sub_pair.0
        );

        let colon_pair = same_manga_similarity(
            "精灵幻想记：前日谈",
            &[],
            &[],
            Some("cp:a"),
            "精灵幻想记：异界篇",
            &[],
            &[],
            Some("mhg:b"),
        )
        .expect("colon subtitle pair");
        assert!(
            colon_pair.0 <= 0.84 + 1e-5,
            "distinct colon subtitles must cap at 0.84, got {}",
            colon_pair.0
        );
    }
}
