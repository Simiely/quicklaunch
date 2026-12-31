//! 本地管理网页 + 重载信号。
//!
//! 只监听 127.0.0.1，纯标准库 HTTP/1.1，不引入额外依赖。
//! `/` 展示全部程序与网页（名称、路径/网址、标签、备注、分组、收藏/隐藏），
//! `/api/data` 返回 JSON（带 ETag，可 304 复用），`/icon?f=<缓存文件>` 返回网址缓存图标。
//! 页面只读；参数修改由设置窗口或 MCP Agent 完成。

use crate::core::{EntryKind, ItemId};
use crate::repository::{signal_reload_in, AppState, Repository};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

static WEB_PORT: AtomicU16 = AtomicU16::new(0);

/// 与主程序共用同一数据目录：quicklaunch.exe 所在目录。
pub fn data_dir() -> PathBuf {
    crate::config::data_dir()
}

pub fn reload_signal_path() -> PathBuf {
    data_dir().join("reload.signal")
}

/// 通知正在运行的 quicklaunch 重新读取 state.json。
pub fn signal_reload() {
    signal_reload_in(&data_dir());
}

pub fn is_running() -> bool {
    WEB_PORT.load(Ordering::Relaxed) != 0
}

pub fn url() -> String {
    let p = WEB_PORT.load(Ordering::Relaxed);
    if p == 0 {
        "http://127.0.0.1:47820/".to_string()
    } else {
        format!("http://127.0.0.1:{p}/")
    }
}

/// 启动本地管理网页（幂等）。返回实际监听端口；0 表示启动失败。
pub fn ensure_started() -> u16 {
    let existing = WEB_PORT.load(Ordering::Relaxed);
    if existing != 0 {
        return existing;
    }
    let mut listener = None;
    let mut port = 0u16;
    for p in 47820u16..47830u16 {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", p)) {
            listener = Some(l);
            port = p;
            break;
        }
    }
    let Some(listener) = listener else {
        return 0;
    };
    WEB_PORT.store(port, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("ql-web".to_string())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let _ = handle_conn(stream);
            }
        })
        .ok();
    port
}

fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn fnv1a(url: &str) -> u64 {
    fnv1a_bytes(url.as_bytes())
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    let host = host.rsplit('@').next().unwrap_or(host);
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

/// 只接受本程序生成的图标缓存文件名：`<16位小写hex>.ico` 或 `host-<16位小写hex>.ico`。
fn valid_icon_file_name(name: &str) -> bool {
    fn hex16(s: &str) -> bool {
        s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }
    if let Some(rest) = name.strip_suffix(".ico") {
        if let Some(hex) = rest.strip_prefix("host-") {
            return hex16(hex);
        }
        return hex16(rest);
    }
    false
}

/// 单次请求的图标缓存索引：只枚举一次 icons 目录的文件名，避免对每个网址逐条 stat。
/// 与 favicon 缓存保持一致：先查旧版按完整 URL 的缓存，再查 host 级共享缓存。
/// 图标 URL 直接携带缓存文件名，`/icon` 无需再读 state.json；响应带 ETag 并短时缓存。
struct IconIndex {
    files: HashSet<String>,
}

impl IconIndex {
    fn load() -> Self {
        let mut files = HashSet::new();
        if let Ok(entries) = std::fs::read_dir(data_dir().join("icons")) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if valid_icon_file_name(name) {
                        files.insert(name.to_string());
                    }
                }
            }
        }
        Self { files }
    }

    /// 返回缓存文件名（`<hash>.ico` 或 `host-<hash>.ico`）；优先级与 favicon 回退一致。
    fn resolve_url(&self, url: &str) -> Option<String> {
        let url_name = format!("{:016x}.ico", fnv1a(url));
        if self.files.contains(&url_name) {
            return Some(url_name);
        }
        let host = host_of(url)?;
        let host_name = format!("host-{:016x}.ico", fnv1a(&host));
        self.files.contains(&host_name).then_some(host_name)
    }
}

struct ViewItem {
    id: String,
    kind: String,
    name: String,
    target: String,
    source: String,
    tags: Vec<String>,
    note: Option<String>,
    group: Option<String>,
    pinned: bool,
    hidden: bool,
    sort_order: i32,
    icon: Option<String>,
}

/// 从统一状态仓库的 catalog 生成网页视图；urls 是由 catalog 派生的运行态视图，
/// 这里用哈希表做 O(1) 关联，避免逐条线性查找。
fn collect_items(state: &AppState, icons: &IconIndex) -> Vec<ViewItem> {
    let url_entries = &state.urls;
    let catalog = &state.catalog;
    let url_by_url: HashMap<&str, &crate::provider::UrlEntry> =
        url_entries.iter().map(|e| (e.url.as_str(), e)).collect();
    let mut out: Vec<ViewItem> = Vec::with_capacity(catalog.items.len());
    let mut seen_urls: HashSet<&str> = HashSet::with_capacity(url_entries.len());

    for item in &catalog.items {
        let kind = match item.fact.kind {
            EntryKind::Program => "program",
            EntryKind::Url => "url",
            EntryKind::File => "file",
        };
        let mut name = item.display_name().to_string();
        let mut tags = item.annotation.tags.clone();
        let mut note = item.annotation.note.clone();
        if item.fact.kind == EntryKind::Url {
            let target = item.fact.target.as_str();
            seen_urls.insert(target);
            if let Some(entry) = url_by_url.get(target) {
                if item.annotation.display_name.is_none() && !entry.name.trim().is_empty() {
                    name = entry.name.clone();
                }
                if tags.is_empty() {
                    tags = entry.tags.clone();
                }
                if note.is_none() {
                    note = entry.note.clone();
                }
            }
        }
        let icon = if item.fact.kind == EntryKind::Url {
            icons.resolve_url(&item.fact.target)
        } else {
            None
        };
        out.push(ViewItem {
            id: item.fact.id.0.clone(),
            kind: kind.to_string(),
            name,
            target: item.fact.target.clone(),
            source: item.fact.source.clone(),
            tags,
            note,
            group: item.annotation.group.clone(),
            pinned: item.annotation.pinned,
            hidden: item.annotation.hidden,
            sort_order: item.annotation.sort_order,
            icon,
        });
    }

    // 兼容尚未进入 catalog 的网址（正常对账后不会出现）。
    for entry in url_entries {
        if seen_urls.contains(entry.url.as_str()) || entry.url.trim().is_empty() {
            continue;
        }
        out.push(ViewItem {
            id: ItemId::new("url", &entry.url).0,
            kind: "url".to_string(),
            name: if entry.name.trim().is_empty() {
                entry.url.clone()
            } else {
                entry.name.clone()
            },
            target: entry.url.clone(),
            source: "url".to_string(),
            tags: entry.tags.clone(),
            note: entry.note.clone(),
            group: None,
            pinned: false,
            hidden: false,
            sort_order: 0,
            icon: icons.resolve_url(&entry.url),
        });
    }

    out.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then(a.hidden.cmp(&b.hidden))
            .then(a.sort_order.cmp(&b.sort_order))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

fn build_data_json() -> Result<Value, String> {
    let state = Repository::from_data_dir().load()?;
    let cfg = &state.config;
    let entries = &state.urls;
    let icons = IconIndex::load();
    let items = collect_items(&state, &icons);
    let program_count = items.iter().filter(|i| i.kind == "program").count();
    let url_count = items.iter().filter(|i| i.kind == "url").count();
    let other_count = items.len() - program_count - url_count;
    let hidden_count = items.iter().filter(|i| i.hidden).count();
    let pinned_count = items.iter().filter(|i| i.pinned).count();

    let items_json: Vec<Value> = items
        .iter()
        .map(|i| {
            json!({
                "id": i.id,
                "kind": i.kind,
                "name": i.name,
                "target": i.target,
                "source": i.source,
                "tags": i.tags,
                "note": i.note,
                "group": i.group,
                "pinned": i.pinned,
                "hidden": i.hidden,
                "has_icon": i.icon.is_some(),
                "icon": i.icon,
            })
        })
        .collect();

    let _ = entries;
    Ok(json!({
        "web_url": url(),
        "counts": {
            "all": items.len(),
            "program": program_count,
            "url": url_count,
            "other": other_count,
            "hidden": hidden_count,
            "pinned": pinned_count
        },
        "config": {
            "hotkey": format!("{}+{}", cfg.hotkey.modifiers.join("+"), cfg.hotkey.key),
            "max_results": cfg.search.max_results,
            "start_menu": cfg.scan.start_menu,
            "desktop": cfg.scan.desktop,
            "extra_folders": cfg.scan.extra_folders,
            "include_network_drives": cfg.search.include_network_drives,
            "excluded_paths": cfg.search.excluded_paths,
        },
        "items": items_json
    }))
}

/// `/api/data` 响应的缓存指纹：只 stat 配置、网址、本机状态文件与图标目录，不解析状态。
/// 状态写入采用原子替换，mtime/长度必变；新图标文件会改变 icons 目录 mtime。
/// 同名图标文件被覆盖只影响 `/icon` 响应内容，不影响 `/api/data` 中的文件名。
#[derive(Clone, Debug, PartialEq, Eq)]
struct DataFingerprint {
    settings_modified: Option<SystemTime>,
    settings_len: u64,
    urls_modified: Option<SystemTime>,
    urls_len: u64,
    state_modified: Option<SystemTime>,
    state_len: u64,
    icons_modified: Option<SystemTime>,
}

fn file_fingerprint(path: &std::path::Path) -> (Option<SystemTime>, u64) {
    match std::fs::metadata(path) {
        Ok(meta) => (meta.modified().ok(), meta.len()),
        Err(_) => (None, 0),
    }
}

fn data_fingerprint(dir: &std::path::Path) -> DataFingerprint {
    let config_dir = dir.join("config");
    let (settings_modified, settings_len) =
        file_fingerprint(&config_dir.join(crate::repository::SETTINGS_FILE));
    let (urls_modified, urls_len) =
        file_fingerprint(&config_dir.join(crate::repository::URLS_FILE));
    let (state_modified, state_len) =
        file_fingerprint(&dir.join(crate::repository::STATE_FILE));
    let icons_modified = std::fs::metadata(dir.join("icons"))
        .ok()
        .and_then(|m| m.modified().ok());
    DataFingerprint {
        settings_modified,
        settings_len,
        urls_modified,
        urls_len,
        state_modified,
        state_len,
        icons_modified,
    }
}

struct DataCache {
    fingerprint: DataFingerprint,
    body: Arc<Vec<u8>>,
    etag: String,
}

impl DataCache {
    /// 指纹未变时复用已序列化响应体与 ETag，避免每 5 秒轮询重建整份 JSON。
    fn resolve(
        slot: &mut Option<DataCache>,
        fingerprint: DataFingerprint,
        build: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<(Arc<Vec<u8>>, String), String> {
        if let Some(cache) = slot.as_ref() {
            if cache.fingerprint == fingerprint && !cache.body.is_empty() {
                return Ok((Arc::clone(&cache.body), cache.etag.clone()));
            }
        }
        let body = build()?;
        let etag = format!("\"{:016x}\"", fnv1a_bytes(&body));
        let body = Arc::new(body);
        *slot = Some(DataCache {
            fingerprint,
            body: Arc::clone(&body),
            etag: etag.clone(),
        });
        Ok((body, etag))
    }
}

static DATA_CACHE: Mutex<Option<DataCache>> = Mutex::new(None);

fn cached_data_response() -> Result<(Arc<Vec<u8>>, String), String> {
    let fingerprint = data_fingerprint(&data_dir());
    let mut guard = DATA_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    DataCache::resolve(&mut guard, fingerprint, || {
        let data = build_data_json()?;
        Ok(serde_json::to_vec(&data).unwrap_or_else(|_| b"{}".to_vec()))
    })
}

fn handle_conn(mut stream: TcpStream) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut buf = vec![0u8; 16384];
    let n = stream.read(&mut buf)?;
    if n == 0 {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first = req.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/");
    let query = raw_path.split_once('?').map(|(_, q)| q).unwrap_or("");

    if method != "GET" {
        return respond(&mut stream, 405, "text/plain; charset=utf-8", b"Method Not Allowed");
    }

    match path {
        "/" | "/index.html" => respond(&mut stream, 200, "text/html; charset=utf-8", PAGE.as_bytes()),
        "/api/data" => match cached_data_response() {
            Ok((body, etag)) => {
                let extra = format!("ETag: {etag}\r\n");
                if etag_matches(&req, &etag) {
                    return respond_with(
                        &mut stream,
                        304,
                        "application/json; charset=utf-8",
                        b"",
                        "no-cache",
                        &extra,
                    );
                }
                respond_with(
                    &mut stream,
                    200,
                    "application/json; charset=utf-8",
                    &body,
                    "no-cache",
                    &extra,
                )
            }
            Err(e) => {
                let body = serde_json::to_vec(&json!({ "error": e })).unwrap_or_else(|_| b"{}".to_vec());
                respond(&mut stream, 500, "application/json; charset=utf-8", &body)
            }
        },
        "/icon" => {
            // 图标 URL 直接携带缓存文件名，这里只做白名单校验后读文件，
            // 不再为每个图标请求重新读取 state.json、重建整张条目表。
            let file = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("f="))
                .unwrap_or("");
            if valid_icon_file_name(file) {
                if let Ok(bytes) = std::fs::read(data_dir().join("icons").join(file)) {
                    let etag = format!("\"{:016x}\"", fnv1a_bytes(&bytes));
                    let extra = format!("ETag: {etag}\r\n");
                    if etag_matches(&req, &etag) {
                        return respond_with(
                            &mut stream,
                            304,
                            "image/x-icon",
                            b"",
                            "private, max-age=60",
                            &extra,
                        );
                    }
                    return respond_with(
                        &mut stream,
                        200,
                        "image/x-icon",
                        &bytes,
                        "private, max-age=60",
                        &extra,
                    );
                }
            }
            respond(&mut stream, 404, "text/plain; charset=utf-8", b"Not Found")
        }
        "/favicon.ico" => respond(&mut stream, 204, "image/x-icon", b""),
        _ => respond(&mut stream, 404, "text/plain; charset=utf-8", b"Not Found"),
    }
}

fn etag_matches(req: &str, etag: &str) -> bool {
    req.lines().any(|line| {
        let Some((name, value)) = line.split_once(':') else {
            return false;
        };
        if !name.trim().eq_ignore_ascii_case("if-none-match") {
            return false;
        }
        value.split(',').any(|part| {
            let part = part.trim();
            part == etag || part.strip_prefix("W/").map(|v| v == etag).unwrap_or(false)
        })
    })
}

fn respond(stream: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    respond_with(stream, code, ctype, body, "no-store", "")
}

fn respond_with(
    stream: &mut TcpStream,
    code: u16,
    ctype: &str,
    body: &[u8],
    cache_control: &str,
    extra_headers: &str,
) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        204 => "No Content",
        304 => "Not Modified",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        _ => "OK",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: {cache_control}\r\n{extra_headers}Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    if code != 204 && code != 304 {
        stream.write_all(body)?;
    }
    let _ = stream.flush();
    Ok(())
}

const PAGE: &str = r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>QuickLaunch · 程序与网页</title>
<style>
:root{
  --bg:#161514; --panel:#1d1b19; --panel2:#24211f; --field:#2b2724;
  --line:#35302c; --line2:#403a35; --text:#edeae8; --muted:#a29a92;
  --dim:#7d766f; --accent:#3b82f6; --accent2:#2563eb; --ok:#74d3a0;
  --warn:#f0b35e; --tag:#34302c; --shadow:0 14px 40px rgba(0,0,0,.35);
}
*{box-sizing:border-box}
html,body{margin:0;background:var(--bg);color:var(--text);
  font-family:"Segoe UI Variable","Segoe UI","Microsoft YaHei UI","Microsoft YaHei",system-ui,-apple-system,sans-serif;
  -webkit-font-smoothing:antialiased}
body{min-height:100vh;padding:28px 20px 56px}
.wrap{max-width:1120px;margin:0 auto}
header{display:flex;align-items:center;justify-content:space-between;gap:16px;margin-bottom:22px}
.brand{display:flex;align-items:center;gap:12px}
.logo{width:40px;height:40px;border-radius:11px;background:linear-gradient(145deg,#4b8df8,#1d4ed8);
  display:grid;place-items:center;box-shadow:0 6px 18px rgba(37,99,235,.35);flex:0 0 auto}
.logo svg{width:21px;height:21px;color:#fff}
h1{font-size:20px;line-height:1.25;margin:0;font-weight:650;letter-spacing:.2px}
.sub{font-size:12.5px;color:var(--muted);margin-top:3px}
.live{display:flex;align-items:center;gap:7px;font-size:12px;color:var(--muted);
  border:1px solid var(--line);background:var(--panel);padding:7px 11px;border-radius:999px;white-space:nowrap}
.dot{width:7px;height:7px;border-radius:50%;background:var(--ok);box-shadow:0 0 0 3px rgba(116,211,160,.14)}
.dot.err{background:#f26d6d;box-shadow:0 0 0 3px rgba(242,109,109,.14)}
.cards{display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:12px;margin-bottom:16px}
.card{background:var(--panel);border:1px solid var(--line);border-radius:14px;padding:14px 16px}
.card .k{font-size:12px;color:var(--muted);margin-bottom:6px}
.card .v{font-size:25px;font-weight:650;font-variant-numeric:tabular-nums;letter-spacing:.2px}
.card .h{font-size:11.5px;color:var(--dim);margin-top:3px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.toolbar{background:var(--panel);border:1px solid var(--line);border-radius:16px;padding:12px;display:flex;
  flex-wrap:wrap;gap:10px;align-items:center;margin-bottom:14px;box-shadow:var(--shadow)}
.search{position:relative;flex:1 1 260px;min-width:200px}
.search svg{position:absolute;left:13px;top:50%;transform:translateY(-50%);width:16px;height:16px;color:var(--dim)}
.search input{width:100%;height:42px;border-radius:11px;border:1px solid var(--line2);background:var(--field);
  color:var(--text);padding:0 14px 0 38px;font-size:14px;outline:none;font-family:inherit}
.search input::placeholder{color:var(--dim)}
.search input:focus{border-color:var(--accent);box-shadow:0 0 0 3px rgba(59,130,246,.16)}
.seg{display:flex;background:var(--field);border:1px solid var(--line2);border-radius:11px;padding:3px;gap:2px}
.seg button{border:0;background:transparent;color:var(--muted);font-family:inherit;font-size:13px;
  padding:8px 13px;border-radius:8px;cursor:pointer;white-space:nowrap}
.seg button:hover{color:var(--text)}
.seg button.on{background:#3a3531;color:var(--text);box-shadow:0 1px 3px rgba(0,0,0,.25)}
.check{display:flex;align-items:center;gap:7px;font-size:12.5px;color:var(--muted);padding:0 4px;cursor:pointer;user-select:none}
.check input{accent-color:var(--accent);width:15px;height:15px}
.list{background:var(--panel);border:1px solid var(--line);border-radius:16px;overflow:hidden;box-shadow:var(--shadow)}
.row{display:flex;align-items:flex-start;gap:13px;padding:13px 15px;border-bottom:1px solid rgba(255,255,255,.055);transition:background .12s}
.row:last-child{border-bottom:0}
.row:hover{background:rgba(255,255,255,.032)}
.row.hidden-item{opacity:.58}
.ico{width:40px;height:40px;border-radius:10px;background:var(--panel2);border:1px solid var(--line);
  display:grid;place-items:center;flex:0 0 auto;overflow:hidden;color:var(--muted);font-size:15px;font-weight:650}
.ico img{width:24px;height:24px;object-fit:contain}
.ico.program{background:rgba(59,130,246,.12);border-color:rgba(59,130,246,.25);color:#8bb6ff}
.ico.url{color:#9bd4bc}
.main{flex:1 1 auto;min-width:0}
.top{display:flex;align-items:center;flex-wrap:wrap;gap:7px}
.name{font-size:14.5px;font-weight:600;line-height:1.35;overflow-wrap:anywhere}
.badge{font-size:10.5px;line-height:1;padding:4px 6px;border-radius:5px;border:1px solid var(--line2);color:var(--muted);white-space:nowrap}
.badge.pin{color:var(--warn);border-color:rgba(240,179,94,.35);background:rgba(240,179,94,.08)}
.badge.hide{color:var(--muted);background:rgba(255,255,255,.04)}
.badge.src{color:#8bb6ff;border-color:rgba(59,130,246,.3);background:rgba(59,130,246,.08)}
.target{font-size:12.5px;color:var(--muted);margin-top:3px;line-height:1.45;overflow-wrap:anywhere;
  font-family:"Cascadia Mono",Consolas,monospace}
.meta{display:flex;flex-wrap:wrap;gap:6px;margin-top:7px}
.tag{font-size:11.5px;color:#cfc8c1;background:var(--tag);border-radius:6px;padding:3px 7px;line-height:1.35}
.tag.group{color:#a9c7ff;background:rgba(59,130,246,.12)}
.note{font-size:12.5px;color:#b7afa7;line-height:1.5;margin-top:7px;overflow-wrap:anywhere}
.acts{display:flex;gap:6px;align-items:center;flex:0 0 auto;padding-top:2px}
.btn{font-family:inherit;font-size:12px;border:1px solid var(--line2);background:var(--panel2);color:var(--text);
  border-radius:8px;padding:6px 10px;cursor:pointer;text-decoration:none;white-space:nowrap;line-height:1.4}
.btn:hover{background:#35302c;border-color:#4d4640}
.btn.primary{color:#bcd5ff;border-color:rgba(59,130,246,.35);background:rgba(59,130,246,.12)}
.empty{padding:52px 20px;text-align:center;color:var(--muted);font-size:13.5px}
footer{margin-top:14px;display:flex;justify-content:space-between;gap:12px;flex-wrap:wrap;color:var(--dim);font-size:11.5px}
@media(max-width:900px){.cards{grid-template-columns:repeat(2,minmax(0,1fr))}}
@media(max-width:640px){
  body{padding:16px 10px 36px}
  header{align-items:flex-start;flex-direction:column}
  .toolbar{padding:10px}
  .search{flex-basis:100%}
  .seg{flex:1 1 auto;overflow-x:auto}
  .seg button{flex:1;padding:8px 10px}
  .row{padding:12px;gap:10px;flex-wrap:wrap}
  .acts{width:100%;justify-content:flex-end;padding-top:0}
  .target{font-size:11.5px}
}
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div class="brand">
      <div class="logo" aria-hidden="true">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5 21 21"/></svg>
      </div>
      <div>
        <h1>QuickLaunch · 程序与网页</h1>
        <div class="sub">本机清单，直接读取 quicklaunch 配置与索引</div>
      </div>
    </div>
    <div class="live"><span id="dot" class="dot"></span><span id="liveText">连接中…</span></div>
  </header>

  <div class="cards">
    <div class="card"><div class="k">全部条目</div><div class="v" id="cAll">–</div><div class="h" id="hAll">—</div></div>
    <div class="card"><div class="k">程序</div><div class="v" id="cProg">–</div><div class="h">开始菜单 / 桌面 / 附加目录</div></div>
    <div class="card"><div class="k">网页</div><div class="v" id="cUrl">–</div><div class="h">网址书签</div></div>
    <div class="card"><div class="k">当前热键</div><div class="v" style="font-size:19px" id="cHotkey">–</div><div class="h" id="hHotkey">—</div></div>
  </div>

  <div class="toolbar">
    <div class="search">
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="m16.5 16.5 4.5 4.5"/></svg>
      <input id="q" type="search" placeholder="搜索名称、路径、网址、标签或备注…" autocomplete="off" spellcheck="false">
    </div>
    <div class="seg" id="tabs">
      <button data-kind="all" class="on">全部</button>
      <button data-kind="program">程序</button>
      <button data-kind="url">网页</button>
    </div>
    <label class="check"><input id="showHidden" type="checkbox">显示隐藏</label>
  </div>

  <div class="list" id="list"><div class="empty">正在读取…</div></div>
  <footer>
    <span id="footLeft">仅监听本机 127.0.0.1</span>
    <span id="footRight"></span>
  </footer>
</div>
<script>
let DATA = null, SEARCH_INDEX = [], KIND = 'all', POLL_TIMER = 0, LOADING = false;
const $ = id => document.getElementById(id);
const esc = s => String(s == null ? '' : s).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
function safeUrl(u){ return /^https?:\/\//i.test(String(u||'')) ? u : ''; }
function copyText(text, btn){
  const done = () => { const o = btn.textContent; btn.textContent = '已复制'; setTimeout(()=>btn.textContent=o, 1100); };
  if(navigator.clipboard && window.isSecureContext){
    navigator.clipboard.writeText(text).then(done).catch(()=>fallback());
  } else { fallback(); }
  function fallback(){
    const ta = document.createElement('textarea'); ta.value = text; ta.style.position='fixed'; ta.style.opacity='0';
    document.body.appendChild(ta); ta.select();
    try{ document.execCommand('copy'); done(); }catch(e){}
    ta.remove();
  }
}
function filtered(){
  if(!DATA) return [];
  const q = $('q').value.trim().toLowerCase();
  const showHidden = $('showHidden').checked;
  const out = [];
  for(let i = 0; i < DATA.items.length; i++){
    const it = DATA.items[i];
    if(KIND !== 'all' && it.kind !== KIND) continue;
    if(it.hidden && !showHidden) continue;
    if(q && !SEARCH_INDEX[i].includes(q)) continue;
    out.push(it);
  }
  return out;
}
function render(){
  if(!DATA) return;
  const items = filtered();
  const list = $('list');
  if(!items.length){
    list.innerHTML = '<div class="empty">' + (DATA.items.length ? '没有符合条件的条目' : '暂无条目，先在设置里添加网址或扫描快捷方式') + '</div>';
    return;
  }
  list.innerHTML = items.map(it => {
    const kindLabel = it.kind === 'url' ? '网页' : (it.kind === 'program' ? '程序' : '文件');
    let icon;
    if(it.kind === 'url' && it.icon){
      icon = '<img src="/icon?f=' + esc(it.icon) + '" alt="" loading="lazy" decoding="async" onerror="this.remove()">';
    } else if(it.kind === 'url'){
      icon = '<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.5 2.6 3.8 5.6 3.8 9S14.5 18.4 12 21c-2.5-2.6-3.8-5.6-3.8-9S9.5 5.6 12 3Z"/></svg>';
    } else {
      icon = esc((it.name || '?').trim().slice(0,1).toUpperCase());
    }
    const tags = (it.tags || []).map(t => '<span class="tag">' + esc(t) + '</span>').join('');
    const group = it.group ? '<span class="tag group">' + esc(it.group) + '</span>' : '';
    const badges = (it.pinned ? '<span class="badge pin">置顶</span>' : '') +
      (it.hidden ? '<span class="badge hide">已隐藏</span>' : '') +
      '<span class="badge src">' + esc(it.source || kindLabel) + '</span>';
    const note = it.note ? '<div class="note">' + esc(it.note) + '</div>' : '';
    const meta = (tags || group) ? '<div class="meta">' + group + tags + '</div>' : '';
    const link = safeUrl(it.target);
    const acts = it.kind === 'url' && link
      ? '<a class="btn primary" href="' + esc(link) + '" target="_blank" rel="noopener noreferrer">打开 ↗</a>'
      : '<button class="btn" data-copy="' + esc(it.target) + '">复制路径</button>';
    const copyUrl = it.kind === 'url' && link ? '<button class="btn" data-copy="' + esc(it.target) + '">复制网址</button>' : '';
    return '<div class="row ' + (it.hidden ? 'hidden-item' : '') + '">' +
      '<div class="ico ' + esc(it.kind) + '">' + icon + '</div>' +
      '<div class="main"><div class="top"><span class="name">' + esc(it.name || it.target) + '</span>' + badges + '</div>' +
      '<div class="target">' + esc(it.target) + '</div>' + meta + note + '</div>' +
      '<div class="acts">' + copyUrl + acts + '</div></div>';
  }).join('');
}
let LAST_BODY = '';
function schedulePoll(){
  clearTimeout(POLL_TIMER);
  POLL_TIMER = document.hidden ? 0 : setTimeout(load, 5000);
}
async function load(){
  if(LOADING) return;
  LOADING = true;
  try{
    const r = await fetch('/api/data', {cache:'no-cache'});
    if(!r.ok) throw new Error(r.status);
    const text = await r.text();
    const t = new Date();
    if(DATA && text === LAST_BODY){
      $('dot').className = 'dot';
      $('liveText').textContent = '实时同步 · ' + t.toTimeString().slice(0,8);
      return;
    }
    const parsed = JSON.parse(text);
    LAST_BODY = text;
    DATA = parsed;
    SEARCH_INDEX = parsed.items.map(it => [it.name, it.target, it.note, it.group, it.source, ...(it.tags||[])].join(' ').toLowerCase());
    const c = DATA.counts;
    $('cAll').textContent = c.all;
    $('hAll').textContent = '置顶 ' + c.pinned + ' · 隐藏 ' + c.hidden;
    $('cProg').textContent = c.program;
    $('cUrl').textContent = c.url;
    $('cHotkey').textContent = DATA.config.hotkey;
    $('hHotkey').textContent = '最多显示 ' + DATA.config.max_results + ' 条';
    $('dot').className = 'dot';
    $('liveText').textContent = '实时同步 · ' + t.toTimeString().slice(0,8);
    $('footRight').textContent = '每 5 秒自动刷新 · ' + DATA.web_url;
    render();
  }catch(e){
    $('dot').className = 'dot err';
    $('liveText').textContent = '连接中断，重试中…';
  }finally{
    LOADING = false;
    schedulePoll();
  }
}
let FILTER_TIMER = 0;
$('q').addEventListener('input', () => {
  clearTimeout(FILTER_TIMER);
  FILTER_TIMER = setTimeout(render, 60);
});
$('showHidden').addEventListener('change', render);
$('tabs').addEventListener('click', e => {
  const b = e.target.closest('button[data-kind]'); if(!b) return;
  KIND = b.dataset.kind;
  [...$('tabs').children].forEach(x => x.classList.toggle('on', x === b));
  render();
});
$('list').addEventListener('click', e => {
  const b = e.target.closest('button[data-copy]'); if(!b) return;
  copyText(b.dataset.copy || '', b);
});
document.addEventListener('visibilitychange', () => {
  if(document.hidden){
    clearTimeout(POLL_TIMER);
    POLL_TIMER = 0;
  } else if(!LOADING && !POLL_TIMER){
    load();
  }
});
load();
</script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_hash_is_stable() {
        assert_eq!(fnv1a("https://example.com"), fnv1a("https://example.com"));
        assert_ne!(fnv1a("https://a.com"), fnv1a("https://b.com"));
    }

    #[test]
    fn icon_file_name_whitelist_rejects_traversal_and_unknown_names() {
        assert!(valid_icon_file_name("0123456789abcdef.ico"));
        assert!(valid_icon_file_name("host-0123456789abcdef.ico"));
        assert!(!valid_icon_file_name("../state.json"));
        assert!(!valid_icon_file_name("0123456789abcdef.ico/../x"));
        assert!(!valid_icon_file_name("0123456789ABCDEF.ico"));
        assert!(!valid_icon_file_name("reload.signal"));
    }

    #[test]
    fn icon_index_prefers_url_cache_then_host_cache() {
        let url = "https://Example.com/path";
        let url_name = format!("{:016x}.ico", fnv1a(url));
        let host_name = format!("host-{:016x}.ico", fnv1a(&host_of(url).unwrap()));
        let mut files = HashSet::new();
        files.insert(host_name.clone());
        let index = IconIndex { files };
        assert_eq!(index.resolve_url(url).as_deref(), Some(host_name.as_str()));
        let mut files = HashSet::new();
        files.insert(host_name);
        files.insert(url_name.clone());
        let index = IconIndex { files };
        assert_eq!(index.resolve_url(url).as_deref(), Some(url_name.as_str()));
    }

    #[test]
    fn etag_match_supports_exact_and_weak_validators() {
        let etag = "\"abc\"";
        assert!(etag_matches("GET /api/data HTTP/1.1\r\nIf-None-Match: \"abc\"\r\n", etag));
        assert!(etag_matches("If-None-Match: W/\"abc\"", etag));
        assert!(!etag_matches("If-None-Match: \"def\"", etag));
        assert!(!etag_matches("X-Other: \"abc\"", etag));
    }

    #[test]
    fn data_cache_reuses_body_until_fingerprint_changes() {
        let fp_a = DataFingerprint {
            settings_modified: Some(SystemTime::UNIX_EPOCH),
            settings_len: 10,
            urls_modified: None,
            urls_len: 0,
            state_modified: None,
            state_len: 0,
            icons_modified: None,
        };
        let fp_b = DataFingerprint {
            state_len: 11,
            ..fp_a.clone()
        };
        let mut slot = None;
        let mut builds = 0;
        let (body1, etag1) = DataCache::resolve(&mut slot, fp_a.clone(), || {
            builds += 1;
            Ok(b"first".to_vec())
        })
        .unwrap();
        let (body2, etag2) = DataCache::resolve(&mut slot, fp_a.clone(), || {
            builds += 1;
            Ok(b"should-not-run".to_vec())
        })
        .unwrap();
        assert_eq!(builds, 1);
        assert_eq!(body1, body2);
        assert_eq!(etag1, etag2);
        assert_eq!(body2.as_slice(), b"first");

        let (body3, etag3) = DataCache::resolve(&mut slot, fp_b, || {
            builds += 1;
            Ok(b"second-body".to_vec())
        })
        .unwrap();
        assert_eq!(builds, 2);
        assert_eq!(body3.as_slice(), b"second-body");
        assert_ne!(etag1, etag3);
    }

    #[test]
    fn data_fingerprint_tracks_state_and_icon_changes() {
        let dir = std::env::temp_dir().join(format!("ql-web-fp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fp_missing = data_fingerprint(&dir);
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(dir.join("config").join("settings.json"), b"{}").unwrap();
        let fp_settings = data_fingerprint(&dir);
        assert_ne!(fp_missing, fp_settings);
        std::fs::write(dir.join("config").join("urls.json"), b"{\"schema\":1}").unwrap();
        let fp_urls = data_fingerprint(&dir);
        assert_ne!(fp_settings, fp_urls);
        std::fs::write(dir.join("local-state.json"), b"{}").unwrap();
        let fp_state = data_fingerprint(&dir);
        assert_ne!(fp_urls, fp_state);
        std::fs::write(dir.join("local-state.json"), b"{\"schema\":4}").unwrap();
        let fp_longer = data_fingerprint(&dir);
        assert_ne!(fp_state, fp_longer);
        std::fs::create_dir_all(dir.join("icons")).unwrap();
        let fp_icons = data_fingerprint(&dir);
        assert_ne!(fp_longer, fp_icons);
        assert!(fp_icons.icons_modified.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}