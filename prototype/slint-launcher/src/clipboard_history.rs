//! 原生常驻环形剪贴板历史存储（非破坏性读取、单调 seq、图片磁盘配额与按需非阻塞推送队列）。

use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

pub const HISTORY_MAX_ENTRIES: usize = 300;
pub const HISTORY_MAX_IMAGES: usize = 50;
pub const HISTORY_MAX_IMAGE_BYTES: u64 = 128 * 1024 * 1024;
pub const HISTORY_PAGE_MAX_ITEMS: usize = 50;
pub const HISTORY_PAGE_MAX_BYTES: usize = 900 * 1024;
const EVENT_QUEUE_MAX: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardHistoryRecord {
    pub seq: u64,
    pub kind: String,
    pub captured_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// 仅保存在宿主内部索引与内部解析，不直接暴露给插件。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_file: Option<String>,
    /// 宿主采集时预生成的 280px 压缩缩略图相对文件名（`<seq:010>.thumb.png`），不直接暴露给插件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<u64>,
}

/// 按 seq 解析出的托管原图与预生成缩略图安全文件名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedImageFiles {
    pub file_name: String,
    pub thumb_file_name: Option<String>,
}

impl ClipboardHistoryRecord {
    /// 转换为面向插件/IPC 的公开条目（不含宿主内部 imageFile/hash 字段）。
    pub fn to_public_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        map.insert("seq".into(), serde_json::json!(self.seq));
        map.insert("kind".into(), serde_json::json!(self.kind));
        map.insert("capturedAt".into(), serde_json::json!(self.captured_at));
        if let Some(app) = self.source_app.as_deref().filter(|s| !s.is_empty()) {
            map.insert("sourceApp".into(), serde_json::json!(app));
        }
        if let Some(text) = self.text.as_deref() {
            map.insert("text".into(), serde_json::json!(text));
        }
        if let Some(paths) = self.paths.as_ref() {
            map.insert("paths".into(), serde_json::json!(paths));
        }
        if let Some(w) = self.width {
            map.insert("width".into(), serde_json::json!(w));
        }
        if let Some(h) = self.height {
            map.insert("height".into(), serde_json::json!(h));
        }
        serde_json::Value::Object(map)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryIndexFile {
    next_seq: u64,
    entries: Vec<ClipboardHistoryRecord>,
    // A backup can predate the last capture. Keep those files even on later clean starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recovered_images: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct HistoryQueryResult {
    pub entries: Vec<serde_json::Value>,
    pub has_more: bool,
    pub latest_seq: u64,
}

pub struct ClipboardHistoryStore {
    root: PathBuf,
    max_entries: usize,
    max_images: usize,
    max_image_bytes: u64,
    index: HistoryIndexFile,
    writable: bool,
}

pub const HISTORY_MAX_FILES_PER_ENTRY: usize = 256;
pub const HISTORY_MAX_FILE_PATH_UTF8_BYTES: usize = 4096;

/// 按三端契约裁剪剪贴板文件路径列表：最多 256 条，单路径非空、UTF-8 <= 4096 字节且不含 ASCII 控制字符。
pub fn sanitize_file_paths(paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .filter(|path| {
            !path.is_empty()
                && path.len() <= HISTORY_MAX_FILE_PATH_UTF8_BYTES
                && !path.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')
        })
        .take(HISTORY_MAX_FILES_PER_ENTRY)
        .collect()
}

impl ClipboardHistoryStore {
    pub fn open(root: PathBuf) -> Self {
        Self::open_with_limits(
            root,
            HISTORY_MAX_ENTRIES,
            HISTORY_MAX_IMAGES,
            HISTORY_MAX_IMAGE_BYTES,
        )
    }

    pub fn open_with_limits(
        root: PathBuf,
        max_entries: usize,
        max_images: usize,
        max_image_bytes: u64,
    ) -> Self {
        let loaded = Self::load_index(&root);
        let writable = loaded.is_ok();
        let mut index = loaded.unwrap_or_else(|error| {
            eprintln!("clipboard history: index unavailable, preserving files: {error}");
            HistoryIndexFile::default()
        });
        let max_seen = index.entries.iter().map(|e| e.seq).max().unwrap_or(0);
        if index.next_seq <= max_seen {
            index.next_seq = max_seen.saturating_add(1);
        }
        if index.next_seq == 0 {
            index.next_seq = 1;
        }
        let store = Self {
            root,
            max_entries: max_entries.max(1),
            max_images: max_images.max(1),
            max_image_bytes: max_image_bytes.max(1),
            index,
            writable,
        };
        if writable {
            store.prune_orphan_images();
        }
        store
    }

    fn load_index(root: &Path) -> std::io::Result<HistoryIndexFile> {
        use std::io::{Error, ErrorKind};
        let path = root.join("index.json");
        let damaged = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(index) => return Ok(index),
                Err(_) => true,
            },
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        let images = root.join("images");
        let backup = match std::fs::read(path.with_extension("json.bak")) {
            Ok(bytes) => bytes,
            Err(e) if !damaged && e.kind() == ErrorKind::NotFound => {
                if images.try_exists()? && std::fs::read_dir(images)?.next().is_some() {
                    return Err(Error::new(ErrorKind::InvalidData, "images without history index"));
                }
                return Ok(HistoryIndexFile::default());
            }
            Err(e) => return Err(e),
        };
        let mut index: HistoryIndexFile = serde_json::from_slice(&backup)?;
        if images.try_exists()? {
            let known: HashSet<_> = index.entries.iter()
                .flat_map(|r| [r.image_file.as_deref(), r.thumb_file.as_deref()]).flatten().collect();
            for entry in std::fs::read_dir(images)? {
                let name = entry?.file_name();
                let Some(name) = name.to_str().filter(|s| s.ends_with(".png")) else { continue };
                if let Some(seq) = name.split('.').next().and_then(|s| s.parse::<u64>().ok()) {
                    index.next_seq = index.next_seq.max(seq.saturating_add(1));
                }
                if !known.contains(name) && !index.recovered_images.iter().any(|s| s == name) {
                    index.recovered_images.push(name.to_owned());
                }
            }
        }
        if damaged {
            std::fs::rename(&path, path.with_extension(format!("json.corrupt-{}", webtools_ipc::new_request_id())))?;
        }
        webtools_ipc::state::persist(&path, &serde_json::to_vec(&index)?)?;
        Ok(index)
    }

    fn ensure_writable(&mut self) -> bool {
        if !self.writable {
            let Ok(index) = Self::load_index(&self.root) else { return false };
            self.index = index;
            self.index.next_seq = self.index.next_seq.max(self.latest_seq().saturating_add(1));
            self.writable = true;
        }
        self.index.next_seq < u64::MAX
    }

    pub fn images_dir(&self) -> PathBuf {
        self.root.join("images")
    }

    pub fn latest_seq(&self) -> u64 {
        self.index.entries.iter().map(|e| e.seq).max().unwrap_or(0)
    }

    pub fn record_text(
        &mut self,
        text: String,
        captured_at: u64,
        source_app: Option<String>,
        hash: u64,
    ) -> Option<ClipboardHistoryRecord> {
        if !self.ensure_writable() || self.index.entries.last().is_some_and(|last| {
            last.kind == "text" && last.text.as_ref() == Some(&text)
        }) {
            return None;
        }
        let seq = self.alloc_seq();
        let record = ClipboardHistoryRecord {
            seq,
            kind: "text".into(),
            captured_at,
            source_app: sanitize_source_app(source_app),
            text: Some(text),
            paths: None,
            width: None,
            height: None,
            image_file: None,
            thumb_file: None,
            image_bytes: None,
            hash: Some(hash),
        };
        self.push_and_persist(record)
    }

    pub fn record_files(
        &mut self,
        paths: Vec<String>,
        captured_at: u64,
        source_app: Option<String>,
        hash: u64,
    ) -> Option<ClipboardHistoryRecord> {
        let paths = sanitize_file_paths(paths);
        if paths.is_empty() || !self.ensure_writable() || self.index.entries.last().is_some_and(|last| {
            last.kind == "files" && last.paths.as_ref() == Some(&paths)
        }) {
            return None;
        }
        let seq = self.alloc_seq();
        let record = ClipboardHistoryRecord {
            seq,
            kind: "files".into(),
            captured_at,
            source_app: sanitize_source_app(source_app),
            text: None,
            paths: Some(paths),
            width: None,
            height: None,
            image_file: None,
            thumb_file: None,
            image_bytes: None,
            hash: Some(hash),
        };
        self.push_and_persist(record)
    }

    /// 记录图像条目：先将源 PNG 原子复制/落盘至 `images/<seq:010>.png`，可选同步落盘预生成 280px 缩略图 `images/<seq:010>.thumb.png`，再更新索引并执行配额回收。
    pub fn record_image_from_png_file(
        &mut self,
        source_png: &Path,
        width: u32,
        height: u32,
        captured_at: u64,
        source_app: Option<String>,
        hash: u64,
    ) -> Option<ClipboardHistoryRecord> {
        self.record_image_from_png_file_with_thumb(
            source_png,
            None,
            width,
            height,
            captured_at,
            source_app,
            hash,
        )
    }

    pub fn record_image_from_png_file_with_thumb(
        &mut self,
        source_png: &Path,
        thumb_png: Option<&[u8]>,
        width: u32,
        height: u32,
        captured_at: u64,
        source_app: Option<String>,
        hash: u64,
    ) -> Option<ClipboardHistoryRecord> {
        if !self.ensure_writable() || self.is_duplicate_top("image", hash) {
            return None;
        }
        let seq = self.alloc_seq();
        let file_name = format!("{seq:010}.png");
        let images_dir = self.images_dir();
        if std::fs::create_dir_all(&images_dir).is_err() {
            return None;
        }
        let tmp_path = images_dir.join(format!("{file_name}.tmp"));
        let final_path = images_dir.join(&file_name);
        if std::fs::copy(source_png, &tmp_path).is_err() {
            let _ = std::fs::remove_file(&tmp_path);
            return None;
        }
        if std::fs::rename(&tmp_path, &final_path).is_err() {
            let _ = std::fs::remove_file(&tmp_path);
            return None;
        }
        let mut image_bytes = std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);

        let mut thumb_file = None;
        if let Some(bytes) = thumb_png.filter(|b| b.starts_with(b"\x89PNG\r\n\x1a\n")) {
            let thumb_name = format!("{seq:010}.thumb.png");
            let thumb_tmp = images_dir.join(format!("{thumb_name}.tmp"));
            let thumb_final = images_dir.join(&thumb_name);
            if std::fs::write(&thumb_tmp, bytes).is_ok() {
                if std::fs::rename(&thumb_tmp, &thumb_final).is_ok() {
                    image_bytes = image_bytes.saturating_add(bytes.len() as u64);
                    thumb_file = Some(thumb_name);
                } else {
                    let _ = std::fs::remove_file(&thumb_tmp);
                }
            } else {
                let _ = std::fs::remove_file(&thumb_tmp);
            }
        }

        let record = ClipboardHistoryRecord {
            seq,
            kind: "image".into(),
            captured_at,
            source_app: sanitize_source_app(source_app),
            text: None,
            paths: None,
            width: Some(width),
            height: Some(height),
            image_file: Some(file_name),
            thumb_file,
            image_bytes: Some(image_bytes),
            hash: Some(hash),
        };
        self.push_and_persist(record)
    }

    pub fn query(
        &self,
        since_seq: Option<u64>,
        limit: usize,
        types: Option<&[String]>,
        max_bytes: usize,
    ) -> HistoryQueryResult {
        let clamped_limit = limit.clamp(1, HISTORY_PAGE_MAX_ITEMS);
        let byte_budget = max_bytes.max(1024);
        let matches_type = |record: &ClipboardHistoryRecord| {
            types.is_none_or(|allowed| allowed.iter().any(|k| k == &record.kind))
        };

        let candidates: Vec<&ClipboardHistoryRecord> = match since_seq {
            Some(cursor) => self
                .index
                .entries
                .iter()
                .filter(|e| e.seq > cursor && matches_type(e))
                .collect(),
            None => self
                .index
                .entries
                .iter()
                .rev()
                .filter(|e| matches_type(e))
                .collect(),
        };

        let mut out = Vec::new();
        let mut used_bytes = 2usize;
        let mut has_more = false;
        for record in candidates {
            if out.len() >= clamped_limit {
                has_more = true;
                break;
            }
            let item = record.to_public_json();
            let item_bytes = serde_json::to_vec(&item).map(|v| v.len()).unwrap_or(0) + 1;
            if !out.is_empty() && used_bytes + item_bytes > byte_budget {
                has_more = true;
                break;
            }
            used_bytes += item_bytes;
            out.push(item);
        }

        HistoryQueryResult {
            entries: out,
            has_more,
            latest_seq: self.latest_seq(),
        }
    }

    /// 根据 seq 解析托管原图与预生成缩略图的安全相对文件名（仅纯 `<digits>.png` / `<digits>.thumb.png`）。
    pub fn resolve_image_file_with_thumb(&self, seq: u64) -> Option<ResolvedImageFiles> {
        let entry = self
            .index
            .entries
            .iter()
            .find(|e| e.seq == seq && e.kind == "image")?;
        let file = entry.image_file.as_deref()?;
        if !is_safe_image_file_name(file) {
            return None;
        }
        let images_dir = self.images_dir();
        if !images_dir.join(file).is_file() {
            return None;
        }
        let thumb_file_name = entry
            .thumb_file
            .as_deref()
            .filter(|name| is_safe_image_file_name(name) && images_dir.join(name).is_file())
            .map(ToOwned::to_owned);
        Some(ResolvedImageFiles {
            file_name: file.to_owned(),
            thumb_file_name,
        })
    }

    /// 根据 seq 解析托管图片的安全相对文件名（仅纯 `<digits>.png`，无路径分隔符）。
    pub fn resolve_image_file(&self, seq: u64) -> Option<String> {
        self.resolve_image_file_with_thumb(seq).map(|r| r.file_name)
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.index.next_seq.max(1);
        self.index.next_seq = seq + 1;
        seq
    }

    fn is_duplicate_top(&self, kind: &str, hash: u64) -> bool {
        self.index
            .entries
            .last()
            .is_some_and(|last| last.kind == kind && last.hash == Some(hash))
    }

    fn push_and_persist(&mut self, record: ClipboardHistoryRecord) -> Option<ClipboardHistoryRecord> {
        self.index.entries.push(record.clone());
        let removed = self.enforce_quotas();
        let path = self.root.join("index.json");
        if let Err(error) = serde_json::to_vec(&self.index).map_err(std::io::Error::from)
            .and_then(|bytes| webtools_ipc::state::persist(&path, &bytes))
        {
            eprintln!("clipboard history: cannot commit index: {error}");
            for (position, entry) in removed.into_iter().rev() {
                self.index.entries.insert(position, entry);
            }
            self.index.entries.pop();
            self.remove_entry_image(&record);
            self.writable = false;
            return None;
        }
        for (_, entry) in removed {
            self.remove_entry_image(&entry);
        }
        Some(record)
    }

    fn enforce_quotas(&mut self) -> Vec<(usize, ClipboardHistoryRecord)> {
        let mut evicted = Vec::new();
        // 1) 总条数配额：淘汰最旧条目并清理关联图片
        if self.index.entries.len() > self.max_entries {
            let overflow = self.index.entries.len() - self.max_entries;
            evicted.extend(self.index.entries.drain(0..overflow).map(|entry| (0, entry)));
        }

        // 2) 图片数量与总字节双配额：按最旧优先淘汰图片条目并删除 PNG
        loop {
            let mut image_count = 0usize;
            let mut image_bytes = 0u64;
            let mut oldest_image_idx = None;
            for (idx, entry) in self.index.entries.iter().enumerate() {
                if entry.kind == "image" {
                    if oldest_image_idx.is_none() {
                        oldest_image_idx = Some(idx);
                    }
                    image_count += 1;
                    image_bytes = image_bytes.saturating_add(entry.image_bytes.unwrap_or(0));
                }
            }
            let over_count = image_count > self.max_images;
            let over_bytes = image_count > 1 && image_bytes > self.max_image_bytes;
            if !over_count && !over_bytes {
                break;
            }
            let Some(idx) = oldest_image_idx else {
                break;
            };
            let removed = self.index.entries.remove(idx);
            evicted.push((idx, removed));
        }
        evicted
    }

    fn remove_entry_image(&self, entry: &ClipboardHistoryRecord) {
        if let Some(name) = entry.image_file.as_deref().filter(|n| is_safe_image_file_name(n)) {
            let _ = std::fs::remove_file(self.images_dir().join(name));
        }
        if let Some(thumb) = entry.thumb_file.as_deref().filter(|n| is_safe_image_file_name(n)) {
            let _ = std::fs::remove_file(self.images_dir().join(thumb));
        }
    }

    fn prune_orphan_images(&self) {
        let dir = self.images_dir();
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            return;
        };
        let mut referenced: HashSet<&str> = HashSet::new();
        referenced.extend(self.index.recovered_images.iter().map(String::as_str));
        for entry in &self.index.entries {
            if let Some(name) = entry.image_file.as_deref() {
                referenced.insert(name);
            }
            if let Some(thumb) = entry.thumb_file.as_deref() {
                referenced.insert(thumb);
            }
        }
        for item in read_dir.flatten() {
            let path = item.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.ends_with(".tmp") || (name.ends_with(".png") && !referenced.contains(name)) {
                let _ = std::fs::remove_file(path);
            }
        }
    }

}

fn sanitize_source_app(app: Option<String>) -> Option<String> {
    app.map(|s| {
        let trimmed = s.trim();
        let mut out = String::new();
        for ch in trimmed.chars() {
            // 与 Electron / SDK 协议层统一为 256 UTF-8 字节上限
            if out.len() + ch.len_utf8() > 256 {
                break;
            }
            out.push(ch);
        }
        out
    })
    .filter(|s| !s.is_empty())
}

pub fn is_safe_image_file_name(name: &str) -> bool {
    let stem = if let Some(prefix) = name.strip_suffix(".thumb.png") {
        prefix
    } else if let Some(prefix) = name.strip_suffix(".png") {
        prefix
    } else {
        return false;
    };
    !stem.is_empty() && stem.len() <= 20 && stem.bytes().all(|b| b.is_ascii_digit())
}

pub fn history_dir() -> PathBuf {
    crate::config::profile_root().join("clipboard-history")
}

pub fn images_dir_path() -> PathBuf {
    history_dir().join("images")
}

fn global_store() -> &'static Mutex<ClipboardHistoryStore> {
    static STORE: OnceLock<Mutex<ClipboardHistoryStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(ClipboardHistoryStore::open(history_dir())))
}

static SUBSCRIPTION_ENABLED: AtomicBool = AtomicBool::new(false);

fn event_queue() -> &'static Mutex<VecDeque<serde_json::Value>> {
    static QUEUE: OnceLock<Mutex<VecDeque<serde_json::Value>>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(VecDeque::with_capacity(EVENT_QUEUE_MAX)))
}

/// 由 Electron 主进程通过引用计数控制：无活跃订阅者时关闭推送并清空积压事件。
pub fn set_subscription_enabled(enabled: bool) {
    SUBSCRIPTION_ENABLED.store(enabled, Ordering::SeqCst);
    if !enabled {
        if let Ok(mut queue) = event_queue().lock() {
            queue.clear();
        }
    }
}

pub fn is_subscription_enabled() -> bool {
    SUBSCRIPTION_ENABLED.load(Ordering::SeqCst)
}

fn enqueue_change_if_subscribed(record: &ClipboardHistoryRecord) {
    if !is_subscription_enabled() {
        return;
    }
    if let Ok(mut queue) = event_queue().lock() {
        if queue.len() >= EVENT_QUEUE_MAX {
            queue.pop_front();
        }
        queue.push_back(record.to_public_json());
    }
}

/// 供 `host_runtime.rs` IPC 泵循环非阻塞批量取出待推送的剪贴板变更事件。
pub fn drain_pending_events() -> Vec<serde_json::Value> {
    if !is_subscription_enabled() {
        return Vec::new();
    }
    event_queue()
        .lock()
        .map(|mut queue| queue.drain(..).collect())
        .unwrap_or_default()
}

pub fn current_foreground_process_name() -> Option<String> {
    let hwnd = crate::visual::current_foreground();
    let info = crate::visual::window_info(hwnd)?;
    if info.pid == std::process::id() || info.process_name.is_empty() {
        return None;
    }
    Some(info.process_name)
}

pub fn record_captured_text(text: String, captured_at: u64, hash: u64) {
    let source_app = current_foreground_process_name();
    if let Ok(mut store) = global_store().lock() {
        if let Some(rec) = store.record_text(text, captured_at, source_app, hash) {
            enqueue_change_if_subscribed(&rec);
        }
    }
}

pub fn record_captured_files(paths: Vec<String>, captured_at: u64, hash: u64) {
    let source_app = current_foreground_process_name();
    if let Ok(mut store) = global_store().lock() {
        if let Some(rec) = store.record_files(paths, captured_at, source_app, hash) {
            enqueue_change_if_subscribed(&rec);
        }
    }
}

pub fn record_captured_image(
    source_png: &Path,
    thumb_png: Option<&[u8]>,
    width: u32,
    height: u32,
    captured_at: u64,
    hash: u64,
) -> Option<PathBuf> {
    let source_app = current_foreground_process_name();
    let mut store = global_store().lock().ok()?;
    let rec = store.record_image_from_png_file_with_thumb(
        source_png,
        thumb_png,
        width,
        height,
        captured_at,
        source_app,
        hash,
    )?;
    let stored_path = rec.image_file.as_deref().map(|name| store.images_dir().join(name));
    enqueue_change_if_subscribed(&rec);
    stored_path
}

pub fn query_global_history(
    since_seq: Option<u64>,
    limit: usize,
    types: Option<&[String]>,
) -> HistoryQueryResult {
    global_store()
        .lock()
        .map(|store| store.query(since_seq, limit, types, HISTORY_PAGE_MAX_BYTES))
        .unwrap_or(HistoryQueryResult {
            entries: Vec::new(),
            has_more: false,
            latest_seq: 0,
        })
}

pub fn resolve_global_image_file_with_thumb(seq: u64) -> Option<ResolvedImageFiles> {
    global_store()
        .lock()
        .ok()
        .and_then(|store| store.resolve_image_file_with_thumb(seq))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wt-clip-hist-{tag}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn different_text_and_file_lists_with_equal_hash_are_retained() {
        let dir = temp_dir("collision");
        let mut store = ClipboardHistoryStore::open(dir.clone());
        store.record_text("a".repeat(4096), 1, None, 4).unwrap();
        store.record_text(format!("ab{}", "a".repeat(4094)), 2, None, 4).unwrap();
        store.record_files(vec![r"D:\one.txt".into()], 3, None, 8).unwrap();
        store.record_files(vec![r"D:\two.txt".into()], 4, None, 8).unwrap();
        assert_eq!(store.latest_seq(), 4);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_history_never_prunes_images_or_overwrites_an_unreadable_index() {
        let dir = temp_dir("broken-index");
        let path = dir.join("index.json");
        let images = dir.join("images");
        std::fs::create_dir_all(&images).unwrap();
        let png = images.join("0000000002.png");
        std::fs::write(&png, b"original").unwrap();
        for damaged in [false, true] {
            if damaged {
                std::fs::write(&path, b"{").unwrap();
                std::fs::write(dir.join("index.json.bak"), b"{").unwrap();
            }
            let mut store = ClipboardHistoryStore::open(dir.clone());
            assert_eq!(std::fs::read(&png).unwrap(), b"original");
            assert!(store.record_text("new".into(), 2, None, 2).is_none());
            assert_eq!(path.exists(), damaged);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn locked_index_preserves_previous_image_and_recovers_on_retry() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = temp_dir("locked-index");
        let mut store = ClipboardHistoryStore::open_with_limits(dir.clone(), 1, 1, 1024);
        let src = dir.join("source");
        std::fs::write(&src, b"original").unwrap();
        let rec = store.record_image_from_png_file(&src, 1, 1, 1, None, 1).unwrap();
        let png = store.images_dir().join(rec.image_file.unwrap());
        let path = dir.join("index.json");
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        assert!(store.record_text("blocked".into(), 2, None, 2).is_none());
        assert_eq!(store.latest_seq(), rec.seq);
        let mut reopened = ClipboardHistoryStore::open(dir.clone());
        assert!(reopened.record_text("blocked".into(), 2, None, 2).is_none());
        assert_eq!(std::fs::read(&png).unwrap(), b"original");
        drop(lock);
        assert_eq!(reopened.record_text("retry".into(), 3, None, 3).unwrap().seq, rec.seq + 1);
        assert_eq!(std::fs::read(&png).unwrap(), b"original");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn backup_recovery_preserves_newer_images_across_restarts() {
        let dir = temp_dir("backup");
        let mut store = ClipboardHistoryStore::open(dir.clone());
        store.record_text("first".into(), 1, None, 1).unwrap();
        let src = dir.join("source");
        std::fs::write(&src, b"original").unwrap();
        let rec = store.record_image_from_png_file_with_thumb(
            &src, Some(b"\x89PNG\r\n\x1a\n"), 1, 1, 2, None, 2,
        ).unwrap();
        let png = store.images_dir().join(rec.image_file.unwrap());
        let thumb = store.images_dir().join(rec.thumb_file.unwrap());
        std::fs::write(dir.join("index.json"), b"{").unwrap();
        let mut recovered = ClipboardHistoryStore::open(dir.clone());
        assert_eq!(recovered.latest_seq(), 1);
        assert_eq!(std::fs::read(&png).unwrap(), b"original");
        std::fs::write(&src, b"replacement").unwrap();
        assert!(recovered.record_image_from_png_file(&src, 1, 1, 3, None, 3).unwrap().seq > rec.seq);
        let _reload = ClipboardHistoryStore::open(dir.clone());
        assert_eq!(std::fs::read(&png).unwrap(), b"original");
        assert!(thumb.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn history_persists_increments_seq_paginates_by_bytes_and_reloads() {
        let dir = temp_dir("persist");
        {
            let mut store = ClipboardHistoryStore::open_with_limits(dir.clone(), 10, 5, 1024 * 1024);
            assert!(store.record_text("first".into(), 100, Some("Code".into()), 1).is_some());
            // 连续同 hash 去重
            assert!(store.record_text("first".into(), 101, Some("Code".into()), 1).is_none());
            assert!(store.record_files(vec![r"D:\a.txt".into()], 200, None, 2).is_some());
            assert!(store.record_text("b".repeat(1200), 300, Some("Chrome".into()), 3).is_some());
        }

        let reloaded = ClipboardHistoryStore::open_with_limits(dir.clone(), 10, 5, 1024 * 1024);
        assert_eq!(reloaded.latest_seq(), 3);

        // 增量查询 sinceSeq=1 应按 seq 升序返回 2, 3
        let inc = reloaded.query(Some(1), 50, None, HISTORY_PAGE_MAX_BYTES);
        assert!(!inc.has_more);
        assert_eq!(inc.entries.len(), 2);
        assert_eq!(inc.entries[0]["seq"], 2);
        assert_eq!(inc.entries[1]["seq"], 3);
        assert!(inc.entries[0].get("imageFile").is_none());

        // 字节预算截断：限制 1024B（seq=3 自身超过 1024B，故放行第一条后立刻截断并置 has_more=true）
        let tight = reloaded.query(None, 50, None, 1024);
        assert!(tight.has_more);
        assert_eq!(tight.entries.len(), 1);
        assert_eq!(tight.entries[0]["seq"], 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_quota_evicts_oldest_images_by_count_and_bytes_and_prunes_orphans() {
        let dir = temp_dir("img-quota");
        let src_png = dir.join("src.png");
        std::fs::write(&src_png, vec![0x89u8; 600]).unwrap();

        let mut store = ClipboardHistoryStore::open_with_limits(dir.clone(), 10, 5, 1000);
        let r1 = store.record_image_from_png_file(&src_png, 10, 10, 100, None, 10).unwrap();
        let r2 = store.record_image_from_png_file(&src_png, 20, 20, 200, None, 20).unwrap();

        // 总字节 1200 > 1000，r1 应被淘汰且磁盘 PNG 被删，仅保留 r2
        assert!(store.resolve_image_file(r1.seq).is_none());
        let f2 = store.resolve_image_file(r2.seq).expect("newest image retained");
        assert!(is_safe_image_file_name(&f2));
        assert!(!store.images_dir().join(r1.image_file.unwrap()).exists());

        // 制造孤立 PNG，重新打开应自动清理
        let orphan = store.images_dir().join("9999999999.png");
        std::fs::write(&orphan, b"orphan").unwrap();
        let _reopened = ClipboardHistoryStore::open_with_limits(dir.clone(), 10, 5, 1000);
        assert!(!orphan.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_files_truncates_300_paths_to_256_and_drops_5000_byte_path() {
        let dir = temp_dir("files-trunc");
        let mut store = ClipboardHistoryStore::open_with_limits(dir.clone(), 10, 5, 1024 * 1024);

        let paths_300: Vec<String> = (0..300).map(|i| format!(r"D:\batch\file-{i}.txt")).collect();
        let rec = store.record_files(paths_300, 100, None, 42).expect("record saved");
        assert_eq!(rec.paths.as_ref().unwrap().len(), 256);

        let oversized_only = vec![format!(r"D:\long\{}.txt", "a".repeat(5000))];
        assert!(store.record_files(oversized_only, 200, None, 43).is_none());

        let mixed = vec![
            format!(r"D:\long\{}.txt", "b".repeat(5000)),
            r"D:\valid\ok.txt".into(),
        ];
        let rec2 = store.record_files(mixed, 300, None, 44).expect("valid path saved");
        assert_eq!(rec2.paths.as_deref(), Some(&[r"D:\valid\ok.txt".to_string()][..]));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_safe_image_file_name_rejects_empty_prefix_and_accepts_digits() {
        assert!(!is_safe_image_file_name(".png"));
        assert!(!is_safe_image_file_name(".thumb.png"));
        assert!(!is_safe_image_file_name(""));
        assert!(!is_safe_image_file_name("../1.png"));
        assert!(!is_safe_image_file_name("../1.thumb.png"));
        assert!(!is_safe_image_file_name("1.thumb.thumb.png"));
        assert!(!is_safe_image_file_name("abc.png"));
        assert!(!is_safe_image_file_name("abc.thumb.png"));
        assert!(is_safe_image_file_name("1.png"));
        assert!(is_safe_image_file_name("0001.png"));
        assert!(is_safe_image_file_name("0001.thumb.png"));
    }

    #[test]
    fn image_thumbnails_are_persisted_resolved_evicted_and_pruned() {
        let dir = temp_dir("img-thumb");
        let mut fake_png = b"\x89PNG\r\n\x1a\n".to_vec();
        fake_png.resize(600, 0x11);
        let src_png = dir.join("src.png");
        std::fs::write(&src_png, &fake_png).unwrap();

        let mut thumb_bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        thumb_bytes.resize(120, 0x22);

        let mut store = ClipboardHistoryStore::open_with_limits(dir.clone(), 10, 5, 1000);
        let r1 = store
            .record_image_from_png_file_with_thumb(&src_png, Some(&thumb_bytes), 800, 600, 100, None, 10)
            .expect("first image saved");
        assert!(r1.to_public_json().get("thumbFile").is_none());
        let resolved1 = store.resolve_image_file_with_thumb(r1.seq).expect("resolved r1");
        let r1_thumb_name = resolved1.thumb_file_name.clone().expect("r1 thumb present");
        assert!(r1_thumb_name.ends_with(".thumb.png"));
        assert!(store.images_dir().join(&r1_thumb_name).is_file());

        // 第二张图使总字节 > 1000，应同时淘汰 r1 的原图与 .thumb.png
        let r2 = store
            .record_image_from_png_file_with_thumb(&src_png, Some(&thumb_bytes), 1024, 768, 200, None, 20)
            .expect("second image saved");
        assert!(store.resolve_image_file_with_thumb(r1.seq).is_none());
        assert!(!store.images_dir().join(r1.image_file.unwrap()).exists());
        assert!(!store.images_dir().join(&r1_thumb_name).exists());

        let resolved2 = store.resolve_image_file_with_thumb(r2.seq).expect("resolved r2");
        let r2_thumb_name = resolved2.thumb_file_name.expect("r2 thumb present");
        assert!(store.images_dir().join(&r2_thumb_name).is_file());

        // 制造孤立缩略图，重新打开时应被清理且不误删被引用的 r2 缩略图
        let orphan_thumb = store.images_dir().join("8888888888.thumb.png");
        std::fs::write(&orphan_thumb, &thumb_bytes).unwrap();
        let reopened = ClipboardHistoryStore::open_with_limits(dir.clone(), 10, 5, 1000);
        assert!(!orphan_thumb.exists());
        assert!(reopened.images_dir().join(&r2_thumb_name).is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_source_app_truncates_on_256_utf8_byte_boundary() {
        let ok = "汉".repeat(85); // 255 B
        assert_eq!(sanitize_source_app(Some(ok.clone())), Some(ok));
        let over = "汉".repeat(90); // 270 B -> 截断至 85 汉字 (255 B)
        let truncated = sanitize_source_app(Some(over)).unwrap();
        assert!(truncated.len() <= 256);
        assert_eq!(truncated.chars().count(), 85);
    }
}
