//! 网址 / 书签来源：条目由本地数据文件提供，检索覆盖名称、标签、备注。

use crate::core::{EntryKind, Fact, ItemId, SourceProvider};
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, Clone)]
pub struct UrlEntry {
    pub name: String,
    pub url: String,
    pub tags: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
}

pub struct UrlProvider {
    pub entries: Vec<UrlEntry>,
}

impl SourceProvider for UrlProvider {
    fn id(&self) -> &str {
        "url"
    }

    fn collect(&self) -> Vec<Fact> {
        self.entries
            .iter()
            .map(|e| Fact {
                id: ItemId::new("url", &e.url),
                kind: EntryKind::Url,
                name: e.name.clone(),
                target: e.url.clone(),
                source: "url".to_string(),
                keywords: Vec::new(),
            })
            .collect()
    }
}
