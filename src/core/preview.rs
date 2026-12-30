//! 本地临时 HTML 预览：只读展示卡片内容与本次字段变更对照（旧值 → 新值）。
//!
//! 本模块不接触 Win32 / 浏览器进程；只生成 HTML 字符串，打开页面由 platform 层委托。

use crate::core::item::Item;

/// 单条字段变更：字段名、旧值、新值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub field: String,
    pub old: String,
    pub new: String,
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn option_text(value: &Option<String>) -> String {
    value.clone().unwrap_or_else(|| "—".to_string())
}

fn bool_text(value: bool) -> &'static str {
    if value {
        "是"
    } else {
        "否"
    }
}

/// 生成卡片预览 HTML；`changes` 为本次变更对照，空数组表示仅展示当前状态。
pub fn render_card_html(item: &Item, changes: &[Change]) -> String {
    let ann = &item.annotation;
    let name = escape(item.display_name());
    let target = escape(&item.fact.target);
    let source = escape(&item.fact.source);
    let kind = escape(&format!("{:?}", item.fact.kind));
    let tags: String = ann.tags.iter().map(|t| escape(t)).collect::<Vec<_>>().join("</span><span class=\"chip\">");
    let group = option_text(&ann.group);
    let note = option_text(&ann.note);

    let change_rows: String = changes
        .iter()
        .map(|c| {
            format!(
                "<tr><td class=\"field\">{}</td><td>{}</td><td>→</td><td>{}</td></tr>",
                escape(&c.field),
                escape(&c.old),
                escape(&c.new)
            )
        })
        .collect();

    let chips = if ann.tags.is_empty() {
        String::from("<span class=\"muted\">无标签</span>")
    } else {
        format!("<span class=\"chip\">{tags}</span>")
    };

    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>卡片预览</title>
<style>
  :root {{
    --bg: #111214; --panel: #1c1e22; --text: #ececef; --muted: #9a9da5;
    --line: #2c2f35; --accent: #4f8cff; --chip: #26303d;
  }}
  * {{ box-sizing: border-box; }}
  body {{ margin: 0; padding: 24px; background: var(--bg); color: var(--text);
         font-family: -apple-system, "Segoe UI", "Microsoft YaHei", sans-serif; }}
  .card {{ max-width: 560px; margin: 0 auto; background: var(--panel); border: 1px solid var(--line);
          border-radius: 16px; padding: 24px; }}
  h1 {{ font-size: 20px; margin: 0 0 4px; }}
  .meta {{ color: var(--muted); font-size: 13px; margin-bottom: 16px; }}
  .row {{ display: flex; justify-content: space-between; gap: 16px; padding: 10px 0; border-top: 1px solid var(--line); }}
  .label {{ color: var(--muted); font-size: 13px; }}
  .value {{ text-align: right; font-size: 14px; }}
  .chips {{ display: flex; flex-wrap: wrap; gap: 8px; }}
  .chip {{ background: var(--chip); border-radius: 999px; padding: 4px 10px; font-size: 13px; }}
  table {{ width: 100%; border-collapse: collapse; margin-top: 16px; font-size: 13px; }}
  th, td {{ text-align: left; padding: 8px 10px; border-top: 1px solid var(--line); }}
  .field {{ color: var(--muted); }}
  .muted {{ color: var(--muted); }}
</style>
</head>
<body>
<div class="card">
  <h1>{name}</h1>
  <div class="meta">{kind} · 来源 {source}</div>
  <div class="row"><span class="label">目标</span><span class="value">{target}</span></div>
  <div class="row"><span class="label">标签</span><span class="chips">{chips}</span></div>
  <div class="row"><span class="label">分组</span><span class="value">{group}</span></div>
  <div class="row"><span class="label">备注</span><span class="value">{note}</span></div>
  <div class="row"><span class="label">收藏置顶</span><span class="value">{pinned}</span></div>
  <div class="row"><span class="label">隐藏</span><span class="value">{hidden}</span></div>
  <div class="row"><span class="label">排序权重</span><span class="value">{order}</span></div>
  <table>
    <thead><tr><th>字段</th><th>旧值</th><th></th><th>新值</th></tr></thead>
    <tbody>{change_rows}</tbody>
  </table>
</div>
</body>
</html>"#,
        pinned = bool_text(ann.pinned),
        hidden = bool_text(ann.hidden),
        order = ann.sort_order,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Annotation, EntryKind, Fact, Item, ItemId};

    fn sample() -> Item {
        Item {
            fact: Fact {
                id: ItemId::new("manual", "https://example.com"),
                kind: EntryKind::Url,
                name: "示例".to_string(),
                target: "https://example.com".to_string(),
                source: "manual".to_string(),
                keywords: Vec::new(),
            },
            annotation: Annotation {
                display_name: None,
                tags: vec!["web".to_string()],
                note: None,
                group: Some("工具".to_string()),
                ..Default::default()
            },
        }
    }

    #[test]
    fn escape_injected_html() {
        assert_eq!(escape("<script>alert(1)</script>"), "&lt;script&gt;alert(1)&lt;/script&gt;");
    }

    #[test]
    fn render_contains_card_fields_and_change() {
        let changes = vec![Change {
            field: "分组".to_string(),
            old: "未分组".to_string(),
            new: "工具".to_string(),
        }];
        let html = render_card_html(&sample(), &changes);
        assert!(html.contains("示例"));
        assert!(html.contains("web"));
        assert!(html.contains("旧值"));
        assert!(html.contains("未分组"));
    }
}
