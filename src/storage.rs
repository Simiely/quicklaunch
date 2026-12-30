//! 持久化：Catalog 序列化到本地文件。事实与注解一同落盘；注解可手改。
//!
//! 存储层只负责读写 Catalog，不关心来源和检索。

use crate::core::{Catalog, ItemId};
use std::path::PathBuf;

pub struct CatalogStore {
    path: PathBuf,
}

impl CatalogStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// 读取 Catalog；文件不存在时返回空 Catalog（首次启动）。
    pub fn load(&self) -> Result<Catalog, String> {
        if !self.path.exists() {
            return Ok(Catalog::default());
        }
        let text = std::fs::read_to_string(&self.path).map_err(|e| format!("读取目录失败: {e}"))?;
        let catalog: Catalog = serde_json::from_str(&text).map_err(|e| format!("解析目录失败: {e}"))?;
        Ok(catalog)
    }

    /// 写回 Catalog（先写临时文件再替换，避免中断导致文件损坏）。
    pub fn save(&self, catalog: &Catalog) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
        let text = serde_json::to_string_pretty(catalog).map_err(|e| format!("序列化失败: {e}"))?;
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("写入临时文件失败: {e}"))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| format!("替换目录文件失败: {e}"))?;
        Ok(())
    }

    /// 便捷定位：按 ID 删除条目（用于卸载来源后的清理，预留）。
    #[allow(dead_code)]
    pub fn remove(&self, catalog: &mut Catalog, id: &ItemId) {
        catalog.items.retain(|i| &i.fact.id != id);
    }
}
