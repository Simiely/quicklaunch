//! Provider 契约：每个来源实现 `SourceProvider`，只产出 `Fact`。
//!
//! 新增索引源 = 新增一个实现该 trait 的类型，不改 Catalog / 查询 / UI。
//! 这是架构里“换索引源独立于换 UI、换评分”的落点（正交性）。

use crate::core::item::Fact;

#[allow(dead_code)]
pub trait SourceProvider {
    /// 来源标识，同时作为 ItemId 前缀。
    fn id(&self) -> &str;

    /// 扫描并返回事实列表。纯数据采集；不做匹配、不读写注解。
    fn collect(&self) -> Vec<Fact>;
}

/// 便捷封装：把多个 Provider 的事实合并到 Vec。
pub fn collect_all(providers: &[Box<dyn SourceProvider>]) -> Vec<Fact> {
    let mut facts = Vec::new();
    for p in providers {
        facts.extend(p.collect());
    }
    facts
}
