//! quicklaunch 入口：组装 Catalog、注入各来源事实、持久化，再进入查询循环。
//!
//! 路由：输入 → core 查询管道 → Catalog 快照 → UI 渲染；启动动作委托 platform。
//! Windows 下进入平台消息循环；非 Windows 环境运行 CLI 查询壳用于核心逻辑验证。

// Release 且 Windows 时不弹出控制台窗口（窗口由热键唤出）；错误改走 MessageBox 呈现。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![recursion_limit = "256"]

mod config;
mod core;
mod mcp;
mod platform;
mod provider;
mod repository;
mod ui;
mod updater;
mod usage;
mod web;

use core::provider::collect_all;
use core::SourceProvider;
#[cfg(not(windows))]
use core::Catalog;
use provider::ShortcutProvider;
use repository::Repository;
use std::path::PathBuf;

#[cfg(not(windows))]
use ui::{Render, TextList};
#[cfg(not(windows))]
use std::io::{self, BufRead};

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
    let args: Vec<String> = std::env::args().collect();
    // 更新助手：独立副本在旧进程退出后替换 exe 并启动新版，不进入启动器主流程。
    if args.get(1).map(String::as_str) == Some("--apply-update") {
        return updater::run_apply_helper_cli(&args);
    }
    // 配置同步标准 v1 清单：安装根目录与 exe 同级；旧版升级后首次启动自动补齐。
    config::ensure_config_sync_manifest();
    // 新版启动握手：读取 token，真正写就绪标记要等主窗口与热键初始化成功之后；
    // 仅“进程能启动”不算就绪，避免新版本初始化失败后仍被助手误判成功并删除备份。
    let update_ready_token = args
        .iter()
        .position(|a| a == "--update-ready")
        .and_then(|pos| args.get(pos + 1))
        .cloned();
    if args.get(1).map(String::as_str) == Some("--check-update") {
        std::process::exit(updater::cli_check_update());
    }
    // `quicklaunch mcp` 进入标准 MCP stdio 服务；其余参数走启动器本体。
    if args.get(1).map(String::as_str) == Some("mcp") {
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
    // 只有真正接管的单实例才清理上次更新的残留；重复启动/`--update-ready` 新版不得
    // 删除另一实例正在使用的暂存包、备份或就绪标记。
    if update_ready_token.is_none() {
        updater::cleanup_update_artifacts();
    }

    std::fs::create_dir_all(config::config_dir())
        .map_err(|e| format!("创建配置目录失败: {e}"))?;
    std::fs::create_dir_all(config::secrets_dir())
        .map_err(|e| format!("创建凭据目录失败: {e}"))?;

    let repo = Repository::from_data_dir();
    // 首次启动自动从旧版 exe 同目录的 state.json 或 config.toml / urls.json / catalog.json
    // 迁移到 %LOCALAPPDATA%\quicklaunch；文件损坏会明确报错并保留原文件，不空数据覆盖。
    let initial = repo.load()?;
    let cfg = &initial.config;
    let roots: Vec<PathBuf> = cfg.scan.extra_folders.iter().map(PathBuf::from).collect();

    // 所有状态修改统一走 Repository 事务：扫描结果整体对账，urls 作为网址唯一来源，
    // 写入成功后统一发 reload 通知。扫描放在事务锁外，避免扫描期间阻塞 MCP/外部工具。
    // 对账无变化时不写盘、不发 reload，并直接使用事务回传的状态，避免重复读取。
    let facts = {
        let shortcuts = ShortcutProvider {
            roots: roots.clone(),
            start_menu: cfg.scan.start_menu,
            desktop: cfg.scan.desktop,
        };
        collect_all(&[Box::new(shortcuts) as Box<dyn SourceProvider>])
    };
    let (_, state) = repo.update_ex(|state| {
        let mut changed = state.reconcile_shortcuts(facts);
        changed |= state.reconcile_urls();
        Ok(((), changed))
    })?;
    let cfg = state.config;

    #[cfg(windows)]
    {
        return platform::run(
            state.catalog,
            &cfg.search,
            &cfg.hotkey.modifiers,
            &cfg.hotkey.key,
            cfg.ui.show_details,
            cfg.ui.show_preview,
            cfg.appearance.glass,
            cfg.startup.with_windows,
            update_ready_token.as_deref(),
        );
    }

    #[cfg(not(windows))]
    {
        let catalog: Catalog = state.catalog;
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