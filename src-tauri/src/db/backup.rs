use super::*;
use std::io::{BufReader, Read};

pub(crate) struct RestorePlan {
    pub(super) payload: LibraryBackupPayload,
    pub(super) targets: HashMap<String, String>,
}

impl RestorePlan {
    pub(crate) fn summary(&self) -> String {
        format!(
            "备份时间 {}\n已匹配 {} 本，未匹配 {} 本。\n将合并书签、书单和阅读统计，并写入匹配书目的收藏、续读位置和阅读偏好。当前记录可能被覆盖，建议先导出备份。\n\n确认恢复？",
            self.payload.exported_at,
            self.targets.len(),
            self.payload.comics.len() - self.targets.len(),
        )
    }
}

pub(super) fn check_size(size: u64) -> Result<()> {
    if size > MAX_BACKUP_JSON_BYTES {
        anyhow::bail!(
            "备份大小为 {size} 字节，超过 {} MiB 读写上限。原文件未改动。",
            MAX_BACKUP_JSON_BYTES / 1024 / 1024
        );
    }
    Ok(())
}

// An occupied key with no index explicitly marks a collision. Never fall through
// to a weaker key after encountering an ambiguous match.
#[derive(Default)]
struct UniqueIndex(HashMap<String, Option<usize>>);

impl UniqueIndex {
    fn add(&mut self, key: String, index: usize) {
        if !key.is_empty() {
            self.0
                .entry(key)
                .and_modify(|entry| *entry = None)
                .or_insert(Some(index));
        }
    }
}

fn uri_key(value: Option<&str>) -> String {
    let key = value.unwrap_or_default().trim().to_ascii_lowercase();
    if key.starts_with("local:") {
        String::new()
    } else {
        key
    }
}

pub(super) fn match_books(
    payload: &LibraryBackupPayload,
    existing: &[Comic],
) -> Result<HashMap<String, String>> {
    if existing.is_empty() {
        anyhow::bail!("当前书架尚未扫描入库，请先扫描书架后再导入备份");
    }
    let (mut ids, mut uris, mut locations, mut names) = (
        UniqueIndex::default(),
        UniqueIndex::default(),
        UniqueIndex::default(),
        UniqueIndex::default(),
    );
    for (index, comic) in existing.iter().enumerate() {
        ids.add(comic.id.clone(), index);
        uris.add(uri_key(comic.source_uri.as_deref()), index);
        locations.add(normalize_backup_match_key(&comic.location), index);
        names.add(normalize_backup_match_key(&comic.name), index);
    }
    let mut matched = HashMap::new();
    let mut seen = HashSet::new();
    let mut claimed = HashSet::new();
    for entry in &payload.comics {
        if entry.id.trim().is_empty() || !seen.insert(&entry.id) {
            anyhow::bail!("备份中「{}」的标识为空或重复，未写入数据", entry.name);
        }
        let candidate = ids
            .0
            .get(&entry.id)
            .or_else(|| uris.0.get(&uri_key(entry.source_uri.as_deref())))
            .or_else(|| {
                locations
                    .0
                    .get(&normalize_backup_match_key(&entry.location))
            })
            .or_else(|| names.0.get(&normalize_backup_match_key(&entry.name)));
        let Some(index) = candidate else { continue };
        let Some(i) = index else {
            anyhow::bail!(
                "「{}」有多个可能匹配的书目，未写入数据。请先区分同名目录或绑定唯一来源。",
                entry.name
            );
        };
        let target = &existing[*i];
        if !claimed.insert(*i) {
            anyhow::bail!(
                "多条备份记录同时匹配「{}」，未写入数据。请检查书名与来源。",
                target.name
            );
        }
        matched.insert(entry.id.clone(), target.id.clone());
    }
    if matched.is_empty() && !payload.comics.is_empty() {
        anyhow::bail!("没有匹配的书目，未写入数据。请核对备份与当前书架。");
    }
    Ok(matched)
}

impl LibraryDatabase {
    pub(crate) fn prepare_restore(&self, input_path: &Path) -> Result<RestorePlan> {
        let file = std::fs::File::open(input_path).map_err(|err| {
            anyhow::anyhow!("读取备份文件失败（{}）: {err}", input_path.display())
        })?;
        check_size(file.metadata()?.len())?;
        let mut reader = BufReader::new(file.take(MAX_BACKUP_JSON_BYTES + 1));
        let payload: LibraryBackupPayload = serde_json::from_reader(&mut reader)
            .map_err(|err| anyhow::anyhow!("解析书库备份 JSON 失败: {err}"))?;
        check_size(MAX_BACKUP_JSON_BYTES + 1 - reader.get_ref().limit())?;
        if payload.version != SUPPORTED_BACKUP_VERSION {
            anyhow::bail!(
                "不支持的书库备份格式版本（v{}），当前仅支持 v{} 格式",
                payload.version,
                SUPPORTED_BACKUP_VERSION
            );
        }
        let targets = match_books(&payload, &self.list_comics()?)?;
        Ok(RestorePlan { payload, targets })
    }
}
