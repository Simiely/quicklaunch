//! 平台隔离层：所有 Win32 调用封在此处，`core` / `provider` / `ui` 不直接接触系统 API。
//!
//! 更换 UI 框架、调整热键或托盘逻辑时，核心查询管道不受影响（可逆性 + 正交性）。

#[cfg(windows)]
use crate::core::Catalog;
#[cfg(not(windows))]
use crate::core::{Catalog, Fact};
#[cfg(not(windows))]
use std::path::PathBuf;

#[cfg(windows)]
pub mod everything;
#[cfg(windows)]
pub mod win;
#[cfg(windows)]
pub mod winres;
#[cfg(windows)]
pub use win::scan_shortcuts;

#[cfg(windows)]
use crate::config::{clamp_max_results, GlassMode, SearchConfig};

#[cfg(windows)]
pub fn run(
    catalog: Catalog,
    search: &SearchConfig,
    modifiers: &[String],
    key: &str,
    show_details: bool,
    show_preview: bool,
    glass: GlassMode,
    start_with_windows: bool,
    update_ready_token: Option<&str>,
) -> Result<(), String> {
    // 本地管理网页随主进程启动；端口冲突时自动顺延，失败不影响启动器本体。
    let _ = crate::web::ensure_started();
    // 启动时预热静态检索索引（约 1ms 量级），避免第一次按键才触发构建。
    catalog.warm_search_index();
    let app = win::App {
        catalog,
        usage: crate::usage::UsageStore::load(),
        max_results: clamp_max_results(search.max_results),
        file_backend: search.file_backend,
        file_sort: search.file_sort,
        everything_path: search.everything_path.clone(),
        arke_path: search.arke_path.clone(),
        auto_start_arke: search.auto_start_arke,
        auto_start_everything: search.auto_start_everything,
        include_network_drives: search.include_network_drives,
        excluded_paths: search.excluded_paths.clone(),
        show_details,
        show_preview,
        glass,
        results: Vec::new(),
        hwnd: std::ptr::null_mut(),
        edit: std::ptr::null_mut(),
        placeholder: std::ptr::null_mut(),
        placeholder_orig_proc: 0,
        edit_orig_proc: 0,
        dpi: 96,
        list_rows: Vec::new(),
        row_icon_keys: Vec::new(),
        empty_hint_text: String::new(),
        selected_index: 0,
        top_index: 0,
        wheel_accum: 0,
        wheel_timer_active: false,
        app_icon: None,
        icons: Vec::new(),
        icon_store: win::IconStore::new(),
        icon_gen: 0,
        theme: None,
        tray_added: false,
        prev_empty: false,
        ime_composing: false,
        caret_blink_on: true,
        caret_timer_active: false,
        caret_last_activity: None,
        pinned: false,
        search_mode: win::SearchMode::Normal,
        file_expected: 0,
        file_seq: 0,
        file_gen: 0,
        file_retry_left: 0,
        file_autostart_attempted: false,
        file_search_pending_since: None,
        file_search_last_input: None,
        preview_enabled: show_preview,
        panel_width: 308.0,
        preview_seq: 0,
        preview_path: String::new(),
        preview_title: String::new(),
        preview_meta: String::new(),
        preview_content: win::PreviewContent::None,
        copy_feedback_until: None,
    };
    win::run(app, modifiers, key, start_with_windows, update_ready_token)
}

#[cfg(not(windows))]
pub fn scan_shortcuts(_roots: &[PathBuf], _start_menu: bool, _desktop: bool) -> Vec<Fact> {
    Vec::new()
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn launch(_target: &str, _kind: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn run(
    _catalog: Catalog,
    _search: &SearchConfig,
    _modifiers: &[String],
    _key: &str,
) -> Result<(), String> {
    Ok(())
}
