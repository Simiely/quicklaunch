//! 核心领域模型：事实层（Fact，来源上报的只读信息）与注解层（Annotation，用户可编辑）。
//!
//! 分层原则（正交 / DRY / 可逆性）：
//! - 来源 Provider 只上报 `Fact`，不保存标签备注。
//! - `Annotation` 挂在同一个 `item_id` 上，由 Catalog 统一持有，是唯一可写层。
//! - 核心模块不出现任何 Win32 / UI 类型，可在任意平台编译与单测。

use serde::{Deserialize, Serialize};

/// 条目标识：来源前缀 + 来源内稳定键，避免不同来源 ID 冲突。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ItemId(pub String);

impl ItemId {
    pub fn new(source: &str, key: &str) -> Self {
        Self(format!("{source}:{key}"))
    }
}

/// 条目的可启动类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryKind {
    /// 本地可执行程序 / 快捷方式（.lnk / .exe / 文件夹）。
    Program,
    /// 网址 / 书签。
    Url,
    /// 预留：其他文件（Everything / Arke 长尾索引）。
    File,
}

/// 事实层：Provider 上报的只读信息，禁止在 Provider 内做用户注解。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub id: ItemId,
    pub kind: EntryKind,
    /// 来源原始名称。
    pub name: String,
    /// 启动目标：程序路径 / 网址 / 文件夹路径。
    pub target: String,
    /// 来源分组（开始菜单 / 桌面 / 用户文件夹 / 网址 …）。
    pub source: String,
    /// 来源附带的只读关键词（如快捷方式目录名），不参与用户编辑。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &i32) -> bool {
    *value == 0
}

/// 注解层：用户可编辑字段，与事实分离存储。
///
/// 新增字段均带 `#[serde(default)]`，旧版 catalog.json 反序列化不受影响。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Annotation {
    /// 用户覆盖显示的名称；为空则回退到 Fact.name。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 单层分组（工作 / 学习 / 工具 …）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// 收藏置顶。
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// 隐藏：默认不出现在主列表，查询可显式包含。
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    /// 排序权重；数值越小越靠前。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sort_order: i32,
}

impl Annotation {
    /// 用于检索的可编辑文本集合。
    pub fn search_text(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        if let Some(n) = &self.display_name {
            out.push(n.as_str());
        }
        out.extend(self.tags.iter().map(|s| s.as_str()));
        if let Some(n) = &self.note {
            out.push(n.as_str());
        }
        out
    }
}

/// Catalog 内的完整条目：事实 + 注解。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub fact: Fact,
    pub annotation: Annotation,
}

impl Item {
    /// 展示名称：优先注解覆盖，否则用事实名称。
    pub fn display_name(&self) -> &str {
        self.annotation
            .display_name
            .as_deref()
            .unwrap_or(&self.fact.name)
    }
}
