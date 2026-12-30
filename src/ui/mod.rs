//! UI 层：只消费查询结果快照，不反向持有 Catalog；更换界面实现不影响核心。

#![allow(dead_code)]
use crate::core::ScoredItem;

pub trait Render {
    fn render(&self, results: &[ScoredItem]);
}

/// 第一阶段文本列表占位；后续替换为原生 Win32 列表视图（虚拟列表，避免全量克隆渲染）。
pub struct TextList;

impl Render for TextList {
    fn render(&self, results: &[ScoredItem]) {
        for (idx, r) in results.iter().enumerate() {
            println!(
                "{:>2}. [{}] {}  ({})",
                idx + 1,
                r.score,
                r.item.display_name(),
                r.item.fact.target
            );
        }
    }
}
