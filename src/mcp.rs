//! 标准 MCP（stdio）本地服务：AI 查询 / 修改设置与网址，维护 Catalog 卡片。
//!
//! 边界：不启动程序；所有状态写入统一经 Repository 事务落到 state.json。
//! 传输为 JSON-RPC over stdio（换行分隔 JSON，兼容 Content-Length 帧）；不监听网络端口。

use crate::config::{
    data_dir, parse_glass_tint, Config, FileBackend, FileSort, GlassMode, MAX_RESULTS_LIMIT,
};
use crate::core::preview::render_card_html;
use crate::core::{Annotation, Catalog, Change, EntryKind, Fact, Item, ItemId};
use crate::provider::UrlEntry;
use crate::repository::{AppState, Repository};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};

fn repo() -> Repository {
    Repository::from_data_dir()
}

fn url_value(e: &UrlEntry) -> Value {
    json!({ "name": e.name, "url": e.url, "tags": e.tags, "note": e.note })
}

fn config_value(cfg: &Config) -> Value {
    json!({
        "hotkey": { "modifiers": cfg.hotkey.modifiers, "key": cfg.hotkey.key },
        "scan": {
            "start_menu": cfg.scan.start_menu,
            "desktop": cfg.scan.desktop,
            "extra_folders": cfg.scan.extra_folders,
            "url_file": cfg.scan.url_file
        },
        "search": {
            "max_results": cfg.search.max_results,
            "file_backend": cfg.search.file_backend.as_str(),
            "everything_path": cfg.search.everything_path,
            "arke_path": cfg.search.arke_path,
            "auto_start_arke": cfg.search.auto_start_arke,
            "auto_start_everything": cfg.search.auto_start_everything,
            "file_sort": cfg.search.file_sort.as_str(),
            "include_network_drives": cfg.search.include_network_drives,
            "excluded_paths": cfg.search.excluded_paths
        },
        "appearance": {
            "glass": match cfg.appearance.glass {
                GlassMode::None => "none",
                GlassMode::LegacyAcrylic => "legacy_acrylic",
            },
            "glass_tint": cfg.appearance.glass_tint
        },
        "ui": {
            "show_details": cfg.ui.show_details,
            "show_preview": cfg.ui.show_preview
        },
        "agent": { "enabled": cfg.agent.enabled }
    })
}

fn arg_tags_flex(args: &Value) -> Option<Vec<String>> {
    match args.get("tags") {
        Some(Value::Array(arr)) => Some(
            arr.iter()
                .filter_map(|t| t.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect(),
        ),
        Some(Value::String(s)) => Some(
            s.split([',', '，'])
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect(),
        ),
        _ => None,
    }
}

fn tags_text(tags: &[String]) -> String {
    if tags.is_empty() {
        "—".to_string()
    } else {
        tags.join(", ")
    }
}

fn option_text(value: &Option<String>) -> String {
    value.clone().unwrap_or_else(|| "—".to_string())
}

fn bool_text(value: bool) -> &'static str {
    if value { "是" } else { "否" }
}

/// 对比注解前后差异，生成旧值 → 新值变更列表。
fn annotation_changes(old: &Annotation, new: &Annotation) -> Vec<Change> {
    let mut out = Vec::new();
    if old.display_name != new.display_name {
        out.push(Change {
            field: "显示名".to_string(),
            old: option_text(&old.display_name),
            new: option_text(&new.display_name),
        });
    }
    if old.tags != new.tags {
        out.push(Change {
            field: "标签".to_string(),
            old: tags_text(&old.tags),
            new: tags_text(&new.tags),
        });
    }
    if old.note != new.note {
        out.push(Change {
            field: "备注".to_string(),
            old: option_text(&old.note),
            new: option_text(&new.note),
        });
    }
    if old.group != new.group {
        out.push(Change {
            field: "分组".to_string(),
            old: option_text(&old.group),
            new: option_text(&new.group),
        });
    }
    if old.pinned != new.pinned {
        out.push(Change {
            field: "收藏置顶".to_string(),
            old: bool_text(old.pinned).to_string(),
            new: bool_text(new.pinned).to_string(),
        });
    }
    if old.hidden != new.hidden {
        out.push(Change {
            field: "隐藏".to_string(),
            old: bool_text(old.hidden).to_string(),
            new: bool_text(new.hidden).to_string(),
        });
    }
    if old.sort_order != new.sort_order {
        out.push(Change {
            field: "排序权重".to_string(),
            old: old.sort_order.to_string(),
            new: new.sort_order.to_string(),
        });
    }
    out
}

/// 把卡片预览 HTML 写入数据目录的临时文件，返回文件路径。
fn write_preview(item: &Item, changes: &[Change]) -> Result<String, String> {
    let html = render_card_html(item, changes);
    let path = data_dir().join("preview.html");
    std::fs::write(&path, html).map_err(|e| format!("写入预览页面失败: {e}"))?;
    Ok(path.to_string_lossy().into_owned())
}

fn parse_kind(value: &Value) -> Option<EntryKind> {
    match value.as_str()? {
        "Program" => Some(EntryKind::Program),
        "Url" => Some(EntryKind::Url),
        "File" => Some(EntryKind::File),
        _ => None,
    }
}

fn opt_string(value: &Value) -> Option<String> {
    if value.is_null() {
        None
    } else {
        value.as_str().map(String::from)
    }
}

fn arg_string(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(opt_string)
}

fn arg_tags(args: &Value) -> Vec<String> {
    args.get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn item_value(item: &Item) -> Value {
    json!({
        "id": item.fact.id.0,
        "kind": format!("{:?}", item.fact.kind),
        "name": item.display_name(),
        "target": item.fact.target,
        "source": item.fact.source,
        "keywords": item.fact.keywords,
        "tags": item.annotation.tags,
        "note": item.annotation.note,
        "group": item.annotation.group,
        "pinned": item.annotation.pinned,
        "hidden": item.annotation.hidden,
        "sort_order": item.annotation.sort_order,
    })
}

fn find_mut<'a>(catalog: &'a mut Catalog, id: &str) -> Option<&'a mut Item> {
    catalog.items.iter_mut().find(|i| i.fact.id.0 == id)
}

/// 由入参构造人工 / AI 创建的事实与注解。
fn build_item(args: &Value) -> Result<(Fact, Annotation), String> {
    let name = arg_string(args, "name").ok_or("缺少 name")?;
    let target = arg_string(args, "target").ok_or("缺少 target")?;
    let kind = parse_kind(args.get("kind").unwrap_or(&json!("Program")))
        .ok_or("kind 必须是 Program / Url / File")?;

    let key = if !target.is_empty() { target.clone() } else { name.clone() };
    let fact = Fact {
        id: ItemId::new("manual", &key),
        kind,
        name,
        target,
        source: "manual".to_string(),
        keywords: Vec::new(),
    };

    let annotation = Annotation {
        display_name: arg_string(args, "display_name"),
        tags: arg_tags(args),
        note: arg_string(args, "note"),
        group: arg_string(args, "group"),
        pinned: args.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false),
        hidden: args.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false),
        sort_order: args.get("sort_order").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
    };
    Ok((fact, annotation))
}

fn tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "list_items",
                "description": "按来源 / 标签 / 分组列出卡片；默认排除隐藏条目。",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "source": {"type": "string"},
                        "tag": {"type": "string"},
                        "group": {"type": "string"},
                        "include_hidden": {"type": "boolean"}
                    }
                }
            },
            {
                "name": "search_items",
                "description": "关键词检索卡片，返回命中条目与分数。",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"},
                        "limit": {"type": "integer"}
                    },
                    "required": ["query"]
                }
            },
            {
                "name": "get_item",
                "description": "按条目 ID 读取单张卡片详情。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}},
                    "required": ["id"]
                }
            },
            {
                "name": "list_tags",
                "description": "列出全部去重标签。",
                "inputSchema": {"type": "object", "properties": {}}
            },
            {
                "name": "list_groups",
                "description": "列出全部单层分组。",
                "inputSchema": {"type": "object", "properties": {}}
            },
            {
                "name": "preview_item",
                "description": "生成卡片只读本地 HTML 预览页，返回文件路径。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}},
                    "required": ["id"]
                }
            },
            {
                "name": "get_settings",
                "description": "读取 quicklaunch 当前参数设置（热键、最大结果数、扫描来源/附加目录、本地搜索后端、窗口模糊效果、是否显示详情行、Agent 接入开关状态）与网址书签。",
                "inputSchema": {"type": "object", "properties": {}}
            },
            {
                "name": "update_settings",
                "description": "修改 quicklaunch 参数设置：热键、最大结果数、是否扫描开始菜单/桌面、附加目录、本地搜索后端（默认 arke）、Everything/Arke 自动后台启动、窗口模糊效果（glass: none/legacy_acrylic）、结果列表是否显示详情行、本地文件预览开关；写入后通知运行中的启动器约 1 秒内自动重载。只传要改的字段。",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "hotkey_modifiers": {"type": "array", "items": {"type": "string"}, "description": "修饰键，如 [\"Win\",\"Alt\"]；至少一个，可选 Win/Alt/Ctrl/Shift"},
                        "hotkey_key": {"type": "string", "description": "主键，如 Space 或单个字母/数字"},
                        "max_results": {"type": "integer", "description": "最大结果数 1–1000"},
                        "start_menu": {"type": "boolean"},
                        "desktop": {"type": "boolean"},
                        "extra_folders": {"type": "array", "items": {"type": "string"}},
                        "file_backend": {"type": "string", "enum": ["auto", "everything", "arke"], "description": "本地文件搜索后端：auto 优先 Everything 并回退 Arke"},
                        "everything_path": {"type": "string", "description": "Everything.exe 路径；留空自动查找默认安装位置"},
                        "arke_path": {"type": "string", "description": "arke.exe 路径；留空自动查找默认安装位置"},
                        "auto_start_arke": {"type": "boolean", "description": "启动器启动时是否用 arke.exe --background 在后台启动 Arke（默认开启）"},
                        "auto_start_everything": {"type": "boolean", "description": "Everything 未运行时后台自动启动"},
                        "file_sort": {"type": "string", "enum": ["relevance", "name", "modified", "created", "size"], "description": "本地文件排序：相关度（默认）/名称/修改日期/创建日期/大小"},
                        "include_network_drives": {"type": "boolean", "description": "是否在本地搜索结果中包含网络驱动器/UNC 共享路径（默认 false，不加载）"},
                        "excluded_paths": {"type": "array", "items": {"type": "string"}, "description": "本地文件搜索黑名单：完整路径列表，匹配结果不再显示；传空数组可清空"},
                        "glass": {"type": "string", "enum": ["none", "legacy_acrylic"], "description": "窗口模糊效果：none 为默认纯深色，legacy_acrylic 为旧版亚克力模糊"},
                        "show_details": {"type": "boolean", "description": "结果列表是否显示详情第二行（路径/网址 + 标签/备注）"},
                        "show_preview": {"type": "boolean", "description": "是否在右侧显示详情/预览面板（应用与网址详情、本地文件预览；快捷键 Ctrl+D 可临时切换）"}
                    }
                }
            },
            {
                "name": "list_urls",
                "description": "列出网址书签（名称、网址、标签、备注）。",
                "inputSchema": {"type": "object", "properties": {}}
            },
            {
                "name": "add_url",
                "description": "新增或按 url 覆盖一条网址书签；写入 urls.json，运行中的启动器约 1 秒内自动生效。",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "url": {"type": "string"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "note": {"type": "string"}
                    },
                    "required": ["url"]
                }
            },
            {
                "name": "update_url",
                "description": "修改一条网址书签（按原 url 定位）；可改名称、新网址、标签、备注。",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "url": {"type": "string"},
                        "name": {"type": "string"},
                        "new_url": {"type": "string"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "note": {"type": "string"}
                    },
                    "required": ["url"]
                }
            },
            {
                "name": "delete_url",
                "description": "删除一条网址书签（按 url 定位）。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"url": {"type": "string"}},
                    "required": ["url"]
                }
            },
            {
                "name": "create_item",
                "description": "新增一张卡片（Program / Url / File）。",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "target": {"type": "string"},
                        "kind": {"type": "string"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "note": {"type": "string"},
                        "group": {"type": "string"},
                        "pinned": {"type": "boolean"},
                        "hidden": {"type": "boolean"},
                        "sort_order": {"type": "integer"}
                    },
                    "required": ["name", "target"]
                }
            },
            {
                "name": "update_item",
                "description": "编辑已有卡片的注解（显示名、标签、备注、分组、收藏、隐藏、排序）。",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "display_name": {"type": "string"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "note": {"type": "string"},
                        "group": {"type": "string"},
                        "pinned": {"type": "boolean"},
                        "hidden": {"type": "boolean"},
                        "sort_order": {"type": "integer"}
                    },
                    "required": ["id"]
                }
            },
            {
                "name": "delete_item",
                "description": "彻底删除一张卡片。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}},
                    "required": ["id"]
                }
            },
            {
                "name": "add_tag",
                "description": "为卡片追加标签（已存在不重复添加）。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}, "tag": {"type": "string"}},
                    "required": ["id", "tag"]
                }
            },
            {
                "name": "remove_tag",
                "description": "移除卡片上的指定标签。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}, "tag": {"type": "string"}},
                    "required": ["id", "tag"]
                }
            },
            {
                "name": "set_group",
                "description": "设置卡片所属单层分组；传空字符串清除分组。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}, "group": {"type": "string"}},
                    "required": ["id", "group"]
                }
            },
            {
                "name": "pin_item",
                "description": "收藏置顶卡片。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}},
                    "required": ["id"]
                }
            },
            {
                "name": "unpin_item",
                "description": "取消收藏置顶。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}},
                    "required": ["id"]
                }
            },
            {
                "name": "hide_item",
                "description": "隐藏卡片（默认不出现在主列表）。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}},
                    "required": ["id"]
                }
            },
            {
                "name": "show_item",
                "description": "恢复被隐藏的卡片。",
                "inputSchema": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}},
                    "required": ["id"]
                }
            },
            {
                "name": "import_items",
                "description": "批量导入卡片；逐条校验后一次性落盘。",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "items": {
                            "type": "array",
                            "items": {"type": "object"}
                        }
                    },
                    "required": ["items"]
                }
            }
        ]
    })
}

fn apply_settings_update(state: &mut AppState, args: &Value) -> Result<(), String> {
    let cfg = &mut state.config;
    if let Some(arr) = args.get("hotkey_modifiers") {
        let arr = arr.as_array().ok_or("hotkey_modifiers 必须是字符串数组")?;
        let mut mods: Vec<String> = Vec::new();
        for v in arr {
            let raw = v.as_str().ok_or("hotkey_modifiers 必须是字符串数组")?;
            let norm = match raw.to_lowercase().as_str() {
                "win" | "windows" | "super" => "Win",
                "alt" => "Alt",
                "ctrl" | "control" => "Ctrl",
                "shift" => "Shift",
                other => return Err(format!("不支持的修饰键: {other}（可选 Win/Alt/Ctrl/Shift）")),
            };
            if !mods.iter().any(|m| m == norm) {
                mods.push(norm.to_string());
            }
        }
        if mods.is_empty() {
            return Err("全局热键至少需要一个修饰键".to_string());
        }
        cfg.hotkey.modifiers = mods;
    }
    if let Some(key) = arg_string(args, "hotkey_key") {
        let key = key.trim().to_string();
        let valid = key.eq_ignore_ascii_case("space")
            || (key.chars().count() == 1 && key.chars().next().unwrap().is_ascii_alphanumeric());
        if !valid {
            return Err("hotkey_key 仅支持 Space 或单个字母/数字（如 K、1）".to_string());
        }
        cfg.hotkey.key = if key.eq_ignore_ascii_case("space") {
            "Space".to_string()
        } else {
            key.to_uppercase()
        };
    }
    if let Some(v) = args.get("max_results") {
        let n = v.as_i64().ok_or("max_results 必须是整数")?;
        if !(1..=MAX_RESULTS_LIMIT as i64).contains(&n) {
            return Err(format!("max_results 需在 1–{MAX_RESULTS_LIMIT} 之间"));
        }
        cfg.search.max_results = n as usize;
    }
    if let Some(v) = args.get("auto_start_arke").and_then(|v| v.as_bool()) {
        cfg.search.auto_start_arke = v;
    }
    if let Some(v) = args.get("auto_start_everything").and_then(|v| v.as_bool()) {
        cfg.search.auto_start_everything = v;
    }
    if let Some(v) = args.get("include_network_drives").and_then(|v| v.as_bool()) {
        cfg.search.include_network_drives = v;
    }
    if let Some(arr) = args.get("excluded_paths").and_then(|v| v.as_array()) {
        cfg.search.excluded_paths = arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    if let Some(v) = args.get("glass") {
        let s = v.as_str().ok_or("glass 必须是 none 或 legacy_acrylic")?;
        cfg.appearance.glass = match s.trim().to_ascii_lowercase().as_str() {
            "none" | "" => GlassMode::None,
            "legacy_acrylic" | "legacyacrylic" | "acrylic" | "blur" => GlassMode::LegacyAcrylic,
            _ => return Err("glass 必须是 none 或 legacy_acrylic".to_string()),
        };
    }
    if let Some(v) = args.get("glass_tint") {
        let s = v.as_str().ok_or("glass_tint 必须是 #RRGGBB 或 #RRGGBBAA")?;
        if parse_glass_tint(s).is_none() {
            return Err("glass_tint 必须是 #RRGGBB 或 #RRGGBBAA（如 #14171CE6）".to_string());
        }
        cfg.appearance.glass_tint = s.trim().to_string();
    }
    if let Some(v) = args.get("show_details").and_then(|v| v.as_bool()) {
        cfg.ui.show_details = v;
    }
    if let Some(v) = args.get("show_preview").and_then(|v| v.as_bool()) {
        cfg.ui.show_preview = v;
    }
    if let Some(v) = args.get("file_backend") {
        let s = v.as_str().ok_or("file_backend 必须是 auto/everything/arke")?;
        cfg.search.file_backend =
            FileBackend::parse(s).ok_or("file_backend 必须是 auto/everything/arke")?;
    }
    if let Some(v) = args.get("file_sort") {
        let s = v.as_str().ok_or("file_sort 必须是 relevance/name/modified/created/size")?;
        cfg.search.file_sort = FileSort::parse(s)
            .ok_or("file_sort 必须是 relevance/name/modified/created/size")?;
    }
    if let Some(v) = args.get("everything_path").and_then(|v| v.as_str()) {
        cfg.search.everything_path = v.trim().to_string();
    }
    if let Some(v) = args.get("arke_path").and_then(|v| v.as_str()) {
        cfg.search.arke_path = v.trim().to_string();
    }
    if let Some(v) = args.get("start_menu").and_then(|v| v.as_bool()) {
        cfg.scan.start_menu = v;
    }
    if let Some(v) = args.get("desktop").and_then(|v| v.as_bool()) {
        cfg.scan.desktop = v;
    }
    if let Some(arr) = args.get("extra_folders") {
        let arr = arr.as_array().ok_or("extra_folders 必须是字符串数组")?;
        let mut folders = Vec::new();
        for v in arr {
            let s = v.as_str().ok_or("extra_folders 必须是字符串数组")?;
            let s = s.trim();
            if !s.is_empty() && !folders.iter().any(|x| x == s) {
                folders.push(s.to_string());
            }
        }
        cfg.scan.extra_folders = folders;
    }
    // 校验主键（配置可能来自旧文件）
    if !(cfg.hotkey.key.eq_ignore_ascii_case("space")
        || (cfg.hotkey.key.chars().count() == 1
            && cfg.hotkey.key.chars().next().unwrap().is_ascii_alphanumeric()))
    {
        return Err("hotkey_key 无效".to_string());
    }
    Ok(())
}

fn call_tool(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "list_items" => {
            let state = repo().load()?;
            let source = arg_string(args, "source");
            let tag = arg_string(args, "tag");
            let group = arg_string(args, "group");
            let include_hidden = args
                .get("include_hidden")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let items: Vec<Value> = state
                .catalog
                .list_filtered(source.as_deref(), tag.as_deref(), group.as_deref(), include_hidden)
                .iter()
                .map(|i| item_value(i))
                .collect();
            Ok(json!({ "items": items }))
        }
        "search_items" => {
            let state = repo().load()?;
            let query = arg_string(args, "query").unwrap_or_default();
            let limit = args.get("limit").and_then(|v| v.as_i64()).unwrap_or(30) as usize;
            let items: Vec<Value> = state
                .catalog
                .search(&query)
                .into_iter()
                .take(limit)
                .map(|s| item_value(&s.item))
                .collect();
            Ok(json!({ "items": items }))
        }
        "get_item" => {
            let state = repo().load()?;
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let item = state
                .catalog
                .items
                .iter()
                .find(|i| i.fact.id.0 == id)
                .ok_or("条目不存在")?;
            Ok(item_value(item))
        }
        "list_tags" => {
            let state = repo().load()?;
            Ok(json!({ "tags": state.catalog.all_tags() }))
        }
        "list_groups" => {
            let state = repo().load()?;
            Ok(json!({ "groups": state.catalog.all_groups() }))
        }
        "preview_item" => {
            let state = repo().load()?;
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let item = state
                .catalog
                .items
                .iter()
                .find(|i| i.fact.id.0 == id)
                .ok_or("条目不存在")?;
            let path = write_preview(item, &[])?;
            Ok(json!({ "path": path }))
        }
        "get_settings" => {
            let state = repo().load()?;
            let urls: Vec<Value> = state.urls.iter().map(url_value).collect();
            Ok(json!({ "settings": config_value(&state.config), "urls": urls }))
        }
        "update_settings" => repo().update(|state| {
            apply_settings_update(state, args)?;
            state.reconcile_urls();
            Ok(json!({ "settings": config_value(&state.config), "reload_notified": true }))
        }),
        "list_urls" => {
            let state = repo().load()?;
            let urls: Vec<Value> = state.urls.iter().map(url_value).collect();
            Ok(json!({ "urls": urls }))
        }
        "add_url" => repo().update(|state| {
            let url = arg_string(args, "url").ok_or("缺少 url")?.trim().to_string();
            if url.is_empty() {
                return Err("url 不能为空".to_string());
            }
            let name = arg_string(args, "name").unwrap_or_default();
            let tags = arg_tags_flex(args).unwrap_or_default();
            let note = arg_string(args, "note");
            if let Some(e) = state.urls.iter_mut().find(|e| e.url == url) {
                if !name.trim().is_empty() {
                    e.name = name;
                }
                if args.get("tags").is_some() {
                    e.tags = tags;
                }
                if args.get("note").is_some() {
                    e.note = note;
                }
            } else {
                state.urls.push(UrlEntry {
                    name: if name.trim().is_empty() { url.clone() } else { name },
                    url: url.clone(),
                    tags,
                    note,
                });
            }
            state.reconcile_urls();
            Ok(json!({
                "saved": true,
                "count": state.urls.len(),
                "reload_notified": true
            }))
        }),
        "update_url" => repo().update(|state| {
            let url = arg_string(args, "url").ok_or("缺少 url")?;
            let idx = state
                .urls
                .iter()
                .position(|e| e.url == url)
                .ok_or("网址书签不存在")?;
            let old_url = state.urls[idx].url.clone();
            let old_ann = state
                .catalog
                .annotation(&ItemId::new("url", &old_url))
                .cloned()
                .unwrap_or_default();
            let mut e = state.urls[idx].clone();
            if let Some(name) = arg_string(args, "name") {
                e.name = name;
            }
            if let Some(new_url) = arg_string(args, "new_url") {
                let new_url = new_url.trim().to_string();
                if new_url.is_empty() {
                    return Err("new_url 不能为空".to_string());
                }
                if new_url != e.url && state.urls.iter().any(|x| x.url == new_url) {
                    return Err("目标网址已存在".to_string());
                }
                e.url = new_url;
            }
            if let Some(tags) = arg_tags_flex(args) {
                e.tags = tags;
            }
            if args.get("note").is_some() {
                e.note = arg_string(args, "note");
            }
            let new_url = e.url.clone();
            let entry = e.clone();
            state.urls[idx] = e;
            state.reconcile_urls();
            if new_url != old_url {
                let new_id = ItemId::new("url", &new_url);
                if let Some(item) = state.catalog.items.iter_mut().find(|i| i.fact.id == new_id) {
                    item.annotation.group = old_ann.group;
                    item.annotation.pinned = old_ann.pinned;
                    item.annotation.hidden = old_ann.hidden;
                    item.annotation.sort_order = old_ann.sort_order;
                    state.catalog.invalidate_search_index();
                }
            }
            Ok(json!({
                "updated": true,
                "entry": url_value(&entry),
                "reload_notified": true
            }))
        }),
        "delete_url" => repo().update(|state| {
            let url = arg_string(args, "url").ok_or("缺少 url")?;
            let before = state.urls.len();
            state.urls.retain(|e| e.url != url);
            if state.urls.len() == before {
                return Err("网址书签不存在".to_string());
            }
            state.reconcile_urls();
            Ok(json!({
                "deleted": true,
                "count": state.urls.len(),
                "reload_notified": true
            }))
        }),
        "create_item" => repo().update(|state| {
            let (fact, annotation) = build_item(args)?;
            let id = fact.id.0.clone();
            state.catalog.add_item(fact, annotation);
            Ok(json!({ "id": id }))
        }),
        "update_item" => {
            let (changes, snapshot) = repo().update(|state| {
                let id = arg_string(args, "id").ok_or("缺少 id")?;
                let item = find_mut(&mut state.catalog, &id).ok_or("条目不存在")?;
                let before = item.annotation.clone();
                let ann = &mut item.annotation;

                if let Some(v) = args.get("display_name") {
                    ann.display_name = opt_string(v);
                }
                if let Some(tags) = args.get("tags").and_then(|v| v.as_array()) {
                    ann.tags = tags
                        .iter()
                        .filter_map(|t| t.as_str().map(String::from))
                        .collect();
                }
                if let Some(v) = args.get("note") {
                    ann.note = opt_string(v);
                }
                if let Some(v) = args.get("group") {
                    ann.group = opt_string(v);
                }
                if let Some(pinned) = args.get("pinned").and_then(|v| v.as_bool()) {
                    ann.pinned = pinned;
                }
                if let Some(hidden) = args.get("hidden").and_then(|v| v.as_bool()) {
                    ann.hidden = hidden;
                }
                if let Some(order) = args.get("sort_order").and_then(|v| v.as_i64()) {
                    ann.sort_order = order as i32;
                }
                let changes = annotation_changes(&before, &item.annotation);
                let snapshot = item.clone();
                state.catalog.invalidate_search_index();
                Ok((changes, snapshot))
            })?;
            let preview = write_preview(&snapshot, &changes)?;
            Ok(json!({ "updated": true, "preview": preview, "changes": changes.len() }))
        }
        "delete_item" => repo().update(|state| {
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let removed = state.catalog.delete(&ItemId(id));
            if !removed {
                return Err("条目不存在".to_string());
            }
            Ok(json!({ "deleted": true }))
        }),
        "add_tag" => repo().update(|state| {
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let tag = arg_string(args, "tag").ok_or("缺少 tag")?;
            let item = find_mut(&mut state.catalog, &id).ok_or("条目不存在")?;
            if !item.annotation.tags.contains(&tag) {
                item.annotation.tags.push(tag);
            }
            state.catalog.invalidate_search_index();
            Ok(json!({ "updated": true }))
        }),
        "remove_tag" => repo().update(|state| {
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let tag = arg_string(args, "tag").ok_or("缺少 tag")?;
            let item = find_mut(&mut state.catalog, &id).ok_or("条目不存在")?;
            item.annotation.tags.retain(|t| t != &tag);
            state.catalog.invalidate_search_index();
            Ok(json!({ "updated": true }))
        }),
        "set_group" => repo().update(|state| {
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let group = arg_string(args, "group").unwrap_or_default();
            let item = find_mut(&mut state.catalog, &id).ok_or("条目不存在")?;
            item.annotation.group = if group.is_empty() { None } else { Some(group) };
            state.catalog.invalidate_search_index();
            Ok(json!({ "updated": true }))
        }),
        "pin_item" => repo().update(|state| {
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let item = find_mut(&mut state.catalog, &id).ok_or("条目不存在")?;
            item.annotation.pinned = true;
            state.catalog.invalidate_search_index();
            Ok(json!({ "pinned": true }))
        }),
        "unpin_item" => repo().update(|state| {
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let item = find_mut(&mut state.catalog, &id).ok_or("条目不存在")?;
            item.annotation.pinned = false;
            state.catalog.invalidate_search_index();
            Ok(json!({ "pinned": false }))
        }),
        "hide_item" => repo().update(|state| {
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let item = find_mut(&mut state.catalog, &id).ok_or("条目不存在")?;
            item.annotation.hidden = true;
            state.catalog.invalidate_search_index();
            Ok(json!({ "hidden": true }))
        }),
        "show_item" => repo().update(|state| {
            let id = arg_string(args, "id").ok_or("缺少 id")?;
            let item = find_mut(&mut state.catalog, &id).ok_or("条目不存在")?;
            item.annotation.hidden = false;
            state.catalog.invalidate_search_index();
            Ok(json!({ "hidden": false }))
        }),
        "import_items" => repo().update(|state| {
            let items = args
                .get("items")
                .and_then(|v| v.as_array())
                .ok_or("缺少 items 数组")?;
            let mut count = 0;
            for entry in items {
                let (fact, annotation) = build_item(entry)?;
                state.catalog.add_item(fact, annotation);
                count += 1;
            }
            Ok(json!({ "imported": count }))
        }),
        other => Err(format!("未知工具: {other}")),
    }
}

fn dispatch(message: &Value) -> Option<Value> {
    let method = message.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id_opt = message.get("id").cloned();
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));

    // 通知（无 id 或 notifications/*）按 JSON-RPC / MCP 规范不得回包。
    let Some(id) = id_opt else {
        return None;
    };
    if method.starts_with("notifications/") {
        return None;
    }
    // Agent 接入总开关关闭时，拒绝所有请求（包括 initialize / tools/list / tools/call）。
    match repo().load() {
        Ok(state) if state.config.agent.enabled => {}
        Ok(_) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32001,
                    "message": "Agent 接入已在 QuickLaunch 设置中关闭（设置 → Agent 与网页 → 启用 Agent 接入）"
                }
            }));
        }
        Err(e) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32002, "message": format!("状态仓库不可用：{e}") }
            }));
        }
    }

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "quicklaunch-mcp", "version": "0.1.0" }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tools_list()),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match call_tool(name, &arguments) {
                Ok(data) => Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string(&data).unwrap_or_default() }]
                })),
                Err(e) => Ok(json!({ "isError": true, "content": [{ "type": "text", "text": e }] })),
            }
        }
        _ => Err(format!("未知方法: {method}")),
    };

    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(message) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32000, "message": message }
        }),
    })
}

/// 读取下一条消息，返回 `(消息, 是否 Content-Length 帧)`。
///
/// 标准 MCP stdio 传输规定「每条消息一行 JSON（换行分隔，不得内嵌换行）」；
/// 旧版校验脚本使用 LSP 风格 `Content-Length` 帧头。这里同时兼容两种输入，
/// 回包时沿用请求的帧格式；EOF 返回 `Ok(None)`。
fn read_message(reader: &mut impl BufRead) -> Result<Option<(Value, bool)>, String> {
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if read == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_length_line = |s: &str| {
            s.get(..15)
                .map(|p| p.eq_ignore_ascii_case("content-length:"))
                .unwrap_or(false)
        };
        if is_length_line(trimmed) {
            let mut length: Option<usize> = trimmed[15..].trim().parse::<usize>().ok();
            loop {
                let mut next = String::new();
                let n = reader.read_line(&mut next).map_err(|e| e.to_string())?;
                if n == 0 {
                    return Ok(None);
                }
                let next = next.trim();
                if next.is_empty() {
                    break;
                }
                if is_length_line(next) {
                    length = next[15..].trim().parse::<usize>().ok();
                }
            }
            let length = length.ok_or("缺少 Content-Length 帧头")?;
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).map_err(|e| e.to_string())?;
            let message: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            return Ok(Some((message, true)));
        }
        // 换行分隔的 JSON（标准 MCP stdio）。
        let message: Value = serde_json::from_str(trimmed).map_err(|e| e.to_string())?;
        return Ok(Some((message, false)));
    }
}

/// 进入 stdio MCP 服务循环；阻塞读取 JSON-RPC 请求并回写响应。
///
/// 默认按标准 MCP 的换行分隔 JSON 收发；若客户端用 `Content-Length` 帧头请求，
/// 则按同种帧格式回包（兼容旧脚本）。
pub fn serve() -> Result<(), String> {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();

    while let Some((message, framed)) = read_message(&mut reader)? {
        let Some(reply) = dispatch(&message) else {
            continue; // 通知不回包
        };
        let text = serde_json::to_string(&reply).map_err(|e| e.to_string())?;
        let mut out = stdout.lock();
        if framed {
            write!(out, "Content-Length: {}\r\n\r\n{}", text.len(), text).map_err(|e| e.to_string())?;
        } else {
            writeln!(out, "{text}").map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}
