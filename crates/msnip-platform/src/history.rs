//! Disk-persisted bounded `CaptureHistoryRing` and `ShelfStore`.
//!
//! Zero idle full-resolution bitmap residency: full PNGs live on disk under
//! `~/.cache/msnip/history/` and are loaded strictly on demand.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use msnip_core::{
    CaptureHistoryEntry, CaptureHistoryLimitPolicy, ShelfCustomItem, ShelfCustomItemKind,
};

static HISTORY_SEQ: AtomicU64 = AtomicU64::new(1);

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn default_cache_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join("Library/Caches/io.github.gaoxingxs.msnip");
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("msnip");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".cache").join("msnip");
    }
    std::env::temp_dir().join("msnip-cache")
}

struct RingInner {
    max_count: usize,
    entries: Vec<CaptureHistoryEntry>,
}

/// Thread-safe disk-backed ring buffer of recent captures + 212×124 thumbnails.
pub struct CaptureHistoryRing {
    dir: PathBuf,
    index_path: PathBuf,
    inner: Mutex<RingInner>,
}

impl CaptureHistoryRing {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<CaptureHistoryRing> = OnceLock::new();
        INSTANCE.get_or_init(|| {
            let limit = crate::config_store::ConfigStore::global()
                .snapshot()
                .capture_history_limit;
            Self::open(default_cache_dir().join("history"), limit)
        })
    }

    pub fn open(dir: PathBuf, max_count: usize) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let index_path = dir.join("index.json");
        let entries = load_entries(&index_path, &dir);
        let clamped = CaptureHistoryLimitPolicy::clamped(max_count);
        let ring = Self {
            dir,
            index_path,
            inner: Mutex::new(RingInner {
                max_count: clamped,
                entries,
            }),
        };
        ring.update_max_count(clamped);
        ring
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn entries(&self) -> Vec<CaptureHistoryEntry> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .clone()
    }

    pub fn max_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .max_count
    }

    pub fn update_max_count(&self, new_max: usize) {
        let clamped = CaptureHistoryLimitPolicy::clamped(new_max);
        if clamped == 0 {
            {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.max_count = 0;
            }
            self.clear_all();
            return;
        }
        let (evicted, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.max_count = clamped;
            let mut evicted = Vec::new();
            while g.entries.len() > clamped {
                if let Some(last) = g.entries.pop() {
                    evicted.push(last);
                }
            }
            (evicted, g.entries.clone())
        };
        if !evicted.is_empty() {
            for e in evicted {
                let _ = std::fs::remove_file(self.dir.join(&e.file_name));
                let _ = std::fs::remove_file(self.dir.join(e.thumb_file_name()));
            }
            persist_entries(&self.index_path, &snapshot);
        }
    }

    /// Records an encoded capture PNG + optional thumbnail PNG into the ring.
    pub fn record_png(
        &self,
        png_bytes: Vec<u8>,
        thumb_png_bytes: Option<Vec<u8>>,
        pixel_width: usize,
        pixel_height: usize,
        scale_factor: f64,
        is_collage: bool,
    ) -> Option<CaptureHistoryEntry> {
        if pixel_width == 0 || pixel_height == 0 || png_bytes.is_empty() {
            return None;
        }
        let ts = now_millis();
        let seq = HISTORY_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("{ts}-{seq}");
        let entry = CaptureHistoryEntry {
            id: id.clone(),
            created_at_ms: ts,
            pixel_width,
            pixel_height,
            scale_factor: scale_factor.max(1.0),
            file_name: format!("shot-{id}.png"),
            is_collage,
        };

        let (evicted, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.max_count == 0 {
                return None;
            }
            g.entries.insert(0, entry.clone());
            let mut evicted = Vec::new();
            while g.entries.len() > g.max_count {
                if let Some(last) = g.entries.pop() {
                    evicted.push(last);
                }
            }
            (evicted, g.entries.clone())
        };

        let _ = std::fs::create_dir_all(&self.dir);
        let _ = write_atomic(&self.dir.join(&entry.file_name), &png_bytes);
        if let Some(thumb) = thumb_png_bytes {
            let _ = write_atomic(&self.dir.join(entry.thumb_file_name()), &thumb);
        }
        for old in evicted {
            let _ = std::fs::remove_file(self.dir.join(&old.file_name));
            let _ = std::fs::remove_file(self.dir.join(old.thumb_file_name()));
        }
        persist_entries(&self.index_path, &snapshot);
        Some(entry)
    }

    pub fn read_entry_png(&self, entry: &CaptureHistoryEntry) -> Option<Vec<u8>> {
        std::fs::read(self.dir.join(&entry.file_name)).ok()
    }

    pub fn read_thumb_png(&self, entry: &CaptureHistoryEntry) -> Option<Vec<u8>> {
        std::fs::read(self.dir.join(entry.thumb_file_name()))
            .ok()
            .or_else(|| self.read_entry_png(entry))
    }

    pub fn remove_entry(&self, id: &str) -> bool {
        let (removed, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(pos) = g.entries.iter().position(|e| e.id == id) else {
                return false;
            };
            let item = g.entries.remove(pos);
            (item, g.entries.clone())
        };
        let _ = std::fs::remove_file(self.dir.join(&removed.file_name));
        let _ = std::fs::remove_file(self.dir.join(removed.thumb_file_name()));
        persist_entries(&self.index_path, &snapshot);
        true
    }

    pub fn clear_all(&self) {
        let removed = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut g.entries)
        };
        for e in removed {
            let _ = std::fs::remove_file(self.dir.join(&e.file_name));
            let _ = std::fs::remove_file(self.dir.join(e.thumb_file_name()));
        }
        persist_entries(&self.index_path, &[]);
    }
}

/// Persisted custom non-screenshot snippets (text notes / file references) on the Top Shelf.
pub struct ShelfStore {
    path: PathBuf,
    items: Mutex<Vec<ShelfCustomItem>>,
}

impl ShelfStore {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<ShelfStore> = OnceLock::new();
        INSTANCE.get_or_init(|| Self::open(default_cache_dir().join("shelf_custom.json")))
    }

    pub fn open(path: PathBuf) -> Self {
        let items: Vec<ShelfCustomItem> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            items: Mutex::new(items),
        }
    }

    pub fn items(&self) -> Vec<ShelfCustomItem> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn add_text(&self, content: String) -> Option<ShelfCustomItem> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return None;
        }
        let title: String = trimmed.lines().next().unwrap_or(trimmed).chars().take(36).collect();
        let ts = now_millis();
        let seq = HISTORY_SEQ.fetch_add(1, Ordering::Relaxed);
        let item = ShelfCustomItem {
            id: format!("txt-{ts}-{seq}"),
            kind: ShelfCustomItemKind::Text,
            created_at_ms: ts,
            title,
            file_path: None,
            text_content: Some(trimmed.to_owned()),
        };
        let snap = {
            let mut g = self.items.lock().unwrap_or_else(|e| e.into_inner());
            g.insert(0, item.clone());
            g.truncate(20);
            g.clone()
        };
        self.save(&snap);
        Some(item)
    }

    pub fn remove(&self, id: &str) {
        let snap = {
            let mut g = self.items.lock().unwrap_or_else(|e| e.into_inner());
            g.retain(|i| i.id != id);
            g.clone()
        };
        self.save(&snap);
    }

    fn save(&self, items: &[ShelfCustomItem]) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(items) {
            let _ = write_atomic(&self.path, json.as_bytes());
        }
    }
}

fn load_entries(index_path: &Path, dir: &Path) -> Vec<CaptureHistoryEntry> {
    let Ok(raw) = std::fs::read_to_string(index_path) else {
        return Vec::new();
    };
    let Ok(entries) = serde_json::from_str::<Vec<CaptureHistoryEntry>>(&raw) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter(|e| dir.join(&e.file_name).exists())
        .collect()
}

fn persist_entries(index_path: &Path, entries: &[CaptureHistoryEntry]) {
    if let Some(parent) = index_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(entries) {
        let _ = write_atomic(index_path, json.as_bytes());
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let seq = HISTORY_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), seq));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}
