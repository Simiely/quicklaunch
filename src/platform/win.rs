//! Windows 实现：目录扫描、热键、弹出窗口（搜索框 + 结果列表）、目标启动、消息循环。
//!
//! 常驻设计：热键由系统投递到线程消息队列，空闲零 CPU；不创建浏览器内核进程。
//! 窗口为无标题栏的悬浮搜索框（顶部居中），ESC / 点击外部隐藏。
//! 本文件仅在 `cfg(windows)` 下编译；非 Windows 环境由 `platform/mod.rs` 的空桩替代。

#![cfg(windows)]

use crate::core::query::{self, ScoredItem};
use crate::core::{Annotation, Catalog, EntryKind, Fact, Item, ItemId};
use crate::provider::shortcuts::make_fact;
use crate::provider::UrlEntry;
use crate::config::{
    clamp_max_results, parse_glass_tint, AgentConfig, AppearanceConfig, Config, FileBackend,
    FileSort, GlassMode, HotkeyConfig, ScanConfig, SearchConfig, StartupConfig, UiConfig,
    DEFAULT_GLASS_TINT, MAX_RESULTS_LIMIT,
};
use crate::repository::{AppState, Repository};
use crate::updater::{self, UpdateInfo};
use crate::usage::{unix_now, UsageStore};
use crate::platform::everything;
use crate::web;
use crate::platform::winres::{
    ComApartment, OwnedBitmap, OwnedBrush, OwnedFont, OwnedIcon, OwnedMemDc,
    OwnedModule, OwnedPen,
};
use std::ffi::OsStr;
use std::mem::zeroed;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Instant, SystemTime};

use std::collections::{HashMap, HashSet, VecDeque};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{BOOL, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::Graphics::Dwm::{
    DwmEnableBlurBehindWindow, DwmSetWindowAttribute, DWM_BLURBEHIND, DWM_BB_BLURREGION,
    DWM_BB_ENABLE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, AlphaBlend, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen, CreateRectRgn, CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, FillRgn, GetStockObject, GetObjectW, LOGPEN,
    GetDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, BLENDFUNCTION, RGBQUAD, AC_SRC_ALPHA, AC_SRC_OVER,
    GetMonitorInfoW, GetTextExtentPoint32W, GetTextMetricsW, TEXTMETRICW, InvalidateRect, LineTo, MonitorFromPoint, MonitorFromWindow, MoveToEx, RoundRect, ScreenToClient, ClientToScreen, StretchBlt, SRCCOPY,
    ValidateRect, SetWindowRgn,
    IntersectClipRect, RestoreDC, SaveDC, SelectClipRgn, SelectObject, SetViewportOrgEx, UpdateWindow,
    SetBkColor, PS_SOLID,
    SetBkMode, SetTextColor, ANTIALIASED_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DT_CALCRECT, DT_CENTER, DT_TOP, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
    FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData, COPYDATASTRUCT,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
const CF_DIB_FORMAT: u16 = 8;
const CF_UNICODETEXT_FORMAT: u16 = 13;
const DRIVE_REMOTE_TYPE: u32 = 4;
extern "system" {
    fn GlobalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
}
// 当前 windows-sys 未启用 RedrawWindow 所在 feature，直接声明（user32）。
const RDW_INVALIDATE: u32 = 0x0001;
const RDW_ERASE: u32 = 0x0004;
const RDW_ALLCHILDREN: u32 = 0x0080;
const RDW_UPDATENOW: u32 = 0x0100;
#[link(name = "user32")]
extern "system" {
    fn RedrawWindow(hwnd: HWND, lprc: *const RECT, hrgn: *mut std::ffi::c_void, flags: u32) -> BOOL;
}
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
    SetProcessWorkingSetSize,
};
use windows_sys::Win32::UI::Controls::{
    BeginBufferedPaint, BP_PAINTPARAMS, BPBF_TOPDOWNDIB, BPPF_ERASE, BPPF_NOCLIP,
    BufferedPaintClear, BufferedPaintInit, BufferedPaintUnInit, DRAWITEMSTRUCT,
    EndBufferedPaint, GetBufferedPaintBits, ODS_SELECTED, SetWindowTheme,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, GetAsyncKeyState, GetFocus, RegisterHotKey, SetFocus, TrackMouseEvent, TRACKMOUSEEVENT, TME_LEAVE,
    UnregisterHotKey, KEYEVENTF_KEYUP, ReleaseCapture, SetCapture,
    MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LMENU, VK_LWIN,
    VK_LCONTROL, VK_LSHIFT, VK_MENU, VK_RCONTROL, VK_RSHIFT,
    VK_RETURN, VK_RMENU, VK_RWIN, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, SHGetFileInfoW, SHGetFolderPathW, SHBrowseForFolderW,
    SHGetPathFromIDListW, SHGetImageList, BROWSEINFOW, CSIDL_COMMON_DESKTOPDIRECTORY,
    CSIDL_COMMON_PROGRAMS, CSIDL_DESKTOP, CSIDL_PROGRAMS, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
    NIM_DELETE, NOTIFYICONDATAW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON,
    SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES, SHIL_EXTRALARGE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CallNextHookEx, CallWindowProcW, CopyIcon, DestroyIcon, CreateIconFromResourceEx,
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, DrawIconEx,
    GetCaretBlinkTime, GetCaretPos, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HideCaret,
    GetWindowThreadProcessId, IsWindowVisible, LoadIconW, DI_NORMAL, HICON, MessageBoxW, MB_OK,
    MB_ICONERROR, MB_YESNO, MB_ICONQUESTION, IDYES, HTCAPTION, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDI_APPLICATION,
    MINMAXINFO, SM_CXSMICON, WM_APP, WM_CANCELMODE, WM_CONTEXTMENU, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_NCHITTEST, WM_RBUTTONUP, SendMessageTimeoutW,
    SMTO_ABORTIFHUNG, WM_COPYDATA, EnumWindows, GetClassNameW, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW,
    GetWindowRect, RegisterWindowMessageW, KBDLLHOOKSTRUCT, LB_ADDSTRING, LB_GETCURSEL, LB_GETTEXT,
    LB_GETTEXTLEN, LB_SETCURSEL, LB_SETITEMHEIGHT, LB_DELETESTRING, LB_INSERTSTRING, WM_MOUSEWHEEL,
    LBN_SELCHANGE, LBS_HASSTRINGS, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY, LBS_OWNERDRAWFIXED,
    LoadCursorW, MoveWindow, PostMessageW, PostQuitMessage, PostThreadMessageW, RegisterClassExW,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    SetWindowsHookExW, ShowWindow, SystemParametersInfoW, UnhookWindowsHookEx, UnregisterClassW,
    EN_CHANGE, ES_AUTOHSCROLL, WS_VSCROLL, SetTimer, KillTimer, WM_TIMER, GWLP_USERDATA,
    GWLP_WNDPROC, HHOOK, GWL_EXSTYLE, WS_EX_LAYERED, WM_SETCURSOR, WM_CAPTURECHANGED, WM_MOUSEMOVE,
    IDC_SIZEWE, SetCursor, HWND_TOPMOST, IDC_ARROW, LockSetForegroundWindow, LSFW_UNLOCK, MSG,
    SPI_GETFOREGROUNDLOCKTIMEOUT, SPI_SETFOREGROUNDLOCKTIMEOUT, SPIF_SENDCHANGE, SPI_GETWORKAREA,
    SPI_GETCARETTIMEOUT, SwitchToThisWindow, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, WA_INACTIVE,
    WH_KEYBOARD_LL, WM_ACTIVATE, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_HOTKEY, TranslateMessage, WM_KEYDOWN, WM_KEYUP,
    WM_PAINT, WM_QUIT, WM_SETFONT, WM_SIZE, WM_ERASEBKGND, WM_SETFOCUS, WM_KILLFOCUS,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_IME_STARTCOMPOSITION, WM_IME_ENDCOMPOSITION, WNDCLASSEXW,
    WS_CHILD, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

// 静态控件样式（windows-sys 放在 SystemServices，未启用该 feature，这里按 WinUser.h 取值）
const SS_CENTER: u32 = 0x0001;
const SS_NOPREFIX: u32 = 0x0080;
const SS_CENTERIMAGE: u32 = 0x0200;
const WS_EX_TRANSPARENT: u32 = 0x00000020;
const HTTRANSPARENT: isize = -1;
const CS_DBLCLKS_STYLE: u32 = 0x0008;

const HOTKEY_ID: i32 = 1;
const EDIT_ID: i32 = 1002;
const LIST_ID: i32 = 1003;
const HINT_ID: i32 = 1004;
const TRAY_ID: u32 = 1;
const WM_TRAY: u32 = WM_APP + 1;
const WM_APP_ICON: u32 = WM_APP + 2;
const WM_APP_SEARCH_RESULTS: u32 = WM_APP + 3;
const WM_APP_PREVIEW: u32 = WM_APP + 4;
const WM_APP_UPDATE: u32 = WM_APP + 5;
const WM_APP_UPDATE_PROGRESS: u32 = WM_APP + 7;
/// 设置页完成更新助手启动后，请求主窗口正常销毁并退出消息循环（清理托盘与设置窗）。
const WM_APP_QUIT_FOR_UPDATE: u32 = WM_APP + 6;
const TIMER_FILE_RETRY: usize = 2;
const TIMER_PREVIEW: usize = 3;
const TIMER_FILE_SEARCH: usize = 4;
const TIMER_SCROLL: usize = 5;
/// 空闲时裁剪工作集：窗口隐藏或显示后 900ms 无交互时把常驻物理页交还系统。
const TIMER_TRIM: usize = 7;
const TIMER_COPY_FEEDBACK: usize = 8;
const TIMER_CARET_BLINK: usize = 9;
/// 使用记录延迟合并写盘（毫秒）：连续启动多个条目时只写一次磁盘。
const TIMER_USAGE_SAVE: usize = 10;
const USAGE_SAVE_DELAY_MS: u32 = 1200;
const COPY_FEEDBACK_MS: u32 = 1300;
const TRIM_IDLE_MS: u32 = 900;
/// Everything 旧版 WM_COPYDATA 回复超时（毫秒）：超时后释放等待状态并提示，不永久停在“正在搜索”。
const TIMER_FILE_TIMEOUT: usize = 6;
const EVERYTHING_REPLY_TIMEOUT_MS: u32 = 2000;
/// 文件预览选中防抖（毫秒）
const PREVIEW_DEBOUNCE_MS: u32 = 180;
/// 本地文件搜索输入防抖（毫秒）：Arke 与 Everything 共用，合并连续输入后再提交后台查询。
const FILE_SEARCH_DEBOUNCE_MS: u32 = 45;
/// 连续输入时最长等待：超过该时间未派发搜索，就先对当前输入派发一次中间查询，
/// 避免快速打字期间结果列表完全不刷新。
const FILE_SEARCH_MAX_WAIT_MS: u64 = 160;
/// Everything 主结果返回后，对 Arke 拼音补召的额外等待预算。
/// 2 字符常见查询（wx/ps）Arke 需 70~100ms，只等极短时间避免拖慢输入；
/// 3 字符以上（如 csbg → 测试报告）通常 2~45ms 返回，给足预算以保证拼音召回质量。
const PINYIN_RECALL_WAIT_SHORT_MS: u64 = 6;
const PINYIN_RECALL_WAIT_LONG_MS: u64 = 45;
/// Everything 自动启动后的探测次数与间隔（约 5 秒），超时后 auto 模式回退 Arke/提示。
const FILE_RETRY_MAX: u8 = 12;
const FILE_RETRY_MS: u32 = 400;
const IDM_SHOW: usize = 1001;
const IDM_EXIT: usize = 1002;
const IDM_LOCK: usize = 1003;
const IDM_SETTINGS: usize = 1004;
const IDM_WEB: usize = 1005;
const IDM_CLEAR_USAGE: usize = 1006;
const IDM_SORT_BASE: usize = 1100;
const IDM_EXCLUDE: usize = 1200;
const TIMER_RELOAD: usize = 1;
const WM_CLOSE: u32 = 0x0010;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_NCDESTROY: u32 = 0x0082;
// Shell 5.0+ 通知区域键盘激活通知（shellapi.h）
const NIN_SELECT: u32 = 0x0400;
const NIN_KEYSELECT: u32 = 0x0401;

/// 内嵌的应用图标（托盘 / 兜底默认图标）。
const APP_ICON_BYTES: &[u8] = include_bytes!("../../assets/app.ico");
/// 内嵌的网址默认图标：站点没有 favicon 或拉取失败时显示，避免出现空白文件图标。
const DEFAULT_URL_ICON_BYTES: &[u8] = include_bytes!("../../assets/default_url.ico");

// 配色（COLORREF = 0x00BBGGRR）—— 深色模式；与 quicklaunch-ui-demo.html 的设计 Token 对齐
const COLOR_BG: u32 = 0x0018120F; // 主背景 #0F1218（同时是旧版亚克力色键）
const COLOR_CARD: u32 = 0x00231B17; // 预览卡片 #171B23
const COLOR_CARD_BORDER: u32 = 0x003B312C; // 卡片/描边 #2C313B
const COLOR_SELECTED: u32 = 0x00422F1E; // 选中行填充 #1E2F42
const COLOR_SELECTED_BORDER: u32 = 0x00916A45; // 选中行描边 #456A91
const COLOR_TEXT: u32 = 0x00F8F4F2; // 主文字 #F2F4F8
const COLOR_TEXT2: u32 = 0x00BFB0A8; // 次级文字 #A8B0BF
const COLOR_TEXT3: u32 = 0x008D7B72; // 弱化文字 #727B8D
const COLOR_TEXT_SELECTED: u32 = 0x00F8F4F2;
const COLOR_ACCENT: u32 = 0x00FF9D5B; // 强调色亮蓝 #5B9DFF
const COLOR_ACCENT_BTN: u32 = 0x00F6823B; // 主按钮蓝 #3B82F6
const COLOR_DIVIDER: u32 = 0x00322A26; // 分割线 #262A32
const COLOR_HINT: u32 = 0x00BFB0A8; // 次级文字 #A8B0BF
/// 输入状态下列表文字淡化色：避免结果文字抢过输入框的视觉焦点。
const COLOR_TEXT_DIM: u32 = 0x009E918A; // #8A919E
const COLOR_HINT_DIM: u32 = 0x008D7B72; // #727B8D
const COLOR_TEXT_SELECTED_DIM: u32 = 0x00BFA89A; // #9AA8BF
const COLOR_LOCK_ON: u32 = 0x0099D334; // 锁定状态绿字 #34D399
const COLOR_FIELD: u32 = 0x00231B17; // 卡片/输入区底色 #171B23
const COLOR_SIDEBAR: u32 = 0x0016100D; // 设置窗口侧栏底色 #0D1016
const COLOR_BTN: u32 = 0x00332B25; // 次级按钮底色 #252B33
const COLOR_BTN_BORDER: u32 = 0x003B312C; // 按钮描边 #2C313B
const COLOR_OK: u32 = 0x0099D334; // 成功状态字 #34D399
const COLOR_ERR: u32 = 0x00828BF2; // 错误状态字 #F28B82
const COLOR_ICON_TILE: u32 = 0x00302520; // 图标底座 #202530
const COLOR_SEG_ACTIVE: u32 = 0x0042332B; // 模式切换活动段 #2B3342
const COLOR_STAGE: u32 = 0x0016100D; // 预览舞台 #0D1016
const COLOR_KEYCAP: u32 = 0x00342C27; // 快捷键键帽 #272C34
const COLOR_CHIP: u32 = 0x002B2520; // 标签胶囊 #20252B
const COLOR_LOCK_BG: u32 = 0x0022281C; // 锁定激活底 #1C2822
const COLOR_ACCENT_DIM: u32 = 0x00442C1F; // 强调色低饱和底 #1F2C44

/// 当前窗口的 App 指针（单窗口单实例）。
static mut APP_PTR: isize = 0;
/// 是否正在拖动右侧面板分界线。
static mut PANEL_DRAGGING: bool = false;

/// 低层键盘钩子（RegisterHotKey 被占用时的后备通道）及其匹配条件。
/// 钩子运行在专用消息循环线程，避免主线程绘制/搜索卡顿时拖慢低层钩子回调；
/// 回调只做 O(1) 修饰键判断并 PostMessageW，不访问 App 或执行重活。
static HOTKEY_HOOK: AtomicUsize = AtomicUsize::new(0);
static HOTKEY_HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
static HOOK_MODS: AtomicU32 = AtomicU32::new(0);
static HOOK_VK: AtomicU32 = AtomicU32::new(0);
/// 本次热键组合已触发、正在等待按键抬起（防止按住连发重复切换）。
static HOTKEY_HELD: AtomicBool = AtomicBool::new(false);
static HOOK_TARGET_HWND: AtomicUsize = AtomicUsize::new(0);
/// 主窗口当前是否处于逐像素 alpha 的旧版亚克力模式（DwmEnableBlurBehindWindow + SWCA）。
static MAIN_ALPHA_GLASS: AtomicBool = AtomicBool::new(false);
/// 主窗口绘制期间为 true：共享图元改用 BufferedPaint 写预乘 alpha。
static ALPHA_PAINT_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 逐像素 alpha 绘制作用域：进入时设置 alpha 合成开关，离开（含提前返回 / panic）自动恢复。
/// 所有 alpha 表面绘制入口统一使用它，避免子窗口/新绘制路径漏开关导致 alpha=0。
struct AlphaPaintScope {
    prev: bool,
}

impl AlphaPaintScope {
    #[inline]
    fn enter(active: bool) -> Self {
        Self {
            prev: ALPHA_PAINT_ACTIVE.swap(active, Ordering::SeqCst),
        }
    }
}

impl Drop for AlphaPaintScope {
    #[inline]
    fn drop(&mut self) {
        ALPHA_PAINT_ACTIVE.store(self.prev, Ordering::SeqCst);
    }
}

/// 一帧只向窗口表面提交一次的离屏合成面。主窗口与搜索 EDIT 各持有一个，按尺寸复用，
/// 避免每次按键/重绘都分配整块 DIB。绘制期间所有 `ui_alpha_text` / `ui_opaque_layer`
/// 都把像素合成到当前 FrameSurface 的预乘 ARGB 缓冲里，最后统一 BitBlt 到窗口 DC。
struct FrameSurface {
    dc: HDC,
    bmp: *mut std::ffi::c_void,
    old_bmp: *mut std::ffi::c_void,
    bits: *mut std::ffi::c_void,
    w: i32,
    h: i32,
    /// 超采样降采样后的实际窗口尺寸输出面（按窗口尺寸复用）。
    out_dc: HDC,
    out_bmp: *mut std::ffi::c_void,
    out_old_bmp: *mut std::ffi::c_void,
    out_bits: *mut std::ffi::c_void,
    out_w: i32,
    out_h: i32,
}

impl FrameSurface {
    const fn new() -> Self {
        Self {
            dc: ptr::null_mut(),
            bmp: ptr::null_mut(),
            old_bmp: ptr::null_mut(),
            bits: ptr::null_mut(),
            w: 0,
            h: 0,
            out_dc: ptr::null_mut(),
            out_bmp: ptr::null_mut(),
            out_old_bmp: ptr::null_mut(),
            out_bits: ptr::null_mut(),
            out_w: 0,
            out_h: 0,
        }
    }
}

static mut FRAME_MAIN: FrameSurface = FrameSurface::new();
static mut FRAME_EDIT: FrameSurface = FrameSurface::new();
static mut FRAME_SETTINGS: FrameSurface = FrameSurface::new();
static mut FRAME_POPUP: FrameSurface = FrameSurface::new();
static mut FRAME_PLACEHOLDER: FrameSurface = FrameSurface::new();
/// 当前正在合成的离屏面；为空时 helper 走旧的直接写入目标 DC 路径。
static mut FRAME_CURRENT: *mut FrameSurface = ptr::null_mut();
/// 当前离屏面 DC：BeginBufferedPaint 以它为目标创建同坐标系的临时 32 位缓冲。
static mut FRAME_TARGET_HDC: HDC = ptr::null_mut();

unsafe fn dib_create(w: i32, h: i32) -> (HDC, *mut std::ffi::c_void, *mut std::ffi::c_void, *mut std::ffi::c_void) {
    let dc = CreateCompatibleDC(ptr::null_mut());
    if dc.is_null() {
        return (ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    }
    let mut bi: BITMAPINFO = zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // top-down，与窗口表面坐标一致
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bits: *mut std::ffi::c_void = ptr::null_mut();
    let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        if !bmp.is_null() {
            DeleteObject(bmp);
        }
        DeleteDC(dc);
        return (ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    }
    let old_bmp = SelectObject(dc, bmp);
    (dc, bmp, old_bmp, bits)
}

unsafe fn dib_release(dc: &mut HDC, bmp: &mut *mut std::ffi::c_void, old_bmp: &mut *mut std::ffi::c_void, bits: &mut *mut std::ffi::c_void) {
    if !dc.is_null() {
        if !bmp.is_null() {
            SelectObject(*dc, *old_bmp);
            DeleteObject(*bmp);
        }
        DeleteDC(*dc);
    }
    *dc = ptr::null_mut();
    *bmp = ptr::null_mut();
    *old_bmp = ptr::null_mut();
    *bits = ptr::null_mut();
}

unsafe fn frame_surface_ensure(surface: &mut FrameSurface, w: i32, h: i32) -> bool {
    if w <= 0 || h <= 0 {
        return false;
    }
    if !surface.dc.is_null() && surface.w == w && surface.h == h && !surface.bmp.is_null() {
        return true;
    }
    dib_release(
        &mut surface.dc,
        &mut surface.bmp,
        &mut surface.old_bmp,
        &mut surface.bits,
    );
    let (dc, bmp, old_bmp, bits) = dib_create(w, h);
    if dc.is_null() {
        return false;
    }
    surface.dc = dc;
    surface.bmp = bmp;
    surface.old_bmp = old_bmp;
    surface.bits = bits;
    surface.w = w;
    surface.h = h;
    true
}

unsafe fn frame_out_ensure(surface: &mut FrameSurface, w: i32, h: i32) -> bool {
    if w <= 0 || h <= 0 {
        return false;
    }
    if !surface.out_dc.is_null() && surface.out_w == w && surface.out_h == h && !surface.out_bmp.is_null() {
        return true;
    }
    dib_release(
        &mut surface.out_dc,
        &mut surface.out_bmp,
        &mut surface.out_old_bmp,
        &mut surface.out_bits,
    );
    let (dc, bmp, old_bmp, bits) = dib_create(w, h);
    if dc.is_null() {
        return false;
    }
    surface.out_dc = dc;
    surface.out_bmp = bmp;
    surface.out_old_bmp = old_bmp;
    surface.out_bits = bits;
    surface.out_w = w;
    surface.out_h = h;
    true
}

unsafe fn frame_surface_release(surface: &mut FrameSurface) {
    dib_release(
        &mut surface.dc,
        &mut surface.bmp,
        &mut surface.old_bmp,
        &mut surface.bits,
    );
    dib_release(
        &mut surface.out_dc,
        &mut surface.out_bmp,
        &mut surface.out_old_bmp,
        &mut surface.out_bits,
    );
    *surface = FrameSurface::new();
}

/// 进入一次离屏绘制：设置当前目标面与窗口 DC，离开自动恢复。
struct FrameScope {
    prev: *mut FrameSurface,
    prev_target: HDC,
}

impl FrameScope {
    unsafe fn enter(surface: *mut FrameSurface, _window_hdc: HDC, w: i32, h: i32) -> Option<(Self, HDC)> {
        if !frame_surface_ensure(&mut *surface, w, h) {
            return None;
        }
        let scope = Self {
            prev: FRAME_CURRENT,
            prev_target: FRAME_TARGET_HDC,
        };
        FRAME_CURRENT = surface;
        FRAME_TARGET_HDC = (*surface).dc;
        Some((scope, (*surface).dc))
    }
}

impl Drop for FrameScope {
    #[inline]
    fn drop(&mut self) {
        unsafe {
            FRAME_CURRENT = self.prev;
            FRAME_TARGET_HDC = self.prev_target;
        }
    }
}

/// 把预乘 ARGB 的图层像素 source-over 合成到当前离屏面。返回是否已合成。
unsafe fn frame_blend_premul(bounds: RECT, pixels: *const RGBQUAD, stride: i32) -> bool {
    let frame = FRAME_CURRENT;
    if frame.is_null() || (*frame).bits.is_null() || pixels.is_null() {
        return false;
    }
    let fw = (*frame).w;
    let fh = (*frame).h;
    let x0 = bounds.left.max(0);
    let y0 = bounds.top.max(0);
    let x1 = bounds.right.min(fw);
    let y1 = bounds.bottom.min(fh);
    if x1 <= x0 || y1 <= y0 {
        return true;
    }
    let dst_base = (*frame).bits as *mut u32;
    let src_stride = stride.max(0) as usize;
    for y in y0..y1 {
        let sy = (y - bounds.top) as usize;
        let sx = (x0 - bounds.left) as usize;
        let src_row = pixels.add(sy * src_stride + sx);
        let dst_row = dst_base.add(y as usize * fw as usize + x0 as usize);
        for x in 0..(x1 - x0) as usize {
            let sp = &*src_row.add(x);
            let sa = sp.rgbReserved as u32;
            if sa == 0 {
                continue;
            }
            let dp = &mut *dst_row.add(x);
            if sa == 255 {
                *dp = sp.rgbBlue as u32
                    | ((sp.rgbGreen as u32) << 8)
                    | ((sp.rgbRed as u32) << 16)
                    | 0xff00_0000;
                continue;
            }
            let inv = 255 - sa;
            let d = *dp;
            let da = (d >> 24) & 0xff;
            let dr = (d >> 16) & 0xff;
            let dg = (d >> 8) & 0xff;
            let db = d & 0xff;
            let br = sp.rgbRed as u32 + (dr * inv + 127) / 255;
            let bg = sp.rgbGreen as u32 + (dg * inv + 127) / 255;
            let bb = sp.rgbBlue as u32 + (db * inv + 127) / 255;
            let ba = sa + (da * inv + 127) / 255;
            *dp = (ba.min(255) << 24)
                | (br.min(255) << 16)
                | (bg.min(255) << 8)
                | bb.min(255);
        }
    }
    true
}

/// 提交当前离屏面的指定脏矩形到窗口 DC（唯一一次窗口表面写入）。
unsafe fn frame_commit(surface: *mut FrameSurface, window_hdc: HDC, dirty: &RECT) {
    if surface.is_null() || (*surface).dc.is_null() || dirty.right <= dirty.left || dirty.bottom <= dirty.top {
        return;
    }
    BitBlt(
        window_hdc,
        dirty.left,
        dirty.top,
        dirty.right - dirty.left,
        dirty.bottom - dirty.top,
        (*surface).dc,
        dirty.left,
        dirty.top,
        SRCCOPY,
    );
}

#[inline]
fn premul_pack(b: u32, g: u32, r: u32, a: u32) -> u32 {
    (b.min(255) << 0) | (g.min(255) << 8) | (r.min(255) << 16) | (a.min(255) << 24)
}

/// 把超采样离屏面按面积平均缩小并提交到窗口 DC。
/// `preserve_alpha=true` 时按预乘 ARGB 合成（旧版亚克力逐像素透明主窗），
/// 否则按不透明 BGR 输出（普通深色窗、设置页、弹出菜单）。
unsafe fn frame_commit_scaled(
    surface: *mut FrameSurface,
    window_hdc: HDC,
    dirty: &RECT,
    actual_w: i32,
    actual_h: i32,
    preserve_alpha: bool,
) {
    frame_commit_scaled_ex(surface, window_hdc, dirty, actual_w, actual_h, preserve_alpha, false);
}

/// `alpha_blend=true` 时把缩小后的预乘 ARGB 结果用 AlphaBlend 叠到目标 DC 现有像素上
/// （用于占位提示这类透明子窗口，不能覆盖下层编辑框背景与光标）。
unsafe fn frame_commit_scaled_ex(
    surface: *mut FrameSurface,
    window_hdc: HDC,
    dirty: &RECT,
    actual_w: i32,
    actual_h: i32,
    preserve_alpha: bool,
    alpha_blend: bool,
) {
    if surface.is_null() || (*surface).dc.is_null() || dirty.right <= dirty.left || dirty.bottom <= dirty.top {
        return;
    }
    let sw = (*surface).w;
    let sh = (*surface).h;
    if sw <= 0 || sh <= 0 || actual_w <= 0 || actual_h <= 0 {
        return;
    }
    let dr = RECT {
        left: dirty.left.clamp(0, actual_w),
        top: dirty.top.clamp(0, actual_h),
        right: dirty.right.clamp(0, actual_w),
        bottom: dirty.bottom.clamp(0, actual_h),
    };
    if dr.right <= dr.left || dr.bottom <= dr.top {
        return;
    }
    // 未超采样（200% 以上 DPI）时直接提交，避免无意义的拷贝。
    if sw == actual_w && sh == actual_h {
        if !alpha_blend {
            frame_commit(surface, window_hdc, &dr);
            return;
        }
        let bf = blend_function_alpha();
        AlphaBlend(
            window_hdc,
            dr.left,
            dr.top,
            dr.right - dr.left,
            dr.bottom - dr.top,
            (*surface).dc,
            dr.left,
            dr.top,
            dr.right - dr.left,
            dr.bottom - dr.top,
            bf,
        );
        return;
    }
    if !frame_out_ensure(&mut *surface, actual_w, actual_h) {
        return;
    }
    let src = (*surface).bits as *const u32;
    let dst = (*surface).out_bits as *mut u32;
    if src.is_null() || dst.is_null() {
        return;
    }
    if sw == actual_w * 2 && sh == actual_h * 2 {
        // 100% 缩放（96dpi）走 2x2 精确盒式平均：无浮点、每像素取四个样本。
        for y in dr.top..dr.bottom {
            let sy = (y * 2) as usize;
            let drow = dst.add(y as usize * actual_w as usize);
            for x in dr.left..dr.right {
                let sx = (x * 2) as usize;
                let p0 = *src.add(sy * sw as usize + sx);
                let p1 = *src.add(sy * sw as usize + sx + 1);
                let p2 = *src.add((sy + 1) * sw as usize + sx);
                let p3 = *src.add((sy + 1) * sw as usize + sx + 1);
                let b = (p0 & 0xff) + (p1 & 0xff) + (p2 & 0xff) + (p3 & 0xff);
                let g = ((p0 >> 8) & 0xff) + ((p1 >> 8) & 0xff) + ((p2 >> 8) & 0xff) + ((p3 >> 8) & 0xff);
                let r = ((p0 >> 16) & 0xff) + ((p1 >> 16) & 0xff) + ((p2 >> 16) & 0xff) + ((p3 >> 16) & 0xff);
                let a = if preserve_alpha {
                    ((p0 >> 24) & 0xff) + ((p1 >> 24) & 0xff) + ((p2 >> 24) & 0xff) + ((p3 >> 24) & 0xff)
                } else {
                    4 * 255
                };
                *drow.add(x as usize) = premul_pack((b + 2) / 4, (g + 2) / 4, (r + 2) / 4, (a + 2) / 4);
            }
        }
    } else {
        // 非 100% 缩放（如 125%/150%）：对脏矩形内每个输出像素直接做面积加权平均。
        // 不分配整帧临时缓冲，只处理脏区域；光标闪烁这类小脏矩形几乎零开销。
        let sx = sw as f32 / actual_w as f32;
        let sy = sh as f32 / actual_h as f32;
        for y in dr.top as usize..dr.bottom as usize {
            let fy0 = y as f32 * sy;
            let fy1 = (y + 1) as f32 * sy;
            let iy0 = fy0.floor() as i32;
            let iy1 = (fy1.ceil() as i32).min(sh);
            let drow = dst.add(y * actual_w as usize);
            for x in dr.left as usize..dr.right as usize {
                let fx0 = x as f32 * sx;
                let fx1 = (x + 1) as f32 * sx;
                let ix0 = fx0.floor() as i32;
                let ix1 = (fx1.ceil() as i32).min(sw);
                let mut b = 0.0f32;
                let mut g = 0.0f32;
                let mut r = 0.0f32;
                let mut a = 0.0f32;
                let mut total = 0.0f32;
                for iy in iy0..iy1 {
                    let wy = fy1.min((iy + 1) as f32) - fy0.max(iy as f32);
                    if wy <= 0.0 {
                        continue;
                    }
                    let row = src.add(iy as usize * sw as usize);
                    for ix in ix0..ix1 {
                        let wx = fx1.min((ix + 1) as f32) - fx0.max(ix as f32);
                        if wx <= 0.0 {
                            continue;
                        }
                        let w = wx * wy;
                        let p = *row.add(ix as usize);
                        b += (p & 0xff) as f32 * w;
                        g += ((p >> 8) & 0xff) as f32 * w;
                        r += ((p >> 16) & 0xff) as f32 * w;
                        if preserve_alpha {
                            a += ((p >> 24) & 0xff) as f32 * w;
                        }
                        total += w;
                    }
                }
                if total > 0.0 {
                    let inv = 1.0 / total;
                    *drow.add(x) = premul_pack(
                        (b * inv + 0.5) as u32,
                        (g * inv + 0.5) as u32,
                        (r * inv + 0.5) as u32,
                        if preserve_alpha { (a * inv + 0.5) as u32 } else { 255 },
                    );
                } else {
                    *drow.add(x) = if preserve_alpha { 0 } else { 0xff00_0000 };
                }
            }
        }
    }
    if alpha_blend {
        let bf = blend_function_alpha();
        AlphaBlend(
            window_hdc,
            dr.left,
            dr.top,
            dr.right - dr.left,
            dr.bottom - dr.top,
            (*surface).out_dc,
            dr.left,
            dr.top,
            dr.right - dr.left,
            dr.bottom - dr.top,
            bf,
        );
    } else {
        BitBlt(
            window_hdc,
            dr.left,
            dr.top,
            dr.right - dr.left,
            dr.bottom - dr.top,
            (*surface).out_dc,
            dr.left,
            dr.top,
            SRCCOPY,
        );
    }
}

const CARET_BLINK_FALLBACK_MS: u32 = 530;
const CARET_BLINK_INFINITE: u32 = u32::MAX;
const CARET_TIMEOUT_FALLBACK_MS: u32 = 5000;
const USER_TIMER_MIN_INTERVAL_MS: u32 = 10;

/// 把 `GetCaretBlinkTime` 的返回值规范为定时器间隔。
/// `None` 表示系统要求不闪烁（INFINITE，光标常亮）；0/失败回退到系统默认 530ms。
fn caret_blink_interval_ms(raw: u32) -> Option<u32> {
    if raw == CARET_BLINK_INFINITE {
        None
    } else if raw == 0 {
        Some(CARET_BLINK_FALLBACK_MS)
    } else {
        Some(raw.max(USER_TIMER_MIN_INTERVAL_MS))
    }
}

/// 静置是否已达到系统“停止闪烁”超时；timeout=0 表示永不停止。
fn caret_blink_timed_out(timeout_ms: u32, idle_ms: u128) -> bool {
    timeout_ms > 0 && idle_ms >= timeout_ms as u128
}

/// 读取系统光标停止闪烁的超时（毫秒）；0 表示不超时，失败时按系统默认 5 秒兜底。
unsafe fn caret_timeout_ms() -> u32 {
    let mut value: u32 = 0;
    let ok = SystemParametersInfoW(
        SPI_GETCARETTIMEOUT,
        0,
        &mut value as *mut u32 as *mut std::ffi::c_void,
        0,
    );
    if ok == 0 {
        CARET_TIMEOUT_FALLBACK_MS
    } else {
        value
    }
}

/// GDI 灰度掩码 → 透明文本 alpha 的 gamma 校正表（与 Windhawk Translucent Windows 同算法）。

/// GDI 资源（进程内单窗口，退出即释放；WM_DESTROY 里显式删除）。
static mut BRUSH_BG: isize = 0;
static mut BRUSH_ACCENT: isize = 0;
static mut BRUSH_ACCENT_BTN: isize = 0;
static mut BRUSH_ACCENT_DIM: isize = 0;
static mut BRUSH_DIVIDER: isize = 0;
static mut BRUSH_FIELD: isize = 0;
static mut BRUSH_CARD: isize = 0;
static mut BRUSH_SIDEBAR: isize = 0;
static mut BRUSH_BTN: isize = 0;
static mut BRUSH_ICON_TILE: isize = 0;
static mut BRUSH_SELECTED: isize = 0;
static mut BRUSH_SEG_ACTIVE: isize = 0;
static mut BRUSH_STAGE: isize = 0;
static mut BRUSH_KEYCAP: isize = 0;
static mut BRUSH_CHIP: isize = 0;
static mut BRUSH_LOCK_BG: isize = 0;
static mut BRUSH_KNOB: isize = 0;
static mut PEN_DIVIDER: isize = 0;
static mut PEN_ICON: isize = 0;
static mut PEN_CARD_BORDER: isize = 0;
static mut PEN_SELECTED_BORDER: isize = 0;
static mut PEN_ACCENT: isize = 0;
static mut PEN_NONE: isize = 0;

/// 新 UI 布局常量（逻辑像素 @96dpi）：顶栏 72 / 底栏 48 / 列表标题 34 / 内容边距 16。
const TOPBAR_H: f32 = 72.0;
/// 单行 EDIT 的文字和光标从编辑框顶部开始排，整行盒比搜索图标圆环中心偏高约 10 逻辑像素；
/// 将输入框与占位层一起下移同样偏移，让中文输入文字/光标居中并与放大镜圆环中心对齐。
const SEARCH_TEXT_OPTICAL_DY: f32 = 10.0;
const FOOTER_H: f32 = 48.0;
const LIST_META_H: f32 = 34.0;
const CONTENT_PAD: f32 = 16.0;
const MODE_SWITCH_W: f32 = 206.0;
const MODE_SWITCH_H: f32 = 38.0;
/// 设置窗口句柄（0 表示未打开）与窗口类是否已注册。
static mut SETTINGS_HWND: isize = 0;
static mut SETTINGS_CLASS_REGISTERED: bool = false;
/// 设置窗口正在关闭：此期间主窗口失焦不得自动隐藏（否则关闭设置后主窗口也消失）。
static mut IN_SETTINGS_CLOSE: bool = false;
/// 自建主题弹出菜单打开期间为 true：避免主窗口因失活被自动隐藏（关闭菜单后再恢复前台）。
static POPUP_MENU_OPEN: AtomicBool = AtomicBool::new(false);
/// 设置窗口刚关闭的时间：关闭后的短暂时间内同样不让失焦自动隐藏主窗口
/// （关闭顶层窗口时系统可能异步投递 WA_INACTIVE，晚于关闭流程到达）。
static mut SETTINGS_CLOSED_AT: Option<Instant> = None;
/// 外部（MCP）修改配置后写入的 reload.signal 文件时间戳，用于定时器检测重载。
static mut LAST_RELOAD_STAMP: Option<SystemTime> = None;
static mut FONT_SEARCH: isize = 0;
static mut FONT_TITLE: isize = 0;
static mut FONT_LIST: isize = 0;
static mut FONT_PANEL: isize = 0;
static mut FONT_HINT: isize = 0;
/// 超采样画布使用的字体（至少 2x 逻辑分辨率）；绘制期间临时替换 FONT_*。
static mut FONT_PAINT_SEARCH: isize = 0;
static mut FONT_PAINT_TITLE: isize = 0;
static mut FONT_PAINT_LIST: isize = 0;
static mut FONT_PAINT_PANEL: isize = 0;
static mut FONT_PAINT_HINT: isize = 0;

/// 进入自定义绘制前切换到超采样字体，离开自动恢复原生控件使用的基础字体。
struct PaintFontScope {
    prev: [isize; 5],
}

impl PaintFontScope {
    unsafe fn enter() -> Self {
        let scope = Self {
            prev: [FONT_SEARCH, FONT_TITLE, FONT_LIST, FONT_PANEL, FONT_HINT],
        };
        if FONT_PAINT_SEARCH != 0 {
            FONT_SEARCH = FONT_PAINT_SEARCH;
            FONT_TITLE = FONT_PAINT_TITLE;
            FONT_LIST = FONT_PAINT_LIST;
            FONT_PANEL = FONT_PAINT_PANEL;
            FONT_HINT = FONT_PAINT_HINT;
        }
        scope
    }
}

impl Drop for PaintFontScope {
    #[inline]
    fn drop(&mut self) {
        unsafe {
            FONT_SEARCH = self.prev[0];
            FONT_TITLE = self.prev[1];
            FONT_LIST = self.prev[2];
            FONT_PANEL = self.prev[3];
            FONT_HINT = self.prev[4];
        }
    }
}

/// 最近一次唤出时刻：抑制刚显示瞬间误触的 WA_INACTIVE 自动隐藏。
static mut SHOWN_AT: Option<Instant> = None;
/// 最近一次托盘左键激活时刻：合并双击产生的 WM_LBUTTONUP/WM_LBUTTONDBLCLK，避免显示后立刻又被切回。
static mut TRAY_CLICK_AT: Option<Instant> = None;

/// 当前锚定的显示器（HMONITOR）：用户把窗口拖到哪块屏，之后唤出就居中在哪块屏；
/// 0 表示尚未拖拽过，唤出时取鼠标所在显示器。
static mut ANCHOR_MONITOR: isize = 0;

/// 是否正处于系统拖拽/缩放循环中（WM_ENTERSIZEMOVE ~ WM_EXITSIZEMOVE）。
/// 跨屏拖拽触发 WM_DPICHANGED 时不能把窗口拉回居中，否则会打断用户拖拽。
static mut IN_MOVE_LOOP: bool = false;

/// Explorer 重启后广播的 "TaskbarCreated" 注册消息（0 表示尚未注册）。
static mut TASKBAR_CREATED_MSG: u32 = 0;

/// 搜索模式：应用/网址（默认）或本地文件（Everything）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    Normal,
    Files,
}

/// 本地文件预览面板内容（轻量内嵌：文本 / 图片缩略图 / 文件信息）。
pub enum PreviewContent {
    None,
    Loading,
    Text(String),
    /// 缩略图由 OwnedBitmap 持有，PreviewContent 被替换或丢弃时自动 DeleteObject。
    Image { hbmp: OwnedBitmap, w: i32, h: i32 },
    Info(String),
}

/// 后台线程生成的预览结果，经 WM_APP_PREVIEW 回投 UI 线程。
struct PreviewResult {
    seq: u32,
    path: String,
    title: String,
    meta: String,
    content: PreviewContent,
}

/// 虚拟列表预计算的一行显示数据：宽字符串在结果生成时缓存，绘制/滚动时不再查列表窗口或临时分配。
#[derive(Clone, Default)]
pub struct ListRowView {
    pub title: Vec<u16>,
    pub detail: Vec<u16>,
    pub dir: Vec<u16>,
    pub is_file: bool,
}

/// 运行态：Catalog 快照、当前结果与窗口句柄。
pub struct App {
    pub catalog: Catalog,
    /// 使用习惯记录（独立 usage.json，不进入 Catalog / SearchIndex）。
    pub usage: UsageStore,
    pub max_results: usize,
    pub file_backend: FileBackend,
    /// 本地文件结果排序方式（相关度 / 名称 / 修改日期 / 创建日期 / 大小）。
    pub file_sort: FileSort,
    pub everything_path: String,
    pub arke_path: String,
    pub auto_start_arke: bool,
    pub auto_start_everything: bool,
    /// 本地文件搜索结果是否保留网络驱动器/UNC 共享路径；默认 false（不加载网络驱动器结果）。
    pub include_network_drives: bool,
    /// 本地文件黑名单：右键排除的完整路径（与配置 `search.excluded_paths` 同步）。
    pub excluded_paths: Vec<String>,
    /// 结果列表是否显示详情第二行（路径/网址 + 标签/备注）。
    pub show_details: bool,
    /// 是否显示本地文件预览开关（配置文件持久化值）。
    pub show_preview: bool,
    /// 窗口模糊效果：无玻璃（默认纯深色）/ 旧版亚克力模糊。
    pub glass: GlassMode,
    pub results: Vec<ScoredItem>,
    pub hwnd: HWND,
    pub edit: HWND,
    /// 搜索框占位提示：透明背景的 STATIC 子窗口，叠在编辑框上方（点击穿透给编辑框）。
    pub placeholder: HWND,
    pub placeholder_orig_proc: isize,
    pub edit_orig_proc: isize,
    pub dpi: u32,
    // —— 自绘虚拟结果列表 ——
    pub list_rows: Vec<ListRowView>,
    pub row_icon_keys: Vec<String>,
    pub empty_hint_text: String,
    pub selected_index: usize,
    pub top_index: usize,
    pub wheel_accum: i32,
    pub wheel_timer_active: bool,
    // —— 图标与托盘（所有权见 IconStore / Arc<OwnedIcon>） ——
    pub app_icon: Option<Arc<OwnedIcon>>,
    pub icons: Vec<Option<Arc<OwnedIcon>>>,
    pub icon_store: IconStore,
    pub icon_gen: u32,
    pub tray_added: bool,
    pub prev_empty: bool,
    /// 输入法是否正在组合（preedit）中；组合期间不绘制占位提示，避免与输入法文字互相覆盖截断。
    pub ime_composing: bool,
    // —— 逐像素 alpha 输入光标自绘闪烁状态机 ——
    pub caret_blink_on: bool,
    pub caret_timer_active: bool,
    pub caret_last_activity: Option<Instant>,
    /// 锁定常显：开启后失焦 / Esc / 热键都不会隐藏窗口，可继续拖动与缩放。
    pub pinned: bool,
    // —— 本地文件检索（Everything IPC / Arke 命令行 API） ——
    pub search_mode: SearchMode,
    /// 正在等待的 Everything 回复消息号（0 表示没有挂起查询）。
    pub file_expected: u32,
    pub file_seq: u16,
    /// 本地搜索请求代际：切换输入/切换后端后，旧的 Arke 后台结果自动丢弃。
    pub file_gen: u32,
    /// Everything 自动启动后的剩余重试次数（0 表示未在等待启动）。
    pub file_retry_left: u8,
    /// 本次会话是否已尝试过后台拉起 Everything（启动失败后不随每次按键反复拉起）。
    pub file_autostart_attempted: bool,
    /// 防抖 + 最大等待调度：本轮连续输入开始时间与最后一次按键时间。
    pub file_search_pending_since: Option<std::time::Instant>,
    pub file_search_last_input: Option<std::time::Instant>,
    // —— 右侧详情 / 本地文件预览面板 ——
    pub preview_enabled: bool,
    /// 面板逻辑宽度（px@96dpi），可由分界线拖动调整；默认 252。
    pub panel_width: f32,
    pub preview_seq: u32,
    pub preview_path: String,
    pub preview_title: String,
    pub preview_meta: String,
    pub preview_content: PreviewContent,
    /// “复制”按钮短暂显示「已复制」提示的到期时间。
    pub copy_feedback_until: Option<Instant>,
    /// 统一持有的 GDI 主题资源；在 run 结束时随 App 一起 Drop。
    pub(crate) theme: Option<UiTheme>,
}

/// 图标缓存容量上限：只保留最近使用的少量图标，避免长会话搜索不同文件时句柄/内存持续增长。
const ICON_CACHE_CAPACITY: usize = 24;
/// 可见区上下各预取的行数，滚动时提前准备图标。
const ICON_PREFETCH_ROWS: usize = 2;

struct UiFonts {
    search: OwnedFont,
    title: OwnedFont,
    list: OwnedFont,
    panel: OwnedFont,
    hint: OwnedFont,
}

impl UiFonts {
    unsafe fn create(dpi: u32) -> Self {
        let (search, title, list, panel, hint) = create_fonts(dpi, dpi);
        Self {
            search: OwnedFont::from_raw(search),
            title: OwnedFont::from_raw(title),
            list: OwnedFont::from_raw(list),
            panel: OwnedFont::from_raw(panel),
            hint: OwnedFont::from_raw(hint),
        }
    }

    /// 绘制字体按 `render_dpi` 创建，但字号先按系统真实 DPI 取整，再等比放大到超采样画布，
    /// 确保缩回真实窗口像素后字号与原设计一致。
    unsafe fn create_paint(actual_dpi: u32, render_dpi: u32) -> Self {
        let (search, title, list, panel, hint) = create_fonts(actual_dpi, render_dpi);
        Self {
            search: OwnedFont::from_raw(search),
            title: OwnedFont::from_raw(title),
            list: OwnedFont::from_raw(list),
            panel: OwnedFont::from_raw(panel),
            hint: OwnedFont::from_raw(hint),
        }
    }

    fn sync_globals(&self) {
        unsafe {
            FONT_SEARCH = self.search.raw();
            FONT_TITLE = self.title.raw();
            FONT_LIST = self.list.raw();
            FONT_PANEL = self.panel.raw();
            FONT_HINT = self.hint.raw();
        }
    }

    fn sync_paint_globals(&self) {
        unsafe {
            FONT_PAINT_SEARCH = self.search.raw();
            FONT_PAINT_TITLE = self.title.raw();
            FONT_PAINT_LIST = self.list.raw();
            FONT_PAINT_PANEL = self.panel.raw();
            FONT_PAINT_HINT = self.hint.raw();
        }
    }
}

/// 所有常驻 GDI 画笔/画刷/字体的唯一所有者。
/// 绘制代码仍然读取 `static` 句柄作为只读镜像；句柄的真正创建与释放只在此结构体内发生。
pub(crate) struct UiTheme {
    brush_bg: OwnedBrush,
    brush_accent: OwnedBrush,
    brush_accent_btn: OwnedBrush,
    brush_accent_dim: OwnedBrush,
    brush_divider: OwnedBrush,
    brush_field: OwnedBrush,
    brush_card: OwnedBrush,
    brush_sidebar: OwnedBrush,
    brush_btn: OwnedBrush,
    brush_icon_tile: OwnedBrush,
    brush_selected: OwnedBrush,
    brush_seg_active: OwnedBrush,
    brush_stage: OwnedBrush,
    brush_keycap: OwnedBrush,
    brush_chip: OwnedBrush,
    brush_lock_bg: OwnedBrush,
    brush_knob: OwnedBrush,
    pen_divider: OwnedPen,
    pen_icon: OwnedPen,
    pen_card_border: OwnedPen,
    pen_selected_border: OwnedPen,
    pen_accent: OwnedPen,
    fonts: UiFonts,
    paint_fonts: UiFonts,
}

impl UiTheme {
    pub(crate) unsafe fn new(dpi: u32) -> Self {
        let brush = |color: u32| OwnedBrush::from_raw(CreateSolidBrush(color) as isize);
        let rdpi = render_dpi_for(dpi);
        // 自定义绘制在超采样画布上进行：画笔宽度按逻辑像素 × 超采样倍率创建，
        // 缩回真实窗口后就是随系统 DPI 缩放的 1 逻辑像素描边（100% 下约 1px）。
        let pen = |width_logical: f32, color: u32| {
            let width = px(rdpi, width_logical).max(1);
            OwnedPen::from_raw(CreatePen(PS_SOLID, width, color) as isize)
        };
        let theme = Self {
            brush_bg: brush(COLOR_BG),
            brush_accent: brush(COLOR_ACCENT),
            brush_accent_btn: brush(COLOR_ACCENT_BTN),
            brush_accent_dim: brush(COLOR_ACCENT_DIM),
            brush_divider: brush(COLOR_DIVIDER),
            brush_field: brush(COLOR_FIELD),
            brush_card: brush(COLOR_CARD),
            brush_sidebar: brush(COLOR_SIDEBAR),
            brush_btn: brush(COLOR_BTN),
            brush_icon_tile: brush(COLOR_ICON_TILE),
            brush_selected: brush(COLOR_SELECTED),
            brush_seg_active: brush(COLOR_SEG_ACTIVE),
            brush_stage: brush(COLOR_STAGE),
            brush_keycap: brush(COLOR_KEYCAP),
            brush_chip: brush(COLOR_CHIP),
            brush_lock_bg: brush(COLOR_LOCK_BG),
            brush_knob: brush(COLOR_TEXT),
            pen_divider: pen(1.0, COLOR_DIVIDER),
            pen_icon: pen(2.0, COLOR_TEXT3),
            pen_card_border: pen(1.0, COLOR_CARD_BORDER),
            pen_selected_border: pen(1.0, COLOR_SELECTED_BORDER),
            pen_accent: pen(1.0, COLOR_ACCENT),
            fonts: UiFonts::create(dpi),
            paint_fonts: UiFonts::create_paint(dpi, rdpi),
        };
        theme.sync_globals();
        theme
    }

    fn sync_globals(&self) {
        unsafe {
            BRUSH_BG = self.brush_bg.raw();
            BRUSH_ACCENT = self.brush_accent.raw();
            BRUSH_ACCENT_BTN = self.brush_accent_btn.raw();
            BRUSH_ACCENT_DIM = self.brush_accent_dim.raw();
            BRUSH_DIVIDER = self.brush_divider.raw();
            BRUSH_FIELD = self.brush_field.raw();
            BRUSH_CARD = self.brush_card.raw();
            BRUSH_SIDEBAR = self.brush_sidebar.raw();
            BRUSH_BTN = self.brush_btn.raw();
            BRUSH_ICON_TILE = self.brush_icon_tile.raw();
            BRUSH_SELECTED = self.brush_selected.raw();
            BRUSH_SEG_ACTIVE = self.brush_seg_active.raw();
            BRUSH_STAGE = self.brush_stage.raw();
            BRUSH_KEYCAP = self.brush_keycap.raw();
            BRUSH_CHIP = self.brush_chip.raw();
            BRUSH_LOCK_BG = self.brush_lock_bg.raw();
            BRUSH_KNOB = self.brush_knob.raw();
            PEN_DIVIDER = self.pen_divider.raw();
            PEN_ICON = self.pen_icon.raw();
            PEN_CARD_BORDER = self.pen_card_border.raw();
            PEN_SELECTED_BORDER = self.pen_selected_border.raw();
            PEN_ACCENT = self.pen_accent.raw();
        }
        self.fonts.sync_globals();
        self.paint_fonts.sync_paint_globals();
    }

    /// 先创建新字体并同步到全局句柄，返回的旧字体由调用方在控件切换新字体后 Drop。
    unsafe fn rebuild_fonts(&mut self, dpi: u32) -> (UiFonts, UiFonts) {
        let old_paint = std::mem::replace(
            &mut self.paint_fonts,
            UiFonts::create_paint(dpi, render_dpi_for(dpi)),
        );
        let old = std::mem::replace(&mut self.fonts, UiFonts::create(dpi));
        self.fonts.sync_globals();
        self.paint_fonts.sync_paint_globals();
        (old, old_paint)
    }
}

impl Drop for UiTheme {
    fn drop(&mut self) {
        unsafe {
            BRUSH_BG = 0;
            BRUSH_ACCENT = 0;
            BRUSH_ACCENT_BTN = 0;
            BRUSH_ACCENT_DIM = 0;
            BRUSH_DIVIDER = 0;
            BRUSH_FIELD = 0;
            BRUSH_CARD = 0;
            BRUSH_SIDEBAR = 0;
            BRUSH_BTN = 0;
            BRUSH_ICON_TILE = 0;
            BRUSH_SELECTED = 0;
            BRUSH_SEG_ACTIVE = 0;
            BRUSH_STAGE = 0;
            BRUSH_KEYCAP = 0;
            BRUSH_CHIP = 0;
            BRUSH_LOCK_BG = 0;
            BRUSH_KNOB = 0;
            PEN_DIVIDER = 0;
            PEN_ICON = 0;
            PEN_CARD_BORDER = 0;
            PEN_SELECTED_BORDER = 0;
            PEN_ACCENT = 0;
            FONT_SEARCH = 0;
            FONT_TITLE = 0;
            FONT_LIST = 0;
            FONT_PANEL = 0;
            FONT_HINT = 0;
            FONT_PAINT_SEARCH = 0;
            FONT_PAINT_TITLE = 0;
            FONT_PAINT_LIST = 0;
            FONT_PAINT_PANEL = 0;
            FONT_PAINT_HINT = 0;
        }
    }
}

/// 有界 LRU 图标缓存 + 进行中任务登记。
pub struct IconStore {
    cache: HashMap<String, Arc<OwnedIcon>>,
    order: VecDeque<String>,
    pending: HashSet<(u32, String)>,
    capacity: usize,
}

impl IconStore {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
            order: VecDeque::new(),
            pending: HashSet::new(),
            capacity: ICON_CACHE_CAPACITY,
        }
    }

    fn get(&mut self, key: &str) -> Option<Arc<OwnedIcon>> {
        let icon = self.cache.get(key).cloned()?;
        self.order.retain(|k| k != key);
        self.order.push_back(key.to_string());
        Some(icon)
    }

    fn insert(&mut self, key: String, icon: Arc<OwnedIcon>) {
        if self.cache.contains_key(&key) {
            self.order.retain(|k| k != &key);
        } else {
            while self.cache.len() >= self.capacity {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.cache.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.cache.insert(key, icon);
    }

    fn is_pending(&self, gen: u32, key: &str) -> bool {
        self.pending.contains(&(gen, key.to_string()))
    }

    fn mark_pending(&mut self, gen: u32, key: &str) {
        self.pending.insert((gen, key.to_string()));
    }

    fn finish_pending(&mut self, gen: u32, key: &str) {
        self.pending.remove(&(gen, key.to_string()));
    }

    fn advance_generation(&mut self) {
        // 旧代际的后台任务会被 generation 检查丢弃，对应 pending 登记一并清空。
        self.pending.clear();
    }

    fn remove_url_icons(&mut self) {
        self.cache.retain(|k, _| !k.starts_with("url:"));
        self.order.retain(|k| !k.starts_with("url:"));
    }

    fn clear(&mut self) {
        self.cache.clear();
        self.order.clear();
        self.pending.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.cache.len()
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

fn dpi_scale(dpi: u32) -> f32 {
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

fn px(dpi: u32, logical: f32) -> i32 {
    (logical * dpi_scale(dpi)).round() as i32
}

/// 离屏绘制使用的最小逻辑分辨率（96dpi 的 2 倍）。
/// 窗口仍按系统 DPI 的真实像素尺寸显示；自定义绘制先在至少 2 倍逻辑分辨率画布上
/// 画完后，再按面积平均缩回窗口像素。这样 GDI 无抗锯齿的圆角/圆/线条会被平滑，
/// 100% 缩放下相当于 2x2 超采样，高 DPI 下则始终按不低于 2x 逻辑栅格生成后缩放。
const RENDER_BASE_DPI: u32 = 192;

#[inline]
fn render_dpi_for(dpi: u32) -> u32 {
    dpi.max(RENDER_BASE_DPI)
}

/// 把窗口真实像素尺寸换算成离屏画布尺寸（至少 2x 逻辑面积）。
#[inline]
fn render_dim(actual: i32, actual_dpi: u32, render_dpi: u32) -> i32 {
    if actual <= 0 || actual_dpi == 0 || render_dpi == actual_dpi {
        return actual.max(0);
    }
    (((actual as i64 * render_dpi as i64) + (actual_dpi as i64) / 2) / actual_dpi as i64).max(1) as i32
}

#[inline]
fn scale_coord(v: i32, from_total: i32, to_total: i32) -> i32 {
    if from_total <= 0 || to_total <= from_total {
        return v;
    }
    (((v as i64 * to_total as i64) + (from_total as i64) / 2) / from_total as i64) as i32
}

#[inline]
fn scale_rect_to(src: RECT, from_w: i32, from_h: i32, to_w: i32, to_h: i32) -> RECT {
    RECT {
        left: scale_coord(src.left, from_w, to_w),
        top: scale_coord(src.top, from_h, to_h),
        right: scale_coord(src.right, from_w, to_w),
        bottom: scale_coord(src.bottom, from_h, to_h),
    }
}

/// 主窗口统一几何模型：一次计算得到顶栏、搜索框、模式切换、列表/标题栏、预览卡片、
/// 分界线、页脚与按钮矩形；布局与命中测试共用同一份结果，避免坐标散落在各处。
#[derive(Clone, Copy)]
struct MainLayout {
    topbar: RECT,
    header_divider_y: i32,
    edit: RECT,
    placeholder: RECT,
    search_icon: RECT,
    mode_switch: RECT,
    mode_normal: RECT,
    mode_files: RECT,
    footer: RECT,
    settings_btn: RECT,
    lock_btn: RECT,
    list_meta: RECT,
    list: RECT,
    preview: Option<RECT>,
    splitter: RECT,
}

impl MainLayout {
    fn compute(app: &App, w: i32, h: i32, dpi: u32) -> MainLayout {
        MainLayout::compute_geometry(
            w,
            h,
            dpi,
            preview_enabled_for(app),
            app.panel_width,
            app.show_details,
        )
    }

    fn compute_geometry(
        w: i32,
        h: i32,
        dpi: u32,
        preview_enabled: bool,
        panel_width: f32,
        show_details: bool,
    ) -> MainLayout {
        let w = w.max(1);
        let h = h.max(1);
        let topbar_h = px(dpi, TOPBAR_H);
        let footer_pt = h - px(dpi, FOOTER_H);
        let pad = px(dpi, CONTENT_PAD);

        let topbar = RECT { left: 0, top: 0, right: w, bottom: topbar_h };
        let header_divider_y = topbar_h - px(dpi, 1.0).max(1);

        let switch_w = px(dpi, MODE_SWITCH_W);
        let switch_h = px(dpi, MODE_SWITCH_H);
        let mode_switch = RECT {
            left: (w - pad - switch_w).max(pad),
            top: (topbar_h - switch_h) / 2,
            right: (w - pad).max(pad + switch_w),
            bottom: (topbar_h - switch_h) / 2 + switch_h,
        };
        let seg_pad = px(dpi, 3.0);
        let seg_mid = mode_switch.left + (mode_switch.right - mode_switch.left) / 2;
        let mode_normal = RECT {
            left: mode_switch.left + seg_pad,
            top: mode_switch.top + seg_pad,
            right: seg_mid,
            bottom: mode_switch.bottom - seg_pad,
        };
        let mode_files = RECT {
            left: seg_mid,
            top: mode_switch.top + seg_pad,
            right: mode_switch.right - seg_pad,
            bottom: mode_switch.bottom - seg_pad,
        };

        let edit_h = px(dpi, 44.0);
        let edit_left = px(dpi, 52.0);
        let edit_right = (mode_switch.left - px(dpi, 14.0)).max(edit_left + px(dpi, 80.0));
        let edit_top = (topbar_h - edit_h) / 2 + px(dpi, SEARCH_TEXT_OPTICAL_DY);
        let edit = RECT { left: edit_left, top: edit_top, right: edit_right, bottom: edit_top + edit_h };
        let placeholder = RECT {
            left: edit.left + px(dpi, 2.0),
            top: edit.top,
            right: edit.right - px(dpi, 2.0),
            bottom: edit.bottom,
        };
        let icon_sz = px(dpi, 28.0);
        let icon_top = (topbar_h - icon_sz) / 2;
        let search_icon = RECT {
            left: px(dpi, 16.0),
            top: icon_top,
            right: px(dpi, 16.0) + icon_sz,
            bottom: icon_top + icon_sz,
        };

        let footer = RECT { left: 0, top: footer_pt, right: w, bottom: h };
        let btn_h = px(dpi, 36.0);
        let btn_top = footer_pt + (px(dpi, FOOTER_H) - btn_h) / 2;
        let lock_w = px(dpi, 88.0);
        let set_w = px(dpi, 76.0);
        let right_margin = px(dpi, 12.0);
        let lock_btn = RECT {
            left: w - right_margin - lock_w,
            top: btn_top,
            right: w - right_margin,
            bottom: btn_top + btn_h,
        };
        let settings_btn = RECT {
            left: lock_btn.left - px(dpi, 4.0) - set_w,
            top: btn_top,
            right: lock_btn.left - px(dpi, 4.0),
            bottom: btn_top + btn_h,
        };

        let preview = if preview_enabled {
            let margin = pad;
            let top = topbar_h + px(dpi, 10.0);
            let bottom = (footer_pt - px(dpi, 10.0)).max(top + px(dpi, 80.0));
            let avail = (w - margin * 2).max(1);
            let max_logical = ((avail as f32 / dpi_scale(dpi).max(0.1)) * 0.55)
                .clamp(264.0, 420.0);
            let want = px(dpi, panel_width.clamp(264.0, max_logical));
            let pw = want.max(px(dpi, 264.0)).min(avail);
            Some(RECT { left: w - margin - pw, top, right: w - margin, bottom })
        } else {
            None
        };

        let splitter = match preview {
            Some(pr) => RECT {
                left: pr.left - px(dpi, 16.0),
                top: pr.top,
                right: pr.left,
                bottom: pr.bottom,
            },
            None => RECT { left: 0, top: 0, right: 0, bottom: 0 },
        };

        let list_left = pad;
        let list_right = match preview {
            Some(pr) => (pr.left - px(dpi, 16.0)).max(list_left + px(dpi, 120.0)),
            None => (w - pad).max(list_left + px(dpi, 120.0)),
        };
        let meta_top = topbar_h + px(dpi, 6.0);
        let list_top = meta_top + px(dpi, LIST_META_H);
        let list_bottom_limit = (footer_pt - px(dpi, 8.0)).max(list_top + px(dpi, 32.0));
        let row_h = list_row_height(dpi, show_details).max(1);
        let avail_h = (list_bottom_limit - list_top).max(row_h);
        let list_h = (avail_h / row_h) * row_h;
        let list_meta = RECT { left: list_left, top: meta_top, right: list_right, bottom: list_top };
        let list = RECT { left: list_left, top: list_top, right: list_right, bottom: list_top + list_h };

        MainLayout {
            topbar,
            header_divider_y,
            edit,
            placeholder,
            search_icon,
            mode_switch,
            mode_normal,
            mode_files,
            footer,
            settings_btn,
            lock_btn,
            list_meta,
            list,
            preview,
            splitter,
        }
    }

    /// 预览区底部操作按钮：打开 / 复制；本地文件另有在文件夹中显示（单独一行）。
    fn preview_buttons(&self, dpi: u32, files_mode: bool) -> Option<PreviewButtons> {
        let pr = self.preview?;
        let pad = px(dpi, 16.0);
        let gap = px(dpi, 8.0);
        let btn_h = px(dpi, 36.0);
        let bottom = pr.bottom - px(dpi, 14.0);
        let inner_w = (pr.right - pr.left - pad * 2).max(1);
        let left = pr.left + pad;
        let right = pr.right - pad;
        let top = bottom - btn_h;
        let split = |row_top: i32, ratio: f32| -> (RECT, RECT) {
            let avail = (inner_w - gap).max(1);
            let open_w = ((avail as f32) * ratio).round() as i32;
            let open = RECT { left, top: row_top, right: left + open_w, bottom: row_top + btn_h };
            let copy = RECT { left: open.right + gap, top: row_top, right, bottom: row_top + btn_h };
            (open, copy)
        };
        if files_mode {
            let reveal = RECT { left, top, right, bottom };
            let row1_top = reveal.top - gap - btn_h;
            let (open, copy) = split(row1_top, 0.54);
            Some(PreviewButtons { open, copy, reveal: Some(reveal) })
        } else {
            let (open, copy) = split(top, 0.58);
            Some(PreviewButtons { open, copy, reveal: None })
        }
    }
}

/// 预览区底部按钮矩形集合。
#[derive(Clone, Copy)]
struct PreviewButtons {
    open: RECT,
    copy: RECT,
    reveal: Option<RECT>,
}

/// 底部「设置」按钮矩形（位于「锁定」按钮左侧）。
fn settings_button_rect(client_w: i32, client_h: i32, dpi: u32) -> RECT {
    MainLayout::compute_geometry(client_w, client_h, dpi, false, 308.0, true).settings_btn
}

/// 底部右侧「锁定 / 已锁定」按钮的客户区矩形（也用于命中测试与重绘区域）。
fn lock_button_rect(client_w: i32, client_h: i32, dpi: u32) -> RECT {
    MainLayout::compute_geometry(client_w, client_h, dpi, false, 308.0, true).lock_btn
}

fn point_in_rect(pt: &POINT, rc: &RECT) -> bool {
    pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom
}

fn folder_path(csidl: u32) -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    let hr = unsafe {
        SHGetFolderPathW(ptr::null_mut(), csidl as i32, ptr::null_mut(), 0, buf.as_mut_ptr())
    };
    if hr != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// 通过 IShellLinkW + IPersistFile 解析 .lnk 的真实目标与工作目录（MS Learn「Shell Links」示例的 FFI 版本）。
/// 只读快捷方式内已保存的路径，不调用 Resolve 做网络/UI 搜索，避免拖慢启动扫描。
/// 快捷方式去重键：同一可执行文件带不同参数是不同入口（如 DaVinci Resolve 与 Proxy Generator 都指向 Resolve.exe，后者带 -pg）。
fn shortcut_dedupe_key(real_target: &str, arguments: &str) -> String {
    let args = arguments.trim().to_lowercase();
    if args.is_empty() {
        real_target.to_lowercase()
    } else {
        format!("{}\0{}", real_target.to_lowercase(), args)
    }
}

unsafe fn resolve_lnk(path: &PathBuf) -> Option<(String, String, String)> {
    const CLSID_SHELLLINK: GUID = GUID {
        data1: 0x0002_1401,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    const IID_ISHELLLINKW: GUID = GUID {
        data1: 0x0002_14F9,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    const IID_IPERSISTFILE: GUID = GUID {
        data1: 0x0000_010B,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    let p = wide(&path.to_string_lossy());
    let mut psl: *mut std::ffi::c_void = ptr::null_mut();
    let hr = CoCreateInstance(
        &CLSID_SHELLLINK,
        ptr::null_mut(),
        1, // CLSCTX_INPROC_SERVER
        &IID_ISHELLLINKW,
        &mut psl,
    );
    if hr < 0 || psl.is_null() {
        return None;
    }
    let vt = *(psl as *mut *const usize);
    let release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 =
        std::mem::transmute(*vt.add(2));
    let qi: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        *const GUID,
        *mut *mut std::ffi::c_void,
    ) -> i32 = std::mem::transmute(*vt.add(0));
    let get_path: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        *mut u16,
        i32,
        *mut std::ffi::c_void,
        u32,
    ) -> i32 = std::mem::transmute(*vt.add(3));
    let get_wd: unsafe extern "system" fn(*mut std::ffi::c_void, *mut u16, i32) -> i32 =
        std::mem::transmute(*vt.add(8));
    let get_args: unsafe extern "system" fn(*mut std::ffi::c_void, *mut u16, i32) -> i32 =
        std::mem::transmute(*vt.add(10));
    let mut out = None;
    let mut ppf: *mut std::ffi::c_void = ptr::null_mut();
    if qi(psl, &IID_IPERSISTFILE, &mut ppf) >= 0 && !ppf.is_null() {
        let pvt = *(ppf as *mut *const usize);
        let load: unsafe extern "system" fn(*mut std::ffi::c_void, *const u16, u32) -> i32 =
            std::mem::transmute(*pvt.add(5));
        let prel: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 =
            std::mem::transmute(*pvt.add(2));
        if load(ppf, p.as_ptr(), 0) >= 0 {
            let mut buf = [0u16; 520];
            if get_path(psl, buf.as_mut_ptr(), buf.len() as i32, ptr::null_mut(), 0) >= 0 {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
                if n > 0 {
                    let target = String::from_utf16_lossy(&buf[..n]);
                    let mut wbuf = [0u16; 520];
                    let wd = if get_wd(psl, wbuf.as_mut_ptr(), wbuf.len() as i32) >= 0 {
                        let wn = wbuf.iter().position(|&c| c == 0).unwrap_or(0);
                        String::from_utf16_lossy(&wbuf[..wn])
                    } else {
                        String::new()
                    };
                    let mut abuf = [0u16; 520];
                    let args = if get_args(psl, abuf.as_mut_ptr(), abuf.len() as i32) >= 0 {
                        let an = abuf.iter().position(|&c| c == 0).unwrap_or(0);
                        String::from_utf16_lossy(&abuf[..an])
                    } else {
                        String::new()
                    };
                    out = Some((target, wd, args));
                }
            }
        }
        prel(ppf);
    }
    release(psl);
    out
}

const SHORTCUT_SCAN_MAX_DEPTH: usize = 3;
const SHORTCUT_SCAN_MAX_ENTRIES: usize = 20_000;
const SHORTCUT_SCAN_MAX_FACTS: usize = 2_000;
const SHORTCUT_SCAN_SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    "venv",
    ".venv",
    "__pycache__",
    "site-packages",
];

struct ScanBudget {
    visited: usize,
    max_visited: usize,
    max_facts: usize,
}

impl ScanBudget {
    fn exhausted(&self, facts: usize) -> bool {
        self.visited >= self.max_visited || facts >= self.max_facts
    }
}

fn skip_scan_dir(name: &str) -> bool {
    SHORTCUT_SCAN_SKIP_DIRS
        .iter()
        .any(|d| name.eq_ignore_ascii_case(d))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ShortcutOrigin {
    StartMenu,
    Desktop,
    Extra,
}

struct ScannedShortcut {
    dedupe_key: String,
    name: String,
    origin: ShortcutOrigin,
    real_target: String,
    workdir: String,
    fact: Fact,
}

fn normalize_dedupe_text(s: &str) -> String {
    s.trim().trim_end_matches(['\\', '/']).to_lowercase()
}

/// 「卸载 / Uninstall」这类通用名称可能对应完全不同的程序，不参与按名称去重。
fn is_generic_shortcut_name(name: &str) -> bool {
    let n = name.trim().to_lowercase();
    n == "卸载"
        || n == "卸载程序"
        || n.starts_with("卸载 ")
        || n == "uninstall"
        || n == "uninstaller"
        || n.starts_with("uninstall ")
}

fn skip_scan_subdir(origin: ShortcutOrigin, depth: usize, name: &str) -> bool {
    if skip_scan_dir(name) {
        return true;
    }
    // 开始菜单 Programs\Startup 是开机启动项，不是常规应用入口；避免与主快捷方式重复，
    // 也避免保留 `--background` 这类启动项参数而丢掉正常启动入口。
    origin == ShortcutOrigin::StartMenu
        && depth <= 1
        && (name.eq_ignore_ascii_case("Startup") || name == "启动")
}

fn dedupe_scanned_shortcuts(entries: Vec<ScannedShortcut>) -> Vec<Fact> {
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut seen_name_origins: HashMap<String, ShortcutOrigin> = HashMap::new();
    let mut out = Vec::new();
    for entry in entries {
        let primary = format!("K:{}", entry.dedupe_key);
        if seen_keys.contains(&primary) {
            continue;
        }
        let name_key = entry.name.trim().to_lowercase();
        let generic = name_key.is_empty() || is_generic_shortcut_name(&name_key);
        let mut keys = vec![primary];
        let mut cross_origin_duplicate = false;
        if !generic {
            // 同名且真实目标相同：忽略参数差异（如 Adobe AE 桌面快捷方式带 `-m`）。
            if !entry.real_target.trim().is_empty() {
                keys.push(format!(
                    "NT:{}\0{}",
                    name_key,
                    normalize_dedupe_text(&entry.real_target)
                ));
            }
            // 同名且工作目录相同：MSI 广告式快捷方式可能解析出不同的 Installed 别名。
            if !entry.workdir.trim().is_empty() {
                keys.push(format!(
                    "NW:{}\0{}",
                    name_key,
                    normalize_dedupe_text(&entry.workdir)
                ));
            }
            // 桌面与开始菜单同名的应用入口视为重复（含主程序与启动器/辅助程序目标不一致的情况）。
            if entry.origin != ShortcutOrigin::Extra {
                if let Some(prev_origin) = seen_name_origins.get(&name_key) {
                    if *prev_origin != entry.origin {
                        cross_origin_duplicate = true;
                    }
                }
            }
        }
        if cross_origin_duplicate || keys.iter().any(|k| seen_keys.contains(k)) {
            continue;
        }
        for k in keys {
            seen_keys.insert(k);
        }
        if !generic && entry.origin != ShortcutOrigin::Extra {
            seen_name_origins
                .entry(name_key)
                .or_insert(entry.origin);
        }
        out.push(entry.fact);
    }
    out
}

fn walk(
    dir: &Path,
    origin: ShortcutOrigin,
    out: &mut Vec<ScannedShortcut>,
    depth: usize,
    budget: &mut ScanBudget,
) {
    use std::os::windows::fs::MetadataExt;
    // 附加目录可能指向文档/项目等大目录：限制递归深度、全局检查条目数与结果数，
    // 并跳过隐藏/系统/重解析点与依赖/构建目录，保证启动和保存都不会被扫描拖死。
    if depth > SHORTCUT_SCAN_MAX_DEPTH || budget.exhausted(out.len()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if budget.exhausted(out.len()) {
            break;
        }
        let path = entry.path();
        budget.visited += 1;
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let attrs = meta.file_attributes();
        // 不跟随 symlink / junction / 其它 reparse point（0x400）；隐藏（0x2）与系统（0x4）
        // 条目也不纳入扫描，避免把依赖缓存、版本库元数据等当成快捷方式。
        if attrs & (0x400 | 0x2 | 0x4) != 0 {
            continue;
        }
        if meta.is_dir() {
            let skip = path
                .file_name()
                .and_then(|s| s.to_str())
                .map(|name| skip_scan_subdir(origin, depth, name))
                .unwrap_or(false);
            if !skip {
                walk(&path, origin, out, depth + 1, budget);
            }
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_lowercase();
        if ext != "lnk" && ext != "exe" {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        // 跳过 macOS 元数据等隐藏文件（如 ._cache_xxx），避免污染默认列表
        if stem.is_empty() || stem.starts_with('.') {
            continue;
        }
        let name = stem.to_string();
        let target = path.to_string_lossy().to_string();
        let mut dedupe_key = target.to_lowercase();
        let mut real_target = String::new();
        let mut resolved_workdir = String::new();
        let mut keywords = vec![dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()];
        // .lnk：记录快捷方式本身用于启动（保留参数/工作目录），把解析出的真实目标与目录加入检索关键词。
        if ext == "lnk" {
            let folder = path.parent().unwrap_or(dir);
            if let Some((real, workdir, arguments)) = unsafe { resolve_lnk(&path) } {
                if !real.is_empty() {
                    dedupe_key = shortcut_dedupe_key(&real, &arguments);
                    real_target = real.clone();
                    keywords.push(real.clone());
                    if let Some(rstem) = PathBuf::from(&real)
                        .file_stem()
                        .and_then(|s| s.to_str())
                    {
                        if !rstem.is_empty() {
                            keywords.push(rstem.to_string());
                        }
                    }
                }
                resolved_workdir = workdir.clone();
                if !workdir.is_empty() && workdir != folder.to_string_lossy() {
                    keywords.push(workdir);
                }
            }
        } else {
            real_target = target.clone();
        }
        out.push(ScannedShortcut {
            dedupe_key,
            name: name.clone(),
            origin,
            real_target,
            workdir: resolved_workdir,
            fact: make_fact(target.clone(), name, target, "shortcut", keywords),
        });
    }
}

/// 扫描开始菜单、桌面及用户附加文件夹；`start_menu` / `desktop` 控制两类系统目录是否纳入。
pub fn scan_shortcuts(roots: &[PathBuf], start_menu: bool, desktop: bool) -> Vec<Fact> {
    let mut dirs: Vec<(PathBuf, ShortcutOrigin)> = Vec::new();
    let mut wanted: Vec<(u32, ShortcutOrigin)> = Vec::new();
    if start_menu {
        wanted.push((CSIDL_PROGRAMS, ShortcutOrigin::StartMenu));
        wanted.push((CSIDL_COMMON_PROGRAMS, ShortcutOrigin::StartMenu));
    }
    if desktop {
        wanted.push((CSIDL_DESKTOP, ShortcutOrigin::Desktop));
        wanted.push((CSIDL_COMMON_DESKTOPDIRECTORY, ShortcutOrigin::Desktop));
    }
    for (cs, origin) in wanted {
        if let Some(p) = folder_path(cs) {
            dirs.push((p, origin));
        }
    }
    dirs.extend(
        roots
            .iter()
            .cloned()
            .map(|p| (p, ShortcutOrigin::Extra)),
    );

    let mut facts = Vec::new();
    let mut budget = ScanBudget {
        visited: 0,
        max_visited: SHORTCUT_SCAN_MAX_ENTRIES,
        max_facts: SHORTCUT_SCAN_MAX_FACTS,
    };
    // IShellLinkW/IPersistFile 需要 COM；若调用线程已初始化（S_FALSE）则配对 CoUninitialize。
    let com_hr = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    for (dir, origin) in dirs {
        if budget.exhausted(facts.len()) {
            break;
        }
        // 根目录本身可能不可读或重复；按目录完整路径去重，避免用户重复添加同一目录。
        walk(&dir, origin, &mut facts, 0, &mut budget);
    }
    if com_hr >= 0 {
        unsafe { CoUninitialize() };
    }
    // 同一程序常同时出现在当前用户/所有用户开始菜单和桌面：按真实目标+参数、同名同目标、
    // 同名同工作目录、以及桌面/开始菜单同名入口去重，保留先扫到的（开始菜单优先）。
    dedupe_scanned_shortcuts(facts)
}
/// 修饰键位掩码：Win / Alt / Ctrl / Shift。
pub fn parse_modifiers(names: &[String]) -> u32 {
    let mut mods: u32 = 0;
    for n in names {
        match n.to_lowercase().as_str() {
            "win" => mods |= MOD_WIN,
            "alt" => mods |= MOD_ALT,
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" => mods |= MOD_SHIFT,
            _ => {}
        }
    }
    mods
}

/// 主键虚拟键码；当前默认 Space。
pub fn parse_vk(key: &str) -> u32 {
    match key.to_lowercase().as_str() {
        "space" => VK_SPACE as u32,
        k if k.len() == 1 => k.chars().next().unwrap().to_ascii_uppercase() as u32,
        _ => 0,
    }
}

/// 启动目标：程序 / 快捷方式走 ShellExecute；网址交给默认浏览器。
pub fn launch(target: &str, _kind: EntryKind) -> Result<(), String> {
    let op = wide("open");
    let target_w = wide(target);
    let rc = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            op.as_ptr(),
            target_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOW,
        )
    };
    if rc.is_null() || rc as usize <= 32 {
        return Err(format!("启动失败: {target}"));
    }
    Ok(())
}

/// 打开本地管理网页：确保后台 HTTP 服务已启动，再交给默认浏览器。
pub fn open_web_dashboard() -> Result<(), String> {
    let port = web::ensure_started();
    if port == 0 {
        return Err("本地管理网页启动失败：127.0.0.1:47820–47829 均被占用".to_string());
    }
    launch(&web::url(), EntryKind::Url)
}

/// 写出最新 MCP 接入配置（command 为当前 exe 绝对路径）。
fn write_mcp_config_file() -> Result<PathBuf, String> {
    let dir = ql_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "quicklaunch.exe".to_string());
    let value = serde_json::json!({
        "mcpServers": {
            "quicklaunch": {
                "command": exe,
                "args": ["mcp"],
                "env": {}
            }
        }
    });
    let path = dir.join("mcp-config.json");
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&value).unwrap_or_default(),
    )
    .map_err(|e| format!("写入 MCP 配置失败: {e}"))?;
    Ok(path)
}

/// 从 ICO 字节里选最合适的一张图创建 HICON（解析 ICONDIR/ICONDIRENTRY，兼容 DIB 与 PNG 条目）。
/// `desired > 0` 时按目标显示尺寸取最接近的条目（优先不小于目标，避免拿 256px 给系统缩小发糊），
/// `desired == 0` 时取最大条目。
unsafe fn load_icon_from_ico_sized(bytes: &[u8], desired: i32) -> isize {
    if bytes.len() < 22 {
        return 0;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    // ICO 可能是多尺寸（含 PNG 压缩的 256px）：按尺寸排序逐个尝试，
    // 任何一个 CreateIconFromResourceEx 失败就退回下一个，保证总能拿到可用图标。
    let mut candidates: Vec<(i32, usize, u32)> = Vec::new();
    for i in 0..count {
        let e = 6 + i * 16;
        if e + 16 > bytes.len() {
            break;
        }
        let size = u32::from_le_bytes([bytes[e + 8], bytes[e + 9], bytes[e + 10], bytes[e + 11]]);
        let off = u32::from_le_bytes([bytes[e + 12], bytes[e + 13], bytes[e + 14], bytes[e + 15]]) as usize;
        let w = if bytes[e] == 0 { 256 } else { bytes[e] as i32 };
        if size > 0 && off + size as usize <= bytes.len() {
            candidates.push((w, off, size));
        }
    }
    if desired > 0 {
        candidates.sort_by_key(|&(w, _, _)| ((w - desired).abs(), if w < desired { 1 } else { 0 }));
    } else {
        candidates.sort_by(|a, b| b.0.cmp(&a.0));
    }
    for &(_, off, size) in &candidates {
        let hicon = CreateIconFromResourceEx(
            bytes.as_ptr().add(off),
            size,
            1,
            0x0003_0000,
            0,
            0,
            0,
        ) as isize;
        if hicon != 0 {
            return hicon;
        }
    }
    0
}

unsafe fn load_icon_from_ico(bytes: &[u8]) -> isize {
    load_icon_from_ico_sized(bytes, 0)
}

unsafe fn load_ico_file(path: &PathBuf) -> isize {
    match std::fs::read(path) {
        Ok(bytes) => load_icon_from_ico(&bytes),
        Err(_) => 0,
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    // FNV-1a 64 当文件名，稳定且无额外依赖
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn url_icon_cache_path(url: &str) -> PathBuf {
    ql_data_dir()
        .join("icons")
        .join(format!("{:016x}.ico", fnv1a_64(url.as_bytes())))
}

/// host 级 favicon 缓存：同一站点下的多个网址共用一个图标，只下载一次。
fn host_icon_cache_path(host: &str) -> PathBuf {
    ql_data_dir()
        .join("icons")
        .join(format!("host-{:016x}.ico", fnv1a_64(host.as_bytes())))
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    let host = host.rsplit('@').next().unwrap_or(host);
    if host.is_empty() {
        None
    } else {
        // 域名大小写不敏感；统一小写，作为 host 去重与缓存键
        Some(host.to_ascii_lowercase())
    }
}

/// 已有缓存返回可读取的路径：先查旧版按完整 URL 的缓存，再查 host 级共享缓存。
fn favicon_cache_path(url: &str) -> Option<PathBuf> {
    let url_cache = url_icon_cache_path(url);
    if url_cache.is_file() {
        return Some(url_cache);
    }
    let host = host_of(url)?;
    let host_cache = host_icon_cache_path(&host);
    if host_cache.is_file() {
        Some(host_cache)
    } else {
        None
    }
}

fn remove_favicon_cache(url: &str) {
    let _ = std::fs::remove_file(url_icon_cache_path(url));
    if let Some(host) = host_of(url) {
        let _ = std::fs::remove_file(host_icon_cache_path(&host));
    }
}

/// favicon 拉取状态：同一 host 同时只拉一次；失败的 host 本次运行内不再自动重试，
/// 由用户点「刷新图标」显式清除失败记录后再试。
#[derive(Default)]
struct FaviconTracker {
    active_hosts: HashSet<String>,
    failed_hosts: HashSet<String>,
}

impl FaviconTracker {
    fn begin(&mut self, host: &str) -> bool {
        if self.failed_hosts.contains(host) || !self.active_hosts.insert(host.to_string()) {
            return false;
        }
        true
    }

    fn finish(&mut self, host: &str, ok: bool) {
        self.active_hosts.remove(host);
        if !ok {
            self.failed_hosts.insert(host.to_string());
        }
    }

    fn clear_failure(&mut self, host: &str) {
        self.failed_hosts.remove(host);
    }
}

static FAVICON_TRACKER: OnceLock<Mutex<FaviconTracker>> = OnceLock::new();
fn favicon_tracker() -> &'static Mutex<FaviconTracker> {
    FAVICON_TRACKER.get_or_init(|| Mutex::new(FaviconTracker::default()))
}

/// 后台拉取网站 favicon：用系统自带 curl，限时 4 秒、限 64KB，成功后写 host 级缓存并通知窗口重绘。
/// 不阻塞 UI 线程；失败或拉取期间保持默认地球图标，同一站点本次运行只尝试一次。
/// 注意：保存设置时可能一次新增很多网址，不能让每个网址都直接起一个控制台进程——
/// curl 是控制台程序，未设置 CREATE_NO_WINDOW 时 Windows 会为每次调用弹出 cmd 黑窗。
/// 这里统一走「最多 4 个隐藏窗口 worker + 任务队列」，既不弹窗也避免几十个进程同时抢占 CPU。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const FAVICON_WORKERS_MAX: usize = 4;
struct FaviconJob {
    hwnd_val: usize,
    url: String,
    host: String,
}
static FAVICON_QUEUE: Mutex<VecDeque<FaviconJob>> = Mutex::new(VecDeque::new());
static FAVICON_WORKERS: AtomicUsize = AtomicUsize::new(0);

fn ensure_favicon_worker() {
    loop {
        let cur = FAVICON_WORKERS.load(Ordering::SeqCst);
        if cur >= FAVICON_WORKERS_MAX {
            return;
        }
        if FAVICON_WORKERS
            .compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            std::thread::spawn(favicon_worker_loop);
            return;
        }
    }
}

fn favicon_worker_loop() {
    loop {
        let job = FAVICON_QUEUE
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front());
        match job {
            Some(job) => {
                let ok = fetch_favicon_blocking(&job.url, &job.host);
                if let Ok(mut tracker) = favicon_tracker().lock() {
                    tracker.finish(&job.host, ok);
                }
                if ok {
                    unsafe {
                        PostMessageW(job.hwnd_val as HWND, WM_APP_ICON, 0, 0);
                    }
                }
            }
            None => {
                FAVICON_WORKERS.fetch_sub(1, Ordering::SeqCst);
                // 退出前再确认一次，避免和刚入队的新任务擦肩而过。
                let has_more = FAVICON_QUEUE
                    .lock()
                    .map(|q| !q.is_empty())
                    .unwrap_or(false);
                if has_more {
                    ensure_favicon_worker();
                }
                return;
            }
        }
    }
}

fn spawn_favicon_fetch(hwnd: HWND, url: String) {
    let url = url.trim().to_string();
    if url.is_empty() || favicon_cache_path(&url).is_some() {
        return;
    }
    let Some(host) = host_of(&url) else {
        return;
    };
    let accepted = match favicon_tracker().lock() {
        Ok(mut tracker) => tracker.begin(&host),
        Err(_) => return,
    };
    if !accepted {
        return;
    }
    let pushed = match FAVICON_QUEUE.lock() {
        Ok(mut q) => {
            q.push_back(FaviconJob {
                hwnd_val: hwnd as usize,
                url,
                host: host.clone(),
            });
            true
        }
        Err(_) => false,
    };
    if !pushed {
        if let Ok(mut tracker) = favicon_tracker().lock() {
            tracker.active_hosts.remove(&host);
        }
        return;
    }
    ensure_favicon_worker();
}

fn fetch_favicon_blocking(url: &str, host: &str) -> bool {
    let cache = host_icon_cache_path(host);
    let scheme = if url.starts_with("http://") { "http" } else { "https" };
    let fav_url = format!("{scheme}://{host}/favicon.ico");
    if let Some(dir) = cache.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = cache.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let status = std::process::Command::new("curl.exe")
        .args([
            "-sS",
            "-L",
            "--fail",
            "--connect-timeout",
            "2",
            "--max-time",
            "4",
            "--max-filesize",
            "65536",
            "-A",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64)",
            "-o",
        ])
        .arg(&tmp)
        .arg(&fav_url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    // 只接受真正的 ICO 数据（防 HTML 错误页被当图标）
    let mut ok = false;
    if let Ok(st) = status {
        if st.success() {
            if let Ok(bytes) = std::fs::read(&tmp) {
                if bytes.len() > 22
                    && bytes[0] == 0
                    && bytes[1] == 0
                    && bytes[2] == 1
                    && bytes[3] == 0
                {
                    // Windows 上 rename 不能覆盖已存在的目标文件，先移除旧缓存
                    let _ = std::fs::remove_file(&cache);
                    if std::fs::rename(&tmp, &cache).is_ok() {
                        ok = true;
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    ok
}

/// SHGetImageList 返回的 IImageList 前 11 个虚表槽位（IUnknown + 直到 GetIcon）。
/// windows-sys 0.59 未生成 COM 接口定义，这里只需调用 GetIcon/Release，按 SDK 顺序声明最小前缀。
#[repr(C)]
struct IImageListVtblHead {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    add: usize,
    replace_icon: usize,
    set_overlay_image: usize,
    replace: usize,
    add_masked: usize,
    draw: usize,
    remove: usize,
    get_icon: usize,
}

const IID_IIMAGELIST: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0x46eb_5926,
    data2: 0x582e,
    data3: 0x4017,
    data4: [0x9f, 0xdf, 0xe8, 0x99, 0x8d, 0xaa, 0x09, 0x50],
};
const ILD_TRANSPARENT: u32 = 0x0000_0001;

/// 从系统 Shell 图像列表的指定尺寸档位（如 SHIL_EXTRALARGE=48px）取出图标。
unsafe fn shell_image_list_icon(index: i32, shil: i32) -> isize {
    if index < 0 {
        return 0;
    }
    let mut obj: *mut std::ffi::c_void = ptr::null_mut();
    let hr = SHGetImageList(shil, &IID_IIMAGELIST, &mut obj);
    if hr < 0 || obj.is_null() {
        return 0;
    }
    let vtbl = *(obj as *const *const IImageListVtblHead);
    if vtbl.is_null() {
        return 0;
    }
    let get_icon: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        i32,
        u32,
        *mut isize,
    ) -> i32 = std::mem::transmute((*vtbl).get_icon);
    let release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 =
        std::mem::transmute((*vtbl).release);
    let mut hicon: isize = 0;
    let hr2 = get_icon(obj, index, ILD_TRANSPARENT, &mut hicon);
    release(obj);
    if hr2 >= 0 {
        hicon
    } else {
        0
    }
}

/// 取 Shell 图标：优先 48px 的 extra-large 图像列表，结果列表/预览在 2x 超采样下按 40/48px 绘制，
/// 不再把 16px 小图标放大 2.5 倍导致发糊；失败时依次回退 32px large 与 16px small。
unsafe fn shell_icon_for_target(target: &str, attrs: u32, use_attrs: bool) -> isize {
    let w = wide(target);
    let attrs_flag = if use_attrs {
        SHGFI_USEFILEATTRIBUTES
    } else {
        0
    };
    let mut sfi: SHFILEINFOW = zeroed();
    let ok = SHGetFileInfoW(
        w.as_ptr(),
        attrs,
        &mut sfi,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_SYSICONINDEX | attrs_flag,
    );
    if ok != 0 {
        let h = shell_image_list_icon(sfi.iIcon, SHIL_EXTRALARGE as i32);
        if h != 0 {
            return h;
        }
    }
    for mode in [SHGFI_LARGEICON, SHGFI_SMALLICON] {
        let mut sfi: SHFILEINFOW = zeroed();
        let ok = SHGetFileInfoW(
            w.as_ptr(),
            attrs,
            &mut sfi,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | mode | attrs_flag,
        );
        if ok != 0 && !sfi.hIcon.is_null() {
            return sfi.hIcon as isize;
        }
    }
    0
}

/// 网址默认图标：站点没有 favicon、拉取中或拉取失败时显示内嵌地球图标；
/// 内嵌资源加载失败才回退到系统 .url 关联图标。
unsafe fn default_url_icon() -> isize {
    let icon = load_icon_from_ico_sized(DEFAULT_URL_ICON_BYTES, 64);
    if icon != 0 {
        return icon;
    }
    shell_icon_for_target("quicklaunch\\site.url", 0x80, true)
}

/// 按扩展名取系统文件图标（SHGFI_USEFILEATTRIBUTES 不访问磁盘，不走 Shell 解析路径）。
unsafe fn shell_icon_for_extension(ext: &str) -> isize {
    let fake_name = if ext.is_empty() {
        "quicklaunch\\qlicon".to_string()
    } else {
        format!("quicklaunch\\qlicon.{ext}")
    };
    shell_icon_for_target(&fake_name, 0x80, true)
}

/// 取快捷方式 / 程序对应的系统图标（Shell 会解析 .lnk 指向的目标）。
unsafe fn shell_icon_for(target: &str) -> isize {
    shell_icon_for_target(target, 0, false)
}

/// 某条结果的图标缓存键：本地文件按扩展名缓存通用图标（不触碰真实路径/网络盘），
/// 网址按 URL 缓存，程序按目标路径缓存。
pub fn item_icon_key(item: &Item) -> String {
    match item.fact.kind {
        EntryKind::File => {
            let ext = Path::new(&item.fact.target)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            format!("fileext:{ext}")
        }
        EntryKind::Url => format!("url:{}", item.fact.target),
        EntryKind::Program => format!("file:{}", item.fact.target),
    }
}

/// 把搜索结果预计算成自绘列表行（标题/详情/目录宽字符串 + 图标键），
/// populating 时一次性完成，后续绘制与滚动不再访问系统 API 或临时拼字符串。
pub fn build_list_row(scored: &ScoredItem) -> ListRowView {
    let item = &scored.item;
    let (dir_str, is_file) = if item.fact.kind == EntryKind::File {
        let dir = Path::new(&item.fact.target)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        (dir, true)
    } else {
        (String::new(), false)
    };
    // 本地文件模式的第一行已经是文件名，第二行显示所在目录（再拼标签/备注），
    // 避免把完整路径+文件名重复一遍，同目录下同名文件也能靠末尾目录区分。
    let detail = if is_file {
        let mut parts: Vec<String> = Vec::new();
        if !dir_str.is_empty() {
            parts.push(dir_str.clone());
        }
        if !item.annotation.tags.is_empty() {
            parts.push(format!("标签：{}", item.annotation.tags.join(", ")));
        }
        if let Some(note) = item
            .annotation
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("备注：{note}"));
        }
        parts.join("  ·  ")
    } else {
        entry_detail_line(&item.fact, &item.annotation)
    };
    ListRowView {
        title: wide(item.display_name()),
        detail: wide(&detail),
        dir: wide(&dir_str),
        is_file,
    }
}

struct IconJob {
    hwnd: usize,
    gen: u32,
    key: String,
}

/// 后台图标线程通过 WM_APP_ICON 回投的结果（lparam != 0）。
/// HICON 所有权在结果内，收到后过期/被拒时 Drop 自动 DestroyIcon。
struct IconResult {
    gen: u32,
    key: String,
    icon: OwnedIcon,
}

static ICON_QUEUE: Mutex<VecDeque<IconJob>> = Mutex::new(VecDeque::new());
static ICON_CV: Condvar = Condvar::new();
static ICON_WORKER_STARTED: AtomicBool = AtomicBool::new(false);
static ICON_LATEST_GEN: AtomicU32 = AtomicU32::new(0);

fn ensure_icon_worker() {
    if ICON_WORKER_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        std::thread::spawn(icon_worker_loop);
    }
}

fn icon_worker_loop() {
    loop {
        let job = {
            let mut q = match ICON_QUEUE.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            loop {
                if let Some(job) = q.pop_front() {
                    break job;
                }
                q = match ICON_CV.wait(q) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
        };
        if job.gen != ICON_LATEST_GEN.load(Ordering::SeqCst) {
            continue;
        }
        let draw_icon = unsafe {
            if let Some(ext) = job.key.strip_prefix("fileext:") {
                shell_icon_for_extension(ext)
            } else if let Some(url) = job.key.strip_prefix("url:") {
                let disk = match favicon_cache_path(url) {
                    Some(path) => {
                        let h = load_ico_file(&path);
                        if h == 0 {
                            // 缓存损坏：删掉后按缺图标处理，允许重新拉取
                            let _ = std::fs::remove_file(&path);
                        }
                        h
                    }
                    None => 0,
                };
                if disk != 0 {
                    disk
                } else {
                    spawn_favicon_fetch(job.hwnd as HWND, url.to_string());
                    default_url_icon()
                }
            } else if let Some(target) = job.key.strip_prefix("file:") {
                shell_icon_for(target)
            } else {
                0
            }
        };
        if job.gen != ICON_LATEST_GEN.load(Ordering::SeqCst) {
            drop(unsafe { OwnedIcon::from_raw(draw_icon) });
            continue;
        }
        let result = Box::new(IconResult {
            gen: job.gen,
            key: job.key,
            icon: unsafe { OwnedIcon::from_raw(draw_icon) },
        });
        let ptr = Box::into_raw(result) as isize;
        unsafe {
            if PostMessageW(job.hwnd as HWND, WM_APP_ICON, 0, ptr as LPARAM) == 0 {
                // Box/IconResult 析构，OwnedIcon 自动 DestroyIcon
                drop(Box::from_raw(ptr as *mut IconResult));
            }
        }
    }
}

fn request_icon_job(app: &mut App, key: &str) {
    if app.icon_store.get(key).is_some() {
        return;
    }
    let gen = app.icon_gen;
    if app.icon_store.is_pending(gen, key) {
        return;
    }
    app.icon_store.mark_pending(gen, key);
    if let Ok(mut q) = ICON_QUEUE.lock() {
        q.push_back(IconJob {
            hwnd: app.hwnd as usize,
            gen,
            key: key.to_string(),
        });
        ICON_CV.notify_one();
        ensure_icon_worker();
    } else {
        app.icon_store.finish_pending(gen, key);
    }
}

unsafe fn tray_add(hwnd: HWND, app: &mut App) -> bool {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = app.app_icon.as_ref().map(|i| i.raw()).unwrap_or(0) as HICON;
    let tip = "QuickLaunch · Win+Alt+Space";
    for (i, ch) in tip.encode_utf16().enumerate().take(127) {
        nid.szTip[i] = ch;
    }
    let ok = Shell_NotifyIconW(NIM_ADD, &nid) != 0;
    app.tray_added = ok;
    ok
}

unsafe fn tray_remove(hwnd: HWND, app: &mut App) {
    if !app.tray_added {
        return;
    }
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    Shell_NotifyIconW(NIM_DELETE, &nid);
    app.tray_added = false;
}

/// 自建主题弹出菜单（代替系统 #32768 菜单，避免系统灰边/默认菜单样式破坏主题）。
struct PopupMenuItem {
    id: usize,
    label: String,
    checked: bool,
    separator: bool,
}

struct PopupMenuRuntime {
    items: Vec<PopupMenuItem>,
    dpi: u32,
    rows: Vec<RECT>,
    selected: i32,
    result: usize,
    closed: bool,
    hover_tracking: bool,
}

unsafe fn current_menu_dpi() -> u32 {
    let app = APP_PTR as *mut App;
    if !app.is_null() {
        let dpi = (*app).dpi;
        if dpi >= 96 {
            return dpi;
        }
    }
    let dpi = GetDpiForSystem();
    if dpi == 0 { 96 } else { dpi.max(96) }
}

unsafe fn menu_label_width(dpi: u32, label: &str) -> i32 {
    let dc = CreateCompatibleDC(ptr::null_mut());
    if dc.is_null() {
        return px(dpi, 150.0);
    }
    let old = SelectObject(dc, FONT_LIST as HGDIOBJ);
    let w = wide(label);
    let mut sz: SIZE = zeroed();
    let ok = GetTextExtentPoint32W(dc, w.as_ptr(), w.len().saturating_sub(1) as i32, &mut sz);
    SelectObject(dc, old);
    DeleteDC(dc);
    if ok == 0 { px(dpi, 150.0) } else { sz.cx }
}

struct PopupMenuBuilder {
    items: Vec<PopupMenuItem>,
}

impl PopupMenuBuilder {
    fn new() -> Self {
        Self { items: Vec::new() }
    }

    fn add_item(&mut self, id: usize, label: &str, checked: bool) {
        self.items.push(PopupMenuItem {
            id,
            label: label.to_string(),
            checked,
            separator: false,
        });
    }

    fn add_separator(&mut self) {
        self.items.push(PopupMenuItem {
            id: 0,
            label: String::new(),
            checked: false,
            separator: true,
        });
    }

    /// 在指定屏幕坐标弹出菜单并阻塞到选择/关闭，返回命中的命令 ID（0 表示取消）。
    unsafe fn show(self, owner: HWND, x: i32, y: i32) -> usize {
        if self.items.is_empty() {
            return 0;
        }
        let dpi = current_menu_dpi();
        let pad_x = px(dpi, 6.0);
        let pad_y = px(dpi, 6.0);
        let row_h = px(dpi, 34.0);
        let sep_h = px(dpi, 9.0);
        let mut rows: Vec<RECT> = Vec::with_capacity(self.items.len());
        let mut content_w = px(dpi, 164.0);
        let mut cy = pad_y;
        for item in &self.items {
            let h = if item.separator { sep_h } else { row_h };
            rows.push(RECT {
                left: pad_x,
                top: cy,
                right: 0,
                bottom: cy + h,
            });
            if !item.separator {
                let w = px(dpi, 28.0) + menu_label_width(dpi, &item.label) + px(dpi, 12.0);
                content_w = content_w.max(w);
            }
            cy += h;
        }
        let width = content_w + pad_x * 2;
        let height = cy + pad_y;
        for r in rows.iter_mut() {
            r.right = width - pad_x;
        }

        // 贴着光标弹出，但完整限制在目标显示器工作区内。
        let mut wx = x;
        let mut wy = y;
        let probe = POINT { x, y };
        let mon = MonitorFromPoint(probe, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if !mon.is_null() && GetMonitorInfoW(mon, &mut mi) != 0 {
            let wa = mi.rcWork;
            if wx + width > wa.right {
                wx = (wa.right - width).max(wa.left);
            }
            if wy + height > wa.bottom {
                wy = (wa.bottom - height).max(wa.top);
            }
            if wx < wa.left {
                wx = wa.left;
            }
            if wy < wa.top {
                wy = wa.top;
            }
        }

        let class = popup_menu_class();
        let hinst = GetModuleHandleW(ptr::null());
        let mut rt = Box::new(PopupMenuRuntime {
            items: self.items,
            dpi,
            rows,
            selected: -1,
            result: 0,
            closed: false,
            hover_tracking: false,
        });
        let rt_ptr = &mut *rt as *mut PopupMenuRuntime;
        POPUP_MENU_OPEN.store(true, Ordering::SeqCst);
        let title = wide("");
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            wx,
            wy,
            width,
            height,
            owner,
            ptr::null_mut(),
            hinst,
            rt_ptr as *mut std::ffi::c_void,
        );
        if hwnd.is_null() {
            POPUP_MENU_OPEN.store(false, Ordering::SeqCst);
            return 0;
        }
        let radius = px(dpi, 10.0);
        let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius * 2, radius * 2);
        if !rgn.is_null() {
            // SetWindowRgn 成功后区域归系统所有，不要 DeleteObject。
            SetWindowRgn(hwnd, rgn, 1);
        }
        ShowWindow(hwnd, SW_SHOW);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            wx,
            wy,
            width,
            height,
            SWP_SHOWWINDOW,
        );
        if GetForegroundWindow() != hwnd {
            // 托盘图标右键等后台场景直接 SetForegroundWindow 可能被前台锁拦下，沿用主窗口的激活兜底。
            activate_window(hwnd, hwnd);
        }
        SetFocus(hwnd);
        SetCapture(hwnd);
        InvalidateRect(hwnd, ptr::null(), 0);
        UpdateWindow(hwnd);

        let mut msg: MSG = zeroed();
        while !rt.closed {
            let got = GetMessageW(&mut msg, ptr::null_mut(), 0, 0);
            if got <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let result = rt.result;
        if !rt.closed {
            DestroyWindow(hwnd);
        }
        POPUP_MENU_OPEN.store(false, Ordering::SeqCst);
        if IsWindowVisible(owner) != 0 {
            SetForegroundWindow(owner);
        }
        // rt（Box）在此随作用域正常释放；不要再手动 Box::from_raw 造成双重释放。
        result
    }
}

unsafe fn popup_menu_class() -> Vec<u16> {
    let class = wide("QuickLaunchPopupMenu");
    let hinst = GetModuleHandleW(ptr::null());
    let mut wc: WNDCLASSEXW = zeroed();
    wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    // CS_VREDRAW | CS_HREDRAW | CS_DROPSHADOW
    wc.style = 0x0001 | 0x0002 | 0x0002_0000;
    wc.lpfnWndProc = Some(popup_menu_wnd_proc);
    wc.hInstance = hinst;
    wc.hCursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
    wc.lpszClassName = class.as_ptr();
    let _ = RegisterClassExW(&wc);
    class
}

fn popup_hit_item(rt: &PopupMenuRuntime, pt: &POINT) -> i32 {
    for (i, row) in rt.rows.iter().enumerate() {
        if pt.x >= row.left
            && pt.x < row.right
            && pt.y >= row.top
            && pt.y < row.bottom
            && !rt.items[i].separator
        {
            return i as i32;
        }
    }
    -1
}

fn popup_move_selection(rt: &mut PopupMenuRuntime, delta: i32) {
    let n = rt.items.len() as i32;
    if n <= 0 {
        return;
    }
    let mut idx = if rt.selected < 0 {
        if delta > 0 { -1 } else { 0 }
    } else {
        rt.selected
    };
    for _ in 0..n {
        idx = (idx + delta).rem_euclid(n);
        if !rt.items[idx as usize].separator {
            rt.selected = idx;
            break;
        }
    }
}

unsafe fn paint_popup_menu(hwnd: HWND, rt: &PopupMenuRuntime) {
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let cw = rc.right;
    let ch = rc.bottom;
    let dpi = rt.dpi;
    let rdpi = render_dpi_for(dpi);
    let rw = render_dim(cw, dpi, rdpi);
    let rh = render_dim(ch, dpi, rdpi);
    let popup_frame = ptr::addr_of_mut!(FRAME_POPUP);
    if let Some((frame_scope, frame_dc)) = FrameScope::enter(popup_frame, hdc, rw, rh) {
        let rrc = RECT { left: 0, top: 0, right: rw, bottom: rh };
        FillRect(frame_dc, &rrc, BRUSH_CARD as HBRUSH);
        {
            let _font_scope = PaintFontScope::enter();
            ui_stroke_round(frame_dc, rrc, px(rdpi, 10.0), BRUSH_CARD, PEN_CARD_BORDER);
            for (i, item) in rt.items.iter().enumerate() {
                let row = scale_rect_to(rt.rows[i], cw, ch, rw, rh);
                if item.separator {
                    let cy = (row.top + row.bottom) / 2;
                    let line = RECT {
                        left: row.left + px(rdpi, 12.0),
                        top: cy,
                        right: row.right - px(rdpi, 12.0),
                        bottom: cy + px(rdpi, 1.0).max(1),
                    };
                    FillRect(frame_dc, &line, BRUSH_DIVIDER as HBRUSH);
                    continue;
                }
                if rt.selected == i as i32 {
                    ui_stroke_round(frame_dc, row, px(rdpi, 8.0), BRUSH_SELECTED, PEN_SELECTED_BORDER);
                }
                let mut tr = row;
                tr.left += px(rdpi, 28.0);
                tr.right -= px(rdpi, 12.0);
                if item.checked {
                    let mut cr = row;
                    cr.left += px(rdpi, 8.0);
                    cr.right = tr.left;
                    st_text(
                        frame_dc,
                        FONT_HINT,
                        COLOR_ACCENT,
                        "✓",
                        &mut cr,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                    );
                }
                st_text(
                    frame_dc,
                    FONT_LIST,
                    COLOR_TEXT,
                    &item.label,
                    &mut tr,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                );
            }
        }
        let dirty = if ps.rcPaint.right > ps.rcPaint.left && ps.rcPaint.bottom > ps.rcPaint.top {
            ps.rcPaint
        } else {
            rc
        };
        frame_commit_scaled(popup_frame, hdc, &dirty, cw, ch, false);
        drop(frame_scope);
    } else {
        FillRect(hdc, &rc, BRUSH_CARD as HBRUSH);
        ui_stroke_round(hdc, rc, px(dpi, 10.0), BRUSH_CARD, PEN_CARD_BORDER);
        for (i, item) in rt.items.iter().enumerate() {
            let row = rt.rows[i];
            if item.separator {
                let cy = (row.top + row.bottom) / 2;
                let line = RECT {
                    left: row.left + px(dpi, 12.0),
                    top: cy,
                    right: row.right - px(dpi, 12.0),
                    bottom: cy + 1,
                };
                FillRect(hdc, &line, BRUSH_DIVIDER as HBRUSH);
                continue;
            }
            if rt.selected == i as i32 {
                ui_stroke_round(hdc, row, px(dpi, 8.0), BRUSH_SELECTED, PEN_SELECTED_BORDER);
            }
            let mut tr = row;
            tr.left += px(dpi, 28.0);
            tr.right -= px(dpi, 12.0);
            if item.checked {
                let mut cr = row;
                cr.left += px(dpi, 8.0);
                cr.right = tr.left;
                st_text(
                    hdc,
                    FONT_HINT,
                    COLOR_ACCENT,
                    "✓",
                    &mut cr,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                );
            }
            st_text(
                hdc,
                FONT_LIST,
                COLOR_TEXT,
                &item.label,
                &mut tr,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
            );
        }
    }
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn popup_menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
        let rt = (*cs).lpCreateParams as *mut PopupMenuRuntime;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, rt as isize);
        return 0;
    }
    let rt = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupMenuRuntime;
    if rt.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_popup_menu(hwnd, &*rt);
            0
        }
        WM_MOUSEMOVE => {
            let pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            let idx = popup_hit_item(&*rt, &pt);
            if idx != (*rt).selected {
                (*rt).selected = idx;
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            if !(*rt).hover_tracking {
                (*rt).hover_tracking = true;
                let mut tme: TRACKMOUSEEVENT = zeroed();
                tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
                tme.dwFlags = TME_LEAVE;
                tme.hwndTrack = hwnd;
                TrackMouseEvent(&mut tme);
            }
            0
        }
        WM_MOUSELEAVE => {
            (*rt).hover_tracking = false;
            if (*rt).selected >= 0 {
                (*rt).selected = -1;
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            if pt.x < rc.left || pt.y < rc.top || pt.x >= rc.right || pt.y >= rc.bottom {
                (*rt).closed = true;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_LBUTTONUP => {
            let pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            let idx = popup_hit_item(&*rt, &pt);
            if idx >= 0 {
                let r = &mut *rt;
                r.result = r.items[idx as usize].id;
                r.closed = true;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            if vk == VK_ESCAPE {
                (*rt).closed = true;
                DestroyWindow(hwnd);
            } else if vk == VK_DOWN {
                popup_move_selection(&mut *rt, 1);
                InvalidateRect(hwnd, ptr::null(), 0);
            } else if vk == VK_UP {
                popup_move_selection(&mut *rt, -1);
                InvalidateRect(hwnd, ptr::null(), 0);
            } else if vk == VK_RETURN {
                let r = &mut *rt;
                if r.selected >= 0 {
                    r.result = r.items[r.selected as usize].id;
                }
                r.closed = true;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) as u32 == WA_INACTIVE && !(*rt).closed {
                (*rt).closed = true;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_KILLFOCUS => {
            if !(*rt).closed {
                (*rt).closed = true;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_NCDESTROY => {
            (*rt).closed = true;
            frame_surface_release(&mut *ptr::addr_of_mut!(FRAME_POPUP));
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// —— 颜色工具与 HSB 主题色选择弹窗 ——

/// 将标准 `0x00RRGGBB` 转为 HSB（H 0..360，S/V 0..1）。
fn rgb_to_hsb(rgb: u32) -> (f32, f32, f32) {
    let r = ((rgb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xFF) as f32 / 255.0;
    let b = (rgb & 0xFF) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        ((g - b) / delta).rem_euclid(6.0) * 60.0
    } else if (max - g).abs() <= 1e-6 {
        ((b - r) / delta + 2.0) * 60.0
    } else {
        ((r - g) / delta + 4.0) * 60.0
    };
    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h.clamp(0.0, 360.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// 将 HSB 转为标准 `0x00RRGGBB`。
fn hsb_to_rgb(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let h6 = h / 60.0;
    let x = c * (1.0 - (h6.rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match h6.floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let to_u8 = |f: f32| ((f + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    (to_u8(r) << 16) | (to_u8(g) << 8) | to_u8(b)
}

/// `0x00RRGGBB` -> GDI COLORREF（`0x00BBGGRR`）。
fn rgb_to_colorref(rgb: u32) -> u32 {
    ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF)
}

/// `#RRGGBBAA`（配置存储格式，AABBGGRR）-> 标准 RGB + 透明度。
fn rgb_alpha_from_argb(argb: u32) -> (u32, u8) {
    let rgb = ((argb & 0xFF) << 16) | (argb & 0xFF00) | ((argb >> 16) & 0xFF);
    (rgb, ((argb >> 24) & 0xFF) as u8)
}

/// 标准 RGB + 透明度 -> 旧版亚克力使用的 AABBGGRR。
fn rgb_argb_with_alpha(rgb: u32, alpha: u8) -> u32 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    ((alpha as u32) << 24) | (b << 16) | (g << 8) | r
}

/// 标准 RGB + 透明度 -> `#RRGGBBAA`。
fn tint_hex_from_rgb_alpha(rgb: u32, alpha: u8) -> String {
    format!(
        "#{:02X}{:02X}{:02X}{:02X}",
        (rgb >> 16) & 0xFF,
        (rgb >> 8) & 0xFF,
        rgb & 0xFF,
        alpha
    )
}

const CP_LOGICAL_W: f32 = 320.0;
const CP_LOGICAL_H: f32 = 402.0;

struct ColorPickerLayout {
    w: i32,
    h: i32,
    sv: RECT,
    hue: RECT,
    title: RECT,
    close: RECT,
    preview: RECT,
    hex: RECT,
    readout: RECT,
    cancel: RECT,
    ok: RECT,
}

fn cp_layout(dpi: u32) -> ColorPickerLayout {
    ColorPickerLayout {
        w: px(dpi, CP_LOGICAL_W),
        h: px(dpi, CP_LOGICAL_H),
        title: st_logical_rect(20.0, 16.0, 248.0, 24.0, dpi),
        close: st_logical_rect(278.0, 12.0, 22.0, 24.0, dpi),
        sv: st_logical_rect(20.0, 54.0, 242.0, 190.0, dpi),
        hue: st_logical_rect(278.0, 54.0, 22.0, 190.0, dpi),
        preview: st_logical_rect(20.0, 260.0, 72.0, 36.0, dpi),
        hex: st_logical_rect(104.0, 260.0, 196.0, 36.0, dpi),
        readout: st_logical_rect(20.0, 306.0, 280.0, 20.0, dpi),
        cancel: st_logical_rect(188.0, 350.0, 52.0, 32.0, dpi),
        ok: st_logical_rect(248.0, 350.0, 52.0, 32.0, dpi),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CpDrag {
    Sv,
    Hue,
}

struct ColorPickerRuntime {
    dpi: u32,
    h: f32,
    s: f32,
    v: f32,
    result: Option<u32>,
    closed: bool,
    drag: Option<CpDrag>,
    hover_tracking: bool,
    hot: u8,
    sv: RECT,
    hue: RECT,
    title: RECT,
    close: RECT,
    preview: RECT,
    hex: RECT,
    readout: RECT,
    cancel: RECT,
    ok: RECT,
}

fn cp_contains(r: &RECT, pt: &POINT) -> bool {
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

unsafe fn cp_fill_round_rgb(hdc: HDC, rc: RECT, radius: i32, rgb: u32) {
    let brush = CreateSolidBrush(rgb_to_colorref(rgb));
    if brush.is_null() {
        return;
    }
    ui_fill_round(hdc, rc, radius, brush as isize);
    DeleteObject(brush as HGDIOBJ);
}

unsafe fn cp_outline_round(hdc: HDC, rc: RECT, radius: i32, thickness: i32, rgb: u32) {
    let pen = CreatePen(PS_SOLID, thickness.max(1), rgb_to_colorref(rgb));
    if pen.is_null() {
        return;
    }
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(5) as HGDIOBJ);
    RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius * 2, radius * 2);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn cp_ellipse_outline(hdc: HDC, cx: i32, cy: i32, radius: i32, thickness: i32, rgb: u32) {
    let pen = CreatePen(PS_SOLID, thickness.max(1), rgb_to_colorref(rgb));
    if pen.is_null() {
        return;
    }
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(5) as HGDIOBJ);
    Ellipse(hdc, cx - radius, cy - radius, cx + radius, cy + radius);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// 把二维渐变绘制到圆角矩形内（通过 DIB 逐像素生成，再裁剪到圆角）。
unsafe fn cp_gradient_rect<F: Fn(i32, i32, i32, i32) -> u32>(
    hdc: HDC,
    rc: RECT,
    radius: i32,
    pixel: F,
) {
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let (mem, bmp, old_bmp, bits) = dib_create(w, h);
    if mem.is_null() || bits.is_null() {
        return;
    }
    let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let rgb = pixel(x, y, w, h);
            // DIB 内存为 BGRA，按小端 u32 读是 0xAARRGGBB。
            pixels[(y * w + x) as usize] = 0xFF00_0000 | (rgb & 0x00FF_FFFF);
        }
    }
    let saved = SaveDC(hdc);
    let rgn = CreateRoundRectRgn(rc.left, rc.top, rc.right + 1, rc.bottom + 1, radius * 2, radius * 2);
    if !rgn.is_null() {
        SelectClipRgn(hdc, rgn);
    }
    BitBlt(hdc, rc.left, rc.top, w, h, mem, 0, 0, SRCCOPY);
    RestoreDC(hdc, saved);
    if !rgn.is_null() {
        DeleteObject(rgn as HGDIOBJ);
    }
    let mut dc = mem;
    let mut bmp = bmp;
    let mut old_bmp = old_bmp;
    let mut bits = bits;
    dib_release(&mut dc, &mut bmp, &mut old_bmp, &mut bits);
}

unsafe fn cp_draw_sv_square(hdc: HDC, rc: RECT, hue: f32, rdpi: u32) {
    let radius = px(rdpi, 8.0);
    cp_gradient_rect(hdc, rc, radius, |x, y, w, h| {
        let s = if w > 1 { x as f32 / (w - 1) as f32 } else { 0.0 };
        let v = if h > 1 {
            1.0 - y as f32 / (h - 1) as f32
        } else {
            1.0
        };
        hsb_to_rgb(hue, s, v)
    });
    cp_outline_round(hdc, rc, radius, px(rdpi, 1.0).max(1), 0x3A3F47);
}

unsafe fn cp_draw_hue_bar(hdc: HDC, rc: RECT, rdpi: u32) {
    let radius = px(rdpi, 8.0);
    cp_gradient_rect(hdc, rc, radius, |_x, y, _w, h| {
        let hue = if h > 1 {
            y as f32 / (h - 1) as f32 * 359.999
        } else {
            0.0
        };
        hsb_to_rgb(hue, 1.0, 1.0)
    });
    cp_outline_round(hdc, rc, radius, px(rdpi, 1.0).max(1), 0x3A3F47);
}

unsafe fn cp_update_drag(rt: &mut ColorPickerRuntime, pt: &POINT) {
    match rt.drag {
        Some(CpDrag::Sv) => {
            let w = (rt.sv.right - rt.sv.left - 1).max(1) as f32;
            let h = (rt.sv.bottom - rt.sv.top - 1).max(1) as f32;
            rt.s = ((pt.x - rt.sv.left) as f32 / w).clamp(0.0, 1.0);
            rt.v = (1.0 - (pt.y - rt.sv.top) as f32 / h).clamp(0.0, 1.0);
        }
        Some(CpDrag::Hue) => {
            let h = (rt.hue.bottom - rt.hue.top - 1).max(1) as f32;
            rt.h = ((pt.y - rt.hue.top) as f32 / h * 360.0).clamp(0.0, 359.999);
        }
        None => {}
    }
}

unsafe fn cp_set_hot(rt: &mut ColorPickerRuntime, pt: &POINT) -> bool {
    let hot = if cp_contains(&rt.close, pt) {
        3
    } else if cp_contains(&rt.ok, pt) {
        2
    } else if cp_contains(&rt.cancel, pt) {
        1
    } else {
        0
    };
    if rt.hot != hot {
        rt.hot = hot;
        true
    } else {
        false
    }
}

unsafe fn paint_color_picker_body<F: Fn(RECT) -> RECT>(
    dc: HDC,
    rt: &ColorPickerRuntime,
    rdpi: u32,
    map: F,
) {
    let cur = hsb_to_rgb(rt.h, rt.s, rt.v);
    let mut title = map(rt.title);
    st_text(
        dc,
        FONT_LIST,
        COLOR_TEXT,
        "选择主题色",
        &mut title,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    if rt.hot == 3 {
        let close = map(rt.close);
        ui_stroke_round(
            dc,
            close,
            px(rdpi, 7.0),
            BRUSH_SELECTED,
            PEN_SELECTED_BORDER,
        );
    }
    let mut close = map(rt.close);
    st_text(
        dc,
        FONT_LIST,
        if rt.hot == 3 { COLOR_TEXT } else { COLOR_TEXT2 },
        "×",
        &mut close,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );

    let sv = map(rt.sv);
    cp_draw_sv_square(dc, sv, rt.h, rdpi);
    let sw = (sv.right - sv.left - 1).max(1) as f32;
    let sh = (sv.bottom - sv.top - 1).max(1) as f32;
    let mx = sv.left + (rt.s * sw) as i32;
    let my = sv.top + ((1.0 - rt.v) * sh) as i32;
    let mr = px(rdpi, 6.0).max(3);
    cp_ellipse_outline(dc, mx, my, mr, (mr / 2).max(2), 0x000000);
    cp_ellipse_outline(dc, mx, my, mr, (mr / 4).max(1), 0xFFFFFF);

    let hue = map(rt.hue);
    cp_draw_hue_bar(dc, hue, rdpi);
    let hh = (hue.bottom - hue.top - 1).max(1) as f32;
    let hy = hue.top + ((rt.h.rem_euclid(360.0) / 360.0) * hh) as i32;
    let thumb = st_rc(
        hue.left - px(rdpi, 4.0),
        hy - px(rdpi, 3.0),
        hue.right + px(rdpi, 4.0),
        hy + px(rdpi, 3.0),
    );
    cp_fill_round_rgb(dc, thumb, px(rdpi, 3.0), 0xFFFFFF);
    cp_outline_round(dc, thumb, px(rdpi, 3.0), px(rdpi, 1.0).max(1), 0x000000);

    let preview = map(rt.preview);
    cp_fill_round_rgb(dc, preview, px(rdpi, 8.0), cur);
    cp_outline_round(
        dc,
        preview,
        px(rdpi, 8.0),
        px(rdpi, 1.0).max(1),
        0x3A3F47,
    );
    let mut hex = map(rt.hex);
    let hex_text = format!("#{:06X}", cur);
    st_text(
        dc,
        FONT_LIST,
        COLOR_TEXT,
        &hex_text,
        &mut hex,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let mut readout = map(rt.readout);
    let hue_deg = (rt.h.round() as i32).rem_euclid(360);
    let s_pct = (rt.s * 100.0).round() as i32;
    let v_pct = (rt.v * 100.0).round() as i32;
    let readout_text = format!("H {hue_deg}°   S {s_pct}%   B {v_pct}%");
    st_text(
        dc,
        FONT_HINT,
        COLOR_TEXT3,
        &readout_text,
        &mut readout,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );

    let sep = map(st_rc(
        px(rt.dpi, 20.0),
        px(rt.dpi, 336.0),
        px(rt.dpi, 300.0),
        px(rt.dpi, 337.0),
    ));
    FillRect(dc, &sep, BRUSH_DIVIDER as HBRUSH);
    st_btn(dc, rdpi, map(rt.cancel), "取消", 0);
    st_btn(dc, rdpi, map(rt.ok), "确定", 1);
}

unsafe fn paint_color_picker(hwnd: HWND, rt: &ColorPickerRuntime) {
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let cw = rc.right;
    let ch = rc.bottom;
    let dpi = rt.dpi;
    let rdpi = render_dpi_for(dpi);
    let rw = render_dim(cw, dpi, rdpi);
    let rh = render_dim(ch, dpi, rdpi);
    let popup_frame = ptr::addr_of_mut!(FRAME_POPUP);
    if let Some((frame_scope, frame_dc)) = FrameScope::enter(popup_frame, hdc, rw, rh) {
        let rrc = RECT {
            left: 0,
            top: 0,
            right: rw,
            bottom: rh,
        };
        FillRect(frame_dc, &rrc, BRUSH_CARD as HBRUSH);
        {
            let _font_scope = PaintFontScope::enter();
            ui_stroke_round(
                frame_dc,
                rrc,
                px(rdpi, 12.0),
                BRUSH_CARD,
                PEN_CARD_BORDER,
            );
            paint_color_picker_body(frame_dc, rt, rdpi, |r| scale_rect_to(r, cw, ch, rw, rh));
        }
        let dirty = if ps.rcPaint.right > ps.rcPaint.left && ps.rcPaint.bottom > ps.rcPaint.top {
            ps.rcPaint
        } else {
            rc
        };
        frame_commit_scaled(popup_frame, hdc, &dirty, cw, ch, false);
        drop(frame_scope);
    } else {
        FillRect(hdc, &rc, BRUSH_CARD as HBRUSH);
        ui_stroke_round(
            hdc,
            rc,
            px(dpi, 12.0),
            BRUSH_CARD,
            PEN_CARD_BORDER,
        );
        paint_color_picker_body(hdc, rt, dpi, |r| r);
    }
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn color_picker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
        let rt = (*cs).lpCreateParams as *mut ColorPickerRuntime;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, rt as isize);
        return 0;
    }
    let rt = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ColorPickerRuntime;
    if rt.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let rt = &mut *rt;
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_color_picker(hwnd, rt);
            0
        }
        WM_MOUSEMOVE => {
            let pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            if rt.drag.is_some() {
                cp_update_drag(rt, &pt);
                InvalidateRect(hwnd, ptr::null(), 0);
            } else if cp_set_hot(rt, &pt) {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            if !rt.hover_tracking {
                rt.hover_tracking = true;
                let mut tme: TRACKMOUSEEVENT = zeroed();
                tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
                tme.dwFlags = TME_LEAVE;
                tme.hwndTrack = hwnd;
                TrackMouseEvent(&mut tme);
            }
            0
        }
        WM_MOUSELEAVE => {
            rt.hover_tracking = false;
            if rt.hot != 0 {
                rt.hot = 0;
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            if cp_contains(&rt.ok, &pt) {
                rt.result = Some(hsb_to_rgb(rt.h, rt.s, rt.v));
                rt.closed = true;
                DestroyWindow(hwnd);
                return 0;
            }
            if cp_contains(&rt.cancel, &pt) || cp_contains(&rt.close, &pt) {
                rt.closed = true;
                DestroyWindow(hwnd);
                return 0;
            }
            if cp_contains(&rt.sv, &pt) {
                rt.drag = Some(CpDrag::Sv);
                cp_update_drag(rt, &pt);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if cp_contains(&rt.hue, &pt) {
                rt.drag = Some(CpDrag::Hue);
                cp_update_drag(rt, &pt);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            if pt.x < rc.left || pt.y < rc.top || pt.x >= rc.right || pt.y >= rc.bottom {
                rt.closed = true;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_LBUTTONUP => {
            if rt.drag.take().is_some() {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            if vk == VK_ESCAPE {
                rt.closed = true;
                DestroyWindow(hwnd);
            } else if vk == VK_RETURN {
                rt.result = Some(hsb_to_rgb(rt.h, rt.s, rt.v));
                rt.closed = true;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) as u32 == WA_INACTIVE && !rt.closed {
                rt.closed = true;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_KILLFOCUS => {
            if !rt.closed {
                rt.closed = true;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_NCDESTROY => {
            rt.closed = true;
            frame_surface_release(&mut *ptr::addr_of_mut!(FRAME_POPUP));
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 弹出主题一致的 HSB 选色弹窗，阻塞到确定/取消；返回确定后的 `0x00RRGGBB`。
unsafe fn show_color_picker(
    owner: HWND,
    x: i32,
    y: i32,
    initial_rgb: u32,
) -> Option<u32> {
    let dpi = current_menu_dpi();
    let layout = cp_layout(dpi);
    let width = layout.w;
    let height = layout.h;
    let mut wx = x;
    let mut wy = y;
    let probe = POINT { x, y };
    let mon = MonitorFromPoint(probe, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if !mon.is_null() && GetMonitorInfoW(mon, &mut mi) != 0 {
        let wa = mi.rcWork;
        if wx + width > wa.right {
            wx = (wa.right - width).max(wa.left);
        }
        if wy + height > wa.bottom {
            wy = (wa.bottom - height).max(wa.top);
        }
        if wx < wa.left {
            wx = wa.left;
        }
        if wy < wa.top {
            wy = wa.top;
        }
    }

    let class = wide("QuickLaunchColorPicker");
    let hinst = GetModuleHandleW(ptr::null());
    let mut wc: WNDCLASSEXW = zeroed();
    wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    wc.style = 0x0001 | 0x0002 | 0x0002_0000;
    wc.lpfnWndProc = Some(color_picker_wnd_proc);
    wc.hInstance = hinst;
    wc.hCursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
    wc.lpszClassName = class.as_ptr();
    let _ = RegisterClassExW(&wc);

    let (h, s, v) = rgb_to_hsb(initial_rgb);
    let mut rt = Box::new(ColorPickerRuntime {
        dpi,
        h,
        s,
        v,
        result: None,
        closed: false,
        drag: None,
        hover_tracking: false,
        hot: 0,
        sv: layout.sv,
        hue: layout.hue,
        title: layout.title,
        close: layout.close,
        preview: layout.preview,
        hex: layout.hex,
        readout: layout.readout,
        cancel: layout.cancel,
        ok: layout.ok,
    });
    let rt_ptr = &mut *rt as *mut ColorPickerRuntime;
    POPUP_MENU_OPEN.store(true, Ordering::SeqCst);
    let title = wide("");
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        wx,
        wy,
        width,
        height,
        owner,
        ptr::null_mut(),
        hinst,
        rt_ptr as *mut std::ffi::c_void,
    );
    if hwnd.is_null() {
        POPUP_MENU_OPEN.store(false, Ordering::SeqCst);
        return None;
    }
    let radius = px(dpi, 12.0);
    let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius * 2, radius * 2);
    if !rgn.is_null() {
        SetWindowRgn(hwnd, rgn, 1);
    }
    ShowWindow(hwnd, SW_SHOW);
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        wx,
        wy,
        width,
        height,
        SWP_SHOWWINDOW,
    );
    if GetForegroundWindow() != hwnd {
        activate_window(hwnd, hwnd);
    }
    SetFocus(hwnd);
    SetCapture(hwnd);
    InvalidateRect(hwnd, ptr::null(), 0);
    UpdateWindow(hwnd);

    let mut msg: MSG = zeroed();
    while !rt.closed {
        let got = GetMessageW(&mut msg, ptr::null_mut(), 0, 0);
        if got <= 0 {
            break;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    let result = rt.result;
    if !rt.closed {
        DestroyWindow(hwnd);
    }
    POPUP_MENU_OPEN.store(false, Ordering::SeqCst);
    if IsWindowVisible(owner) != 0 {
        SetForegroundWindow(owner);
    }
    result
}

/// 启动时强制本进程使用深色应用模式（Win10 1903+ / Win11 uxtheme 序号导出）：
/// 135 = SetPreferredAppMode（2 = ForceDark），136 = FlushMenuThemes，104 = RefreshImmersiveColorPolicyState。
/// 这样 TrackPopupMenuEx 创建的系统菜单 (#32768) 直接走深色主题；属于系统未文档化接口，
/// 找不到导出或调用失败时不报错，菜单退回系统默认样式，不影响功能。
static UXTHEME_MODULE: OnceLock<Option<OwnedModule>> = OnceLock::new();

unsafe fn uxtheme_module() -> Option<&'static OwnedModule> {
    UXTHEME_MODULE
        .get_or_init(|| {
            let ux = LoadLibraryW(wide("uxtheme.dll").as_ptr());
            if ux.is_null() {
                None
            } else {
                Some(OwnedModule::from_raw(ux as isize))
            }
        })
        .as_ref()
}

unsafe fn init_dark_mode() {
    let Some(ux) = uxtheme_module() else {
        return;
    };
    let ux = ux.raw() as _;
    let set_preferred = GetProcAddress(ux, 135usize as *const u8);
    let flush_menu = GetProcAddress(ux, 136usize as *const u8);
    let refresh_policy = GetProcAddress(ux, 104usize as *const u8);
    if let Some(f) = set_preferred {
        let func: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
        func(2); // PreferredAppMode::ForceDark
    }
    if let Some(f) = refresh_policy {
        let func: unsafe extern "system" fn() = std::mem::transmute(f);
        func();
    }
    if let Some(f) = flush_menu {
        let func: unsafe extern "system" fn() = std::mem::transmute(f);
        func();
    }
}

/// 允许指定窗口及其拥有的弹出菜单使用系统深色主题（uxtheme 序号 133 AllowDarkModeForWindow）。
unsafe fn allow_dark_window(hwnd: HWND) {
    if let Some(ux) = uxtheme_module() {
        if let Some(f) = GetProcAddress(ux.raw() as _, 133usize as *const u8) {
            let func: unsafe extern "system" fn(HWND, i32) -> i32 = std::mem::transmute(f);
            func(hwnd, 1);
        }
    }
    let theme = wide("DarkMode_Explorer");
    SetWindowTheme(hwnd, theme.as_ptr(), ptr::null());
}

/// 托盘图标右键菜单：打开搜索 / 锁定常显 / 退出。
unsafe fn show_tray_menu(hwnd: HWND) {
    let app_ptr = APP_PTR as *mut App;
    let pinned = !app_ptr.is_null() && (*app_ptr).pinned;
    let mut menu = PopupMenuBuilder::new();
    menu.add_item(IDM_SHOW, "打开搜索", false);
    menu.add_item(
        IDM_LOCK,
        if pinned { "取消锁定常显" } else { "锁定常显" },
        pinned,
    );
    menu.add_item(IDM_SETTINGS, "设置…", false);
    menu.add_item(IDM_WEB, "管理网页（程序与网址）", false);
    menu.add_separator();
    menu.add_item(IDM_CLEAR_USAGE, "清空使用记录", false);
    menu.add_separator();
    menu.add_item(IDM_EXIT, "退出", false);
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    let cmd = menu.show(hwnd, pt.x, pt.y);
    match cmd {
        IDM_SHOW => {
            if !app_ptr.is_null() {
                show_launcher(hwnd, &mut *app_ptr);
            }
        }
        IDM_LOCK => {
            if !app_ptr.is_null() {
                (*app_ptr).pinned = !(*app_ptr).pinned;
                InvalidateRect(hwnd, ptr::null(), 1);
            }
        }
        IDM_SETTINGS => open_settings(hwnd),
        IDM_WEB => {
            let _ = open_web_dashboard();
        }
        IDM_CLEAR_USAGE => {
            if !app_ptr.is_null() {
                let msg = wide("将清空所有应用与网址的使用习惯记录，常用排序会恢复为默认顺序。是否继续？");
                let title = wide("QuickLaunch");
                let answer = MessageBoxW(
                    hwnd,
                    msg.as_ptr(),
                    title.as_ptr(),
                    MB_YESNO | MB_ICONQUESTION,
                );
                if answer == IDYES {
                    let _ = (*app_ptr).usage.clear_and_save();
                    refresh_list(&mut *app_ptr);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
        }
        IDM_EXIT => {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        _ => {}
    }
}

/// 托盘左键：隐藏→唤出（清空输入）；已显示→仅置前聚焦、不清输入；已在前台且未锁定→隐藏。
/// 合并 400ms 内连续事件，避免双击先唤出又立刻收起。
unsafe fn tray_left_click(hwnd: HWND, app: &mut App) {
    let now = Instant::now();
    if let Some(t) = TRAY_CLICK_AT {
        if now.duration_since(t).as_millis() < 400 {
            return;
        }
    }
    TRAY_CLICK_AT = Some(now);
    if IsWindowVisible(hwnd) == 0 {
        if !app.tray_added {
            tray_add(hwnd, app);
        }
        show_launcher(hwnd, app);
    } else if app.pinned || GetForegroundWindow() != hwnd {
        activate_window(hwnd, app.edit);
    } else {
        hide_launcher(hwnd);
    }
}

/// 把进程工作集里空闲的物理页交还系统（SetProcessWorkingSetSize(-1,-1)）。
/// 只在窗口隐藏或可见空闲 900ms 后调用，避免交互/滚动过程中触发缺页。
unsafe fn trim_working_set() {
    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
}

/// 重置空闲裁剪计时器：有交互就重新计时，确认空闲后再裁剪。
unsafe fn defer_idle_trim(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    // 可见时 900ms 无交互再裁剪；隐藏后后台收尾任务（如图标解码）完成的 60ms 内补裁剪。
    let delay = if IsWindowVisible(hwnd) != 0 { TRIM_IDLE_MS } else { 60 };
    SetTimer(hwnd, TIMER_TRIM, delay, None);
}

/// 检查外部（MCP/配置工具）写入的 reload.signal，有变化则重新加载配置。
unsafe fn check_external_reload(hwnd: HWND) {
    let stamp = std::fs::metadata(web::reload_signal_path())
        .and_then(|m| m.modified())
        .ok();
    if stamp.is_some() && stamp != LAST_RELOAD_STAMP {
        LAST_RELOAD_STAMP = stamp;
        let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if !app.is_null() {
            reload_from_disk(hwnd, &mut *app);
        }
    }
}

/// 隐藏启动器并释放仅用于当前展示的临时数据（结果、行缓存、图标引用、预览位图），
/// 同时取消挂起的搜索/图标/预览任务并裁剪工作集，让后台待机占用回到最低。
unsafe fn hide_launcher(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    ShowWindow(hwnd, SW_HIDE);
    KillTimer(hwnd, TIMER_TRIM);
    KillTimer(hwnd, TIMER_RELOAD);
    let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if !app.is_null() {
        let a = &mut *app;
        clear_preview(a);
        stop_caret_blink_timer(a);
        a.caret_blink_on = true;
        a.caret_last_activity = None;
        KillTimer(hwnd, TIMER_FILE_SEARCH);
        KillTimer(hwnd, TIMER_FILE_RETRY);
        KillTimer(hwnd, TIMER_FILE_TIMEOUT);
        KillTimer(hwnd, TIMER_SCROLL);
        KillTimer(hwnd, TIMER_COPY_FEEDBACK);
        a.copy_feedback_until = None;
        a.wheel_timer_active = false;
        a.file_gen = a.file_gen.wrapping_add(1);
        SEARCH_LATEST_GEN.store(a.file_gen, Ordering::SeqCst);
        a.icon_gen = a.icon_gen.wrapping_add(1);
        ICON_LATEST_GEN.store(a.icon_gen, Ordering::SeqCst);
        a.results.clear();
        a.results.shrink_to_fit();
        a.list_rows.clear();
        a.list_rows.shrink_to_fit();
        a.row_icon_keys.clear();
        a.row_icon_keys.shrink_to_fit();
        a.icons.clear();
        a.icons.shrink_to_fit();
        a.empty_hint_text.clear();
        a.selected_index = 0;
        a.top_index = 0;
    }
    // 隐藏时释放超采样离屏面，待机只保留轻量状态；下次唤出按需重建。
    frame_surface_release(&mut *ptr::addr_of_mut!(FRAME_MAIN));
    frame_surface_release(&mut *ptr::addr_of_mut!(FRAME_EDIT));
    frame_surface_release(&mut *ptr::addr_of_mut!(FRAME_PLACEHOLDER));
    trim_working_set();
    // 隐藏消息链（DefWindowProc / 输入法清理）返回后可能再触碰少量页面，60ms 后补一次空闲裁剪。
    SetTimer(hwnd, TIMER_TRIM, 60, None);
}

/// 显示启动器：按当前尺寸与目标显示器重新居中、清空输入、刷新默认列表、拿到前台焦点。
unsafe fn show_launcher(hwnd: HWND, app: &mut App) {
    if !app.tray_added {
        // 启动时 Explorer 尚未就绪等场景下补注册托盘图标
        tray_add(hwnd, app);
    }
    // 隐藏期间暂停了 reload 定时器：唤出时立即检查一次外部配置变更，再恢复轮询。
    check_external_reload(hwnd);
    SetTimer(hwnd, TIMER_RELOAD, 800, None);
    let mon = target_monitor(hwnd);
    center_on_monitor(hwnd, mon);
    app.search_mode = SearchMode::Normal;
    app.file_expected = 0;
    app.file_gen = app.file_gen.wrapping_add(1);
    app.file_retry_left = 0;
    app.file_autostart_attempted = false;
    KillTimer(hwnd, TIMER_FILE_RETRY);
    let empty = wide("");
    SetWindowTextW(app.edit, empty.as_ptr());
    app.ime_composing = false;
    refresh_list(app);
    // 状态全部更新完后合并为一次重绘：去掉各子窗口的 UpdateWindow 串联，
    // 主窗口与搜索框各自离屏合成后只提交一次。
    InvalidateRect(app.edit, ptr::null(), 0);
    if !app.placeholder.is_null() {
        InvalidateRect(app.placeholder, ptr::null(), 0);
    }
    InvalidateRect(hwnd, ptr::null(), 0);
    RedrawWindow(hwnd, ptr::null(), ptr::null_mut(), RDW_ALLCHILDREN | RDW_UPDATENOW);
    SHOWN_AT = Some(Instant::now());
    activate_window(hwnd, app.edit);
    reset_caret_blink(app);
    defer_idle_trim(hwnd);
}

/// 常见启动器定位：目标显示器工作区水平居中，纵向位于偏上但不贴顶的位置（剩余空间下 30%）。
/// 只改位置不改尺寸，因此每次唤出/尺寸变化后调用都会按最新窗口尺寸自适应。
/// 常见启动器默认位置：工作区内水平居中，纵向按剩余可移动空间的下 30% 处偏移
/// （视觉上位于屏幕偏上、但不贴顶；窗口或显示器尺寸变化时自动保持相对位置）。
fn launch_default_pos(wa: &RECT, w: i32, h: i32) -> (i32, i32) {
    let wa_w = (wa.right - wa.left).max(1);
    let wa_h = (wa.bottom - wa.top).max(1);
    let x = (wa.left + (wa_w - w) / 2).clamp(wa.left, (wa.right - w).max(wa.left));
    let y = (wa.top + (wa_h - h) * 3 / 10).clamp(wa.top, (wa.bottom - h).max(wa.top));
    (x, y)
}

unsafe fn center_on_monitor(hwnd: HWND, mon: HMONITOR) {
    if mon.is_null() {
        return;
    }
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) == 0 {
        return;
    }
    let mut wr: RECT = zeroed();
    if GetWindowRect(hwnd, &mut wr) == 0 {
        return;
    }
    let w = wr.right - wr.left;
    let h = wr.bottom - wr.top;
    let (x, y) = launch_default_pos(&mi.rcWork, w, h);
    SetWindowPos(
        hwnd,
        ptr::null_mut(),
        x,
        y,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

/// 把窗口整体夹回指定显示器的工作区，避免拖拽/改尺寸后落到屏幕外或压住任务栏。
unsafe fn clamp_to_monitor(hwnd: HWND, mon: HMONITOR) {
    if mon.is_null() {
        return;
    }
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) == 0 {
        return;
    }
    let mut wr: RECT = zeroed();
    if GetWindowRect(hwnd, &mut wr) == 0 {
        return;
    }
    let w = wr.right - wr.left;
    let h = wr.bottom - wr.top;
    let wa = mi.rcWork;
    let min_x = wa.left;
    let max_x = (wa.right - w).max(wa.left);
    let min_y = wa.top;
    let max_y = (wa.bottom - h).max(wa.top);
    let x = wr.left.clamp(min_x, max_x);
    let y = wr.top.clamp(min_y, max_y);
    if x != wr.left || y != wr.top {
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// 唤出时的目标显示器：用户拖拽锚定过的屏优先（仍存在时），否则跟随鼠标所在屏。
unsafe fn target_monitor(hwnd: HWND) -> HMONITOR {
    if ANCHOR_MONITOR != 0 {
        let m = ANCHOR_MONITOR as HMONITOR;
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut mi) != 0 {
            return m;
        }
        ANCHOR_MONITOR = 0; // 显示器已断开，退回鼠标所在屏
    }
    let mut pt: POINT = zeroed();
    if GetCursorPos(&mut pt) != 0 {
        let m = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if !m.is_null() {
            return m;
        }
    }
    MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
}

/// 处理 DPI 变化：更新 DPI、重建字体、套用系统建议矩形（可选）、重排子控件并重新居中。
unsafe fn apply_dpi_change(hwnd: HWND, app: &mut App, new_dpi: u32, suggested: Option<RECT>) {
    if new_dpi != 0 {
        app.dpi = new_dpi;
    }
    let dpi = app.dpi;
    // 先建新字体并切换给控件，再让旧字体的 OwnedFont 析构释放，避免删除仍被控件选中的 GDI 对象
    let old_fonts = if let Some(theme) = app.theme.as_mut() {
        Some(theme.rebuild_fonts(dpi))
    } else {
        app.theme = Some(UiTheme::new(dpi));
        None
    };
    if !app.edit.is_null() {
        SendMessageW(app.edit, WM_SETFONT, FONT_SEARCH as WPARAM, 1);
    }
    if !app.placeholder.is_null() {
        SendMessageW(app.placeholder, WM_SETFONT, FONT_SEARCH as WPARAM, 1);
    }
    if let Some((old, old_paint)) = old_fonts {
        drop(old);
        drop(old_paint);
    }
    if let Some(r) = suggested {
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    layout_window(hwnd, app);
    // 正在拖拽中（跨屏触发 DPI 变化）时不要重新居中，避免把窗口从鼠标下拽走；
    // 松手后的 WM_EXITSIZEMOVE 会夹回工作区，下次唤出再按常见方案居中。
    if !IN_MOVE_LOOP {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        center_on_monitor(hwnd, mon);
    }
    InvalidateRect(hwnd, ptr::null(), 1);
}

/// 按实际 DPI 取整后的字号像素高度，再按 `render_dpi / actual_dpi` 放大到超采样画布。
unsafe fn create_fonts(actual_dpi: u32, render_dpi: u32) -> (isize, isize, isize, isize, isize) {
    let family = wide("Microsoft YaHei UI");
    let mk_font = |pt: f32, weight: i32| -> isize {
        // 先按真实窗口 DPI 取整得到显示字号，再等比放大到超采样画布，缩回后字号不变。
        let logical_px = ((pt * actual_dpi as f32 / 72.0).round() as i32).max(1);
        let height = -(((logical_px as f32 * render_dpi as f32) / actual_dpi.max(1) as f32).round() as i32).max(1);
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            // 超采样画布使用灰度抗锯齿：在 2x 画布上栅格化后再面积平均缩回，
            // 既没有 ClearType 次像素彩边，又能得到比 1x 灰度更细的笔画过渡。
            ANTIALIASED_QUALITY as u32,
            (DEFAULT_PITCH as u32) | (FF_DONTCARE as u32),
            family.as_ptr(),
        ) as isize
    };
    (
        mk_font(14.0, FW_NORMAL as i32),
        // 透明表面只能用灰度抗锯齿；10.5–12pt 的雅黑粗体在灰度 AA 下笔画粘连发虚，
        // 改为常规字重，用字号和颜色区分层级（标题 10.5pt / 预览标题 12pt / 辅助 9pt）。
        mk_font(10.5, FW_NORMAL as i32),
        mk_font(10.5, FW_NORMAL as i32),
        mk_font(12.0, FW_NORMAL as i32),
        mk_font(9.0, FW_NORMAL as i32),
    )
}

// —— 本地文件检索：Everything IPC / Arke 命令行 API ——

fn is_everything_window_class(cls: &str) -> bool {
    cls == "EVERYTHING_TASKBAR_NOTIFICATION" || cls.starts_with("EVERYTHING_TASKBAR_NOTIFICATION_")
}

/// Everything 1.4 的窗口类是 `EVERYTHING_TASKBAR_NOTIFICATION`；
/// 1.5a 会追加实例后缀（如 `EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)`），必须按前缀枚举。
unsafe extern "system" fn find_everything_wnd_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut buf = [0u16; 128];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n > 0 {
        let cls = String::from_utf16_lossy(&buf[..n as usize]);
        if is_everything_window_class(&cls) {
            *(lparam as *mut HWND) = hwnd;
            return 0;
        }
    }
    1
}

unsafe fn find_everything_window() -> HWND {
    let mut found: HWND = ptr::null_mut();
    EnumWindows(
        Some(find_everything_wnd_proc),
        &mut found as *mut HWND as LPARAM,
    );
    found
}


fn first_existing_file(cands: &[PathBuf]) -> Option<PathBuf> {
    cands.iter().find(|p| p.is_file()).cloned()
}

/// 查找 Everything.exe：优先配置路径，其次默认安装目录（含 Everything 1.5a），
/// 最后扫描 Program Files 下以 Everything 开头的目录（兼容自定义/版本号目录名）。
fn find_everything_exe(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for key in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(v) = std::env::var_os(key) {
            let p = PathBuf::from(v);
            if !roots.iter().any(|r| r == &p) {
                roots.push(p);
            }
        }
    }
    if let Some(v) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(v).join("Programs"));
    }
    let exe_names = ["Everything.exe", "Everything64.exe", "Everything32.exe"];
    for root in &roots {
        for dir in ["Everything", "Everything 1.5a", "Everything 1.5", "Everything 1.4"] {
            let cands: Vec<PathBuf> = exe_names.iter().map(|e| root.join(dir).join(e)).collect();
            if let Some(p) = first_existing_file(&cands) {
                return Some(p);
            }
        }
    }
    for root in &roots {
        if let Ok(rd) = std::fs::read_dir(root) {
            let mut dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for dir in dirs {
                let name = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !name.starts_with("everything") {
                    continue;
                }
                let cands: Vec<PathBuf> = exe_names.iter().map(|e| dir.join(e)).collect();
                if let Some(p) = first_existing_file(&cands) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// 查找 arke.exe：优先配置路径，其次 `%LOCALAPPDATA%\Programs\Arke\arke.exe` 等默认位置。
fn find_arke_exe(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Some(v) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(v);
        cands.push(base.join("Programs").join("Arke").join("arke.exe"));
        cands.push(base.join("Arke").join("arke.exe"));
    }
    for key in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(v) = std::env::var_os(key) {
            let base = PathBuf::from(v).join("Arke");
            cands.push(base.join("arke.exe"));
            cands.push(base.join("Arke.exe"));
        }
    }
    first_existing_file(&cands)
}

/// 用 `-startup` 在后台拉起 Everything（不弹出搜索窗口，只驻留托盘提供 IPC）。
fn start_everything_background(exe: &Path) -> bool {
    Command::new(exe)
        .arg("-startup")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_ok()
}

/// 用 Arke 官方 `--background` 参数在后台启动（不开窗口、不抢焦点；单实例已有进程时由 Arke 自行处理）。
fn start_arke_background(exe: &Path) -> bool {
    Command::new(exe)
        .arg("--background")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_ok()
}

struct SearchReply {
    gen: u32,
    /// 该结果对应的查询串；用于在用户继续输入（变成该查询的延长前缀）时展示中间结果。
    query: String,
    /// `None` 表示旧版 Everything 路径已提交成功，结果随后由 WM_COPYDATA 回投。
    result: Option<Result<Vec<ScoredItem>, String>>,
    /// 旧版 Everything 路径的回复号；用于判断超时错误是否已被真实回复覆盖。
    legacy_msg: u32,
    /// true 表示这是已经完成排序与截断的最终文件列表，不再进入二次合并/排序。
    final_sorted: bool,
}

/// 解析 `arke.exe --api` 的 search 回复：`{"v":1,"hits":[{"path":...,"is_dir":...,"size":...}]}`；
/// 错误回复为 `{"v":1,"error":{"code":"unavailable",...}}`。
fn parse_arke_search_reply(stdout: &[u8], max_results: usize) -> Result<Vec<ScoredItem>, String> {
    let text = String::from_utf8_lossy(stdout);
    let Some(line) = text.lines().map(str::trim).filter(|l| !l.is_empty()).last() else {
        return Err("Arke 未返回搜索结果".to_string());
    };
    let value: serde_json::Value =
        serde_json::from_str(line).map_err(|e| format!("解析 Arke 返回内容失败：{e}"))?;
    if let Some(err) = value.get("error") {
        let code = err.get("code").and_then(|c| c.as_str()).unwrap_or("");
        if code == "unavailable" {
            return Err("Arke 搜索不可用：请确认 Arke 正在运行，并已开启「此电脑」搜索索引".to_string());
        }
        let message = err.get("message").and_then(|m| m.as_str()).unwrap_or(code);
        return Err(format!("Arke 搜索失败：{message}"));
    }
    let mut out = Vec::new();
    if let Some(hits) = value.get("hits").and_then(|h| h.as_array()) {
        for hit in hits {
            if out.len() >= max_results {
                break;
            }
            let Some(path) = hit.get("path").and_then(|p| p.as_str()) else {
                continue;
            };
            let path = path.trim();
            if path.is_empty() {
                continue;
            }
            let name = Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| path.to_string());
            out.push(ScoredItem {
                item: Item {
                    fact: Fact {
                        id: ItemId(format!("arke:{path}")),
                        kind: EntryKind::File,
                        name,
                        target: path.to_string(),
                        source: "Arke".to_string(),
                        keywords: Vec::new(),
                    },
                    annotation: Default::default(),
                },
                score: 0,
            });
        }
    }
    Ok(out)
}

fn run_arke_search(exe: &Path, request: &str, max_results: usize) -> Result<Vec<ScoredItem>, String> {
    use std::io::Write;
    let mut child = Command::new(exe)
        .arg("--api")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("启动 Arke 失败：{e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(request.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("等待 Arke 返回失败：{e}"))?;
    parse_arke_search_reply(&output.stdout, max_results)
}

enum SearchTask {
    Arke {
        exe: PathBuf,
    },
    Everything {
        ev: usize,
        reply_hwnd: usize,
        reply_msg: u32,
        /// 自动模式下 Everything 失败时的兜底 Arke 路径。
        fallback_arke: Option<PathBuf>,
        /// 用于并行补充中文拼音召回（Arke 开启时）；不要求 Everything 使用 Arke，仅补召回结果。
        arke_exe: Option<PathBuf>,
    },
    /// 非相关度文件排序（尤其日期/大小需要 stat）在后台 worker 完成，不在 UI 线程读磁盘元数据。
    Sort {
        candidates: Vec<ScoredItem>,
        sort: FileSort,
    },
}

struct SearchJob {
    hwnd: usize,
    gen: u32,
    query: String,
    max_results: usize,
    task: SearchTask,
}

static SEARCH_QUEUE: Mutex<VecDeque<SearchJob>> = Mutex::new(VecDeque::new());
static SEARCH_CV: Condvar = Condvar::new();
static SEARCH_WORKER_STARTED: AtomicBool = AtomicBool::new(false);
/// 最新搜索代际：排队/运行中的旧查询发现代际落后立即放弃（CLI 回退会终止旧子进程）。
static SEARCH_LATEST_GEN: AtomicU32 = AtomicU32::new(0);
/// 旧版 Everything（1.4 WM_COPYDATA）路径下由 Arke 补充的拼音召回结果，
/// 在发送 QUERYW 前写入，由主线程处理 WM_COPYDATA 回复时按 reply_msg 取走合并。
static LEGACY_PINYIN_EXTRAS: Mutex<Option<(u32, Vec<ScoredItem>)>> = Mutex::new(None);
static CLI_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn ensure_search_worker() {
    if SEARCH_WORKER_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        std::thread::spawn(search_worker_loop);
    }
}

fn search_worker_loop() {
    loop {
        let job = {
            let mut q = match SEARCH_QUEUE.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            loop {
                if let Some(job) = q.pop_front() {
                    break job;
                }
                q = match SEARCH_CV.wait(q) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
        };
        if job.gen != SEARCH_LATEST_GEN.load(Ordering::SeqCst) {
            continue;
        }
        let final_sorted = matches!(&job.task, SearchTask::Sort { .. });
        let result = match &job.task {
            SearchTask::Arke { exe } => run_arke_search_job(&job, exe),
            SearchTask::Everything {
                ev,
                reply_hwnd,
                reply_msg,
                fallback_arke,
                arke_exe,
            } => run_everything_search_job(
                &job,
                *ev,
                *reply_hwnd,
                *reply_msg,
                fallback_arke,
                arke_exe,
            ),
            SearchTask::Sort { candidates, sort } => {
                let mut sorted = candidates.clone();
                sort_file_results(&mut sorted, *sort);
                sorted.truncate(job.max_results);
                Some(Ok(sorted))
            }
        };
        // 旧版 Everything 提交成功后结果由 WM_COPYDATA 回投，这里不重复投递。
        let Some(result) = result else {
            continue;
        };
        let legacy_msg = match &job.task {
            SearchTask::Everything { reply_msg, .. } => *reply_msg,
            SearchTask::Arke { .. } | SearchTask::Sort { .. } => 0,
        };
        // 已完成的结果即使在用户继续输入后也回投：UI 仅在它仍是当前输入的前缀时显示，
        // 作为中间结果避免连续输入期间列表完全不刷新。
        let reply = Box::new(SearchReply {
            gen: job.gen,
            query: job.query.clone(),
            result: Some(result),
            legacy_msg,
            final_sorted,
        });
        let ptr = Box::into_raw(reply) as isize;
        unsafe {
            if PostMessageW(
                job.hwnd as HWND,
                WM_APP_SEARCH_RESULTS,
                job.gen as WPARAM,
                ptr as LPARAM,
            ) == 0
            {
                let _ = Box::from_raw(ptr as *mut SearchReply);
            }
        }
    }
}

/// Arke 常驻进程的命名管道名：`\\.\pipe\arke.<session>.<USERNAME>`（release 版，非便携模式）。
fn arke_pipe_name() -> Option<String> {
    let user = std::env::var("USERNAME").ok()?;
    if user.is_empty() {
        return None;
    }
    let mut session: u32 = 0;
    let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    if ok == 0 {
        return None;
    }
    Some(format!(r"\\.\pipe\arke.{session}.{user}"))
}

/// Arke 命名管道单次查询超时预算；超时后不再同步等待或回退 CLI。
const ARKE_PIPE_TIMEOUT_MS: u64 = 1200;

struct CloseOnDrop(windows_sys::Win32::Foundation::HANDLE);
impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null()
                && self.0 != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE
            {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

enum PipeIoError {
    Timeout,
    Cancelled,
    Io(u32),
}

/// 重叠 I/O 单次读写：等待期间按 25ms 分片检查代际，超时/过期时 CancelIoEx 并清理。
unsafe fn pipe_overlapped_transfer(
    handle: windows_sys::Win32::Foundation::HANDLE,
    event: windows_sys::Win32::Foundation::HANDLE,
    write_buf: &[u8],
    mut read_buf: Option<&mut [u8]>,
    is_write: bool,
    deadline: Instant,
    gen: Option<u32>,
) -> Result<u32, PipeIoError> {
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_IO_PENDING, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Threading::{ResetEvent, WaitForSingleObject};

    ResetEvent(event);
    let mut ov: OVERLAPPED = zeroed();
    ov.hEvent = event;
    let mut transferred: u32 = 0;
    let ok = if is_write {
        WriteFile(
            handle,
            write_buf.as_ptr(),
            write_buf.len() as u32,
            &mut transferred,
            &mut ov,
        )
    } else {
        let buf = read_buf
            .as_deref_mut()
            .ok_or(PipeIoError::Io(0))?;
        ReadFile(
            handle,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut transferred,
            &mut ov,
        )
    };
    if ok != 0 {
        return Ok(transferred);
    }
    let err = GetLastError();
    if err != ERROR_IO_PENDING {
        return Err(PipeIoError::Io(err));
    }
    loop {
        if let Some(g) = gen {
            if SEARCH_LATEST_GEN.load(Ordering::SeqCst) != g {
                let _ = CancelIoEx(handle, &ov as *const OVERLAPPED);
                return Err(PipeIoError::Cancelled);
            }
        }
        let now = Instant::now();
        if now >= deadline {
            let _ = CancelIoEx(handle, &ov as *const OVERLAPPED);
            return Err(PipeIoError::Timeout);
        }
        let slice = deadline
            .saturating_duration_since(now)
            .as_millis()
            .clamp(1, 25) as u32;
        match WaitForSingleObject(event, slice) {
            WAIT_OBJECT_0 => {
                transferred = 0;
                let done = GetOverlappedResult(handle, &ov as *const OVERLAPPED, &mut transferred, 0);
                if done != 0 {
                    return Ok(transferred);
                }
                let err = GetLastError();
                if err == ERROR_IO_PENDING {
                    continue;
                }
                return Err(PipeIoError::Io(err));
            }
            WAIT_TIMEOUT => continue,
            other => {
                let _ = CancelIoEx(handle, &ov as *const OVERLAPPED);
                return Err(PipeIoError::Io(other));
            }
        }
    }
}

/// 直连 Arke 常驻命名管道（不创建新进程）：发送 UTF-16LE 的 `api\0<JSON>\0`，读取 UTF-8 JSON 回复。
/// 返回 None 表示管道不可用/协议失败，需要回退 CLI；返回 Some 表示拿到了 Arke 的正式回复（含业务错误）。
/// 管道 I/O 使用重叠模式：连接/写入/读取共享总预算，超时或代际过期时取消，不会无限占住 worker。
fn run_arke_pipe_search(
    pipe: &str,
    request: &str,
    max_results: usize,
    gen: Option<u32>,
) -> Option<Result<Vec<ScoredItem>, String>> {
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    use windows_sys::Win32::System::Threading::CreateEventW;

    let deadline = Instant::now() + std::time::Duration::from_millis(ARKE_PIPE_TIMEOUT_MS);
    let wide_pipe = wide(pipe);
    let handle;
    loop {
        if let Some(g) = gen {
            if SEARCH_LATEST_GEN.load(Ordering::SeqCst) != g {
                return None;
            }
        }
        let h = unsafe {
            CreateFileW(
                wide_pipe.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if h != INVALID_HANDLE_VALUE {
            handle = h;
            break;
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_PIPE_BUSY {
            if Instant::now() >= deadline {
                return None;
            }
            unsafe {
                WaitNamedPipeW(wide_pipe.as_ptr(), 40);
            }
            continue;
        }
        if err == ERROR_FILE_NOT_FOUND {
            return None;
        }
        return None;
    }
    let _pipe_guard = CloseOnDrop(handle);
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if event.is_null() {
        return None;
    }
    let _event_guard = CloseOnDrop(event);

    let mut payload: Vec<u8> = Vec::with_capacity(64 + request.len() * 2);
    for ch in "api".encode_utf16() {
        payload.extend_from_slice(&ch.to_le_bytes());
    }
    payload.extend_from_slice(&0u16.to_le_bytes());
    for ch in request.encode_utf16() {
        payload.extend_from_slice(&ch.to_le_bytes());
    }
    payload.extend_from_slice(&0u16.to_le_bytes());

    let mut sent = 0usize;
    while sent < payload.len() {
        match unsafe {
            pipe_overlapped_transfer(
                handle,
                event,
                &payload[sent..],
                None,
                true,
                deadline,
                gen,
            )
        } {
            Ok(0) => return None,
            Ok(n) => sent += n as usize,
            Err(PipeIoError::Cancelled) => return None,
            Err(PipeIoError::Timeout) => {
                return Some(Err("Arke 管道搜索超时".to_string()))
            }
            Err(PipeIoError::Io(_)) => return None,
        }
    }

    let mut all: Vec<u8> = Vec::with_capacity(64 * 1024);
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Some(Err("Arke 管道搜索超时".to_string()));
        }
        let n = match unsafe {
            pipe_overlapped_transfer(
                handle,
                event,
                &[],
                Some(chunk.as_mut_slice()),
                false,
                deadline,
                gen,
            )
        } {
            Ok(n) => n as usize,
            Err(PipeIoError::Cancelled) => return None,
            Err(PipeIoError::Timeout) => {
                return Some(Err("Arke 管道搜索超时".to_string()))
            }
            Err(PipeIoError::Io(_)) => break,
        };
        if n == 0 {
            break;
        }
        if all.len() + n > 4 * 1024 * 1024 {
            return Some(Err("Arke 回复超过大小上限".to_string()));
        }
        all.extend_from_slice(&chunk[..n]);
        if serde_json::from_slice::<serde_json::Value>(&all).is_ok() {
            return Some(parse_arke_search_reply(&all, max_results));
        }
    }
    if all.is_empty() || serde_json::from_slice::<serde_json::Value>(&all).is_err() {
        return None;
    }
    Some(parse_arke_search_reply(&all, max_results))
}

/// CLI 回退：输出重定向到临时文件（避免管道写满死锁，也不需要每请求新建读线程），
/// 轮询子进程，发现代际已过期就立即终止。
fn run_arke_cli_job(
    exe: &Path,
    request: &str,
    max_results: usize,
    gen: u32,
) -> Option<Result<Vec<ScoredItem>, String>> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let tmp = std::env::temp_dir().join(format!(
        "ql_arke_{}_{}.json",
        std::process::id(),
        CLI_TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let out_file = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&tmp)
    {
        Ok(f) => f,
        Err(e) => return Some(Err(format!("启动 Arke 失败：{e}"))),
    };
    let out_child = match out_file.try_clone() {
        Ok(f) => f,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Some(Err(format!("启动 Arke 失败：{e}")));
        }
    };
    let mut child = match Command::new(exe)
        .arg("--api")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::from(out_child))
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Some(Err(format!("启动 Arke 失败：{e}")));
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(request.as_bytes());
    }
    let start = Instant::now();
    let status = loop {
        if SEARCH_LATEST_GEN.load(Ordering::SeqCst) != gen {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if start.elapsed().as_millis() > 3000 {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = std::fs::remove_file(&tmp);
                    return Some(Err("Arke 搜索超时".to_string()));
                }
                std::thread::sleep(std::time::Duration::from_millis(6));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&tmp);
                return Some(Err(format!("等待 Arke 返回失败：{e}")));
            }
        }
    };
    if SEARCH_LATEST_GEN.load(Ordering::SeqCst) != gen {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    let mut bytes = Vec::new();
    let mut file = out_file;
    let _ = file.seek(SeekFrom::Start(0));
    let _ = file.read_to_end(&mut bytes);
    let _ = std::fs::remove_file(&tmp);
    let _ = status;
    Some(parse_arke_search_reply(&bytes, max_results))
}

fn build_arke_request(query: &str, limit: usize) -> String {
    serde_json::json!({
        "v": 1,
        "cmd": "search",
        "query": query,
        "limit": limit.clamp(1, 1000),
        "scope": "computer"
    })
    .to_string()
}

/// 执行一次 Arke 查询：优先常驻命名管道，失败回退 CLI。
fn run_arke_query(
    exe: &Path,
    query: &str,
    limit: usize,
    gen: u32,
) -> Option<Result<Vec<ScoredItem>, String>> {
    let request = build_arke_request(query, limit);
    if let Some(pipe) = arke_pipe_name() {
        if let Some(res) = run_arke_pipe_search(&pipe, &request, limit, Some(gen)) {
            return Some(res);
        }
    }
    run_arke_cli_job(exe, &request, limit, gen)
}

/// Arke 查询管线：只负责召回候选池；原查询之外对纯 ASCII 短查询追加通配符缩写查询。
/// 统一去重/打分/排序在 `populate_file_results` 中完成。
/// 后端候选池上限：至少覆盖最终结果数，最多为后端单次查询允许上限。
fn file_pool_limit(max_results: usize, hard_cap: usize) -> usize {
    let want = clamp_max_results(max_results);
    want.saturating_mul(4).min(hard_cap.max(want)).max(want)
}

fn run_arke_search_job(job: &SearchJob, exe: &Path) -> Option<Result<Vec<ScoredItem>, String>> {
    let q = job.query.trim();
    let want = clamp_max_results(job.max_results);
    let short_ascii = query::is_ascii_alnum(q) && (2..=4).contains(&q.chars().count());
    let pool_limit = if short_ascii {
        MAX_RESULTS_LIMIT
    } else {
        file_pool_limit(want, MAX_RESULTS_LIMIT)
    };
    let first = match run_arke_query(exe, q, pool_limit, job.gen)? {
        Ok(items) => items,
        Err(msg) => return Some(Err(msg)),
    };
    let mut all = first;
    if let Some(pattern) = query::acronym_wildcard(q) {
        let wildcard_limit = want.saturating_mul(10).clamp(100, MAX_RESULTS_LIMIT);
        match run_arke_query(exe, &pattern, wildcard_limit, job.gen) {
            Some(Ok(more)) => all.extend(more),
            Some(Err(_)) => {}
            None => return None,
        }
    }
    Some(Ok(all))
}

fn everything_hit_to_scored(hit: everything::EverythingHit) -> Option<ScoredItem> {
    let path = hit.path.trim();
    if path.is_empty() {
        return None;
    }
    let name = if hit.name.trim().is_empty() {
        Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| path.to_string())
    } else {
        hit.name
    };
    Some(ScoredItem {
        item: Item {
            fact: Fact {
                id: ItemId(format!("everything:{path}")),
                kind: EntryKind::File,
                name,
                target: path.to_string(),
                source: "Everything".to_string(),
                keywords: Vec::new(),
            },
            annotation: Default::default(),
        },
        score: 0,
    })
}

/// 旧版 Everything WM_COPYDATA 查询（在后台 worker 线程调用，不阻塞 UI 线程）。
/// 成功时回复由 Everything 异步回投到主窗口，因此返回 Ok 后结果走 WM_COPYDATA。
fn run_everything_legacy_query(
    ev: usize,
    reply_hwnd: usize,
    reply_msg: u32,
    query: &str,
    max_results: usize,
) -> Result<(), String> {
    if ev == 0 {
        return Err("未检测到 Everything，请先启动 Everything".to_string());
    }
    let req = build_everything_query(
        reply_hwnd as u32,
        reply_msg,
        clamp_max_results(max_results) as u32,
        query,
    );
    let mut cds = COPYDATASTRUCT {
        dwData: 2usize, // EVERYTHING_IPC_COPYDATAQUERYW
        cbData: req.len() as u32,
        lpData: req.as_ptr() as *mut std::ffi::c_void,
    };
    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            ev as HWND,
            WM_COPYDATA,
            reply_hwnd as WPARAM,
            &mut cds as *mut COPYDATASTRUCT as LPARAM,
            SMTO_ABORTIFHUNG,
            1200,
            &mut result,
        )
    };
    if ok == 0 {
        Err("Everything 未响应，请检查 Everything 是否正常运行".to_string())
    } else {
        Ok(())
    }
}

/// 为 Everything 模式并行启动 Arke 拼音召回：仅当 Arke 命名管道可用时启用，
/// 不新起 CLI 进程；超时或不可用直接丢弃，不拖慢 Everything 主结果。
fn spawn_arke_pinyin_recall(
    arke_exe: &Option<PathBuf>,
    query: &str,
) -> Option<std::sync::mpsc::Receiver<Vec<ScoredItem>>> {
    if arke_exe.is_none() {
        return None;
    }
    if !query::is_ascii_alnum(query) || !(2..=8).contains(&query.chars().count()) {
        return None;
    }
    let pipe = arke_pipe_name()?;
    let q = query.to_string();
    let limit = if q.chars().count() <= 2 { 700 } else { 300 };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let request = build_arke_request(&q, limit);
        let items = match run_arke_pipe_search(&pipe, &request, limit, None) {
            Some(Ok(v)) => v,
            _ => Vec::new(),
        };
        let _ = tx.send(items);
    });
    Some(rx)
}

/// Everything 查询管线：主进程不加载 Everything3_x64.dll，统一走旧版 WM_COPYDATA IPC；
/// 查询在后台 worker 发送，回复由主窗口处理，主窗口带超时 watchdog。若 SDK3 实测确有必要，
/// 将来只允许放进外部 helper 进程，不能把 DLL 放回主进程。
fn run_everything_search_job(
    job: &SearchJob,
    ev: usize,
    reply_hwnd: usize,
    reply_msg: u32,
    fallback_arke: &Option<PathBuf>,
    arke_exe: &Option<PathBuf>,
) -> Option<Result<Vec<ScoredItem>, String>> {
    let q = job.query.trim();
    let recall_budget = if q.chars().count() >= 3 {
        PINYIN_RECALL_WAIT_LONG_MS
    } else {
        PINYIN_RECALL_WAIT_SHORT_MS
    };
    let pinyin_rx = spawn_arke_pinyin_recall(arke_exe, q);
    // 旧版 Everything 不支持拼音，先把并行的 Arke 拼音召回结果按 reply_msg 缓存，
    // 等主线程处理 WM_COPYDATA 回复时一并重排。
    // 注意：Everything 的回复可能在 SendMessageTimeout 返回之后才异步送达主线程，
    // 因此成功发出查询后不能清缓存，只能由 handle_everything_reply 按 reply_msg 取走。
    if let Ok(mut slot) = LEGACY_PINYIN_EXTRAS.lock() {
        *slot = None;
    }
    if let Some(rx) = pinyin_rx {
        let extras = rx
            .recv_timeout(std::time::Duration::from_millis(recall_budget))
            .unwrap_or_default();
        if !extras.is_empty() {
            if let Ok(mut slot) = LEGACY_PINYIN_EXTRAS.lock() {
                *slot = Some((reply_msg, extras));
            }
        }
    }
    match run_everything_legacy_query(ev, reply_hwnd, reply_msg, q, job.max_results) {
        Ok(()) => None,
        Err(legacy_err) => {
            if let Ok(mut slot) = LEGACY_PINYIN_EXTRAS.lock() {
                if slot.as_ref().map(|(m, _)| *m) == Some(reply_msg) {
                    *slot = None;
                }
            }
            if let Some(exe) = fallback_arke {
                if let Some(res) = run_arke_search_job(job, exe) {
                    return Some(res);
                }
                return None;
            }
            Some(Err(legacy_err))
        }
    }
}

fn spawn_search_job(hwnd: HWND, gen: u32, exe_query: &str, max_results: usize, task: SearchTask) {
    SEARCH_LATEST_GEN.store(gen, Ordering::SeqCst);
    if let Ok(mut q) = SEARCH_QUEUE.lock() {
        q.push_back(SearchJob {
            hwnd: hwnd as usize,
            gen,
            query: exe_query.to_string(),
            max_results,
            task,
        });
        SEARCH_CV.notify_one();
        ensure_search_worker();
    }
}

fn spawn_arke_search(hwnd: HWND, gen: u32, exe: &Path, query: &str, max_results: usize) {
    spawn_search_job(
        hwnd,
        gen,
        query,
        max_results,
        SearchTask::Arke {
            exe: exe.to_path_buf(),
        },
    );
}

fn start_everything_search(
    app: &mut App,
    ev: HWND,
    query: &str,
    fallback_arke: Option<PathBuf>,
    arke_exe: Option<PathBuf>,
) {
    app.file_seq = app.file_seq.wrapping_add(1) & 0x3fff;
    if app.file_seq == 0 {
        app.file_seq = 1;
    }
    let reply_msg = 0x5100u32 | app.file_seq as u32;
    // 先登记待收回复号：旧版 Everything 可能在 SendMessageTimeoutW 返回前就回投 WM_COPYDATA。
    app.file_expected = reply_msg;
    spawn_search_job(
        app.hwnd,
        app.file_gen,
        query,
        app.max_results,
        SearchTask::Everything {
            ev: ev as usize,
            reply_hwnd: app.hwnd as usize,
            reply_msg,
            fallback_arke,
            arke_exe,
        },
    );
    if !app.hwnd.is_null() {
        unsafe {
            SetTimer(app.hwnd, TIMER_FILE_TIMEOUT, EVERYTHING_REPLY_TIMEOUT_MS, None);
        }
    }
}

/// 防抖定时器到点后按当前配置真正发起后台查询。
unsafe fn dispatch_file_search(app: &mut App, query: &str) {
    let q = query.trim();
    if q.is_empty() || app.search_mode != SearchMode::Files {
        return;
    }
    match app.file_backend {
        FileBackend::Arke => {
            if let Some(exe) = find_arke_exe(&app.arke_path) {
                spawn_arke_search(app.hwnd, app.file_gen, &exe, q, app.max_results);
            }
        }
        FileBackend::Everything => {
            let ev = find_everything_window();
            if !ev.is_null() {
                let arke_exe = find_arke_exe(&app.arke_path);
                start_everything_search(app, ev, q, None, arke_exe);
            } else {
                show_list_placeholder(app, "未检测到 Everything，请先启动 Everything");
            }
        }
        FileBackend::Auto => {
            let ev = find_everything_window();
            let arke_exe = find_arke_exe(&app.arke_path);
            if !ev.is_null() {
                start_everything_search(app, ev, q, arke_exe.clone(), arke_exe);
            } else if let Some(exe) = arke_exe {
                spawn_arke_search(app.hwnd, app.file_gen, &exe, q, app.max_results);
            } else {
                show_list_placeholder(app, "未检测到 Everything 或 Arke，请启动其一");
            }
        }
    }
}

/// 拼装 Everything 旧版 QUERYW 请求（5 个 DWORD + UTF-16 搜索串 + NUL）。
fn build_everything_query(reply_hwnd: u32, reply_msg: u32, max_results: u32, query: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(20 + (query.len() + 1) * 2);
    for v in [reply_hwnd, reply_msg, 0u32, 0u32, max_results] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    for u in query.encode_utf16() {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    if end > bytes.len() {
        return None;
    }
    Some(u32::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
    ]))
}

fn read_wide_null(bytes: &[u8], off: usize) -> String {
    if off >= bytes.len() {
        return String::new();
    }
    let mut units: Vec<u16> = Vec::new();
    let mut i = off;
    while i + 1 < bytes.len() {
        let u = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

fn join_everything_path(path: &str, name: &str) -> String {
    if path.is_empty() {
        return name.to_string();
    }
    if name.is_empty() {
        return path.to_string();
    }
    if path.ends_with('\\') || path.ends_with('/') {
        format!("{path}{name}")
    } else {
        format!("{path}\\{name}")
    }
}

/// 解析 Everything LISTW 回复（7 个 DWORD 头 + numitems × 12 字节项 + 相对偏移的 UTF-16 串）。
fn parse_everything_list(bytes: &[u8], max_results: usize) -> Vec<ScoredItem> {
    if bytes.len() < 28 {
        return Vec::new();
    }
    let num_items = read_u32_le(bytes, 20).unwrap_or(0) as usize;
    let available = (bytes.len() - 28) / 12;
    let count = num_items.min(available).min(max_results);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = 28 + i * 12;
        let flags = read_u32_le(bytes, off).unwrap_or(0);
        let name_off = read_u32_le(bytes, off + 4).unwrap_or(0) as usize;
        let path_off = read_u32_le(bytes, off + 8).unwrap_or(0) as usize;
        let name = read_wide_null(bytes, name_off);
        let path = read_wide_null(bytes, path_off);
        let full = join_everything_path(&path, &name);
        if full.is_empty() {
            continue;
        }
        let display = if name.is_empty() {
            full.clone()
        } else {
            name
        };
        let item = Item {
            fact: Fact {
                id: ItemId(format!("everything:{full}")),
                kind: EntryKind::File,
                name: display,
                target: full,
                source: "Everything".to_string(),
                keywords: Vec::new(),
            },
            annotation: Default::default(),
        };
        out.push(ScoredItem { item, score: 0 });
        let _ = flags;
    }
    out
}

/// 解析收到的 Everything 旧版回复并刷新列表（重排与 Arke 共用同一匹配规则）。
unsafe fn handle_everything_reply(app: &mut App, cds: &COPYDATASTRUCT) {
    let reply = cds.dwData as u32;
    if app.file_expected == 0 || reply != app.file_expected {
        return;
    }
    app.file_expected = 0;
    KillTimer(app.hwnd, TIMER_FILE_TIMEOUT);
    let mut results = if cds.lpData.is_null() || cds.cbData < 28 {
        Vec::new()
    } else {
        let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
        parse_everything_list(bytes, file_pool_limit(app.max_results, MAX_RESULTS_LIMIT))
    };
    if let Ok(mut slot) = LEGACY_PINYIN_EXTRAS.lock() {
        if slot.as_ref().map(|(m, _)| *m) == Some(reply) {
            if let Some((_, extras)) = slot.take() {
                results.extend(extras);
            }
        }
    }
    let q = edit_query(app.edit);
    populate_file_results(app, &q, results, Some("未找到匹配的文件"));
}

/// 预览区“复制”按钮：图片复制图片数据（CF_DIB），网址复制网址，应用/文件复制路径或目标。
unsafe fn copy_preview_selection(hwnd: HWND, app: &mut App) {
    let files_mode = app.search_mode == SearchMode::Files;
    let target = if files_mode {
        if !app.preview_path.is_empty() {
            app.preview_path.clone()
        } else {
            selected_result_index(app)
                .and_then(|i| app.results.get(i))
                .map(|s| s.item.fact.target.clone())
                .unwrap_or_default()
        }
    } else {
        selected_result_index(app)
            .and_then(|i| app.results.get(i))
            .map(|s| s.item.fact.target.clone())
            .unwrap_or_default()
    };
    if target.trim().is_empty() {
        return;
    }
    let is_image = files_mode
        && Path::new(&target)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| is_image_extension(&e.to_ascii_lowercase()))
            .unwrap_or(false);
    let ok = if is_image {
        if copy_image_file_to_clipboard(&target) {
            true
        } else {
            copy_text_to_clipboard(&target)
        }
    } else {
        copy_text_to_clipboard(&target)
    };
    if ok {
        app.copy_feedback_until = Some(Instant::now());
        if !hwnd.is_null() {
            SetTimer(hwnd, TIMER_COPY_FEEDBACK, COPY_FEEDBACK_MS, None);
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

/// 用统一管道重建结果列表（普通模式与本地文件模式共用）：一次性生成虚拟列表行缓存，
/// 不再操作任何原生 ListBox；图标只查缓存，缺的后台补齐。
unsafe fn populate_results(
    app: &mut App,
    mut results: Vec<ScoredItem>,
    mut empty_text: Option<&str>,
) {
    if app.search_mode == SearchMode::Files {
        let before = results.len();
        if !app.include_network_drives {
            retain_local_file_results(&mut results, false);
        }
        if !app.excluded_paths.is_empty() {
            retain_excluding_paths(&mut results, &app.excluded_paths);
        }
        if before > 0 && results.is_empty() && empty_text.is_none() {
            empty_text = Some(if !app.excluded_paths.is_empty() {
                "未找到匹配的文件（已隐藏已排除项）"
            } else {
                "未找到匹配的文件（已隐藏网络驱动器结果）"
            });
        }
    }
    // 若新结果的首项与当前预览一致，保留预览内容，只重绘列表区域，
    // 避免连续输入/前缀中间结果导致预览面板反复清空与重新加载。
    let new_top_target = results
        .first()
        .map(|s| s.item.fact.target.clone())
        .unwrap_or_default();
    let keep_preview = !new_top_target.is_empty()
        && app.preview_enabled
        && app.search_mode == SearchMode::Files
        && app.preview_path == new_top_target;
    app.empty_hint_text = empty_text.unwrap_or("").to_string();
    app.results = results;
    app.selected_index = 0;
    app.top_index = 0;
    app.wheel_accum = 0;
    app.list_rows = app.results.iter().map(build_list_row).collect();
    app.row_icon_keys = app.results.iter().map(|s| item_icon_key(&s.item)).collect();
    app.icon_gen = app.icon_gen.wrapping_add(1);
    ICON_LATEST_GEN.store(app.icon_gen, Ordering::SeqCst);
    app.icon_store.advance_generation();
    app.icons = vec![None; app.results.len()];
    // 只为当前可见区（上下带少量预取）加载图标，避免结果很多时一次性占用大量句柄。
    ensure_visible_icons(app);
    if !keep_preview {
        clear_preview(app);
    }
    if !app.hwnd.is_null() {
        if keep_preview {
            invalidate_list_region(app);
        } else {
            // 只重绘结果列表、预览面板与页脚，不再整窗重绘（旧版亚克力下整窗重绘成本高）。
            invalidate_results_regions(app);
            if app.preview_enabled
                && app.search_mode == SearchMode::Files
                && !app.results.is_empty()
            {
                schedule_preview(app.hwnd);
            }
        }
    }
}

/// 文件结果排序选项的展示名（列表标题栏按钮 / 弹出菜单共用）。
fn file_sort_label(sort: FileSort) -> &'static str {
    match sort {
        FileSort::Relevance => "相关度",
        FileSort::Name => "名称",
        FileSort::Modified => "修改日期",
        FileSort::Created => "创建日期",
        FileSort::Size => "大小",
    }
}

const FILE_SORT_OPTIONS: [(FileSort, &str); 5] = [
    (FileSort::Relevance, "相关度（默认）"),
    (FileSort::Name, "名称（A→Z）"),
    (FileSort::Modified, "修改日期（新→旧）"),
    (FileSort::Created, "创建日期（新→旧）"),
    (FileSort::Size, "大小（大→小）"),
];

/// 文件结果按用户选择的排序方式原地重排。
/// 相关度由统一匹配器负责，这里保持原顺序；其他排序只读取一次元数据并在稳定排序中比较，
/// 避免在比较器里反复 stat 造成 O(n log n) 次磁盘访问。
fn sort_file_results(results: &mut Vec<ScoredItem>, sort: FileSort) {
    if sort == FileSort::Relevance || results.len() < 2 {
        return;
    }
    struct SortKey {
        item: ScoredItem,
        name_lc: String,
        name_len: usize,
        target_lc: String,
        modified: SystemTime,
        created: SystemTime,
        size: u64,
    }
    let need_meta = matches!(sort, FileSort::Modified | FileSort::Created | FileSort::Size);
    let mut keyed: Vec<SortKey> = results
        .drain(..)
        .map(|item| {
            let target = item.item.fact.target.trim().to_string();
            let meta = if need_meta {
                std::fs::metadata(&target).ok()
            } else {
                None
            };
            let modified = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let created = meta
                .as_ref()
                .and_then(|m| m.created().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let name_lc = item.item.display_name().to_lowercase();
            let name_len = name_lc.chars().count();
            let target_lc = target.to_lowercase();
            SortKey {
                item,
                name_lc,
                name_len,
                target_lc,
                modified,
                created,
                size,
            }
        })
        .collect();
    match sort {
        FileSort::Name => keyed.sort_by(|a, b| {
            a.name_lc
                .cmp(&b.name_lc)
                .then_with(|| a.name_len.cmp(&b.name_len))
                .then_with(|| a.target_lc.cmp(&b.target_lc))
        }),
        FileSort::Modified => keyed.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.name_lc.cmp(&b.name_lc))
                .then_with(|| a.target_lc.cmp(&b.target_lc))
        }),
        FileSort::Created => keyed.sort_by(|a, b| {
            b.created
                .cmp(&a.created)
                .then_with(|| a.name_lc.cmp(&b.name_lc))
                .then_with(|| a.target_lc.cmp(&b.target_lc))
        }),
        FileSort::Size => keyed.sort_by(|a, b| {
            b.size
                .cmp(&a.size)
                .then_with(|| a.name_lc.cmp(&b.name_lc))
                .then_with(|| a.target_lc.cmp(&b.target_lc))
        }),
        FileSort::Relevance => {}
    }
    *results = keyed.into_iter().map(|k| k.item).collect();
}

/// 把文件排序选择写回统一状态仓库（解析失败时不覆盖用户配置）。
fn persist_file_sort(sort: FileSort) {
    let _ = Repository::from_data_dir().update(|state| {
        if state.config.search.file_sort != sort {
            state.config.search.file_sort = sort;
        }
        Ok(())
    });
}

/// 把应用/网址条目标记为隐藏（写回统一仓库 Catalog 注解），持久生效。
fn persist_hidden_item(id: &ItemId) -> bool {
    let id = id.clone();
    Repository::from_data_dir()
        .update(|state| {
            if let Some(item) = state.catalog.items.iter_mut().find(|i| i.fact.id == id) {
                item.annotation.hidden = true;
            }
            Ok(())
        })
        .is_ok()
}

/// 把本地文件路径加入搜索黑名单（配置 `search.excluded_paths`），持久生效。
fn persist_excluded_path(target: &str) -> bool {
    let target = target.trim().to_string();
    if target.is_empty() {
        return false;
    }
    let key = normalize_exclude_key(&target);
    Repository::from_data_dir()
        .update(|state| {
            if !state
                .config
                .search
                .excluded_paths
                .iter()
                .any(|e| normalize_exclude_key(e) == key)
            {
                state.config.search.excluded_paths.push(target.clone());
            }
            Ok(())
        })
        .is_ok()
}

/// 从当前结果与预计算缓存中移除指定行，刷新选中/滚动/预览并重绘（不重新请求后端）。
unsafe fn remove_result_row(app: &mut App, idx: usize) {
    if idx >= app.results.len() {
        return;
    }
    let removed_target = app.results[idx].item.fact.target.clone();
    app.results.remove(idx);
    if idx < app.list_rows.len() {
        app.list_rows.remove(idx);
    }
    if idx < app.row_icon_keys.len() {
        app.row_icon_keys.remove(idx);
    }
    if idx < app.icons.len() {
        app.icons.remove(idx);
    }
    if app.results.is_empty() {
        app.empty_hint_text = if app.search_mode == SearchMode::Files {
            "未找到匹配的文件（已排除项不再显示）".to_string()
        } else {
            "未找到匹配项".to_string()
        };
        clear_preview(app);
    } else if app.preview_enabled
        && app.search_mode == SearchMode::Files
        && app.preview_path == removed_target
    {
        clear_preview(app);
    }
    list_clamp_state(app);
    ensure_selected_visible(app);
    invalidate_results_regions(app);
    if app.preview_enabled && app.search_mode == SearchMode::Files && !app.results.is_empty() {
        schedule_preview(app.hwnd);
    }
    if !app.hwnd.is_null() {
        let _ = UpdateWindow(app.hwnd);
    }
}

/// 右键排除：应用/网址写入 Catalog.hidden；本地文件写入搜索路径黑名单；立即从当前结果移除。
unsafe fn exclude_result_at(app: &mut App, idx: usize) {
    let Some(scored) = app.results.get(idx) else {
        return;
    };
    if app.search_mode == SearchMode::Files {
        let target = scored.item.fact.target.trim().to_string();
        if persist_excluded_path(&target) {
            app.excluded_paths.push(target);
            remove_result_row(app, idx);
        }
    } else {
        let id = scored.item.fact.id.clone();
        if persist_hidden_item(&id) {
            if let Some(item) = app.catalog.items.iter_mut().find(|i| i.fact.id == id) {
                item.annotation.hidden = true;
                app.catalog.invalidate_search_index();
            }
            remove_result_row(app, idx);
        }
    }
}

/// 结果列表右键菜单：只提供一个明确动作——排除该条目，下次不再显示。
unsafe fn show_result_context_menu(hwnd: HWND, app: &mut App, idx: usize) {
    let Some(scored) = app.results.get(idx) else {
        return;
    };
    let name = scored.item.display_name().trim().to_string();
    let count = name.chars().count();
    let mut short: String = name.chars().take(26).collect();
    if count > 26 {
        short.push('…');
    }
    let label = format!("排除「{short}」（不再显示）");
    let mut menu = PopupMenuBuilder::new();
    menu.add_item(IDM_EXCLUDE, &label, false);
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    let cmd = menu.show(hwnd, pt.x, pt.y);
    if cmd == IDM_EXCLUDE {
        exclude_result_at(app, idx);
    }
}

unsafe fn show_file_sort_menu(hwnd: HWND, app: &mut App) {
    let mut menu = PopupMenuBuilder::new();
    for (i, (sort, label)) in FILE_SORT_OPTIONS.iter().enumerate() {
        menu.add_item(IDM_SORT_BASE + i, label, app.file_sort == *sort);
    }
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    let cmd = menu.show(hwnd, pt.x, pt.y + px(app.dpi, 6.0));
    let chosen = FILE_SORT_OPTIONS
        .iter()
        .enumerate()
        .find(|(i, _)| IDM_SORT_BASE + *i == cmd)
        .map(|(_, (sort, _))| *sort);
    if let Some(sort) = chosen {
        if sort != app.file_sort {
            app.file_sort = sort;
            persist_file_sort(sort);
            let q = edit_query(app.edit);
            refresh_file_list(app, &q);
            invalidate_list_region(app);
        }
    }
}

/// 纯函数：给定各盘符是否为网络驱动器，判断路径是否位于网络驱动器或 UNC 共享。
fn is_network_path_with(path: &str, remote_drives: &[bool; 26]) -> bool {
    let mut s = path.trim().trim_matches('"');
    if let Some(rest) = s.strip_prefix("\\\\?\\").or_else(|| s.strip_prefix("\\\\.\\")) {
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case("UNC\\") {
            return true;
        }
        s = rest;
    }
    if s.starts_with("\\\\") || s.starts_with("//") {
        return true;
    }
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let idx = (b[0].to_ascii_uppercase() - b'A') as usize;
        return remote_drives.get(idx).copied().unwrap_or(false);
    }
    false
}

/// 只查询一次当前映射盘符类型（最多 26 个字母），供一次结果过滤复用，避免逐条触发慢速网络盘探测。
fn remote_drive_mask() -> [bool; 26] {
    let mut mask = [false; 26];
    unsafe {
        for (i, slot) in mask.iter_mut().enumerate() {
            let root: [u16; 4] = [b'A' as u16 + i as u16, b':' as u16, b'\\' as u16, 0u16];
            *slot = GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE_TYPE;
        }
    }
    mask
}

/// 默认关闭网络驱动器结果时，在统一收口处过滤掉网络盘 / UNC 目标。
fn retain_local_file_results(candidates: &mut Vec<ScoredItem>, include_network_drives: bool) {
    if include_network_drives {
        return;
    }
    let remote = remote_drive_mask();
    candidates.retain(|s| !is_network_path_with(&s.item.fact.target, &remote));
}

/// 黑名单路径归一化：统一斜杠、去掉 `\\?\` 前缀与末尾分隔符、忽略大小写（Windows 路径不区分大小写）。
fn normalize_exclude_key(path: &str) -> String {
    let mut s = path.trim().replace('/', "\\");
    while let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s.to_lowercase()
}

fn is_excluded_path(target: &str, excluded: &[String]) -> bool {
    if target.trim().is_empty() || excluded.is_empty() {
        return false;
    }
    let key = normalize_exclude_key(target);
    excluded.iter().any(|e| normalize_exclude_key(e) == key)
}

/// 黑名单统一收口：在排序/截断之前移除被右键排除的本地文件路径，避免占用 max_results 配额。
fn retain_excluding_paths(candidates: &mut Vec<ScoredItem>, excluded: &[String]) {
    if excluded.is_empty() {
        return;
    }
    candidates.retain(|s| !is_excluded_path(&s.item.fact.target, excluded));
}

/// 本地文件结果统一收口：后端（Arke / Everything）命中 + Catalog 中匹配的快捷方式。
///
/// 文件后端对英文缩写/中文拼音的支持各不相同（Everything 无拼音、短缩写召回受通配符限制），
/// 把开始菜单/桌面扫描到的快捷方式按同一套名称匹配规则并入文件模式结果，
/// 可确保 `ps` 能直接看到 Photoshop 快捷方式、`wx` 能直接看到微信快捷方式。
/// 快捷方式在文件模式下按本地文件展示（预览/打开的路径就是 `.lnk` 本身）。
unsafe fn populate_file_results(
    app: &mut App,
    query: &str,
    backend: Vec<ScoredItem>,
    empty_text: Option<&str>,
) {
    let q = query.trim();
    let mut candidates: Vec<ScoredItem> = Vec::new();
    // 带通配符/Everything 语法的查询保留后端原始相关性，不混入按应用规则召回的快捷方式。
    if !q.is_empty() && !query::is_file_syntax_query(q) {
        let catalog_cap = file_pool_limit(app.max_results, MAX_RESULTS_LIMIT).max(60).min(MAX_RESULTS_LIMIT);
        for mut s in app.catalog.search(q) {
            if s.item.fact.kind != EntryKind::Program {
                continue;
            }
            let target = s.item.fact.target.trim().to_string();
            if target.is_empty() || !Path::new(&target).exists() {
                continue;
            }
            s.item.fact.kind = EntryKind::File;
            candidates.push(s);
            if candidates.len() >= catalog_cap {
                break;
            }
        }
    }
    candidates.extend(backend);
    // 默认不加载网络驱动器/UNC 共享结果；在统一收口处过滤，Arke / Everything / 快捷方式同一规则。
    retain_local_file_results(&mut candidates, app.include_network_drives);
    retain_excluding_paths(&mut candidates, &app.excluded_paths);
    // 单一排序器：快捷方式与后端候选在同一池里统一打分、去重、排序、截断。
    // 非相关度排序必须先对完整候选池排序再截断，否则 max_results=30 时只能对前 30 条按日期重排，
    // 拿不到全局最新/最大/名称最靠前的结果。日期/大小排序需要 stat 元数据，统一交给后台 worker，
    // 避免在 UI 线程对完整候选池同步读磁盘导致界面卡顿。
    if app.file_sort == FileSort::Relevance {
        let combined = query::rerank_file_candidates(candidates, q, app.max_results);
        let empty = combined.is_empty();
        populate_results(app, combined, if empty { empty_text } else { None });
        return;
    }
    let pool_len = candidates.len().max(1);
    let mut all = query::rerank_file_candidates(candidates, q, pool_len);
    let current_q = edit_query(app.edit);
    if all.len() >= 2 && !app.hwnd.is_null() && q == current_q.trim() {
        match SEARCH_QUEUE.lock() {
            Ok(mut queue) => {
                queue.push_back(SearchJob {
                    hwnd: app.hwnd as usize,
                    gen: app.file_gen,
                    query: q.to_string(),
                    max_results: app.max_results,
                    task: SearchTask::Sort {
                        candidates: all,
                        sort: app.file_sort,
                    },
                });
                SEARCH_CV.notify_one();
                ensure_search_worker();
                return;
            }
            Err(_) => {
                // 队列锁异常时才退回同步排序，保证仍有结果。
                sort_file_results(&mut all, app.file_sort);
                all.truncate(app.max_results);
                let empty = all.is_empty();
                populate_results(app, all, if empty { empty_text } else { None });
                return;
            }
        }
    }
    sort_file_results(&mut all, app.file_sort);
    all.truncate(app.max_results);
    let empty = all.is_empty();
    populate_results(app, all, if empty { empty_text } else { None });
}

/// 搜索进行中的占位提示：仅在当前没有结果时更新提示文字，保留已有结果避免逐键清空闪烁。
unsafe fn show_list_placeholder(app: &mut App, text: &str) {
    app.empty_hint_text = text.to_string();
    if app.results.is_empty() && !app.hwnd.is_null() {
        invalidate_list_region(app);
    }
}

// ======================= 本地文件轻量预览 =======================

unsafe fn clear_preview(app: &mut App) {
    if !app.hwnd.is_null() {
        KillTimer(app.hwnd, TIMER_PREVIEW);
    }
    let old = std::mem::replace(&mut app.preview_content, PreviewContent::None);
    drop(old);
    app.preview_path.clear();
    app.preview_title.clear();
    app.preview_meta.clear();
    app.preview_seq = app.preview_seq.wrapping_add(1);
    PREVIEW_LATEST_SEQ.store(app.preview_seq, Ordering::SeqCst);
}

unsafe fn schedule_preview(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    KillTimer(hwnd, TIMER_PREVIEW);
    SetTimer(hwnd, TIMER_PREVIEW, PREVIEW_DEBOUNCE_MS, None);
}

/// 当前选中项若是本地文件，返回 (完整路径, 显示名)。
unsafe fn selected_preview_target(app: &App) -> Option<(String, String)> {
    if !app.preview_enabled || app.search_mode != SearchMode::Files || app.results.is_empty() {
        return None;
    }
    let idx = selected_result_index(app)?;
    let item = &app.results.get(idx)?.item;
    if item.fact.kind != EntryKind::File {
        return None;
    }
    let target = item.fact.target.trim().to_string();
    if target.is_empty() {
        return None;
    }
    Some((target, item.display_name().to_string()))
}

unsafe fn start_preview(hwnd: HWND, app: &mut App) {
    KillTimer(hwnd, TIMER_PREVIEW);
    let Some((path, title)) = selected_preview_target(app) else {
        let old = std::mem::replace(&mut app.preview_content, PreviewContent::None);
        drop(old);
        app.preview_path.clear();
        app.preview_title.clear();
        app.preview_meta.clear();
        invalidate_preview_region(app);
        return;
    };
    if app.preview_path == path && !matches!(app.preview_content, PreviewContent::None) {
        return;
    }
    let old = std::mem::replace(&mut app.preview_content, PreviewContent::Loading);
    drop(old);
    app.preview_seq = app.preview_seq.wrapping_add(1);
    let seq = app.preview_seq;
    PREVIEW_LATEST_SEQ.store(seq, Ordering::SeqCst);
    app.preview_path = path.clone();
    app.preview_title = title.clone();
    app.preview_meta.clear();
    invalidate_preview_region(app);
    spawn_preview(hwnd, seq, path, title);
}

struct PreviewJob {
    hwnd: usize,
    seq: u32,
    path: String,
    title: String,
}

static PREVIEW_QUEUE: Mutex<VecDeque<PreviewJob>> = Mutex::new(VecDeque::new());
static PREVIEW_CV: Condvar = Condvar::new();
static PREVIEW_WORKER_STARTED: AtomicBool = AtomicBool::new(false);
static PREVIEW_LATEST_SEQ: AtomicU32 = AtomicU32::new(0);

fn ensure_preview_worker() {
    if PREVIEW_WORKER_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        std::thread::spawn(preview_worker_loop);
    }
}

fn preview_worker_loop() {
    loop {
        let job = {
            let mut q = match PREVIEW_QUEUE.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            loop {
                if let Some(job) = q.pop_front() {
                    break job;
                }
                q = match PREVIEW_CV.wait(q) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
        };
        if job.seq != PREVIEW_LATEST_SEQ.load(Ordering::SeqCst) {
            continue;
        }
        let (meta, content) = build_preview(&job.path);
        if job.seq != PREVIEW_LATEST_SEQ.load(Ordering::SeqCst) {
            drop(content);
            continue;
        }
        let result = Box::new(PreviewResult {
            seq: job.seq,
            path: job.path,
            title: job.title,
            meta,
            content,
        });
        let ptr = Box::into_raw(result) as usize;
        unsafe {
            if PostMessageW(job.hwnd as HWND, WM_APP_PREVIEW, 0, ptr as LPARAM) == 0 {
                drop(Box::from_raw(ptr as *mut PreviewResult));
            }
        }
    }
}

fn spawn_preview(hwnd: HWND, seq: u32, path: String, title: String) {
    PREVIEW_LATEST_SEQ.store(seq, Ordering::SeqCst);
    if let Ok(mut q) = PREVIEW_QUEUE.lock() {
        // 队列里只保留最新一个待处理预览请求，旧请求直接作废
        q.clear();
        q.push_back(PreviewJob {
            hwnd: hwnd as usize,
            seq,
            path,
            title,
        });
        PREVIEW_CV.notify_one();
        ensure_preview_worker();
    }
}

unsafe fn handle_preview_result(lparam: LPARAM) {
    if lparam == 0 {
        return;
    }
    let res = Box::from_raw(lparam as *mut PreviewResult);
    let PreviewResult {
        seq,
        path,
        title,
        meta,
        content,
    } = *res;
    let app = APP_PTR as *mut App;
    if app.is_null() {
        drop(content);
        return;
    }
    let a = &mut *app;
    let accept = a.search_mode == SearchMode::Files
        && a.preview_enabled
        && seq == a.preview_seq
        && path == a.preview_path;
    if accept {
        let old = std::mem::replace(&mut a.preview_content, content);
        drop(old);
        a.preview_title = title;
        a.preview_meta = meta;
        invalidate_preview_region(a);
    } else {
        drop(content);
    }
}

/// 右侧面板是否显示：两种模式通用（应用/网址显示详情，本地文件显示预览）。
fn preview_enabled_for(app: &App) -> bool {
    app.preview_enabled
}

fn selected_result_index(app: &App) -> Option<usize> {
    if app.results.is_empty() {
        return None;
    }
    Some(app.selected_index.min(app.results.len() - 1))
}

/// 右侧面板矩形：从统一布局模型取（默认宽 308，可拖动 264–420，且不超过窗口 55%）。
fn preview_panel_rect(w: i32, h: i32, dpi: u32, panel_width: f32) -> RECT {
    MainLayout::compute_geometry(w, h, dpi, true, panel_width, true)
        .preview
        .unwrap_or(RECT { left: 0, top: 0, right: 0, bottom: 0 })
}

/// 分界线命中区：列表与预览卡片之间 16px 宽的把手区域。
fn panel_divider_hit(app: &App, w: i32, h: i32, dpi: u32, pt: &POINT) -> bool {
    if !preview_enabled_for(app) {
        return false;
    }
    let l = MainLayout::compute(app, w, h, dpi);
    point_in_rect(pt, &l.splitter)
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_age(modified: Option<SystemTime>) -> String {
    let Some(t) = modified else {
        return String::new();
    };
    let Ok(d) = SystemTime::now().duration_since(t) else {
        return "刚刚修改".to_string();
    };
    let secs = d.as_secs();
    if secs < 60 {
        "刚刚修改".to_string()
    } else if secs < 3600 {
        format!("{} 分钟前修改", secs / 60)
    } else if secs < 86400 {
        format!("{} 小时前修改", secs / 3600)
    } else if secs < 86400 * 30 {
        format!("{} 天前修改", secs / 86400)
    } else {
        format!("{} 个月前修改", secs / (86400 * 30))
    }
}

unsafe fn ansi_bytes_to_string(bytes: &[u8]) -> String {
    let k = GetModuleHandleW(wide("kernel32.dll").as_ptr());
    if k.is_null() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let Some(proc_addr) = GetProcAddress(k, b"MultiByteToWideChar\0".as_ptr()) else {
        return String::from_utf8_lossy(bytes).into_owned();
    };
    let func: unsafe extern "system" fn(
        u32,
        u32,
        *const u8,
        i32,
        *mut u16,
        i32,
    ) -> i32 = std::mem::transmute(proc_addr);
    let n = func(0, 0, bytes.as_ptr(), bytes.len() as i32, ptr::null_mut(), 0);
    if n <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut buf = vec![0u16; n as usize];
    let got = func(0, 0, bytes.as_ptr(), bytes.len() as i32, buf.as_mut_ptr(), n);
    if got <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    String::from_utf16_lossy(&buf[..got as usize])
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> String {
    let len = bytes.len() / 2;
    let mut units = Vec::with_capacity(len);
    for i in 0..len {
        let a = bytes[i * 2];
        let b = bytes[i * 2 + 1];
        units.push(if big_endian {
            u16::from_be_bytes([a, b])
        } else {
            u16::from_le_bytes([a, b])
        });
    }
    String::from_utf16_lossy(&units)
}

unsafe fn decode_text_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16(&bytes[2..], false);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16(&bytes[2..], true);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => ansi_bytes_to_string(bytes),
    }
}

fn looks_probably_text(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return true;
    }
    if bytes.is_empty() {
        return true;
    }
    let sample = &bytes[..bytes.len().min(2048)];
    if sample.contains(&0) {
        return false;
    }
    let bad = sample
        .iter()
        .filter(|&&b| b < 0x20 && b != b'\n' && b != b'\r' && b != b'\t' && b != 0x0c)
        .count();
    bad * 5 < sample.len()
}

fn decode_preview_text(bytes: &[u8]) -> String {
    let mut text = unsafe { decode_text_bytes(bytes) };
    text = text.replace("\r\n", "\n").replace('\r', "\n");
    let max_chars = 6000usize;
    if text.chars().count() > max_chars {
        let cut: String = text.chars().take(max_chars).collect();
        text = format!("{cut}\n\n…（内容较长，仅预览前 {max_chars} 字）");
    }
    text
}

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_event_callback: *mut std::ffi::c_void,
    debug_event_hook: *mut std::ffi::c_void,
    suppress_background_thread: u32,
    suppress_external_codecs: u32,
}

type GdiplusStartupFn = unsafe extern "system" fn(
    *mut usize,
    *const GdiplusStartupInput,
    *mut std::ffi::c_void,
) -> i32;
type GdipCreateFromFileFn =
    unsafe extern "system" fn(*const u16, *mut *mut std::ffi::c_void) -> i32;
type GdipGetDimFn = unsafe extern "system" fn(*mut std::ffi::c_void, *mut u32) -> i32;
type GdipGetThumbFn = unsafe extern "system" fn(
    *mut std::ffi::c_void,
    i32,
    i32,
    *mut *mut std::ffi::c_void,
    *mut std::ffi::c_void,
    *mut std::ffi::c_void,
) -> i32;
type GdipCreateHbmFn =
    unsafe extern "system" fn(*mut std::ffi::c_void, *mut *mut std::ffi::c_void, u32) -> i32;
type GdipDisposeFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> i32;
type GdiplusShutdownFn = unsafe extern "system" fn(usize);

/// gdiplus.dll 与 GDI+ 初始化都是进程级单例：只加载一次、只 Startup 一次，
/// 不再在每次图片预览时重复 LoadLibraryW 导致模块引用计数失衡。
/// 单例持有至进程退出，由操作系统统一回收，期间不会重复增加引用计数。
struct GdiplusApi {
    _module: OwnedModule,
    token: usize,
    create_from_file: GdipCreateFromFileFn,
    get_width: GdipGetDimFn,
    get_height: GdipGetDimFn,
    get_thumbnail: GdipGetThumbFn,
    create_hbitmap: GdipCreateHbmFn,
    dispose: GdipDisposeFn,
    shutdown: GdiplusShutdownFn,
}

unsafe impl Send for GdiplusApi {}
unsafe impl Sync for GdiplusApi {}

impl Drop for GdiplusApi {
    fn drop(&mut self) {
        // 进程退出时释放；正常路径下 GDI+ 对象已全部 Dispose。
        if self.token != 0 {
            unsafe {
                (self.shutdown)(self.token);
            }
            self.token = 0;
        }
    }
}

static GDIPLUS: OnceLock<Option<GdiplusApi>> = OnceLock::new();

unsafe fn gdiplus_api() -> Option<&'static GdiplusApi> {
    GDIPLUS
        .get_or_init(|| {
            let module = LoadLibraryW(wide("gdiplus.dll").as_ptr());
            if module.is_null() {
                return None;
            }
            let module = OwnedModule::from_raw(module as isize);
            let raw = module.raw();
            macro_rules! proc {
                ($name:literal, $ty:ty) => {{
                    let Some(p) = GetProcAddress(raw as _, $name.as_ptr()) else {
                        return None;
                    };
                    std::mem::transmute::<_, $ty>(p)
                }};
            }
            let startup: GdiplusStartupFn = proc!(b"GdiplusStartup\0", GdiplusStartupFn);
            let create_from_file: GdipCreateFromFileFn =
                proc!(b"GdipCreateBitmapFromFile\0", GdipCreateFromFileFn);
            let get_width: GdipGetDimFn = proc!(b"GdipGetImageWidth\0", GdipGetDimFn);
            let get_height: GdipGetDimFn = proc!(b"GdipGetImageHeight\0", GdipGetDimFn);
            let get_thumbnail: GdipGetThumbFn =
                proc!(b"GdipGetImageThumbnail\0", GdipGetThumbFn);
            let create_hbitmap: GdipCreateHbmFn =
                proc!(b"GdipCreateHBITMAPFromBitmap\0", GdipCreateHbmFn);
            let dispose: GdipDisposeFn = proc!(b"GdipDisposeImage\0", GdipDisposeFn);
            let Some(shutdown_ptr) = GetProcAddress(raw as _, b"GdiplusShutdown\0".as_ptr())
            else {
                return None;
            };
            let shutdown: GdiplusShutdownFn = std::mem::transmute(shutdown_ptr);
            let input = GdiplusStartupInput {
                version: 1,
                debug_event_callback: ptr::null_mut(),
                debug_event_hook: ptr::null_mut(),
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            let mut token: usize = 0;
            if startup(&mut token, &input, ptr::null_mut()) != 0 {
                return None;
            }
            Some(GdiplusApi {
                _module: module,
                token,
                create_from_file,
                get_width,
                get_height,
                get_thumbnail,
                create_hbitmap,
                dispose,
                shutdown,
            })
        })
        .as_ref()
}

fn is_image_extension(ext: &str) -> bool {
    matches!(
        ext,
        "jpg" | "jpeg" | "png" | "bmp" | "gif" | "webp" | "ico" | "tif" | "tiff"
    )
}

/// 写入剪贴板 HGLOBAL：成功时所有权交给系统，失败时由这里释放。
unsafe fn clipboard_set_bytes(format: u32, bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
    if h.is_null() {
        return false;
    }
    let p = GlobalLock(h);
    if p.is_null() {
        GlobalFree(h);
        return false;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
    GlobalUnlock(h);
    if SetClipboardData(format, h).is_null() {
        GlobalFree(h);
        return false;
    }
    true
}

/// 复制纯文本到剪贴板（文件名 / 路径 / 网址 / 启动目标）。
unsafe fn copy_text_to_clipboard(text: &str) -> bool {
    if text.trim().is_empty() || OpenClipboard(ptr::null_mut()) == 0 {
        return false;
    }
    EmptyClipboard();
    let w = wide(text);
    let bytes = std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2);
    let ok = clipboard_set_bytes(CF_UNICODETEXT_FORMAT as u32, bytes);
    CloseClipboard();
    ok
}

/// 把图片文件解码为 CF_DIB 放入剪贴板：粘贴到聊天/文档时得到图片本身而不是路径文本。
unsafe fn copy_image_file_to_clipboard(path: &str) -> bool {
    let Some(api) = gdiplus_api() else { return false };
    let wpath = wide(path);
    let mut image: *mut std::ffi::c_void = ptr::null_mut();
    if (api.create_from_file)(wpath.as_ptr(), &mut image) != 0 || image.is_null() {
        return false;
    }
    let mut iw = 0u32;
    let mut ih = 0u32;
    let dims_ok = (api.get_width)(image, &mut iw) == 0
        && (api.get_height)(image, &mut ih) == 0
        && iw > 0
        && ih > 0
        && (iw as u64) * (ih as u64) <= 64_000_000;
    let mut hbm: *mut std::ffi::c_void = ptr::null_mut();
    let bmp_ok = dims_ok
        && (api.create_hbitmap)(image, &mut hbm, 0xFFFF_FFFF) == 0
        && !hbm.is_null();
    (api.dispose)(image);
    if !bmp_ok {
        return false;
    }
    let mut ok = false;
    let hdc = CreateCompatibleDC(ptr::null_mut());
    if !hdc.is_null() {
        let old = SelectObject(hdc, hbm);
        let stride = ((iw * 32 + 31) / 32) * 4;
        let img_bytes = (stride as usize).saturating_mul(ih as usize);
        if img_bytes > 0 && img_bytes <= 256 * 1024 * 1024 {
            let mut bi: BITMAPINFO = zeroed();
            bi.bmiHeader.biSize = std::mem::size_of_val(&bi.bmiHeader) as u32;
            bi.bmiHeader.biWidth = iw as i32;
            bi.bmiHeader.biHeight = ih as i32;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB as u32;
            let mut pixels = vec![0u8; img_bytes];
            if GetDIBits(
                hdc,
                hbm as _,
                0,
                ih,
                pixels.as_mut_ptr() as *mut std::ffi::c_void,
                &mut bi,
                DIB_RGB_COLORS,
            ) != 0
            {
                let header = std::slice::from_raw_parts(
                    &bi.bmiHeader as *const _ as *const u8,
                    std::mem::size_of::<windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER>(),
                );
                if OpenClipboard(ptr::null_mut()) != 0 {
                    EmptyClipboard();
                    let mut data = Vec::with_capacity(header.len() + pixels.len());
                    data.extend_from_slice(header);
                    data.extend_from_slice(&pixels);
                    ok = clipboard_set_bytes(CF_DIB_FORMAT as u32, &data);
                    CloseClipboard();
                }
            }
        }
        SelectObject(hdc, old);
        DeleteDC(hdc);
    }
    DeleteObject(hbm);
    ok
}

/// 通过进程级 GDI+ 单例生成图片缩略图；返回的 HBITMAP 由 OwnedBitmap 接管。
unsafe fn load_image_thumbnail(path: &Path, max_dim: i32) -> Option<(OwnedBitmap, i32, i32)> {
    let api = gdiplus_api()?;
    let wpath = wide(&path.to_string_lossy());
    let mut image: *mut std::ffi::c_void = ptr::null_mut();
    let mut out: Option<(OwnedBitmap, i32, i32)> = None;
    if (api.create_from_file)(wpath.as_ptr(), &mut image) == 0 && !image.is_null() {
        let mut iw = 0u32;
        let mut ih = 0u32;
        if (api.get_width)(image, &mut iw) == 0
            && (api.get_height)(image, &mut ih) == 0
            && iw > 0
            && ih > 0
        {
            let max_dim = max_dim.max(32);
            let scale = (max_dim as f32 / iw as f32).min(max_dim as f32 / ih as f32).min(1.0);
            let tw = ((iw as f32 * scale).round() as i32).max(1);
            let th = ((ih as f32 * scale).round() as i32).max(1);
            let mut thumb: *mut std::ffi::c_void = ptr::null_mut();
            if (api.get_thumbnail)(image, tw, th, &mut thumb, ptr::null_mut(), ptr::null_mut()) == 0
                && !thumb.is_null()
            {
                let mut hbm: *mut std::ffi::c_void = ptr::null_mut();
                if (api.create_hbitmap)(thumb, &mut hbm, 0xFF24_2120) == 0 && !hbm.is_null() {
                    out = Some((OwnedBitmap::from_raw(hbm as isize), tw, th));
                }
                (api.dispose)(thumb);
            }
        }
        (api.dispose)(image);
    }
    out
}

fn build_preview(path_str: &str) -> (String, PreviewContent) {
    let path = Path::new(path_str);
    let md = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => {
            return (
                String::new(),
                PreviewContent::Info("无法读取该文件的信息\n文件可能已被移动或删除".to_string()),
            );
        }
    };
    let age = format_age(md.modified().ok());
    let meta = if md.is_dir() {
        if age.is_empty() {
            "文件夹".to_string()
        } else {
            format!("文件夹 · {age}")
        }
    } else {
        let size = format_size(md.len());
        if age.is_empty() {
            size
        } else {
            format!("{size} · {age}")
        }
    };

    if md.is_dir() {
        let mut names: Vec<String> = Vec::new();
        let mut total = 0usize;
        if let Ok(rd) = std::fs::read_dir(path) {
            for entry in rd.flatten().take(200) {
                total += 1;
                if names.len() < 12 {
                    let mut name = entry.file_name().to_string_lossy().to_string();
                    if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                        name.push('/');
                    }
                    names.push(name);
                }
            }
        }
        let body = if names.is_empty() {
            "文件夹为空".to_string()
        } else {
            let more = if total > names.len() { "\n…" } else { "" };
            format!(
                "文件夹内容（最多显示 12 项）：\n\n{}{}",
                names.join("\n"),
                more
            )
        };
        return (meta, PreviewContent::Info(body));
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_image = is_image_extension(ext.as_str());
    if is_image {
        if let Some((hbmp, w, h)) = unsafe { load_image_thumbnail(path, 480) } {
            return (
                format!("{meta} · 图片 {w}×{h}"),
                PreviewContent::Image { hbmp, w, h },
            );
        }
        // 缩略图失败时仍尝试按文本读取很小文件（例如 SVG/文本式文件），否则显示提示
        if md.len() > 1024 * 1024 {
            return (
                meta,
                PreviewContent::Info("图片预览加载失败\n按 Enter 使用默认程序打开".to_string()),
            );
        }
    }

    const MAX_READ: u64 = 64 * 1024;
    let bytes = {
        use std::io::Read;
        let mut file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(_) => {
                return (
                    meta,
                    PreviewContent::Info("无法打开文件（可能被占用或无权限）".to_string()),
                );
            }
        };
        let mut buf = Vec::new();
        let _ = file.by_ref().take(MAX_READ).read_to_end(&mut buf);
        buf
    };
    if !looks_probably_text(&bytes) {
        return (
            meta,
            PreviewContent::Info("二进制文件，暂不支持内嵌预览\n按 Enter 使用默认程序打开".to_string()),
        );
    }
    let text = decode_preview_text(&bytes);
    if text.trim().is_empty() {
        return (meta, PreviewContent::Info("文件内容为空（或仅包含空白）".to_string()));
    }
    let mut full = text;
    if md.len() > MAX_READ {
        full.push_str("\n\n…（仅预览前 64 KB）");
    }
    (meta, PreviewContent::Text(full))
}

/// 从搜索框读取当前文本。
unsafe fn edit_query(edit: HWND) -> String {
    let len = GetWindowTextLengthW(edit);
    let mut buf = vec![0u16; (len + 1) as usize];
    GetWindowTextW(edit, buf.as_mut_ptr(), len + 1);
    String::from_utf16_lossy(&buf[..len as usize])
}

/// 本地文件模式刷新：空输入提示；否则按配置后端挂上统一防抖定时器（Arke / Everything 共用）。
/// 防抖 + 最长等待调度：平时停顿 45ms 即搜；连续快速输入时最多 160ms 必派发一次，
/// 保证输入过程中也周期性刷新结果，而不是一直等按键停止。
unsafe fn schedule_file_search_timer(app: &mut App) {
    if app.hwnd.is_null() {
        return;
    }
    let now = std::time::Instant::now();
    app.file_search_last_input = Some(now);
    if app.file_search_pending_since.is_none() {
        app.file_search_pending_since = Some(now);
    }
    let started = app.file_search_pending_since.unwrap_or(now);
    let elapsed_ms = now.saturating_duration_since(started).as_millis() as u64;
    let delay_ms = if elapsed_ms >= FILE_SEARCH_MAX_WAIT_MS {
        1
    } else {
        (FILE_SEARCH_MAX_WAIT_MS - elapsed_ms)
            .min(FILE_SEARCH_DEBOUNCE_MS as u64)
            .max(1)
    };
    SetTimer(app.hwnd, TIMER_FILE_SEARCH, delay_ms as u32, None);
}

unsafe fn refresh_file_list(app: &mut App, query: &str) {
    let q = query.trim();
    // 每次刷新都让上一次异步结果/旧 CLI 进程失效（Everything 回复号 / 后台查询代际）。
    app.file_expected = 0;
    KillTimer(app.hwnd, TIMER_FILE_TIMEOUT);
    app.file_gen = app.file_gen.wrapping_add(1);
    SEARCH_LATEST_GEN.store(app.file_gen, Ordering::SeqCst);
    KillTimer(app.hwnd, TIMER_FILE_SEARCH);
    if q.is_empty() {
        app.file_search_pending_since = None;
        app.file_search_last_input = None;
        app.file_retry_left = 0;
        KillTimer(app.hwnd, TIMER_FILE_RETRY);
        // 未输入关键词时内容区保持空白，不显示列表也不放占位提示。
        populate_results(app, Vec::new(), None);
        return;
    }
    match app.file_backend {
        FileBackend::Auto | FileBackend::Everything => {
            let ev = find_everything_window();
            if !ev.is_null() {
                app.file_retry_left = 0;
                app.file_autostart_attempted = false;
                KillTimer(app.hwnd, TIMER_FILE_RETRY);
                show_list_placeholder(app, "正在搜索本地文件…");
                // 防抖 + 最长等待定时器：查询实际在后台 worker 执行，UI 线程不等待。
                schedule_file_search_timer(app);
                return;
            } else if app.file_retry_left > 0 {
                // Everything 已拉起，等待其通知窗口出现；定时器会用最新输入重查。
                // 注意：本函数开头会 KillTimer，继续等待期间必须重新挂上定时器，
                // 否则用户在启动期间继续输入会把重试链打断，卡在“正在启动 Everything…”。
                show_list_placeholder(app, "正在启动 Everything…");
                SetTimer(app.hwnd, TIMER_FILE_RETRY, FILE_RETRY_MS, None);
                return;
            } else if app.auto_start_everything
                && !app.file_autostart_attempted
                && find_everything_exe(&app.everything_path).is_some()
            {
                let exe = find_everything_exe(&app.everything_path).unwrap();
                app.file_autostart_attempted = true;
                if start_everything_background(&exe) {
                    app.file_retry_left = FILE_RETRY_MAX;
                    show_list_placeholder(app, "正在启动 Everything…");
                    SetTimer(app.hwnd, TIMER_FILE_RETRY, FILE_RETRY_MS, None);
                    return;
                }
            }
            if app.file_backend == FileBackend::Everything {
                let exe_found = find_everything_exe(&app.everything_path).is_some();
                let msg = if !exe_found {
                    "未找到 Everything：请安装 Everything 或设置 search.everything_path"
                } else if !app.auto_start_everything {
                    "未检测到 Everything：请启动 Everything，或在配置中开启自动启动"
                } else {
                    "未检测到 Everything，请先启动 Everything"
                };
                populate_results(app, Vec::new(), Some(msg));
                return;
            }
            // auto：Everything 不可用时自动回退 Arke
            if find_arke_exe(&app.arke_path).is_some() {
                show_list_placeholder(app, "正在搜索本地文件（Arke）…");
                schedule_file_search_timer(app);
                return;
            }
            let ev_found = find_everything_exe(&app.everything_path).is_some();
            let arke_found = find_arke_exe(&app.arke_path).is_some();
            let msg = if ev_found && arke_found {
                "Everything 未连接，Arke 未运行；请启动其一（或检查 config.toml 的 search 配置）"
            } else if ev_found {
                "Everything 未连接，且未找到 Arke；请启动 Everything"
            } else if arke_found {
                "未找到 Everything；Arke 未运行，请先启动 Arke"
            } else {
                "未检测到 Everything 或 Arke，请安装其一进行本地文件搜索"
            };
            populate_results(app, Vec::new(), Some(msg));
        }
        FileBackend::Arke => {
            if find_arke_exe(&app.arke_path).is_some() {
                show_list_placeholder(app, "正在搜索本地文件（Arke）…");
                schedule_file_search_timer(app);
                return;
            }
            let msg = "未找到 Arke：请安装 Arke 或设置 search.arke_path";
            populate_results(app, Vec::new(), Some(msg));
        }
    }
}

/// 把输入框文本读出，查询 Catalog，刷新结果列表。
unsafe fn refresh_list(app: &mut App) {
    let len = GetWindowTextLengthW(app.edit);
    let query = edit_query(app.edit);
    // 仅在「空 ↔ 非空」切换时整体重绘搜索框（清掉/恢复手绘占位提示），
    // 平时逐字输入不再整框重绘，避免闪烁与多余绘制。
    let now_empty = len == 0;
    if now_empty != app.prev_empty {
        app.prev_empty = now_empty;
        InvalidateRect(app.edit, ptr::null(), 0);
    }
    if !app.placeholder.is_null() {
        sync_placeholder_window(app);
    }

    SEARCH_LATEST_GEN.store(app.file_gen, Ordering::SeqCst);
    KillTimer(app.hwnd, TIMER_FILE_SEARCH);
    if app.search_mode == SearchMode::Files {
        // 输入法组合期间不发起本地文件搜索；组合结束后由 edit_proc 统一触发一次。
        if app.ime_composing {
            return;
        }
        refresh_file_list(app, &query);
        return;
    }

    let now = unix_now();
    // 未输入关键词时内容区保持空白：不再把全部应用/网址列出来。
    if query.trim().is_empty() {
        populate_results(app, Vec::new(), None);
        return;
    }
    let results: Vec<ScoredItem> = app
        .catalog
        .search_with_usage(&query, Some(app.usage.log()), now)
        .into_iter()
        .take(app.max_results)
        .collect();
    let empty = results.is_empty();
    populate_results(
        app,
        results,
        if empty { Some("未找到匹配项") } else { None },
    );
}

/// 切换检索模式（Tab 与顶栏分段按钮共用）：保留关键词，立即重查并刷新占位提示与整窗。
unsafe fn switch_search_mode(app: &mut App, mode: SearchMode) {
    if app.search_mode == mode {
        return;
    }
    app.search_mode = mode;
    app.file_expected = 0;
    KillTimer(app.hwnd, TIMER_FILE_TIMEOUT);
    app.file_gen = app.file_gen.wrapping_add(1);
    app.file_retry_left = 0;
    app.file_autostart_attempted = false;
    KillTimer(app.hwnd, TIMER_FILE_RETRY);
    refresh_list(app);
    layout_window(app.hwnd, app);
    // 模式切换后占位文字变化：统一合并为一次重绘，不再先描边再画字。
    if !app.edit.is_null() {
        InvalidateRect(app.edit, ptr::null(), 0);
    }
    if !app.placeholder.is_null() {
        InvalidateRect(app.placeholder, ptr::null(), 0);
    }
    if !app.hwnd.is_null() {
        InvalidateRect(app.hwnd, ptr::null(), 0);
        RedrawWindow(app.hwnd, ptr::null(), ptr::null_mut(), RDW_ALLCHILDREN | RDW_UPDATENOW);
    }
}

/// 构造资源管理器定位命令。
/// `/select,` 与路径必须作为两个独立参数传入：如果把 `/select,"path"` 拼成单个参数，
/// Rust 会把它整体加引号并转义内部引号，explorer.exe/Arke 无法解析，只会打开默认桌面/文档。
fn explorer_reveal_command(path: &str) -> Command {
    let mut cmd = Command::new("explorer.exe");
    cmd.arg("/select,").arg(path);
    cmd
}

/// 在资源管理器中定位当前预览文件（预览卡片次按钮）。
fn reveal_in_explorer(path: &str) {
    let path = path.trim();
    if path.is_empty() {
        return;
    }
    let _ = explorer_reveal_command(path).spawn();
}

/// 结果列表矩形：从统一布局模型取（右侧留 16px 给预览卡片与分界线）。
fn list_rect_for(app: &App, w: i32, h: i32, dpi: u32) -> RECT {
    MainLayout::compute(app, w, h, dpi).list
}

unsafe fn client_list_rect(app: &App) -> RECT {
    let mut rc: RECT = zeroed();
    GetClientRect(app.hwnd, &mut rc);
    list_rect_for(app, rc.right, rc.bottom, app.dpi)
}

/// 只重绘左侧列表区（含列表标题栏与边距）：选中移动、占位提示、图标回填等场景。
unsafe fn invalidate_list_region(app: &App) {
    if app.hwnd.is_null() {
        return;
    }
    let mut rc: RECT = zeroed();
    GetClientRect(app.hwnd, &mut rc);
    let l = MainLayout::compute(app, rc.right, rc.bottom, app.dpi);
    let region = if preview_enabled_for(app) {
        RECT {
            left: 0,
            top: px(app.dpi, TOPBAR_H),
            right: l.splitter.left.max(l.list.right),
            bottom: l.footer.top,
        }
    } else {
        RECT { left: 0, top: px(app.dpi, TOPBAR_H), right: rc.right, bottom: l.footer.top }
    };
    InvalidateRect(app.hwnd, &region, 0);
}

/// 只重绘右侧预览卡片及其分界线区域。
unsafe fn invalidate_preview_region(app: &App) {
    if app.hwnd.is_null() {
        return;
    }
    let mut rc: RECT = zeroed();
    GetClientRect(app.hwnd, &mut rc);
    let l = MainLayout::compute(app, rc.right, rc.bottom, app.dpi);
    if let Some(pr) = l.preview {
        let hit = RECT {
            left: (pr.left - px(app.dpi, 16.0)).max(0),
            top: px(app.dpi, TOPBAR_H),
            right: rc.right,
            bottom: l.footer.top,
        };
        InvalidateRect(app.hwnd, &hit, 0);
    }
}

/// 结果替换时只重绘内容区（列表 + 预览 + 页脚），保留搜索框与窗口背景，不触发整窗重绘。
unsafe fn invalidate_results_regions(app: &App) {
    if app.hwnd.is_null() {
        return;
    }
    invalidate_list_region(app);
    if preview_enabled_for(app) {
        invalidate_preview_region(app);
    }
    let mut rc: RECT = zeroed();
    GetClientRect(app.hwnd, &mut rc);
    let l = MainLayout::compute(app, rc.right, rc.bottom, app.dpi);
    InvalidateRect(app.hwnd, &l.footer, 0);
}

unsafe fn list_visible_rows(app: &App) -> usize {
    let r = client_list_rect(app);
    let row_h = list_row_height(app.dpi, app.show_details).max(1);
    (((r.bottom - r.top) / row_h).max(1)) as usize
}

/// 让当前可见区（上下各带少量预取）的图标进入内存；离屏行的 Arc 释放，
/// 缓存由 IconStore 以固定容量 LRU 持有，句柄峰值与屏幕行数相关而非结果总数。
unsafe fn visible_icon_range(app: &App) -> (usize, usize) {
    let len = app.results.len();
    if len == 0 {
        return (0, 0);
    }
    let visible = if app.hwnd.is_null() {
        8
    } else {
        list_visible_rows(app)
    };
    let top = app.top_index.min(len.saturating_sub(visible));
    let start = top.saturating_sub(ICON_PREFETCH_ROWS);
    let end = (top + visible + ICON_PREFETCH_ROWS).min(len);
    (start, end)
}

/// 让当前可见区（上下各带少量预取）的图标进入内存；离屏行的 Arc 释放，
/// 缓存由 IconStore 以固定容量 LRU 持有，句柄峰值与屏幕行数相关而非结果总数。
unsafe fn ensure_visible_icons(app: &mut App) {
    let len = app.results.len();
    if len == 0 {
        app.icons.clear();
        return;
    }
    if app.icons.len() != len {
        app.icons = vec![None; len];
    }
    let (start, end) = visible_icon_range(app);
    for (idx, slot) in app.icons.iter_mut().enumerate() {
        if idx < start || idx >= end {
            *slot = None;
        }
    }
    for idx in start..end {
        if app.icons[idx].is_some() {
            continue;
        }
        let Some(key) = app.row_icon_keys.get(idx).cloned() else {
            continue;
        };
        if let Some(icon) = app.icon_store.get(&key) {
            app.icons[idx] = Some(icon);
        } else {
            request_icon_job(app, &key);
        }
    }
}

unsafe fn list_clamp_state(app: &mut App) {
    let len = app.results.len();
    if len == 0 {
        app.selected_index = 0;
        app.top_index = 0;
        return;
    }
    app.selected_index = app.selected_index.min(len - 1);
    let visible = list_visible_rows(app);
    let max_top = len.saturating_sub(visible);
    app.top_index = app.top_index.min(max_top);
}

unsafe fn ensure_selected_visible(app: &mut App) {
    list_clamp_state(app);
    if app.results.is_empty() {
        return;
    }
    let visible = list_visible_rows(app);
    if app.selected_index < app.top_index {
        app.top_index = app.selected_index;
    } else if app.selected_index >= app.top_index + visible {
        app.top_index = app.selected_index + 1 - visible;
    }
    let max_top = app.results.len().saturating_sub(visible);
    app.top_index = app.top_index.min(max_top);
    ensure_visible_icons(app);
}

/// 上下方向键移动列表选中项（自绘虚拟列表，不需要任何原生 ListBox 消息）。
unsafe fn move_selection(app: &mut App, delta: i32) {
    let len = app.results.len();
    if len == 0 {
        return;
    }
    let current = app.selected_index.min(len - 1) as i32;
    let next = (current + delta).clamp(0, len as i32 - 1) as usize;
    let changed = next != app.selected_index;
    app.selected_index = next;
    ensure_selected_visible(app);
    if changed && !app.hwnd.is_null() {
        invalidate_list_region(app);
    }
}

/// 结果列表行高：开启详情行时每条两行（名称 + 详情，58），关闭时单行紧凑列表（38）。
fn list_row_height(dpi: u32, show_details: bool) -> i32 {
    if show_details {
        px(dpi, 58.0).max(1)
    } else {
        px(dpi, 38.0).max(1)
    }
}

/// 结果详情行文本：目标（程序/文件路径或网址）+ 用户标签 + 备注，空项省略。
fn entry_detail_line(fact: &Fact, ann: &Annotation) -> String {
    let mut parts: Vec<String> = Vec::new();
    let target = fact.target.trim();
    if !target.is_empty() {
        parts.push(target.to_string());
    }
    if !ann.tags.is_empty() {
        parts.push(format!("标签：{}", ann.tags.join(", ")));
    }
    if let Some(note) = ann.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("备注：{note}"));
    }
    parts.join("  ·  ")
}

/// 接收滚轮增量并立即应用：高精度滚轮/触控板的小增量累加保存，
/// 满 120 滚 3 行。直接同步滚动并重绘，不再依赖低优先级的 WM_TIMER，
/// 避免连续滚轮输入时定时器消息被消息队列饿死，导致滚动一段后界面停住不刷新。
unsafe fn handle_wheel(app: &mut App, delta: i32) {
    if app.results.is_empty() {
        app.wheel_accum = 0;
        return;
    }
    app.wheel_accum = app.wheel_accum.saturating_add(delta).clamp(-2400, 2400);
    let steps = app.wheel_accum / 120;
    if steps == 0 {
        return;
    }
    // 已到边界也消耗本次步数，避免余量累积导致反向滚动迟钝
    app.wheel_accum -= steps * 120;
    let len = app.results.len();
    let old_selected = app.selected_index.min(len - 1);
    let old_top = app.top_index;
    // 滚轮等价于按 3 行步进移动选中项，视口随选中项到达边缘时滚动：
    // 选中框和列表一起移动，滚动方向/进度清晰可见。
    let delta = -steps * 3;
    let next_selected = (old_selected as i32 + delta).clamp(0, len as i32 - 1) as usize;
    app.selected_index = next_selected;
    ensure_selected_visible(app);
    if app.selected_index == old_selected && app.top_index == old_top {
        return;
    }
    if app.hwnd.is_null() {
        return;
    }
    if preview_enabled_for(app) {
        invalidate_results_regions(app);
    } else {
        invalidate_list_region(app);
    }
    if app.preview_enabled && app.search_mode == SearchMode::Files {
        schedule_preview(app.hwnd);
    }
    // 立即绘制列表脏区：连续滚轮事件下也保证每一帧可见刷新。
    let _ = UpdateWindow(app.hwnd);
}

/// 鼠标点击命中列表中的哪一行。
unsafe fn list_row_hit(app: &App, pt: &POINT) -> Option<usize> {
    if app.results.is_empty() {
        return None;
    }
    let r = client_list_rect(app);
    if !point_in_rect(pt, &r) {
        return None;
    }
    let row_h = list_row_height(app.dpi, app.show_details).max(1);
    let row = ((pt.y - r.top) / row_h).max(0) as usize;
    let visible = list_visible_rows(app);
    let top = app.top_index.min(app.results.len().saturating_sub(visible));
    let idx = top + row;
    if idx < app.results.len() {
        Some(idx)
    } else {
        None
    }
}

/// 点选某一行：更新选中并确保可见，搜索框保持焦点。
unsafe fn select_list_row(app: &mut App, idx: usize) {
    if app.results.is_empty() {
        return;
    }
    app.selected_index = idx.min(app.results.len() - 1);
    ensure_selected_visible(app);
    // 鼠标点选与上下键移动都必须重绘列表；只更新选中状态不重绘会让选中框停在旧行，
    // 右侧预览虽然已切到新项，左侧仍显示旧选中框（表现为“选中框一直不动”）。
    invalidate_list_region(app);
}

/// 启动当前选中条目（未选中时取第一条）；成功后隐藏窗口。
/// 只记录成功的 Program / Url 启动，不记录搜索词、键盘输入或本地文件浏览。
unsafe fn activate_selection(app: &mut App) {
    let Some(idx) = selected_result_index(app) else {
        return;
    };
    let Some(scored) = app.results.get(idx) else {
        return;
    };
    let target = scored.item.fact.target.clone();
    let kind = scored.item.fact.kind;
    let item_id = scored.item.fact.id.0.clone();
    if launch(&target, kind).is_ok() {
        if matches!(kind, EntryKind::Program | EntryKind::Url) {
            app.usage.record(&item_id, unix_now());
            if !app.hwnd.is_null() {
                SetTimer(app.hwnd, TIMER_USAGE_SAVE, USAGE_SAVE_DELAY_MS, None);
            }
        }
        hide_launcher(app.hwnd);
    }
}

/// 把窗口激活到前台并把焦点放到搜索框。
///
/// 后台进程直接 SetForegroundWindow 会被前台锁拦下（窗口显示了但键盘焦点还在别的程序，
/// 打字进不了搜索框）。这里用「模拟一次 Alt 键」解锁 + AttachThreadInput 兜底，确保拿到焦点。
unsafe fn activate_window(hwnd: HWND, edit: HWND) {
    // 临时把前台锁超时设为 0（允许任意进程切换前台），这是绕过前台锁最可靠的一招；
    // 配合 AttachThreadInput 与模拟 Alt 键，多尝试几次直到窗口真正成为前台。
    let mut old_timeout: u32 = 0;
    let got = SystemParametersInfoW(
        SPI_GETFOREGROUNDLOCKTIMEOUT,
        0,
        &mut old_timeout as *mut u32 as *mut std::ffi::c_void,
        0,
    );
    if got != 0 && old_timeout != 0 {
        SystemParametersInfoW(
            SPI_SETFOREGROUNDLOCKTIMEOUT,
            0,
            ptr::null_mut(),
            SPIF_SENDCHANGE,
        );
    }
    LockSetForegroundWindow(LSFW_UNLOCK);

    ShowWindow(hwnd, SW_SHOW);
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_SHOWWINDOW | SWP_NOSIZE | SWP_NOMOVE,
    );
    BringWindowToTop(hwnd);

    let cur_tid = GetCurrentThreadId();
    for _ in 0..4 {
        if GetForegroundWindow() == hwnd {
            break;
        }
        let fg = GetForegroundWindow();
        let fg_tid = GetWindowThreadProcessId(fg, ptr::null_mut());
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
        keybd_event(VK_MENU as u8, 0, 0, 0);
        keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
        SetForegroundWindow(hwnd);
        BringWindowToTop(hwnd);
        SwitchToThisWindow(hwnd, 1);
        SetFocus(edit);
        if attached {
            AttachThreadInput(cur_tid, fg_tid, 0);
        }
        // 大多数情况第一次尝试就已拿到前台；成功立即返回，不再空等。
        if GetForegroundWindow() == hwnd {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }

    if got != 0 && old_timeout != 0 {
        SystemParametersInfoW(
            SPI_SETFOREGROUNDLOCKTIMEOUT,
            old_timeout,
            ptr::null_mut(),
            SPIF_SENDCHANGE,
        );
    }
    SetFocus(edit);
}

/// 同步占位提示窗口显隐：逐像素 alpha 玻璃模式下占位提示改由 EDIT 自身绘制，
/// 独立子窗口始终隐藏，避免遮挡原生输入光标；普通模式下仍用独立子窗口。
unsafe fn sync_placeholder_window(app: &App) {
    if app.placeholder.is_null() {
        return;
    }
    let alpha_mode = MAIN_ALPHA_GLASS.load(Ordering::SeqCst);
    let empty = !app.edit.is_null() && GetWindowTextLengthW(app.edit) == 0;
    let show = empty && !app.ime_composing && !alpha_mode;
    ShowWindow(
        app.placeholder,
        if show { SW_SHOWNOACTIVATE } else { SW_HIDE },
    );
    if show {
        InvalidateRect(app.placeholder, ptr::null(), 0);
    }
    if alpha_mode && !app.edit.is_null() {
        InvalidateRect(app.edit, ptr::null(), 0);
    }
}

/// 只失效光标所在的小竖条，避免定时闪烁时整块重绘输入区。
unsafe fn invalidate_edit_caret_strip(app: &App) {
    if app.edit.is_null() {
        return;
    }
    let mut client: RECT = zeroed();
    GetClientRect(app.edit, &mut client);
    if client.right <= client.left || client.bottom <= client.top {
        return;
    }
    let mut pt: POINT = zeroed();
    if GetCaretPos(&mut pt) == 0 {
        // 查询不到光标位置时退回整块失效，优先保证画面正确。
        InvalidateRect(app.edit, ptr::null(), 0);
        return;
    }
    let rc = RECT {
        left: (pt.x - 3).max(client.left),
        top: client.top,
        right: (pt.x + 4).min(client.right),
        bottom: client.bottom,
    };
    if rc.right > rc.left && rc.bottom > rc.top {
        InvalidateRect(app.edit, &rc, 0);
    }
}

unsafe fn stop_caret_blink_timer(app: &mut App) {
    if !app.hwnd.is_null() {
        KillTimer(app.hwnd, TIMER_CARET_BLINK);
    }
    app.caret_timer_active = false;
}

/// 输入、点击、光标移动或重新聚焦后：光标立即恢复可见，并按系统闪烁间隔重新计时；
/// 同时刷新活动时间，供 SPI_GETCARETTIMEOUT 停止闪烁省电。
unsafe fn reset_caret_blink(app: &mut App) {
    if app.edit.is_null() || app.hwnd.is_null() {
        return;
    }
    if !MAIN_ALPHA_GLASS.load(Ordering::SeqCst) || GetFocus() != app.edit {
        return;
    }
    app.caret_blink_on = true;
    app.caret_last_activity = Some(Instant::now());
    match caret_blink_interval_ms(GetCaretBlinkTime()) {
        None => {
            // INFINITE：系统设置不闪烁，保持常亮且不占定时器。
            KillTimer(app.hwnd, TIMER_CARET_BLINK);
            app.caret_timer_active = false;
        }
        Some(ms) => {
            let id = SetTimer(app.hwnd, TIMER_CARET_BLINK, ms, None);
            app.caret_timer_active = id != 0;
        }
    }
    invalidate_edit_caret_strip(app);
}

unsafe fn handle_caret_blink_timer(hwnd: HWND, app: &mut App) {
    if !MAIN_ALPHA_GLASS.load(Ordering::SeqCst)
        || app.edit.is_null()
        || GetFocus() != app.edit
        || IsWindowVisible(hwnd) == 0
    {
        KillTimer(hwnd, TIMER_CARET_BLINK);
        app.caret_timer_active = false;
        return;
    }
    let timeout = caret_timeout_ms();
    let idle_ms = app
        .caret_last_activity
        .map(|t| t.elapsed().as_millis())
        .unwrap_or(0);
    if caret_blink_timed_out(timeout, idle_ms) {
        // 与系统一致：静置超过 SPI_GETCARETTIMEOUT 后停止闪烁，保持实心可见。
        KillTimer(hwnd, TIMER_CARET_BLINK);
        app.caret_timer_active = false;
        if !app.caret_blink_on {
            app.caret_blink_on = true;
            invalidate_edit_caret_strip(app);
        }
        return;
    }
    app.caret_blink_on = !app.caret_blink_on;
    invalidate_edit_caret_strip(app);
}

/// 在逐像素 alpha 的 EDIT 表面上用显式 alpha 画实心输入光标。
///
/// 系统光标（CreateCaret/ShowCaret）通过 XOR 反色屏幕像素来显示，而本窗口的透明表面
/// 背景 alpha=0；不同 Windows/DWM/显卡组合下反色结果不一定能透出（4070S 上会出现
/// 点击后完全看不到光标）。因此隐藏系统光标，由本层写入不透明白色竖条，位置仍取原生
/// EDIT 维护的光标坐标；是否显示由 `App.caret_blink_on` 的状态机控制。
unsafe fn paint_edit_caret(hwnd: HWND, hdc: HDC, client: RECT, render_dpi: u32) {
    HideCaret(hwnd);
    if GetFocus() != hwnd {
        return;
    }
    let app = APP_PTR as *const App;
    if app.is_null() || !(*app).caret_blink_on {
        return;
    }
    let mut ac: RECT = zeroed();
    GetClientRect(hwnd, &mut ac);
    let aw = (ac.right - ac.left).max(1);
    let ah = (ac.bottom - ac.top).max(1);
    let mut pt: POINT = zeroed();
    if GetCaretPos(&mut pt) != 0 {
        pt.x = scale_coord(pt.x, aw, client.right - client.left);
        pt.y = scale_coord(pt.y, ah, client.bottom - client.top);
    } else {
        // 兜底：原生光标暂时不可查询时，把光标放到当前文本末尾。
        pt.x = scale_coord(1, aw, client.right - client.left);
        pt.y = 0;
        let len = GetWindowTextLengthW(hwnd);
        if len > 0 {
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1) as usize;
            let old_font = SelectObject(hdc, FONT_SEARCH as HGDIOBJ);
            let mut sz: SIZE = zeroed();
            if n > 0 && GetTextExtentPoint32W(hdc, buf.as_ptr(), n as i32, &mut sz) != 0 {
                pt.x += sz.cx;
            }
            SelectObject(hdc, old_font);
        }
    }
    let old_font = SelectObject(hdc, FONT_SEARCH as HGDIOBJ);
    let mut tm: TEXTMETRICW = zeroed();
    let tm_ok = GetTextMetricsW(hdc, &mut tm);
    SelectObject(hdc, old_font);
    let caret_w = px(render_dpi, 1.0).max(1);
    let caret_h = if tm_ok != 0 && tm.tmHeight > 0 {
        tm.tmHeight
    } else {
        px(render_dpi, 25.0)
    };
    let rc = RECT {
        left: pt.x.max(client.left),
        top: pt.y.max(client.top),
        right: (pt.x + caret_w).min(client.right),
        bottom: (pt.y + caret_h).min(client.bottom),
    };
    if rc.right > rc.left && rc.bottom > rc.top {
        let white = GetStockObject(0) as HBRUSH; // WHITE_BRUSH
        ui_opaque_layer(hdc, rc, 0, |mem| {
            FillRect(mem, &rc, white);
        });
    }
}

/// 逐像素 alpha 玻璃模式下，原生单行 EDIT 的系统绘制不含 alpha（文字会消失/变透明），
/// 这里接管 WM_PAINT：清成透明黑，用透明文本合成画正文，选区背景按不透明图层合成。
/// 空文本时占位提示也在同一 HDC 内绘制；系统光标改用显式 alpha 自绘，不依赖 XOR 反色。
unsafe fn paint_edit_alpha(
    hwnd: HWND,
    hdc: HDC,
    dirty_render: RECT,
    client: RECT,
    actual_w: i32,
    actual_h: i32,
    render_dpi: u32,
) {
    FillRect(hdc, &dirty_render, GetStockObject(4) as HBRUSH); // BLACK_BRUSH → ARGB 0
    if client.right <= client.left || client.bottom <= client.top {
        return;
    }
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        let app = APP_PTR as *const App;
        if !app.is_null() && !(*app).ime_composing {
            let files_mode = (*app).search_mode == SearchMode::Files;
            let txt = wide(if files_mode {
                "搜索本地文件…（Tab 切回应用/网址）"
            } else {
                "搜索应用、网址…（Tab 切到本地文件）"
            });
            let pad_x = px(render_dpi, 2.0);
            let mut rc = RECT {
                left: pad_x.min(client.right - 1),
                top: 0,
                right: (client.right - pad_x).max(pad_x + 1),
                bottom: client.bottom,
            };
            let _ = ui_alpha_text(hdc, COLOR_TEXT3, client, |mem| {
                SelectObject(mem, FONT_SEARCH as HGDIOBJ);
                SetBkMode(mem, TRANSPARENT as i32);
                SetTextColor(mem, 0x00FFFFFF);
                DrawTextW(
                    mem,
                    txt.as_ptr(),
                    -1,
                    &mut rc,
                    DT_TOP | DT_SINGLELINE | DT_LEFT | DT_NOPREFIX,
                );
            });
        }
        paint_edit_caret(hwnd, hdc, client, render_dpi);
        return;
    }
    let mut text = vec![0u16; len as usize + 1];
    let n = GetWindowTextW(hwnd, text.as_mut_ptr(), len + 1) as usize;
    if n == 0 {
        paint_edit_caret(hwnd, hdc, client, render_dpi);
        return;
    }
    text.truncate(n + 1);

    // EM_GETSEL：无缓冲区参数时，低字为起点、高字为终点。
    let sel_raw = SendMessageW(hwnd, 0x00B0, 0, 0) as u32;
    let mut s1 = (sel_raw & 0xffff) as usize;
    let mut s2 = ((sel_raw >> 16) & 0xffff) as usize;
    if s1 > s2 {
        std::mem::swap(&mut s1, &mut s2);
    }
    s1 = s1.min(n);
    s2 = s2.min(n);

    // EM_POSFROMCHAR(index=0)：返回第 0 个字符在客户区的坐标（横向滚动时为负）。
    // 原生 EDIT 按实际 DPI 的字体计算坐标，这里映射到超采样画布坐标。
    let pos0 = SendMessageW(hwnd, 0x00D6, 0, 0) as u32;
    let x0_raw = (pos0 & 0xffff) as u16 as i16 as i32;
    let y0_raw = ((pos0 >> 16) & 0xffff) as u16 as i16 as i32;
    let x0 = scale_coord(x0_raw, actual_w, client.right - client.left);
    let y0 = scale_coord(y0_raw, actual_h, client.bottom - client.top);

    let old_font = SelectObject(hdc, FONT_SEARCH as HGDIOBJ);
    let mut total: SIZE = zeroed();
    GetTextExtentPoint32W(hdc, text.as_ptr(), n as i32, &mut total);
    let line_h = total.cy.max(1).min(client.bottom - client.top);
    if s1 < s2 {
        let mut prefix: SIZE = zeroed();
        GetTextExtentPoint32W(hdc, text.as_ptr(), s1 as i32, &mut prefix);
        let x1 = x0 + prefix.cx;
        let mut prefix2: SIZE = zeroed();
        GetTextExtentPoint32W(hdc, text.as_ptr(), s2 as i32, &mut prefix2);
        let x2 = x0 + prefix2.cx;
        let sel_rc = RECT {
            left: x1.max(client.left),
            top: y0.max(client.top),
            right: x2.min(client.right),
            bottom: (y0 + line_h).min(client.bottom),
        };
        if sel_rc.right > sel_rc.left && sel_rc.bottom > sel_rc.top {
            ui_opaque_layer(hdc, sel_rc, 0, |mem| {
                FillRect(mem, &sel_rc, BRUSH_SELECTED as HBRUSH);
            });
        }
    }
    SelectObject(hdc, old_font);

    let r = RECT {
        left: x0,
        top: y0,
        right: x0 + total.cx + px(render_dpi, 8.0),
        bottom: (y0 + line_h + px(render_dpi, 4.0)).max(client.bottom),
    };
    let _ = ui_alpha_text(hdc, COLOR_TEXT, client, |mem| {
        let mut rr = r;
        SelectObject(mem, FONT_SEARCH as HGDIOBJ);
        SetTextColor(mem, 0x00FFFFFF);
        SetBkMode(mem, TRANSPARENT as i32);
        DrawTextW(
            mem,
            text.as_ptr(),
            -1,
            &mut rr,
            DT_TOP | DT_SINGLELINE | DT_LEFT | DT_NOPREFIX,
        );
    });
    paint_edit_caret(hwnd, hdc, client, render_dpi);
}

/// 编辑框子类过程：把回车 / 上下 / Esc 从编辑框转发为启动器语义。
unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let app = APP_PTR as *mut App;
    if app.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app_ref = &*app;
    if msg == WM_ERASEBKGND {
        return 1;
    }
    if MAIN_ALPHA_GLASS.load(Ordering::SeqCst) && msg == WM_PAINT {
        let mut ps: PAINTSTRUCT = zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        if !hdc.is_null() {
            let mut client: RECT = zeroed();
            GetClientRect(hwnd, &mut client);
            let cw = client.right - client.left;
            let ch = client.bottom - client.top;
            let dpi = GetDpiForWindow(hwnd).max(96);
            let rdpi = render_dpi_for(dpi);
            let rw = render_dim(cw, dpi, rdpi);
            let rh = render_dim(ch, dpi, rdpi);
            let dirty = if ps.rcPaint.right > ps.rcPaint.left && ps.rcPaint.bottom > ps.rcPaint.top {
                ps.rcPaint
            } else {
                client
            };
            let edit_frame = ptr::addr_of_mut!(FRAME_EDIT);
            if let Some((frame_scope, frame_dc)) = if cw > 0 && ch > 0 {
                FrameScope::enter(edit_frame, hdc, rw, rh)
            } else {
                None
            } {
                let client_r = RECT { left: 0, top: 0, right: rw, bottom: rh };
                FillRect(frame_dc, &client_r, GetStockObject(4) as HBRUSH);
                {
                    let _font_scope = PaintFontScope::enter();
                    let _alpha_paint = AlphaPaintScope::enter(true);
                    let dirty_r = scale_rect_to(dirty, cw, ch, rw, rh);
                    paint_edit_alpha(hwnd, frame_dc, dirty_r, client_r, cw, ch, rdpi);
                }
                frame_commit_scaled_ex(edit_frame, hdc, &dirty, cw, ch, true, false);
                drop(frame_scope);
            } else {
                // 离屏面分配失败时退回旧路径，保证输入框仍可见。
                let _alpha_paint = AlphaPaintScope::enter(true);
                paint_edit_alpha(hwnd, hdc, ps.rcPaint, client, cw, ch, dpi);
            }
            EndPaint(hwnd, &ps);
        }
        return 0;
    }
    if msg == WM_KEYDOWN || msg == 0x0102 {
        // 0x0102 = WM_CHAR：输入/按键都会重置空闲裁剪计时
        defer_idle_trim(app_ref.hwnd);
    }
    // 输入法组合输入期间隐藏占位提示，避免与 preedit 文字重叠。
    if msg == WM_IME_STARTCOMPOSITION || msg == WM_IME_ENDCOMPOSITION {
        if msg == WM_IME_STARTCOMPOSITION {
            (*app).ime_composing = true;
        }
        let res = call_orig_edit(app_ref, hwnd, msg, wparam, lparam);
        if msg == WM_IME_ENDCOMPOSITION {
            (*app).ime_composing = false;
        }
        // 输入法组合开始/结束时同步刷新列表文字淡化状态
        if !app_ref.hwnd.is_null() {
            InvalidateRect(app_ref.hwnd, ptr::null(), 0);
        }
        if !app_ref.placeholder.is_null() {
            sync_placeholder_window(app_ref);
        }
        // 组合期间 EN_CHANGE 被跳过，组合结束后按最终文本补发一次搜索
        if msg == WM_IME_ENDCOMPOSITION {
            refresh_list(&mut *app);
            if MAIN_ALPHA_GLASS.load(Ordering::SeqCst) {
                reset_caret_blink(&mut *app);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
        }
        return res;
    }
    if msg == WM_KEYDOWN {
        match wparam as u16 {
            VK_RETURN => {
                activate_selection(&mut *app);
                return 0;
            }
            VK_DOWN => {
                move_selection(&mut *app, 1);
                if app_ref.search_mode == SearchMode::Files && app_ref.preview_enabled {
                    schedule_preview(app_ref.hwnd);
                }
                return 0;
            }
            VK_UP => {
                move_selection(&mut *app, -1);
                if app_ref.search_mode == SearchMode::Files && app_ref.preview_enabled {
                    schedule_preview(app_ref.hwnd);
                }
                return 0;
            }
            // 原生单行 EDIT 不处理 Ctrl+A；补成全选，避免快捷键无效或只响一声。
            0x41 => {
                if (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 {
                    SendMessageW(hwnd, 0x00B1, 0, -1); // EM_SETSEL(0, -1)
                    if MAIN_ALPHA_GLASS.load(Ordering::SeqCst) {
                        reset_caret_blink(&mut *app);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    return 0;
                }
            }
            0x44 => {
                // Ctrl+D：切换右侧详情/预览面板显示与隐藏
                if (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 {
                    (*app).preview_enabled = !(*app).preview_enabled;
                    if !(*app).preview_enabled {
                        clear_preview(&mut *app);
                    } else if (*app).search_mode == SearchMode::Files
                        && !(*app).results.is_empty()
                    {
                        schedule_preview((*app).hwnd);
                    }
                    layout_window((*app).hwnd, &*app);
                    InvalidateRect((*app).hwnd, ptr::null(), 1);
                    return 0;
                }
            }
            VK_ESCAPE => {
                // 锁定常显时不隐藏；点「已锁定」按钮解除后才恢复 Esc 隐藏
                if !app_ref.pinned {
                    hide_launcher(app_ref.hwnd);
                }
                return 0;
            }
            VK_TAB => {
                // Tab 在「应用/网址」与「本地文件」检索之间切换，保留已输入的关键词并立即重查
                let target = if (*app).search_mode == SearchMode::Files {
                    SearchMode::Normal
                } else {
                    SearchMode::Files
                };
                switch_search_mode(&mut *app, target);
                return 0;
            }
            _ => {}
        }
    }
    if msg == WM_MOUSEWHEEL {
        // 自绘列表直接接管滚轮：焦点在搜索框时滚轮也滚结果列表，高精度增量累加并同步刷新。
        let delta = ((wparam >> 16) as u16 as i16) as i32;
        handle_wheel(&mut *app, delta);
        return 0;
    }
    // 占位提示是叠在编辑框上的独立子窗口；EDIT 在点击定位光标/失焦聚焦/闪烁时会局部重绘，
    // 部分像素会盖住占位层下方内容，因此这些消息处理完后立刻整块重绘占位层。
    let res = call_orig_edit(app_ref, hwnd, msg, wparam, lparam);
    if msg == WM_SETFOCUS
        || msg == WM_KILLFOCUS
        || msg == WM_LBUTTONDOWN
        || msg == WM_LBUTTONUP
        || msg == WM_LBUTTONDBLCLK
    {
        if !app_ref.placeholder.is_null() {
            sync_placeholder_window(app_ref);
        }
    }
    if MAIN_ALPHA_GLASS.load(Ordering::SeqCst)
        && matches!(
            msg,
            WM_SETFOCUS
                | WM_KILLFOCUS
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_LBUTTONDBLCLK
                | WM_MOUSEMOVE
                | WM_KEYDOWN
                | WM_KEYUP
                | 0x0102 // WM_CHAR
                | 0x000C // WM_SETTEXT
                | 0x0300 // WM_CUT
                | 0x0301 // WM_COPY
                | 0x0302 // WM_PASTE
                | 0x0303 // WM_CLEAR
                | 0x0304 // WM_UNDO
        )
    {
        if msg == WM_SETFOCUS
            || msg == WM_LBUTTONDOWN
            || msg == WM_LBUTTONUP
            || msg == WM_LBUTTONDBLCLK
        {
            HideCaret(hwnd);
        }
        match msg {
            WM_SETFOCUS => reset_caret_blink(&mut *app),
            WM_KILLFOCUS => {
                stop_caret_blink_timer(&mut *app);
                (*app).caret_blink_on = true;
            }
            WM_MOUSEMOVE => {
                // 仅按住左键拖动选区时视为光标活动；普通悬停不打断闪烁。
                if (wparam as u32 & 0x0001) != 0 {
                    reset_caret_blink(&mut *app);
                }
            }
            _ => reset_caret_blink(&mut *app),
        }
        // 光标由 paint_edit_caret 自绘；按键/点击/选区变化后刷新其位置与选区内文字。
        InvalidateRect(hwnd, ptr::null(), 0);
    }
    res
}

/// 占位提示子类过程：鼠标命中返回 HTTRANSPARENT，让点击穿透到下层编辑框。
unsafe extern "system" fn placeholder_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        return HTTRANSPARENT;
    }
    if msg == WM_ERASEBKGND {
        return 1;
    }
    let app = APP_PTR as *mut App;
    if msg == WM_PAINT {
        // 自绘占位提示：不画背景（透出下层编辑框），并重置裁剪区，
        // 避免被局部更新区域裁成一截。
        let files_mode = !app.is_null() && (*app).search_mode == SearchMode::Files;
        let mut ps: PAINTSTRUCT = zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        if !hdc.is_null() {
            SelectClipRgn(hdc, ptr::null_mut());
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let cw = rc.right;
            let ch = rc.bottom;
            let dpi = if !app.is_null() { (*app).dpi.max(96) } else { GetDpiForWindow(hwnd).max(96) };
            let rdpi = render_dpi_for(dpi);
            let rw = render_dim(cw, dpi, rdpi);
            let rh = render_dim(ch, dpi, rdpi);
            let txt = wide(if files_mode {
                "搜索本地文件…（Tab 切回应用/网址）"
            } else {
                "搜索应用、网址…（Tab 切到本地文件）"
            });
            // 原生单行 EDIT 的文字行盒贴控件顶边排布（并非在 44px 高度里垂直居中）。
            // 占位层必须同样顶对齐，否则占位文字会比光标/实际输入文字低约 9px。
            let flags = DT_TOP | DT_SINGLELINE | DT_LEFT | DT_NOPREFIX;
            let ph_frame = ptr::addr_of_mut!(FRAME_PLACEHOLDER);
            if cw > 0 && ch > 0 {
                if let Some((frame_scope, frame_dc)) = FrameScope::enter(ph_frame, hdc, rw, rh) {
                    let rrc = RECT { left: 0, top: 0, right: rw, bottom: rh };
                    FillRect(frame_dc, &rrc, GetStockObject(4) as HBRUSH); // ARGB 0 透明底
                    {
                        let _font_scope = PaintFontScope::enter();
                        // 超采样灰度文字掩码 → 预乘 alpha，再降采样并用 AlphaBlend 叠到下层编辑框上。
                        let _ = ui_alpha_text(frame_dc, COLOR_TEXT3, rrc, |mem| {
                            SelectObject(mem, FONT_SEARCH as HGDIOBJ);
                            SetBkMode(mem, TRANSPARENT as i32);
                            SetTextColor(mem, 0x00FFFFFF);
                            let mut rr = rrc;
                            DrawTextW(mem, txt.as_ptr(), -1, &mut rr, flags);
                        });
                    }
                    let dirty = if ps.rcPaint.right > ps.rcPaint.left && ps.rcPaint.bottom > ps.rcPaint.top {
                        ps.rcPaint
                    } else {
                        rc
                    };
                    frame_commit_scaled_ex(ph_frame, hdc, &dirty, cw, ch, true, true);
                    drop(frame_scope);
                    EndPaint(hwnd, &ps);
                    return 0;
                }
            }
            let prev = SelectObject(hdc, FONT_SEARCH as HGDIOBJ);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, COLOR_TEXT3);
            let alpha_mode = MAIN_ALPHA_GLASS.load(Ordering::SeqCst);
            if alpha_mode {
                let _alpha_paint = AlphaPaintScope::enter(true);
                // 逐像素 alpha 玻璃模式：占位文字不能直接 GDI 写透明表面，走灰度掩码→alpha 合成。
                let _ = ui_alpha_text(hdc, COLOR_TEXT3, rc, |mem| {
                    SelectObject(mem, FONT_SEARCH as HGDIOBJ);
                    SetBkMode(mem, TRANSPARENT as i32);
                    SetTextColor(mem, 0x00FFFFFF);
                    let mut rr = rc;
                    DrawTextW(mem, txt.as_ptr(), -1, &mut rr, flags);
                });
            } else {
                DrawTextW(hdc, txt.as_ptr(), -1, &mut rc, flags);
            }
            SelectObject(hdc, prev);
        }
        EndPaint(hwnd, &ps);
        return 0;
    }
    if app.is_null() || (*app).placeholder_orig_proc == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    CallWindowProcW(
        std::mem::transmute::<isize, windows_sys::Win32::UI::WindowsAndMessaging::WNDPROC>(
            (*app).placeholder_orig_proc,
        ),
        hwnd,
        msg,
        wparam,
        lparam,
    )
}

#[inline]
unsafe fn call_orig_edit(
    app_ref: &App,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    CallWindowProcW(
        std::mem::transmute::<isize, windows_sys::Win32::UI::WindowsAndMessaging::WNDPROC>(
            app_ref.edit_orig_proc,
        ),
        hwnd,
        msg,
        wparam,
        lparam,
    )
}

// ======================= 设置窗口（深色独立窗口 + 自绘控件） =======================

const SET_FOLDER_LIST: i32 = 2101;
const SET_URL_LIST: i32 = 2102;
const SET_EVERYTHING_PATH_EDIT: i32 = 2103;
const SET_ARKE_PATH_EDIT: i32 = 2104;
const SET_PAGE_COUNT: usize = 6;
const SET_NAV_TITLES: [&str; SET_PAGE_COUNT] = [
    "基本设置",
    "网址书签",
    "Agent 与网页",
    "本地搜索",
    "关于与更新",
    "已排除",
];
const SET_MOD_LABELS: [&str; 4] = ["Win", "Alt", "Ctrl", "Shift"];

/// 设置页更新请求使用全局单调代际，永不复用：旧窗口/旧线程的事件即使因 HWND 回收
/// 投递到新设置窗口，也会因代际不匹配被丢弃。与搜索/图标/预览的 gen/seq 规则一致。
static NEXT_UPDATE_REQ: AtomicU64 = AtomicU64::new(1);
fn next_update_req() -> u64 {
    NEXT_UPDATE_REQ.fetch_add(1, Ordering::Relaxed)
}

/// 设置页「关于与更新」的界面状态；后台检查/下载线程只通过 WM_APP_UPDATE 回投结果。
#[derive(Clone)]
enum UpdUi {
    Idle,
    Checking,
    UpToDate {
        latest: String,
    },
    Available {
        info: UpdateInfo,
    },
    Downloading {
        info: UpdateInfo,
        done: u64,
        total: u64,
    },
    Ready {
        info: UpdateInfo,
    },
    Installing {
        info: UpdateInfo,
    },
    Error {
        message: String,
        retry: UpdateRetry,
    },
}

/// Error 状态显式记录「重试」要执行的下一动作，避免根据失败信息猜测重试语义。
#[derive(Clone)]
enum UpdateRetry {
    Recheck,
    Download(UpdateInfo),
    Install(UpdateInfo),
}

struct UpdateEvent {
    req: u64,
    kind: UpdateEventKind,
}

enum UpdateEventKind {
    CheckDone(Result<updater::CheckOutcome, String>),
    /// 下载暂存结果；第二个字段是发起下载时的版本信息，失败后重试仍可用。
    Staged(Result<UpdateInfo, String>, UpdateInfo),
}

const AUTOSTART_REG_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_VALUE_NAME: &str = "QuickLaunch";

fn autostart_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// 按设置写入/移除当前用户的开机启动项（HKCU Run）。
/// 写入当前 exe 的带引号绝对路径；关闭时只删除我们的 value，不影响其它启动项。
unsafe fn sync_windows_autostart(enabled: bool) -> Result<(), String> {
    let reg_path = wide(AUTOSTART_REG_PATH);
    let value_name = wide(AUTOSTART_VALUE_NAME);
    if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("读取当前程序路径失败：{e}"))?;
        let command = autostart_command(&exe);
        let data = wide(&command);
        let mut key: HKEY = ptr::null_mut();
        let mut disposition: u32 = 0;
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            reg_path.as_ptr(),
            0,
            ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            ptr::null(),
            &mut key,
            &mut disposition,
        );
        if rc != ERROR_SUCCESS {
            return Err(format!("写入开机启动项失败（Win32 错误 {rc}）"));
        }
        let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2);
        let rc = RegSetValueExW(
            key,
            value_name.as_ptr(),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        );
        RegCloseKey(key);
        if rc != ERROR_SUCCESS {
            return Err(format!("写入开机启动项失败（Win32 错误 {rc}）"));
        }
        Ok(())
    } else {
        let mut key: HKEY = ptr::null_mut();
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            reg_path.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        );
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("打开开机启动项失败（Win32 错误 {rc}）"));
        }
        let rc = RegDeleteValueW(key, value_name.as_ptr());
        RegCloseKey(key);
        if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
            return Err(format!("移除开机启动项失败（Win32 错误 {rc}）"));
        }
        Ok(())
    }
}

#[derive(Clone)]
enum ExcludedKind {
    Item(ItemId),
    FilePath(String),
}

#[derive(Clone)]
struct ExcludedRow {
    kind: ExcludedKind,
    title: String,
    detail: String,
}

/// 汇总当前被排除的内容：应用/网址（Catalog 中 hidden=true）与本地文件黑名单。
fn collect_excluded_rows(cfg: &Config, catalog: &Catalog) -> Vec<ExcludedRow> {
    let mut rows = Vec::new();
    for item in &catalog.items {
        if item.annotation.hidden {
            let title = item.display_name().trim().to_string();
            rows.push(ExcludedRow {
                kind: ExcludedKind::Item(item.fact.id.clone()),
                title: if title.is_empty() { item.fact.target.clone() } else { title },
                detail: format!("应用/网址  ·  {}", item.fact.target),
            });
        }
    }
    for path in &cfg.search.excluded_paths {
        let p = Path::new(path);
        let title = p
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(path.as_str())
            .to_string();
        rows.push(ExcludedRow {
            kind: ExcludedKind::FilePath(path.clone()),
            title,
            detail: format!("本地文件  ·  {path}"),
        });
    }
    rows
}

/// 恢复单个被排除的条目/路径；立即写回统一状态仓库，主窗口通过 reload.signal 热重载。
fn persist_restore_excluded(row: &ExcludedRow) -> bool {
    match &row.kind {
        ExcludedKind::Item(id) => {
            let id = id.clone();
            Repository::from_data_dir()
                .update(|state| {
                    if let Some(item) = state.catalog.items.iter_mut().find(|i| i.fact.id == id) {
                        item.annotation.hidden = false;
                    }
                    Ok(())
                })
                .is_ok()
        }
        ExcludedKind::FilePath(path) => {
            let key = normalize_exclude_key(path);
            Repository::from_data_dir()
                .update(|state| {
                    state
                        .config
                        .search
                        .excluded_paths
                        .retain(|e| normalize_exclude_key(e) != key);
                    Ok(())
                })
                .is_ok()
        }
    }
}

/// 恢复全部已排除内容：所有 hidden 条目重新显示，并清空本地文件黑名单。
fn persist_restore_all_excluded() -> bool {
    Repository::from_data_dir()
        .update(|state| {
            for item in state.catalog.items.iter_mut() {
                item.annotation.hidden = false;
            }
            state.config.search.excluded_paths.clear();
            Ok(())
        })
        .is_ok()
}

struct SettingsState {
    main_hwnd: HWND,
    dpi: u32,
    page: usize,
    url_file: String,
    mods: [bool; 4],
    start_menu: bool,
    desktop: bool,
    /// 是否随 Windows 登录自动在后台启动（写入 HKCU Run 启动项）。
    start_with_windows: bool,
    extra_folders: Vec<String>,
    /// 是否在结果列表显示详情第二行。
    show_details: bool,
    /// 本地文件模式下是否显示右侧预览面板。
    show_preview: bool,
    /// 窗口模糊效果（无玻璃 / 旧版亚克力）。
    glass: GlassMode,
    saved_glass: GlassMode,
    /// 旧版亚克力主题色：颜色（0x00RRGGBB）与不透明度（0-255）独立设置。
    glass_rgb: u32,
    glass_alpha: u8,
    /// 已保存的 #RRGGBBAA，用于取消时回滚与比较。
    saved_glass_tint: String,
    /// 是否正在拖动不透明度滑条。
    opacity_drag: bool,
    url_entries: Vec<UrlEntry>,
    urls_sel: Option<usize>,
    status: String,
    status_err: bool,
    /// 是否有尚未保存的修改（顶栏「已保存 / 未保存」状态）。
    dirty: bool,
    /// 当前页内容滚动偏移（物理像素，>= 0）。
    scroll: i32,
    /// 当前获得焦点的编辑框控件 ID（0 表示无）；用于绘制输入框高亮边框。
    focus_id: i32,
    /// 打开设置/回填文本期间为 true，避免 EN_CHANGE 把初始填充误判为用户修改。
    loading: bool,
    // 基本设置页
    e_key: HWND,
    e_max: HWND,
    l_folders: HWND,
    // Agent 与网页页
    agent_enabled: bool,
    // 网址书签页
    l_urls: HWND,
    e_url_name: HWND,
    e_url_url: HWND,
    e_url_tags: HWND,
    e_url_note: HWND,
    // 本地搜索页
    file_backend: FileBackend,
    /// 文件排序由主列表标题栏的排序菜单修改；设置页保存时原样保留，避免被默认值覆盖。
    file_sort: FileSort,
    auto_start_arke: bool,
    auto_start_everything: bool,
    include_network_drives: bool,
    everything_path: String,
    arke_path: String,
    e_everything_path: HWND,
    e_arke_path: HWND,
    // 关于与更新页（不参与设置保存）
    update: UpdUi,
    update_cancel: Option<Arc<AtomicBool>>,
    /// 当前更新请求代际；事件代际不匹配时一律丢弃。
    update_req: Option<u64>,
    // 已排除内容页（恢复操作立即写盘）
    excluded: Vec<ExcludedRow>,
}

fn ql_data_dir() -> PathBuf {
    crate::config::data_dir()
}

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut std::ffi::c_void,
    cb_data: usize,
}

/// 旧版亚克力：SetWindowCompositionAttribute（user32 未公开导出，动态取地址）
/// ACCENT_ENABLE_ACRYLICBLURBEHIND = 4，GradientColor 为 AABBGGRR（深色 #202124、约 80% 不透明度）。
unsafe fn set_window_accent(hwnd: HWND, state: u32, flags: u32, color: u32) -> bool {
    let user32 = GetModuleHandleW(wide("user32.dll").as_ptr());
    if user32.is_null() {
        return false;
    }
    let Some(proc_addr) = GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr())
    else {
        return false;
    };
    let func: unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32 =
        std::mem::transmute(proc_addr);
    let mut policy = AccentPolicy {
        accent_state: state,
        accent_flags: flags,
        gradient_color: color,
        animation_id: 0,
    };
    let mut data = WindowCompositionAttribData {
        attrib: 19, // WCA_ACCENT_POLICY
        pv_data: &mut policy as *mut AccentPolicy as *mut std::ffi::c_void,
        cb_data: std::mem::size_of::<AccentPolicy>(),
    };
    func(hwnd, &mut data) != 0
}

const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
/// 旧版亚克力叠色由 `appearance.glass_tint` 配置（#RRGGBBAA，默认 #14171CE6）。

/// 用「客户区外一个像素」的区域开启 DWM 逐像素 alpha 合成，但不触发 DWM 自带的模糊/压暗层；
/// 模糊与主题色由紧随其后的 SWCA 旧版亚克力提供。`enable=false` 时关闭该 opt-in。
unsafe fn set_dwm_per_pixel_alpha(hwnd: HWND, enable: bool) -> bool {
    let region = if enable {
        // GDI 会把 (0,0,-1,-1) 规范成左上角外的 (-1,-1) 单像素区域，客户端内无模糊区域。
        CreateRectRgn(0, 0, -1, -1)
    } else {
        ptr::null_mut()
    };
    let mut bb = DWM_BLURBEHIND {
        dwFlags: if enable { DWM_BB_ENABLE | DWM_BB_BLURREGION } else { DWM_BB_ENABLE },
        fEnable: if enable { 1 } else { 0 },
        hRgnBlur: region,
        fTransitionOnMaximized: 0,
    };
    let hr = DwmEnableBlurBehindWindow(hwnd, &mut bb);
    if !region.is_null() {
        DeleteObject(region as HGDIOBJ);
    }
    hr >= 0
}

/// 清掉所有玻璃相关状态，恢复不透明纯深色窗口。
unsafe fn clear_glass(hwnd: HWND) {
    let _ = set_dwm_per_pixel_alpha(hwnd, false);
    let app = APP_PTR as *const App;
    if !app.is_null() && (*app).hwnd == hwnd {
        MAIN_ALPHA_GLASS.store(false, Ordering::SeqCst);
    }
    let _ = set_window_accent(hwnd, ACCENT_DISABLED, 0, 0);
    // 同时清掉旧版本可能残留的 DWM 系统背景（DWMSBT_NONE = 1）
    let none: i32 = 1;
    DwmSetWindowAttribute(
        hwnd,
        38,
        &none as *const i32 as *const std::ffi::c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex & WS_EX_LAYERED as isize) != 0 {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
    }
}

/// 应用窗口模糊效果：
/// - `GlassMode::None`（默认）：不透明纯深色；
/// - `GlassMode::LegacyAcrylic`：旧版亚克力模糊（SetWindowCompositionAttribute，
///   ACCENT_ENABLE_ACRYLICBLURBEHIND）+ DWM 逐像素 alpha（不再用 WS_EX_LAYERED 色键）。
///   文字与控件由绘制层写入预乘 alpha，DWM 直接合成到真实亚克力背景。
///   系统不支持时自动回退纯深色并返回 false。
unsafe fn apply_glass_mode(hwnd: HWND, mode: GlassMode, tint_argb: u32) -> bool {
    clear_glass(hwnd);
    let ok = match mode {
        GlassMode::None => true,
        GlassMode::LegacyAcrylic => {
            let alpha_ok = set_dwm_per_pixel_alpha(hwnd, true);
            let accent_ok = if alpha_ok {
                set_window_accent(hwnd, ACCENT_ENABLE_ACRYLICBLURBEHIND, 2, tint_argb)
            } else {
                false
            };
            if alpha_ok && accent_ok {
                let app = APP_PTR as *const App;
                if !app.is_null() && (*app).hwnd == hwnd {
                    MAIN_ALPHA_GLASS.store(true, Ordering::SeqCst);
                }
                true
            } else {
                false
            }
        }
    };
    if !ok {
        clear_glass(hwnd);
    }
    let app = APP_PTR as *mut App;
    if !app.is_null() && (*app).hwnd == hwnd && !(*app).placeholder.is_null() {
        sync_placeholder_window(&*app);
    }
    SetWindowPos(
        hwnd,
        ptr::null_mut(),
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
    );
    // 模式切换会改变 EDIT / 占位层是否走透明自绘；只失效父窗口会留下旧的子控件像素，
    // 必须连同子窗口一起在本次同步重绘，避免切换后出现黑底输入框或残留不透明底。
    RedrawWindow(
        hwnd,
        ptr::null::<RECT>(),
        ptr::null_mut(),
        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
    if !app.is_null() && (*app).hwnd == hwnd {
        if MAIN_ALPHA_GLASS.load(Ordering::SeqCst) {
            if !(*app).edit.is_null() && GetFocus() == (*app).edit {
                reset_caret_blink(&mut *app);
            }
        } else {
            stop_caret_blink_timer(&mut *app);
            (*app).caret_blink_on = true;
        }
    }
    ok
}

/// 读取配置并应用到窗口（启动/外部重载/打开设置窗口共用）。
unsafe fn apply_glass(hwnd: HWND) -> bool {
    let appearance = Repository::from_data_dir()
        .load()
        .map(|s| s.config.appearance)
        .unwrap_or_default();
    apply_glass_mode(hwnd, appearance.glass, appearance.glass_tint_argb())
}

fn url_row_text(e: &UrlEntry) -> String {
    let name = e.name.trim();
    if name.is_empty() {
        e.url.clone()
    } else {
        format!("{name}  —  {}", e.url)
    }
}

// —— 设置窗口几何（全部按逻辑像素 × DPI，y 坐标为页面内容坐标，绘制时统一按滚动偏移平移）——
const ST_LOGICAL_W: f32 = 900.0;
const ST_LOGICAL_H: f32 = 656.0;
const ST_SIDEBAR_W: f32 = 196.0;
const ST_TOPBAR_H: f32 = 74.0;
const ST_FOOTER_H: f32 = 66.0;
const ST_CONTENT_PAD: f32 = 28.0;
const ST_CARD_PAD: f32 = 14.0;
/// 琥珀色（未保存 / 未运行提示）。
const COLOR_AMBER: u32 = 0x0024BFFB;
// 原生单行/多行编辑框样式（windows-sys 当前未导入对应常量）。
const ST_ES_CENTER: u32 = 0x0001;
const ST_ES_MULTILINE: u32 = 0x0004;
const ST_ES_AUTOVSCROLL: u32 = 0x0040;
const ST_EN_SETFOCUS: u32 = 0x0100;
const ST_EN_KILLFOCUS: u32 = 0x0200;

fn st_rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

fn st_logical_rect(x: f32, y: f32, w: f32, h: f32, dpi: u32) -> RECT {
    st_rc(
        px(dpi, x),
        px(dpi, y),
        px(dpi, x + w),
        px(dpi, y + h),
    )
}

fn st_expand(r: RECT, dpi: u32, x: f32, y: f32) -> RECT {
    st_rc(
        r.left - px(dpi, x),
        r.top - px(dpi, y),
        r.right + px(dpi, x),
        r.bottom + px(dpi, y),
    )
}

fn st_shift_y(r: RECT, dy: i32) -> RECT {
    st_rc(r.left, r.top + dy, r.right, r.bottom + dy)
}

fn st_content_right(sw: i32, dpi: u32) -> i32 {
    sw - px(dpi, ST_CONTENT_PAD)
}

fn st_card_inner_right(sw: i32, dpi: u32) -> i32 {
    sw - px(dpi, ST_CONTENT_PAD + ST_CARD_PAD)
}

fn st_content_viewport(sh: i32, dpi: u32) -> (i32, i32) {
    (px(dpi, ST_TOPBAR_H), sh - px(dpi, ST_FOOTER_H))
}

fn st_page_bottom_logical(page: usize, excluded_rows: usize) -> f32 {
    match page {
        0 => 844.0,
        1 => 580.0,
        2 => 478.0,
        3 => 874.0,
        4 => 560.0,
        _ => ST_EXCLUDED_TOP + excluded_rows as f32 * ST_EXCLUDED_STEP + 42.0,
    }
}

fn st_scroll_max(page: usize, sh: i32, dpi: u32, excluded_rows: usize) -> i32 {
    let bottom = px(dpi, st_page_bottom_logical(page, excluded_rows));
    let view_bottom = sh - px(dpi, ST_FOOTER_H) - px(dpi, 10.0);
    (bottom - view_bottom).max(0)
}

fn st_close_rect(sw: i32, dpi: u32) -> RECT {
    st_logical_rect(sw as f32 / dpi_scale(dpi) - 58.0, 15.0, 44.0, 44.0, dpi)
}

fn st_save_chip_rect(sw: i32, dpi: u32) -> RECT {
    st_logical_rect(sw as f32 / dpi_scale(dpi) - 142.0, 23.0, 76.0, 28.0, dpi)
}

fn st_nav_rect(i: usize, dpi: u32) -> RECT {
    st_logical_rect(12.0, 80.0 + i as f32 * 47.0, 172.0, 44.0, dpi)
}

const ST_EXCLUDED_TOP: f32 = 156.0;
const ST_EXCLUDED_STEP: f32 = 64.0;
const ST_EXCLUDED_ROW_H: f32 = 56.0;

fn st_excluded_row_rect(sw: i32, i: usize, dpi: u32) -> RECT {
    let swl = sw as f32 / dpi_scale(dpi);
    st_logical_rect(
        224.0,
        ST_EXCLUDED_TOP + i as f32 * ST_EXCLUDED_STEP,
        (swl - 224.0 - ST_CONTENT_PAD).max(120.0),
        ST_EXCLUDED_ROW_H,
        dpi,
    )
}

fn st_excluded_restore_rect(sw: i32, i: usize, dpi: u32) -> RECT {
    let row = st_excluded_row_rect(sw, i, dpi);
    let w = px(dpi, 68.0);
    let h = px(dpi, 32.0);
    let right = row.right - px(dpi, 12.0);
    let top = row.top + (row.bottom - row.top - h) / 2;
    st_rc(right - w, top, right, top + h)
}

fn st_excluded_restore_all_rect(sw: i32, dpi: u32) -> RECT {
    let swl = sw as f32 / dpi_scale(dpi);
    st_logical_rect(swl - ST_CONTENT_PAD - 92.0, 104.0, 92.0, 32.0, dpi)
}

fn st_save_rect(sw: i32, sh: i32, dpi: u32) -> RECT {
    let s = dpi_scale(dpi);
    st_logical_rect(
        sw as f32 / s - ST_CONTENT_PAD - 92.0,
        sh as f32 / s - ST_FOOTER_H + 13.0,
        92.0,
        40.0,
        dpi,
    )
}

fn st_cancel_rect(sw: i32, sh: i32, dpi: u32) -> RECT {
    let s = dpi_scale(dpi);
    st_logical_rect(
        sw as f32 / s - ST_CONTENT_PAD - 92.0 - 8.0 - 64.0,
        sh as f32 / s - ST_FOOTER_H + 13.0,
        64.0,
        40.0,
        dpi,
    )
}

fn st_scroll_track_rect(sw: i32, sh: i32, dpi: u32) -> RECT {
    let s = dpi_scale(dpi);
    st_logical_rect(
        sw as f32 / s - 13.0,
        ST_TOPBAR_H + 8.0,
        6.0,
        sh as f32 / s - ST_TOPBAR_H - ST_FOOTER_H - 16.0,
        dpi,
    )
}

// —— 基本设置页 ——
fn st_mod_rect(i: usize, dpi: u32) -> RECT {
    st_logical_rect(595.0 + i as f32 * 47.0, 123.0, 42.0, 32.0, dpi)
}
fn st_mod_hit_rect(i: usize, dpi: u32) -> RECT {
    let r = st_mod_rect(i, dpi);
    st_expand(r, dpi, 0.0, 4.0)
}
fn st_key_field_rect(dpi: u32) -> RECT {
    st_logical_rect(792.0, 123.0, 64.0, 32.0, dpi)
}
fn st_key_edit_rect(dpi: u32) -> RECT {
    st_rc(
        px(dpi, 796.0),
        px(dpi, 127.0),
        px(dpi, 852.0),
        px(dpi, 151.0),
    )
}
fn st_max_field_rect(dpi: u32) -> RECT {
    st_logical_rect(752.0, 172.0, 104.0, 32.0, dpi)
}
fn st_max_edit_rect(dpi: u32) -> RECT {
    st_rc(
        px(dpi, 760.0),
        px(dpi, 176.0),
        px(dpi, 822.0),
        px(dpi, 200.0),
    )
}
fn st_check_start_rect(dpi: u32) -> RECT {
    st_logical_rect(238.0, 314.0, 305.0, 44.0, dpi)
}
fn st_check_desktop_rect(dpi: u32) -> RECT {
    st_logical_rect(553.0, 314.0, 305.0, 44.0, dpi)
}
fn st_folder_add_rect(dpi: u32) -> RECT {
    st_logical_rect(766.0, 366.0, 92.0, 32.0, dpi)
}
fn st_folder_remove_rect(dpi: u32) -> RECT {
    st_logical_rect(662.0, 366.0, 96.0, 32.0, dpi)
}
fn st_folder_list_rect(sw: i32, dpi: u32) -> RECT {
    st_rc(
        px(dpi, 238.0),
        px(dpi, 404.0),
        st_card_inner_right(sw, dpi),
        px(dpi, 478.0),
    )
}
fn st_glass_none_rect(dpi: u32) -> RECT {
    st_logical_rect(238.0, 538.0, 305.0, 86.0, dpi)
}
fn st_glass_legacy_rect(dpi: u32) -> RECT {
    st_logical_rect(553.0, 538.0, 305.0, 86.0, dpi)
}
fn st_glass_color_btn_rect(dpi: u32) -> RECT {
    st_logical_rect(646.0, 633.0, 210.0, 32.0, dpi)
}
fn st_glass_opacity_slider_rect(dpi: u32) -> RECT {
    st_logical_rect(646.0, 694.0, 142.0, 20.0, dpi)
}
fn st_glass_opacity_value_rect(dpi: u32) -> RECT {
    st_logical_rect(796.0, 692.0, 60.0, 24.0, dpi)
}
fn st_autostart_switch_rect(dpi: u32) -> RECT {
    st_logical_rect(814.0, 222.0, 44.0, 26.0, dpi)
}
fn st_details_switch_rect(dpi: u32) -> RECT {
    st_logical_rect(814.0, 742.0, 44.0, 26.0, dpi)
}
fn st_preview_switch_rect(dpi: u32) -> RECT {
    st_logical_rect(814.0, 790.0, 44.0, 26.0, dpi)
}

// —— 网址书签页 ——
fn st_url_panel_rect(sw: i32, dpi: u32) -> RECT {
    let _ = sw;
    st_logical_rect(224.0, 92.0, 230.0, 414.0, dpi)
}
fn st_url_editor_rect(sw: i32, dpi: u32) -> RECT {
    st_rc(
        px(dpi, 470.0),
        px(dpi, 92.0),
        st_content_right(sw, dpi),
        px(dpi, 506.0),
    )
}
fn st_url_list_rect(sw: i32, dpi: u32) -> RECT {
    let _ = sw;
    st_rc(px(dpi, 230.0), px(dpi, 140.0), px(dpi, 448.0), px(dpi, 496.0))
}
fn st_url_new_btn_rect(dpi: u32) -> RECT {
    st_logical_rect(378.0, 100.0, 64.0, 32.0, dpi)
}
fn st_url_field_rect(dpi: u32, row: usize) -> RECT {
    match row {
        0 => st_logical_rect(486.0, 146.0, 179.0, 40.0, dpi),
        1 => st_logical_rect(677.0, 146.0, 179.0, 40.0, dpi),
        2 => st_logical_rect(486.0, 214.0, 370.0, 40.0, dpi),
        _ => st_logical_rect(486.0, 282.0, 370.0, 74.0, dpi),
    }
}
fn st_url_edit_rect(sw: i32, dpi: u32, row: usize, is_edit: bool) -> RECT {
    let _ = (sw, is_edit);
    let r = st_url_field_rect(dpi, row);
    if row == 3 {
        st_rc(
            r.left + px(dpi, 8.0),
            r.top + px(dpi, 6.0),
            r.right - px(dpi, 8.0),
            r.bottom - px(dpi, 6.0),
        )
    } else {
        st_rc(
            r.left + px(dpi, 8.0),
            r.top + px(dpi, 6.0),
            r.right - px(dpi, 8.0),
            r.bottom - px(dpi, 6.0),
        )
    }
}
fn st_url_btn_rect(dpi: u32, which: usize) -> RECT {
    match which {
        0 => st_url_new_btn_rect(dpi),
        1 => st_logical_rect(756.0, 382.0, 100.0, 32.0, dpi),
        2 => st_logical_rect(486.0, 382.0, 80.0, 32.0, dpi),
        _ => st_logical_rect(650.0, 382.0, 96.0, 32.0, dpi),
    }
}

// —— Agent 与网页页 ——
fn st_agent_switch_rect(dpi: u32) -> RECT {
    st_logical_rect(814.0, 129.0, 44.0, 26.0, dpi)
}
fn st_agent_switch_hit_rect(dpi: u32) -> RECT {
    st_expand(st_agent_switch_rect(dpi), dpi, 4.0, 9.0)
}
fn st_web_btn_rect(dpi: u32, which: usize) -> RECT {
    match which {
        0 => st_logical_rect(784.0, 182.0, 72.0, 32.0, dpi),
        1 => st_logical_rect(754.0, 240.0, 102.0, 32.0, dpi),
        _ => st_logical_rect(778.0, 298.0, 78.0, 32.0, dpi),
    }
}

// —— 本地搜索页 ——
fn st_backend_rect(dpi: u32, which: usize) -> RECT {
    st_logical_rect(238.0 + which as f32 * 210.0, 126.0, 200.0, 92.0, dpi)
}
fn st_search_status_card_rect(dpi: u32, which: usize) -> RECT {
    st_logical_rect(238.0 + which as f32 * 315.0, 286.0, 305.0, 66.0, dpi)
}
fn st_arke_autostart_switch_rect(dpi: u32) -> RECT {
    st_logical_rect(814.0, 417.0, 44.0, 26.0, dpi)
}
fn st_everything_autostart_switch_rect(dpi: u32) -> RECT {
    st_logical_rect(814.0, 465.0, 44.0, 26.0, dpi)
}
fn st_file_sort_rect(dpi: u32) -> RECT {
    st_logical_rect(694.0, 512.0, 162.0, 32.0, dpi)
}
fn st_search_preview_switch_rect(dpi: u32) -> RECT {
    st_logical_rect(814.0, 565.0, 44.0, 26.0, dpi)
}
fn st_network_drives_switch_rect(dpi: u32) -> RECT {
    st_logical_rect(814.0, 614.0, 44.0, 26.0, dpi)
}
fn st_search_path_rect(sw: i32, dpi: u32, row: usize) -> RECT {
    let top = 678.0 + row as f32 * 50.0;
    st_rc(
        px(dpi, 372.0),
        px(dpi, top),
        st_card_inner_right(sw, dpi),
        px(dpi, top + 40.0),
    )
}
fn st_search_path_edit_rect(sw: i32, dpi: u32, row: usize) -> RECT {
    let r = st_search_path_rect(sw, dpi, row);
    st_rc(
        r.left + px(dpi, 8.0),
        r.top + px(dpi, 6.0),
        r.right - px(dpi, 8.0),
        r.bottom - px(dpi, 6.0),
    )
}

// —— 关于与更新页 ——
fn st_update_check_rect(dpi: u32) -> RECT {
    st_logical_rect(754.0, 132.0, 104.0, 36.0, dpi)
}
fn st_update_manual_rect(dpi: u32) -> RECT {
    st_logical_rect(634.0, 132.0, 108.0, 36.0, dpi)
}
fn st_update_primary_rect(dpi: u32) -> RECT {
    st_logical_rect(738.0, 388.0, 120.0, 36.0, dpi)
}
fn st_update_progress_rect(dpi: u32) -> RECT {
    st_logical_rect(240.0, 364.0, 616.0, 6.0, dpi)
}

unsafe fn get_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe fn set_text(hwnd: HWND, s: &str) {
    let w = wide(s);
    SetWindowTextW(hwnd, w.as_ptr());
}

/// 在设置窗口客户区绘制一行文字（自选字体/颜色，透明背景）。
unsafe fn st_text(hdc: HDC, font: isize, color: u32, text: &str, r: &RECT, flags: u32) {
    let prev = SelectObject(hdc, font as HGDIOBJ);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, color);
    let mut rr = *r;
    let w = wide(text);
    DrawTextW(hdc, w.as_ptr(), -1, &mut rr, flags);
    SelectObject(hdc, prev);
}

unsafe fn st_fill_circle(hdc: HDC, r: RECT, brush: isize) {
    if r.right <= r.left || r.bottom <= r.top || brush == 0 {
        return;
    }
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);
    let old_pen = SelectObject(hdc, GetStockObject(8) as HGDIOBJ);
    Ellipse(hdc, r.left, r.top, r.right, r.bottom);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
}

/// 按钮：0 次级、1 主按钮、2 幽灵按钮、3 危险操作。
unsafe fn st_btn(hdc: HDC, dpi: u32, r: RECT, label: &str, kind: u8) {
    let radius = px(dpi, 9.0);
    let (font, color) = match kind {
        1 => {
            ui_stroke_round(hdc, r, radius, BRUSH_ACCENT_BTN, PEN_ACCENT);
            (FONT_LIST, COLOR_TEXT)
        }
        2 => (FONT_LIST, COLOR_TEXT2),
        3 => {
            ui_stroke_round(hdc, r, radius, BRUSH_BTN, PEN_CARD_BORDER);
            (FONT_LIST, COLOR_ERR)
        }
        4 => {
            ui_stroke_round(hdc, r, radius, BRUSH_BTN, PEN_CARD_BORDER);
            (FONT_LIST, COLOR_TEXT3)
        }
        _ => {
            ui_stroke_round(hdc, r, radius, BRUSH_BTN, PEN_CARD_BORDER);
            (FONT_LIST, COLOR_TEXT)
        }
    };
    let mut tr = r;
    st_text(
        hdc,
        font,
        color,
        label,
        &mut tr,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
}

unsafe fn st_switch(hdc: HDC, dpi: u32, r: RECT, on: bool) {
    let radius = ((r.bottom - r.top) / 2).max(1);
    ui_stroke_round(
        hdc,
        r,
        radius,
        if on { BRUSH_ACCENT_BTN } else { BRUSH_SEG_ACTIVE },
        if on { PEN_ACCENT } else { PEN_CARD_BORDER },
    );
    let knob = ((r.bottom - r.top) - px(dpi, 6.0)).max(1);
    let pad = ((r.bottom - r.top) - knob) / 2;
    let kx = if on { r.right - pad - knob } else { r.left + pad };
    let ky = r.top + pad;
    st_fill_circle(hdc, st_rc(kx, ky, kx + knob, ky + knob), BRUSH_KNOB);
}

unsafe fn st_field_box(hdc: HDC, dpi: u32, r: RECT, focused: bool, radius: f32) {
    ui_stroke_round(
        hdc,
        r,
        px(dpi, radius),
        BRUSH_BTN,
        if focused { PEN_ACCENT } else { PEN_CARD_BORDER },
    );
}

unsafe fn st_section_label(hdc: HDC, dpi: u32, text: &str, x: f32, y: f32) {
    let r = st_logical_rect(x, y, 320.0, 16.0, dpi);
    let mut rr = r;
    st_text(
        hdc,
        FONT_TITLE,
        COLOR_TEXT3,
        text,
        &mut rr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
}

unsafe fn st_row_text(
    hdc: HDC,
    dpi: u32,
    x: f32,
    y: f32,
    w: f32,
    title: &str,
    desc: &str,
) {
    let tr = st_logical_rect(x, y, w, 19.0, dpi);
    let mut tr = tr;
    st_text(
        hdc,
        FONT_LIST,
        COLOR_TEXT,
        title,
        &mut tr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let dr = st_logical_rect(x, y + 19.0, w, 16.0, dpi);
    let mut dr = dr;
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        desc,
        &mut dr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

unsafe fn st_pill(
    hdc: HDC,
    dpi: u32,
    r: RECT,
    label: &str,
    color: u32,
) {
    let radius = ((r.bottom - r.top) / 2).max(1);
    ui_stroke_round(hdc, r, radius, BRUSH_CHIP, PEN_CARD_BORDER);
    let dot = px(dpi, 6.0);
    let cy = (r.top + r.bottom) / 2;
    let mut dr = st_rc(r.left + px(dpi, 8.0), cy - dot / 2, r.left + px(dpi, 8.0) + dot, cy + dot / 2 + 1);
    st_text(
        hdc,
        FONT_HINT,
        color,
        "●",
        &mut dr,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    let mut tr = st_rc(r.left + px(dpi, 17.0), r.top, r.right - px(dpi, 6.0), r.bottom);
    st_text(
        hdc,
        FONT_HINT,
        color,
        label,
        &mut tr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

unsafe fn st_check_tile(
    hdc: HDC,
    dpi: u32,
    r: RECT,
    title: &str,
    sub: &str,
    checked: bool,
) {
    ui_stroke_round(
        hdc,
        r,
        px(dpi, 10.0),
        if checked { BRUSH_SELECTED } else { BRUSH_FIELD },
        if checked { PEN_SELECTED_BORDER } else { PEN_CARD_BORDER },
    );
    let sz = px(dpi, 18.0);
    let bx = r.left + px(dpi, 12.0);
    let by = (r.top + r.bottom - sz) / 2;
    let br = st_rc(bx, by, bx + sz, by + sz);
    ui_stroke_round(
        hdc,
        br,
        px(dpi, 5.0),
        if checked { BRUSH_ACCENT_BTN } else { BRUSH_BTN },
        if checked { PEN_ACCENT } else { PEN_CARD_BORDER },
    );
    if checked {
        let mut mr = br;
        st_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT,
            "✓",
            &mut mr,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
    }
    let tx = bx + sz + px(dpi, 10.0);
    let mut tr = st_rc(tx, r.top + px(dpi, 6.0), r.right - px(dpi, 8.0), r.top + px(dpi, 23.0));
    st_text(
        hdc,
        FONT_LIST,
        if checked { COLOR_TEXT } else { COLOR_TEXT2 },
        title,
        &mut tr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let mut sr = st_rc(tx, r.top + px(dpi, 23.0), r.right - px(dpi, 8.0), r.bottom - px(dpi, 4.0));
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        sub,
        &mut sr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

unsafe fn st_nav_icon(hdc: HDC, dpi: u32, page: usize, x: i32, y: i32, active: bool) {
    let pen = if active { PEN_ACCENT } else { PEN_ICON } as HGDIOBJ;
    let old_pen = SelectObject(hdc, pen);
    let old_brush = SelectObject(hdc, GetStockObject(5) as HGDIOBJ); // NULL_BRUSH
    let u = dpi_scale(dpi);
    let p = |v: f32| -> i32 { (v * u).round() as i32 };
    match page {
        0 => {
            // 滑杆
            MoveToEx(hdc, x, y + p(4.0), ptr::null_mut());
            LineTo(hdc, x + p(15.0), y + p(4.0));
            Ellipse(hdc, x + p(5.0), y + p(1.0), x + p(11.0), y + p(7.0));
            MoveToEx(hdc, x, y + p(12.0), ptr::null_mut());
            LineTo(hdc, x + p(15.0), y + p(12.0));
            Ellipse(hdc, x + p(9.0), y + p(9.0), x + p(15.0), y + p(15.0));
        }
        1 => {
            // 链接
            Ellipse(hdc, x, y + p(4.0), x + p(8.0), y + p(12.0));
            Ellipse(hdc, x + p(7.0), y + p(4.0), x + p(15.0), y + p(12.0));
            MoveToEx(hdc, x + p(5.0), y + p(8.0), ptr::null_mut());
            LineTo(hdc, x + p(10.0), y + p(8.0));
        }
        2 => {
            // 机器人
            RoundRect(hdc, x + p(1.5), y + p(4.0), x + p(14.5), y + p(13.0), p(5.0), p(5.0));
            MoveToEx(hdc, x + p(8.0), y + p(1.0), ptr::null_mut());
            LineTo(hdc, x + p(8.0), y + p(4.0));
            if dpi > 0 {
                let dot = p(2.0).max(2);
                let brush = if active { BRUSH_ACCENT } else { BRUSH_ICON_TILE };
                FillRect(hdc, &st_rc(x + p(4.5), y + p(7.0), x + p(4.5) + dot, y + p(7.0) + dot), brush as HBRUSH);
                FillRect(hdc, &st_rc(x + p(10.0), y + p(7.0), x + p(10.0) + dot, y + p(7.0) + dot), brush as HBRUSH);
            }
        }
        3 => {
            // 放大镜
            Ellipse(hdc, x + p(1.0), y + p(1.0), x + p(11.0), y + p(11.0));
            MoveToEx(hdc, x + p(10.0), y + p(10.0), ptr::null_mut());
            LineTo(hdc, x + p(15.0), y + p(15.0));
        }
        4 => {
            // 更新：环形箭头
            Ellipse(hdc, x + p(1.0), y + p(1.0), x + p(14.5), y + p(14.5));
            MoveToEx(hdc, x + p(7.5), y + p(11.0), ptr::null_mut());
            LineTo(hdc, x + p(7.5), y + p(4.5));
            MoveToEx(hdc, x + p(7.5), y + p(4.5), ptr::null_mut());
            LineTo(hdc, x + p(4.5), y + p(7.5));
            MoveToEx(hdc, x + p(7.5), y + p(4.5), ptr::null_mut());
            LineTo(hdc, x + p(10.5), y + p(7.5));
        }
        _ => {
            // 已排除：禁止符号（圆 + 斜线）
            Ellipse(hdc, x + p(1.0), y + p(1.0), x + p(15.0), y + p(15.0));
            MoveToEx(hdc, x + p(4.5), y + p(4.5), ptr::null_mut());
            LineTo(hdc, x + p(11.5), y + p(11.5));
        }
    }
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
}

unsafe fn st_set_status(st: &mut SettingsState, hwnd: HWND, msg: &str, err: bool) {
    st.status = msg.to_string();
    st.status_err = err;
    InvalidateRect(hwnd, ptr::null(), 0);
}

unsafe fn settings_mark_dirty(hwnd: HWND, st: &mut SettingsState) {
    st.dirty = true;
    if !hwnd.is_null() {
        let mut rc: RECT = zeroed();
        GetClientRect(hwnd, &mut rc);
        let chip = st_save_chip_rect(rc.right - rc.left, st.dpi);
        InvalidateRect(hwnd, &chip, 0);
    }
}

/// 将当前颜色 + 不透明度即时预览到启动器主窗口（仅旧版亚克力模式可见）。
unsafe fn st_preview_glass_tint(st: &SettingsState) {
    if st.glass == GlassMode::LegacyAcrylic && !st.main_hwnd.is_null() {
        apply_glass_mode(
            st.main_hwnd,
            GlassMode::LegacyAcrylic,
            rgb_argb_with_alpha(st.glass_rgb, st.glass_alpha),
        );
    }
}

/// 按鼠标 x 坐标更新不透明度（0–255）并刷新预览与草稿状态。
unsafe fn st_set_opacity_from_x(st: &mut SettingsState, hwnd: HWND, x: i32) {
    let dpi = st.dpi;
    let r = st_glass_opacity_slider_rect(dpi);
    let pad = px(dpi, 7.0);
    let x0 = r.left + pad;
    let x1 = (r.right - pad).max(x0 + 1);
    let t = ((x - x0) as f32 / (x1 - x0) as f32).clamp(0.0, 1.0);
    let alpha = (t * 255.0).round() as u8;
    if st.glass_alpha != alpha {
        st.glass_alpha = alpha;
        st_preview_glass_tint(st);
        settings_mark_dirty(hwnd, st);
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

/// 绘制「主题色」按钮：左侧色块 + hex，右侧 HSB 提示。
unsafe fn st_draw_glass_color_button(hdc: HDC, dpi: u32, st: &SettingsState) {
    let btn = st_glass_color_btn_rect(dpi);
    st_field_box(hdc, dpi, btn, false, 8.0);
    let sw = st_rc(
        btn.left + px(dpi, 8.0),
        btn.top + px(dpi, 6.0),
        btn.left + px(dpi, 28.0),
        btn.bottom - px(dpi, 6.0),
    );
    cp_fill_round_rgb(hdc, sw, px(dpi, 5.0), st.glass_rgb);
    cp_outline_round(hdc, sw, px(dpi, 5.0), px(dpi, 1.0).max(1), 0x3A3F47);
    let mut hr = st_rc(
        btn.left + px(dpi, 38.0),
        btn.top,
        btn.right - px(dpi, 44.0),
        btn.bottom,
    );
    let hex = format!("#{:06X}", st.glass_rgb);
    st_text(
        hdc,
        FONT_LIST,
        COLOR_TEXT,
        &hex,
        &mut hr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let mut hint = st_rc(
        btn.right - px(dpi, 44.0),
        btn.top,
        btn.right - px(dpi, 10.0),
        btn.bottom,
    );
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "HSB",
        &mut hint,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX,
    );
}

/// 绘制「不透明度」滑条与百分比数值。
unsafe fn st_draw_opacity_slider(hdc: HDC, dpi: u32, st: &SettingsState) {
    let r = st_glass_opacity_slider_rect(dpi);
    let pad = px(dpi, 7.0);
    let x0 = r.left + pad;
    let x1 = (r.right - pad).max(x0 + 1);
    let cy = (r.top + r.bottom) / 2;
    let th = px(dpi, 4.0).max(2);
    let track = st_rc(x0, cy - th / 2, x1, cy - th / 2 + th);
    ui_fill_round(hdc, track, th / 2, BRUSH_SEG_ACTIVE);
    let t = st.glass_alpha as f32 / 255.0;
    let tx = x0 + ((x1 - x0) as f32 * t).round() as i32;
    if tx > x0 {
        let fill = st_rc(x0, track.top, tx, track.bottom);
        ui_fill_round(hdc, fill, th / 2, BRUSH_ACCENT_BTN);
    }
    let or = px(dpi, 7.0).max(3);
    st_fill_circle(
        hdc,
        st_rc(tx - or, cy - or, tx + or, cy + or),
        BRUSH_ACCENT_BTN,
    );
    let ir = px(dpi, 4.0).max(2);
    st_fill_circle(
        hdc,
        st_rc(tx - ir, cy - ir, tx + ir, cy + ir),
        BRUSH_KNOB,
    );
    let pct = ((st.glass_alpha as f32 / 255.0) * 100.0).round() as u32;
    let mut vr = st_glass_opacity_value_rect(dpi);
    st_text(
        hdc,
        FONT_LIST,
        COLOR_TEXT,
        &format!("{pct}%"),
        &mut vr,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX,
    );
}

/// 点击主题色按钮：弹出 HSB 调色板，确定后更新颜色、预览并标记未保存。
unsafe fn settings_open_color_picker(hwnd: HWND, st: &mut SettingsState) {
    let dpi = st.dpi;
    let btn = st_glass_color_btn_rect(dpi);
    let mut anchor = POINT {
        x: btn.left,
        y: btn.bottom - st.scroll + px(dpi, 6.0),
    };
    ClientToScreen(hwnd, &mut anchor);
    if let Some(rgb) = show_color_picker(hwnd, anchor.x, anchor.y, st.glass_rgb) {
        if st.glass_rgb != rgb {
            st.glass_rgb = rgb;
            st_preview_glass_tint(st);
            settings_mark_dirty(hwnd, st);
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

/// 创建设置窗口用的单行 / 多行输入框。
unsafe fn st_make_edit(parent: HWND, id: i32, style: u32, r: &RECT) -> HWND {
    let h = CreateWindowExW(
        0,
        wide("EDIT").as_ptr(),
        wide("").as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        parent,
        id as usize as *mut std::ffi::c_void,
        ptr::null_mut(),
        ptr::null_mut(),
    );
    SendMessageW(h, WM_SETFONT, FONT_LIST as WPARAM, 1);
    // 关闭 EDIT 的视觉样式主题：让 WM_CTLCOLOREDIT 的深色底色生效，并与自绘输入框融为一体。
    let empty = wide("");
    SetWindowTheme(h, empty.as_ptr(), empty.as_ptr());
    // EM_SETMARGINS：左右各留 6 逻辑像素内边距，文字不贴边
    let m = px(GetDpiForWindow(parent), 6.0) & 0xffff;
    SendMessageW(h, 0x00D3, 3, (m | (m << 16)) as isize);
    h
}

unsafe fn st_make_listbox(parent: HWND, id: i32, r: &RECT, dpi: u32, row_h: f32) -> HWND {
    let style = WS_CHILD
        | WS_VISIBLE
        | WS_VSCROLL
        | LBS_NOTIFY as u32
        | LBS_OWNERDRAWFIXED as u32
        | LBS_HASSTRINGS as u32
        | LBS_NOINTEGRALHEIGHT as u32;
    let h = CreateWindowExW(
        0,
        wide("LISTBOX").as_ptr(),
        wide("").as_ptr(),
        style,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        parent,
        id as usize as *mut std::ffi::c_void,
        ptr::null_mut(),
        ptr::null_mut(),
    );
    SendMessageW(h, WM_SETFONT, FONT_LIST as WPARAM, 1);
    SendMessageW(h, LB_SETITEMHEIGHT, 0, px(dpi, row_h) as isize);
    allow_dark_window(h);
    h
}

unsafe fn lb_add(hwnd: HWND, text: &str) {
    let w = wide(text);
    SendMessageW(hwnd, LB_ADDSTRING, 0, w.as_ptr() as isize);
}

/// 把设置草稿状态和控件建立起来（窗口创建之后调用）。
unsafe fn settings_create_controls(hwnd: HWND, st: &mut SettingsState) {
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let sw = rc.right - rc.left;
    let dpi = st.dpi;

    // 基本设置页
    let r = st_key_edit_rect(dpi);
    st.e_key = st_make_edit(
        hwnd,
        3011,
        ES_AUTOHSCROLL as u32 | ST_ES_CENTER,
        &r,
    );
    let r = st_max_edit_rect(dpi);
    st.e_max = st_make_edit(hwnd, 3012, ES_AUTOHSCROLL as u32, &r);
    let r = st_folder_list_rect(sw, dpi);
    st.l_folders = st_make_listbox(hwnd, SET_FOLDER_LIST, &r, dpi, 36.0);

    // 网址书签页
    let r = st_url_list_rect(sw, dpi);
    st.l_urls = st_make_listbox(hwnd, SET_URL_LIST, &r, dpi, 54.0);
    let r = st_url_edit_rect(sw, dpi, 0, true);
    st.e_url_name = st_make_edit(hwnd, 3021, ES_AUTOHSCROLL as u32, &r);
    let r = st_url_edit_rect(sw, dpi, 1, true);
    st.e_url_url = st_make_edit(hwnd, 3022, ES_AUTOHSCROLL as u32, &r);
    let r = st_url_edit_rect(sw, dpi, 2, true);
    st.e_url_tags = st_make_edit(hwnd, 3023, ES_AUTOHSCROLL as u32, &r);
    let r = st_url_edit_rect(sw, dpi, 3, true);
    st.e_url_note = st_make_edit(
        hwnd,
        3024,
        ST_ES_MULTILINE | ST_ES_AUTOVSCROLL,
        &r,
    );

    // 本地搜索页
    let r = st_search_path_edit_rect(sw, dpi, 0);
    st.e_everything_path = st_make_edit(hwnd, SET_EVERYTHING_PATH_EDIT, ES_AUTOHSCROLL as u32, &r);
    let r = st_search_path_edit_rect(sw, dpi, 1);
    st.e_arke_path = st_make_edit(hwnd, SET_ARKE_PATH_EDIT, ES_AUTOHSCROLL as u32, &r);

    // 「Agent 与网页」页为自绘说明与按钮，无原生输入控件。

    // 初始内容
    set_text(st.e_key, "Space");
    // 调用方已把配置写入状态时，用状态回填（见 open_settings）
}

/// 按当前页/滚动偏移摆放原生子控件；移出内容可视区的控件先隐藏，避免盖住顶栏与底栏。
unsafe fn settings_sync_controls(hwnd: HWND, st: &SettingsState) {
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let sw = rc.right - rc.left;
    let sh = rc.bottom - rc.top;
    let dpi = st.dpi;
    let (vt, vb) = st_content_viewport(sh, dpi);
    let sidebar = px(dpi, ST_SIDEBAR_W);
    let page = st.page;
    let offset = -st.scroll;
    let mut place = |h: HWND, r: RECT, on_page: bool| {
        if h.is_null() {
            return;
        }
        let rr = st_shift_y(r, offset);
        let w = (rr.right - rr.left).max(1);
        let hgt = (rr.bottom - rr.top).max(1);
        MoveWindow(h, rr.left, rr.top, w, hgt, 1);
        let inside = on_page
            && rr.top >= vt
            && rr.bottom <= vb
            && rr.left >= sidebar
            && rr.right <= sw;
        ShowWindow(h, if inside { SW_SHOW } else { SW_HIDE });
        if inside {
            // 滚动/切页后子控件被移动或重新显示，必须整块失效重绘，
            // 否则会残留旧帧像素（列表重复、输入框边缘残影）。
            InvalidateRect(h, ptr::null(), 1);
        }
    };
    let basic = page == 0;
    place(st.e_key, st_key_edit_rect(dpi), basic);
    place(st.e_max, st_max_edit_rect(dpi), basic);
    // 空列表隐藏原生 LISTBOX，改由页面绘制居中空态提示，避免大片无内容暗块。
    place(
        st.l_folders,
        st_folder_list_rect(sw, dpi),
        basic && !st.extra_folders.is_empty(),
    );

    let urls = page == 1;
    place(
        st.l_urls,
        st_url_list_rect(sw, dpi),
        urls && !st.url_entries.is_empty(),
    );
    place(st.e_url_name, st_url_edit_rect(sw, dpi, 0, true), urls);
    place(st.e_url_url, st_url_edit_rect(sw, dpi, 1, true), urls);
    place(st.e_url_tags, st_url_edit_rect(sw, dpi, 2, true), urls);
    place(st.e_url_note, st_url_edit_rect(sw, dpi, 3, true), urls);

    let search = page == 3;
    place(st.e_everything_path, st_search_path_edit_rect(sw, dpi, 0), search);
    place(st.e_arke_path, st_search_path_edit_rect(sw, dpi, 1), search);
}

/// 按当前页面显示/隐藏子控件并重绘。
unsafe fn settings_show_page(hwnd: HWND, st: &SettingsState) {
    settings_sync_controls(hwnd, st);
    InvalidateRect(hwnd, ptr::null(), 1);
}

/// DPI 变化时按新 DPI 重新摆放已有子控件（保留编辑内容与列表项，不重建控件）。
unsafe fn settings_reflow_controls(hwnd: HWND, st: &SettingsState) {
    let dpi = st.dpi;
    for lb in [st.l_folders, st.l_urls] {
        if !lb.is_null() {
            SendMessageW(lb, LB_SETITEMHEIGHT, 0, px(dpi, 36.0) as isize);
        }
    }
    if !st.l_urls.is_null() {
        SendMessageW(st.l_urls, LB_SETITEMHEIGHT, 0, px(dpi, 54.0) as isize);
    }
    settings_show_page(hwnd, st);
}

unsafe fn settings_clamp_scroll(st: &mut SettingsState, sh: i32) {
    let max = st_scroll_max(st.page, sh, st.dpi, st.excluded.len());
    if st.scroll > max {
        st.scroll = max;
    }
    if st.scroll < 0 {
        st.scroll = 0;
    }
}

unsafe fn settings_scroll_to(hwnd: HWND, st: &mut SettingsState, target: i32) {
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let sh = rc.bottom - rc.top;
    let max = st_scroll_max(st.page, sh, st.dpi, st.excluded.len());
    let next = target.clamp(0, max);
    if next != st.scroll {
        st.scroll = next;
        settings_sync_controls(hwnd, st);
        InvalidateRect(hwnd, ptr::null(), 1);
    }
}

unsafe fn settings_switch_page(hwnd: HWND, st: &mut SettingsState, page: usize) {
    if page >= SET_PAGE_COUNT || st.page == page {
        return;
    }
    st.page = page;
    st.scroll = 0;
    st.focus_id = 0;
    st.status.clear();
    st.status_err = false;
    // 避免隐藏页面的输入框仍持有键盘焦点。
    SetFocus(hwnd);
    settings_show_page(hwnd, st);
}

/// 把选中的网址条目回填到下方输入框（无选中则清空）。
unsafe fn settings_url_fill(st: &mut SettingsState, sel: Option<usize>) {
    st.urls_sel = sel.and_then(|i| if i < st.url_entries.len() { Some(i) } else { None });
    let prev_loading = st.loading;
    st.loading = true;
    match st.urls_sel {
        Some(i) => {
            let e = &st.url_entries[i];
            set_text(st.e_url_name, &e.name);
            set_text(st.e_url_url, &e.url);
            set_text(st.e_url_tags, &e.tags.join(", "));
            set_text(st.e_url_note, e.note.as_deref().unwrap_or(""));
        }
        None => {
            for h in [st.e_url_name, st.e_url_url, st.e_url_tags, st.e_url_note] {
                set_text(h, "");
            }
        }
    }
    st.loading = prev_loading;
}

/// 把下方输入框的内容提交到当前选中的网址条目，并更新列表框那一行。
unsafe fn settings_url_commit(st: &mut SettingsState, show_status: bool) -> Result<(), String> {
    let Some(i) = st.urls_sel else {
        return Ok(());
    };
    if i >= st.url_entries.len() {
        return Ok(());
    }
    let url = get_text(st.e_url_url).trim().to_string();
    if url.is_empty() {
        if show_status {
            st.status = "网址不能为空".to_string();
            st.status_err = true;
        }
        return Err("网址不能为空".into());
    }
    let mut name = get_text(st.e_url_name).trim().to_string();
    if name.is_empty() {
        name = url.clone();
    }
    let tags_raw = get_text(st.e_url_tags);
    let tags: Vec<String> = tags_raw
        .split(|c| c == ',' || c == '，' || c == ';' || c == '；')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let note_raw = get_text(st.e_url_note).trim().to_string();
    let note = if note_raw.is_empty() { None } else { Some(note_raw) };
    let entry = UrlEntry {
        name: name.clone(),
        url: url.clone(),
        tags,
        note,
    };
    st.url_entries[i] = entry;
    // 更新列表行
    let lb = st.l_urls;
    let w = wide(&url_row_text(&st.url_entries[i]));
    SendMessageW(lb, LB_DELETESTRING, i, 0);
    SendMessageW(lb, LB_INSERTSTRING, i, w.as_ptr() as isize);
    SendMessageW(lb, LB_SETCURSEL, i, 0);
    Ok(())
}

/// 打开设置窗口：重新从磁盘读取 config.toml / urls.json，反映外部编辑。
unsafe fn open_settings(main_hwnd: HWND) {
    if SETTINGS_HWND != 0 {
        let h = SETTINGS_HWND as HWND;
        ShowWindow(h, SW_SHOW);
        SetForegroundWindow(h);
        defer_idle_trim(h);
        return;
    }
    let dir = ql_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let state = match Repository::from_data_dir().load() {
        Ok(s) => s,
        Err(e) => {
            let text = wide(&format!("读取配置失败：{e}"));
            let title = wide("quicklaunch");
            unsafe {
                MessageBoxW(
                    main_hwnd,
                    text.as_ptr(),
                    title.as_ptr(),
                    MB_OK | MB_ICONERROR,
                );
            }
            return;
        }
    };
    let excluded = collect_excluded_rows(&state.config, &state.catalog);
    let cfg = state.config;
    let url_file = cfg.scan.url_file.clone();
    let url_entries = state.urls;
    let tint_argb = parse_glass_tint(&cfg.appearance.glass_tint)
        .or_else(|| parse_glass_tint(DEFAULT_GLASS_TINT))
        .unwrap_or(0xE61C_1714);
    let (glass_rgb, glass_alpha) = rgb_alpha_from_argb(tint_argb);
    let saved_glass_tint = tint_hex_from_rgb_alpha(glass_rgb, glass_alpha);
    let mut mods = [false; 4];
    for m in &cfg.hotkey.modifiers {
        let ml = m.to_lowercase();
        if ml == "win" || ml == "windows" || ml == "super" {
            mods[0] = true;
        } else if ml == "alt" {
            mods[1] = true;
        } else if ml == "ctrl" || ml == "control" {
            mods[2] = true;
        } else if ml == "shift" {
            mods[3] = true;
        }
    }

    // 注册窗口类（只注册一次；背景刷用主窗口创建的深色刷）
    let class_name = wide("QuickLaunchSettings");
    if !SETTINGS_CLASS_REGISTERED {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(settings_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: ptr::null_mut(),
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: BRUSH_BG as HBRUSH,
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        if RegisterClassExW(&wc) != 0 {
            SETTINGS_CLASS_REGISTERED = true;
        }
    }
    if !SETTINGS_CLASS_REGISTERED {
        return;
    }

    let st = Box::new(SettingsState {
        main_hwnd,
        dpi: GetDpiForSystem().max(96),
        page: 0,
        url_file,
        mods,
        start_menu: cfg.scan.start_menu,
        desktop: cfg.scan.desktop,
        start_with_windows: cfg.startup.with_windows,
        extra_folders: cfg.scan.extra_folders.clone(),
        show_details: cfg.ui.show_details,
        show_preview: cfg.ui.show_preview,
        glass: cfg.appearance.glass,
        saved_glass: cfg.appearance.glass,
        glass_rgb,
        glass_alpha,
        saved_glass_tint,
        opacity_drag: false,
        agent_enabled: cfg.agent.enabled,
        url_entries,
        urls_sel: None,
        status: String::new(),
        status_err: false,
        dirty: false,
        scroll: 0,
        focus_id: 0,
        loading: false,
        e_key: ptr::null_mut(),
        e_max: ptr::null_mut(),
        l_folders: ptr::null_mut(),
        l_urls: ptr::null_mut(),
        e_url_name: ptr::null_mut(),
        e_url_url: ptr::null_mut(),
        e_url_tags: ptr::null_mut(),
        e_url_note: ptr::null_mut(),
        file_backend: cfg.search.file_backend,
        file_sort: cfg.search.file_sort,
        auto_start_arke: cfg.search.auto_start_arke,
        auto_start_everything: cfg.search.auto_start_everything,
        include_network_drives: cfg.search.include_network_drives,
        everything_path: cfg.search.everything_path.clone(),
        arke_path: cfg.search.arke_path.clone(),
        e_everything_path: ptr::null_mut(),
        e_arke_path: ptr::null_mut(),
        update: UpdUi::Idle,
        update_cancel: None,
        update_req: None,
        excluded,
    });
    let key_text = cfg.hotkey.key.clone();
    let max_text = cfg.search.max_results.to_string();
    let ev_path_text = cfg.search.everything_path.clone();
    let arke_path_text = cfg.search.arke_path.clone();
    let st_raw = Box::into_raw(st);

    let dpi0 = GetDpiForSystem().max(96);
    let w = px(dpi0, ST_LOGICAL_W);
    let h = px(dpi0, ST_LOGICAL_H);
    // 居中到鼠标所在显示器工作区
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let wa: RECT;
    if mon.is_null() || GetMonitorInfoW(mon, &mut mi) == 0 {
        wa = st_rc(0, 0, 1920, 1080);
    } else {
        wa = mi.rcWork;
    }
    let ww = wa.right - wa.left;
    let wh = wa.bottom - wa.top;
    let x = wa.left + ((ww - w) / 2).max(0);
    let y = wa.top + ((wh - h) / 2).max(0);

    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class_name.as_ptr(),
        class_name.as_ptr(),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        w,
        h,
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        st_raw as *mut std::ffi::c_void,
    );
    if hwnd.is_null() {
        drop(Box::from_raw(st_raw));
        return;
    }
    SETTINGS_HWND = hwnd as isize;
    (*st_raw).dpi = GetDpiForWindow(hwnd).max(96);
    // 与主窗口一致的圆角 + 深色边框
    let pref: i32 = DWMWCP_ROUND;
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE as u32,
        &pref as *const i32 as *const std::ffi::c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let dark: i32 = 1;
    DwmSetWindowAttribute(
        hwnd,
        20,
        &dark as *const i32 as *const std::ffi::c_void,
        std::mem::size_of::<i32>() as u32,
    );
    allow_dark_window(hwnd);
    // 按窗口实际 DPI 纠正一次尺寸并居中
    let st = &mut *st_raw;
    let dpi = st.dpi;
    let w = px(dpi, ST_LOGICAL_W);
    let h = px(dpi, ST_LOGICAL_H);
    let x = wa.left + ((ww - w) / 2).max(0);
    let y = wa.top + ((wh - h) / 2).max(0);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW);
    // 设置页保持不透明深色背景：旧版亚克力只在启动器主窗口生效，
    // 避免部分显卡/合成环境亚克力不渲染时设置页整页透出背后窗口。
    apply_glass_mode(hwnd, GlassMode::None, 0);

    settings_create_controls(hwnd, st);
    // 回填初值（期间屏蔽 EN_CHANGE，避免打开设置就显示「未保存」）
    st.loading = true;
    set_text(st.e_key, &key_text);
    set_text(st.e_max, &max_text);
    set_text(st.e_everything_path, &ev_path_text);
    set_text(st.e_arke_path, &arke_path_text);
    for f in &st.extra_folders {
        lb_add(st.l_folders, f);
    }
    for e in &st.url_entries {
        lb_add(st.l_urls, &url_row_text(e));
    }
    if !st.url_entries.is_empty() {
        SendMessageW(st.l_urls, LB_SETCURSEL, 0, 0);
        settings_url_fill(st, Some(0));
    }
    st.loading = false;
    st.dirty = false;
    settings_show_page(hwnd, st);
    SetForegroundWindow(hwnd);
    defer_idle_trim(hwnd);
}

/// 「添加目录」：系统选择文件夹对话框，加入扫描目录列表（草稿）。
unsafe fn settings_add_folder(hwnd: HWND, st: &mut SettingsState) {
    let title = wide("选择要加入扫描的文件夹");
    let mut bi: BROWSEINFOW = zeroed();
    bi.hwndOwner = hwnd;
    bi.lpszTitle = title.as_ptr();
    bi.ulFlags = 0x0000_0001 | 0x0000_0040; // BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE
    let pidl = SHBrowseForFolderW(&bi);
    if pidl.is_null() {
        return;
    }
    let mut buf = [0u16; 260];
    let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
    CoTaskMemFree(pidl as *const std::ffi::c_void);
    if ok == 0 {
        return;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = String::from_utf16_lossy(&buf[..len]);
    if path.is_empty() || st.extra_folders.iter().any(|p| p == &path) {
        return;
    }
    st.extra_folders.push(path.clone());
    lb_add(st.l_folders, &path);
    settings_sync_controls(hwnd, st);
    settings_mark_dirty(hwnd, st);
    InvalidateRect(hwnd, ptr::null(), 0);
}

unsafe fn settings_remove_folder(hwnd: HWND, st: &mut SettingsState) {
    let idx = SendMessageW(st.l_folders, LB_GETCURSEL, 0, 0);
    if idx >= 0 && (idx as usize) < st.extra_folders.len() {
        let i = idx as usize;
        st.extra_folders.remove(i);
        SendMessageW(st.l_folders, LB_DELETESTRING, i, 0);
        settings_sync_controls(hwnd, st);
        settings_mark_dirty(hwnd, st);
        InvalidateRect(hwnd, ptr::null(), 0);
    } else {
        st_set_status(st, hwnd, "请先在列表中选择一个附加目录，再点「移除选中」", true);
    }
}

unsafe fn settings_url_button(hwnd: HWND, st: &mut SettingsState, which: usize) {
    let dpi = st.dpi;
    match which {
        0 => {
            // 新增草稿
            let _ = settings_url_commit(st, false);
            let entry = UrlEntry {
                name: "新网址".to_string(),
                url: "https://".to_string(),
                tags: Vec::new(),
                note: None,
            };
            st.url_entries.push(entry);
            let idx = st.url_entries.len() - 1;
            lb_add(st.l_urls, &url_row_text(&st.url_entries[idx]));
            SendMessageW(st.l_urls, LB_SETCURSEL, idx, 0);
            settings_url_fill(st, Some(idx));
            settings_sync_controls(hwnd, st);
            st.status = "已新增一条网址草稿，填好后点「应用修改」".to_string();
            st.status_err = false;
            settings_mark_dirty(hwnd, st);
            InvalidateRect(hwnd, ptr::null(), 0);
            SetFocus(st.e_url_name);
            let _ = dpi; // 保持界面刷新一致
        }
        1 => {
            // 保存此条
            if st.urls_sel.is_none() {
                st.status = "请先在上方列表选中一条网址，或点「新增」".to_string();
                st.status_err = true;
                InvalidateRect(hwnd, ptr::null(), 0);
                return;
            }
            match settings_url_commit(st, false) {
                Ok(()) => {
                    st.status = "已保存到草稿，点底部「保存设置」后生效".to_string();
                    st.status_err = false;
                    settings_mark_dirty(hwnd, st);
                }
                Err(e) => {
                    st.status = e;
                    st.status_err = true;
                }
            }
            InvalidateRect(hwnd, ptr::null(), 0);
        }
        2 => {
            // 删除选中
            let Some(i) = st.urls_sel else {
                st.status = "请先在上方列表选中要删除的网址".to_string();
                st.status_err = true;
                InvalidateRect(hwnd, ptr::null(), 0);
                return;
            };
            if i < st.url_entries.len() {
                st.url_entries.remove(i);
                SendMessageW(st.l_urls, LB_DELETESTRING, i, 0);
                if st.url_entries.is_empty() {
                    SendMessageW(st.l_urls, LB_SETCURSEL, usize::MAX, 0);
                    settings_url_fill(st, None);
                } else {
                    let next = i.min(st.url_entries.len() - 1);
                    SendMessageW(st.l_urls, LB_SETCURSEL, next, 0);
                    settings_url_fill(st, Some(next));
                }
                settings_sync_controls(hwnd, st);
                st.status = "已从草稿删除，点底部「保存设置」后生效".to_string();
                st.status_err = false;
                settings_mark_dirty(hwnd, st);
            }
            InvalidateRect(hwnd, ptr::null(), 0);
        }
        _ => {
            // 刷新图标
            let mut url = get_text(st.e_url_url).trim().to_string();
            if url.is_empty() {
                if let Some(i) = st.urls_sel {
                    if let Some(e) = st.url_entries.get(i) {
                        url = e.url.clone();
                    }
                }
            }
            if url.is_empty() {
                st.status = "请先选中或填写一个网址，再刷新图标".to_string();
                st.status_err = true;
            } else {
                remove_favicon_cache(&url);
                if let Some(host) = host_of(&url) {
                    if let Ok(mut tracker) = favicon_tracker().lock() {
                        tracker.clear_failure(&host);
                    }
                }
                // 清掉内存中的旧图标（含默认图标），让主窗口立即重新加载并触发一次新的拉取
                if !st.main_hwnd.is_null() {
                    PostMessageW(st.main_hwnd, WM_APP_ICON, 0, 0);
                }
                spawn_favicon_fetch(st.main_hwnd, url);
                st.status = "已请求重新下载网站图标，稍后回到主窗口查看".to_string();
                st.status_err = false;
            }
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

/// 切换运行期全局热键：先注销旧系统热键/旧钩子，再注册；失败时返回错误由调用方回滚。
unsafe fn apply_hotkey_runtime(main: HWND, modifiers: &[String], key: &str) -> Result<(), String> {
    UnregisterHotKey(main, HOTKEY_ID);
    uninstall_keyboard_hook();
    match register_hotkey(main, modifiers, key) {
        Ok(()) => Ok(()),
        Err(e) => install_keyboard_hook(modifiers, key)
            .map_err(|e2| format!("{e}；备用键盘钩子失败：{e2}")),
    }
}

/// 快捷方式扫描来源是否改变：开始菜单、桌面、附加目录。`url_file` 只影响网址来源，不参与快捷方式扫描。
fn shortcut_scan_sources_changed(old: &ScanConfig, new: &ScanConfig) -> bool {
    old.start_menu != new.start_menu
        || old.desktop != new.desktop
        || old.extra_folders != new.extra_folders
}

/// 保存设置：写回 config.toml / urls.json，并热更新主窗口（热键、结果数、目录扫描、网址与图标）。
unsafe fn settings_apply(hwnd: HWND, st: &mut SettingsState) -> Result<(), String> {
    let _ = hwnd;
    // 把网址页正在编辑的内容并入草稿
    if st.urls_sel.is_some() {
        settings_url_commit(st, false)?;
    }

    // 校验热键
    let key = get_text(st.e_key).trim().to_string();
    if parse_vk(&key) == 0 {
        return Err("主键无效：请输入 Space 或单个字母/数字（如 K、1）".to_string());
    }
    let mut modifiers: Vec<String> = Vec::new();
    for i in 0..4 {
        if st.mods[i] {
            modifiers.push(SET_MOD_LABELS[i].to_string());
        }
    }
    if modifiers.is_empty() {
        return Err("全局热键至少需要勾选一个修饰键（Win / Alt / Ctrl / Shift）".to_string());
    }
    // 校验最大结果数
    let max_text = get_text(st.e_max).trim().to_string();
    let max_results: usize = match max_text.parse::<usize>() {
        Ok(n) if (1..=MAX_RESULTS_LIMIT).contains(&n) => n,
        _ => return Err(format!("最大结果数需为 1–{MAX_RESULTS_LIMIT} 之间的整数")),
    };
    // 磨砂主题色：界面已拆分为颜色与不透明度两个参数，存储仍拼装为 #RRGGBBAA 保持兼容
    let glass_tint = tint_hex_from_rgb_alpha(st.glass_rgb, st.glass_alpha);
    let glass_tint_argb = rgb_argb_with_alpha(st.glass_rgb, st.glass_alpha);
    // 校验网址
    for (i, e) in st.url_entries.iter().enumerate() {
        if e.url.trim().is_empty() {
            return Err(format!("第 {} 条网址为空，请填写或删除该条", i + 1));
        }
    }
    // 本地搜索页：路径留空表示自动探测；填了就必须是存在的文件，避免保存后静默不可用。
    let everything_path = get_text(st.e_everything_path).trim().to_string();
    if !everything_path.is_empty() && !Path::new(&everything_path).is_file() {
        return Err("Everything 路径不存在：请填写 Everything.exe 的完整路径，或留空自动探测".to_string());
    }
    let arke_path = get_text(st.e_arke_path).trim().to_string();
    if !arke_path.is_empty() && !Path::new(&arke_path).is_file() {
        return Err("Arke 路径不存在：请填写 arke.exe 的完整路径，或留空自动探测".to_string());
    }
    // 只做一次预读取：同时用于保留错误路径列表与比较旧热键/开机自启；事务内还会在锁下读取最新状态。
    let repo = Repository::from_data_dir();
    let before = repo.load().ok();
    let excluded_paths = before
        .as_ref()
        .map(|s| s.config.search.excluded_paths.clone())
        .unwrap_or_default();
    let search = SearchConfig {
        max_results,
        file_backend: st.file_backend,
        everything_path: everything_path.clone(),
        arke_path: arke_path.clone(),
        auto_start_arke: st.auto_start_arke,
        auto_start_everything: st.auto_start_everything,
        file_sort: st.file_sort,
        include_network_drives: st.include_network_drives,
        excluded_paths,
    };
    st.everything_path = everything_path;
    st.arke_path = arke_path;
    let new_cfg = Config {
        hotkey: HotkeyConfig {
            modifiers: modifiers.clone(),
            key: key.clone(),
        },
        scan: ScanConfig {
            start_menu: st.start_menu,
            desktop: st.desktop,
            extra_folders: st.extra_folders.clone(),
            url_file: st.url_file.clone(),
        },
        search: search.clone(),
        appearance: AppearanceConfig {
            glass: st.glass,
            glass_tint: glass_tint.clone(),
        },
        ui: UiConfig {
            show_details: st.show_details,
            show_preview: st.show_preview,
        },
        startup: StartupConfig {
            with_windows: st.start_with_windows,
        },
        agent: AgentConfig {
            enabled: st.agent_enabled,
        },
    };
    // 扫描在事务锁外执行，避免长时间持有状态锁；随后配置、网址、快捷方式一次事务提交。
    // 扫描来源（开始菜单 / 桌面 / 附加目录）未改变时直接复用启动时已对账的快捷方式结果，
    // 避免每次保存其它设置都在 UI 线程同步重扫快捷方式；改了扫描来源才重新扫描。
    let scan_sources_changed = before
        .as_ref()
        .map(|s| shortcut_scan_sources_changed(&s.config.scan, &new_cfg.scan))
        .unwrap_or(true);
    let roots: Vec<PathBuf> = st.extra_folders.iter().map(PathBuf::from).collect();
    let short_facts = scan_sources_changed
        .then(|| scan_shortcuts(&roots, st.start_menu, st.desktop));
    let new_urls = st.url_entries.clone();
    let old_startup = before.as_ref().map(|s| s.config.startup.with_windows);
    let old_hotkey = before.map(|s| s.config.hotkey);
    let main = st.main_hwnd;
    let app = APP_PTR as *mut App;
    let has_app = !app.is_null() && !main.is_null() && (*app).hwnd == main;
    // 先预检/切换热键，失败则不提交配置；提交失败时恢复旧热键，避免“配置已保存但热键失效”。
    if has_app {
        if let Err(e) = apply_hotkey_runtime(main, &modifiers, &key) {
            if let Some(old) = &old_hotkey {
                let _ = apply_hotkey_runtime(main, &old.modifiers, &old.key);
            }
            return Err(format!("热键未生效，设置未保存：{e}"));
        }
    }
    if let Err(e) = sync_windows_autostart(st.start_with_windows) {
        if has_app {
            if let Some(old) = &old_hotkey {
                let _ = apply_hotkey_runtime(main, &old.modifiers, &old.key);
            }
        }
        return Err(format!("开机自启设置未生效，设置未保存：{e}"));
    }
    // 只有配置、网址或快捷方式确有变化时才写盘；完全无变化的保存不再递增 revision、不触发重载。
    // 事务直接回传提交后的状态，避免写后再读一次。
    let saved_state = match repo.update_ex(|state| {
        let mut changed = false;
        if state.config != new_cfg {
            state.config = new_cfg;
            changed = true;
        }
        state.urls = new_urls;
        changed |= state.reconcile_urls();
        if let Some(facts) = short_facts {
            changed |= state.reconcile_shortcuts(facts);
        }
        Ok(((), changed))
    }) {
        Ok((_, state)) => state,
        Err(e) => {
            if has_app {
                if let Some(old) = &old_hotkey {
                    let _ = apply_hotkey_runtime(main, &old.modifiers, &old.key);
                }
            }
            if let Some(old) = old_startup {
                let _ = sync_windows_autostart(old);
            }
            return Err(e);
        }
    };
    // 保存成功后记下已应用方案，关闭设置窗口时不再回滚；主窗口与设置窗口热生效
    st.saved_glass = st.glass;
    st.saved_glass_tint = glass_tint;
    let saved_mode = st.glass;
    apply_glass_mode(st.main_hwnd, saved_mode, glass_tint_argb);
    apply_glass_mode(hwnd, GlassMode::None, 0);

    // —— 热更新正在运行的窗口 ——
    if has_app {
        let a = &mut *app;
        a.max_results = max_results;
        a.file_backend = search.file_backend;
        a.file_sort = search.file_sort;
        a.everything_path = search.everything_path.clone();
        a.arke_path = search.arke_path.clone();
        a.auto_start_arke = search.auto_start_arke;
        a.auto_start_everything = search.auto_start_everything;
        a.include_network_drives = search.include_network_drives;
        a.excluded_paths = search.excluded_paths.clone();
        a.show_details = st.show_details;
        a.preview_enabled = st.show_preview;
        a.glass = st.glass;
        if a.auto_start_arke {
            if let Some(exe) = find_arke_exe(&a.arke_path) {
                let _ = start_arke_background(&exe);
            }
        }
        // 使用事务提交后的 Catalog 快照，不再由设置窗口写回旧 Catalog
        a.catalog = saved_state.catalog;
        a.catalog.invalidate_search_index();
        // 清掉网址图标内存缓存（磁盘缓存文件不变，下次绘制重新加载）。
        // 缺图标的网址由结果列表实际请求图标时按需拉取，不在保存时全量预取。
        a.icon_store.remove_url_icons();
        a.icons = vec![None; a.results.len()];
        refresh_list(a);
        // 详情行 / 预览开关会改变列表宽度与行高，重新布局并按新行高刷新列表
        layout_window(main, &*a);
        if a.show_preview {
            if a.search_mode == SearchMode::Files && a.preview_enabled {
                schedule_preview(main);
            }
        } else {
            clear_preview(a);
        }
        if !a.hwnd.is_null() {
            InvalidateRect(a.hwnd, ptr::null(), 1);
        }
    }
    Ok(())
}

/// 关闭设置窗口：关闭期间抑制主窗口因失焦自动隐藏，关闭后把前台焦点还给可见的主窗口。
unsafe fn settings_close_window(hwnd: HWND) {
    let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
    let main = if st.is_null() { ptr::null_mut() } else { (*st).main_hwnd };
    IN_SETTINGS_CLOSE = true;
    DestroyWindow(hwnd);
    if !main.is_null() && IsWindowVisible(main) != 0 {
        let app = APP_PTR as *mut App;
        if !app.is_null() && (*app).hwnd == main {
            activate_window(main, (*app).edit);
            defer_idle_trim(main);
        }
    }
    IN_SETTINGS_CLOSE = false;
    SETTINGS_CLOSED_AT = Some(Instant::now());
}

unsafe fn settings_save(hwnd: HWND, st: &mut SettingsState) {
    match settings_apply(hwnd, st) {
        Ok(()) => settings_close_window(hwnd),
        Err(e) => st_set_status(st, hwnd, &e, true),
    }
}

const SET_PAGE_SUBTITLES: [&str; SET_PAGE_COUNT] = [
    "唤起方式、扫描来源与界面显示",
    "维护常用网址及标签、备注",
    "MCP 接入、本地管理网页与数据目录",
    "检索后端、启动行为、路径与文件排序",
    "版本信息、手动检查与在线更新",
    "查看并恢复已排除的应用、网址与本地文件",
];

fn st_file_sort_label(sort: FileSort) -> &'static str {
    match sort {
        FileSort::Relevance => "相关度（默认）",
        FileSort::Modified => "修改日期（新→旧）",
        FileSort::Created => "创建日期（新→旧）",
        FileSort::Name => "名称（A→Z）",
        FileSort::Size => "大小（大→小）",
    }
}

fn st_next_file_sort(sort: FileSort) -> FileSort {
    match sort {
        FileSort::Relevance => FileSort::Modified,
        FileSort::Modified => FileSort::Created,
        FileSort::Created => FileSort::Name,
        FileSort::Name => FileSort::Size,
        FileSort::Size => FileSort::Relevance,
    }
}

unsafe fn st_draw_hline(hdc: HDC, dpi: u32, x1: f32, x2: f32, y: f32) {
    let r = st_logical_rect(x1, y, x2 - x1, 1.0, dpi);
    FillRect(hdc, &r, BRUSH_DIVIDER as HBRUSH);
}

unsafe fn st_draw_card(hdc: HDC, dpi: u32, r: RECT) {
    ui_stroke_round(hdc, r, px(dpi, 14.0), BRUSH_CARD, PEN_CARD_BORDER);
}

unsafe fn st_draw_glass_card(
    hdc: HDC,
    dpi: u32,
    r: RECT,
    active: bool,
    legacy: bool,
) {
    ui_stroke_round(
        hdc,
        r,
        px(dpi, 11.0),
        if active { BRUSH_SELECTED } else { BRUSH_FIELD },
        if active { PEN_SELECTED_BORDER } else { PEN_CARD_BORDER },
    );
    let s = dpi_scale(dpi);
    let x = r.left as f32 / s;
    let y = r.top as f32 / s;
    let sz = px(dpi, 16.0);
    let cr = st_rc(px(dpi, x + 14.0), px(dpi, y + 12.0), px(dpi, x + 14.0) + sz, px(dpi, y + 12.0) + sz);
    ui_stroke_round(
        hdc,
        cr,
        px(dpi, 8.0),
        if active { BRUSH_ACCENT_BTN } else { BRUSH_BTN },
        if active { PEN_ACCENT } else { PEN_CARD_BORDER },
    );
    if active {
        let mut mr = cr;
        st_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT,
            "✓",
            &mut mr,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
    }
    let mut tr = st_logical_rect(x + 36.0, y + 10.0, 220.0, 20.0, dpi);
    st_text(
        hdc,
        FONT_LIST,
        if active { COLOR_TEXT } else { COLOR_TEXT2 },
        if legacy { "旧版亚克力" } else { "无玻璃效果" },
        &mut tr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let desc = if legacy {
        "透出桌面并模糊；深色半透明叠加"
    } else {
        "默认纯深色；性能与内存开销最低"
    };
    let mut dr = st_logical_rect(x + 14.0, y + 35.0, 250.0, 38.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        desc,
        &mut dr,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );
}

unsafe fn st_draw_backend_card(
    hdc: HDC,
    dpi: u32,
    r: RECT,
    active: bool,
    title: &str,
    desc: &str,
) {
    ui_stroke_round(
        hdc,
        r,
        px(dpi, 11.0),
        if active { BRUSH_SELECTED } else { BRUSH_FIELD },
        if active { PEN_SELECTED_BORDER } else { PEN_CARD_BORDER },
    );
    let s = dpi_scale(dpi);
    let x = r.left as f32 / s;
    let y = r.top as f32 / s;
    let sz = px(dpi, 15.0);
    let rr = st_rc(r.right - px(dpi, 12.0) - sz, r.top + px(dpi, 12.0), r.right - px(dpi, 12.0), r.top + px(dpi, 12.0) + sz);
    ui_stroke_round(
        hdc,
        rr,
        sz / 2,
        if active { BRUSH_ACCENT_BTN } else { BRUSH_BTN },
        if active { PEN_ACCENT } else { PEN_CARD_BORDER },
    );
    if active {
        let mut mr = rr;
        st_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT,
            "✓",
            &mut mr,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
    }
    let mut tr = st_logical_rect(x + 14.0, y + 12.0, 156.0, 20.0, dpi);
    st_text(
        hdc,
        FONT_LIST,
        if active { COLOR_TEXT } else { COLOR_TEXT2 },
        title,
        &mut tr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let mut dr = st_logical_rect(x + 14.0, y + 36.0, 172.0, 46.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        desc,
        &mut dr,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );
}

unsafe fn st_draw_status_card(
    hdc: HDC,
    dpi: u32,
    r: RECT,
    name: &str,
    status: &str,
    color: u32,
    path_text: &str,
) {
    ui_stroke_round(hdc, r, px(dpi, 10.0), BRUSH_FIELD, PEN_CARD_BORDER);
    let s = dpi_scale(dpi);
    let x = r.left as f32 / s;
    let y = r.top as f32 / s;
    let mut nr = st_logical_rect(x + 12.0, y + 10.0, 120.0, 18.0, dpi);
    st_text(
        hdc,
        FONT_LIST,
        COLOR_TEXT,
        name,
        &mut nr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let pill = st_rc(r.right - px(dpi, 12.0) - px(dpi, 76.0), r.top + px(dpi, 9.0), r.right - px(dpi, 12.0), r.top + px(dpi, 31.0));
    st_pill(hdc, dpi, pill, status, color);
    let mut pr = st_rc(r.left + px(dpi, 12.0), r.top + px(dpi, 40.0), r.right - px(dpi, 12.0), r.bottom - px(dpi, 5.0));
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        path_text,
        &mut pr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

unsafe fn st_draw_chrome(hdc: HDC, st: &SettingsState, sw: i32, sh: i32, dpi: u32, scroll: i32) {
    let client = st_rc(0, 0, sw, sh);
    FillRect(hdc, &client, BRUSH_BG as HBRUSH);
    // 侧栏
    let sb = st_logical_rect(0.0, 0.0, ST_SIDEBAR_W, sh as f32 / dpi_scale(dpi), dpi);
    FillRect(hdc, &sb, BRUSH_SIDEBAR as HBRUSH);
    // 品牌图标
    let mark = st_logical_rect(20.0, 22.0, 34.0, 34.0, dpi);
    ui_stroke_round(hdc, mark, px(dpi, 11.0), BRUSH_ACCENT_DIM, PEN_ACCENT);
    let old_pen = SelectObject(hdc, PEN_ACCENT as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(5) as HGDIOBJ);
    let cx = mark.left + (mark.right - mark.left) / 2;
    let cy = mark.top + (mark.bottom - mark.top) / 2;
    let rr = px(dpi, 5.0);
    Ellipse(hdc, cx - rr - px(dpi, 1.0), cy - rr - px(dpi, 1.0), cx + rr - px(dpi, 1.0), cy + rr - px(dpi, 1.0));
    MoveToEx(hdc, cx + px(dpi, 3.0), cy + px(dpi, 3.0), ptr::null_mut());
    LineTo(hdc, cx + px(dpi, 8.0), cy + px(dpi, 8.0));
    MoveToEx(hdc, cx - px(dpi, 4.0), cy - px(dpi, 1.0), ptr::null_mut());
    LineTo(hdc, cx + px(dpi, 1.0), cy - px(dpi, 1.0));
    MoveToEx(hdc, cx - px(dpi, 1.5), cy - px(dpi, 3.5), ptr::null_mut());
    LineTo(hdc, cx - px(dpi, 1.5), cy + px(dpi, 1.5));
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);

    let mut br = st_logical_rect(64.0, 18.0, 126.0, 22.0, dpi);
    st_text(
        hdc,
        FONT_PANEL,
        COLOR_TEXT,
        "QuickLaunch",
        &mut br,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let mut dot = st_logical_rect(64.0, 41.0, 10.0, 14.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_OK,
        "●",
        &mut dot,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    let version = format!("v{}", env!("CARGO_PKG_VERSION"));
    let mut vr = st_logical_rect(76.0, 41.0, 104.0, 14.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        &version,
        &mut vr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );

    // 导航
    for i in 0..SET_PAGE_COUNT {
        let r = st_nav_rect(i, dpi);
        let s = dpi_scale(dpi);
        let x = r.left as f32 / s;
        let y = r.top as f32 / s;
        let selected = i == st.page;
        if selected {
            ui_stroke_round(hdc, r, px(dpi, 10.0), BRUSH_SELECTED, PEN_SELECTED_BORDER);
            let bar = st_logical_rect(x, y + 11.0, 3.0, 22.0, dpi);
            ui_fill_round(hdc, bar, px(dpi, 1.5), BRUSH_ACCENT);
        }
        st_nav_icon(hdc, dpi, i, r.left + px(dpi, 13.0), r.top + px(dpi, 14.0), selected);
        let mut tr = st_rc(r.left + px(dpi, 38.0), r.top, r.right - px(dpi, 8.0), r.bottom);
        st_text(
            hdc,
            FONT_LIST,
            if selected { COLOR_TEXT } else { COLOR_TEXT3 },
            SET_NAV_TITLES[i],
            &mut tr,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
        );
        if i == 1 && !st.url_entries.is_empty() {
            let badge = st_logical_rect(x + 172.0 - 30.0, y + 13.0, 22.0, 18.0, dpi);
            ui_stroke_round(hdc, badge, px(dpi, 9.0), BRUSH_BTN, PEN_CARD_BORDER);
            let mut nr = badge;
            let count = st.url_entries.len().to_string();
            st_text(
                hdc,
                FONT_HINT,
                COLOR_TEXT2,
                &count,
                &mut nr,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        } else if i == 2 {
            let mut ar = st_logical_rect(x + 172.0 - 24.0, y + 13.0, 16.0, 18.0, dpi);
            st_text(
                hdc,
                FONT_HINT,
                if st.agent_enabled { COLOR_OK } else { COLOR_TEXT3 },
                "●",
                &mut ar,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        } else if i == 5 && !st.excluded.is_empty() {
            let badge = st_logical_rect(x + 172.0 - 30.0, y + 13.0, 22.0, 18.0, dpi);
            ui_stroke_round(hdc, badge, px(dpi, 9.0), BRUSH_BTN, PEN_CARD_BORDER);
            let mut nr = badge;
            let count = st.excluded.len().to_string();
            st_text(
                hdc,
                FONT_HINT,
                COLOR_TEXT2,
                &count,
                &mut nr,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        }
    }

    // 侧栏底部说明
    let sh_log = sh as f32 / dpi_scale(dpi);
    st_draw_hline(hdc, dpi, 22.0, 174.0, sh_log - 74.0);
    let mut note_t = st_logical_rect(22.0, sh_log - 62.0, 156.0, 18.0, dpi);
    st_text(
        hdc,
        FONT_TITLE,
        COLOR_TEXT2,
        "便携保存",
        &mut note_t,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let mut note = st_logical_rect(22.0, sh_log - 44.0, 156.0, 36.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "配置、网址与条目注解保存在\nstate.json。",
        &mut note,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );

    // 顶栏
    let tx = ST_SIDEBAR_W + ST_CONTENT_PAD;
    let mut title_r = st_logical_rect(tx, 15.0, 380.0, 26.0, dpi);
    st_text(
        hdc,
        FONT_PANEL,
        COLOR_TEXT,
        SET_NAV_TITLES[st.page],
        &mut title_r,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let mut sub_r = st_logical_rect(tx, 42.0, 420.0, 18.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        SET_PAGE_SUBTITLES[st.page],
        &mut sub_r,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let chip = st_save_chip_rect(sw, dpi);
    ui_stroke_round(hdc, chip, px(dpi, 14.0), BRUSH_CHIP, PEN_CARD_BORDER);
    let mut chip_r = chip;
    let (chip_text, chip_color) = if st.dirty {
        ("● 未保存", COLOR_AMBER)
    } else {
        ("● 已保存", COLOR_OK)
    };
    st_text(
        hdc,
        FONT_HINT,
        chip_color,
        chip_text,
        &mut chip_r,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    let close = st_close_rect(sw, dpi);
    let mut crr = close;
    st_text(
        hdc,
        FONT_SEARCH,
        COLOR_TEXT3,
        "×",
        &mut crr,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    st_draw_hline(hdc, dpi, ST_SIDEBAR_W, sw as f32 / dpi_scale(dpi), ST_TOPBAR_H);

    // 底栏
    let footer_y = sh as f32 / dpi_scale(dpi) - ST_FOOTER_H;
    st_draw_hline(hdc, dpi, ST_SIDEBAR_W, sw as f32 / dpi_scale(dpi), footer_y);
    let on_update_page = st.page == 4;
    let on_excluded_page = st.page == 5;
    let no_save_page = on_update_page || on_excluded_page;
    let (foot_text, foot_color) = if st.status.is_empty() {
        (
            if on_update_page {
                "启动时不联网；检查、下载与安装均由你手动触发"
            } else if on_excluded_page {
                "恢复后立即生效，并在主窗口重新参与检索"
            } else {
                "修改后点击「保存设置」立即生效，无需重启"
            },
            COLOR_TEXT3,
        )
    } else if st.status_err {
        (st.status.as_str(), COLOR_ERR)
    } else {
        (st.status.as_str(), COLOR_OK)
    };
    let mut fd = st_logical_rect(tx, footer_y + 22.0, 10.0, 22.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        foot_color,
        "●",
        &mut fd,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    let save = st_save_rect(sw, sh, dpi);
    let cancel = st_cancel_rect(sw, sh, dpi);
    let status_right = if no_save_page {
        sw as f32 / dpi_scale(dpi) - ST_CONTENT_PAD
    } else {
        cancel.left as f32 / dpi_scale(dpi) - 12.0
    };
    let mut fsr = st_logical_rect(tx + 12.0, footer_y + 22.0, (status_right - tx - 12.0).max(80.0), 22.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        foot_color,
        foot_text,
        &mut fsr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    // 「关于与更新」「已排除」页没有需要保存的设置项，只保留底栏状态提示。
    if !no_save_page {
        st_btn(hdc, dpi, cancel, "取消", 2);
        st_btn(hdc, dpi, save, "保存设置", 1);
    }

    // 滚动条
    if let Some(max) = {
        let m = st_scroll_max(st.page, sh, dpi, st.excluded.len());
        if m > 0 { Some(m) } else { None }
    } {
        let track = st_scroll_track_rect(sw, sh, dpi);
        let track_h = (track.bottom - track.top).max(1);
        let (vt, vb) = st_content_viewport(sh, dpi);
        let view_h = (vb - vt).max(1);
        let thumb_h = ((track_h as f32 * view_h as f32) / (view_h as f32 + max as f32)).max(px(dpi, 34.0) as f32) as i32;
        let thumb_h = thumb_h.min(track_h);
        let off = ((track_h - thumb_h) as f32 * (scroll as f32 / max as f32)).round() as i32;
        let thumb = st_rc(track.left, track.top + off, track.right, track.top + off + thumb_h);
        ui_fill_round(hdc, thumb, px(dpi, 3.0), BRUSH_SEG_ACTIVE);
    }
}

unsafe fn st_draw_page_general(hdc: HDC, st: &SettingsState, sw: i32, dpi: u32) {
    let s = dpi_scale(dpi);
    let swl = sw as f32 / s;
    st_section_label(hdc, dpi, "唤起与结果", 224.0, 92.0);
    st_draw_card(hdc, dpi, st_logical_rect(224.0, 112.0, swl - 224.0 - ST_CONTENT_PAD, 152.0, dpi));
    st_row_text(hdc, dpi, 240.0, 122.0, 330.0, "全局热键", "任意窗口下唤起或隐藏 QuickLaunch；至少保留一个修饰键");
    for i in 0..4 {
        let r = st_mod_rect(i, dpi);
        let on = st.mods[i];
        ui_stroke_round(
            hdc,
            r,
            px(dpi, 8.0),
            if on { BRUSH_SELECTED } else { BRUSH_BTN },
            if on { PEN_SELECTED_BORDER } else { PEN_CARD_BORDER },
        );
        let mut tr = r;
        st_text(
            hdc,
            FONT_HINT,
            if on { COLOR_TEXT } else { COLOR_TEXT3 },
            SET_MOD_LABELS[i],
            &mut tr,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
    }
    let mut plus = st_logical_rect(781.5, 123.0, 10.0, 32.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "+",
        &mut plus,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    let key_f = st_key_field_rect(dpi);
    st_field_box(hdc, dpi, key_f, st.focus_id == 3011, 8.0);

    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 164.0);
    st_row_text(hdc, dpi, 240.0, 174.0, 330.0, "最大结果数", "单次检索返回并参与排序的条目上限（1–1000）");
    let max_f = st_max_field_rect(dpi);
    st_field_box(hdc, dpi, max_f, st.focus_id == 3012, 8.0);
    let mut unit = st_rc(px(dpi, 826.0), max_f.top, max_f.right - px(dpi, 10.0), max_f.bottom);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "条",
        &mut unit,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 210.0);
    st_row_text(hdc, dpi, 240.0, 220.0, 535.0, "开机自启", "登录 Windows 时自动在后台启动，常驻托盘等待热键");
    st_switch(hdc, dpi, st_autostart_switch_rect(dpi), st.start_with_windows);

    st_section_label(hdc, dpi, "扫描来源", 224.0, 280.0);
    st_draw_card(hdc, dpi, st_logical_rect(224.0, 300.0, swl - 224.0 - ST_CONTENT_PAD, 186.0, dpi));
    st_check_tile(
        hdc,
        dpi,
        st_check_start_rect(dpi),
        "开始菜单",
        "当前用户 + 所有用户程序",
        st.start_menu,
    );
    st_check_tile(
        hdc,
        dpi,
        st_check_desktop_rect(dpi),
        "桌面",
        "个人桌面与公共桌面快捷方式",
        st.desktop,
    );
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 358.0);
    st_row_text(hdc, dpi, 240.0, 366.0, 390.0, "附加扫描目录", "扫描最多 3 层子目录内的 .lnk / .exe，跳过隐藏/依赖目录");
    st_btn(hdc, dpi, st_folder_remove_rect(dpi), "移除选中", 0);
    st_btn(hdc, dpi, st_folder_add_rect(dpi), "添加目录", 0);
    let fl = st_folder_list_rect(sw, dpi);
    ui_stroke_round(hdc, fl, px(dpi, 10.0), BRUSH_BTN, PEN_CARD_BORDER);
    if st.extra_folders.is_empty() {
        let mut hr = fl;
        st_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT3,
            "暂无附加目录，点击「添加目录」选择文件夹",
            &mut hr,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
    }

    st_section_label(hdc, dpi, "窗口与显示", 224.0, 504.0);
    st_draw_card(hdc, dpi, st_logical_rect(224.0, 524.0, swl - 224.0 - ST_CONTENT_PAD, 300.0, dpi));
    st_draw_glass_card(hdc, dpi, st_glass_none_rect(dpi), st.glass == GlassMode::None, false);
    st_draw_glass_card(hdc, dpi, st_glass_legacy_rect(dpi), st.glass == GlassMode::LegacyAcrylic, true);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 624.0);
    st_row_text(hdc, dpi, 240.0, 633.0, 392.0, "主题色", "点击色块打开 HSB 调色板选择颜色");
    st_draw_glass_color_button(hdc, dpi, st);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 678.0);
    st_row_text(hdc, dpi, 240.0, 689.0, 392.0, "不透明度", "0% 完全透明，100% 完全不透明");
    st_draw_opacity_slider(hdc, dpi, st);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 732.0);
    st_row_text(hdc, dpi, 240.0, 743.0, 535.0, "显示详情行", "每条结果显示路径、网址、标签与备注的第二行");
    st_switch(hdc, dpi, st_details_switch_rect(dpi), st.show_details);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 780.0);
    st_row_text(hdc, dpi, 240.0, 791.0, 535.0, "显示右侧详情与预览", "应用/网址详情、文件信息、PNG 与文本只读预览");
    st_switch(hdc, dpi, st_preview_switch_rect(dpi), st.show_preview);
}

unsafe fn st_draw_page_urls(hdc: HDC, st: &SettingsState, sw: i32, dpi: u32) {
    st_draw_card(hdc, dpi, st_url_panel_rect(sw, dpi));
    st_draw_card(hdc, dpi, st_url_editor_rect(sw, dpi));
    let mut title = st_logical_rect(240.0, 104.0, 100.0, 22.0, dpi);
    st_text(
        hdc,
        FONT_LIST,
        COLOR_TEXT,
        "全部书签",
        &mut title,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let count = format!("{}", st.url_entries.len());
    let mut cnt = st_logical_rect(304.0, 104.0, 28.0, 22.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        &count,
        &mut cnt,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    st_btn(hdc, dpi, st_url_new_btn_rect(dpi), "新增", 0);
    st_draw_hline(hdc, dpi, 230.0, 448.0, 136.0);
    let ul = st_url_list_rect(sw, dpi);
    ui_stroke_round(hdc, st_expand(ul, dpi, 2.0, 2.0), px(dpi, 10.0), BRUSH_BTN, PEN_CARD_BORDER);
    if st.url_entries.is_empty() {
        let mut hr = st_logical_rect(240.0, 286.0, 198.0, 24.0, dpi);
        st_text(
            hdc,
            FONT_LIST,
            COLOR_TEXT2,
            "暂无书签",
            &mut hr,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
        let mut sr = st_logical_rect(238.0, 316.0, 202.0, 40.0, dpi);
        st_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT3,
            "点击右上角「新增」\n添加常用网址",
            &mut sr,
            DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
        );
    }

    let mut eh = st_logical_rect(486.0, 104.0, 160.0, 22.0, dpi);
    st_text(
        hdc,
        FONT_LIST,
        COLOR_TEXT,
        "编辑书签",
        &mut eh,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    if let Some(i) = st.urls_sel {
        if i < st.url_entries.len() {
            let tag = st_logical_rect(812.0, 103.0, 44.0, 24.0, dpi);
            ui_stroke_round(hdc, tag, px(dpi, 12.0), BRUSH_CHIP, PEN_CARD_BORDER);
            let mut tr = tag;
            let label = format!("{} / {}", i + 1, st.url_entries.len());
            st_text(
                hdc,
                FONT_HINT,
                COLOR_TEXT2,
                &label,
                &mut tr,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        }
    }
    let labels = ["名称", "网址", "标签（逗号分隔）", "备注"];
    let label_pos = [(486.0, 128.0), (677.0, 128.0), (486.0, 196.0), (486.0, 264.0)];
    for i in 0..4 {
        let mut lr = st_logical_rect(label_pos[i].0, label_pos[i].1, 240.0, 16.0, dpi);
        st_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT3,
            labels[i],
            &mut lr,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
        );
        let field = st_url_field_rect(dpi, i);
        st_field_box(hdc, dpi, field, st.focus_id == 3021 + i as i32, 10.0);
    }
    st_draw_hline(hdc, dpi, 486.0, 856.0, 370.0);
    st_btn(hdc, dpi, st_url_btn_rect(dpi, 2), "删除书签", 3);
    st_btn(hdc, dpi, st_url_btn_rect(dpi, 3), "刷新图标", 0);
    st_btn(hdc, dpi, st_url_btn_rect(dpi, 1), "应用修改", 0);
    let mut tip = st_logical_rect(486.0, 456.0, 370.0, 40.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "改好后先点「应用修改」保存到草稿，\n再点击底部「保存设置」生效。",
        &mut tip,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );

    let fn_card = st_logical_rect(224.0, 514.0, sw as f32 / dpi_scale(dpi) - 224.0 - ST_CONTENT_PAD, 60.0, dpi);
    ui_stroke_round(hdc, fn_card, px(dpi, 12.0), BRUSH_CARD, PEN_CARD_BORDER);
    let mut fr = st_logical_rect(240.0, 523.0, sw as f32 / dpi_scale(dpi) - 240.0 - 42.0, 44.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "书签与条目注解统一保存在 state.json；名称、标签、备注都会参与「应用与网址」检索排序。",
        &mut fr,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );
}

unsafe fn st_draw_page_agent(hdc: HDC, st: &SettingsState, sw: i32, dpi: u32) {
    let swl = sw as f32 / dpi_scale(dpi);
    st_section_label(hdc, dpi, "Agent 接入", 224.0, 92.0);
    st_draw_card(hdc, dpi, st_logical_rect(224.0, 112.0, swl - 224.0 - ST_CONTENT_PAD, 224.0, dpi));
    st_row_text(hdc, dpi, 240.0, 124.0, 450.0, "启用 Agent 接入", "关闭后 MCP 服务会拒绝所有请求，本地管理网页只读");
    let pill = st_logical_rect(716.0, 130.0, 88.0, 24.0, dpi);
    st_pill(
        hdc,
        dpi,
        pill,
        if st.agent_enabled { "运行中" } else { "已关闭" },
        if st.agent_enabled { COLOR_OK } else { COLOR_TEXT3 },
    );
    st_switch(hdc, dpi, st_agent_switch_rect(dpi), st.agent_enabled);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 168.0);

    st_row_text(hdc, dpi, 240.0, 180.0, 255.0, "本地管理网页", "在浏览器查看全部条目、修改标签与备注");
    let web_url = web::url();
    let mut ur = st_logical_rect(520.0, 182.0, 252.0, 32.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        &web_url,
        &mut ur,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    st_btn(hdc, dpi, st_web_btn_rect(dpi, 0), "打开", 0);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 224.0);

    st_row_text(hdc, dpi, 240.0, 238.0, 255.0, "MCP 配置", "生成当前 exe 对应的 MCP 配置并打开");
    let mut mr = st_logical_rect(520.0, 240.0, 222.0, 32.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "mcp-config.json",
        &mut mr,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    st_btn(hdc, dpi, st_web_btn_rect(dpi, 1), "生成并打开", 0);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 280.0);

    st_row_text(hdc, dpi, 240.0, 294.0, 255.0, "数据目录", "查看 state.json、图标缓存与预览文件");
    let mut dr = st_logical_rect(520.0, 298.0, 246.0, 32.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "./state.json",
        &mut dr,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    st_btn(hdc, dpi, st_web_btn_rect(dpi, 2), "打开目录", 0);

    st_section_label(hdc, dpi, "工作方式", 224.0, 356.0);
    let info = st_logical_rect(224.0, 376.0, swl - 224.0 - ST_CONTENT_PAD, 76.0, dpi);
    ui_stroke_round(hdc, info, px(dpi, 12.0), BRUSH_CARD, PEN_CARD_BORDER);
    let ic = st_logical_rect(240.0, 392.0, 18.0, 18.0, dpi);
    ui_stroke_round(hdc, ic, px(dpi, 9.0), BRUSH_ACCENT_DIM, PEN_ACCENT);
    let mut ir = ic;
    st_text(
        hdc,
        FONT_HINT,
        COLOR_ACCENT,
        "i",
        &mut ir,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    let mut tx = st_logical_rect(268.0, 386.0, swl - 268.0 - 42.0, 58.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT2,
        "QuickLaunch 通过本机 MCP stdio 与 Agent 协作：读取条目、写入配置、维护网址与预览。\n所有写入都经过统一状态仓库的事务提交，并写入 reload.signal 通知运行中的窗口热重载。",
        &mut tx,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );
}

unsafe fn st_draw_page_search(hdc: HDC, st: &SettingsState, sw: i32, dpi: u32) {
    let swl = sw as f32 / dpi_scale(dpi);
    st_section_label(hdc, dpi, "检索后端", 224.0, 92.0);
    st_draw_card(hdc, dpi, st_logical_rect(224.0, 112.0, swl - 224.0 - ST_CONTENT_PAD, 120.0, dpi));
    let backend_cards = [
        (FileBackend::Auto, "自动（推荐）", "优先 Everything，不可用时自动回退 Arke"),
        (FileBackend::Everything, "仅 Everything", "使用 Everything 客户端与 NTFS 索引"),
        (FileBackend::Arke, "仅 Arke", "本地索引 + 拼音/缩写补召回，默认后端"),
    ];
    for (i, (backend, title, desc)) in backend_cards.iter().enumerate() {
        st_draw_backend_card(
            hdc,
            dpi,
            st_backend_rect(dpi, i),
            st.file_backend == *backend,
            title,
            desc,
        );
    }

    st_section_label(hdc, dpi, "连接状态", 224.0, 252.0);
    st_draw_card(hdc, dpi, st_logical_rect(224.0, 272.0, swl - 224.0 - ST_CONTENT_PAD, 94.0, dpi));
    let ev_path_live = get_text(st.e_everything_path);
    let arke_path_live = get_text(st.e_arke_path);
    let ev_exe = find_everything_exe(&ev_path_live);
    let ev_running = !find_everything_window().is_null();
    let (ev_status, ev_color, ev_detail) = if ev_running {
        (
            "运行中",
            COLOR_OK,
            ev_exe
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "已连接本机 Everything".to_string()),
        )
    } else if let Some(p) = &ev_exe {
        ("未运行", COLOR_AMBER, p.display().to_string())
    } else {
        ("未检测到", COLOR_ERR, "留空自动探测 · 可选填写 Everything.exe 路径".to_string())
    };
    match find_arke_exe(&arke_path_live) {
        Some(p) => st_draw_status_card(
            hdc,
            dpi,
            st_search_status_card_rect(dpi, 0),
            "Arke",
            "已安装",
            COLOR_OK,
            &p.display().to_string(),
        ),
        None => st_draw_status_card(
            hdc,
            dpi,
            st_search_status_card_rect(dpi, 0),
            "Arke",
            "未检测到",
            COLOR_ERR,
            "留空自动探测 · 可选填写 arke.exe 路径",
        ),
    }
    st_draw_status_card(
        hdc,
        dpi,
        st_search_status_card_rect(dpi, 1),
        "Everything",
        ev_status,
        ev_color,
        &ev_detail,
    );

    st_section_label(hdc, dpi, "检索行为", 224.0, 386.0);
    st_draw_card(hdc, dpi, st_logical_rect(224.0, 406.0, swl - 224.0 - ST_CONTENT_PAD, 246.0, dpi));
    st_row_text(hdc, dpi, 240.0, 418.0, 500.0, "启动时后台启动 Arke", "使用 --background 隐藏窗口启动，不弹黑窗");
    st_switch(hdc, dpi, st_arke_autostart_switch_rect(dpi), st.auto_start_arke);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 454.0);
    st_row_text(hdc, dpi, 240.0, 466.0, 500.0, "Everything 自动启动", "检索时若 Everything 未运行，则尝试在后台拉起");
    st_switch(hdc, dpi, st_everything_autostart_switch_rect(dpi), st.auto_start_everything);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 502.0);
    st_row_text(hdc, dpi, 240.0, 515.0, 420.0, "文件结果排序", "非相关度排序会先对完整候选池排序，再按上限截断");
    let sort_r = st_file_sort_rect(dpi);
    st_field_box(hdc, dpi, sort_r, false, 9.0);
    let mut sort_t = st_rc(sort_r.left + px(dpi, 10.0), sort_r.top, sort_r.right - px(dpi, 24.0), sort_r.bottom);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT,
        st_file_sort_label(st.file_sort),
        &mut sort_t,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let mut caret = st_rc(sort_r.right - px(dpi, 22.0), sort_r.top, sort_r.right - px(dpi, 8.0), sort_r.bottom);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "▾",
        &mut caret,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 554.0);
    st_row_text(hdc, dpi, 240.0, 566.0, 520.0, "预览面板", "右侧显示文件信息、PNG 缩略图与文本只读预览");
    st_switch(hdc, dpi, st_search_preview_switch_rect(dpi), st.show_preview);
    st_draw_hline(hdc, dpi, 238.0, swl - 42.0, 602.0);
    st_row_text(hdc, dpi, 240.0, 616.0, 540.0, "网络驱动器结果", "默认关闭：过滤映射网络盘与 UNC 共享路径，不随搜索加载");
    st_switch(hdc, dpi, st_network_drives_switch_rect(dpi), st.include_network_drives);

    st_draw_card(hdc, dpi, st_logical_rect(224.0, 664.0, swl - 224.0 - ST_CONTENT_PAD, 118.0, dpi));
    let mut l1 = st_rc(px(dpi, 240.0), px(dpi, 678.0), px(dpi, 360.0), px(dpi, 718.0));
    st_text(
        hdc,
        FONT_LIST,
        COLOR_TEXT2,
        "Everything 路径",
        &mut l1,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    st_field_box(hdc, dpi, st_search_path_rect(sw, dpi, 0), st.focus_id == SET_EVERYTHING_PATH_EDIT, 10.0);
    let mut l2 = st_rc(px(dpi, 240.0), px(dpi, 728.0), px(dpi, 360.0), px(dpi, 768.0));
    st_text(
        hdc,
        FONT_LIST,
        COLOR_TEXT2,
        "Arke 路径",
        &mut l2,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    st_field_box(hdc, dpi, st_search_path_rect(sw, dpi, 1), st.focus_id == SET_ARKE_PATH_EDIT, 10.0);

    let fn_card = st_logical_rect(224.0, 792.0, swl - 224.0 - ST_CONTENT_PAD, 62.0, dpi);
    ui_stroke_round(hdc, fn_card, px(dpi, 12.0), BRUSH_CARD, PEN_CARD_BORDER);
    let mut fr = st_logical_rect(240.0, 801.0, swl - 240.0 - 42.0, 46.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "外部检索边界：Arke 命名管道总超时 1.2s，Everything 回复等待最多 2s；\n日期/大小排序在后台 worker 完成，不阻塞界面线程。",
        &mut fr,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );
}

unsafe fn st_draw_page_update(hdc: HDC, st: &SettingsState, sw: i32, dpi: u32) {
    let swl = sw as f32 / dpi_scale(dpi);
    let card_w = (swl - 224.0 - ST_CONTENT_PAD).max(360.0);
    st_section_label(hdc, dpi, "当前版本", 224.0, 92.0);
    st_draw_card(hdc, dpi, st_logical_rect(224.0, 112.0, card_w, 96.0, dpi));
    let mut title = st_logical_rect(240.0, 126.0, 480.0, 24.0, dpi);
    st_text(
        hdc,
        FONT_LIST,
        COLOR_TEXT,
        &format!("当前版本 v{}", env!("CARGO_PKG_VERSION")),
        &mut title,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    let mut sub = st_logical_rect(240.0, 153.0, 480.0, 18.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "Windows x64 · 便携单文件 · 启动时不联网",
        &mut sub,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );

    let (check_label, check_kind) = match &st.update {
        UpdUi::Checking => ("检查中…", 4),
        UpdUi::Downloading { .. } => ("下载中…", 4),
        UpdUi::Ready { .. } | UpdUi::Installing { .. } => ("检查更新", 4),
        _ => ("检查更新", 0),
    };
    st_btn(hdc, dpi, st_update_check_rect(dpi), check_label, check_kind);
    let manual_kind = if matches!(st.update, UpdUi::Installing { .. }) { 4 } else { 0 };
    st_btn(hdc, dpi, st_update_manual_rect(dpi), "手动下载", manual_kind);

    st_section_label(hdc, dpi, "更新状态", 224.0, 232.0);
    let (
        status_title,
        title_color,
        detail,
        meta,
        progress,
        primary,
        _show_manual,
    ): (String, u32, String, String, Option<u64>, Option<&'static str>, bool) =
        match &st.update {
            UpdUi::Idle => (
                "尚未检查更新".to_string(),
                COLOR_TEXT,
                "点击右上角「检查更新」获取最新版本信息。即使不检查，也可以手动下载新版覆盖。".to_string(),
                format!("更新源：Simiely/app-releases · 当前 v{}", env!("CARGO_PKG_VERSION")),
                None,
                None,
                true,
            ),
            UpdUi::Checking => (
                "正在检查更新…".to_string(),
                COLOR_TEXT,
                "正在连接更新服务器并读取版本清单，通常几秒内完成。".to_string(),
                "若网络不可用，可稍后重试或使用「手动下载」".to_string(),
                None,
                None,
                true,
            ),
            UpdUi::UpToDate { latest } => (
                "当前已是最新版本".to_string(),
                COLOR_OK,
                "已检查更新清单，无需更新。".to_string(),
                format!(
                    "清单版本 v{latest} · 已与当前 v{} 按数字分段比较",
                    env!("CARGO_PKG_VERSION")
                ),
                None,
                None,
                true,
            ),
            UpdUi::Available { info } => {
                let notes = if info.notes.is_empty() {
                    "本次更新包含问题修复与改进。".to_string()
                } else {
                    updater::clip_notes(&info.notes, 140)
                };
                (
                    format!("发现新版本 v{}", info.version),
                    COLOR_TEXT,
                    notes,
                    format!(
                        "安装包 {} · 发布于 {}",
                        updater::human_size(info.size),
                        updater::format_pub_date(&info.pub_date)
                    ),
                    None,
                    Some("下载并安装"),
                    true,
                )
            }
            UpdUi::Downloading { info, done, total } => {
                let total = if *total > 0 { *total } else { info.size };
                let pct = if total > 0 {
                    done.saturating_mul(100) / total
                } else {
                    0
                }
                .min(100);
                (
                    format!("正在下载 v{}", info.version),
                    COLOR_TEXT,
                    "下载完成后会校验大小与 SHA-256，再解压暂存；不会改动 state.json 与 icons/。"
                        .to_string(),
                    format!(
                        "{} / {} · {}%",
                        updater::human_size(*done),
                        updater::human_size(total),
                        pct
                    ),
                    Some(pct),
                    None,
                    false,
                )
            }
            UpdUi::Ready { info } => (
                format!("v{} 已下载并通过校验", info.version),
                COLOR_OK,
                "点击「立即重启并更新」：程序会退出并替换 quicklaunch.exe，随后自动启动新版；新版本未就绪会自动回滚。".to_string(),
                format!(
                    "安装包 {} · 发布于 {} · SHA-256 已校验",
                    updater::human_size(info.size),
                    updater::format_pub_date(&info.pub_date)
                ),
                None,
                Some("立即重启并更新"),
                true,
            ),
            UpdUi::Installing { info } => (
                "正在重启并更新…".to_string(),
                COLOR_TEXT,
                "更新助手已启动，正在等待当前程序退出并替换文件。".to_string(),
                format!("目标版本 v{} · 请稍候", info.version),
                None,
                None,
                false,
            ),
            UpdUi::Error { message, retry } => (
                "更新未完成".to_string(),
                COLOR_ERR,
                updater::clip_notes(message, 160),
                match retry {
                    UpdateRetry::Recheck => "可重试检查，或使用「手动下载」".to_string(),
                    UpdateRetry::Download(i) => {
                        format!("版本 v{} · 可重试下载，或使用「手动下载」", i.version)
                    }
                    UpdateRetry::Install(i) => {
                        format!("版本 v{} · 暂存包已就绪，可重试安装", i.version)
                    }
                },
                None,
                Some("重试"),
                true,
            ),
        };

    // 无主操作按钮时收起状态卡片高度，避免卡片底部留下大块空白。
    let status_card_h = if primary.is_some() { 188.0 } else { 132.0 };
    st_draw_card(hdc, dpi, st_logical_rect(224.0, 252.0, card_w, status_card_h, dpi));

    let mut st_title = st_logical_rect(240.0, 268.0, 600.0, 24.0, dpi);
    st_text(
        hdc,
        FONT_LIST,
        title_color,
        &status_title,
        &mut st_title,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let mut st_detail = st_logical_rect(240.0, 295.0, 616.0, 46.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT2,
        &detail,
        &mut st_detail,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );
    let mut st_meta = st_logical_rect(240.0, 344.0, 616.0, 18.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        &meta,
        &mut st_meta,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    if let Some(pct) = progress {
        let track = st_update_progress_rect(dpi);
        ui_fill_round(hdc, track, px(dpi, 3.0), BRUSH_SEG_ACTIVE);
        if pct > 0 {
            let full_w = (track.right - track.left).max(1);
            let w = ((full_w as u64 * pct / 100) as i32).max(px(dpi, 6.0)).min(full_w);
            let fill = st_rc(track.left, track.top, track.left + w, track.bottom);
            ui_fill_round(hdc, fill, px(dpi, 3.0), BRUSH_ACCENT);
        }
    }
    if let Some(label) = primary {
        st_btn(hdc, dpi, st_update_primary_rect(dpi), label, 1);
    }

    let notes_y = 252.0 + status_card_h + 20.0;
    st_section_label(hdc, dpi, "说明", 224.0, notes_y);
    st_draw_card(hdc, dpi, st_logical_rect(224.0, notes_y + 20.0, card_w, 76.0, dpi));
    let mut info = st_logical_rect(240.0, notes_y + 32.0, 616.0, 52.0, dpi);
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "启动时不联网，仅手动检查更新。安装包会校验大小与 SHA-256，只替换 quicklaunch.exe，\n不改动 state.json、icons/ 与配置；新版本启动握手失败会自动回滚旧版本。",
        &mut info,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );
}

unsafe fn st_draw_page_excluded(hdc: HDC, st: &SettingsState, sw: i32, dpi: u32) {
    let swl = sw as f32 / dpi_scale(dpi);
    st_section_label(hdc, dpi, "已排除内容", 224.0, 92.0);
    let mut sum = st_logical_rect(
        226.0,
        116.0,
        (swl - 226.0 - ST_CONTENT_PAD - 104.0).max(160.0),
        18.0,
        dpi,
    );
    st_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        "右键结果中的「排除」会列在这里；恢复后立即重新参与检索。",
        &mut sum,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    if !st.excluded.is_empty() {
        st_btn(hdc, dpi, st_excluded_restore_all_rect(sw, dpi), "全部恢复", 0);
    }
    if st.excluded.is_empty() {
        let mut er = st_logical_rect(
            224.0,
            232.0,
            (swl - 224.0 - ST_CONTENT_PAD).max(160.0),
            26.0,
            dpi,
        );
        st_text(
            hdc,
            FONT_LIST,
            COLOR_TEXT2,
            "暂无已排除内容",
            &mut er,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
        let mut hr = st_logical_rect(
            224.0,
            264.0,
            (swl - 224.0 - ST_CONTENT_PAD).max(160.0),
            22.0,
            dpi,
        );
        st_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT3,
            "在结果列表右键选择「排除」后会出现在这里，可随时恢复。",
            &mut hr,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
        return;
    }
    let row_w = (swl - 224.0 - ST_CONTENT_PAD).max(160.0);
    for (i, row) in st.excluded.iter().enumerate() {
        let rr = st_excluded_row_rect(sw, i, dpi);
        ui_stroke_round(hdc, rr, px(dpi, 10.0), BRUSH_CARD, PEN_CARD_BORDER);
        let text_right = rr.right - px(dpi, 92.0);
        let mut tr = st_rc(
            rr.left + px(dpi, 14.0),
            rr.top + px(dpi, 7.0),
            text_right,
            rr.top + px(dpi, 27.0),
        );
        st_text(
            hdc,
            FONT_LIST,
            COLOR_TEXT,
            &row.title,
            &mut tr,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let mut dr = st_rc(
            rr.left + px(dpi, 14.0),
            rr.top + px(dpi, 28.0),
            text_right,
            rr.bottom - px(dpi, 6.0),
        );
        st_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT3,
            &row.detail,
            &mut dr,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let _ = row_w;
        st_btn(hdc, dpi, st_excluded_restore_rect(sw, i, dpi), "恢复", 0);
    }
}

unsafe fn st_draw_current_page(hdc: HDC, st: &SettingsState, sw: i32, sh: i32, dpi: u32, scroll: i32) {
    let saved = SaveDC(hdc);
    let (vt, vb) = st_content_viewport(sh, dpi);
    IntersectClipRect(hdc, px(dpi, ST_SIDEBAR_W), vt, sw, vb);
    SetViewportOrgEx(hdc, 0, -scroll, ptr::null_mut());
    match st.page {
        0 => st_draw_page_general(hdc, st, sw, dpi),
        1 => st_draw_page_urls(hdc, st, sw, dpi),
        2 => st_draw_page_agent(hdc, st, sw, dpi),
        3 => st_draw_page_search(hdc, st, sw, dpi),
        4 => st_draw_page_update(hdc, st, sw, dpi),
        _ => st_draw_page_excluded(hdc, st, sw, dpi),
    }
    RestoreDC(hdc, saved);
}

fn post_update_event(hwnd_val: isize, req: u64, kind: UpdateEventKind) {
    let ptr = Box::into_raw(Box::new(UpdateEvent { req, kind }));
    let ok = unsafe { PostMessageW(hwnd_val as HWND, WM_APP_UPDATE, 1, ptr as isize) };
    if ok == 0 {
        // 窗口已销毁/消息投递失败：回收堆对象，避免泄漏。
        unsafe {
            drop(Box::from_raw(ptr));
        }
    }
}

fn apply_update_event(st: &mut SettingsState, ev: UpdateEvent) {
    match ev.kind {
        UpdateEventKind::CheckDone(Ok(out)) => {
            st.update = match out.info {
                Some(info) => UpdUi::Available { info },
                None => UpdUi::UpToDate {
                    latest: out.latest_version,
                },
            };
        }
        UpdateEventKind::CheckDone(Err(e)) => {
            st.update = UpdUi::Error {
                message: e,
                retry: UpdateRetry::Recheck,
            };
        }
        UpdateEventKind::Staged(Ok(info), _) => {
            st.update = UpdUi::Ready { info };
        }
        UpdateEventKind::Staged(Err(e), info) => {
            st.update = UpdUi::Error {
                message: e,
                retry: UpdateRetry::Download(info),
            };
        }
    }
    st.update_cancel = None;
    st.update_req = None;
}

/// 手动检查更新：后台线程拉清单，不占用 UI 线程。
unsafe fn settings_start_check_update(hwnd: HWND, st: &mut SettingsState) {
    if matches!(
        st.update,
        UpdUi::Checking | UpdUi::Downloading { .. } | UpdUi::Installing { .. }
    ) {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let req = next_update_req();
    st.update_cancel = Some(cancel.clone());
    st.update_req = Some(req);
    st.update = UpdUi::Checking;
    InvalidateRect(hwnd, ptr::null(), 0);
    let hwnd_val = hwnd as isize;
    std::thread::spawn(move || {
        let res = updater::check_for_update(&cancel);
        post_update_event(hwnd_val, req, UpdateEventKind::CheckDone(res));
    });
}

/// 后台下载更新包到暂存目录并校验；完成后切到 Ready，由用户确认后才重启替换。
unsafe fn settings_start_download_update(hwnd: HWND, st: &mut SettingsState, info: UpdateInfo) {
    if matches!(
        st.update,
        UpdUi::Checking
            | UpdUi::Downloading { .. }
            | UpdUi::Installing { .. }
            | UpdUi::Ready { .. }
    ) {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let req = next_update_req();
    st.update_cancel = Some(cancel.clone());
    st.update_req = Some(req);
    st.update = UpdUi::Downloading {
        info: info.clone(),
        done: 0,
        total: info.size,
    };
    InvalidateRect(hwnd, ptr::null(), 0);
    let hwnd_val = hwnd as isize;
    let app_dir = ql_data_dir();
    std::thread::spawn(move || {
        let info_for_event = info.clone();
        let res = updater::download_and_stage(&info, &app_dir, &cancel, &mut |done, total| {
            let total = if total > 0 { total } else { info.size };
            let done = done.min(total);
            unsafe {
                PostMessageW(
                    hwnd_val as HWND,
                    WM_APP_UPDATE_PROGRESS,
                    req as usize,
                    done as isize,
                );
            }
        });
        let kind = match res {
            Ok(_) => UpdateEventKind::Staged(Ok(info_for_event.clone()), info_for_event),
            Err(e) => UpdateEventKind::Staged(Err(e), info_for_event),
        };
        post_update_event(hwnd_val, req, kind);
    });
}

/// 用户确认安装：复制当前 exe 为隐藏助手并启动，随后退出当前进程让助手替换文件并重启。
unsafe fn settings_install_update(hwnd: HWND, st: &mut SettingsState) {
    let info = match st.update.clone() {
        UpdUi::Ready { info } => info,
        UpdUi::Error {
            retry: UpdateRetry::Install(info),
            ..
        } => info,
        _ => return,
    };
    let fail = |st: &mut SettingsState, msg: String, retry: UpdateRetry| {
        st.update = UpdUi::Error { message: msg, retry };
        st.update_cancel = None;
        st.update_req = None;
        InvalidateRect(hwnd, ptr::null(), 0);
    };
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            fail(
                st,
                format!("读取当前程序路径失败：{e}"),
                UpdateRetry::Install(info.clone()),
            );
            return;
        }
    };
    let Some(app_dir) = exe.parent().map(Path::to_path_buf) else {
        fail(
            st,
            "读取当前程序目录失败".to_string(),
            UpdateRetry::Install(info.clone()),
        );
        return;
    };
    let staged = updater::staged_exe_path(&app_dir);
    if !staged.is_file() {
        fail(
            st,
            "暂存的更新程序不存在，请重新下载".to_string(),
            UpdateRetry::Download(info.clone()),
        );
        return;
    }
    let pid = std::process::id();
    let token = updater::make_token(pid);
    let helper = match updater::prepare_apply_helper(&app_dir, pid) {
        Ok(p) => p,
        Err(e) => {
            fail(st, e, UpdateRetry::Install(info.clone()));
            return;
        }
    };
    if let Err(e) = updater::spawn_apply_helper(&helper, pid, &exe, &staged, &token) {
        fail(st, e, UpdateRetry::Install(info.clone()));
        return;
    }
    st.update = UpdUi::Installing { info };
    st.update_cancel = None;
    st.update_req = None;
    InvalidateRect(hwnd, ptr::null(), 0);
    UpdateWindow(hwnd);
    // 交给主窗口走正常销毁路径（销毁设置窗、移除托盘、退出消息循环）；
    // 助手等待本进程 PID 退出后再替换 exe 并启动新版。
    let main = (*st).main_hwnd;
    if !main.is_null() {
        PostMessageW(main, WM_APP_QUIT_FOR_UPDATE, 0, 0);
    } else {
        PostQuitMessage(0);
    }
}

/// FFI 边界：设置窗口过程 panic 不得穿过 extern "system" 边界，捕获后退回默认处理并重绘。
unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        settings_wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(_) => {
            InvalidateRect(hwnd, ptr::null(), 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe extern "system" fn settings_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !cs.is_null() {
                let st = (*cs).lpCreateParams as *mut SettingsState;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, st as isize);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_CLOSE => {
            settings_close_window(hwnd);
            0
        }
        WM_COMMAND => {
            let control_id = (wparam & 0xffff) as i32;
            let notify_code = (wparam >> 16) as u32;
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() {
                if control_id == SET_URL_LIST && notify_code == LBN_SELCHANGE as u32 {
                    let idx = SendMessageW((*st).l_urls, LB_GETCURSEL, 0, 0);
                    if idx >= 0 {
                        settings_url_fill(&mut *st, Some(idx as usize));
                    } else {
                        settings_url_fill(&mut *st, None);
                    }
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                let edit_id = matches!(control_id, 3011 | 3012 | 3021 | 3022 | 3023 | 3024)
                    || control_id == SET_EVERYTHING_PATH_EDIT
                    || control_id == SET_ARKE_PATH_EDIT;
                if edit_id && notify_code == EN_CHANGE {
                    defer_idle_trim(hwnd);
                    if !(*st).loading {
                        settings_mark_dirty(hwnd, &mut *st);
                    }
                    return 0;
                }
                if edit_id && notify_code == ST_EN_SETFOCUS {
                    (*st).focus_id = control_id;
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                if edit_id && notify_code == ST_EN_KILLFOCUS {
                    if (*st).focus_id == control_id {
                        (*st).focus_id = 0;
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() && (*st).opacity_drag && (*st).page == 0 {
                let x = (lparam & 0xFFFF) as i16 as i32;
                st_set_opacity_from_x(&mut *st, hwnd, x);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONUP => {
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() && (*st).opacity_drag {
                (*st).opacity_drag = false;
                ReleaseCapture();
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CAPTURECHANGED => {
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() {
                (*st).opacity_drag = false;
            }
            0
        }
        WM_LBUTTONDOWN => {
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if st.is_null() {
                return 0;
            }
            defer_idle_trim(hwnd);
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let dpi = (*st).dpi;
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let sw = rc.right;
            let sh = rc.bottom;
            let hit = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
            // 右上角 ×
            if hit(&st_close_rect(sw, dpi)) {
                settings_close_window(hwnd);
                return 0;
            }
            // 左侧导航
            for i in 0..SET_PAGE_COUNT {
                if hit(&st_nav_rect(i, dpi)) {
                    settings_switch_page(hwnd, &mut *st, i);
                    return 0;
                }
            }
            // 底栏 取消 / 保存（「关于与更新」「已排除」页隐藏底栏按钮，不响应点击）
            if (*st).page < 4 {
                if hit(&st_cancel_rect(sw, sh, dpi)) {
                    settings_close_window(hwnd);
                    return 0;
                }
                if hit(&st_save_rect(sw, sh, dpi)) {
                    settings_save(hwnd, &mut *st);
                    return 0;
                }
            }
            let (vt, vb) = st_content_viewport(sh, dpi);
            if x < px(dpi, ST_SIDEBAR_W) || y < vt || y >= vb {
                return 0;
            }
            let py = y + (*st).scroll;
            let hitp = |r: &RECT| x >= r.left && x < r.right && py >= r.top && py < r.bottom;
            match (*st).page {
                0 => {
                    for i in 0..4 {
                        if hitp(&st_mod_hit_rect(i, dpi)) {
                            (*st).mods[i] = !(*st).mods[i];
                            settings_mark_dirty(hwnd, &mut *st);
                            InvalidateRect(hwnd, ptr::null(), 0);
                            return 0;
                        }
                    }
                    if hitp(&st_key_field_rect(dpi)) {
                        SetFocus((*st).e_key);
                        return 0;
                    }
                    if hitp(&st_max_field_rect(dpi)) {
                        SetFocus((*st).e_max);
                        return 0;
                    }
                    if hitp(&st_glass_color_btn_rect(dpi)) {
                        settings_open_color_picker(hwnd, &mut *st);
                        return 0;
                    }
                    if hitp(&st_expand(st_glass_opacity_slider_rect(dpi), dpi, 0.0, 8.0)) {
                        (*st).opacity_drag = true;
                        SetCapture(hwnd);
                        st_set_opacity_from_x(&mut *st, hwnd, x);
                        return 0;
                    }
                    if hitp(&st_expand(st_autostart_switch_rect(dpi), dpi, 4.0, 9.0)) {
                        (*st).start_with_windows = !(*st).start_with_windows;
                        settings_mark_dirty(hwnd, &mut *st);
                    } else if hitp(&st_check_start_rect(dpi)) {
                        (*st).start_menu = !(*st).start_menu;
                        settings_mark_dirty(hwnd, &mut *st);
                    } else if hitp(&st_check_desktop_rect(dpi)) {
                        (*st).desktop = !(*st).desktop;
                        settings_mark_dirty(hwnd, &mut *st);
                    } else if hitp(&st_folder_add_rect(dpi)) {
                        settings_add_folder(hwnd, &mut *st);
                        return 0;
                    } else if hitp(&st_folder_remove_rect(dpi)) {
                        settings_remove_folder(hwnd, &mut *st);
                        return 0;
                    } else if hitp(&st_glass_none_rect(dpi)) {
                        (*st).glass = GlassMode::None;
                        apply_glass_mode(hwnd, GlassMode::None, 0);
                        let main = (*st).main_hwnd;
                        if !main.is_null() {
                            apply_glass_mode(main, GlassMode::None, 0);
                        }
                        settings_mark_dirty(hwnd, &mut *st);
                    } else if hitp(&st_glass_legacy_rect(dpi)) {
                        (*st).glass = GlassMode::LegacyAcrylic;
                        // 设置页自身保持实色；旧版亚克力即时预览只作用于启动器主窗口
                        apply_glass_mode(hwnd, GlassMode::None, 0);
                        let main = (*st).main_hwnd;
                        if !main.is_null() {
                            let tint = rgb_argb_with_alpha((*st).glass_rgb, (*st).glass_alpha);
                            apply_glass_mode(main, GlassMode::LegacyAcrylic, tint);
                        }
                        settings_mark_dirty(hwnd, &mut *st);
                    } else if hitp(&st_expand(st_details_switch_rect(dpi), dpi, 4.0, 9.0)) {
                        (*st).show_details = !(*st).show_details;
                        settings_mark_dirty(hwnd, &mut *st);
                    } else if hitp(&st_expand(st_preview_switch_rect(dpi), dpi, 4.0, 9.0)) {
                        (*st).show_preview = !(*st).show_preview;
                        settings_mark_dirty(hwnd, &mut *st);
                    }
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                1 => {
                    for which in 0..4 {
                        if hitp(&st_url_btn_rect(dpi, which)) {
                            settings_url_button(hwnd, &mut *st, which);
                            return 0;
                        }
                    }
                }
                2 => {
                    if hitp(&st_agent_switch_hit_rect(dpi)) {
                        (*st).agent_enabled = !(*st).agent_enabled;
                        settings_mark_dirty(hwnd, &mut *st);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    for which in 0..3 {
                        if hitp(&st_web_btn_rect(dpi, which)) {
                            match which {
                                0 => match open_web_dashboard() {
                                    Ok(()) => st_set_status(&mut *st, hwnd, "已打开本地管理网页", false),
                                    Err(e) => st_set_status(&mut *st, hwnd, &e, true),
                                },
                                1 => match write_mcp_config_file() {
                                    Ok(path) => {
                                        let ps = path.to_string_lossy().to_string();
                                        match launch(&ps, EntryKind::File) {
                                            Ok(()) => st_set_status(
                                                &mut *st,
                                                hwnd,
                                                &format!("已生成并打开 MCP 配置：{ps}"),
                                                false,
                                            ),
                                            Err(e) => st_set_status(
                                                &mut *st,
                                                hwnd,
                                                &format!("已生成 MCP 配置：{ps}（打开失败：{e}）"),
                                                true,
                                            ),
                                        }
                                    }
                                    Err(e) => st_set_status(&mut *st, hwnd, &e, true),
                                },
                                _ => {
                                    let dir = ql_data_dir();
                                    let _ = std::fs::create_dir_all(&dir);
                                    match launch(&dir.to_string_lossy(), EntryKind::File) {
                                        Ok(()) => st_set_status(
                                            &mut *st,
                                            hwnd,
                                            "已在资源管理器中打开数据目录",
                                            false,
                                        ),
                                        Err(e) => st_set_status(&mut *st, hwnd, &e, true),
                                    }
                                }
                            }
                            return 0;
                        }
                    }
                }
                3 => {
                    let mut changed = false;
                    for i in 0..3 {
                        if hitp(&st_backend_rect(dpi, i)) {
                            (*st).file_backend = match i {
                                0 => FileBackend::Auto,
                                1 => FileBackend::Everything,
                                _ => FileBackend::Arke,
                            };
                            changed = true;
                            break;
                        }
                    }
                    if !changed
                        && hitp(&st_expand(st_arke_autostart_switch_rect(dpi), dpi, 4.0, 9.0))
                    {
                        (*st).auto_start_arke = !(*st).auto_start_arke;
                        changed = true;
                    }
                    if !changed
                        && hitp(&st_expand(st_everything_autostart_switch_rect(dpi), dpi, 4.0, 9.0))
                    {
                        (*st).auto_start_everything = !(*st).auto_start_everything;
                        changed = true;
                    }
                    if !changed
                        && hitp(&st_expand(st_search_preview_switch_rect(dpi), dpi, 4.0, 9.0))
                    {
                        (*st).show_preview = !(*st).show_preview;
                        changed = true;
                    }
                    if !changed
                        && hitp(&st_expand(st_network_drives_switch_rect(dpi), dpi, 4.0, 9.0))
                    {
                        (*st).include_network_drives = !(*st).include_network_drives;
                        changed = true;
                    }
                    if !changed && hitp(&st_file_sort_rect(dpi)) {
                        (*st).file_sort = st_next_file_sort((*st).file_sort);
                        changed = true;
                    }
                    if changed {
                        settings_mark_dirty(hwnd, &mut *st);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                4 => {
                    let check_enabled = !matches!(
                        (*st).update,
                        UpdUi::Checking
                            | UpdUi::Downloading { .. }
                            | UpdUi::Ready { .. }
                            | UpdUi::Installing { .. }
                    );
                    if hitp(&st_update_check_rect(dpi)) {
                        if check_enabled {
                            settings_start_check_update(hwnd, &mut *st);
                        }
                        return 0;
                    }
                    if hitp(&st_update_manual_rect(dpi)) {
                        if !matches!((*st).update, UpdUi::Installing { .. }) {
                            match launch(updater::RELEASES_URL, EntryKind::Url) {
                                Ok(()) => st_set_status(
                                    &mut *st,
                                    hwnd,
                                    "已在浏览器打开手动下载页面",
                                    false,
                                ),
                                Err(e) => st_set_status(&mut *st, hwnd, &e, true),
                            }
                        }
                        return 0;
                    }
                    if hitp(&st_update_primary_rect(dpi)) {
                        match (*st).update.clone() {
                            UpdUi::Available { info } => {
                                settings_start_download_update(hwnd, &mut *st, info);
                            }
                            UpdUi::Ready { .. } => {
                                settings_install_update(hwnd, &mut *st);
                            }
                            UpdUi::Error { retry, .. } => match retry {
                                UpdateRetry::Download(info) => {
                                    settings_start_download_update(hwnd, &mut *st, info);
                                }
                                UpdateRetry::Install(_) => {
                                    settings_install_update(hwnd, &mut *st);
                                }
                                UpdateRetry::Recheck => {
                                    settings_start_check_update(hwnd, &mut *st);
                                }
                            },
                            _ => {}
                        }
                        return 0;
                    }
                }
                5 => {
                    if (*st).excluded.is_empty() {
                        return 0;
                    }
                    if hitp(&st_excluded_restore_all_rect(sw, dpi)) {
                        if persist_restore_all_excluded() {
                            (*st).excluded.clear();
                            st_set_status(&mut *st, hwnd, "已恢复全部排除内容", false);
                            settings_clamp_scroll(&mut *st, sh);
                        } else {
                            st_set_status(&mut *st, hwnd, "恢复失败：无法写入状态文件", true);
                        }
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    let mut restore_idx: Option<usize> = None;
                    for i in 0..(*st).excluded.len() {
                        if hitp(&st_excluded_restore_rect(sw, i, dpi)) {
                            restore_idx = Some(i);
                            break;
                        }
                    }
                    if let Some(i) = restore_idx {
                        let row = (&*st).excluded[i].clone();
                        if persist_restore_excluded(&row) {
                            (*st).excluded.remove(i);
                            let msg = format!("已恢复「{}」", row.title);
                            st_set_status(&mut *st, hwnd, &msg, false);
                            settings_clamp_scroll(&mut *st, sh);
                        } else {
                            st_set_status(&mut *st, hwnd, "恢复失败：无法写入状态文件", true);
                        }
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            SETTINGS_HWND = 0;
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() {
                // 未保存就关闭（取消/右上角 ×）：把预览过的窗口模糊效果与主题色回滚到已保存方案
                let stv = &mut *st;
                if let Some(c) = &stv.update_cancel {
                    c.store(true, Ordering::Relaxed);
                }
                stv.update_cancel = None;
                stv.update_req = None;
                let stv = &*st;
                let current_tint = tint_hex_from_rgb_alpha(stv.glass_rgb, stv.glass_alpha);
                if stv.glass != stv.saved_glass || current_tint != stv.saved_glass_tint {
                    apply_glass_mode(hwnd, GlassMode::None, 0);
                    let app = APP_PTR as *mut App;
                    if !app.is_null() && !stv.main_hwnd.is_null() && (*app).hwnd == stv.main_hwnd {
                        let saved_tint = parse_glass_tint(&stv.saved_glass_tint)
                            .or_else(|| parse_glass_tint(DEFAULT_GLASS_TINT))
                            .unwrap_or(0xE61C_1714);
                        apply_glass_mode(stv.main_hwnd, stv.saved_glass, saved_tint);
                    }
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(st));
            }
            frame_surface_release(&mut *ptr::addr_of_mut!(FRAME_SETTINGS));
            0
        }
        WM_NCHITTEST => {
            // 顶部栏可拖动；关闭按钮与内容区交给客户区处理
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            let dpi = if st.is_null() { 96 } else { (*st).dpi };
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = POINT { x: sx, y: sy };
            ScreenToClient(hwnd, &mut pt);
            let mut cr: RECT = zeroed();
            GetClientRect(hwnd, &mut cr);
            let close = st_close_rect(cr.right, dpi);
            let in_close = pt.x >= close.left
                && pt.x < close.right
                && pt.y >= close.top
                && pt.y < close.bottom;
            if pt.y < px(dpi, ST_TOPBAR_H) && !in_close {
                return HTCAPTION as LRESULT;
            }
            HTCLIENT as LRESULT
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            SetBkColor(hdc, COLOR_BTN);
            SetTextColor(hdc, COLOR_TEXT);
            BRUSH_BTN as LRESULT
        }
        WM_CTLCOLORLISTBOX => {
            let hdc = wparam as HDC;
            SetBkColor(hdc, COLOR_BTN);
            SetTextColor(hdc, COLOR_TEXT);
            BRUSH_BTN as LRESULT
        }
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as HDC;
            SetBkColor(hdc, COLOR_BG);
            SetTextColor(hdc, COLOR_TEXT);
            BRUSH_BG as LRESULT
        }
        WM_DRAWITEM => {
            let dis = &*(lparam as *const DRAWITEMSTRUCT);
            if dis.CtlID == SET_FOLDER_LIST as u32 || dis.CtlID == SET_URL_LIST as u32 {
                let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
                let dpi = if st.is_null() { 96 } else { (*st).dpi };
                let selected = (dis.itemState & ODS_SELECTED) != 0;
                FillRect(dis.hDC, &dis.rcItem, BRUSH_BTN as HBRUSH);
                if dis.itemID != u32::MAX {
                    let len = SendMessageW(dis.hwndItem, LB_GETTEXTLEN, dis.itemID as usize, 0);
                    if len >= 0 {
                        let mut buf = vec![0u16; (len + 1) as usize];
                        SendMessageW(
                            dis.hwndItem,
                            LB_GETTEXT,
                            dis.itemID as usize,
                            buf.as_mut_ptr() as isize,
                        );
                        let text = String::from_utf16_lossy(&buf[..len as usize]);
                        if dis.CtlID == SET_FOLDER_LIST as u32 {
                            let mut row = dis.rcItem;
                            row.left += px(dpi, 4.0);
                            row.right -= px(dpi, 4.0);
                            row.top += px(dpi, 2.0);
                            row.bottom -= px(dpi, 2.0);
                            if selected {
                                ui_stroke_round(
                                    dis.hDC,
                                    row,
                                    px(dpi, 8.0),
                                    BRUSH_SELECTED,
                                    PEN_SELECTED_BORDER,
                                );
                            }
                            let tile_sz = px(dpi, 16.0);
                            let tx = dis.rcItem.left + px(dpi, 12.0);
                            let ty = (dis.rcItem.top + dis.rcItem.bottom - tile_sz) / 2;
                            let tile = st_rc(tx, ty, tx + tile_sz, ty + tile_sz);
                            ui_stroke_round(
                                dis.hDC,
                                tile,
                                px(dpi, 5.0),
                                BRUSH_CARD,
                                PEN_CARD_BORDER,
                            );
                            let old_pen = SelectObject(dis.hDC, PEN_ICON as HGDIOBJ);
                            MoveToEx(dis.hDC, tx + px(dpi, 4.0), ty + px(dpi, 6.0), ptr::null_mut());
                            LineTo(dis.hDC, tx + px(dpi, 12.0), ty + px(dpi, 6.0));
                            MoveToEx(dis.hDC, tx + px(dpi, 4.0), ty + px(dpi, 10.0), ptr::null_mut());
                            LineTo(dis.hDC, tx + px(dpi, 10.0), ty + px(dpi, 10.0));
                            SelectObject(dis.hDC, old_pen);
                            let mut r = st_rc(
                                tx + tile_sz + px(dpi, 8.0),
                                dis.rcItem.top,
                                dis.rcItem.right - px(dpi, 8.0),
                                dis.rcItem.bottom,
                            );
                            st_text(
                                dis.hDC,
                                FONT_HINT,
                                if selected { COLOR_TEXT } else { COLOR_TEXT2 },
                                &text,
                                &mut r,
                                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
                            );
                        } else {
                            let (name, url) = text
                                .split_once("  —  ")
                                .map(|(n, u)| (n, u))
                                .unwrap_or((text.as_str(), ""));
                            let mut row = dis.rcItem;
                            row.left += px(dpi, 4.0);
                            row.right -= px(dpi, 4.0);
                            row.top += px(dpi, 3.0);
                            row.bottom -= px(dpi, 3.0);
                            if selected {
                                ui_stroke_round(
                                    dis.hDC,
                                    row,
                                    px(dpi, 10.0),
                                    BRUSH_SELECTED,
                                    PEN_SELECTED_BORDER,
                                );
                            }
                            let avatar_sz = px(dpi, 30.0);
                            let ax = dis.rcItem.left + px(dpi, 11.0);
                            let ay = (dis.rcItem.top + dis.rcItem.bottom - avatar_sz) / 2;
                            let avatar = st_rc(ax, ay, ax + avatar_sz, ay + avatar_sz);
                            ui_stroke_round(
                                dis.hDC,
                                avatar,
                                px(dpi, 9.0),
                                if selected { BRUSH_ACCENT_DIM } else { BRUSH_CARD },
                                if selected { PEN_SELECTED_BORDER } else { PEN_CARD_BORDER },
                            );
                            let initial = name
                                .trim()
                                .chars()
                                .next()
                                .unwrap_or('?')
                                .to_uppercase()
                                .to_string();
                            let mut ir = avatar;
                            st_text(
                                dis.hDC,
                                FONT_LIST,
                                COLOR_TEXT,
                                &initial,
                                &mut ir,
                                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                            );
                            let text_x = ax + avatar_sz + px(dpi, 10.0);
                            let mut nr = st_rc(
                                text_x,
                                dis.rcItem.top + px(dpi, 7.0),
                                dis.rcItem.right - px(dpi, 8.0),
                                dis.rcItem.top + px(dpi, 28.0),
                            );
                            st_text(
                                dis.hDC,
                                FONT_LIST,
                                if selected { COLOR_TEXT } else { COLOR_TEXT2 },
                                name,
                                &mut nr,
                                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
                            );
                            let mut ur = st_rc(
                                text_x,
                                dis.rcItem.top + px(dpi, 27.0),
                                dis.rcItem.right - px(dpi, 8.0),
                                dis.rcItem.bottom - px(dpi, 5.0),
                            );
                            st_text(
                                dis.hDC,
                                FONT_HINT,
                                COLOR_TEXT3,
                                url,
                                &mut ur,
                                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
                            );
                        }
                    }
                }
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_UPDATE => {
            let raw = lparam as *mut UpdateEvent;
            if raw.is_null() {
                return 0;
            }
            // 无论代际是否匹配都先接管并释放堆对象，避免旧事件泄漏。
            let ev = *Box::from_raw(raw);
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if st.is_null() || (*st).update_req != Some(ev.req) {
                return 0;
            }
            apply_update_event(&mut *st, ev);
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_APP_UPDATE_PROGRESS => {
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() && (*st).update_req == Some(wparam as u64) {
                if let UpdUi::Downloading { info, done, total } = &mut (*st).update {
                    let t = if *total > 0 { *total } else { info.size };
                    *total = t;
                    *done = (lparam.max(0) as u64).min(t);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc.is_null() {
                return 0;
            }
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if st.is_null() {
                EndPaint(hwnd, &ps);
                return 0;
            }
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let sw = rc.right;
            let sh = rc.bottom;
            let dpi = (*st).dpi;
            let rdpi = render_dpi_for(dpi);
            let rw = render_dim(sw, dpi, rdpi);
            let rh = render_dim(sh, dpi, rdpi);
            let settings_frame = ptr::addr_of_mut!(FRAME_SETTINGS);
            if let Some((frame_scope, frame_dc)) =
                FrameScope::enter(settings_frame, hdc, rw, rh)
            {
                let scroll = scale_coord((*st).scroll, dpi as i32, rdpi as i32);
                {
                    let _font_scope = PaintFontScope::enter();
                    st_draw_chrome(frame_dc, &*st, rw, rh, rdpi, scroll);
                    st_draw_current_page(frame_dc, &*st, rw, rh, rdpi, scroll);
                }
                let dirty = if ps.rcPaint.right > ps.rcPaint.left && ps.rcPaint.bottom > ps.rcPaint.top {
                    ps.rcPaint
                } else {
                    rc
                };
                frame_commit_scaled(settings_frame, hdc, &dirty, sw, sh, false);
                drop(frame_scope);
            } else {
                st_draw_chrome(hdc, &*st, sw, sh, dpi, (*st).scroll);
                st_draw_current_page(hdc, &*st, sw, sh, dpi, (*st).scroll);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TRIM {
                KillTimer(hwnd, TIMER_TRIM);
                trim_working_set();
            }
            0
        }
        WM_SIZE => {
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() {
                let mut rc: RECT = zeroed();
                GetClientRect(hwnd, &mut rc);
                settings_clamp_scroll(&mut *st, rc.bottom);
                settings_sync_controls(hwnd, &*st);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() {
                defer_idle_trim(hwnd);
                let delta = (((wparam >> 16) & 0xFFFF) as i16) as i32;
                if delta != 0 {
                    let step = px((*st).dpi, 56.0);
                    let target = (*st).scroll - (delta * step) / 120;
                    settings_scroll_to(hwnd, &mut *st, target);
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() {
                let new_dpi = ((wparam & 0xFFFF) as u32).max(96);
                (*st).dpi = new_dpi;
                let mut r: RECT = if lparam != 0 {
                    *(lparam as *const RECT)
                } else {
                    let mut rr: RECT = zeroed();
                    GetWindowRect(hwnd, &mut rr);
                    rr
                };
                // 保持逻辑尺寸 900×656，并按系统建议位置放置（多屏拖动时不跑出工作区）。
                let w = px(new_dpi, ST_LOGICAL_W);
                let h = px(new_dpi, ST_LOGICAL_H);
                if r.right - r.left <= 0 || lparam == 0 {
                    r = st_rc(r.left, r.top, r.left + w, r.top + h);
                }
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE,
                );
                settings_clamp_scroll(&mut *st, r.bottom - r.top);
                settings_reflow_controls(hwnd, &*st);
                InvalidateRect(hwnd, ptr::null(), 1);
            }
            0
        }
        WM_KEYDOWN => {
            let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if !st.is_null() {
                defer_idle_trim(hwnd);
                if wparam == VK_ESCAPE as usize {
                    settings_close_window(hwnd);
                    return 0;
                }
                if wparam == VK_RETURN as usize {
                    settings_save(hwnd, &mut *st);
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn layout_window(hwnd: HWND, app: &App) {
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let dpi = app.dpi;
    let l = MainLayout::compute(app, rc.right - rc.left, rc.bottom - rc.top, dpi);
    if !app.edit.is_null() {
        MoveWindow(app.edit, l.edit.left, l.edit.top, l.edit.right - l.edit.left, l.edit.bottom - l.edit.top, 1);
    }
    if !app.placeholder.is_null() {
        MoveWindow(
            app.placeholder,
            l.placeholder.left,
            l.placeholder.top,
            l.placeholder.right - l.placeholder.left,
            l.placeholder.bottom - l.placeholder.top,
            1,
        );
    }
    // 结果列表、标题栏、预览卡片与页脚全部由主窗口 WM_PAINT 自绘，没有其他子窗口。
}

// ======================= 主窗口绘制层：共享图元 / 顶栏 / 列表标题 / 预览卡片 / 底栏 =======================

#[inline]
fn blend_function_alpha() -> BLENDFUNCTION {
    BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    }
}

/// 32 位 DIB 逐像素处理：把 GDI 灰度文字掩码转成预乘 alpha 位图。
/// 在超采样画布上逐像素取覆盖率，令 alpha = 掩码值，颜色按覆盖率预乘（RGB <= alpha）；
/// 缩回真实窗口像素后由面积平均得到更平滑的灰度文字，透明窗上可直接 source-over 合成。
unsafe fn ui_alpha_text<F: FnOnce(HDC)>(
    hdc: HDC,
    color: u32,
    bounds: RECT,
    draw_mask: F,
) -> bool {
    if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return false;
    }
    let blend = blend_function_alpha();
    let params = BP_PAINTPARAMS {
        cbSize: std::mem::size_of::<BP_PAINTPARAMS>() as u32,
        dwFlags: BPPF_ERASE | BPPF_NOCLIP,
        prcExclude: ptr::null(),
        pBlendFunction: &blend as *const BLENDFUNCTION,
    };
    let target_hdc = if FRAME_CURRENT.is_null() { hdc } else { FRAME_TARGET_HDC };
    let mut mem: HDC = ptr::null_mut();
    let hpb = BeginBufferedPaint(target_hdc, &bounds, BPBF_TOPDOWNDIB, &params, &mut mem);
    if hpb == 0 || mem.is_null() {
        return false;
    }
    BufferedPaintClear(hpb, ptr::null());
    {
        let _raw_gdi = AlphaPaintScope::enter(false);
        draw_mask(mem);
    }

    let mut pixels: *mut RGBQUAD = ptr::null_mut();
    let mut stride: i32 = 0;
    let bits_ok = GetBufferedPaintBits(hpb, &mut pixels, &mut stride) >= 0 && !pixels.is_null();
    if bits_ok {
        let w = (bounds.right - bounds.left) as usize;
        let h = (bounds.bottom - bounds.top) as usize;
        let r = (color & 0xff) as u32;
        let g = ((color >> 8) & 0xff) as u32;
        let b = ((color >> 16) & 0xff) as u32;
        for y in 0..h {
            let row = pixels.add(y * stride.max(0) as usize);
            for x in 0..w {
                let px = &mut *row.add(x);
                let cr = px.rgbRed as u32;
                let cg = px.rgbGreen as u32;
                let cb = px.rgbBlue as u32;
                let a = cr.max(cg).max(cb);
                if a == 0 {
                    px.rgbBlue = 0;
                    px.rgbGreen = 0;
                    px.rgbRed = 0;
                    px.rgbReserved = 0;
                    continue;
                }
                // 预乘颜色：文字色 × 对应子像素覆盖率（四舍五入）
                px.rgbBlue = ((b * cb + 127) / 255) as u8;
                px.rgbGreen = ((g * cg + 127) / 255) as u8;
                px.rgbRed = ((r * cr + 127) / 255) as u8;
                px.rgbReserved = a as u8;
            }
        }
    }
    if !FRAME_CURRENT.is_null() {
        let ok = bits_ok && frame_blend_premul(bounds, pixels, stride);
        let _ = EndBufferedPaint(hpb, 0);
        ok
    } else {
        bits_ok && EndBufferedPaint(hpb, 1) >= 0
    }
}

/// 不透明图层：先在透明 32 位缓冲里用普通 GDI 画完整内容，再按圆角矩形/已绘制像素设置 alpha=255。
/// 适合卡片、按钮、标签、图标底座等本身就是不透明的内容——内部文字仍走原来的 GDI 抗锯齿路径。
unsafe fn ui_opaque_layer<F: FnOnce(HDC)>(hdc: HDC, bounds: RECT, radius: i32, draw: F) {
    if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return;
    }
    if !ALPHA_PAINT_ACTIVE.load(Ordering::SeqCst) {
        draw(hdc);
        return;
    }
    let blend = blend_function_alpha();
    let params = BP_PAINTPARAMS {
        cbSize: std::mem::size_of::<BP_PAINTPARAMS>() as u32,
        dwFlags: BPPF_ERASE | BPPF_NOCLIP,
        prcExclude: ptr::null(),
        pBlendFunction: &blend as *const BLENDFUNCTION,
    };
    let target_hdc = if FRAME_CURRENT.is_null() { hdc } else { FRAME_TARGET_HDC };
    let mut mem: HDC = ptr::null_mut();
    let hpb = BeginBufferedPaint(target_hdc, &bounds, BPBF_TOPDOWNDIB, &params, &mut mem);
    if hpb == 0 || mem.is_null() {
        draw(hdc);
        return;
    }
    BufferedPaintClear(hpb, ptr::null());
    {
        let _raw_gdi = AlphaPaintScope::enter(false);
        draw(mem);
    }

    let mut pixels: *mut RGBQUAD = ptr::null_mut();
    let mut stride: i32 = 0;
    let bits_ok = GetBufferedPaintBits(hpb, &mut pixels, &mut stride) >= 0 && !pixels.is_null();
    if bits_ok {
        let w = bounds.right - bounds.left;
        let h = bounds.bottom - bounds.top;
        // 只把实际绘制过的像素写为不透明。此前用 CreateRoundRectRgn + PtInRegion
        // 补齐“区域内有、RoundRect 未画到”的边界像素，这些像素 RGB 仍是 0（纯黑），
        // 写成 alpha=255 后就在圆角处留下黑色缺口/毛刺。现在圆角本身由区域填充精确绘制，
        // 未绘制像素保持透明，交给超采样缩回时自然抗锯齿。
        let _ = (w, h);
        for y in 0..h as usize {
            let row = pixels.add(y * stride.max(0) as usize);
            for x in 0..w as usize {
                let px = &mut *row.add(x);
                let touched = (px.rgbBlue | px.rgbGreen | px.rgbRed) != 0;
                if touched {
                    px.rgbReserved = 255;
                } else {
                    px.rgbBlue = 0;
                    px.rgbGreen = 0;
                    px.rgbRed = 0;
                    px.rgbReserved = 0;
                }
            }
        }
    }
    if !FRAME_CURRENT.is_null() {
        let _ = frame_blend_premul(bounds, pixels, stride);
        let _ = EndBufferedPaint(hpb, 0);
    } else {
        let _ = EndBufferedPaint(hpb, 1);
    }
}

/// 透明背景上的任意不透明图形（分隔线、放大镜、箭头等）：按已绘制的非黑像素写 alpha=255。
unsafe fn ui_opaque_mask_layer<F: FnOnce(HDC)>(hdc: HDC, bounds: RECT, draw: F) {
    if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return;
    }
    if !ALPHA_PAINT_ACTIVE.load(Ordering::SeqCst) {
        draw(hdc);
        return;
    }
    let blend = blend_function_alpha();
    let params = BP_PAINTPARAMS {
        cbSize: std::mem::size_of::<BP_PAINTPARAMS>() as u32,
        dwFlags: BPPF_ERASE | BPPF_NOCLIP,
        prcExclude: ptr::null(),
        pBlendFunction: &blend as *const BLENDFUNCTION,
    };
    let target_hdc = if FRAME_CURRENT.is_null() { hdc } else { FRAME_TARGET_HDC };
    let mut mem: HDC = ptr::null_mut();
    let hpb = BeginBufferedPaint(target_hdc, &bounds, BPBF_TOPDOWNDIB, &params, &mut mem);
    if hpb == 0 || mem.is_null() {
        draw(hdc);
        return;
    }
    BufferedPaintClear(hpb, ptr::null());
    {
        let _raw_gdi = AlphaPaintScope::enter(false);
        draw(mem);
    }

    let mut pixels: *mut RGBQUAD = ptr::null_mut();
    let mut stride: i32 = 0;
    let bits_ok = GetBufferedPaintBits(hpb, &mut pixels, &mut stride) >= 0 && !pixels.is_null();
    if bits_ok {
        let w = (bounds.right - bounds.left) as usize;
        let h = (bounds.bottom - bounds.top) as usize;
        for y in 0..h {
            let row = pixels.add(y * stride.max(0) as usize);
            for x in 0..w {
                let px = &mut *row.add(x);
                if (px.rgbBlue | px.rgbGreen | px.rgbRed) != 0 {
                    px.rgbReserved = 255;
                } else {
                    px.rgbReserved = 0;
                }
            }
        }
    }
    if !FRAME_CURRENT.is_null() {
        if bits_ok {
            let _ = frame_blend_premul(bounds, pixels, stride);
        }
        let _ = EndBufferedPaint(hpb, 0);
    } else {
        let _ = EndBufferedPaint(hpb, 1);
    }
}

unsafe fn ui_fill_rect(hdc: HDC, rc: RECT, brush: isize) {
    if rc.right <= rc.left || rc.bottom <= rc.top || brush == 0 {
        return;
    }
    if !ALPHA_PAINT_ACTIVE.load(Ordering::SeqCst) {
        FillRect(hdc, &rc, brush as HBRUSH);
        return;
    }
    ui_opaque_layer(hdc, rc, 0, |mem| {
        FillRect(mem, &rc, brush as HBRUSH);
    });
}

unsafe fn ui_round_rect_direct(hdc: HDC, rc: RECT, radius: i32, brush: isize, pen: isize) {
    if rc.right <= rc.left || rc.bottom <= rc.top || brush == 0 {
        return;
    }
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let d = (radius * 2).min(w).min(h).max(1);
    // 用区域填充替代 GDI RoundRect：RoundRect 的填充/描边与 CreateRoundRectRgn 在
    // 1px 边界上存在栅格化差异，叠到透明层会留下黑角或粗细不均的描边。
    // 这里用同一个圆角区域填底，再用向内缩进描边宽度的内区域填面色，
    // 填充与描边共享同一几何边界；超采样缩回后边缘自然平滑。
    let rgn = CreateRoundRectRgn(rc.left, rc.top, rc.right, rc.bottom, d, d);
    if rgn.is_null() {
        return;
    }
    if pen != 0 {
        let mut lp: LOGPEN = zeroed();
        let got = GetObjectW(
            pen as HGDIOBJ,
            std::mem::size_of::<LOGPEN>() as i32,
            &mut lp as *mut LOGPEN as *mut std::ffi::c_void,
        );
        if got != 0 {
            let bw = lp.lopnWidth.x.max(1);
            let hb = CreateSolidBrush(lp.lopnColor);
            if !hb.is_null() {
                FillRgn(hdc, rgn, hb);
                let inner = CreateRoundRectRgn(
                    rc.left + bw,
                    rc.top + bw,
                    rc.right - bw,
                    rc.bottom - bw,
                    (d - bw * 2).max(1),
                    (d - bw * 2).max(1),
                );
                if !inner.is_null() {
                    FillRgn(hdc, inner, brush as HBRUSH);
                    DeleteObject(inner as HGDIOBJ);
                }
                DeleteObject(hb as HGDIOBJ);
            } else {
                FillRgn(hdc, rgn, brush as HBRUSH);
            }
        } else {
            FillRgn(hdc, rgn, brush as HBRUSH);
        }
    } else {
        FillRgn(hdc, rgn, brush as HBRUSH);
    }
    DeleteObject(rgn as HGDIOBJ);
}

/// 圆角矩形填充（不描边）。
unsafe fn ui_fill_round(hdc: HDC, rc: RECT, radius: i32, brush: isize) {
    if rc.right <= rc.left || rc.bottom <= rc.top || brush == 0 {
        return;
    }
    if !ALPHA_PAINT_ACTIVE.load(Ordering::SeqCst) {
        ui_round_rect_direct(hdc, rc, radius, brush, 0);
        return;
    }
    ui_opaque_layer(hdc, rc, radius, |mem| {
        ui_round_rect_direct(mem, rc, radius, brush, 0);
    });
}

/// 圆角矩形填充 + 描边（pen 为 0 时退化为纯填充）。
unsafe fn ui_stroke_round(hdc: HDC, rc: RECT, radius: i32, brush: isize, pen: isize) {
    if rc.right <= rc.left || rc.bottom <= rc.top || brush == 0 {
        return;
    }
    if !ALPHA_PAINT_ACTIVE.load(Ordering::SeqCst) {
        ui_round_rect_direct(hdc, rc, radius, brush, pen);
        return;
    }
    ui_opaque_layer(hdc, rc, radius, |mem| {
        ui_round_rect_direct(mem, rc, radius, brush, pen);
    });
}

unsafe fn ui_text(hdc: HDC, font: isize, color: u32, text: &str, rc: RECT, flags: u32) {
    if rc.right <= rc.left || rc.bottom <= rc.top {
        return;
    }
    let wt = wide(text);
    if ALPHA_PAINT_ACTIVE.load(Ordering::SeqCst) {
        let _ = ui_alpha_text(hdc, color, rc, |mem| {
            let mut r = rc;
            SelectObject(mem, font as HGDIOBJ);
            SetTextColor(mem, 0x00FFFFFF);
            SetBkMode(mem, TRANSPARENT as i32);
            DrawTextW(mem, wt.as_ptr(), -1, &mut r, flags);
        });
        return;
    }
    let mut r = rc;
    SelectObject(hdc, font as HGDIOBJ);
    SetTextColor(hdc, color);
    // 文本绘制入口统一显式设置透明背景：BeginPaint 新 HDC 默认是 OPAQUE + 白底，
    // 局部重绘不经过顶栏时如果依赖前一次绘制遗留状态，会在浅灰文字后画出白块。
    SetBkMode(hdc, TRANSPARENT as i32);
    DrawTextW(hdc, wt.as_ptr(), -1, &mut r, flags);
}

/// 多行文本统一入口：自动换行 + 整行裁剪（不显示半截最后一行）。
unsafe fn ui_text_wrapped(
    hdc: HDC,
    font: isize,
    color: u32,
    text: &str,
    rc: RECT,
) {
    ui_text(
        hdc,
        font,
        color,
        text,
        rc,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX,
    );
}

unsafe fn ui_measure_text(hdc: HDC, text: &str) -> i32 {
    let wt = wide(text);
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    DrawTextW(hdc, wt.as_ptr(), -1, &mut rc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    (rc.right - rc.left).max(0)
}

/// 预览卡片里的通用文件图标：圆角底座 + 文档轮廓 + 两行文本线。
unsafe fn paint_file_preview_tile(hdc: HDC, tile: RECT, dpi: u32) {
    ui_stroke_round(hdc, tile, px(dpi, 11.0), BRUSH_ICON_TILE, PEN_CARD_BORDER);
    let doc_w = px(dpi, 14.0);
    let doc_h = px(dpi, 18.0);
    let left = (tile.left + tile.right - doc_w) / 2;
    let top = (tile.top + tile.bottom - doc_h) / 2;
    let doc = RECT { left, top, right: left + doc_w, bottom: top + doc_h };
    ui_stroke_round(hdc, doc, px(dpi, 3.0), BRUSH_FIELD, PEN_ICON);
    let old_pen = SelectObject(hdc, PEN_ICON as HGDIOBJ);
    let lx0 = left + px(dpi, 3.0);
    let lx1 = left + doc_w - px(dpi, 3.0);
    let y1 = top + px(dpi, 7.0);
    let y2 = top + px(dpi, 11.0);
    MoveToEx(hdc, lx0, y1, ptr::null_mut());
    LineTo(hdc, lx1, y1);
    MoveToEx(hdc, lx0, y2, ptr::null_mut());
    LineTo(hdc, lx1, y2);
    SelectObject(hdc, old_pen);
}

unsafe fn paint_icon_tile(hdc: HDC, tile: RECT, icon: isize, dpi: u32, icon_logical: f32) {
    let radius = px(dpi, 10.0);
    if !ALPHA_PAINT_ACTIVE.load(Ordering::SeqCst) {
        ui_round_rect_direct(hdc, tile, radius, BRUSH_ICON_TILE, PEN_CARD_BORDER);
        if icon != 0 {
            let sz = px(dpi, icon_logical).max(1);
            let x = (tile.left + tile.right - sz) / 2;
            let y = (tile.top + tile.bottom - sz) / 2;
            DrawIconEx(hdc, x, y, icon as HICON, sz, sz, 0, ptr::null_mut(), DI_NORMAL);
        }
        return;
    }
    // 底座本身不透明：把底座与图标一起画进缓冲，整块按圆角轮廓写成 alpha=255，
    // 避免 DrawIconEx 直接写透明窗口时丢失 alpha 或破坏圆角。
    ui_opaque_layer(hdc, tile, radius, |mem| {
        ui_round_rect_direct(mem, tile, radius, BRUSH_ICON_TILE, PEN_CARD_BORDER);
        if icon != 0 {
            let sz = px(dpi, icon_logical).max(1);
            let x = (tile.left + tile.right - sz) / 2;
            let y = (tile.top + tile.bottom - sz) / 2;
            DrawIconEx(mem, x, y, icon as HICON, sz, sz, 0, ptr::null_mut(), DI_NORMAL);
        }
    });
}

/// 把主窗口一帧内容画到给定 DC（离屏面或回退的窗口 DC）。
unsafe fn paint_main_client(hdc: HDC, a: &App, w: i32, h: i32, dpi: u32, dirty: &RECT) {
    let l = MainLayout::compute(a, w, h, dpi);
    if rect_overlaps(dirty, &l.topbar) {
        paint_topbar(hdc, a, w, h, dpi, &l);
    }
    if rect_overlaps(dirty, &l.list_meta) {
        paint_list_meta(hdc, a, dpi, &l);
    }
    if rect_overlaps(dirty, &l.list) {
        paint_results_list(hdc, a, w, h, dpi, &l);
    }
    if let Some(pr) = l.preview {
        let hit = RECT {
            left: l.splitter.left,
            top: px(dpi, TOPBAR_H),
            right: w,
            bottom: l.footer.top,
        };
        if rect_overlaps(dirty, &hit) && pr.right > pr.left {
            paint_preview_panel(hdc, a, w, h, dpi, &l);
        }
    }
    if rect_overlaps(dirty, &l.footer) {
        paint_footer(hdc, a, w, h, dpi, &l);
    }
}

/// 顶栏：底部细分隔线、搜索图标与分段模式切换（应用与网址 / 本地文件）。
unsafe fn paint_topbar(hdc: HDC, app: &App, w: i32, h: i32, dpi: u32, l: &MainLayout) {
    let div = RECT { left: 0, top: l.header_divider_y, right: w, bottom: l.header_divider_y + 1 };
    ui_fill_rect(hdc, div, BRUSH_DIVIDER);

    // 搜索图标：圆 + 手柄
    let cx = (l.search_icon.left + l.search_icon.right) / 2;
    let cy = (l.search_icon.top + l.search_icon.bottom) / 2;
    let rr = px(dpi, 6.5).max(4);
    let icon_bounds = RECT {
        left: cx - rr - px(dpi, 2.0),
        top: cy - rr - px(dpi, 2.0),
        right: cx + (rr * 16 / 10) + px(dpi, 3.0),
        bottom: cy + (rr * 16 / 10) + px(dpi, 3.0),
    };
    ui_opaque_mask_layer(hdc, icon_bounds, |mem| {
        let old_pen = SelectObject(mem, PEN_ICON as HGDIOBJ);
        let old_brush = SelectObject(mem, GetStockObject(5) as HGDIOBJ); // NULL_BRUSH
        Ellipse(mem, cx - rr, cy - rr, cx + rr, cy + rr);
        MoveToEx(mem, cx + (rr * 7 / 10), cy + (rr * 7 / 10), ptr::null_mut());
        LineTo(mem, cx + (rr * 16 / 10), cy + (rr * 16 / 10));
        SelectObject(mem, old_brush);
        SelectObject(mem, old_pen);
    });

    // 分段模式切换：整个控件背景不透明（BRUSH_FIELD），作为一层合成，内部文字保持普通 GDI 绘制。
    let files = app.search_mode == SearchMode::Files;
    let active = if files { l.mode_files } else { l.mode_normal };
    let center_flags = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
    let radius_outer = px(dpi, 11.0);
    let radius_inner = px(dpi, 8.0);
    ui_opaque_layer(hdc, l.mode_switch, radius_outer, |mem| {
        SetBkMode(mem, TRANSPARENT as i32);
        ui_round_rect_direct(mem, l.mode_switch, radius_outer, BRUSH_FIELD, PEN_CARD_BORDER);
        ui_round_rect_direct(mem, active, radius_inner, BRUSH_SEG_ACTIVE, PEN_CARD_BORDER);
        ui_text(
            mem,
            if files { FONT_LIST } else { FONT_TITLE },
            if files { COLOR_TEXT3 } else { COLOR_TEXT },
            "应用与网址",
            l.mode_normal,
            center_flags,
        );
        ui_text(
            mem,
            if files { FONT_TITLE } else { FONT_LIST },
            if files { COLOR_TEXT } else { COLOR_TEXT3 },
            "本地文件",
            l.mode_files,
            center_flags,
        );
    });
}

/// 列表标题栏右侧的文件排序按钮（仅本地文件模式显示）。
fn file_sort_button_rect(l: &MainLayout, dpi: u32) -> RECT {
    let r = l.list_meta;
    let w = px(dpi, 128.0).min((r.right - r.left).max(px(dpi, 60.0)));
    let h = px(dpi, 26.0).min((r.bottom - r.top).max(px(dpi, 18.0)));
    let cy = (r.top + r.bottom) / 2;
    RECT {
        left: r.right - w,
        top: cy - h / 2,
        right: r.right,
        bottom: cy - h / 2 + h,
    }
}

/// 列表上方的小标题：来源/数量（本地文件模式同时显示当前检索后端与排序选择）。
unsafe fn paint_list_meta(hdc: HDC, app: &App, dpi: u32, l: &MainLayout) {
    // 未输入关键词时内容区保持空白：不显示小标题、来源与数量。
    if edit_query(app.edit).trim().is_empty() {
        return;
    }
    let n = app.results.len();
    // 结果管线会按 max_results 截断；达到上限时这里不能把截断后的数量说成“全部结果”。
    let count_text = if n == 0 {
        String::new()
    } else if app.max_results > 0 && n >= app.max_results {
        format!("显示前 {n} 项")
    } else {
        format!("{n} 项")
    };
    let label = if app.search_mode == SearchMode::Files {
        let backend = match app.file_backend {
            FileBackend::Arke => "Arke 索引",
            FileBackend::Everything => "Everything 索引",
            FileBackend::Auto => "自动索引",
        };
        if n == 0 {
            format!("本地文件  ·  {backend}")
        } else {
            format!("本地文件  ·  {backend}  ·  {count_text}")
        }
    } else if n == 0 {
        "应用与网址".to_string()
    } else {
        format!("应用与网址  ·  {count_text}")
    };
    let r = l.list_meta;
    let cy = (r.top + r.bottom) / 2;
    let dot = px(dpi, 6.0).max(3);
    let dot_rc = RECT {
        left: r.left + px(dpi, 2.0),
        top: cy - dot / 2,
        right: r.left + px(dpi, 2.0) + dot,
        bottom: cy - dot / 2 + dot,
    };
    let dot_bounds = RECT {
        left: dot_rc.left - 1,
        top: dot_rc.top - 1,
        right: dot_rc.right + 1,
        bottom: dot_rc.bottom + 1,
    };
    ui_opaque_mask_layer(hdc, dot_bounds, |mem| {
        let old_brush = SelectObject(mem, BRUSH_ACCENT as HGDIOBJ);
        let old_pen = SelectObject(mem, GetStockObject(8) as HGDIOBJ);
        Ellipse(mem, dot_rc.left, dot_rc.top, dot_rc.right, dot_rc.bottom);
        SelectObject(mem, old_pen);
        SelectObject(mem, old_brush);
    });
    let files_mode = app.search_mode == SearchMode::Files;
    let sort_rc = if files_mode {
        Some(file_sort_button_rect(l, dpi))
    } else {
        None
    };
    let text_rc = RECT {
        left: dot_rc.right + px(dpi, 8.0),
        top: r.top,
        right: sort_rc
            .map(|sr| sr.left - px(dpi, 8.0))
            .unwrap_or(r.right)
            .max(dot_rc.right + px(dpi, 8.0)),
        bottom: r.bottom,
    };
    ui_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT2,
        &label,
        text_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    if let Some(sr) = sort_rc {
        let radius = px(dpi, 8.0);
        let sort_text = format!("排序：{}", file_sort_label(app.file_sort));
        let text_rc = RECT {
            left: sr.left + px(dpi, 4.0),
            top: sr.top,
            right: (sr.right - px(dpi, 18.0)).max(sr.left + px(dpi, 4.0)),
            bottom: sr.bottom,
        };
        // 排序按钮本身是不透明底色块：整块作为一层绘制，内部的文字与箭头走普通 GDI。
        ui_opaque_layer(hdc, sr, radius, |mem| {
            ui_round_rect_direct(mem, sr, radius, BRUSH_FIELD, PEN_CARD_BORDER);
            ui_text(
                mem,
                FONT_HINT,
                COLOR_TEXT2,
                &sort_text,
                text_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            // 自绘向下小箭头，避免 ▾ 在部分中文字体里缺字显示成圆点。
            let ax = sr.right - px(dpi, 12.0);
            let ay = (sr.top + sr.bottom) / 2;
            let half = px(dpi, 4.0).max(3);
            let dh = px(dpi, 2.0).max(2);
            let old_pen = SelectObject(mem, PEN_ICON as HGDIOBJ);
            MoveToEx(mem, ax - half, ay - dh, ptr::null_mut());
            LineTo(mem, ax, ay + dh);
            LineTo(mem, ax + half, ay - dh);
            SelectObject(mem, old_pen);
        });
    }
}

/// 右侧面板「详情」区块：小号弱化标题 + 自动换行的正文。
unsafe fn paint_detail_block(
    hdc: HDC,
    dpi: u32,
    left: i32,
    right: i32,
    bottom: i32,
    y: &mut i32,
    label: &str,
    value: &str,
) {
    if *y >= bottom || right <= left {
        return;
    }
    ui_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        label,
        RECT { left, top: *y, right, bottom: *y + px(dpi, 18.0) },
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    *y += px(dpi, 20.0);
    if *y >= bottom {
        return;
    }
    SelectObject(hdc, FONT_LIST as HGDIOBJ);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, COLOR_TEXT);
    let vw = wide(value);
    let mut measure = RECT { left, top: *y, right, bottom: 0 };
    DrawTextW(
        hdc,
        vw.as_ptr(),
        -1,
        &mut measure,
        DT_WORDBREAK | DT_EDITCONTROL | DT_LEFT | DT_NOPREFIX | DT_CALCRECT,
    );
    let th = (measure.bottom - measure.top).max(px(dpi, 16.0));
    let draw_bottom = (*y + th).min(bottom);
    let draw_rc = RECT { left, top: *y, right, bottom: draw_bottom };
    ui_text_wrapped(hdc, FONT_LIST, COLOR_TEXT, value, draw_rc);
    *y = draw_bottom + px(dpi, 12.0);
}

unsafe fn paint_normal_item_details(hdc: HDC, app: &App, content_rc: RECT, dpi: u32) {
    let Some(idx) = selected_result_index(app) else {
        ui_text_wrapped(
            hdc,
            FONT_HINT,
            COLOR_TEXT3,
            "输入关键词开始搜索；按 Tab 切换应用与本地文件",
            content_rc,
        );
        return;
    };
    let Some(scored) = app.results.get(idx) else {
        return;
    };
    let item = &scored.item;
    let target = item.fact.target.trim();
    let tags = if item.annotation.tags.is_empty() {
        "未设置".to_string()
    } else {
        item.annotation.tags.join(" · ")
    };
    let note = item
        .annotation
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("未设置");
    let mut state_parts: Vec<String> = Vec::new();
    if item.annotation.pinned {
        state_parts.push("置顶".to_string());
    }
    if item.annotation.hidden {
        state_parts.push("隐藏".to_string());
    }
    let left = content_rc.left;
    let right = content_rc.right;
    let bottom = content_rc.bottom;
    let mut y = content_rc.top;
    paint_detail_block(
        hdc,
        dpi,
        left,
        right,
        bottom,
        &mut y,
        "启动目标",
        if target.is_empty() { "（空）" } else { target },
    );
    paint_detail_block(hdc, dpi, left, right, bottom, &mut y, "标签", &tags);
    paint_detail_block(hdc, dpi, left, right, bottom, &mut y, "备注", note);
    if let Some(group) = item
        .annotation
        .group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        paint_detail_block(hdc, dpi, left, right, bottom, &mut y, "分组", group);
    }
    if !state_parts.is_empty() {
        paint_detail_block(
            hdc,
            dpi,
            left,
            right,
            bottom,
            &mut y,
            "状态",
            &state_parts.join(" · "),
        );
    }
}

/// 预览区底部操作按钮：打开、复制；本地文件另有「在文件夹中显示」。
unsafe fn paint_preview_buttons(
    hdc: HDC,
    app: &App,
    l: &MainLayout,
    dpi: u32,
    files_mode: bool,
) {
    if !files_mode && selected_result_index(app).is_none() {
        return;
    }
    let Some(btns) = l.preview_buttons(dpi, files_mode) else { return };
    SetBkMode(hdc, TRANSPARENT as i32);
    ui_fill_round(hdc, btns.open, px(dpi, 9.0), BRUSH_ACCENT_BTN);
    ui_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT,
        "打开",
        btns.open,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    ui_stroke_round(hdc, btns.copy, px(dpi, 9.0), BRUSH_FIELD, PEN_CARD_BORDER);
    let copied = app
        .copy_feedback_until
        .map(|t| t.elapsed().as_millis() < COPY_FEEDBACK_MS as u128)
        .unwrap_or(false);
    ui_text(
        hdc,
        FONT_HINT,
        if copied { COLOR_ACCENT } else { COLOR_TEXT2 },
        if copied { "已复制" } else { "复制" },
        btns.copy,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    if let Some(sec) = btns.reveal {
        ui_stroke_round(hdc, sec, px(dpi, 9.0), BRUSH_FIELD, PEN_CARD_BORDER);
        ui_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT2,
            "在文件夹中显示",
            sec,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }
}

/// 自绘右侧卡片：应用/网址显示详情，本地文件显示预览（标题、元信息、标签、文本/图片/提示）。
/// 卡片本体不透明：整张卡片（含内部文字/图片/按钮）在同一个 32 位缓冲里用普通 GDI 绘制，
/// 最后整块按圆角卡片轮廓写成 alpha=255 再合成到窗口，避免内部每个元素单独 alpha 合成的开销。
unsafe fn paint_preview_panel(hdc: HDC, app: &App, w: i32, h: i32, dpi: u32, l: &MainLayout) {
    let Some(r) = l.preview else { return };
    // 未输入关键词时右侧预览卡（含分界线与拖动把手）整体不显示，内容区留白。
    if edit_query(app.edit).trim().is_empty() {
        return;
    }

    // 列表与预览卡片之间的分界线（可拖动把手），位于卡片外、直接叠在磨砂背景上
    let split_x = (l.splitter.left + l.splitter.right) / 2;
    let split_line = RECT { left: split_x, top: r.top, right: split_x + 1, bottom: r.bottom };
    ui_fill_rect(
        hdc,
        split_line,
        if PANEL_DRAGGING { BRUSH_ACCENT } else { BRUSH_DIVIDER },
    );
    let grip_w = px(dpi, 4.0).max(2);
    let grip_h = px(dpi, 40.0);
    let grip_cy = (r.top + r.bottom) / 2;
    let grip = RECT {
        left: split_x - grip_w / 2,
        top: grip_cy - grip_h / 2,
        right: split_x - grip_w / 2 + grip_w,
        bottom: grip_cy - grip_h / 2 + grip_h,
    };
    ui_fill_round(
        hdc,
        grip,
        grip_w / 2,
        if PANEL_DRAGGING { BRUSH_ACCENT } else { BRUSH_CHIP },
    );

    let card_radius = px(dpi, 14.0);
    ui_opaque_layer(hdc, r, card_radius, |mem| {
        ui_round_rect_direct(mem, r, card_radius, BRUSH_CARD, PEN_CARD_BORDER);
        paint_preview_card_content(mem, app, w, h, dpi, l, r);
    });
}

unsafe fn paint_preview_card_content(
    hdc: HDC,
    app: &App,
    _w: i32,
    _h: i32,
    dpi: u32,
    l: &MainLayout,
    r: RECT,
) {
    SetBkMode(hdc, TRANSPARENT as i32);
    let files_mode = app.search_mode == SearchMode::Files;
    let empty_state = if files_mode {
        app.results.is_empty()
    } else {
        selected_result_index(app).is_none()
    };
    if empty_state {
        // 未输入关键词时左右内容区都保持空白，只保留外框与搜索栏。
        if edit_query(app.edit).trim().is_empty() {
            return;
        }
        // 空态直接给轻量引导，不复用“详情/预览”卡片，避免出现空标签、Q 图标和假详情标题。
        let pad = px(dpi, 24.0);
        let inner = RECT {
            left: r.left + pad,
            top: r.top + pad,
            right: r.right - pad,
            bottom: r.bottom - pad,
        };
        let title = if files_mode {
            "输入关键词搜索本地文件"
        } else {
            "输入关键词搜索应用与网址"
        };
        let hint = if files_mode {
            "支持文件名、扩展名与中文拼音首字母；按 Tab 切回应用与网址"
        } else {
            "按 Tab 切换到本地文件搜索"
        };
        let title_h = px(dpi, 28.0);
        let title_rc = RECT {
            left: inner.left,
            top: inner.top + px(dpi, 24.0),
            right: inner.right,
            bottom: inner.top + px(dpi, 24.0) + title_h,
        };
        ui_text(
            hdc,
            FONT_PANEL,
            COLOR_TEXT2,
            title,
            title_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let hint_rc = RECT {
            left: inner.left,
            top: title_rc.bottom + px(dpi, 10.0),
            right: inner.right,
            bottom: (title_rc.bottom + px(dpi, 10.0) + px(dpi, 70.0)).min(inner.bottom),
        };
        if hint_rc.bottom > hint_rc.top {
            ui_text_wrapped(hdc, FONT_HINT, COLOR_TEXT3, hint, hint_rc);
        }
        return;
    }
    let mut chip_label = String::new();
    let (title_text, meta_text) = if files_mode {
        let title = if app.preview_title.is_empty() {
            "预览".to_string()
        } else {
            app.preview_title.clone()
        };
        let ext = Path::new(&app.preview_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_uppercase())
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "文件".to_string());
        chip_label = ext;
        (title, app.preview_meta.clone())
    } else if let Some(item) = selected_result_index(app)
        .and_then(|i| app.results.get(i))
        .map(|s| &s.item)
    {
        let kind = match item.fact.kind {
            EntryKind::Program => "应用",
            EntryKind::Url => "网址",
            EntryKind::File => "本地文件",
        };
        let source = match item.fact.source.trim() {
            "" => "",
            "shortcut" => "快捷方式",
            "url" => "",
            other => other,
        };
        chip_label = kind.to_string();
        let meta = if source.is_empty() {
            kind.to_string()
        } else {
            format!("{kind}  ·  {source}")
        };
        (item.display_name().to_string(), meta)
    } else {
        chip_label = "详情".to_string();
        ("详情".to_string(), String::new())
    };

    let pad = px(dpi, 16.0);
    let tile_sz = px(dpi, 40.0);
    let tile = RECT {
        left: r.left + pad,
        top: r.top + pad,
        right: r.left + pad + tile_sz,
        bottom: r.top + pad + tile_sz,
    };
    if files_mode {
        paint_file_preview_tile(hdc, tile, dpi);
    } else {
        let mut icon = selected_result_index(app)
            .and_then(|i| app.icons.get(i))
            .and_then(|o| o.as_ref())
            .map(|o| o.raw())
            .unwrap_or(0);
        if icon == 0 {
            icon = app.app_icon.as_ref().map(|o| o.raw()).unwrap_or(0);
        }
        paint_icon_tile(hdc, tile, icon, dpi, 24.0);
    }

    let title_left = tile.right + px(dpi, 12.0);
    let title_rc = RECT {
        left: title_left,
        top: r.top + pad,
        right: r.right - pad,
        bottom: r.top + pad + px(dpi, 24.0),
    };
    ui_text(
        hdc,
        FONT_PANEL,
        COLOR_TEXT,
        &title_text,
        title_rc,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    let meta_rc = RECT {
        left: title_left,
        top: title_rc.bottom,
        right: r.right - pad,
        bottom: title_rc.bottom + px(dpi, 20.0),
    };
    ui_text(
        hdc,
        FONT_HINT,
        COLOR_TEXT3,
        &meta_text,
        meta_rc,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    // 标签胶囊
    let chip_top = tile.bottom + px(dpi, 10.0);
    let chip_h = px(dpi, 22.0);
    let mut chip_x = r.left + pad;
    if !chip_label.is_empty() {
        let tw = ui_measure_text(hdc, &chip_label);
        let cw = (tw + px(dpi, 16.0)).max(px(dpi, 40.0));
        let chip = RECT {
            left: chip_x,
            top: chip_top,
            right: chip_x + cw,
            bottom: chip_top + chip_h,
        };
        ui_stroke_round(hdc, chip, px(dpi, 6.0), BRUSH_ACCENT_DIM, PEN_SELECTED_BORDER);
        ui_text(
            hdc,
            FONT_HINT,
            COLOR_ACCENT,
            &chip_label,
            chip,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        chip_x = chip.right + px(dpi, 6.0);
    }
    if files_mode {
        let sec_label = "只读预览";
        let tw = ui_measure_text(hdc, sec_label);
        let cw = (tw + px(dpi, 16.0)).max(px(dpi, 40.0));
        let chip = RECT {
            left: chip_x,
            top: chip_top,
            right: chip_x + cw,
            bottom: chip_top + chip_h,
        };
        ui_stroke_round(hdc, chip, px(dpi, 6.0), BRUSH_CHIP, PEN_CARD_BORDER);
        ui_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT3,
            sec_label,
            chip,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    let body_top = chip_top + chip_h + px(dpi, 14.0);
    let actions_reserve = if files_mode {
        px(dpi, 98.0)
    } else {
        px(dpi, 60.0)
    };
    let body_bottom = (r.bottom - actions_reserve).max(body_top + px(dpi, 40.0));
    let body_rc = RECT {
        left: r.left + pad,
        top: body_top,
        right: r.right - pad,
        bottom: body_bottom,
    };
    if body_rc.bottom <= body_rc.top || body_rc.right <= body_rc.left {
        return;
    }

    if !files_mode {
        paint_normal_item_details(hdc, app, body_rc, dpi);
        paint_preview_buttons(hdc, app, l, dpi, false);
        return;
    }

    let stage_round = px(dpi, 10.0);
    let inner_pad = px(dpi, 10.0);
    match &app.preview_content {
        PreviewContent::None | PreviewContent::Loading => {
            ui_stroke_round(hdc, body_rc, stage_round, BRUSH_STAGE, PEN_CARD_BORDER);
            let msg = if matches!(app.preview_content, PreviewContent::Loading) {
                "正在加载预览…"
            } else {
                "选中文件后在这里显示预览"
            };
            ui_text(
                hdc,
                FONT_HINT,
                COLOR_TEXT3,
                msg,
                RECT {
                    left: body_rc.left + inner_pad,
                    top: body_rc.top + inner_pad,
                    right: body_rc.right - inner_pad,
                    bottom: body_rc.bottom - inner_pad,
                },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        PreviewContent::Info(info) => {
            ui_stroke_round(hdc, body_rc, stage_round, BRUSH_STAGE, PEN_CARD_BORDER);
            ui_text_wrapped(
                hdc,
                FONT_HINT,
                COLOR_TEXT2,
                info,
                RECT {
                    left: body_rc.left + inner_pad,
                    top: body_rc.top + inner_pad,
                    right: body_rc.right - inner_pad,
                    bottom: body_rc.bottom - inner_pad,
                },
            );
        }
        PreviewContent::Text(text) => {
            ui_stroke_round(hdc, body_rc, stage_round, BRUSH_STAGE, PEN_CARD_BORDER);
            ui_text_wrapped(
                hdc,
                FONT_LIST,
                COLOR_TEXT2,
                text,
                RECT {
                    left: body_rc.left + inner_pad,
                    top: body_rc.top + inner_pad,
                    right: body_rc.right - inner_pad,
                    bottom: body_rc.bottom - inner_pad,
                },
            );
        }
        PreviewContent::Image { hbmp, w: iw, h: ih } => {
            let avail_h = (body_rc.bottom - body_rc.top).max(1);
            let want_stage_h = px(dpi, 184.0).min((avail_h - px(dpi, 56.0)).max(px(dpi, 90.0)));
            let stage = RECT {
                left: body_rc.left,
                top: body_rc.top,
                right: body_rc.right,
                bottom: body_rc.top + want_stage_h,
            };
            ui_stroke_round(hdc, stage, stage_round, BRUSH_STAGE, PEN_CARD_BORDER);
            let bmp = hbmp.raw();
            if bmp != 0 && *iw > 0 && *ih > 0 {
                let cw = (stage.right - stage.left - inner_pad * 2).max(1);
                let ch = (stage.bottom - stage.top - inner_pad * 2).max(1);
                let scale = (cw as f32 / *iw as f32).min(ch as f32 / *ih as f32).min(1.0);
                let dw = ((*iw as f32 * scale).round() as i32).max(1);
                let dh = ((*ih as f32 * scale).round() as i32).max(1);
                let dx = stage.left + (stage.right - stage.left - dw) / 2;
                let dy = stage.top + (stage.bottom - stage.top - dh) / 2;
                let mem = OwnedMemDc::from_raw(CreateCompatibleDC(hdc));
                if !mem.is_null() {
                    let old = SelectObject(mem.raw(), bmp as HGDIOBJ);
                    StretchBlt(hdc, dx, dy, dw, dh, mem.raw(), 0, 0, *iw, *ih, SRCCOPY);
                    SelectObject(mem.raw(), old);
                }
            }
            // 图片下方：路径与信息两行（空间足够才显示，避免小窗口挤压）
            let details_top = stage.bottom + px(dpi, 12.0);
            if body_rc.bottom - details_top >= px(dpi, 44.0) {
                let row_h = px(dpi, 22.0);
                let label_w = px(dpi, 44.0);
                let mut y = details_top;
                if !app.preview_path.is_empty() {
                    let row = RECT { left: body_rc.left, top: y, right: body_rc.right, bottom: y + row_h };
                    ui_text(
                        hdc,
                        FONT_HINT,
                        COLOR_TEXT3,
                        "位置",
                        RECT { left: row.left, top: row.top, right: row.left + label_w, bottom: row.bottom },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    ui_text(
                        hdc,
                        FONT_HINT,
                        COLOR_TEXT2,
                        &app.preview_path,
                        RECT { left: row.left + label_w, top: row.top, right: row.right, bottom: row.bottom },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_PATH_ELLIPSIS,
                    );
                    y += row_h;
                }
                if !app.preview_meta.is_empty() && y + row_h <= body_rc.bottom {
                    ui_text(
                        hdc,
                        FONT_HINT,
                        COLOR_TEXT3,
                        "信息",
                        RECT { left: body_rc.left, top: y, right: body_rc.left + label_w, bottom: y + row_h },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    ui_text(
                        hdc,
                        FONT_HINT,
                        COLOR_TEXT2,
                        &app.preview_meta,
                        RECT { left: body_rc.left + label_w, top: y, right: body_rc.right, bottom: y + row_h },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                    );
                }
            }
        }
    }
    paint_preview_buttons(hdc, app, l, dpi, true);
}

/// 底栏：细分隔线 + 键帽式快捷键提示 + 右侧「设置 / 锁定」胶囊按钮。
unsafe fn paint_footer(hdc: HDC, app: &App, w: i32, h: i32, dpi: u32, l: &MainLayout) {
    let line = RECT { left: 0, top: l.footer.top, right: w, bottom: l.footer.top + 1 };
    ui_fill_rect(hdc, line, BRUSH_DIVIDER);
    SetBkMode(hdc, TRANSPARENT as i32);
    SelectObject(hdc, FONT_HINT as HGDIOBJ);

    let cy = (l.footer.top + l.footer.bottom) / 2;
    let key_h = px(dpi, 22.0);
    let key_radius = px(dpi, 5.0);
    let mut x = px(dpi, 16.0);
    let right_limit = l.settings_btn.left - px(dpi, 12.0);
    let groups: &[(&[&str], &str)] = &[
        (&["↑", "↓"], "选择"),
        (&["Enter"], "打开"),
        (&["Tab"], "切换"),
        (&["Ctrl+D"], "面板"),
        (&["Esc"], "关闭"),
    ];
    for (keys, label) in groups {
        let mut group_w = 0;
        for k in keys.iter() {
            group_w += (ui_measure_text(hdc, k) + px(dpi, 12.0)).max(px(dpi, 22.0)) + px(dpi, 3.0);
        }
        group_w += px(dpi, 2.0) + ui_measure_text(hdc, label) + px(dpi, 4.0);
        if x + group_w > right_limit {
            break;
        }
        for k in keys.iter() {
            let kw = (ui_measure_text(hdc, k) + px(dpi, 12.0)).max(px(dpi, 22.0));
            let rc = RECT { left: x, top: cy - key_h / 2, right: x + kw, bottom: cy - key_h / 2 + key_h };
            // 键帽背景不透明：键帽和文字作为一层合成
            ui_opaque_layer(hdc, rc, key_radius, |mem| {
                ui_round_rect_direct(mem, rc, key_radius, BRUSH_KEYCAP, PEN_CARD_BORDER);
                ui_text(
                    mem,
                    FONT_HINT,
                    COLOR_TEXT2,
                    k,
                    rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            });
            x = rc.right + px(dpi, 3.0);
        }
        x += px(dpi, 2.0);
        let lw = ui_measure_text(hdc, label);
        let lr = RECT { left: x, top: cy - key_h / 2, right: x + lw + px(dpi, 4.0), bottom: cy - key_h / 2 + key_h };
        ui_text(
            hdc,
            FONT_HINT,
            COLOR_TEXT3,
            label,
            lr,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        x = lr.right + px(dpi, 14.0);
    }

    let btn_radius = px(dpi, 9.0);
    ui_opaque_layer(hdc, l.settings_btn, btn_radius, |mem| {
        ui_round_rect_direct(mem, l.settings_btn, btn_radius, BRUSH_FIELD, PEN_CARD_BORDER);
        ui_text(
            mem,
            FONT_HINT,
            COLOR_TEXT2,
            "设置",
            l.settings_btn,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    });
    let pinned = app.pinned;
    ui_opaque_layer(hdc, l.lock_btn, btn_radius, |mem| {
        ui_round_rect_direct(
            mem,
            l.lock_btn,
            btn_radius,
            if pinned { BRUSH_LOCK_BG } else { BRUSH_FIELD },
            PEN_CARD_BORDER,
        );
        ui_text(
            mem,
            FONT_HINT,
            if pinned { COLOR_LOCK_ON } else { COLOR_TEXT2 },
            if pinned { "已锁定" } else { "锁定" },
            l.lock_btn,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    });
}

/// MCP / 设置窗口修改 state.json 后，从统一状态仓库重载并热应用。
/// 解析/读取失败时保留当前内存状态，不拿空数据覆盖界面。
unsafe fn reload_from_disk(hwnd: HWND, app: &mut App) {
    let Ok(AppState {
        config: cfg,
        catalog,
        ..
    }) = Repository::from_data_dir().load()
    else {
        return;
    };
    app.catalog = catalog;
    app.catalog.warm_search_index();
    app.max_results = clamp_max_results(cfg.search.max_results);
    app.file_backend = cfg.search.file_backend;
    app.file_sort = cfg.search.file_sort;
    app.everything_path = cfg.search.everything_path.clone();
    app.arke_path = cfg.search.arke_path.clone();
    app.auto_start_arke = cfg.search.auto_start_arke;
    app.auto_start_everything = cfg.search.auto_start_everything;
    app.include_network_drives = cfg.search.include_network_drives;
    app.excluded_paths = cfg.search.excluded_paths.clone();
    app.file_autostart_attempted = false;
    app.file_retry_left = 0;
    KillTimer(hwnd, TIMER_FILE_RETRY);

    // 重新注册热键；被占用则回退低层键盘钩子
    UnregisterHotKey(hwnd, HOTKEY_ID);
    uninstall_keyboard_hook();
    if register_hotkey(hwnd, &cfg.hotkey.modifiers, &cfg.hotkey.key).is_err() {
        let _ = install_keyboard_hook(&cfg.hotkey.modifiers, &cfg.hotkey.key);
    }

    // 清理网址图标内存缓存；缺图标的行由列表绘制时按需拉取，不在重载时全量预取
    app.icon_store.remove_url_icons();
    app.icons = vec![None; app.results.len()];
    // 配置变化（含 MCP/外部工具改写）同步详情行开关与窗口模糊效果，并按新行高重新布局
    app.show_details = cfg.ui.show_details;
    app.preview_enabled = cfg.ui.show_preview;
    app.glass = cfg.appearance.glass;
    apply_glass_mode(hwnd, cfg.appearance.glass, cfg.appearance.glass_tint_argb());
    refresh_list(app);
    layout_window(hwnd, &*app);
    InvalidateRect(hwnd, ptr::null(), 1);
}

fn rect_overlaps(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

/// 自绘虚拟结果列表：只绘制当前可见行，文本/详情/目录全部取 populating 时缓存的宽字符串，
/// 图标只读后台线程填好的缓存；绘制过程零 Shell 调用、零临时字符串分配。
unsafe fn ui_text_wide(hdc: HDC, font: isize, color: u32, text: &[u16], rc: RECT, flags: u32) {
    if rc.right <= rc.left || rc.bottom <= rc.top || text.is_empty() {
        return;
    }
    if ALPHA_PAINT_ACTIVE.load(Ordering::SeqCst) {
        let _ = ui_alpha_text(hdc, color, rc, |mem| {
            let mut r = rc;
            SelectObject(mem, font as HGDIOBJ);
            SetTextColor(mem, 0x00FFFFFF);
            SetBkMode(mem, TRANSPARENT as i32);
            DrawTextW(mem, text.as_ptr(), -1, &mut r, flags);
        });
        return;
    }
    let mut r = rc;
    SelectObject(hdc, font as HGDIOBJ);
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT as i32);
    DrawTextW(hdc, text.as_ptr(), -1, &mut r, flags);
}

unsafe fn paint_results_list(hdc: HDC, app: &App, w: i32, h: i32, dpi: u32, l: &MainLayout) {
    let r = l.list;
    let rw = r.right - r.left;
    let rh = r.bottom - r.top;
    if rw <= 0 || rh <= 0 {
        return;
    }
    let saved = SaveDC(hdc);
    if saved == 0 {
        return;
    }
    IntersectClipRect(hdc, r.left, r.top, r.right, r.bottom);
    SetBkMode(hdc, TRANSPARENT as i32);

    if app.results.is_empty() || app.list_rows.is_empty() {
        if !app.empty_hint_text.is_empty() {
            let bw = (rw - px(dpi, 32.0)).clamp(px(dpi, 160.0), px(dpi, 360.0));
            let bh = px(dpi, 100.0).min((rh - px(dpi, 12.0)).max(px(dpi, 56.0)));
            let cy = r.top + (rh - bh) / 2;
            let box_rc = RECT {
                left: r.left + (rw - bw) / 2,
                top: cy,
                right: r.left + (rw - bw) / 2 + bw,
                bottom: cy + bh,
            };
            let radius = px(dpi, 12.0);
            let text_rc = RECT {
                left: box_rc.left + px(dpi, 12.0),
                top: box_rc.top,
                right: box_rc.right - px(dpi, 12.0),
                bottom: box_rc.bottom,
            };
            // 空态提示框本身不透明：边框、底色与文字一起作为一层合成
            ui_opaque_layer(hdc, box_rc, radius, |mem| {
                ui_round_rect_direct(mem, box_rc, radius, BRUSH_FIELD, PEN_CARD_BORDER);
                ui_text(
                    mem,
                    FONT_HINT,
                    COLOR_TEXT3,
                    &app.empty_hint_text,
                    text_rc,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            });
        }
        RestoreDC(hdc, saved);
        return;
    }

    let row_h = list_row_height(dpi, app.show_details).max(1);
    let visible = (((rh / row_h).max(1)) as usize).max(1);
    let count = app.results.len();
    let top = app.top_index.min(count.saturating_sub(visible));
    let end = (top + visible).min(count);
    let selected_index = app.selected_index.min(count - 1);
    let dimmed = !app.prev_empty || app.ime_composing;
    let detailed = app.show_details;
    let tile_sz = if detailed { px(dpi, 36.0) } else { px(dpi, 28.0) };
    let icon_sz = if detailed { 20.0 } else { 16.0 };
    // 内容超出可视区时右侧会绘制细滚动条：提前给滚动条留出独立通道，
    // 避免滚动条滑块盖住选中行/文字的右边缘与圆角。
    let scrollbar_gutter = if count > visible { px(dpi, 10.0) } else { 0 };

    for idx in top..end {
        let row_top = r.top + ((idx - top) as i32) * row_h;
        let selected = idx == selected_index;
        if selected {
            let card = RECT {
                left: r.left + px(dpi, 2.0),
                top: row_top + px(dpi, 3.0),
                right: r.right - px(dpi, 2.0) - scrollbar_gutter,
                bottom: row_top + row_h - px(dpi, 3.0),
            };
            ui_stroke_round(hdc, card, px(dpi, 10.0), BRUSH_SELECTED, PEN_SELECTED_BORDER);
            let ind_h = px(dpi, 26.0).min(card.bottom - card.top - px(dpi, 16.0)).max(px(dpi, 10.0));
            let ind = RECT {
                left: card.left + px(dpi, 4.0),
                top: (card.top + card.bottom - ind_h) / 2,
                right: card.left + px(dpi, 7.0),
                bottom: (card.top + card.bottom - ind_h) / 2 + ind_h,
            };
            ui_fill_round(hdc, ind, px(dpi, 1.5), BRUSH_ACCENT);
        }
        let Some(view) = app.list_rows.get(idx) else {
            continue;
        };
        let mut ic = app
            .icons
            .get(idx)
            .and_then(|o| o.as_ref())
            .map(|o| o.raw())
            .unwrap_or(0);
        if ic == 0 {
            ic = app.app_icon.as_ref().map(|o| o.raw()).unwrap_or(0);
        }
        let tile_top = row_top + (row_h - tile_sz) / 2;
        let tile = RECT {
            left: r.left + px(dpi, 12.0),
            top: tile_top,
            right: r.left + px(dpi, 12.0) + tile_sz,
            bottom: tile_top + tile_sz,
        };
        paint_icon_tile(hdc, tile, ic, dpi, icon_sz);

        let title_color = if selected {
            if dimmed { COLOR_TEXT_SELECTED_DIM } else { COLOR_TEXT }
        } else if dimmed {
            COLOR_TEXT_DIM
        } else {
            COLOR_TEXT
        };
        let detail_color = if selected {
            if dimmed { COLOR_HINT_DIM } else { COLOR_TEXT_SELECTED_DIM }
        } else if dimmed {
            COLOR_HINT_DIM
        } else {
            COLOR_HINT
        };
        let text_left = tile.right + px(dpi, 12.0);
        let text_right = r.right - px(dpi, 14.0) - scrollbar_gutter;
        if detailed {
            // 详情模式：第一行名称（半粗），第二行弱化显示目标路径/网址 + 标签 + 备注
            let title_rc = RECT {
                left: text_left,
                top: row_top + px(dpi, 8.0),
                right: text_right,
                bottom: row_top + px(dpi, 31.0),
            };
            ui_text_wide(
                hdc,
                FONT_TITLE,
                title_color,
                &view.title,
                title_rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            if !view.detail.is_empty() {
                let detail_rc = RECT {
                    left: text_left,
                    top: row_top + px(dpi, 30.0),
                    right: text_right,
                    bottom: row_top + row_h - px(dpi, 6.0),
                };
                let detail_flags = if view.is_file {
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_PATH_ELLIPSIS
                } else {
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS
                };
                ui_text_wide(
                    hdc,
                    FONT_HINT,
                    detail_color,
                    &view.detail,
                    detail_rc,
                    detail_flags,
                );
            }
        } else if view.is_file {
            // 紧凑模式本地文件：左侧文件名，右侧弱化显示所在目录
            let avail_w = (text_right - text_left).max(1);
            let mid = text_left + ((avail_w * 55 / 100).max(px(dpi, 60.0)));
            let name_rc = RECT {
                left: text_left,
                top: row_top,
                right: mid,
                bottom: row_top + row_h,
            };
            ui_text_wide(
                hdc,
                FONT_LIST,
                title_color,
                &view.title,
                name_rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            if !view.dir.is_empty() && text_right - mid > px(dpi, 24.0) {
                let dir_rc = RECT {
                    left: mid + px(dpi, 8.0),
                    top: row_top,
                    right: text_right,
                    bottom: row_top + row_h,
                };
                ui_text_wide(
                    hdc,
                    FONT_HINT,
                    detail_color,
                    &view.dir,
                    dir_rc,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_PATH_ELLIPSIS,
                );
            }
        } else {
            let title_rc = RECT {
                left: text_left,
                top: row_top,
                right: text_right,
                bottom: row_top + row_h,
            };
            ui_text_wide(
                hdc,
                FONT_LIST,
                title_color,
                &view.title,
                title_rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
    }
    // 自定义细滚动条：内容超过一屏时显示当前视口位置，滚动时明确可见。
    if count > visible {
        let max_top = count - visible;
        let track_w = px(dpi, 4.0).max(2);
        let track_x = r.right - px(dpi, 8.0);
        let track_top = r.top + px(dpi, 10.0);
        let track_bottom = r.bottom - px(dpi, 10.0);
        let track_h = (track_bottom - track_top).max(1);
        let thumb_h = ((track_h as i64 * visible as i64 / count as i64) as i32)
            .max(px(dpi, 24.0))
            .min(track_h);
        let thumb_y = track_top
            + (((track_h - thumb_h) as i64 * top as i64 / max_top.max(1) as i64) as i32);
        let thumb = RECT {
            left: track_x,
            top: thumb_y,
            right: track_x + track_w,
            bottom: thumb_y + thumb_h,
        };
        ui_fill_round(hdc, thumb, track_w / 2, BRUSH_BTN);
    }
    RestoreDC(hdc, saved);
}

/// FFI 边界：主窗口过程 panic 不得穿过 extern "system" 边界；捕获后保证窗口继续存活并按需重绘。
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(r) => r,
        Err(_) => {
            InvalidateRect(hwnd, ptr::null(), 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe extern "system" fn wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Explorer 重启后任务栏会广播 TaskbarCreated，重新添加托盘图标
    if TASKBAR_CREATED_MSG != 0 && msg == TASKBAR_CREATED_MSG {
        let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if !app.is_null() {
            (*app).tray_added = false;
            tray_add(hwnd, &mut *app);
        }
        return 0;
    }
    match msg {
        WM_COPYDATA => {
            // Everything 异步回投的 LISTW 结果（仅接受当前挂起查询的回复号）
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() && lparam != 0 {
                let cds = &*(lparam as *const COPYDATASTRUCT);
                if (*app).file_expected != 0 && cds.dwData as u32 == (*app).file_expected {
                    handle_everything_reply(&mut *app, cds);
                    return 1;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ERASEBKGND => 1,
        WM_CREATE => {
            let cs = lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            let app = (*cs).lpCreateParams as *mut App;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
            APP_PTR = app as isize;

            let dpi = GetDpiForWindow(hwnd);
            (*app).dpi = if dpi == 0 { 96 } else { dpi };

            // 所有常驻 GDI 资源由 App.theme 统一持有，WM_DESTROY 后随 App 析构释放。
            (*app).theme = Some(UiTheme::new((*app).dpi));

            let edit_style = WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32;
            let edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                edit_style,
                0,
                0,
                100,
                30,
                hwnd,
                EDIT_ID as i32 as *mut std::ffi::c_void,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            // 搜索框占位提示：透明背景 STATIC 叠在编辑框上方，独立窗口绘制，
            // 不受 EDIT 局部重绘/光标/输入法裁剪影响；点击命中测试返回 HTTRANSPARENT 穿透给编辑框。
            let placeholder = CreateWindowExW(
                WS_EX_TRANSPARENT,
                wide("STATIC").as_ptr(),
                wide("搜索应用、网址…").as_ptr(),
                (WS_CHILD | WS_VISIBLE | SS_CENTERIMAGE | SS_NOPREFIX) as u32,
                0,
                0,
                100,
                34,
                hwnd,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );

            SendMessageW(edit, WM_SETFONT, FONT_SEARCH as WPARAM, 1);
            SendMessageW(placeholder, WM_SETFONT, FONT_SEARCH as WPARAM, 1);

            (*app).edit = edit;
            (*app).placeholder = placeholder;
            let ph_orig = SetWindowLongPtrW(
                placeholder,
                GWLP_WNDPROC,
                placeholder_proc as *const () as usize as isize,
            );
            (*app).placeholder_orig_proc = ph_orig;
            let orig = SetWindowLongPtrW(edit, GWLP_WNDPROC, edit_proc as *const () as usize as isize);
            (*app).edit_orig_proc = orig;

            layout_window(hwnd, &*app);
            // 托盘图标（左键打开搜索，右键菜单可退出）
            tray_add(hwnd, &mut *app);
            // 每秒检查一次 reload.signal：MCP/外部修改配置后自动重载
            SetTimer(hwnd, TIMER_RELOAD, 800, None);
            LAST_RELOAD_STAMP = std::fs::metadata(web::reload_signal_path())
                .and_then(|m| m.modified())
                .ok();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SIZE => {
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() {
                list_clamp_state(&mut *app);
                layout_window(hwnd, &*app);
                ensure_visible_icons(&mut *app);
                // 尺寸变化（缩放/DPI 切换/外部改动）后把窗口夹回所在显示器工作区
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                clamp_to_monitor(hwnd, mon);
                // 缩放后列表/编辑框会移走，主窗口新露出的区域（底部提示栏、分隔条）必须整体重绘，
                // 否则会残留旧尺寸下的提示文字和「锁定」按钮像素。
                InvalidateRect(hwnd, std::ptr::null(), 1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            // 拖到不同缩放的显示器上：换新 DPI 重建字体，套用系统建议矩形，再按当前屏幕重新居中。
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() {
                let new_dpi = (wparam & 0xFFFF) as u32;
                let suggested = if lparam != 0 {
                    Some(*(lparam as *const RECT))
                } else {
                    None
                };
                apply_dpi_change(hwnd, &mut *app, new_dpi, suggested);
            }
            0
        }
        WM_NCHITTEST => {
            // 四边/四角 5px 用于缩放；右下角锁定按钮保持可点击；
            // 顶部细条、搜索框与列表之间的分隔条、底部提示栏（锁定按钮除外）留作拖拽区。
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            let dpi = if app.is_null() { 96 } else { (*app).dpi };
            let mut pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            if ScreenToClient(hwnd, &mut pt) != 0 {
                let border = px(dpi, 5.0).max(3);
                let on_left = pt.x < border;
                let on_right = pt.x >= rc.right - border;
                let on_top = pt.y < border;
                let on_bottom = pt.y >= rc.bottom - border;
                let resize_code = match (on_top, on_bottom, on_left, on_right) {
                    (true, _, true, _) => Some(HTTOPLEFT),
                    (true, _, _, true) => Some(HTTOPRIGHT),
                    (_, true, true, _) => Some(HTBOTTOMLEFT),
                    (_, true, _, true) => Some(HTBOTTOMRIGHT),
                    (true, _, _, _) => Some(HTTOP),
                    (_, true, _, _) => Some(HTBOTTOM),
                    (_, _, true, _) => Some(HTLEFT),
                    (_, _, _, true) => Some(HTRIGHT),
                    _ => None,
                };
                if let Some(code) = resize_code {
                    return code as LRESULT;
                }
                if pt.x >= 0 && pt.y >= 0 && pt.x < rc.right && pt.y < rc.bottom {
                    let l = if app.is_null() {
                        MainLayout::compute_geometry(rc.right, rc.bottom, dpi, false, 308.0, true)
                    } else {
                        MainLayout::compute(&*app, rc.right, rc.bottom, dpi)
                    };
                    // 模式切换、分界线、页脚按钮、预览操作按钮均为可点击区域
                    if point_in_rect(&pt, &l.mode_switch)
                        || (!app.is_null()
                            && (*app).search_mode == SearchMode::Files
                            && point_in_rect(&pt, &file_sort_button_rect(&l, dpi)))
                        || point_in_rect(&pt, &l.splitter)
                        || point_in_rect(&pt, &l.settings_btn)
                        || point_in_rect(&pt, &l.lock_btn)
                    {
                        return HTCLIENT as LRESULT;
                    }
                    if let Some(pr) = l.preview {
                        let files_mode = !app.is_null() && (*app).search_mode == SearchMode::Files;
                        if let Some(btns) = l.preview_buttons(dpi, files_mode) {
                            if point_in_rect(&pt, &btns.open) || point_in_rect(&pt, &btns.copy) {
                                return HTCLIENT as LRESULT;
                            }
                            if let Some(reveal) = btns.reveal {
                                if point_in_rect(&pt, &reveal) {
                                    return HTCLIENT as LRESULT;
                                }
                            }
                        } else if !app.is_null() && selected_result_index(&*app).is_some() {
                            let _ = pr;
                        }
                    }
                    // 顶部细条、搜索框与内容区之间的分隔条、底栏（按钮已排除）留作拖拽区
                    let top_band = px(dpi, 12.0);
                    let edit_bottom = l.edit.bottom;
                    let content_top = px(dpi, TOPBAR_H);
                    if pt.y < top_band
                        || (pt.y >= edit_bottom && pt.y < content_top)
                        || pt.y >= l.footer.top
                    {
                        return HTCAPTION as LRESULT;
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_EXITSIZEMOVE => {
            // 拖拽/缩放结束：锚定到窗口所在的显示器，并夹回其工作区内保证完整可见。
            IN_MOVE_LOOP = false;
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if !mon.is_null() {
                ANCHOR_MONITOR = mon as isize;
                clamp_to_monitor(hwnd, mon);
            }
            0
        }
        WM_DISPLAYCHANGE => {
            // 分辨率/显示器布局/任务栏变化后，按新工作区把窗口重新居中到当前显示器。
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            center_on_monitor(hwnd, mon);
            0
        }
        WM_ENTERSIZEMOVE => {
            IN_MOVE_LOOP = true;
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CANCELMODE => {
            IN_MOVE_LOOP = false;
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let hdc = wparam as *mut std::ffi::c_void;
            SetBkColor(hdc, COLOR_BG);
            SetTextColor(hdc, COLOR_TEXT);
            BRUSH_BG as LRESULT
        }
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as HDC;
            let ctl = lparam as HWND;
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() && ctl == (*app).placeholder {
                // 占位提示不画背景，只画灰色文字，透出下层编辑框背景与光标
                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, COLOR_TEXT3);
                return GetStockObject(5) as LRESULT; // NULL_BRUSH：不填充背景
            }
            SetBkColor(hdc, COLOR_BG);
            SetTextColor(hdc, COLOR_HINT);
            BRUSH_BG as LRESULT
        }
        WM_PAINT => {
            // 隐藏态禁止重绘：窗口刚隐藏时可能还排着 WM_PAINT，跳过以免把已裁剪的页面重新换入。
            if IsWindowVisible(hwnd) == 0 {
                ValidateRect(hwnd, ptr::null());
                return 0;
            }
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc.is_null() {
                return 0;
            }
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if app.is_null() {
                EndPaint(hwnd, &ps);
                return 0;
            }
            let dpi = (*app).dpi;
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let dirty = ps.rcPaint;
            let alpha_mode = MAIN_ALPHA_GLASS.load(Ordering::SeqCst);
            let clear_brush = if alpha_mode {
                GetStockObject(4) as HBRUSH
            } else {
                BRUSH_BG as HBRUSH
            };
            // 整帧先在超采样离屏面画完，再按面积平均缩回窗口像素并一次性提交：
            // 避免“先清空、再逐层 EndBufferedPaint 提交”把中间态暴露给 DWM 产生闪烁。
            let cw = rc.right - rc.left;
            let ch = rc.bottom - rc.top;
            let rdpi = render_dpi_for(dpi);
            let rw = render_dim(cw, dpi, rdpi);
            let rh = render_dim(ch, dpi, rdpi);
            let main_frame = ptr::addr_of_mut!(FRAME_MAIN);
            if let Some((frame_scope, frame_dc)) = FrameScope::enter(main_frame, hdc, rw, rh) {
                let rrc = RECT { left: 0, top: 0, right: rw, bottom: rh };
                FillRect(frame_dc, &rrc, clear_brush);
                {
                    let _font_scope = PaintFontScope::enter();
                    let _alpha_paint = AlphaPaintScope::enter(alpha_mode);
                    let rdirty = scale_rect_to(dirty, cw, ch, rw, rh);
                    paint_main_client(frame_dc, &*app, rw, rh, rdpi, &rdirty);
                }
                frame_commit_scaled(main_frame, hdc, &dirty, cw, ch, alpha_mode);
                drop(frame_scope);
            } else {
                FillRect(hdc, &dirty, clear_brush);
                let _alpha_paint = AlphaPaintScope::enter(alpha_mode);
                paint_main_client(
                    hdc,
                    &*app,
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                    dpi,
                    &dirty,
                );
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_SETCURSOR => {
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() && ((lparam >> 16) as u32 & 0xffff) == HTCLIENT as u32 {
                let mut pt: POINT = zeroed();
                GetCursorPos(&mut pt);
                ScreenToClient(hwnd, &mut pt);
                let mut rc: RECT = zeroed();
                GetClientRect(hwnd, &mut rc);
                if panel_divider_hit(&*app, rc.right, rc.bottom, (*app).dpi, &pt) {
                    SetCursor(LoadCursorW(ptr::null_mut(), IDC_SIZEWE));
                    return 1;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            if PANEL_DRAGGING {
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if !app.is_null() {
                    let dpi = (*app).dpi;
                    let mut rc: RECT = zeroed();
                    GetClientRect(hwnd, &mut rc);
                    let pt = POINT {
                        x: (lparam & 0xFFFF) as i16 as i32,
                        y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
                    };
                    let margin = px(dpi, CONTENT_PAD);
                    let new_left = pt.x + px(dpi, 8.0);
                    let new_px = (rc.right - margin - new_left).max(px(dpi, 264.0));
                    let logical = new_px as f32 / dpi_scale(dpi).max(0.1);
                    (*app).panel_width = logical.clamp(264.0, 420.0);
                    layout_window(hwnd, &*app);
                    InvalidateRect(hwnd, ptr::null(), 1);
                }
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_RBUTTONUP => {
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() {
                defer_idle_trim(hwnd);
                let pt = POINT {
                    x: (lparam & 0xFFFF) as i16 as i32,
                    y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
                };
                if let Some(idx) = list_row_hit(&*app, &pt) {
                    select_list_row(&mut *app, idx);
                    let _ = UpdateWindow(hwnd);
                    show_result_context_menu(hwnd, &mut *app, idx);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if PANEL_DRAGGING {
                PANEL_DRAGGING = false;
                ReleaseCapture();
                InvalidateRect(hwnd, ptr::null(), 1);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CAPTURECHANGED => {
            if PANEL_DRAGGING {
                PANEL_DRAGGING = false;
                InvalidateRect(hwnd, ptr::null(), 1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            // 右侧面板分界线：开始拖动调整面板宽度；锁定/设置按钮保持可点击
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() {
                defer_idle_trim(hwnd);
                let dpi = (*app).dpi;
                let mut rc: RECT = zeroed();
                GetClientRect(hwnd, &mut rc);
                let pt = POINT {
                    x: (lparam & 0xFFFF) as i16 as i32,
                    y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
                };
                let l = MainLayout::compute(&*app, rc.right, rc.bottom, dpi);
                // 顶栏分段模式切换
                if point_in_rect(&pt, &l.mode_switch) {
                    let target = if point_in_rect(&pt, &l.mode_files) {
                        SearchMode::Files
                    } else {
                        SearchMode::Normal
                    };
                    switch_search_mode(&mut *app, target);
                    SetFocus((*app).edit);
                    return 0;
                }
                // 分界线：开始拖动调整预览卡片宽度
                if point_in_rect(&pt, &l.splitter) {
                    PANEL_DRAGGING = true;
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, ptr::null(), 1);
                    return 0;
                }
                // 列表标题栏右侧的排序选择菜单（仅本地文件模式）
                if (*app).search_mode == SearchMode::Files
                    && point_in_rect(&pt, &file_sort_button_rect(&l, dpi))
                {
                    show_file_sort_menu(hwnd, &mut *app);
                    SetFocus((*app).edit);
                    return 0;
                }
                if point_in_rect(&pt, &l.settings_btn) {
                    open_settings(hwnd);
                    return 0;
                }
                if point_in_rect(&pt, &l.lock_btn) {
                    (*app).pinned = !(*app).pinned;
                    let mut inv = l.lock_btn;
                    inv.left -= px(dpi, 4.0);
                    inv.top -= px(dpi, 4.0);
                    inv.right += px(dpi, 4.0);
                    inv.bottom += px(dpi, 4.0);
                    InvalidateRect(hwnd, &inv, 1);
                    SetFocus((*app).edit);
                    return 0;
                }
                // 预览卡片底部按钮：主按钮打开当前项，次按钮在资源管理器中显示文件
                if (*app).preview_enabled {
                    if let Some(pr) = l.preview {
                        let files_mode = (*app).search_mode == SearchMode::Files;
                        if let Some(btns) = l.preview_buttons(dpi, files_mode) {
                            if point_in_rect(&pt, &btns.open) {
                                activate_selection(&mut *app);
                                SetFocus((*app).edit);
                                return 0;
                            }
                            if point_in_rect(&pt, &btns.copy) {
                                copy_preview_selection(hwnd, &mut *app);
                                SetFocus((*app).edit);
                                return 0;
                            }
                            if let Some(reveal) = btns.reveal {
                                if point_in_rect(&pt, &reveal) {
                                    reveal_in_explorer(&(*app).preview_path);
                                    SetFocus((*app).edit);
                                    return 0;
                                }
                            }
                        }
                        let _ = pr;
                    }
                }
                if let Some(idx) = list_row_hit(&*app, &pt) {
                    select_list_row(&mut *app, idx);
                    SetFocus((*app).edit);
                    if (*app).preview_enabled && (*app).search_mode == SearchMode::Files {
                        schedule_preview((*app).hwnd);
                    } else {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    return 0;
                }
                if !(*app).edit.is_null() {
                    SetFocus((*app).edit);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDBLCLK => {
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() {
                defer_idle_trim(hwnd);
                let pt = POINT {
                    x: (lparam & 0xFFFF) as i16 as i32,
                    y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
                };
                if let Some(idx) = list_row_hit(&*app, &pt) {
                    select_list_row(&mut *app, idx);
                    activate_selection(&mut *app);
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_GETMINMAXINFO => {
            // 最小尺寸：保证搜索框 + 至少几行结果 + 底部提示都放得下
            let mmi = lparam as *mut MINMAXINFO;
            if !mmi.is_null() {
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                let dpi = if app.is_null() { 96 } else { (*app).dpi };
                (*mmi).ptMinTrackSize.x = px(dpi, 640.0);
                (*mmi).ptMinTrackSize.y = px(dpi, 480.0);
            }
            0
        }
        WM_SETFOCUS => {
            // 窗口被激活/点击非输入区时，把键盘焦点始终交还给搜索框，避免主窗口持有焦点导致
            // 输入框既不显示光标也收不到键盘输入。
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() && !(*app).edit.is_null() && GetFocus() != (*app).edit {
                SetFocus((*app).edit);
            }
            0
        }
        WM_ACTIVATE => {
            let state = (wparam & 0xFFFF) as u32;
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            let pinned = !app.is_null() && (*app).pinned;
            let just_closed_settings = SETTINGS_CLOSED_AT
                .map(|t| t.elapsed().as_millis() < 1000)
                .unwrap_or(false);
            if state == WA_INACTIVE
                && !pinned
                && !POPUP_MENU_OPEN.load(Ordering::SeqCst)
                && !IN_SETTINGS_CLOSE
                && !just_closed_settings
                && IsWindowVisible(hwnd) != 0
                && (SETTINGS_HWND == 0 || SETTINGS_HWND == hwnd as isize)
            {
                let recently_shown = SHOWN_AT
                    .map(|t| t.elapsed().as_millis() < 450)
                    .unwrap_or(false);
                if !recently_shown {
                    hide_launcher(hwnd);
                }
            } else if state != WA_INACTIVE && !app.is_null() {
                let a = &mut *app;
                if a.search_mode == SearchMode::Files && a.preview_enabled {
                    schedule_preview(hwnd);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => {
            let control_id = (wparam & 0xffff) as i32;
            let notify_code = (wparam >> 16) as u32;
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() && control_id == EDIT_ID && notify_code == EN_CHANGE {
                defer_idle_trim(hwnd);
                refresh_list(&mut *app);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEWHEEL => {
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() {
                defer_idle_trim(hwnd);
                let delta = ((wparam >> 16) as u16 as i16) as i32;
                handle_wheel(&mut *app, delta);
            }
            0
        }
        WM_HOTKEY => {
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            let visible = IsWindowVisible(hwnd);
            let pinned = !app.is_null() && (*app).pinned;
            if visible != 0 {
                if pinned {
                    // 锁定常显时热键只把焦点拉回搜索框，不隐藏也不清空已输入内容
                    activate_window(hwnd, (*app).edit);
                } else {
                    hide_launcher(hwnd);
                }
            } else if !app.is_null() {
                // 每次唤出清空上次输入并刷新默认列表
                show_launcher(hwnd, &mut *app);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            if wparam == TIMER_CARET_BLINK {
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if !app.is_null() {
                    handle_caret_blink_timer(hwnd, &mut *app);
                } else {
                    KillTimer(hwnd, TIMER_CARET_BLINK);
                }
            } else if wparam == TIMER_TRIM {
                KillTimer(hwnd, TIMER_TRIM);
                trim_working_set();
            } else if wparam == TIMER_COPY_FEEDBACK {
                KillTimer(hwnd, TIMER_COPY_FEEDBACK);
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if !app.is_null() {
                    (*app).copy_feedback_until = None;
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            } else if wparam == TIMER_USAGE_SAVE {
                KillTimer(hwnd, TIMER_USAGE_SAVE);
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if !app.is_null() {
                    let _ = (*app).usage.save_if_dirty();
                }
            } else if wparam == TIMER_RELOAD {
                check_external_reload(hwnd);
            } else if wparam == TIMER_FILE_RETRY {
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if !app.is_null() {
                    let a = &mut *app;
                    if a.search_mode != SearchMode::Files || a.file_retry_left == 0 {
                        KillTimer(hwnd, TIMER_FILE_RETRY);
                    } else if !find_everything_window().is_null() {
                        KillTimer(hwnd, TIMER_FILE_RETRY);
                        a.file_retry_left = 0;
                        a.file_autostart_attempted = false;
                        let q = edit_query(a.edit);
                        refresh_file_list(a, &q);
                    } else {
                        a.file_retry_left -= 1;
                        if a.file_retry_left == 0 {
                            // 超时：停止等待 Everything，按当前配置回退 Arke / 给出提示。
                            KillTimer(hwnd, TIMER_FILE_RETRY);
                            let q = edit_query(a.edit);
                            if a.search_mode == SearchMode::Files && !q.trim().is_empty() {
                                refresh_file_list(a, &q);
                            }
                        }
                    }
                }
            } else if wparam == TIMER_PREVIEW {
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if !app.is_null() {
                    let a = &mut *app;
                    if a.search_mode != SearchMode::Files || !a.preview_enabled {
                        KillTimer(hwnd, TIMER_PREVIEW);
                    } else {
                        start_preview(hwnd, a);
                    }
                }
            } else if wparam == TIMER_FILE_SEARCH {
                KillTimer(hwnd, TIMER_FILE_SEARCH);
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if !app.is_null() {
                    let a = &mut *app;
                    if a.search_mode == SearchMode::Files && !a.ime_composing {
                        let q = edit_query(a.edit);
                        if !q.trim().is_empty() {
                            let now = std::time::Instant::now();
                            let last = a.file_search_last_input.unwrap_or(now);
                            let started = a.file_search_pending_since.unwrap_or(now);
                            let since_last = now.saturating_duration_since(last).as_millis() as u64;
                            let since_start =
                                now.saturating_duration_since(started).as_millis() as u64;
                            if since_last >= FILE_SEARCH_DEBOUNCE_MS as u64
                                || since_start >= FILE_SEARCH_MAX_WAIT_MS
                            {
                                a.file_search_pending_since = None;
                                dispatch_file_search(a, &q);
                            } else {
                                // 还在连续输入中：等到防抖窗口或最长等待窗口先到者。
                                let wait = (FILE_SEARCH_DEBOUNCE_MS as u64)
                                    .saturating_sub(since_last)
                                    .min(FILE_SEARCH_MAX_WAIT_MS.saturating_sub(since_start))
                                    .max(1);
                                SetTimer(hwnd, TIMER_FILE_SEARCH, wait as u32, None);
                            }
                        }
                    }
                }
            } else if wparam == TIMER_SCROLL {
                // 滚轮已改为同步处理，保留分支仅清理旧定时器。
                KillTimer(hwnd, TIMER_SCROLL);
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if !app.is_null() {
                    (*app).wheel_timer_active = false;
                }
            } else if wparam == TIMER_FILE_TIMEOUT {
                KillTimer(hwnd, TIMER_FILE_TIMEOUT);
                let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if !app.is_null() {
                    let a = &mut *app;
                    if a.search_mode == SearchMode::Files && a.file_expected != 0 {
                        let expected = a.file_expected;
                        a.file_expected = 0;
                        if let Ok(mut slot) = LEGACY_PINYIN_EXTRAS.lock() {
                            if slot.as_ref().map(|(m, _)| *m) == Some(expected) {
                                *slot = None;
                            }
                        }
                        populate_results(
                            a,
                            Vec::new(),
                            Some("Everything 未响应，请检查 Everything 是否正常运行"),
                        );
                    }
                }
            }
            0
        }
        WM_TRAY => {
            // Shell 文档：鼠标单击回调 WM_LBUTTONDOWN/UP，双击 WM_LBUTTONDBLCLK；
            // Shell 5.0+ 键盘激活发送 NIN_SELECT / NIN_KEYSELECT；右键菜单支持 WM_RBUTTONUP/WM_CONTEXTMENU。
            let event = (lparam as u32) & 0xFFFF;
            match event {
                WM_LBUTTONUP | NIN_SELECT | NIN_KEYSELECT => {
                    let app = APP_PTR as *mut App;
                    if !app.is_null() {
                        tray_left_click(hwnd, &mut *app);
                    }
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => show_tray_menu(hwnd),
                WM_LBUTTONDBLCLK | WM_LBUTTONDOWN => {} // 由 WM_LBUTTONUP 统一处理并去重
                _ => {}
            }
            0
        }
        WM_APP_ICON => {
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() {
                defer_idle_trim(hwnd);
                let a = &mut *app;
                if lparam != 0 {
                    // 后台图标线程完成：代际不匹配直接 Drop（OwnedIcon 自动 DestroyIcon）。
                    let res = Box::from_raw(lparam as *mut IconResult);
                    let IconResult { gen, key, icon } = *res;
                    if gen != a.icon_gen {
                        drop(icon);
                        return 0;
                    }
                    a.icon_store.finish_pending(gen, &key);
                    let stored: Option<Arc<OwnedIcon>> = if icon.is_null() {
                        a.app_icon.clone()
                    } else {
                        Some(Arc::new(icon))
                    };
                    if let Some(stored) = stored {
                        if !stored.is_null() {
                            a.icon_store.insert(key.clone(), stored.clone());
                            let (start, end) = visible_icon_range(a);
                            for idx in start..end {
                                if a.row_icon_keys.get(idx).map(String::as_str) == Some(key.as_str())
                                    && idx < a.icons.len()
                                {
                                    a.icons[idx] = Some(stored.clone());
                                }
                            }
                        }
                    }
                    if !a.hwnd.is_null() {
                        let r = client_list_rect(a);
                        InvalidateRect(a.hwnd, &r, 0);
                        // 预览卡片左上角也使用同一图标；回填后同步刷新，避免停留在应用图标占位。
                        invalidate_preview_region(a);
                    }
                } else {
                    // 后台 favicon 拉取完成：清掉网址图标缓存，只重请求当前可见区内的网址行
                    a.icon_store.remove_url_icons();
                    let (start, end) = visible_icon_range(a);
                    let mut url_keys: Vec<String> = Vec::new();
                    for idx in start..end {
                        let Some(key) = a.row_icon_keys.get(idx).cloned() else {
                            continue;
                        };
                        if key.starts_with("url:") {
                            if idx < a.icons.len() {
                                a.icons[idx] = None;
                            }
                            if !url_keys.iter().any(|k| k == &key) {
                                url_keys.push(key);
                            }
                        }
                    }
                    for key in url_keys {
                        request_icon_job(a, &key);
                    }
                    if !a.hwnd.is_null() {
                        let r = client_list_rect(a);
                        InvalidateRect(a.hwnd, &r, 0);
                        invalidate_preview_region(a);
                    }
                }
            }
            0
        }
        WM_APP_SEARCH_RESULTS => {
            // 后台线程的 Arke / Everything 搜索结果：当前输入代际直接展示；
            // 用户继续输入的瞬间若结果仍是当前输入的前缀（最多差 3 个字符），
            // 也先展示为中间结果，避免连续打字期间列表完全不刷新。
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() && lparam != 0 {
                defer_idle_trim(hwnd);
                let reply = Box::from_raw(lparam as *mut SearchReply);
                // 隐藏后不再回填结果（包括“前缀中间结果”路径），避免重新分配列表缓存
                if IsWindowVisible(hwnd) == 0 {
                    return 0;
                }
                let a = &mut *app;
                if a.search_mode == SearchMode::Files {
                    let SearchReply {
                        gen,
                        query,
                        result,
                        legacy_msg,
                        final_sorted,
                    } = *reply;
                    let cur = edit_query(a.edit);
                    let cur_q = cur.trim();
                    let reply_q = query.trim();
                    let exact = a.file_gen == gen;
                    if final_sorted {
                        if !exact {
                            return 0;
                        }
                        if let Some(Ok(items)) = result {
                            let empty = items.is_empty();
                            populate_results(
                                a,
                                items,
                                if empty { Some("未找到匹配的文件") } else { None },
                            );
                        }
                        return 0;
                    }
                    let char_diff = cur_q.chars().count().saturating_sub(reply_q.chars().count());
                    let is_prefix = !exact
                        && reply_q.chars().count() >= 2
                        && char_diff <= 3
                        && cur_q.starts_with(reply_q);
                    if exact || is_prefix {
                        let Some(result) = result else {
                            return 0;
                        };
                        match result {
                            Ok(items) => {
                                if exact && legacy_msg != 0 && a.file_expected == legacy_msg {
                                    a.file_expected = 0;
                                }
                                let empty = items.is_empty();
                                populate_file_results(
                                    a,
                                    reply_q,
                                    items,
                                    if empty { Some("未找到匹配的文件") } else { None },
                                );
                            }
                            Err(msg) => {
                                if !exact {
                                    return 0;
                                }
                                // 旧版 Everything 超时错误：若真实回复已经先到（file_expected 已清），忽略该错误。
                                if legacy_msg != 0 && a.file_expected == 0 {
                                    return 0;
                                }
                                if legacy_msg != 0 && a.file_expected == legacy_msg {
                                    a.file_expected = 0;
                                }
                                populate_results(a, Vec::new(), Some(&msg));
                            }
                        }
                    }
                }
            }
            0
        }
        WM_APP_PREVIEW => {
            defer_idle_trim(hwnd);
            handle_preview_result(lparam);
            0
        }
        WM_APP_QUIT_FOR_UPDATE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            UnregisterHotKey(hwnd, HOTKEY_ID);
            KillTimer(hwnd, TIMER_CARET_BLINK);
            KillTimer(hwnd, TIMER_USAGE_SAVE);
            KillTimer(hwnd, TIMER_FILE_RETRY);
            KillTimer(hwnd, TIMER_PREVIEW);
            KillTimer(hwnd, TIMER_FILE_SEARCH);
            KillTimer(hwnd, TIMER_SCROLL);
            KillTimer(hwnd, TIMER_FILE_TIMEOUT);
            if let Ok(mut slot) = LEGACY_PINYIN_EXTRAS.lock() {
                *slot = None;
            }
            uninstall_keyboard_hook();
            SEARCH_LATEST_GEN.fetch_add(1, Ordering::SeqCst);
            PREVIEW_LATEST_SEQ.fetch_add(1, Ordering::SeqCst);
            if SETTINGS_HWND != 0 {
                DestroyWindow(SETTINGS_HWND as HWND);
            }
            let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if !app.is_null() {
                let a = &mut *app;
                let _ = a.usage.save_if_dirty();
                a.wheel_timer_active = false;
                tray_remove(hwnd, a);
                let old_preview = std::mem::replace(&mut a.preview_content, PreviewContent::None);
                drop(old_preview);
                a.app_icon = None;
                a.icons.clear();
                a.icon_store.clear();
            }
            frame_surface_release(&mut *ptr::addr_of_mut!(FRAME_MAIN));
            frame_surface_release(&mut *ptr::addr_of_mut!(FRAME_EDIT));
            APP_PTR = 0;
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 注册 Win+Alt+Space 全局热键并进入阻塞消息循环。
pub fn run(
    app: App,
    modifiers: &[String],
    key: &str,
    start_with_windows: bool,
    update_ready_token: Option<&str>,
) -> Result<(), String> {
    let _com = unsafe { ComApartment::init_sta() };
    unsafe {
        // 启动时按配置同步 HKCU Run 启动项：路径跟随即版本 exe，关闭时移除本程序的 value。
        let _ = sync_windows_autostart(start_with_windows);
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // 主窗口文字/图元通过 BufferedPaint 合成到逐像素 alpha 表面；每线程初始化一次。
        BufferedPaintInit();
        // 必须在创建任何窗口/类之前调用，系统弹出菜单才会按深色模式渲染
        init_dark_mode();
    }

    let class_name = wide("QuickLaunch");
    let hcursor = unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) };

    let wc: WNDCLASSEXW = unsafe { zeroed() };
    let mut wc = Box::new(wc);
    wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    wc.style = CS_DBLCLKS_STYLE;
    wc.lpfnWndProc = Some(wnd_proc);
    wc.hCursor = hcursor;
    // 类背景刷用系统 BLACK_BRUSH：透明模式下 FillRect 会把 ARGB 四字节清 0；
    // 非透明模式由 WM_PAINT 显式铺 BRUSH_BG，不依赖类背景刷。
    wc.hbrBackground = unsafe { GetStockObject(4) as HBRUSH };
    wc.lpszClassName = class_name.as_ptr();

    let atom = unsafe { RegisterClassExW(&*wc) };
    if atom == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!("RegisterClassExW 失败（Win32 错误 {err}）"));
    }

    // 常见方案：鼠标所在显示器工作区水平居中、纵向偏上（顶部约 30% 偏移处），尺寸按系统 DPI 缩放
    let (x, y, w, h) = unsafe {
        let dpi = GetDpiForSystem();
        let dpi = if dpi == 0 { 96 } else { dpi };
        let w = px(dpi, 960.0);
        let h = px(dpi, 660.0);
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let mut wa: RECT = zeroed();
        if mon.is_null() || GetMonitorInfoW(mon, &mut mi) == 0 {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                &mut wa as *mut RECT as *mut std::ffi::c_void,
                0,
            );
        } else {
            wa = mi.rcWork;
        }
        let (x, y) = launch_default_pos(&wa, w, h);
        (x, y, w, h)
    };

    let app_raw = Box::into_raw(Box::new(app));
    unsafe {
        // 应用图标：优先内嵌 ico（托盘用），按系统托盘实际尺寸取对应条目（避免 256px 被系统缩小发糊）
        let desired_icon = GetSystemMetrics(SM_CXSMICON).max(16);
        let mut ic = load_icon_from_ico_sized(APP_ICON_BYTES, desired_icon);
        if ic == 0 {
            let shared = LoadIconW(ptr::null_mut(), IDI_APPLICATION);
            ic = if shared.is_null() {
                0
            } else {
                // LoadIconW 返回共享图标，不能交给 DestroyIcon；CopyIcon 一份转为自有句柄。
                CopyIcon(shared) as isize
            };
        }
        (*app_raw).app_icon = if ic != 0 {
            Some(Arc::new(OwnedIcon::from_raw(ic)))
        } else {
            None
        };
        (*app_raw).hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name.as_ptr(),
            class_name.as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            app_raw as *mut std::ffi::c_void,
        );
        if (*app_raw).hwnd.is_null() {
            let err = GetLastError();
            drop(Box::from_raw(app_raw));
            let _ = UnregisterClassW(class_name.as_ptr(), ptr::null_mut());
            return Err(format!("CreateWindowExW 失败（Win32 错误 {err}）"));
        }
        // Win11 圆角窗口（老系统调用失败不影响使用）
        let pref: i32 = DWMWCP_ROUND;
        DwmSetWindowAttribute(
            (*app_raw).hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &pref as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        // 深色模式仅此一种：请求 DWM 把窗口边框也按深色绘制（DWMWA_USE_IMMERSIVE_DARK_MODE = 20）
        let dark_mode: i32 = 1;
        DwmSetWindowAttribute(
            (*app_raw).hwnd,
            20,
            &dark_mode as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        apply_glass((*app_raw).hwnd);
    }

    let hwnd = unsafe { (*app_raw).hwnd };
    unsafe {
        // WM_CREATE 里已按 GetDpiForWindow 得到窗口实际所在显示器的 DPI；
        // 初始外框尺寸是按系统 DPI 算的，若窗口开在缩放不同的副屏上需要按实际 DPI 纠正尺寸，
        // 再按目标显示器工作区重新居中（避免「窗口在 150% 副屏但尺寸仍按 100%」的错位）。
        let dpi = (*app_raw).dpi;
        let want_w = px(dpi, 960.0);
        let want_h = px(dpi, 660.0);
        if w != want_w || h != want_h {
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                0,
                0,
                want_w,
                want_h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            layout_window(hwnd, &*app_raw);
        }
        let mon = target_monitor(hwnd);
        center_on_monitor(hwnd, mon);

        // 默认后台启动 Arke（官方 --background 参数，不弹窗口）；关闭开关时不启动。
        if (*app_raw).auto_start_arke {
            if let Some(exe) = find_arke_exe(&(*app_raw).arke_path) {
                let _ = start_arke_background(&exe);
            }
        }
        // Explorer 重启广播消息（任务栏重建时重挂托盘图标）
        TASKBAR_CREATED_MSG = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
    }
    // 优先走系统热键；被占用（如 Win+Alt+Space 被 PowerToys 命令面板注册）时退回低层键盘钩子。
    if let Err(hotkey_err) = register_hotkey(hwnd, modifiers, key) {
        install_keyboard_hook(modifiers, key)
            .map_err(|hook_err| format!("{hotkey_err}；低层键盘钩子后备失败：{hook_err}"))?;
    }
    // 主窗口与热键均已就绪后才向更新助手确认启动成功，初始化失败则让助手自动回滚。
    if let Some(token) = update_ready_token {
        crate::updater::write_ready_marker(token)?;
    }

    // 启动后窗口默认隐藏：先裁剪一次工作集，让托盘待机占用从启动阶段就保持低位。
    unsafe {
        trim_working_set();
    }

    let mut msg: MSG = unsafe { zeroed() };
    loop {
        let got = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if got <= 0 {
            break;
        }
        // 必须先 TranslateMessage：它把 WM_KEYDOWN 翻译成 WM_CHAR，编辑框才能收到字符。
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // 窗口与子控件已销毁：注销窗口类、释放 App（主题字体/画刷/图标/预览）和类背景刷。
    unsafe {
        let _ = UnregisterClassW(class_name.as_ptr(), ptr::null_mut());
        BufferedPaintUnInit();
        drop(Box::from_raw(app_raw));
    }
    Ok(())
}

/// 低层键盘钩子过程：在专用钩子线程上运行，只做 O(1) 组合校验后向主窗口投递 WM_HOTKEY。
/// 命中后吞掉按键（避免同时触发占用同一组合的其它程序）。
unsafe extern "system" fn keyboard_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
        if kb.vkCode == HOOK_VK.load(Ordering::Relaxed) {
            let down = wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN;
            let up = wparam as u32 == WM_KEYUP || wparam as u32 == WM_SYSKEYUP;
            if down {
                if HOTKEY_HELD.swap(true, Ordering::AcqRel) {
                    return 1; // 按住连发的重复 keydown 一并吞掉，不重复切换
                }
                let held = |vk: u16| -> bool {
                    (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0
                };
                let mods = HOOK_MODS.load(Ordering::Relaxed);
                let win_ok = mods & MOD_WIN == 0 || held(VK_LWIN) || held(VK_RWIN);
                let alt_ok = mods & MOD_ALT == 0 || held(VK_LMENU) || held(VK_RMENU);
                let ctrl_ok =
                    mods & MOD_CONTROL == 0 || held(VK_LCONTROL) || held(VK_RCONTROL);
                let shift_ok = mods & MOD_SHIFT == 0 || held(VK_LSHIFT) || held(VK_RSHIFT);
                if win_ok && alt_ok && ctrl_ok && shift_ok {
                    let target = HOOK_TARGET_HWND.load(Ordering::Relaxed);
                    if target != 0 {
                        PostMessageW(
                            target as HWND,
                            WM_HOTKEY,
                            HOTKEY_ID as usize,
                            0,
                        );
                    }
                    return 1;
                }
                HOTKEY_HELD.store(false, Ordering::Release);
            } else if up && HOTKEY_HELD.swap(false, Ordering::AcqRel) {
                return 1;
            }
        }
    }
    CallNextHookEx(ptr::null_mut(), code, wparam, lparam)
}

/// 卸载低层键盘钩子并结束专用钩子线程。
pub fn uninstall_keyboard_hook() {
    let hook = HOTKEY_HOOK.swap(0, Ordering::SeqCst) as HHOOK;
    if !hook.is_null() {
        unsafe {
            UnhookWindowsHookEx(hook);
        }
    }
    let tid = HOTKEY_HOOK_THREAD.swap(0, Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            PostThreadMessageW(tid, WM_QUIT, 0, 0);
        }
    }
    HOTKEY_HELD.store(false, Ordering::SeqCst);
    HOOK_TARGET_HWND.store(0, Ordering::SeqCst);
}

/// 安装 WH_KEYBOARD_LL 后备钩子：在专用线程创建钩子并运行只处理系统消息的循环。
/// 返回时钩子已成功挂上；以后任何重新安装都会先卸载旧钩子/结束旧线程。
pub fn install_keyboard_hook(modifiers: &[String], key: &str) -> Result<(), String> {
    let vk = parse_vk(key);
    if vk == 0 {
        return Err(format!("无法解析主键: {key}"));
    }
    uninstall_keyboard_hook();
    HOOK_MODS.store(parse_modifiers(modifiers), Ordering::SeqCst);
    HOOK_VK.store(vk, Ordering::SeqCst);
    HOTKEY_HELD.store(false, Ordering::SeqCst);
    let app_ptr = unsafe { APP_PTR as usize };
    HOOK_TARGET_HWND.store(app_ptr, Ordering::SeqCst);

    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("ql-hotkey-hook".to_string())
        .spawn(move || unsafe {
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), ptr::null_mut(), 0);
            if hook.is_null() {
                let _ = tx.send(Err(format!(
                    "SetWindowsHookExW 失败（Win32 错误 {}）",
                    GetLastError()
                )));
                return;
            }
            HOTKEY_HOOK.store(hook as usize, Ordering::SeqCst);
            HOTKEY_HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
            let _ = tx.send(Ok(()));
            // 低层钩子依赖安装线程的消息循环；这里只取消息，不创建窗口。
            let mut msg: MSG = zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(hook);
            let _ = hook;
        })
        .map_err(|e| format!("启动键盘钩子线程失败：{e}"))?;
    match rx.recv_timeout(std::time::Duration::from_millis(2000)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e),
        Err(_) => {
            uninstall_keyboard_hook();
            Err("键盘钩子线程启动超时".to_string())
        }
    }
}

/// 注册全局热键到目标窗口。
pub fn register_hotkey(hwnd: HWND, modifiers: &[String], key: &str) -> Result<(), String> {
    let mods = parse_modifiers(modifiers);
    let vk = parse_vk(key);
    let ok = unsafe { RegisterHotKey(hwnd, HOTKEY_ID, mods, vk) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!(
            "RegisterHotKey 失败（Win32 错误 {err}）：热键 {}+{} 可能已被系统或其他程序占用；\
             可修改软件目录内 config.toml 中 [hotkey] 配置后重试",
            modifiers.join("+"),
            key
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsb_color_conversion_and_tint_packing() {
        assert_eq!(hsb_to_rgb(0.0, 1.0, 1.0), 0xFF0000);
        assert_eq!(hsb_to_rgb(120.0, 1.0, 1.0), 0x00FF00);
        assert_eq!(hsb_to_rgb(240.0, 1.0, 1.0), 0x0000FF);
        assert_eq!(hsb_to_rgb(0.0, 0.0, 0.0), 0x000000);
        assert_eq!(hsb_to_rgb(0.0, 0.0, 1.0), 0xFFFFFF);
        let (h, s, v) = rgb_to_hsb(0x14171C);
        assert!((210.0..=240.0).contains(&h), "hue={h}");
        assert!(s > 0.0 && s < 1.0, "sat={s}");
        assert!(v > 0.0 && v < 1.0, "val={v}");
        assert_eq!(hsb_to_rgb(h, s, v), 0x14171C);
        assert_eq!(rgb_argb_with_alpha(0x14171C, 0xE6), 0xE61C1714);
        assert_eq!(rgb_alpha_from_argb(0xE61C1714), (0x14171C, 0xE6));
        assert_eq!(tint_hex_from_rgb_alpha(0x14171C, 0xE6), "#14171CE6");
        assert_eq!(rgb_to_colorref(0x14171C), 0x1C1714);
    }

    #[test]
    fn shortcut_dedupe_key_keeps_same_exe_with_different_arguments() {
        let exe = r"C:\Program Files\Blackmagic Design\DaVinci Resolve\Resolve.exe";
        assert_ne!(
            shortcut_dedupe_key(exe, ""),
            shortcut_dedupe_key(exe, "-pg")
        );
        assert_eq!(
            shortcut_dedupe_key(exe, ""),
            shortcut_dedupe_key(&exe.to_lowercase(), "  ")
        );
    }

    fn scanned(
        key: &str,
        name: &str,
        origin: ShortcutOrigin,
        real_target: &str,
        workdir: &str,
    ) -> ScannedShortcut {
        let path = format!(r"C:\shortcuts\{}-{}.lnk", origin_label(origin), key);
        ScannedShortcut {
            dedupe_key: key.to_string(),
            name: name.to_string(),
            origin,
            real_target: real_target.to_string(),
            workdir: workdir.to_string(),
            fact: make_fact(path.clone(), name.to_string(), path, "shortcut", Vec::new()),
        }
    }

    fn origin_label(origin: ShortcutOrigin) -> &'static str {
        match origin {
            ShortcutOrigin::StartMenu => "sm",
            ShortcutOrigin::Desktop => "dt",
            ShortcutOrigin::Extra => "ex",
        }
    }

    #[test]
    fn shortcut_dedupe_merges_desktop_and_start_menu_copies() {
        // Adobe AE：同名同目标，仅参数不同。
        let entries = vec![
            scanned("ae-sm", "Adobe After Effects 2026", ShortcutOrigin::StartMenu, r"C:\Program Files\Adobe\AfterFX.exe", r"C:\Program Files\Adobe"),
            scanned("ae-dt", "Adobe After Effects 2026", ShortcutOrigin::Desktop, r"C:\Program Files\Adobe\AfterFX.exe", r"C:\Program Files\Adobe"),
        ];
        let facts = dedupe_scanned_shortcuts(entries);
        assert_eq!(facts.len(), 1);
        assert!(facts[0].target.contains("sm-ae-sm"));

        // 小丸工具箱：同名、目标不同但工作目录相同（MSI 广告式快捷方式）。
        let entries = vec![
            scanned("xw-sm", "小丸工具箱", ShortcutOrigin::StartMenu, r"C:\WINDOWS\Installer\{GUID}\xiaowan.exe_C91A.exe", r"D:\Tool\MarukoToolbox\"),
            scanned("xw-dt", "小丸工具箱", ShortcutOrigin::Desktop, r"C:\WINDOWS\Installer\{GUID}\xiaowan.exe1_A807.exe", r"D:\Tool\MarukoToolbox\"),
        ];
        assert_eq!(dedupe_scanned_shortcuts(entries).len(), 1);

        // Argus：桌面与开始菜单同名，目标分别是主程序与启动器，也按同名应用去重。
        let entries = vec![
            scanned("argus-sm", "Argus", ShortcutOrigin::StartMenu, r"C:\Program Files\Argus\argus.exe", r"C:\Program Files\Argus"),
            scanned("argus-dt", "Argus", ShortcutOrigin::Desktop, r"C:\Program Files\Argus Privileged\argus-launcher.exe", r"C:\Program Files\Argus Privileged"),
        ];
        let facts = dedupe_scanned_shortcuts(entries);
        assert_eq!(facts.len(), 1);
        assert!(facts[0].target.contains("sm-argus-sm"));
    }

    #[test]
    fn shortcut_dedupe_keeps_distinct_apps_and_generic_uninstallers() {
        // 同名不同参数的独立入口（DaVinci Resolve / Proxy Generator）必须保留。
        let entries = vec![
            scanned("resolve", "DaVinci Resolve", ShortcutOrigin::StartMenu, r"C:\Program Files\Blackmagic Design\DaVinci Resolve\Resolve.exe", r"C:\Program Files\Blackmagic Design\DaVinci Resolve"),
            scanned("proxy", "DaVinci Resolve Proxy Generator", ShortcutOrigin::StartMenu, r"C:\Program Files\Blackmagic Design\DaVinci Resolve\Resolve.exe", r"C:\Program Files\Blackmagic Design\DaVinci Resolve"),
        ];
        assert_eq!(dedupe_scanned_shortcuts(entries).len(), 2);

        // 通用「卸载」名称对应不同产品，不能合并。
        let entries = vec![
            scanned("un-sm", "卸载", ShortcutOrigin::StartMenu, r"C:\Program Files\Tencent\Yuanbao\uninstall.exe", r"C:\Program Files\Tencent\Yuanbao"),
            scanned("un-dt", "卸载", ShortcutOrigin::Desktop, r"C:\Windows\SysWOW64\msiexec.exe", r"C:\Windows\Temp"),
            scanned("un2-sm", "Uninstall", ShortcutOrigin::StartMenu, r"C:\Program Files (x86)\RayLink\uninst.exe", r"C:\Program Files (x86)\RayLink"),
            scanned("un2-dt", "Uninstall", ShortcutOrigin::Desktop, r"C:\Program Files\TEAM R2R\unins000.exe", r"C:\Program Files\TEAM R2R"),
        ];
        assert_eq!(dedupe_scanned_shortcuts(entries).len(), 4);

        // 附加目录中的同名入口不按跨来源同名规则误合并。
        let entries = vec![
            scanned("extra-sm", "工具", ShortcutOrigin::StartMenu, r"C:\Apps\A\a.exe", r"C:\Apps\A"),
            scanned("extra-dir", "工具", ShortcutOrigin::Extra, r"D:\Docs\B\b.exe", r"D:\Docs\B"),
        ];
        assert_eq!(dedupe_scanned_shortcuts(entries).len(), 2);
    }

    #[test]
    fn shortcut_scan_skips_start_menu_startup_directory() {
        assert!(skip_scan_subdir(ShortcutOrigin::StartMenu, 0, "Startup"));
        assert!(skip_scan_subdir(ShortcutOrigin::StartMenu, 1, "启动"));
        assert!(!skip_scan_subdir(ShortcutOrigin::Desktop, 0, "Startup"));
        assert!(!skip_scan_subdir(ShortcutOrigin::StartMenu, 0, "Adobe"));
    }

    #[test]
    fn shortcut_scan_sources_changed_ignores_unrelated_url_file() {
        let base = ScanConfig {
            start_menu: true,
            desktop: true,
            extra_folders: vec!["C:\\Apps".to_string()],
            url_file: "urls.json".to_string(),
        };
        let mut other = base.clone();
        assert!(!shortcut_scan_sources_changed(&base, &other));
        other.url_file = "other-urls.json".to_string();
        assert!(!shortcut_scan_sources_changed(&base, &other));
        other.start_menu = false;
        assert!(shortcut_scan_sources_changed(&base, &other));
        other = base.clone();
        other.desktop = false;
        assert!(shortcut_scan_sources_changed(&base, &other));
        other = base.clone();
        other.extra_folders = vec!["C:\\Other".to_string()];
        assert!(shortcut_scan_sources_changed(&base, &other));
    }

    #[test]
    fn autostart_command_quotes_exe_path() {
        let exe = Path::new(r"C:\Program Files\Quick Launch\quicklaunch.exe");
        assert_eq!(
            autostart_command(exe),
            "\"C:\\Program Files\\Quick Launch\\quicklaunch.exe\""
        );
    }

    #[test]
    fn list_row_height_switches_with_show_details() {
        assert_eq!(list_row_height(96, false), 38);
        assert_eq!(list_row_height(96, true), 58);
        assert_eq!(list_row_height(144, false), 57);
        assert_eq!(list_row_height(144, true), 87);
    }

    #[test]
    fn explorer_reveal_passes_select_flag_and_path_separately() {
        let path = r"C:\Temp\ql e2e\a b.png";
        let cmd = explorer_reveal_command(path);
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, vec!["/select,".to_string(), path.to_string()]);
    }

    #[test]
    fn entry_detail_line_includes_target_tags_and_note() {
        let fact = Fact {
            id: ItemId::new("url", "https://example.com"),
            kind: EntryKind::Url,
            name: "示例".to_string(),
            target: "https://example.com".to_string(),
            source: "url".to_string(),
            keywords: Vec::new(),
        };
        let empty = Annotation::default();
        assert_eq!(entry_detail_line(&fact, &empty), "https://example.com");

        let ann = Annotation {
            tags: vec!["工作".to_string(), "文档".to_string()],
            note: Some("  常用入口  ".to_string()),
            ..Annotation::default()
        };
        let line = entry_detail_line(&fact, &ann);
        assert_eq!(line, "https://example.com  ·  标签：工作, 文档  ·  备注：常用入口");

        let blank_note = Annotation {
            tags: vec![],
            note: Some("   ".to_string()),
            ..Annotation::default()
        };
        assert_eq!(entry_detail_line(&fact, &blank_note), "https://example.com");
    }

    #[test]
    fn everything_window_class_matches_14_and_15a() {
        assert!(is_everything_window_class("EVERYTHING_TASKBAR_NOTIFICATION"));
        assert!(is_everything_window_class(
            "EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)"
        ));
        assert!(!is_everything_window_class("EVERYTHING_TASKBAR_NOTIFICATIONX"));
        assert!(!is_everything_window_class("ArkeWindow"));
    }

    #[test]
    fn arke_search_reply_parses_hits_and_errors() {
        let ok = br#"{"v":1,"hits":[{"path":"C:\\docs\\report.pdf","is_dir":false,"size":123},{"path":"C:\\docs\\reports","is_dir":true,"size":null}]}"#;
        let items = parse_arke_search_reply(ok, 30).expect("arke hits");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].item.fact.name, "report.pdf");
        assert_eq!(items[0].item.fact.target, "C:\\docs\\report.pdf");
        assert_eq!(items[0].item.fact.source, "Arke");
        assert_eq!(parse_arke_search_reply(ok, 1).unwrap().len(), 1);

        let unavailable = br#"{"v":1,"error":{"code":"unavailable","message":"no index"}}"#;
        let err = parse_arke_search_reply(unavailable, 30).unwrap_err();
        assert!(err.contains("Arke 搜索不可用"));
        let bad = br#"{"v":1,"error":{"code":"bad_request","message":"empty query"}}"#;
        assert!(parse_arke_search_reply(bad, 30).unwrap_err().contains("Arke 搜索失败"));
        assert!(parse_arke_search_reply(b"not json", 30).is_err());
        assert!(parse_arke_search_reply(b"", 30).is_err());
    }

    /// 默认弹出位置：水平居中，纵向比旧版（1/5）更靠下约 100px，且始终完整落在工作区内。
    #[test]
    fn default_launch_pos_is_centered_and_lower() {
        // 本机主屏工作区：(72,0)-(2560,1440)，默认窗口 660×430
        let wa = RECT { left: 72, top: 0, right: 2560, bottom: 1440 };
        let (x, y) = launch_default_pos(&wa, 660, 430);
        assert_eq!(x, 72 + (2488 - 660) / 2);
        assert_eq!(y, (1440 - 430) * 3 / 10); // 303，旧版为 202
        assert!(y > 202 && y + 430 <= 1440);

        // 窗口比工作区大 / 工作区带偏移时也不能越界
        let small = RECT { left: -2560, top: 100, right: 0, bottom: 900 };
        let (x2, y2) = launch_default_pos(&small, 3000, 1200);
        assert_eq!((x2, y2), (-2560, 100));
        let (x3, y3) = launch_default_pos(&small, 660, 430);
        assert!(x3 >= -2560 && x3 + 660 <= 0);
        assert!(y3 >= 100 && y3 + 430 <= 900);
    }

    /// 锁定按钮矩形必须完整落在底部提示栏内且随 DPI 缩放，点击中心能命中。
    #[test]
    fn lock_button_rect_stays_in_footer() {
        for dpi in [96u32, 120, 144, 192] {
            let w = px(dpi, 620.0);
            let h = px(dpi, 480.0);
            let r = lock_button_rect(w, h, dpi);
            let footer_top = h - px(dpi, FOOTER_H);
            assert!(
                r.left > 0 && r.right < w,
                "dpi={dpi} 横向越界: ({},{})",
                r.left,
                r.right
            );
            assert!(
                r.top >= footer_top && r.bottom <= h,
                "dpi={dpi} 纵向不在底栏: ({},{}) h={h}",
                r.top,
                r.bottom
            );
            assert!(r.right - r.left > 0 && r.bottom - r.top > 0);
            let center = POINT {
                x: (r.left + r.right) / 2,
                y: (r.top + r.bottom) / 2,
            };
            assert!(point_in_rect(&center, &r));
            assert!(!point_in_rect(&POINT { x: 0, y: 0 }, &r));
        }
    }

    /// Everything QUERYW 请求：5 个 DWORD 头（packed）+ UTF-16 搜索串 + NUL。
    #[test]
    fn everything_query_layout_is_packed() {
        let q = build_everything_query(0x1234, 0x5101, 30, "中文ab");
        assert_eq!(q.len(), 20 + ("中文ab".encode_utf16().count() + 1) * 2);
        assert_eq!(read_u32_le(&q, 0), Some(0x1234));
        assert_eq!(read_u32_le(&q, 4), Some(0x5101));
        assert_eq!(read_u32_le(&q, 8), Some(0));
        assert_eq!(read_u32_le(&q, 12), Some(0));
        assert_eq!(read_u32_le(&q, 16), Some(30));
        assert_eq!(read_wide_null(&q, 20), "中文ab");
    }

    /// Everything LISTW 回复解析：相对偏移字符串、文件夹标记、路径拼接与边界保护。
    #[test]
    fn everything_list_parsing_joins_paths_and_respects_bounds() {
        let mut bytes = Vec::new();
        // 头：totfolders=1, totfiles=1, totitems=2, numfolders=1, numfiles=1, numitems=2, offset=0
        for v in [1u32, 1, 2, 1, 1, 2, 0] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let items_start = bytes.len();
        bytes.extend_from_slice(&[0u8; 24]); // 两个 12 字节 item 占位
        let mut push_wide = |b: &mut Vec<u8>, s: &str| -> u32 {
            let off = b.len() as u32;
            for u in s.encode_utf16() {
                b.extend_from_slice(&u.to_le_bytes());
            }
            b.extend_from_slice(&0u16.to_le_bytes());
            off
        };
        let name1 = push_wide(&mut bytes, "Docs");
        let path1 = push_wide(&mut bytes, "C:\\Temp\\");
        let name2 = push_wide(&mut bytes, "a.txt");
        let path2 = push_wide(&mut bytes, "D:\\Work");
        // 回填 item 1（文件夹）
        let i1 = items_start;
        bytes[i1..i1 + 4].copy_from_slice(&1u32.to_le_bytes());
        bytes[i1 + 4..i1 + 8].copy_from_slice(&name1.to_le_bytes());
        bytes[i1 + 8..i1 + 12].copy_from_slice(&path1.to_le_bytes());
        // 回填 item 2（文件）
        let i2 = items_start + 12;
        bytes[i2..i2 + 4].copy_from_slice(&0u32.to_le_bytes());
        bytes[i2 + 4..i2 + 8].copy_from_slice(&name2.to_le_bytes());
        bytes[i2 + 8..i2 + 12].copy_from_slice(&path2.to_le_bytes());

        let r = parse_everything_list(&bytes, 30);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].item.fact.name, "Docs");
        assert_eq!(r[0].item.fact.target, "C:\\Temp\\Docs");
        assert_eq!(r[0].item.fact.kind, EntryKind::File);
        assert_eq!(r[1].item.fact.name, "a.txt");
        assert_eq!(r[1].item.fact.target, "D:\\Work\\a.txt");

        // max_results 截断 + 截断/损坏的包不 panic
        assert_eq!(parse_everything_list(&bytes, 1).len(), 1);
        assert!(parse_everything_list(&bytes[..27], 30).is_empty());
        assert!(parse_everything_list(&bytes[..items_start + 4], 30).is_empty());
        assert!(parse_everything_list(&bytes[..items_start + 16], 30).len() <= 1);
    }

    /// 验证图标链路（托盘内嵌 ico / .url 默认图标 / 程序图标）在当前 Windows 上确实能拿到 HICON。
    #[test]
    fn icon_pipeline_returns_valid_handles() {
        unsafe {
            let app_icon = load_icon_from_ico(APP_ICON_BYTES);
            assert!(app_icon != 0, "内嵌 app.ico 应能解析出 HICON");
            DestroyIcon(app_icon as HICON);

            let embedded_default = load_icon_from_ico_sized(DEFAULT_URL_ICON_BYTES, 32);
            assert!(embedded_default != 0, "内嵌 default_url.ico 应能解析出 HICON");
            DestroyIcon(embedded_default as HICON);

            let url_icon = default_url_icon();
            assert!(url_icon != 0, ".url 默认图标应能加载");
            DestroyIcon(url_icon as HICON);

            let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
            let exe = format!("{root}\\System32\\cmd.exe");
            let file_icon = shell_icon_for(&exe);
            assert!(file_icon != 0, "可执行文件图标应能加载");
            DestroyIcon(file_icon as HICON);
        }
    }

    #[test]
    fn icon_store_evicts_lru_at_capacity() {
        let mut store = IconStore::new();
        for i in 0..(ICON_CACHE_CAPACITY + 8) {
            let key = format!("k{i}");
            store.insert(key, Arc::new(unsafe { OwnedIcon::from_raw(0) }));
        }
        assert_eq!(store.len(), ICON_CACHE_CAPACITY);
        assert!(store.get("k0").is_none(), "最旧的图标应被淘汰");
        assert!(
            store.get(&format!("k{}", ICON_CACHE_CAPACITY + 7)).is_some(),
            "最新图标应保留"
        );
    }

    #[test]
    fn network_path_filter_handles_unc_and_mapped_drives() {
        let mut remote = [false; 26];
        remote[25] = true; // Z: 映射网络盘
        assert!(is_network_path_with(r"\\server\share\a.txt", &remote));
        assert!(is_network_path_with("//server/share/a.txt", &remote));
        assert!(is_network_path_with(r"\\?\UNC\server\share\a.txt", &remote));
        assert!(is_network_path_with(r"Z:\work\a.txt", &remote));
        assert!(is_network_path_with(r"z:\work\a.txt", &remote));
        assert!(is_network_path_with(r"\\?\Z:\work\a.txt", &remote));
        assert!(!is_network_path_with(r"C:\Windows\notepad.exe", &remote));
        assert!(!is_network_path_with(r"\\?\C:\Windows\notepad.exe", &remote));
        assert!(!is_network_path_with(r"D:\docs\a.txt", &remote));
        assert!(!is_network_path_with("relative/path.txt", &remote));
    }

    #[test]
    fn excluded_path_blacklist_matches_case_and_slash_variants() {
        let excluded = vec![r"C:\Temp\Shots\A.png".to_string()];
        assert!(is_excluded_path(r"c:\temp\shots\a.png", &excluded));
        assert!(is_excluded_path("C:/Temp/Shots/A.png", &excluded));
        assert!(is_excluded_path(r"\\?\C:\Temp\Shots\A.png", &excluded));
        assert!(!is_excluded_path(r"C:\Temp\Shots\B.png", &excluded));
        let mut list: Vec<ScoredItem> = vec![
            ScoredItem {
                item: Item {
                    fact: Fact {
                        id: ItemId::new("file", r"C:\Temp\Shots\A.png"),
                        kind: EntryKind::File,
                        name: "A.png".to_string(),
                        target: r"C:\Temp\Shots\A.png".to_string(),
                        source: "index".to_string(),
                        keywords: Vec::new(),
                    },
                    annotation: Annotation::default(),
                },
                score: 10,
            },
            ScoredItem {
                item: Item {
                    fact: Fact {
                        id: ItemId::new("file", r"C:\Temp\Shots\B.png"),
                        kind: EntryKind::File,
                        name: "B.png".to_string(),
                        target: r"C:\Temp\Shots\B.png".to_string(),
                        source: "index".to_string(),
                        keywords: Vec::new(),
                    },
                    annotation: Annotation::default(),
                },
                score: 9,
            },
        ];
        retain_excluding_paths(&mut list, &excluded);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].item.fact.name, "B.png");
    }

    #[test]
    fn caret_blink_interval_normalizes_system_values() {
        assert_eq!(caret_blink_interval_ms(0), Some(CARET_BLINK_FALLBACK_MS));
        assert_eq!(
            caret_blink_interval_ms(CARET_BLINK_INFINITE),
            None
        );
        assert_eq!(caret_blink_interval_ms(530), Some(530));
        assert_eq!(caret_blink_interval_ms(1), Some(USER_TIMER_MIN_INTERVAL_MS));
    }

    #[test]
    fn caret_timeout_stops_blinking_only_after_threshold() {
        assert!(!caret_blink_timed_out(0, 1_000_000));
        assert!(!caret_blink_timed_out(5000, 4999));
        assert!(caret_blink_timed_out(5000, 5000));
        assert!(caret_blink_timed_out(5000, 9000));
    }

    #[test]
    fn preview_buttons_do_not_overlap_and_stay_in_panel() {
        for dpi in [96u32, 120, 144, 192] {
            let l = MainLayout::compute_geometry(px(dpi, 960.0), px(dpi, 660.0), dpi, true, 264.0, true);
            let pr = l.preview.expect("preview");
            let b = l.preview_buttons(dpi, true).expect("files buttons");
            let reveal = b.reveal.expect("reveal");
            for r in [b.open, b.copy, reveal] {
                assert!(r.left >= pr.left && r.right <= pr.right, "dpi={dpi} 越界");
                assert!(r.top >= pr.top && r.bottom <= pr.bottom, "dpi={dpi} 纵向越界");
                assert!(r.right > r.left && r.bottom > r.top);
            }
            assert!(b.open.right <= b.copy.left, "dpi={dpi} 打开与复制重叠");
            assert!(b.open.bottom <= reveal.top, "dpi={dpi} 第一行与文件夹按钮重叠");
            let btns = l.preview_buttons(dpi, false).expect("normal buttons");
            assert!(btns.reveal.is_none());
            assert!(btns.open.right <= btns.copy.left, "dpi={dpi} 普通模式打开与复制重叠");
        }
    }

    #[test]
    fn walk_bounds_depth_and_skips_dependency_dirs() {
        let root = std::env::temp_dir().join(format!("ql_scan_depth_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for rel in [
            "top.exe",
            r"a\b\c\leaf.exe",
            r"a\b\c\d\deep.exe",
            r"node_modules\pkg\dep.exe",
            r".git\git.exe",
            r"venv\Scripts\tool.exe",
        ] {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"").unwrap();
        }
        let mut out = Vec::new();
        let mut budget = ScanBudget {
            visited: 0,
            max_visited: SHORTCUT_SCAN_MAX_ENTRIES,
            max_facts: SHORTCUT_SCAN_MAX_FACTS,
        };
        walk(&root, ShortcutOrigin::Extra, &mut out, 0, &mut budget);
        let names: Vec<&str> = out.iter().map(|s| s.fact.name.as_str()).collect();
        assert!(names.contains(&"top"));
        assert!(names.contains(&"leaf"));
        assert!(!names.contains(&"deep"));
        assert!(!names.contains(&"dep"));
        assert!(!names.contains(&"git"));
        assert!(!names.contains(&"tool"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn walk_respects_entry_and_fact_budgets() {
        let root = std::env::temp_dir().join(format!("ql_scan_budget_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..8 {
            std::fs::write(root.join(format!("app{i}.exe")), b"").unwrap();
        }
        let mut out = Vec::new();
        let mut entry_budget = ScanBudget { visited: 0, max_visited: 3, max_facts: 100 };
        walk(&root, ShortcutOrigin::Extra, &mut out, 0, &mut entry_budget);
        assert_eq!(entry_budget.visited, 3);
        assert_eq!(out.len(), 3);

        let mut out = Vec::new();
        let mut fact_budget = ScanBudget { visited: 0, max_visited: 100, max_facts: 2 };
        walk(&root, ShortcutOrigin::Extra, &mut out, 0, &mut fact_budget);
        assert_eq!(out.len(), 2);
        assert!(fact_budget.visited <= 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn host_of_normalizes_case_and_strips_userinfo() {
        assert_eq!(
            host_of("https://GitHub.com/Simiely/quicklaunch?tab=readme"),
            Some("github.com".to_string())
        );
        assert_eq!(
            host_of("https://user:pass@Example.COM:8443/path"),
            Some("example.com:8443".to_string())
        );
        assert_eq!(host_of("https:///nohost"), None);
        assert_eq!(host_of(""), None);
    }

    #[test]
    fn favicon_tracker_dedupes_host_and_cools_down_failures() {
        let mut tracker = FaviconTracker::default();
        // 同一 host 同时只允许一个任务
        assert!(tracker.begin("github.com"));
        assert!(!tracker.begin("github.com"));
        assert!(tracker.begin("example.com"));
        // 失败后本次运行不再自动重试；显式刷新可清除冷却
        tracker.finish("github.com", false);
        assert!(!tracker.begin("github.com"));
        tracker.finish("example.com", true);
        assert!(tracker.begin("example.com"));
        tracker.finish("example.com", true);
        tracker.clear_failure("github.com");
        assert!(tracker.begin("github.com"));
    }

    #[test]
    fn supersample_helpers_keep_logical_geometry() {
        // 96dpi 100% 缩放下至少 2x 画布；144dpi 下仍按 192dpi 逻辑画布生成。
        assert_eq!(render_dpi_for(96), 192);
        assert_eq!(render_dpi_for(144), 192);
        assert_eq!(render_dpi_for(240), 240);
        assert_eq!(render_dim(960, 96, 192), 1920);
        assert_eq!(render_dim(900, 144, 192), 1200);
        // 200% 及以上不再超采样，尺寸保持不变。
        assert_eq!(render_dim(1920, 192, 192), 1920);
        let r = scale_rect_to(
            RECT { left: 10, top: 20, right: 30, bottom: 40 },
            960,
            660,
            1920,
            1320,
        );
        assert_eq!((r.left, r.top, r.right, r.bottom), (20, 40, 60, 80));
        assert_eq!(scale_coord(32, 96, 192), 64);
    }
}
