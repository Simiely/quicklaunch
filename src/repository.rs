//! 统一状态仓库：所有可变状态收口到 exe 同目录的 `state.json`。
//!
//! 目标：
//! - 单文件事务：配置、网址、Catalog 一次原子替换，避免多文件写一半；
//! - 跨进程锁：GUI / MCP / 外部工具不会拿旧副本互相覆盖；
//! - 严格解析：损坏文件保留原样并报错，绝不空数据覆盖；
//! - 自动迁移：首次启动从旧的 `config.toml` / `urls.json` / `catalog.json` 导入；
//! - 唯一变更通知：写入成功后统一更新 `reload.signal`。

use crate::config::{data_dir, Config, MAX_RESULTS_LIMIT};
use crate::core::{Catalog, EntryKind, Fact, ItemId};
use crate::provider::UrlEntry;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const STATE_SCHEMA: u32 = 1;
pub const STATE_FILE: &str = "state.json";
const LOCK_TIMEOUT_MS: u32 = 5_000;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Serialize, Deserialize)]
pub struct AppState {
    #[serde(default = "default_schema")]
    pub schema: u32,
    /// 每次成功写入递增；用于诊断与重载判断。
    #[serde(default)]
    pub revision: u64,
    pub config: Config,
    #[serde(default)]
    pub urls: Vec<UrlEntry>,
    #[serde(default)]
    pub catalog: Catalog,
}

fn default_schema() -> u32 {
    STATE_SCHEMA
}

impl AppState {
    pub fn new(config: Config) -> Self {
        Self {
            schema: STATE_SCHEMA,
            revision: 0,
            config,
            urls: Vec::new(),
            catalog: Catalog::default(),
        }
    }

    pub fn normalize(&mut self) {
        if self.schema == 0 {
            self.schema = STATE_SCHEMA;
        }
        self.config.search.max_results = self
            .config
            .search
            .max_results
            .clamp(1, MAX_RESULTS_LIMIT);
    }

    /// 用最新一次扫描结果整体对账快捷方式：新增、更新，并删除已不存在的 shortcut 来源条目。
    /// 其他来源（manual / url / 外部索引）及其注解保持不变。返回是否发生实际变化。
    pub fn reconcile_shortcuts(&mut self, facts: Vec<Fact>) -> bool {
        let keep: HashSet<ItemId> = facts.iter().map(|f| f.id.clone()).collect();
        let before = self.catalog.items.len();
        self.catalog
            .items
            .retain(|it| it.fact.source != "shortcut" || keep.contains(&it.fact.id));
        let mut changed = self.catalog.items.len() != before;
        changed |= self.catalog.upsert_facts(facts);
        changed
    }

    /// urls 是网址条目的唯一来源：事实和 tags/note 由它派生到 Catalog，其他注解保留。
    /// 返回是否发生实际变化。
    pub fn reconcile_urls(&mut self) -> bool {
        let keep: HashSet<ItemId> = self
            .urls
            .iter()
            .filter(|e| !e.url.trim().is_empty())
            .map(|e| ItemId::new("url", e.url.trim()))
            .collect();
        let before = self.catalog.items.len();
        self.catalog
            .items
            .retain(|it| it.fact.source != "url" || keep.contains(&it.fact.id));
        let mut changed = self.catalog.items.len() != before;

        for e in &self.urls {
            let url = e.url.trim();
            if url.is_empty() {
                continue;
            }
            let id = ItemId::new("url", url);
            let name = if e.name.trim().is_empty() {
                url.to_string()
            } else {
                e.name.clone()
            };
            let fact = Fact {
                id: id.clone(),
                kind: EntryKind::Url,
                name,
                target: url.to_string(),
                source: "url".to_string(),
                keywords: Vec::new(),
            };
            changed |= self.catalog.upsert_fact(fact);
            if let Some(item) = self
                .catalog
                .items
                .iter_mut()
                .find(|it| it.fact.id == id)
            {
                if item.annotation.display_name.is_some() {
                    item.annotation.display_name = None;
                    changed = true;
                }
                if item.annotation.tags != e.tags {
                    item.annotation.tags = e.tags.clone();
                    changed = true;
                }
                if item.annotation.note != e.note {
                    item.annotation.note = e.note.clone();
                    changed = true;
                }
            }
        }
        changed
    }
}

#[derive(Clone)]
pub struct Repository {
    dir: PathBuf,
}

impl Repository {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn from_data_dir() -> Self {
        Self::new(data_dir())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn state_path(&self) -> PathBuf {
        self.dir.join(STATE_FILE)
    }

    /// 读取当前状态。state.json 不存在时在锁内从旧文件迁移；旧文件损坏会报错而不是覆盖。
    pub fn load(&self) -> Result<AppState, String> {
        let path = self.state_path();
        if path.is_file() {
            return read_state_strict(&path);
        }
        let _lock = RepoLock::acquire(&self.dir)?;
        if path.is_file() {
            return read_state_strict(&path);
        }
        let state = self.import_legacy_or_default()?;
        write_state_atomic(&self.dir, &path, &state)?;
        Ok(state)
    }

    /// 在跨进程锁内读取最新状态、执行修改并原子写回，最后发出统一 reload 通知。
    /// 修改闭包返回 Err 时不写盘，保留原状态。
    pub fn update<T>(
        &self,
        f: impl FnOnce(&mut AppState) -> Result<T, String>,
    ) -> Result<T, String> {
        self.update_ex(|state| Ok((f(state)?, true)))
            .map(|(out, _)| out)
    }

    /// 同 [`update`]，但由闭包返回 `(结果, 是否实际有变化)`，并回传提交后的最新状态，
    /// 供调用方直接使用，免去写后再读一次。`changed == false` 时不写盘、不递增 revision、
    /// 不发 reload 通知。闭包返回 Err 时仍保持事务语义：不写盘。
    pub fn update_ex<T>(
        &self,
        f: impl FnOnce(&mut AppState) -> Result<(T, bool), String>,
    ) -> Result<(T, AppState), String> {
        let _lock = RepoLock::acquire(&self.dir)?;
        let path = self.state_path();
        let mut state = if path.is_file() {
            read_state_strict(&path)?
        } else {
            self.import_legacy_or_default()?
        };
        state.normalize();
        let (out, changed) = f(&mut state)?;
        state.normalize();
        state.schema = STATE_SCHEMA;
        if changed {
            state.revision = state.revision.wrapping_add(1);
            write_state_atomic(&self.dir, &path, &state)?;
            signal_reload_in(&self.dir);
        }
        Ok((out, state))
    }

    /// 无修改保存（仅用于导入/显式修复场景）；仍会递增 revision 并通知重载。
    pub fn save(&self, state: &mut AppState) -> Result<(), String> {
        let _lock = RepoLock::acquire(&self.dir)?;
        state.normalize();
        state.schema = STATE_SCHEMA;
        state.revision = state.revision.wrapping_add(1);
        write_state_atomic(&self.dir, &self.state_path(), state)?;
        signal_reload_in(&self.dir);
        Ok(())
    }

    fn import_legacy_or_default(&self) -> Result<AppState, String> {
        let cfg_path = self.dir.join("config.toml");
        let urls_path = self.dir.join("urls.json");
        let catalog_path = self.dir.join("catalog.json");
        let has_legacy = cfg_path.is_file() || urls_path.is_file() || catalog_path.is_file();
        if !has_legacy {
            return Ok(AppState::new(Config::default()));
        }

        let mut cfg = if cfg_path.is_file() {
            Config::load(&cfg_path)?
        } else {
            Config::default()
        };
        cfg.search.max_results = cfg
            .search
            .max_results
            .clamp(1, MAX_RESULTS_LIMIT);

        let actual_urls_path = {
            let configured = self.dir.join(&cfg.scan.url_file);
            if configured.is_file() || cfg.scan.url_file == "urls.json" {
                configured
            } else {
                urls_path
            }
        };
        let mut urls = if actual_urls_path.is_file() {
            let text = std::fs::read_to_string(&actual_urls_path).map_err(|e| {
                format!("读取网址文件失败（{}）：{e}", actual_urls_path.display())
            })?;
            serde_json::from_str::<Vec<UrlEntry>>(&text).map_err(|e| {
                format!("解析网址文件失败（{}）：{e}", actual_urls_path.display())
            })?
        } else {
            Vec::new()
        };

        let catalog = if catalog_path.is_file() {
            let text = std::fs::read_to_string(&catalog_path)
                .map_err(|e| format!("读取目录文件失败（{}）：{e}", catalog_path.display()))?;
            serde_json::from_str::<Catalog>(&text).map_err(|e| {
                format!("解析目录文件失败（{}）：{e}", catalog_path.display())
            })?
        } else {
            Catalog::default()
        };

        let mut state = AppState {
            schema: STATE_SCHEMA,
            revision: 0,
            config: cfg,
            urls: Vec::new(),
            catalog,
        };

        // 旧版本里 MCP update_item 可能把 URL 注解写进 catalog；迁移时先回填到 urls，
        // 避免单一来源收口时丢掉用户编辑。
        for entry in &mut urls {
            let url = entry.url.trim();
            if url.is_empty() {
                continue;
            }
            let id = ItemId::new("url", url);
            if let Some(item) = state.catalog.items.iter().find(|it| it.fact.id == id) {
                let ann = &item.annotation;
                if !ann.tags.is_empty() {
                    entry.tags = ann.tags.clone();
                }
                if ann.note.is_some() {
                    entry.note = ann.note.clone();
                }
                if let Some(name) = ann.display_name.as_deref() {
                    if !name.trim().is_empty() {
                        entry.name = name.to_string();
                    }
                }
            }
        }
        state.urls = urls;
        state.reconcile_urls();
        state.normalize();
        Ok(state)
    }
}

fn read_state_strict(path: &Path) -> Result<AppState, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读取状态文件失败（{}）：{e}", path.display()))?;
    let mut state: AppState = serde_json::from_str(&text)
        .map_err(|e| format!("解析状态文件失败（{}）：{e}", path.display()))?;
    state.normalize();
    Ok(state)
}

fn tmp_path_for(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(STATE_FILE);
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!("{name}.{}.{}.tmp", std::process::id(), n))
}

fn write_state_atomic(dir: &Path, path: &Path, state: &AppState) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建数据目录失败: {e}"))?;
    let tmp = tmp_path_for(path);
    let result = (|| -> Result<(), String> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("创建临时状态文件失败（{}）：{e}", tmp.display()))?;
        {
            let mut writer = BufWriter::new(file);
            serde_json::to_writer_pretty(&mut writer, state)
                .map_err(|e| format!("序列化状态失败: {e}"))?;
            writer.flush().map_err(|e| format!("写入临时状态文件失败: {e}"))?;
            let file = writer
                .into_inner()
                .map_err(|e| format!("刷新临时状态文件失败: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("同步临时状态文件失败: {e}"))?;
        }
        replace_file(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(windows)]
fn replace_file(tmp: &Path, dest: &Path) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| -> Vec<u16> {
        OsStr::new(p).encode_wide().chain(std::iter::once(0)).collect()
    };
    if !dest.exists() {
        std::fs::rename(tmp, dest).map_err(|e| {
            format!("写入状态文件失败（{}）：{e}", dest.display())
        })?;
        return Ok(());
    }
    let backup = dest.with_extension("json.bak");
    // ReplaceFileW 的备份名若已存在可能失败；先移除旧备份，原文件仍在，不会产生空窗。
    if backup.exists() {
        let _ = std::fs::remove_file(&backup);
    }
    let dest_w = wide(dest);
    let tmp_w = wide(tmp);
    let backup_w = wide(&backup);
    // REPLACEFILE_WRITE_THROUGH = 0x00000001
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::ReplaceFileW(
            dest_w.as_ptr(),
            tmp_w.as_ptr(),
            backup_w.as_ptr(),
            0x0000_0001,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok == 0 {
        let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return Err(format!(
            "原子替换状态文件失败（Win32 {err}，{}）",
            dest.display()
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(tmp: &Path, dest: &Path) -> Result<(), String> {
    if dest.exists() {
        let backup = dest.with_extension("json.bak");
        let _ = std::fs::copy(dest, &backup);
    }
    std::fs::rename(tmp, dest).map_err(|e| format!("替换状态文件失败: {e}"))
}

/// 把 reload 时间戳写入数据目录；GUI 轮询检测后从磁盘重载。
pub fn signal_reload_in(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let _ = std::fs::write(dir.join("reload.signal"), stamp.to_string());
}

// —— 跨进程互斥锁 ——

struct RepoLock {
    #[cfg(windows)]
    handle: *mut std::ffi::c_void,
    #[cfg(not(windows))]
    _guard: std::sync::MutexGuard<'static, ()>,
}

#[cfg(windows)]
impl RepoLock {
    fn acquire(dir: &Path) -> Result<Self, String> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{
            CloseHandle, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
        };
        use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
        let hash = fnv1a(dir.to_string_lossy().as_ref());
        let name = format!("Local\\QuickLaunchStateLock-{hash:016x}");
        let wide: Vec<u16> = OsStr::new(&name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
        if handle.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!("创建状态锁失败（Win32 {err}）"));
        }
        let wait = unsafe { WaitForSingleObject(handle, LOCK_TIMEOUT_MS) };
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            Ok(Self { handle })
        } else {
            let err = unsafe { GetLastError() };
            unsafe {
                CloseHandle(handle);
            }
            if wait == WAIT_TIMEOUT {
                Err("等待状态文件锁超时（其他进程正在写入）".to_string())
            } else {
                Err(format!("获取状态锁失败（{wait}，Win32 {err}）"))
            }
        }
    }
}

#[cfg(windows)]
impl Drop for RepoLock {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Threading::ReleaseMutex(self.handle);
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(not(windows))]
impl RepoLock {
    fn acquire(_dir: &Path) -> Result<Self, String> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK
            .lock()
            .map_err(|_| "状态锁已损坏".to_string())?;
        Ok(Self { _guard: guard })
    }
}

fn fnv1a(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Annotation, Item};

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "ql-repo-{tag}-{}-{}",
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn creates_state_on_first_run_and_roundtrips() {
        let dir = temp_dir("fresh");
        let repo = Repository::new(&dir);
        let mut state = repo.load().unwrap();
        assert_eq!(state.revision, 0);
        assert!(repo.state_path().is_file());

        repo.update(|s| {
            s.config.search.max_results = 77;
            Ok(())
        })
        .unwrap();
        let loaded = repo.load().unwrap();
        assert_eq!(loaded.config.search.max_results, 77);
        assert_eq!(loaded.revision, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_files_import_without_loss_and_corruption_is_kept() {
        let dir = temp_dir("legacy");
        let cfg = Config::default();
        std::fs::write(dir.join("config.toml"), toml::to_string_pretty(&cfg).unwrap()).unwrap();
        let urls = vec![UrlEntry {
            name: "旧名字".into(),
            url: "https://example.com".into(),
            tags: vec!["old".into()],
            note: None,
        }];
        std::fs::write(dir.join("urls.json"), serde_json::to_string(&urls).unwrap()).unwrap();
        let mut catalog = Catalog::default();
        catalog.add_item(
            Fact {
                id: ItemId::new("url", "https://example.com"),
                kind: EntryKind::Url,
                name: "旧名字".into(),
                target: "https://example.com".into(),
                source: "url".into(),
                keywords: vec![],
            },
            Annotation {
                display_name: Some("MCP 改名".into()),
                tags: vec!["mcp".into()],
                note: Some("保留".into()),
                ..Default::default()
            },
        );
        std::fs::write(dir.join("catalog.json"), serde_json::to_string(&catalog).unwrap()).unwrap();

        let repo = Repository::new(&dir);
        let state = repo.load().unwrap();
        let url = &state.urls[0];
        assert_eq!(url.name, "MCP 改名");
        assert_eq!(url.tags, vec!["mcp".to_string()]);
        assert_eq!(url.note.as_deref(), Some("保留"));
        let item = &state.catalog.items[0];
        assert_eq!(item.fact.name, "MCP 改名");
        assert_eq!(item.annotation.tags, vec!["mcp".to_string()]);

        // 损坏 state.json：严格报错并保留原文件内容。
        std::fs::write(repo.state_path(), "{broken").unwrap();
        assert!(repo.load().is_err());
        assert_eq!(std::fs::read_to_string(repo.state_path()).unwrap(), "{broken");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_failure_does_not_modify_file() {
        let dir = temp_dir("rollback");
        let repo = Repository::new(&dir);
        repo.load().unwrap();
        let before = std::fs::read_to_string(repo.state_path()).unwrap();
        let err = repo.update(|s| -> Result<(), String> {
            s.config.search.max_results = 99;
            Err("cancel".into())
        });
        assert!(err.is_err());
        let after = std::fs::read_to_string(repo.state_path()).unwrap();
        assert_eq!(before, after);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_urls_removes_deleted_urls_and_keeps_other_annotations() {
        let dir = temp_dir("urls");
        let repo = Repository::new(&dir);
        let mut state = repo.load().unwrap();
        state.urls.push(UrlEntry {
            name: "A".into(),
            url: "https://a.example".into(),
            tags: vec![],
            note: None,
        });
        state.reconcile_urls();
        state.catalog.set_annotation(
            &ItemId::new("url", "https://a.example"),
            Annotation {
                pinned: true,
                ..Default::default()
            },
        );
        state.urls.clear();
        state.reconcile_urls();
        assert!(state.catalog.items.iter().all(|i| i.fact.source != "url"));

        // 非 url 条目不受影响
        state.catalog.items.push(Item {
            fact: Fact {
                id: ItemId::new("manual", "x"),
                kind: EntryKind::Program,
                name: "X".into(),
                target: "x".into(),
                source: "manual".into(),
                keywords: vec![],
            },
            annotation: Annotation::default(),
        });
        state.reconcile_urls();
        assert_eq!(state.catalog.items.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_ex_skips_write_when_unchanged_and_reports_reconcile_change() {
        let dir = temp_dir("skip_write");
        let repo = Repository::new(&dir);
        repo.load().unwrap();
        let before_text = std::fs::read_to_string(repo.state_path()).unwrap();
        let before_meta = std::fs::metadata(repo.state_path()).unwrap().modified().unwrap();
        let (_, state) = repo
            .update_ex(|s| {
                let mut changed = s.reconcile_shortcuts(Vec::new());
                changed |= s.reconcile_urls();
                Ok(((), changed))
            })
            .unwrap();
        assert_eq!(state.revision, 0);
        assert_eq!(before_text, std::fs::read_to_string(repo.state_path()).unwrap());
        assert_eq!(before_meta, std::fs::metadata(repo.state_path()).unwrap().modified().unwrap());

        // 真实变化：写入、递增 revision，并回传与磁盘一致的新状态
        let fact = Fact {
            id: ItemId::new("shortcut", "a"),
            kind: EntryKind::Program,
            name: "A".into(),
            target: "C:\\A.exe".into(),
            source: "shortcut".into(),
            keywords: vec![],
        };
        let (_, state) = repo
            .update_ex(|s| {
                let changed = s.reconcile_shortcuts(vec![fact.clone()]);
                Ok(((), changed))
            })
            .unwrap();
        assert_eq!(state.revision, 1);
        assert_eq!(state.catalog.items.len(), 1);
        // 再对账一次相同事实：不产生变化，不再次写盘
        let (_, state) = repo
            .update_ex(|s| {
                let changed = s.reconcile_shortcuts(vec![fact]);
                Ok(((), changed))
            })
            .unwrap();
        assert_eq!(state.revision, 1);
        assert_eq!(repo.load().unwrap().revision, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}