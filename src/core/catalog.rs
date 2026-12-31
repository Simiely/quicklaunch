//! Catalog：唯一权威黑板。事实由 Provider 注入，注解在此合并；检索只是对黑板的投影。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::core::item::{Annotation, Fact, Item, ItemId};
use crate::core::query::{ScoredItem, SearchIndex};
use crate::core::usage::UsageLog;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Catalog {
    pub items: Vec<Item>,
    /// 派生检索索引：不序列化、不写回 state.json；条目变化时置空，下次查询按需重建。
    #[serde(skip)]
    search_index: Mutex<Option<Arc<SearchIndex>>>,
}

// 注：Serialize / Deserialize 由本文件顶部引入的 serde trait 提供。

#[allow(dead_code)]
impl Catalog {
    /// 注入一条事实；若条目已存在，保留原有注解（事实更新不覆盖用户编辑）。
    /// 返回是否实际新增或修改了条目。
    pub fn upsert_fact(&mut self, fact: Fact) -> bool {
        let changed = match self.items.iter_mut().find(|i| i.fact.id == fact.id) {
            Some(existing) => {
                if existing.fact == fact {
                    false
                } else {
                    existing.fact = fact;
                    true
                }
            }
            None => {
                self.items.push(Item {
                    fact,
                    annotation: Annotation::default(),
                });
                true
            }
        };
        if changed {
            self.invalidate_search_index();
        }
        changed
    }

    /// 批量注入事实：先建一次 ID→下标索引，避免逐条线性查找导致 O(n×m)。
    /// 同批内同一 ID 重复出现时，后一条覆盖前一条并保留已有注解。
    pub fn upsert_facts(&mut self, facts: impl IntoIterator<Item = Fact>) -> bool {
        let facts: Vec<Fact> = facts.into_iter().collect();
        if facts.is_empty() {
            return false;
        }
        let mut index: HashMap<ItemId, usize> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.fact.id.clone(), i))
            .collect();
        let mut changed = false;
        for fact in facts {
            if let Some(&i) = index.get(&fact.id) {
                let existing = &mut self.items[i];
                if existing.fact != fact {
                    existing.fact = fact;
                    changed = true;
                }
            } else {
                index.insert(fact.id.clone(), self.items.len());
                self.items.push(Item {
                    fact,
                    annotation: Annotation::default(),
                });
                changed = true;
            }
        }
        if changed {
            self.invalidate_search_index();
        }
        changed
    }

    /// 读取注解（不可变）。
    pub fn annotation(&self, id: &ItemId) -> Option<&Annotation> {
        self.items.iter().find(|i| &i.fact.id == id).map(|i| &i.annotation)
    }

    /// 写入注解：唯一可写层，不回写 Provider 事实。
    pub fn set_annotation(&mut self, id: &ItemId, annotation: Annotation) -> bool {
        match self.items.iter_mut().find(|i| &i.fact.id == id) {
            Some(existing) => {
                existing.annotation = annotation;
                self.invalidate_search_index();
                true
            }
            None => false,
        }
    }

    /// 按 ID 查找条目。
    pub fn get(&self, id: &ItemId) -> Option<&Item> {
        self.items.iter().find(|i| &i.fact.id == id)
    }

    /// 丢弃预计算的检索索引；下次 `search` 会按当前条目重建。
    /// 任何可能改变展示名、标签、备注、关键词、网址目标或条目顺序的修改都必须调用。
    pub fn invalidate_search_index(&self) {
        let mut guard = self
            .search_index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }

    /// 预热检索索引（加载/保存后调用可以避免第一次按键触发重建）。
    pub fn warm_search_index(&self) {
        let _ = self.current_search_index();
    }

    fn current_search_index(&self) -> Arc<SearchIndex> {
        {
            let guard = self
                .search_index
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(index) = guard.as_ref() {
                return Arc::clone(index);
            }
        }
        let built = Arc::new(SearchIndex::build(&self.items));
        let mut guard = self
            .search_index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.as_ref() {
            Some(index) => Arc::clone(index),
            None => {
                *guard = Some(Arc::clone(&built));
                built
            }
        }
    }

    /// 查询入口：复用预计算索引，键击时不再逐条重算拼音/缩写。
    pub fn search(&self, query: &str) -> Vec<ScoredItem> {
        self.current_search_index().search(&self.items, query)
    }

    /// 带使用习惯加分的查询；使用记录不进入 SearchIndex，因此记录变化不触发索引重建。
    pub fn search_with_usage(
        &self,
        query: &str,
        usage: Option<&UsageLog>,
        now: u64,
    ) -> Vec<ScoredItem> {
        self.current_search_index()
            .search_with_usage(&self.items, query, usage, now)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 新增或覆盖一条条目；返回 true 表示已存在（注解一并覆盖）。
    pub fn add_item(&mut self, fact: Fact, annotation: Annotation) -> bool {
        let existed = match self.items.iter_mut().find(|i| i.fact.id == fact.id) {
            Some(existing) => {
                existing.fact = fact;
                existing.annotation = annotation;
                true
            }
            None => {
                self.items.push(Item { fact, annotation });
                false
            }
        };
        self.invalidate_search_index();
        existed
    }

    /// 彻底删除条目；返回是否删除成功。
    pub fn delete(&mut self, id: &ItemId) -> bool {
        let before = self.items.len();
        self.items.retain(|i| &i.fact.id != id);
        let changed = self.items.len() != before;
        if changed {
            self.invalidate_search_index();
        }
        changed
    }

    /// 按来源 / 标签 / 分组过滤；`include_hidden` 为 false 时排除隐藏条目。
    pub fn list_filtered(
        &self,
        source: Option<&str>,
        tag: Option<&str>,
        group: Option<&str>,
        include_hidden: bool,
    ) -> Vec<&Item> {
        self.items
            .iter()
            .filter(|i| {
                if !include_hidden && i.annotation.hidden {
                    return false;
                }
                if let Some(s) = source {
                    if i.fact.source != s {
                        return false;
                    }
                }
                if let Some(t) = tag {
                    if !i.annotation.tags.iter().any(|x| x == t) {
                        return false;
                    }
                }
                if let Some(g) = group {
                    if i.annotation.group.as_deref() != Some(g) {
                        return false;
                    }
                }
                true
            })
            .collect()
    }

    /// 去重并排序列出全部标签。
    pub fn all_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = self
            .items
            .iter()
            .flat_map(|i| i.annotation.tags.clone())
            .collect();
        tags.sort();
        tags.dedup();
        tags
    }

    /// 去重并排序列出全部分组。
    pub fn all_groups(&self) -> Vec<String> {
        let mut groups: Vec<String> = self
            .items
            .iter()
            .filter_map(|i| i.annotation.group.clone())
            .collect();
        groups.sort();
        groups.dedup();
        groups
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Annotation, EntryKind, Fact, ItemId};

    fn sample_fact() -> Fact {
        Fact {
            id: ItemId::new("shortcut", "notepad"),
            kind: EntryKind::Program,
            name: "Notepad".to_string(),
            target: "C:\\Windows\\notepad.exe".to_string(),
            source: "start_menu".to_string(),
            keywords: vec!["editor".to_string()],
        }
    }

    #[test]
    fn search_matches_name_tag_and_note() {
        let mut catalog = Catalog::default();
        catalog.upsert_fact(sample_fact());

        let id = ItemId::new("shortcut", "notepad");
        assert!(catalog.set_annotation(
            &id,
            Annotation {
                display_name: None,
                tags: vec!["笔记".to_string(), "工具".to_string()],
                note: Some("随手记文本".to_string()),
                ..Default::default()
            },
        ));

        assert!(catalog.search("notepad").first().is_some());
        assert!(catalog.search("笔记").first().is_some());
        assert!(catalog.search("随手记").first().is_some());
        assert!(catalog.search("不存在的条目").is_empty());
    }

    #[test]
    fn manual_item_create_delete_and_tags() {
        let mut catalog = Catalog::default();
        let fact = Fact {
            id: ItemId::new("manual", "https://example.com"),
            kind: EntryKind::Url,
            name: "示例".to_string(),
            target: "https://example.com".to_string(),
            source: "manual".to_string(),
            keywords: Vec::new(),
        };
        let annotation = Annotation {
            display_name: None,
            tags: vec!["web".to_string()],
            note: None,
            group: Some("工具".to_string()),
            ..Default::default()
        };
        catalog.add_item(fact, annotation);

        assert_eq!(catalog.len(), 1);
        assert!(catalog.all_tags().contains(&"web".to_string()));
        assert!(catalog.all_groups().contains(&"工具".to_string()));

        let id = ItemId::new("manual", "https://example.com");
        assert!(catalog.delete(&id));
        assert!(catalog.is_empty());
    }

    #[test]
    fn fact_update_keeps_annotation() {
        let mut catalog = Catalog::default();
        let fact = sample_fact();
        let id = fact.id.clone();
        catalog.upsert_fact(fact);
        assert!(catalog.set_annotation(&id, Annotation {
            display_name: Some("记事本".to_string()),
            tags: vec!["a".to_string()],
            note: None,
            ..Default::default()
        }));

        let mut updated = sample_fact();
        updated.target = "C:\\Windows\\notepad.exe".to_string();
        catalog.upsert_fact(updated);

        assert_eq!(catalog.annotation(&id).unwrap().display_name, Some("记事本".to_string()));
    }

    #[test]
    fn bulk_upsert_keeps_annotation_updates_duplicates_and_adds_new() {
        let mut catalog = Catalog::default();
        let existing = sample_fact();
        let id = existing.id.clone();
        catalog.upsert_fact(existing);
        assert!(catalog.set_annotation(
            &id,
            Annotation {
                display_name: Some("记事本".to_string()),
                ..Default::default()
            },
        ));

        let mut updated = sample_fact();
        updated.name = "Notepad++".to_string();
        let mut duplicate = updated.clone();
        duplicate.target = "C:\\Windows\\notepad++.exe".to_string();
        let mut added = sample_fact();
        added.id = ItemId::new("shortcut", "calc");
        added.name = "Calculator".to_string();
        let target = added.target.clone();

        assert!(catalog.upsert_facts(vec![updated, duplicate, added]));
        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog.get(&id).unwrap().fact.name, "Notepad++");
        assert_eq!(catalog.get(&id).unwrap().fact.target, "C:\\Windows\\notepad++.exe");
        assert_eq!(catalog.annotation(&id).unwrap().display_name, Some("记事本".to_string()));
        assert_eq!(catalog.get(&ItemId::new("shortcut", "calc")).unwrap().fact.target, target);
        assert!(!catalog.upsert_facts(Vec::new()));
    }

    #[test]
    fn search_index_cache_is_invalidated_on_annotation_and_item_changes() {
        let mut catalog = Catalog::default();
        let fact = sample_fact();
        let id = fact.id.clone();
        catalog.add_item(fact, Annotation::default());
        assert!(catalog.search("记事本").is_empty());
        assert!(catalog.search("notepad").len() == 1);

        assert!(catalog.set_annotation(
            &id,
            Annotation {
                display_name: Some("记事本".to_string()),
                tags: vec!["办公".to_string()],
                note: Some("随手记".to_string()),
                ..Default::default()
            },
        ));
        assert!(catalog.search("记事本").iter().any(|s| s.item.fact.id == id));
        assert!(catalog.search("办公").iter().any(|s| s.item.fact.id == id));
        assert!(catalog.search("随手记").iter().any(|s| s.item.fact.id == id));

        let mut added = sample_fact();
        added.id = ItemId::new("shortcut", "calc");
        added.name = "Calculator".to_string();
        added.target = "C:\\Windows\\calc.exe".to_string();
        catalog.add_item(added.clone(), Annotation::default());
        assert!(catalog.search("calc").iter().any(|s| s.item.fact.id == added.id));

        assert!(catalog.delete(&added.id));
        assert!(catalog.search("calc").is_empty());
    }
}
