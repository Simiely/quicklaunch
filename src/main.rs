//! quicklaunch 入口：组装 Catalog、注入各来源事实、持久化，再进入查询循环。
//!
//! 路由：输入 → core 查询管道 → Catalog 快照 → UI 渲染；启动动作委托 platform。
//! Windows 下进入平台消息循环；非 Windows 环境运行 CLI 查询壳用于核心逻辑验证。

// Release 且 Windows 时不弹出控制台窗口（窗口由热键唤出）；错误改走 MessageBox 呈现。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config;
mod core;
mod mcp;
mod platform;
mod provider;
mod storage;
mod ui;
mod web;

use config::{data_dir, Config};
use core::provider::collect_all;
use core::{Annotation, Catalog, ItemId, SourceProvider};
use provider::{ArkeProvider, EverythingProvider, ShortcutProvider, UrlEntry, UrlProvider};
use storage::CatalogStore;

#[cfg(not(windows))]
use ui::{Render, TextList};
#[cfg(not(windows))]
use std::io::{self, BufRead};
use std::path::PathBuf;

fn load_urls(path: &PathBuf) -> Vec<UrlEntry> {
    if !path.exists() {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<UrlEntry>>(&text).unwrap_or_default()
}

/// 把错误显示给用户：Windows GUI 子系统下没有控制台，走 MessageBox；其余写 stderr。
fn report_error(message: &str) {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        let wide = |s: &str| -> Vec<u16> {
            OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
        };
        let text = wide(message);
        let title = wide("quicklaunch");
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                windows_sys::Win32::UI::WindowsAndMessaging::MB_OK
                    | windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
            );
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("Error: {message}");
    }
}

fn run_main() -> Result<(), String> {
    // `quicklaunch mcp` 进入标准 MCP stdio 服务；其余参数走启动器本体。
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        return mcp::serve();
    }

    // 单实例：启动器常驻托盘，重复启动会产生两个托盘图标、两套热键钩子并互相抢焦点，
    // 因此已有实例时直接静默退出（互斥体句柄不关闭，随进程退出由系统释放）。
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        let name: Vec<u16> = OsStr::new("Local\\QuickLaunchSingleInstance")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let h = windows_sys::Win32::System::Threading::CreateMutexW(
                std::ptr::null(),
                0,
                name.as_ptr(),
            );
            if !h.is_null()
                && windows_sys::Win32::Foundation::GetLastError() == 183
            {
                return Ok(());
            }
        }
    }

    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建数据目录失败: {e}"))?;

    let cfg_path = dir.join("config.toml");
    let cfg = if cfg_path.exists() {
        Config::load(&cfg_path)
            .map_err(|e| format!("{e}（配置文件：{}）", cfg_path.display()))?
    } else {
        let cfg = Config::default();
        cfg.save(&cfg_path)
            .map_err(|e| format!("初始化配置文件失败（{}）：{e}", cfg_path.display()))?;
        cfg
    };

    let store = CatalogStore::new(dir.join("catalog.json"));
    let mut catalog: Catalog = store.load()?;

    let roots: Vec<PathBuf> = cfg.scan.extra_folders.iter().map(PathBuf::from).collect();
    let url_entries = load_urls(&dir.join(&cfg.scan.url_file));

    let shortcuts = ShortcutProvider {
        roots,
        start_menu: cfg.scan.start_menu,
        desktop: cfg.scan.desktop,
    };
    let urls = UrlProvider {
        entries: url_entries.clone(),
    };
    let everything = EverythingProvider;
    let arke = ArkeProvider;

    let providers: Vec<Box<dyn SourceProvider>> = vec![
        Box::new(shortcuts),
        Box::new(urls),
        Box::new(everything),
        Box::new(arke),
    ];

    let facts = collect_all(&providers);
    catalog.upsert_facts(facts);

    // 网址条目注解（标签 / 备注）写入 Catalog 注解层；事实本身不被改写。
    // 仅在新条目（注解仍为默认值）时用 urls.json 初始化，避免每次启动覆盖
    // 用户 / MCP 写入的显示名、分组、收藏、隐藏、排序等注解。
    for entry in &url_entries {
        let id = ItemId::new("url", &entry.url);
        let untouched = catalog
            .annotation(&id)
            .map(|a| *a == Annotation::default())
            .unwrap_or(false);
        if untouched {
            catalog.set_annotation(
                &id,
                Annotation {
                    display_name: None,
                    tags: entry.tags.clone(),
                    note: entry.note.clone(),
                    ..Default::default()
                },
            );
        }
    }

    store.save(&catalog)?;

    #[cfg(windows)]
    {
        return platform::run(
            catalog,
            &cfg.search,
            &cfg.hotkey.modifiers,
            &cfg.hotkey.key,
            cfg.ui.show_details,
            cfg.ui.show_preview,
            cfg.appearance.glass,
        );
    }

    #[cfg(not(windows))]
    {
        let list = TextList;
        println!("条目数: {}", catalog.len());
        println!("输入关键词回车检索（Ctrl+C 退出）：");

        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let query = line.map_err(|e| format!("读取输入失败: {e}"))?;
            let results = catalog.search(&query);
            let limited: Vec<_> = results.into_iter().take(cfg.search.max_results).collect();
            list.render(&limited);
        }
        Ok(())
    }
}

fn main() {
    if let Err(e) = run_main() {
        report_error(&e);
        std::process::exit(1);
    }
}