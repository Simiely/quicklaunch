//! 查询与打分：变换式管道（事实 → 候选 → 打分 → 结果快照）。
//!
//! 不维护跨查询的可变状态；每次查询基于 Catalog 快照产出结果。
//! 打分规则保持透明、可解释，权重后续可外置到配置。
//!
//! 本地文件模式使用独立的文件评分 profile：
//! - 文件名/扩展名/字面包含优先，缩写/子序列模糊命中只作补充；
//! - 中文仍支持全拼 / 拼音首字母 / 子序列（如 `wx` → 微信、`csbg` → 测试报告）；
//! - 含通配符/Everything 语法的查询保留后端顺序，不在这里按字面重排。

use crate::core::item::{EntryKind, Item};
use pinyin::ToPinyinMulti;

/// 单条查询结果：条目 + 命中分数（越大越靠前）。
#[derive(Debug, Clone)]
pub struct ScoredItem {
    pub item: Item,
    pub score: u32,
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

fn is_ascii_alnum_query(q: &str) -> bool {
    !q.is_empty() && q.chars().all(|c| c.is_ascii_alphanumeric())
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}'
            | '\u{20000}'..='\u{2a6df}'
            | '\u{2a700}'..='\u{2b73f}'
            | '\u{2b740}'..='\u{2b81f}'
            | '\u{2b820}'..='\u{2ceaf}'
    )
}

/// 单个汉字的读音选项：`(不带声调的全拼, 首字母)`，去重并限制数量，避免多音字组合爆炸。
fn char_pinyin_options(c: char) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(multi) = c.to_pinyin_multi() {
        for p in multi.into_iter().take(4) {
            let plain = p.plain().to_string();
            let first = p.first_letter().to_string();
            if !plain.is_empty()
                && !out
                    .iter()
                    .any(|(a, b)| a == &plain && b == &first)
            {
                out.push((plain, first));
            }
        }
    }
    out
}

/// 生成名称的拼音候选：全拼紧凑串 + 拼音首字母串。
///
/// 英文/数字按原样参与全拼串，英文单词（被分隔符或汉字隔开）只取首字母进入首字母串；
/// 汉字按单字读音展开，多音字会生成少量候选（最多 8 个）。
fn pinyin_forms(name: &str) -> Vec<(String, String)> {
    struct V {
        full: String,
        initials: String,
        in_ascii_word: bool,
    }
    let mut variants = vec![V {
        full: String::new(),
        initials: String::new(),
        in_ascii_word: false,
    }];
    for ch in name.chars() {
        if is_cjk(ch) {
            let opts = char_pinyin_options(ch);
            if opts.is_empty() {
                for v in &mut variants {
                    v.in_ascii_word = false;
                }
                continue;
            }
            let mut next: Vec<V> = Vec::new();
            'variants: for v in &variants {
                for (plain, first) in &opts {
                    if next.len() >= 8 {
                        break 'variants;
                    }
                    let mut nf = v.full.clone();
                    nf.push_str(plain);
                    let mut ni = v.initials.clone();
                    ni.push_str(first);
                    next.push(V {
                        full: nf,
                        initials: ni,
                        in_ascii_word: false,
                    });
                }
            }
            if next.is_empty() {
                next = variants;
            }
            variants = next;
        } else if ch.is_ascii_alphanumeric() {
            let lc = ch.to_ascii_lowercase();
            for v in &mut variants {
                v.full.push(lc);
                if !v.in_ascii_word {
                    v.initials.push(lc);
                    v.in_ascii_word = true;
                }
            }
        } else {
            for v in &mut variants {
                v.in_ascii_word = false;
            }
        }
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for v in variants {
        if v.full.is_empty() {
            continue;
        }
        if !out
            .iter()
            .any(|(f, i)| f == &v.full && i == &v.initials)
        {
            out.push((v.full, v.initials));
        }
    }
    out
}

fn is_word_start(orig: &[char], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    !orig[idx - 1].is_alphanumeric()
}

/// 英文缩写/子序列分数（仅针对 ASCII 字母数字查询，长度 2..=12）。
///
/// - 每个字符都落在词首（如 `ps` 命中 `Photo Shop` / `Photoshop_Probe` 的 `pp`）：88
/// - 从词首开始，但后续字符在词内（如 `ps` → `Photoshop`）：72
/// - 非词首连续子串：60（与直接包含同分，主要由直接包含覆盖）
/// - 非词首非连续子序列（如 `phtshp` → Photoshop）：42
fn ascii_subsequence_score(name: &str, q: &str) -> Option<u32> {
    let qv: Vec<char> = q.chars().collect();
    if qv.len() < 2 || qv.len() > 12 {
        return None;
    }
    let orig: Vec<char> = name.chars().collect();
    // 保持与 orig 索引对齐：仅 ASCII 字母折小写，其余字符原样（非 ASCII 不会等于 qv）。
    let folded: Vec<char> = orig
        .iter()
        .map(|c| if c.is_ascii() { c.to_ascii_lowercase() } else { *c })
        .collect();
    let first_q = qv[0];
    let mut best: u32 = 0;

    for start in 0..folded.len() {
        if folded[start] != first_q {
            continue;
        }
        let mut qi = 1usize;
        let mut positions = vec![start];
        let mut all_word_start = is_word_start(&orig, start);
        let mut j = start + 1;
        while qi < qv.len() && j < folded.len() {
            if folded[j] == qv[qi] {
                positions.push(j);
                all_word_start &= is_word_start(&orig, j);
                qi += 1;
            }
            j += 1;
        }
        if qi != qv.len() {
            continue;
        }
        let start_word = is_word_start(&orig, start);
        let contiguous = positions.windows(2).all(|w| w[1] == w[0] + 1);
        let sc = if all_word_start {
            88
        } else if start_word {
            72
        } else if contiguous {
            60
        } else {
            42
        };
        best = best.max(sc);
        if all_word_start {
            break;
        }
    }
    if best > 0 {
        Some(best)
    } else {
        None
    }
}

/// 名称匹配分数（0 表示未命中）。
fn name_match_score(name: &str, q: &str) -> u32 {
    let name_lower = lower(name);
    if q.is_empty() {
        return 100;
    }
    if name_lower.starts_with(q) {
        return 100;
    }
    let mut score: u32 = 0;
    if name_lower.contains(q) {
        score = score.max(60);
    }
    if is_ascii_alnum_query(q) {
        if let Some(s) = ascii_subsequence_score(name, q) {
            score = score.max(s);
        }
        if name.chars().any(is_cjk) {
            for (full, initials) in pinyin_forms(name) {
                // 拼音首字母/全拼前缀要排在“恰好同字母开头的英文文件名”之前：
                // 否则 wx 会被大量 wx*.dll 占满前 30，微信（拼音首字母 wx）反而被挤掉。
                if full.starts_with(q) {
                    score = score.max(104);
                } else if full.contains(q) {
                    score = score.max(55);
                }
                if initials.starts_with(q) {
                    score = score.max(112);
                } else if initials.contains(q) {
                    score = score.max(45);
                }
            }
        }
    }
    score
}

/// 子串/拼音/缩写命中分数：名称 > 标签 > 备注/关键词。
fn match_score(item: &Item, q: &str) -> Option<u32> {
    let q = lower(q);
    if q.is_empty() {
        return Some(0);
    }

    let mut score = name_match_score(item.display_name(), &q);

    for tag in &item.annotation.tags {
        let t = lower(tag);
        if t == q {
            score = score.max(80);
        } else if t.contains(&q) {
            score = score.max(40);
        }
    }

    for text in item.annotation.search_text() {
        if lower(text).contains(&q) {
            score = score.max(25);
        }
    }

    for kw in &item.fact.keywords {
        if lower(kw).contains(&q) {
            score = score.max(15);
        }
    }

    // 网址按地址检索：名称/备注不匹配时，允许直接输入域名或地址片段命中。
    // 分数低于名称/标签命中，高于普通备注关键词，避免压过同名应用。
    if item.fact.kind == EntryKind::Url && !item.fact.target.is_empty() {
        if lower(&item.fact.target).contains(&q) {
            score = score.max(45);
        }
    }

    if score > 0 {
        Some(score)
    } else {
        None
    }
}

/// 对 Catalog 条目做查询，返回按分数降序的结果。
///
/// 规则：
/// - 注解 `hidden = true` 的条目不进入结果（隐藏条目只通过 MCP `list_items(include_hidden)` 管理）。
/// - 注解 `pinned = true` 的条目始终排在最前。
/// - 其余先按分数降序，同分按 `sort_order` 升序（越小越靠前），再按名称稳定排序。
pub fn search(items: &[Item], query: &str) -> Vec<ScoredItem> {
    let mut out: Vec<ScoredItem> = items
        .iter()
        .filter(|item| !item.annotation.hidden)
        .filter_map(|item| match_score(item, query).map(|score| ScoredItem { item: item.clone(), score }))
        .collect();

    out.sort_by(|a, b| {
        b.item
            .annotation
            .pinned
            .cmp(&a.item.annotation.pinned)
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| a.item.annotation.sort_order.cmp(&b.item.annotation.sort_order))
            .then_with(|| a.item.display_name().cmp(b.item.display_name()))
    });
    out
}

/// 本地文件模式专用的名称匹配分数（0 表示未命中）。
///
/// 与普通模式的 `match_score` 分开，避免应用/网址的词首缩写高分压过真实文件名：
/// - 文件名完全相等 140；
/// - 扩展名精确匹配（`.png`、`png`、`*.png` 等长度足够的查询）130；
/// - 文件名前缀 110；
/// - 文件名包含 90；
/// - 拼音首字母/全拼前缀 112/104，包含 60/55；
/// - 英文缩写/子序列 42..=88（始终低于字面包含 90）；
/// - 最后才看完整路径包含 30。
fn file_match_score(item: &Item, q: &str) -> u32 {
    let name = item.display_name();
    let name_lower = lower(name);
    if name_lower == q {
        return 140;
    }
    if let Some(ext) = extension_query(q) {
        if file_ext_lower(name).as_deref() == Some(ext.as_str()) {
            return 130;
        }
    }
    if name_lower.starts_with(q) {
        return 110;
    }
    let mut score: u32 = 0;
    if name_lower.contains(q) {
        score = 90;
    }
    if is_ascii_alnum_query(q) {
        if let Some(s) = ascii_subsequence_score(name, q) {
            // 子序列只作补充，不能超过字面包含。
            score = score.max(s.min(88));
        }
        if name.chars().any(is_cjk) {
            for (full, initials) in pinyin_forms(name) {
                if initials.starts_with(q) {
                    score = score.max(112);
                } else if initials.contains(q) {
                    score = score.max(60);
                }
                if full.starts_with(q) {
                    score = score.max(104);
                } else if full.contains(q) {
                    score = score.max(55);
                }
            }
        }
    }
    if score == 0 && item.fact.target.to_lowercase().contains(q) {
        score = 30;
    }
    score
}

/// 查询是否带通配符/过滤语法（交给后端语义，前端不按普通字面重排）。
pub fn is_file_syntax_query(query: &str) -> bool {
    let q = query.trim();
    q.chars()
        .any(|c| matches!(c, '*' | '?' | '"' | ':' | '\\' | '/' | '|' | '<' | '>'))
}

/// 从查询中提取“扩展名查询”（用于 `png` / `.png` / `*.png` 精确匹配扩展名）。
fn extension_query(q: &str) -> Option<String> {
    let q = q.trim();
    if q.is_empty() {
        return None;
    }
    let explicit = q.starts_with('.') || q.starts_with("*.");
    let raw = q
        .strip_prefix("*.")
        .or_else(|| q.strip_prefix('.'))
        .unwrap_or(q);
    if raw.is_empty() || !is_ascii_alnum_query(raw) {
        return None;
    }
    // 两位缩写（如 ps / wx）不当作扩展名，避免把 Photoshop/微信压到 .ps / .wx 文件后面。
    if explicit || raw.chars().count() >= 3 {
        Some(raw.to_ascii_lowercase())
    } else {
        None
    }
}

fn file_ext_lower(name: &str) -> Option<String> {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let dot = base.rfind('.')?;
    let ext = &base[dot + 1..];
    if ext.is_empty() {
        None
    } else {
        Some(ext.to_lowercase())
    }
}

/// 本地文件统一排序器：所有来源（快捷方式 + Arke/Everything）合并后只在这里
/// 打分、去重、排序、截断一次。
///
/// - 带通配符/语法查询：保留后端原始相关性顺序（只去重、截断）；
/// - 普通查询：按 `file_match_score` 降序，同分按名称字典序、路径稳定排序。
pub fn rerank_file_candidates(
    candidates: Vec<ScoredItem>,
    query: &str,
    limit: usize,
) -> Vec<ScoredItem> {
    use std::collections::HashSet;
    let q = lower(query.trim());
    let syntax = is_file_syntax_query(&q);
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<(usize, String, usize, ScoredItem)> = Vec::new();
    for (idx, mut s) in candidates.into_iter().enumerate() {
        if s.item.annotation.hidden {
            continue;
        }
        let key = s.item.fact.target.to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        s.score = if q.is_empty() || syntax {
            0
        } else {
            file_match_score(&s.item, &q)
        };
        // 两位缩写（ps / wx 等）通常是在找应用快捷方式：给目录快捷方式一个有限加分，
        // 让 Photoshop 这类应用缩写能排到大量同分文件夹前面；三位及以上（如 png）
        // 不加分，避免 Print Management 这类模糊缩写压过真实 .png 文件。
        if !syntax
            && s.score > 0
            && s.item.fact.source == "shortcut"
            && is_ascii_alnum_query(&q)
            && q.chars().count() == 2
        {
            s.score = s.score.saturating_add(30);
        }
        let name_key = s.item.display_name().to_lowercase();
        let name_len = s.item.display_name().chars().count();
        out.push((idx, name_key, name_len, s));
    }
    if syntax || q.is_empty() {
        // 稳定保留后端召回顺序（同名/重复目标已去重）。
        out.sort_by_key(|(idx, _, _, _)| *idx);
    } else {
        out.sort_by(|a, b| {
            b.3.score
                .cmp(&a.3.score)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.3.item.fact.target.cmp(&b.3.item.fact.target))
                .then_with(|| a.0.cmp(&b.0))
        });
    }
    out.into_iter()
        .take(limit)
        .map(|(_, _, _, s)| s)
        .collect()
}

/// 查询是否是纯 ASCII 字母数字（用于后端决定是否追加拼音/缩写召回）。
pub fn is_ascii_alnum(q: &str) -> bool {
    is_ascii_alnum_query(q)
}

/// 生成后端用于缩写召回的简单通配符模式：`ps` → `p*s*`（仅 ASCII 字母数字，2..=4 位）。
pub fn acronym_wildcard(q: &str) -> Option<String> {
    if !is_ascii_alnum_query(q) || !(2..=4).contains(&q.chars().count()) {
        return None;
    }
    let mut pattern = String::with_capacity(q.len() * 2);
    for c in q.chars() {
        pattern.push(c);
        pattern.push('*');
    }
    Some(pattern)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Annotation, EntryKind, Fact, ItemId};

    fn item(name: &str, annotation: Annotation) -> Item {
        Item {
            fact: Fact {
                id: ItemId::new("shortcut", name),
                kind: EntryKind::Program,
                name: name.to_string(),
                target: format!("C:\\{name}.exe"),
                source: "shortcut".to_string(),
                keywords: Vec::new(),
            },
            annotation,
        }
    }

    #[test]
    fn hidden_items_are_excluded() {
        let items = vec![
            item("Notepad", Annotation::default()),
            item(
                "NotepadHidden",
                Annotation {
                    hidden: true,
                    ..Default::default()
                },
            ),
        ];
        let names: Vec<String> = search(&items, "notepad")
            .into_iter()
            .map(|s| s.item.fact.name.clone())
            .collect();
        assert_eq!(names, vec!["Notepad".to_string()]);
    }

    #[test]
    fn pinned_first_then_score_then_sort_order() {
        let items = vec![
            item("alpha", Annotation::default()),
            item("alpha2", Annotation::default()),
            item("alpha3", Annotation {
                sort_order: -5,
                ..Default::default()
            }),
            item("alphaPinned", Annotation {
                pinned: true,
                ..Default::default()
            }),
        ];
        let names: Vec<String> = search(&items, "alpha")
            .into_iter()
            .map(|s| s.item.fact.name.clone())
            .collect();
        // 同分（名称前缀 100）：pinned 的 alphaPinned 最前，其次按 sort_order 升序，再按名称
        assert_eq!(names, vec!["alphaPinned", "alpha3", "alpha", "alpha2"]);
    }

    #[test]
    fn english_acronym_matches_photoshop() {
        let s = name_match_score("Photoshop", "ps");
        assert!(s >= 72, "Photoshop 应能被 ps 命中，实际分数 {s}");
        let names: Vec<String> = search(&[item("Photoshop", Annotation::default())], "ps")
            .into_iter()
            .map(|s| s.item.fact.name.clone())
            .collect();
        assert_eq!(names, vec!["Photoshop".to_string()]);
    }

    #[test]
    fn chinese_pinyin_initials_and_full_pinyin() {
        let candidates = vec![item("微信", Annotation::default())];
        let by_initials: Vec<String> = search(&candidates, "wx")
            .into_iter()
            .map(|s| s.item.fact.name.clone())
            .collect();
        assert_eq!(by_initials, vec!["微信".to_string()]);
        let by_full: Vec<String> = search(&candidates, "weixin")
            .into_iter()
            .map(|s| s.item.fact.name.clone())
            .collect();
        assert_eq!(by_full, vec!["微信".to_string()]);
    }

    #[test]
    fn chinese_filename_pinyin_initials_with_suffix() {
        let name = "测试报告_年度.txt";
        assert!(name_match_score(name, "csbg") >= 95);
        assert!(name_match_score(name, "ceshibaogao") >= 92);
        assert!(name_match_score(name, "csbgnd") >= 95);
    }

    #[test]
    fn heteronym_pinyin_supports_chongqing() {
        assert!(name_match_score("重庆", "cq") >= 95);
        assert!(name_match_score("重庆", "chongqing") >= 92);
    }

    #[test]
    fn pinyin_initials_outrank_literal_prefix() {
        let mk = |name: &str, target: &str| ScoredItem {
            item: Item {
                fact: Fact {
                    id: ItemId::new("file", target),
                    kind: EntryKind::File,
                    name: name.to_string(),
                    target: target.to_string(),
                    source: "test".to_string(),
                    keywords: Vec::new(),
                },
                annotation: Default::default(),
            },
            score: 0,
        };
        let out = rerank_file_candidates(
            vec![
                mk("wx-tool.txt", r"C:\wx-tool.txt"),
                mk("微信.lnk", r"C:\微信.lnk"),
            ],
            "wx",
            10,
        );
        assert_eq!(out[0].item.fact.name, "微信.lnk");
    }

    #[test]
    fn rerank_orders_quality_and_dedupes() {
        let mk = |name: &str, target: &str| ScoredItem {
            item: Item {
                fact: Fact {
                    id: ItemId::new("file", target),
                    kind: EntryKind::File,
                    name: name.to_string(),
                    target: target.to_string(),
                    source: "test".to_string(),
                    keywords: Vec::new(),
                },
                annotation: Default::default(),
            },
            score: 0,
        };
        let out = rerank_file_candidates(
            vec![
                mk("ps_file.txt", r"C:\ps_file.txt"),
                mk("Photoshop.exe", r"C:\Photoshop.exe"),
                mk("Photoshop.exe", r"C:\Photoshop.exe"),
                mk("random.txt", r"C:\random.txt"),
            ],
            "ps",
            10,
        );
        assert_eq!(out[0].item.fact.name, "ps_file.txt"); // 前缀 100
        assert_eq!(out[1].item.fact.name, "Photoshop.exe"); // 词首子序列 72
        assert_eq!(out.len(), 3);
    }

    fn file(name: &str, target: &str) -> ScoredItem {
        ScoredItem {
            item: Item {
                fact: Fact {
                    id: ItemId::new("file", target),
                    kind: EntryKind::File,
                    name: name.to_string(),
                    target: target.to_string(),
                    source: "test".to_string(),
                    keywords: Vec::new(),
                },
                annotation: Default::default(),
            },
            score: 0,
        }
    }

    #[test]
    fn png_actual_extension_outranks_fuzzy_shortcut() {
        let out = rerank_file_candidates(
            vec![
                file("Print Management", r"C:\ProgramData\Print Management.lnk"),
                file("png.js", r"C:\src\png.js"),
                file("foo.png", r"C:\pics\foo.png"),
                file("PNG.h", r"C:\src\PNG.h"),
            ],
            "png",
            10,
        );
        let names: Vec<&str> = out
            .iter()
            .map(|s| s.item.fact.name.as_str())
            .collect();
        assert_eq!(names[0], "foo.png"); // 扩展名精确 130
        let print_pos = names.iter().position(|n| *n == "Print Management").unwrap();
        let png_js_pos = names.iter().position(|n| *n == "png.js").unwrap();
        assert!(png_js_pos < print_pos, "文件名前缀应排在缩写模糊前面: {names:?}");
        let png_h_pos = names.iter().position(|n| *n == "PNG.h").unwrap();
        assert!(png_h_pos < print_pos, "文件名前缀应排在缩写模糊前面: {names:?}");
    }

    #[test]
    fn explicit_extension_query_matches_ext() {
        let out = rerank_file_candidates(
            vec![
                file("Print Management", r"C:\ProgramData\Print Management.lnk"),
                file("foo.PNG", r"C:\pics\foo.PNG"),
            ],
            ".png",
            10,
        );
        assert_eq!(out[0].item.fact.name, "foo.PNG");
    }

    #[test]
    fn syntax_query_preserves_backend_order_and_dedupes() {
        assert!(is_file_syntax_query("*.png"));
        assert!(is_file_syntax_query("ext:png"));
        assert!(is_file_syntax_query("path:docs"));
        let out = rerank_file_candidates(
            vec![
                file("b.png", r"C:\b.png"),
                file("a.png", r"C:\a.png"),
                file("b.png", r"C:\b.png"),
            ],
            "*.png",
            10,
        );
        let names: Vec<&str> = out
            .iter()
            .map(|s| s.item.fact.name.as_str())
            .collect();
        assert_eq!(names, vec!["b.png", "a.png"]);
    }

    #[test]
    fn two_letter_query_boosts_shortcut_alias_but_three_letter_does_not() {
        let mut photoshop = file("Photoshop", r"C:\ProgramData\Photoshop.lnk");
        photoshop.item.fact.source = "shortcut".to_string();
        let out = rerank_file_candidates(
            vec![
                file("3d-fps", r"C:\plugins\3d-fps"),
                photoshop,
                file("old.psd", r"C:\docs\old.psd"),
            ],
            "ps",
            10,
        );
        assert_eq!(out[0].item.fact.name, "Photoshop");

        let mut print_mgmt = file("Print Management", r"C:\ProgramData\Print Management.lnk");
        print_mgmt.item.fact.source = "shortcut".to_string();
        let out = rerank_file_candidates(
            vec![
                print_mgmt,
                file("b1.png", r"C:\pics\b1.png"),
                file("png.js", r"C:\src\png.js"),
            ],
            "png",
            10,
        );
        let names: Vec<&str> = out.iter().map(|s| s.item.fact.name.as_str()).collect();
        assert_eq!(names[0], "b1.png");
        assert!(names.iter().position(|n| *n == "Print Management") > Some(1));
    }

    #[test]
    fn two_letter_tie_prefers_alphabetical_application_name() {
        let mut photoshop =
            file("Adobe Photoshop 2026", r"C:\ProgramData\Adobe Photoshop 2026.lnk");
        photoshop.item.fact.source = "shortcut".to_string();
        let mut powershell =
            file("Windows PowerShell", r"C:\ProgramData\Windows PowerShell.lnk");
        powershell.item.fact.source = "shortcut".to_string();
        let mut python =
            file("Python 3.12 Manuals (64-bit)", r"C:\docs\python.chm");
        python.item.fact.source = "shortcut".to_string();
        let out = rerank_file_candidates(
            vec![powershell, python, photoshop],
            "ps",
            10,
        );
        assert_eq!(out[0].item.fact.name, "Adobe Photoshop 2026");
        assert_eq!(out[1].item.fact.name, "Python 3.12 Manuals (64-bit)");
    }

    #[test]
    fn chinese_pinyin_still_wins_in_file_ranking() {
        let out = rerank_file_candidates(
            vec![
                file("wx-tool.txt", r"C:\wx-tool.txt"),
                file("微信.lnk", r"C:\微信.lnk"),
            ],
            "wx",
            10,
        );
        assert_eq!(out[0].item.fact.name, "微信.lnk");
    }

    #[test]
    fn url_entry_matches_its_address() {
        let item = Item {
            fact: crate::core::item::Fact {
                id: crate::core::item::ItemId::new("url", "https://github.com/Simiely/quicklaunch"),
                kind: EntryKind::Url,
                name: "代码托管".to_string(),
                target: "https://github.com/Simiely/quicklaunch".to_string(),
                source: "url".to_string(),
                keywords: Vec::new(),
            },
            annotation: Default::default(),
        };
        let items = vec![item];
        assert_eq!(search(&items, "github.com").len(), 1);
        assert_eq!(search(&items, "GITHUB.COM/SIMIELY").len(), 1);
        assert!(search(&items, "gitlab.com").is_empty());
        assert_eq!(search(&items, "代码托管").len(), 1);
    }
}