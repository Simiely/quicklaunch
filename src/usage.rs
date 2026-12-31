//! 使用记录的磁盘持久化：独立 `usage.json`，不塞进 `state.json`。
//!
//! `state.json` 每次启动会重写约 200KB+；使用记录变化频繁且体积很小，
//! 单独文件 + 延迟写盘可避免每次选中都重写状态仓库，也不会触发 Catalog 搜索索引重建。
//! 文件缺失/损坏时按空记录回退，不影响启动。

use crate::config::data_dir;
use crate::core::usage::UsageLog;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const USAGE_FILE: &str = "usage.json";

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub struct UsageStore {
    path: PathBuf,
    log: UsageLog,
    dirty: bool,
}

impl UsageStore {
    pub fn load() -> Self {
        Self::load_from(data_dir().join(USAGE_FILE))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let log = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<UsageLog>(&text).ok())
            .unwrap_or_default();
        Self {
            path,
            log,
            dirty: false,
        }
    }

    pub fn log(&self) -> &UsageLog {
        &self.log
    }

    pub fn record(&mut self, id: &str, now: u64) {
        self.log.record(id, now);
        self.dirty = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn save_if_dirty(&mut self) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        let text = serde_json::to_string(&self.log)
            .map_err(|e| format!("序列化使用记录失败: {e}"))?;
        write_usage_file(&self.path, &text)?;
        self.dirty = false;
        Ok(())
    }

    /// 清空全部使用记录并立即落盘。
    pub fn clear_and_save(&mut self) -> Result<(), String> {
        self.log.clear();
        self.dirty = true;
        self.save_if_dirty()
    }
}

fn write_usage_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建数据目录失败: {e}"))?;
    }
    std::fs::write(path, text).map_err(|e| format!("写入使用记录失败（{}）：{e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        p.push(format!("ql_usage_{name}_{}_{}.json", std::process::id(), n));
        p
    }

    #[test]
    fn record_save_load_roundtrip() {
        let path = temp_path("roundtrip");
        let mut store = UsageStore::load_from(path.clone());
        store.record("url:https://example.com", 12345);
        assert!(store.is_dirty());
        store.save_if_dirty().unwrap();
        assert!(!store.is_dirty());

        let reloaded = UsageStore::load_from(path.clone());
        assert_eq!(reloaded.log().entries.len(), 1);
        assert_eq!(reloaded.log().entries["url:https://example.com"].count, 1);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn missing_or_corrupt_file_falls_back_to_empty() {
        let path = temp_path("corrupt");
        std::fs::write(&path, "{not valid json").unwrap();
        let store = UsageStore::load_from(path.clone());
        assert!(store.log().is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn clear_persists_empty_log() {
        let path = temp_path("clear");
        let mut store = UsageStore::load_from(path.clone());
        store.record("shortcut:a", 1);
        store.save_if_dirty().unwrap();
        store.clear_and_save().unwrap();
        let reloaded = UsageStore::load_from(path.clone());
        assert!(reloaded.log().is_empty());
        let _ = std::fs::remove_file(path);
    }
}
