//! Shared title normalization, chapter gap folding, folder sanitization, and source metadata helpers.

use std::collections::HashMap;

pub fn extract_uri_source_key(uri: &str) -> &str {
    uri.split(':').next().unwrap_or("").trim()
}

pub fn source_label_for_uri(uri: &str) -> String {
    let prefix = extract_uri_source_key(uri);
    match prefix {
        "cp" => "拷贝漫画".to_string(),
        "mhg" => "漫画柜".to_string(),
        "dm5" => "动漫屋".to_string(),
        "bz" => "包子漫画".to_string(),
        "1234" => "漫画1234".to_string(),
        "bato" => "BATO".to_string(),
        "nt" => "Manganato".to_string(),
        "park" => "MangaPark".to_string(),
        "gf" => "古风漫画".to_string(),
        other if !other.is_empty() => other.to_uppercase(),
        _ => "漫画源".to_string(),
    }
}

pub fn default_domain_for_source(source_key: &str) -> &'static str {
    match source_key {
        "cp" => "www.copy20.com",
        "mhg" => "www.manhuagui.com",
        "dm5" => "www.dm5.com",
        "bz" => "www.mangabz.com",
        "1234" => "www.wmh1234.com",
        "bato" => "bato.to",
        "nt" => "chapmanganato.to",
        "park" => "mangapark.net",
        _ => "",
    }
}

pub fn sanitize_windows_folder_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        if ch.is_control() {
            continue;
        }
        match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('_'),
            _ => out.push(ch),
        }
    }
    let trimmed = out.trim().trim_end_matches('.').trim().to_string();
    if trimmed.is_empty() {
        "未命名漫画".to_string()
    } else {
        trimmed
    }
}

pub fn normalize_alnum_lower(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn normalize_chapter_title_for_gap(title: &str) -> String {
    let compact = title
        .trim()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(|ch| normalize_chapter_char(ch).to_lowercase())
        .collect::<String>();
    strip_digit_padding(&compact)
}

fn normalize_chapter_char(ch: char) -> char {
    match ch {
        '話' => '话',
        '巻' => '卷',
        '０' => '0',
        '１' => '1',
        '２' => '2',
        '３' => '3',
        '４' => '4',
        '５' => '5',
        '６' => '6',
        '７' => '7',
        '８' => '8',
        '９' => '9',
        _ => ch,
    }
}

fn strip_digit_padding(value: &str) -> String {
    let mut output = String::new();
    let mut digits = String::new();

    for ch in value.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            push_unpadded_digits(&mut output, &mut digits);
            output.push(ch);
        }
    }
    push_unpadded_digits(&mut output, &mut digits);

    output
}

fn push_unpadded_digits(output: &mut String, digits: &mut String) {
    if digits.is_empty() {
        return;
    }
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        output.push('0');
    } else {
        output.push_str(trimmed);
    }
    digits.clear();
}

/// Disambiguates duplicate chapter titles (e.g. multiple `"短篇"` or `"番外"`) so they never overwrite
/// the same chapter subfolder on disk.
pub fn disambiguate_key_titles<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> HashMap<String, String> {
    let mut seen_counts: HashMap<String, usize> = HashMap::new();
    let mut result: HashMap<String, String> = HashMap::new();
    for (raw_key, raw_title) in entries {
        let key = raw_key.trim();
        let title = raw_title.trim();
        if key.is_empty() || title.is_empty() || result.contains_key(key) {
            continue;
        }
        let base_folder = sanitize_windows_folder_name(title).to_lowercase();
        let count = seen_counts
            .entry(base_folder)
            .and_modify(|c| *c += 1)
            .or_insert(1);
        let effective = if *count > 1 {
            format!("{title} ({count})")
        } else {
            title.to_string()
        };
        result.insert(key.to_string(), effective);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_gap_titles_and_source_labels() {
        assert_eq!(normalize_chapter_title_for_gap("第００8話 "), "第8话");
        assert_eq!(normalize_chapter_title_for_gap("第00卷"), "第0卷");
        assert_eq!(source_label_for_uri("nt:solo-leveling"), "Manganato");
        assert_eq!(source_label_for_uri("gf:123"), "古风漫画");
        assert_eq!(source_label_for_uri("cp:abc"), "拷贝漫画");
    }

    #[test]
    fn disambiguates_colliding_chapter_titles() {
        let map = disambiguate_key_titles([("k1", "短篇"), ("k2", "短篇"), ("k3", "第01话")]);
        assert_eq!(map.get("k1").map(String::as_str), Some("短篇"));
        assert_eq!(map.get("k2").map(String::as_str), Some("短篇 (2)"));
        assert_eq!(map.get("k3").map(String::as_str), Some("第01话"));
    }
}
