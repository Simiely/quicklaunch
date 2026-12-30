//! 在线更新：读取 `Simiely/app-releases` schema 2 清单，校验版本与资产，
//! 通过 Windows 原生 WinHTTP 下载更新包，校验大小与 SHA-256，解压暂存，
//! 再以独立助手进程完成“等旧进程退出 → 备份 → 替换 → 新版本握手 → 失败回滚”。
//!
//! 边界：
//! - 只在用户手动点击「检查更新」或显式 `--check-update` 时联网，启动不联网；
//! - 只替换 `quicklaunch.exe`，不触碰 `state.json`、`icons/` 等用户数据；
//! - 安装包只接受 `Simiely/quicklaunch` Release 的 zip，包内必须且只能有
//!   根目录 `quicklaunch.exe`；下载先校验 SHA-256 再解压，避免 zip-slip；
//! - 不引入常驻线程/服务；下载线程由设置窗口按需创建，窗口关闭即请求取消。

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const APP_ID: &str = "quicklaunch";
pub const PLATFORM: &str = "windows-x86_64";
pub const MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/Simiely/app-releases/main/quicklaunch/latest.json";
pub const RELEASES_URL: &str = "https://github.com/Simiely/quicklaunch/releases/latest";
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// 便携单文件 exe 的更新包上限；异常大的“更新包”直接拒绝。
pub const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;
/// 解压后的 exe 上限，防止压缩炸弹。
const MAX_STAGED_BYTES: u64 = 64 * 1024 * 1024;
const EXE_NAME: &str = "quicklaunch.exe";
const STAGED_EXE_NAME: &str = "quicklaunch.exe.new";
const UPDATE_DIR_NAME: &str = "update";
const STAGING_DIR_NAME: &str = "staging";
const BACKUP_EXE_NAME: &str = "quicklaunch.exe.old";
const APPLY_LOG_NAME: &str = "apply.log";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: String,
    pub pub_date: String,
    pub url: String,
    /// 主下载地址 + 清单里的 HTTPS 镜像（按顺序去重）。
    pub urls: Vec<String>,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct CheckOutcome {
    pub latest_version: String,
    /// 仅当远程版本高于当前版本时为 Some。
    pub info: Option<UpdateInfo>,
}

#[derive(Debug, Deserialize)]
struct RawManifest {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    app: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    pub_date: String,
    #[serde(default)]
    released_at: String,
    #[serde(default)]
    date: String,
    #[serde(default)]
    platforms: BTreeMap<String, RawAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawAsset {
    #[serde(default)]
    url: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    digest: String,
    #[serde(default)]
    variant: String,
    #[serde(default)]
    mirrors: Vec<String>,
}

fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

// ============================================================
// 一、版本比较与清单解析（纯函数，可单测）
// ============================================================

/// `'v0.3.1'` → `Some((0, 3, 1))`；只认纯数字分段，拒绝预发布/通配符。
pub fn version_parts(text: &str) -> Option<Vec<u64>> {
    let s = text.trim();
    let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for seg in s.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) || seg.len() > 9 {
            return None;
        }
        parts.push(seg.parse::<u64>().ok()?);
    }
    Some(parts)
}

/// 远程版本是否高于本地版本；数字分段比较（0.9 < 0.10）。
pub fn is_newer(remote: &str, local: &str) -> bool {
    let (Some(mut a), Some(mut b)) = (version_parts(remote), version_parts(local)) else {
        return false;
    };
    let width = a.len().max(b.len());
    a.resize(width, 0);
    b.resize(width, 0);
    a > b
}

fn norm_sha(text: &str) -> Option<String> {
    let s = text.trim().to_ascii_lowercase();
    let s = s.strip_prefix("sha256:").unwrap_or(&s);
    if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(s.to_string())
    } else {
        None
    }
}

fn wait_valid_https(url: &str) -> Result<(), String> {
    parse_https_url(url).map(|_| ())
}

/// 校验 app-releases schema 2 清单并抽取下载所需字段。
pub fn parse_manifest(raw: &str) -> Result<UpdateInfo, String> {
    let data: RawManifest =
        serde_json::from_str(raw).map_err(|e| format!("更新清单不是合法 JSON：{e}"))?;
    if data.schema == 0 {
        return Err("更新清单缺少 schema，无法识别".to_string());
    }
    if data.schema != 2 {
        return Err(format!(
            "更新清单版本过新（schema {}），请手动下载",
            data.schema
        ));
    }
    if data.app.trim() != APP_ID {
        return Err(format!("更新清单 app 字段不是 {APP_ID}"));
    }
    let parts = version_parts(&data.version)
        .ok_or_else(|| "更新清单缺少可识别的版本号".to_string())?;
    let version = parts
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".");

    // schema 2 必须按平台精确匹配，fail-closed：不再无校验回退到 assets.first()，
    // 避免清单里只有其它平台资产时误当成 Windows x64 更新包。
    let asset = data
        .platforms
        .get(PLATFORM)
        .ok_or_else(|| format!("更新清单里没有 {PLATFORM} 的下载地址"))?;

    let raw_url = if !asset.url.trim().is_empty() {
        asset.url.trim()
    } else {
        asset.browser_download_url.trim()
    };
    if raw_url.is_empty() {
        return Err("更新清单缺少下载地址".to_string());
    }
    if !raw_url.starts_with("https://") {
        return Err("下载地址不是 https，已拒绝".to_string());
    }
    wait_valid_https(raw_url)?;

    if !asset.variant.trim().is_empty() && asset.variant.trim() != "onefile-zip" {
        return Err(format!(
            "不支持的更新包类型：{}",
            asset.variant.trim()
        ));
    }
    let size = asset.size;
    if size == 0 || size > MAX_PACKAGE_BYTES {
        return Err(format!("更新包大小异常：{size} 字节"));
    }
    let sha256 = norm_sha(if !asset.sha256.trim().is_empty() {
        &asset.sha256
    } else {
        &asset.digest
    })
    .ok_or_else(|| "更新清单缺少合法的 sha256，无法校验".to_string())?;

    let mut urls = vec![raw_url.to_string()];
    for m in &asset.mirrors {
        let m = m.trim();
        if m.starts_with("https://")
            && wait_valid_https(m).is_ok()
            && !urls.iter().any(|u| u == m)
        {
            urls.push(m.to_string());
        }
    }

    let pub_date = [&data.pub_date, &data.released_at, &data.date]
        .into_iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();

    Ok(UpdateInfo {
        version,
        notes: data.notes.trim().to_string(),
        pub_date,
        url: raw_url.to_string(),
        urls,
        size,
        sha256,
    })
}

pub fn human_size(bytes: u64) -> String {
    let n = bytes as f64;
    if n >= 1024.0 * 1024.0 {
        format!("{:.1} MB", n / (1024.0 * 1024.0))
    } else if n >= 1024.0 {
        format!("{:.0} KB", n / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_pub_date(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return "—".to_string();
    }
    if t.is_ascii() && t.len() >= 16 && t.as_bytes().get(10) == Some(&b'T') {
        // 清单时间戳为 UTC；显示时明确标注，避免把 10:20Z 误读成北京时间 10:20。
        format!("{} {} UTC", &t[..10], &t[11..16])
    } else {
        t.to_string()
    }
}

/// 截断过长的更新说明，避免设置页卡片被撑破；保留完整内容在清单中。
pub fn clip_notes(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

// ============================================================
// 二、URL 解析与 WinHTTP 下载（Windows 原生，无第三方网络栈）
// ============================================================

/// 只接受 `https://host[:port]/path`；拒绝 userinfo、片段与非 HTTPS。
fn parse_https_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "下载地址不是 https，已拒绝".to_string())?;
    if rest.is_empty() {
        return Err("更新地址为空".to_string());
    }
    if rest.contains('@') || rest.contains('#') {
        return Err("更新地址包含不允许的字符".to_string());
    }
    let (hostport, tail) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if hostport.is_empty() || hostport.contains('[') || hostport.contains(']') {
        return Err("更新地址的主机名不合法".to_string());
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => {
            let port: u16 = p
                .parse()
                .map_err(|_| "更新地址端口不合法".to_string())?;
            (h, port)
        }
        None => (hostport, 443),
    };
    if host.is_empty()
        || port == 0
        || host.contains(':')
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || !c.is_ascii())
    {
        return Err("更新地址的主机名不合法".to_string());
    }
    let path = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_string()
    };
    if path
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '<' || c == '>')
    {
        return Err("更新地址的路径不合法".to_string());
    }
    Ok((host.to_string(), port, path))
}

#[cfg(windows)]
mod net {
    use super::*;
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
        WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP, WINHTTP_QUERY_CONTENT_LENGTH,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };
    use std::os::windows::ffi::OsStrExt;

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn win_err(label: &str, step: &str, code: u32) -> String {
        format!("{label}失败：{step}（WinHTTP 错误 {code}）")
    }

    /// GET 到内存/文件回调；限制最大字节数、超时，并支持协作式取消。
    pub fn http_get_into(
        url: &str,
        max_bytes: u64,
        cancel: &AtomicBool,
        label: &str,
        on_progress: &mut dyn FnMut(u64, u64),
        mut on_chunk: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消下载".to_string());
        }
        let (host, port, path) = parse_https_url(url)?;
        let agent = wide("QuickLaunch-Updater/1.0");
        let method = wide("GET");
        let host_w = wide(&host);
        let path_w = wide(&path);

        let session = Handle(unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        });
        if session.0.is_null() {
            return Err(win_err(label, "无法初始化 WinHTTP", unsafe { GetLastError() }));
        }
        unsafe {
            WinHttpSetTimeouts(session.0, 10_000, 15_000, 30_000, 30_000);
        }
        let connect = Handle(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), port, 0) });
        if connect.0.is_null() {
            return Err(win_err(label, "无法连接更新服务器", unsafe { GetLastError() }));
        }
        let req = Handle(unsafe {
            WinHttpOpenRequest(
                connect.0,
                method.as_ptr(),
                path_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        });
        if req.0.is_null() {
            return Err(win_err(label, "无法创建更新请求", unsafe { GetLastError() }));
        }
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        unsafe {
            WinHttpSetOption(
                req.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                &policy as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
            let max_redirects: u32 = 5;
            WinHttpSetOption(
                req.0,
                WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
                &max_redirects as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }
        let ok = unsafe {
            WinHttpSendRequest(
                req.0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                0,
                0,
            )
        };
        if ok == 0 {
            return Err(win_err(label, "发送请求失败", unsafe { GetLastError() }));
        }
        if unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) } == 0 {
            return Err(win_err(label, "读取响应失败", unsafe { GetLastError() }));
        }

        let mut status: u32 = 0;
        let mut len: u32 = std::mem::size_of::<u32>() as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status as *mut u32 as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || status != 200 {
            return Err(format!("{label}失败：服务器返回 HTTP {status}"));
        }

        let mut total: u64 = 0;
        let mut clen: u32 = 0;
        let mut clen_len: u32 = std::mem::size_of::<u32>() as u32;
        let has_len = unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut clen as *mut u32 as *mut c_void,
                &mut clen_len,
                std::ptr::null_mut(),
            )
        } != 0;
        if has_len {
            total = clen as u64;
            if total > max_bytes {
                return Err(format!(
                    "{label}失败：文件大小 {} 超过上限 {}",
                    human_size(total),
                    human_size(max_bytes)
                ));
            }
        }

        let mut buf = vec![0u8; 64 * 1024];
        let mut done: u64 = 0;
        on_progress(0, total);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("已取消下载".to_string());
            }
            let mut read: u32 = 0;
            let ok = unsafe {
                WinHttpReadData(
                    req.0,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err(win_err(label, "下载中断", unsafe { GetLastError() }));
            }
            if read == 0 {
                break;
            }
            let chunk = &buf[..read as usize];
            done += read as u64;
            if done > max_bytes {
                return Err(format!("{label}失败：数据超过上限，已中止"));
            }
            on_chunk(chunk)?;
            on_progress(done, total);
        }
        if done == 0 {
            return Err(format!("{label}失败：服务器返回空内容"));
        }
        Ok(done)
    }
}

pub fn http_get(
    url: &str,
    max_bytes: u64,
    cancel: &AtomicBool,
    label: &str,
) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        net::http_get_into(
            url,
            max_bytes,
            cancel,
            label,
            &mut |_, _| {},
            |chunk| {
                out.extend_from_slice(chunk);
                Ok(())
            },
        )?;
        Ok(out)
    }
    #[cfg(not(windows))]
    {
        let _ = (url, max_bytes, cancel, label);
        Err("当前平台不支持在线更新".to_string())
    }
}

// ============================================================
// 三、检查更新与下载暂存
// ============================================================

pub fn fetch_manifest(cancel: &AtomicBool) -> Result<UpdateInfo, String> {
    // raw.githubusercontent.com 有 CDN 缓存；附带时间戳尽量绕开旧清单（参考 dufs-gui）。
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let url = format!("{MANIFEST_URL}?t={ts}");
    let raw = http_get(&url, MAX_MANIFEST_BYTES, cancel, "检查更新")?;
    let text = String::from_utf8(raw).map_err(|_| "更新清单不是 UTF-8 文本".to_string())?;
    parse_manifest(&text)
}

pub fn check_for_update(cancel: &AtomicBool) -> Result<CheckOutcome, String> {
    let info = fetch_manifest(cancel)?;
    let newer = is_newer(&info.version, app_version());
    Ok(CheckOutcome {
        latest_version: info.version.clone(),
        info: if newer { Some(info) } else { None },
    })
}

pub fn update_dir(app_dir: &Path) -> PathBuf {
    app_dir.join(UPDATE_DIR_NAME)
}

pub fn staged_exe_path(app_dir: &Path) -> PathBuf {
    update_dir(app_dir)
        .join(STAGING_DIR_NAME)
        .join(STAGED_EXE_NAME)
}

/// 确认程序目录可写（要原地替换 exe），返回 update 工作目录。
pub fn ensure_update_dir(app_dir: &Path) -> Result<PathBuf, String> {
    let dir = update_dir(app_dir);
    fs::create_dir_all(&dir)
        .map_err(|e| format!("程序目录不可写，无法在线更新：{e}（可点「手动下载」）"))?;
    let probe = dir.join(".write-probe");
    fs::write(&probe, b"ok")
        .map_err(|e| format!("程序目录不可写，无法在线更新：{e}（可点「手动下载」）"))?;
    let _ = fs::remove_file(&probe);
    Ok(dir)
}

/// 从已校验的 zip 中解出唯一主程序 `quicklaunch.exe`，拒绝其它文件与非法路径。
fn extract_single_exe(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("打开更新包失败：{e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("更新包不是有效的 zip：{e}"))?;
    let mut found = false;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取更新包失败：{e}"))?;
        let raw_name = entry.name().to_string();
        let name = raw_name.replace('\\', "/");
        if entry.is_dir() {
            continue;
        }
        if name.starts_with('/') || name.contains(':') {
            return Err(format!("更新包包含非法路径：{raw_name}"));
        }
        let parts: Vec<&str> = name
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        if parts.is_empty() || parts.iter().any(|p| *p == "..") {
            return Err(format!("更新包包含非法路径：{raw_name}"));
        }
        if parts.len() == 1 && parts[0].eq_ignore_ascii_case(EXE_NAME) {
            if found {
                return Err("更新包包含多个 quicklaunch.exe，已拒绝".to_string());
            }
            found = true;
            let mut out = File::create(dest).map_err(|e| format!("写入暂存程序失败：{e}"))?;
            let mut limited = entry.take(MAX_STAGED_BYTES + 1);
            let n = std::io::copy(&mut limited, &mut out)
                .map_err(|e| format!("解压更新包失败：{e}"))?;
            out.flush().map_err(|e| format!("写入暂存程序失败：{e}"))?;
            if n > MAX_STAGED_BYTES {
                return Err("更新包解压后体积异常，已拒绝".to_string());
            }
            if n < 64 * 1024 {
                return Err("更新包里的 quicklaunch.exe 体积异常".to_string());
            }
        } else {
            return Err(format!("更新包包含意外文件：{raw_name}"));
        }
    }
    if !found {
        return Err("更新包内未找到 quicklaunch.exe".to_string());
    }
    Ok(())
}

/// 下载到暂存目录、校验大小与 SHA-256、解压出可执行文件；任何一步失败都会清理残包。
pub fn download_and_stage(
    info: &UpdateInfo,
    app_dir: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, String> {
    let upd = ensure_update_dir(app_dir)?;
    let staging = upd.join(STAGING_DIR_NAME);
    let zip_path = upd.join("package.zip");
    let _ = fs::remove_dir_all(&staging);
    let _ = fs::remove_file(&zip_path);
    fs::create_dir_all(&staging).map_err(|e| format!("创建更新暂存目录失败：{e}"))?;

    let mut last_err = String::new();
    for url in &info.urls {
        if cancel.load(Ordering::Relaxed) {
            let _ = fs::remove_dir_all(&staging);
            let _ = fs::remove_file(&zip_path);
            return Err("已取消下载".to_string());
        }
        let mut file = match File::create(&zip_path) {
            Ok(f) => f,
            Err(e) => {
                last_err = format!("创建更新包文件失败：{e}");
                break;
            }
        };
        let mut hasher = Sha256::new();
        let res = http_download_file(
            url,
            info.size,
            cancel,
            &mut file,
            &mut hasher,
            progress,
        );
        drop(file);
        match res {
            Ok(()) => {
                let got = hasher.finalize();
                let hex = got
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                if hex != info.sha256 {
                    let _ = fs::remove_file(&zip_path);
                    let _ = fs::remove_dir_all(&staging);
                    return Err("SHA-256 校验失败：更新包与清单不一致，已丢弃".to_string());
                }
                last_err.clear();
                break;
            }
            Err(e) => {
                let _ = fs::remove_file(&zip_path);
                last_err = e;
            }
        }
    }
    if !last_err.is_empty() {
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_file(&zip_path);
        return Err(if last_err.starts_with("下载更新失败") {
            last_err
        } else {
            format!("下载更新失败：{last_err}")
        });
    }

    let dest = staging.join(STAGED_EXE_NAME);
    if let Err(e) = extract_single_exe(&zip_path, &dest) {
        let _ = fs::remove_file(&zip_path);
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }
    let _ = fs::remove_file(&zip_path);
    Ok(dest)
}

fn http_download_file(
    url: &str,
    expected_size: u64,
    cancel: &AtomicBool,
    file: &mut File,
    hasher: &mut Sha256,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let mut last_pct = 101u64;
        let mut cb = |done: u64, total: u64| {
            let t = if total > 0 { total } else { expected_size };
            let pct = if t > 0 { done.saturating_mul(100) / t } else { 0 };
            if pct != last_pct {
                last_pct = pct;
                progress(done, t);
            }
        };
        let res = net::http_get_into(
            url,
            expected_size,
            cancel,
            "下载更新",
            &mut cb,
            |chunk| {
                file.write_all(chunk)
                    .map_err(|e| format!("写入更新包失败：{e}"))?;
                hasher.update(chunk);
                Ok(())
            },
        );
        let done = res?;
        if done != expected_size {
            return Err(format!(
                "下载不完整：{}/{} 字节",
                done, expected_size
            ));
        }
        let _ = progress(done, expected_size);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (url, expected_size, cancel, file, hasher, progress);
        Err("当前平台不支持在线更新".to_string())
    }
}

// ============================================================
// 四、替换助手：等待退出 → 备份 → 替换 → 启动握手 → 失败回滚
// ============================================================

fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 64
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn log_apply(update_dir: &Path, message: &str) {
    let _ = fs::create_dir_all(update_dir);
    let line = format!("[{}] {message}\n", now_secs());
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(update_dir.join(APPLY_LOG_NAME))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

pub fn make_token(pid: u32) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{pid:x}{nanos:x}")
}

/// 写新版本启动握手标记；只有合法 token 才写，避免路径穿越。
pub fn write_ready_marker(token: &str) -> Result<(), String> {
    if !valid_token(token) {
        return Err("非法的更新握手标记".to_string());
    }
    let exe = std::env::current_exe().map_err(|e| format!("读取当前程序路径失败：{e}"))?;
    let app_dir = exe
        .parent()
        .ok_or_else(|| "读取当前程序目录失败".to_string())?;
    let upd = update_dir(app_dir);
    fs::create_dir_all(&upd).map_err(|e| format!("创建更新目录失败：{e}"))?;
    let tmp = upd.join(format!("ready-{token}.tmp"));
    let path = upd.join(format!("ready-{token}.txt"));
    fs::write(
        &tmp,
        format!("version={}\npid={}\n", app_version(), std::process::id()),
    )
    .map_err(|e| format!("写就绪标记失败：{e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("写就绪标记失败：{e}"))
}

/// 把当前 exe 复制成独立助手（`update/apply-<pid>.exe`），由它在本进程退出后替换文件。
pub fn prepare_apply_helper(app_dir: &Path, pid: u32) -> Result<PathBuf, String> {
    let upd = ensure_update_dir(app_dir)?;
    let cur = std::env::current_exe().map_err(|e| format!("读取当前程序路径失败：{e}"))?;
    let dest = upd.join(format!("apply-{pid}.exe"));
    let _ = fs::remove_file(&dest);
    fs::copy(&cur, &dest).map_err(|e| format!("准备更新助手失败：{e}"))?;
    Ok(dest)
}

pub fn spawn_apply_helper(
    helper: &Path,
    pid: u32,
    target: &Path,
    staged: &Path,
    token: &str,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = Command::new(helper);
        cmd.arg("--apply-update")
            .arg("--pid")
            .arg(pid.to_string())
            .arg("--target")
            .arg(target)
            .arg("--staged")
            .arg(staged)
            .arg("--token")
            .arg(token)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = target.parent() {
            cmd.current_dir(dir);
        }
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|e| format!("启动更新助手失败：{e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (helper, pid, target, staged, token);
        Err("当前平台不支持在线更新".to_string())
    }
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// `--apply-update` 入口：只做更新助手工作，不进入启动器主流程。
pub fn run_apply_helper_cli(args: &[String]) -> Result<(), String> {
    let pid: u32 = arg_value(args, "--pid")
        .ok_or_else(|| "更新助手缺少 --pid".to_string())?
        .parse()
        .map_err(|_| "更新助手 --pid 不合法".to_string())?;
    let target = PathBuf::from(
        arg_value(args, "--target").ok_or_else(|| "更新助手缺少 --target".to_string())?,
    );
    let staged = PathBuf::from(
        arg_value(args, "--staged").ok_or_else(|| "更新助手缺少 --staged".to_string())?,
    );
    let token = arg_value(args, "--token").ok_or_else(|| "更新助手缺少 --token".to_string())?;
    if !valid_token(&token) {
        return Err("更新助手 --token 不合法".to_string());
    }
    let Some(app_dir) = target.parent().map(Path::to_path_buf) else {
        return Err("更新助手目标路径不合法".to_string());
    };
    let upd = update_dir(&app_dir);
    let res = apply_update_inner(pid, &target, &staged, &token, &app_dir, &upd);
    if let Err(e) = &res {
        log_apply(&upd, &format!("更新失败：{e}"));
    }
    res
}

#[cfg(windows)]
fn wait_for_process_exit(pid: u32, timeout_ms: u32) -> Result<(), String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if h.is_null() {
            // 进程可能已经退出；交给后续文件替换重试兜底。
            return Ok(());
        }
        let r = WaitForSingleObject(h, timeout_ms);
        CloseHandle(h);
        if r != 0 {
            return Err(format!("旧进程 {pid} 未在 {} 秒内退出", timeout_ms / 1000));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn wait_for_process_exit(_pid: u32, _timeout_ms: u32) -> Result<(), String> {
    Err("当前平台不支持在线更新".to_string())
}

fn rename_with_retry(from: &Path, to: &Path, attempts: u32) -> std::io::Result<()> {
    let mut last = None;
    for i in 0..attempts.max(1) {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                if i + 1 < attempts {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

/// 替换后任一失败分支统一回滚：恢复 quicklaunch.exe.old 到目标路径，并重新启动旧版。
/// 只要旧版已备份，就必须走这里，避免出现“旧版恢复了但程序没启动”的半回滚状态。
fn rollback_restore_and_restart(
    upd: &Path,
    target: &Path,
    backup: &Path,
    app_dir: &Path,
) -> Result<(), String> {
    let _ = fs::remove_file(target);
    rename_with_retry(backup, target, 40)
        .map_err(|e| format!("回滚旧程序失败：{e}；请手动下载覆盖"))?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = Command::new(target);
        cmd.current_dir(app_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        match cmd.spawn() {
            Ok(_) => log_apply(upd, "已恢复旧版本并重新启动"),
            Err(e) => log_apply(upd, &format!("已恢复旧版本，但重新启动失败：{e}")),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (upd, app_dir);
    }
    Ok(())
}

fn apply_update_inner(
    old_pid: u32,
    target: &Path,
    staged: &Path,
    token: &str,
    app_dir: &Path,
    upd: &Path,
) -> Result<(), String> {
    log_apply(upd, &format!("开始更新：等待旧进程 {old_pid} 退出"));
    wait_for_process_exit(old_pid, 30_000)?;
    if !staged.is_file() {
        return Err("暂存的更新程序不存在，请重新下载".to_string());
    }
    if !target.is_file() {
        return Err("目标程序不存在".to_string());
    }
    let backup = upd.join(BACKUP_EXE_NAME);
    let ready = upd.join(format!("ready-{token}.txt"));
    let _ = fs::remove_file(&ready);
    if backup.exists() {
        fs::remove_file(&backup).map_err(|e| format!("清理旧备份失败：{e}"))?;
    }
    log_apply(upd, "备份旧版本并替换主程序");
    rename_with_retry(target, &backup, 40)
        .map_err(|e| format!("备份旧程序失败：{e}"))?;
    if let Err(e) = rename_with_retry(staged, target, 40) {
        return match rollback_restore_and_restart(upd, target, &backup, app_dir) {
            Ok(()) => Err(format!("替换主程序失败，已回滚旧版本并重启：{e}")),
            Err(rb) => Err(format!("替换主程序失败：{e}；{rb}")),
        };
    }
    log_apply(upd, "启动新版本并等待就绪握手");

    #[cfg(windows)]
    let mut child = {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = Command::new(target);
        cmd.arg("--update-ready")
            .arg(token)
            .current_dir(app_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                return match rollback_restore_and_restart(upd, target, &backup, app_dir) {
                    Ok(()) => Err(format!("启动新版本失败，已回滚旧版本并重启：{e}")),
                    Err(rb) => Err(format!("启动新版本失败：{e}；{rb}")),
                };
            }
        }
    };
    #[cfg(not(windows))]
    let mut child = {
        let _ = (target, app_dir);
        return Err("当前平台不支持在线更新".to_string());
    };

    // 新版本要完成配置/状态加载、主窗口创建与热键注册后才写握手；放宽等待以覆盖
    // 首次全量扫描快捷方式等冷启动耗时，避免误回滚正在正常启动的新版。
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut ready_ok = false;
    while Instant::now() < deadline {
        if ready.exists() {
            ready_ok = true;
            break;
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(_) => {}
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if ready.exists() {
        ready_ok = true;
    }
    if ready_ok {
        let content = fs::read_to_string(&ready).unwrap_or_default();
        let version = content
            .lines()
            .find_map(|l| l.strip_prefix("version="))
            .unwrap_or("unknown");
        log_apply(upd, &format!("更新完成：新版本已启动（version={version}）"));
        let _ = fs::remove_file(&backup);
        let _ = fs::remove_file(&ready);
        return Ok(());
    }

    // 握手失败：结束刚启动的新版，恢复旧 exe，并重新拉起旧版。
    let _ = child.kill();
    let _ = child.wait();
    log_apply(upd, "新版本未在 60 秒内就绪，开始回滚");
    rollback_restore_and_restart(upd, target, &backup, app_dir)?;
    Err("新版本启动后未就绪，已自动回滚并重启旧版本".to_string())
}

// ============================================================
// 五、启动清理与 CLI
// ============================================================

/// 启动清理时需要删除的更新临时文件：助手副本、旧版启动握手标记（含未完成 tmp）。
fn is_stale_update_file(name: &str) -> bool {
    (name.starts_with("apply-") && name.ends_with(".exe"))
        || (name.starts_with("ready-") && (name.ends_with(".txt") || name.ends_with(".tmp")))
}

/// 正常启动时清理上次更新留下的暂存目录、残包、备份、助手与握手文件（正在运行的助手删不掉则跳过）。
pub fn cleanup_update_artifacts() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(app_dir) = exe.parent() else {
        return;
    };
    let upd = update_dir(app_dir);
    if !upd.is_dir() {
        return;
    }
    let _ = fs::remove_dir_all(upd.join(STAGING_DIR_NAME));
    let _ = fs::remove_file(upd.join("package.zip"));
    let _ = fs::remove_file(upd.join(BACKUP_EXE_NAME));
    if let Ok(entries) = fs::read_dir(&upd) {
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if is_stale_update_file(&name) {
                let _ = fs::remove_file(ent.path());
            }
        }
    }
}

fn cli_print(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}");
}

fn cli_eprint(line: &str) {
    let mut err = std::io::stderr();
    let _ = writeln!(err, "{line}");
}

#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{
        AttachConsole, ATTACH_PARENT_PROCESS,
    };
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_parent_console() {}

/// `--check-update`：0 已是最新，3 发现新版，1 检查失败。
pub fn cli_check_update() -> i32 {
    attach_parent_console();
    let cancel = AtomicBool::new(false);
    match check_for_update(&cancel) {
        Ok(out) => {
            if let Some(info) = out.info {
                cli_print(&format!(
                    "发现新版本 v{}（当前 v{}）",
                    info.version,
                    app_version()
                ));
                cli_print(&format!(
                    "大小 {} · 发布于 {}",
                    human_size(info.size),
                    format_pub_date(&info.pub_date)
                ));
                cli_print(&format!("下载地址：{}", info.url));
                3
            } else {
                cli_print(&format!("当前已是最新版本 v{}", app_version()));
                0
            }
        }
        Err(e) => {
            let msg = if e.starts_with("检查更新失败") {
                e
            } else {
                format!("检查更新失败：{e}")
            };
            cli_eprint(&msg);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_manifest() -> String {
        format!(
            r#"{{
  "schema": 2,
  "app": "quicklaunch",
  "version": "v0.3.1",
  "notes": "修复若干问题",
  "pub_date": "2026-12-30T12:00:00Z",
  "platforms": {{
    "windows-x86_64": {{
      "variant": "onefile-zip",
      "url": "https://github.com/Simiely/quicklaunch/releases/download/v0.3.1/QuickLaunch-0.3.1-win-x64.zip",
      "size": 2400000,
      "sha256": "{}",
      "mirrors": ["https://ghproxy.net/https://github.com/Simiely/quicklaunch/releases/download/v0.3.1/QuickLaunch-0.3.1-win-x64.zip", "http://insecure.example/a.zip"]
    }}
  }}
}}"#,
            "a".repeat(64)
        )
    }

    #[test]
    fn version_compare_numeric_segments() {
        assert_eq!(version_parts("v1.2.3"), Some(vec![1, 2, 3]));
        assert_eq!(version_parts("0.10"), Some(vec![0, 10]));
        assert_eq!(version_parts("0.3.1-beta"), None);
        assert_eq!(version_parts(""), None);
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v0.3.1", "0.3.0"));
        assert!(!is_newer("0.3.0", "0.3"));
        assert!(!is_newer("bad", "0.3.0"));
    }

    #[test]
    fn manifest_accepts_schema2_https_and_filters_mirrors() {
        let info = parse_manifest(&valid_manifest()).unwrap();
        assert_eq!(info.version, "0.3.1");
        assert_eq!(info.size, 2_400_000);
        assert_eq!(info.sha256, "a".repeat(64));
        assert_eq!(info.urls.len(), 2);
        assert!(info.urls[1].starts_with("https://ghproxy.net/"));
        assert_eq!(format_pub_date(&info.pub_date), "2026-12-30 12:00 UTC");
        assert_eq!(human_size(2_400_000), "2.3 MB");
    }

    #[test]
    fn manifest_rejects_bad_inputs() {
        assert!(parse_manifest("not json").is_err());
        assert!(parse_manifest(&valid_manifest().replace("\"schema\": 2", "\"schema\": 3")).is_err());
        assert!(parse_manifest(&valid_manifest().replace("https://github.com/", "http://github.com/")).is_err());
        assert!(parse_manifest(&valid_manifest().replace("\"sha256\": \"aaaa", "\"sha256\": \"zzzz")).is_err());
        assert!(parse_manifest(&valid_manifest().replace("\"size\": 2400000", "\"size\": 0")).is_err());
        assert!(parse_manifest(&valid_manifest().replace("\"quicklaunch\"", "\"other\"")).is_err());
        // schema 2 不再回退到 assets.first()：只有其它平台资产时必须拒绝。
        let wrong_platform = valid_manifest().replace("\"windows-x86_64\"", "\"macos-arm64\"");
        assert!(parse_manifest(&wrong_platform).is_err());
    }

    #[test]
    fn clip_notes_respects_char_boundary() {
        assert_eq!(clip_notes("一二三四五", 3), "一二三…");
        assert_eq!(clip_notes("abc", 5), "abc");
    }

    #[test]
    fn cleanup_matches_only_owned_temp_files() {
        assert!(is_stale_update_file("apply-1234.exe"));
        assert!(is_stale_update_file("ready-abc123.txt"));
        assert!(is_stale_update_file("ready-abc123.tmp"));
        assert!(!is_stale_update_file("apply.log"));
        assert!(!is_stale_update_file("quicklaunch.exe.old"));
        assert!(!is_stale_update_file("ready-note.md"));
        assert!(!is_stale_update_file("user-state.json"));
    }

    #[test]
    fn https_url_parser_rejects_unsafe_forms() {
        assert_eq!(
            parse_https_url("https://example.com/a/b.zip?x=1").unwrap(),
            ("example.com".to_string(), 443, "/a/b.zip?x=1".to_string())
        );
        assert!(parse_https_url("http://example.com/a").is_err());
        assert!(parse_https_url("https://user@example.com/a").is_err());
        assert!(parse_https_url("https://[::1]/a").is_err());
        assert!(parse_https_url("https://example.com/a b").is_err());
    }

    fn write_test_zip(path: &Path, files: &[(&str, &[u8])]) {
        use zip::write::SimpleFileOptions;
        let f = File::create(path).unwrap();
        let mut w = zip::ZipWriter::new(f);
        let opts = SimpleFileOptions::default();
        for (name, data) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn extract_zip_requires_exactly_root_exe() {
        let dir = std::env::temp_dir().join(format!(
            "ql-updater-test-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("quicklaunch.exe.new");
        let body = vec![0x5Au8; 70_000];

        let good = dir.join("good.zip");
        write_test_zip(&good, &[("quicklaunch.exe", &body)]);
        extract_single_exe(&good, &exe).unwrap();
        assert_eq!(fs::metadata(&exe).unwrap().len(), body.len() as u64);

        let extra = dir.join("extra.zip");
        write_test_zip(&extra, &[("quicklaunch.exe", &body), ("other.txt", b"x")]);
        assert!(extract_single_exe(&extra, &exe).is_err());

        let nested = dir.join("nested.zip");
        write_test_zip(&nested, &[("sub/quicklaunch.exe", &body)]);
        assert!(extract_single_exe(&nested, &exe).is_err());

        let traversal = dir.join("traversal.zip");
        write_test_zip(&traversal, &[("../quicklaunch.exe", &body)]);
        assert!(extract_single_exe(&traversal, &exe).is_err());

        let small = dir.join("small.zip");
        write_test_zip(&small, &[("quicklaunch.exe", b"tiny")]);
        assert!(extract_single_exe(&small, &exe).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_restores_old_exe_and_removes_backup() {
        let dir = std::env::temp_dir().join(format!(
            "ql-rollback-test-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("quicklaunch.exe");
        let backup = dir.join("quicklaunch.exe.old");
        fs::write(&target, b"broken-new").unwrap();
        fs::write(&backup, b"good-old").unwrap();
        rollback_restore_and_restart(&dir, &target, &backup, &dir).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"good-old");
        assert!(!backup.exists(), "回滚后旧备份应已移回目标路径");
        let log = fs::read_to_string(dir.join("apply.log")).unwrap_or_default();
        assert!(log.contains("已恢复旧版本"), "回滚应写入 apply.log：{log}");
        let _ = fs::remove_dir_all(&dir);
    }
}
