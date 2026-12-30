//! 快捷方式 / 程序来源：扫描开始菜单、桌面与用户文件夹。
//!
//! 目录遍历与 .lnk 目标解析属于平台细节，封在 `platform`；本模块只负责组装 Fact。

use crate::core::{EntryKind, Fact, ItemId, SourceProvider};
use std::path::PathBuf;

pub struct ShortcutProvider {
    pub roots: Vec<PathBuf>,
    /// 是否扫描用户 / 公共开始菜单。
    pub start_menu: bool,
    /// 是否扫描桌面 / 公共桌面。
    pub desktop: bool,
}

impl SourceProvider for ShortcutProvider {
    fn id(&self) -> &str {
        "shortcut"
    }

    fn collect(&self) -> Vec<Fact> {
        crate::platform::scan_shortcuts(&self.roots, self.start_menu, self.desktop)
    }
}

/// 由平台扫描结果构造 Fact 的公共辅助（供 platform 调用）。
#[allow(dead_code)]
pub fn make_fact(id_key: String, name: String, target: String, source: &str, keywords: Vec<String>) -> Fact {
    Fact {
        id: ItemId::new("shortcut", &id_key),
        kind: EntryKind::Program,
        name,
        target,
        source: source.to_string(),
        keywords,
    }
}
