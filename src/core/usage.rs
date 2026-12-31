//! 使用习惯（启动次数 + 最近使用时间）打分。
//!
//! 只依赖纯数据，不接触文件系统或 Win32；持久化由 `crate::usage::UsageStore` 负责。
//! 加分上限固定为 10，确保使用习惯只用于“同等相关度内偏爱你常用的”，
//! 不会压过精确匹配、置顶或明显更相关的条目。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 单条目的使用记录。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageEntry {
    /// 成功启动次数（只统计 Program / Url；不记录搜索词或键盘输入）。
    #[serde(default)]
    pub count: u32,
    /// 最近一次成功启动的 Unix 时间戳（秒）。
    #[serde(default)]
    pub last_used: u64,
}

/// 全量使用记录：key 为条目的稳定 `ItemId.0`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageLog {
    #[serde(default)]
    pub entries: HashMap<String, UsageEntry>,
}

impl UsageLog {
    /// 记录一次成功启动；时间为 Unix 秒。
    pub fn record(&mut self, id: &str, now: u64) {
        if id.is_empty() {
            return;
        }
        let entry = self.entries.entry(id.to_string()).or_default();
        entry.count = entry.count.saturating_add(1);
        entry.last_used = now;
    }

    /// 计算该条目的使用习惯加分（0..=10）。
    pub fn bonus_for(&self, id: &str, now: u64) -> u32 {
        let Some(entry) = self.entries.get(id) else {
            return 0;
        };
        usage_bonus(entry.count, entry.last_used, now)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// 使用习惯加分：
/// `freq = min(6, 2 * floor(log2(1 + min(count, 255))))`
/// `recency`：≤1 天 +4，≤7 天 +3，≤30 天 +1，更早/未知 +0
/// `bonus = min(10, freq + recency)`
pub fn usage_bonus(count: u32, last_used: u64, now: u64) -> u32 {
    if count == 0 {
        return 0;
    }
    // 1 + min(count, 255) 在 2..=256 范围，整数 ilog2 等价于 floor(log2(...))。
    let clamped = count.min(255);
    let freq = (2 * (1 + clamped).ilog2()).min(6);
    let recency = if last_used == 0 {
        0
    } else {
        let age = now.saturating_sub(last_used);
        if age <= 86_400 {
            4
        } else if age <= 7 * 86_400 {
            3
        } else if age <= 30 * 86_400 {
            1
        } else {
            0
        }
    };
    (freq + recency).min(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequency_tiers_follow_log2_and_cap_at_six() {
        let now = 1_000_000_000;
        assert_eq!(usage_bonus(0, now, now), 0);
        assert_eq!(usage_bonus(1, now, now), 2 + 4);
        assert_eq!(usage_bonus(2, now, now), 2 + 4);
        assert_eq!(usage_bonus(3, now, now), 4 + 4);
        assert_eq!(usage_bonus(7, now, now), 6 + 4);
        assert_eq!(usage_bonus(255, now, now), 6 + 4);
        assert_eq!(usage_bonus(10_000, now, now), 6 + 4);
    }

    #[test]
    fn recency_tiers_follow_day_boundaries() {
        let now = 1_000_000_000u64;
        assert_eq!(usage_bonus(1, now - 86_400, now), 2 + 4);
        assert_eq!(usage_bonus(1, now - 86_401, now), 2 + 3);
        assert_eq!(usage_bonus(1, now - 7 * 86_400, now), 2 + 3);
        assert_eq!(usage_bonus(1, now - 7 * 86_400 - 1, now), 2 + 1);
        assert_eq!(usage_bonus(1, now - 30 * 86_400, now), 2 + 1);
        assert_eq!(usage_bonus(1, now - 30 * 86_400 - 1, now), 2);
    }

    #[test]
    fn total_bonus_is_capped_at_ten() {
        let now = 1_000_000_000u64;
        assert_eq!(usage_bonus(7, now, now), 10);
        assert_eq!(usage_bonus(255, now, now), 10);
    }

    #[test]
    fn record_and_lookup_work() {
        let mut log = UsageLog::default();
        assert_eq!(log.bonus_for("shortcut:a", 123), 0);
        log.record("shortcut:a", 100);
        assert_eq!(log.bonus_for("shortcut:a", 200), 6);
        log.record("shortcut:a", 200);
        assert_eq!(log.entries["shortcut:a"].count, 2);
        assert_eq!(log.entries["shortcut:a"].last_used, 200);
        log.clear();
        assert!(log.is_empty());
    }
}
