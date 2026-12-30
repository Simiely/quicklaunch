//! Everything 来源（插槽，第一阶段不启用）。
//!
//! 契约约束（架构审核结论）：
//! - 只走官方 SDK / IPC（`Everything_SetSearch` → `Everything_Query`，或裸 `WM_COPYDATA`）。
//! - **禁止直接读取 `Everything.db` 私有二进制格式**：格式随版本变化，官方退出时才写盘。
//! - 要求 Everything 进程正在运行；管理员运行的 Everything 对普通权限进程存在 UIPI 限制。
//!
//! 后续实现：在 `collect` 内通过 IPC 查询长尾文件，组装 `EntryKind::File` 的 Fact。

use crate::core::Fact;
use crate::core::SourceProvider;

pub struct EverythingProvider;

impl SourceProvider for EverythingProvider {
    fn id(&self) -> &str {
        "everything"
    }

    fn collect(&self) -> Vec<Fact> {
        // 插槽：第一阶段返回空，不读数据库文件。
        Vec::new()
    }
}
