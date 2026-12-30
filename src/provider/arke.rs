//! Arke 来源（预留插槽）。
//!
//! 现状：未找到对外公开的索引数据库格式或查询接口文档。按“不冲出前灯范围”原则，
//! 只保留 Provider 插槽，不设计专门结构；退路是 EFU 纯文本文件列表（非实时索引）。

use crate::core::Fact;
use crate::core::SourceProvider;

pub struct ArkeProvider;

impl SourceProvider for ArkeProvider {
    fn id(&self) -> &str {
        "arke"
    }

    fn collect(&self) -> Vec<Fact> {
        Vec::new()
    }
}
