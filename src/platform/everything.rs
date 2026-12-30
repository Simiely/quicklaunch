//! Everything 1.5 SDK3 动态加载层。
//!
//! 官方 SDK3 提供命名管道 IPC（`\\.\PIPE\Everything IPC Session <id> (1.5a)`），
//! 相比旧版 WM_COPYDATA 更适合在后台线程做查询，并且支持一次连接执行多次搜索。
//!
//! 这里不静态链接 DLL（本机 Rust GNU 工具链没有 gcc），而是在运行时从 exe 同目录
//! 加载 `Everything3_x64.dll`；加载失败或 Everything 1.5a 未运行时返回 None，
//! 调用方自动回退到旧版 WM_COPYDATA 路径。

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::OnceLock;
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetProcAddress, LoadLibraryW};

pub struct EverythingHit {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

type FnGetLastError = unsafe extern "system" fn() -> u32;
type FnConnectW = unsafe extern "system" fn(*const u16) -> *mut c_void;
type FnDestroyClient = unsafe extern "system" fn(*mut c_void) -> i32;
type FnCreateSearchState = unsafe extern "system" fn() -> *mut c_void;
type FnDestroySearchState = unsafe extern "system" fn(*mut c_void) -> i32;
type FnSetSearchTextW = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
type FnSetSearchViewportOffset = unsafe extern "system" fn(*mut c_void, usize) -> i32;
type FnSetSearchViewportCount = unsafe extern "system" fn(*mut c_void, usize) -> i32;
type FnSearch = unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void;
type FnDestroyResultList = unsafe extern "system" fn(*mut c_void) -> i32;
type FnGetResultListViewportCount = unsafe extern "system" fn(*const c_void) -> usize;
type FnGetResultW = unsafe extern "system" fn(*const c_void, usize, *mut u16, usize) -> usize;
type FnGetResultNameW = FnGetResultW;
type FnGetResultFullPathNameW = FnGetResultW;
type FnIsFolderResult = unsafe extern "system" fn(*const c_void, usize) -> i32;

struct Api {
    get_last_error: FnGetLastError,
    connect_w: FnConnectW,
    destroy_client: FnDestroyClient,
    create_search_state: FnCreateSearchState,
    destroy_search_state: FnDestroySearchState,
    set_search_text_w: FnSetSearchTextW,
    set_search_viewport_offset: FnSetSearchViewportOffset,
    set_search_viewport_count: FnSetSearchViewportCount,
    search: FnSearch,
    destroy_result_list: FnDestroyResultList,
    get_result_list_viewport_count: FnGetResultListViewportCount,
    get_result_name_w: FnGetResultNameW,
    get_result_full_path_name_w: FnGetResultFullPathNameW,
    is_folder_result: FnIsFolderResult,
}

// 函数指针表本身不可变且只读，可安全跨线程共享。
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Option<Api>> = OnceLock::new();

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn exe_dir() -> Option<PathBuf> {
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return None;
    }
    let path = String::from_utf16_lossy(&buf[..n as usize]);
    PathBuf::from(path).parent().map(|p| p.to_path_buf())
}

unsafe fn proc_addr<T: Copy>(module: *mut c_void, name: &str) -> Option<T> {
    // GetProcAddress 接收 ANSI (PCSTR) 符号名，不是 UTF-16。
    let s: Vec<u8> = name.bytes().chain(std::iter::once(0)).collect();
    let p = GetProcAddress(module as _, s.as_ptr() as _)?;
    Some(std::mem::transmute_copy(&p))
}

fn load_api() -> Option<Api> {
    let dir = exe_dir()?;
    let dll = dir.join("Everything3_x64.dll");
    if !dll.is_file() {
        return None;
    }
    let dll_w = wide(&dll.to_string_lossy());
    let module = unsafe { LoadLibraryW(dll_w.as_ptr()) };
    if module.is_null() {
        return None;
    }
    unsafe {
        Some(Api {
            get_last_error: proc_addr(module, "Everything3_GetLastError")?,
            connect_w: proc_addr(module, "Everything3_ConnectW")?,
            destroy_client: proc_addr(module, "Everything3_DestroyClient")?,
            create_search_state: proc_addr(module, "Everything3_CreateSearchState")?,
            destroy_search_state: proc_addr(module, "Everything3_DestroySearchState")?,
            set_search_text_w: proc_addr(module, "Everything3_SetSearchTextW")?,
            set_search_viewport_offset: proc_addr(module, "Everything3_SetSearchViewportOffset")?,
            set_search_viewport_count: proc_addr(module, "Everything3_SetSearchViewportCount")?,
            search: proc_addr(module, "Everything3_Search")?,
            destroy_result_list: proc_addr(module, "Everything3_DestroyResultList")?,
            get_result_list_viewport_count: proc_addr(
                module,
                "Everything3_GetResultListViewportCount",
            )?,
            get_result_name_w: proc_addr(module, "Everything3_GetResultNameW")?,
            get_result_full_path_name_w: proc_addr(
                module,
                "Everything3_GetResultFullPathNameW",
            )?,
            is_folder_result: proc_addr(module, "Everything3_IsFolderResult")?,
        })
    }
}

fn api() -> Option<&'static Api> {
    API.get_or_init(load_api).as_ref()
}

/// 是否随 exe 提供了 SDK3 DLL（用于设置页/诊断展示，不代表 Everything 正在运行）。
pub fn sdk3_dll_present() -> bool {
    api().is_some()
}

struct ClientGuard<'a> {
    api: &'a Api,
    client: *mut c_void,
}
impl Drop for ClientGuard<'_> {
    fn drop(&mut self) {
        if !self.client.is_null() {
            unsafe {
                (self.api.destroy_client)(self.client);
            }
        }
    }
}

struct StateGuard<'a> {
    api: &'a Api,
    state: *mut c_void,
}
impl Drop for StateGuard<'_> {
    fn drop(&mut self) {
        if !self.state.is_null() {
            unsafe {
                (self.api.destroy_search_state)(self.state);
            }
        }
    }
}

struct ListGuard<'a> {
    api: &'a Api,
    list: *mut c_void,
}
impl Drop for ListGuard<'_> {
    fn drop(&mut self) {
        if !self.list.is_null() {
            unsafe {
                (self.api.destroy_result_list)(self.list);
            }
        }
    }
}

unsafe fn get_result_wstr(
    list: *mut c_void,
    idx: usize,
    f: FnGetResultW,
) -> String {
    let mut buf = vec![0u16; 1024];
    loop {
        let n = f(list, idx, buf.as_mut_ptr(), buf.len());
        if n == 0 {
            return String::new();
        }
        if n < buf.len() {
            return String::from_utf16_lossy(&buf[..n]);
        }
        // 极长路径：按返回长度扩容重试（最多一次到 32768）
        let want = (n + 1).min(32768);
        if want <= buf.len() {
            return String::from_utf16_lossy(&buf[..n.min(buf.len() - 1)]);
        }
        buf.resize(want, 0);
    }
}

/// 通过 SDK3 执行一组查询（原查询 + 通配缩写查询），返回合并去重后的命中。
///
/// - 返回 `None`：DLL 不存在或无法连接 Everything 1.5a 管道，调用方回退旧版 IPC。
/// - 返回 `Some(Ok(hits))`：至少一次查询成功。
/// - 返回 `Some(Err(msg))`：已连接但查询失败。
pub fn search_queries(queries: &[(String, usize)]) -> Option<Result<Vec<EverythingHit>, String>> {
    let api = api()?;
    if queries.is_empty() {
        return Some(Ok(Vec::new()));
    }
    let client = unsafe {
        let mut c = (api.connect_w)(std::ptr::null());
        if c.is_null() {
            let inst = wide("1.5a");
            c = (api.connect_w)(inst.as_ptr());
        }
        if c.is_null() {
            return None;
        }
        ClientGuard { api, client: c }
    };

    let mut out: Vec<EverythingHit> = Vec::new();
    let mut any_ok = false;
    let mut last_err: Option<String> = None;

    for (query, limit) in queries {
        let count = (*limit).max(1).min(2000);
        unsafe {
            let state = (api.create_search_state)();
            if state.is_null() {
                last_err = Some("Everything SDK3 创建搜索状态失败".to_string());
                continue;
            }
            let state_guard = StateGuard { api, state };
            let qw = wide(query);
            if (api.set_search_text_w)(state_guard.state, qw.as_ptr()) == 0 {
                last_err = Some("Everything SDK3 设置搜索词失败".to_string());
                continue;
            }
            (api.set_search_viewport_offset)(state_guard.state, 0);
            (api.set_search_viewport_count)(state_guard.state, count);
            let list = (api.search)(client.client, state_guard.state);
            if list.is_null() {
                let code = (api.get_last_error)();
                last_err = Some(format!("Everything 搜索失败（错误码 0x{code:08X}）"));
                continue;
            }
            let list_guard = ListGuard { api, list };
            let n = (api.get_result_list_viewport_count)(list_guard.list).min(count);
            for i in 0..n {
                let name = get_result_wstr(list_guard.list, i, api.get_result_name_w);
                let path = get_result_wstr(
                    list_guard.list,
                    i,
                    api.get_result_full_path_name_w,
                );
                if name.is_empty() && path.is_empty() {
                    continue;
                }
                let full = if !path.is_empty() {
                    path
                } else {
                    name.clone()
                };
                out.push(EverythingHit {
                    name: if name.is_empty() {
                        full.clone()
                    } else {
                        name
                    },
                    path: full,
                    is_dir: (api.is_folder_result)(list_guard.list, i) != 0,
                });
            }
            any_ok = true;
        }
    }

    if any_ok {
        Some(Ok(out))
    } else {
        Some(Err(last_err.unwrap_or_else(|| "Everything 搜索失败".to_string())))
    }
}
