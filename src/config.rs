//! 配置外置：热键、扫描路径、检索上限等纯文本配置，不硬编码进逻辑（配置外置原则）。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 应用本地数据根目录：Windows 为 `%LOCALAPPDATA%\quicklaunch`（非 Windows 为 `./data/quicklaunch`）。
/// 按配置同步标准 v1，可同步配置放在其 `config\` 子目录，`secrets\` 永久不同步。
pub fn data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(v) = std::env::var_os("LOCALAPPDATA") {
            if !v.is_empty() {
                return PathBuf::from(v).join("quicklaunch");
            }
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            if !home.is_empty() {
                return PathBuf::from(home)
                    .join("AppData")
                    .join("Local")
                    .join("quicklaunch");
            }
        }
        PathBuf::from("data").join("quicklaunch")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("./data/quicklaunch")
    }
}

/// 可同步配置目录：`%LOCALAPPDATA%\quicklaunch\config\`，配置文件与网址数据保存在同一目录。
pub fn config_dir() -> PathBuf {
    data_dir().join("config")
}

/// 凭据目录：`%LOCALAPPDATA%\quicklaunch\secrets\`，按同步标准永久不同步。
pub fn secrets_dir() -> PathBuf {
    data_dir().join("secrets")
}

/// 程序安装目录（quicklaunch.exe 所在目录），用于清单文件与自更新，不属于同步配置目录。
pub fn install_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.to_path_buf();
        }
    }
    PathBuf::from(".")
}

/// 配置同步标准 v1 清单：放在安装根目录（与 quicklaunch.exe 同级）。
pub const CONFIG_SYNC_MANIFEST: &str = include_str!("../config-sync.manifest.json");

/// 确保安装根目录存在标准清单（旧版 exe 同目录升级后也能被软件管理器识别）。
pub fn ensure_config_sync_manifest() {
    let _ = ensure_config_sync_manifest_in(&install_dir());
}

fn ensure_config_sync_manifest_in(dir: &std::path::Path) -> std::io::Result<()> {
    let path = dir.join("config-sync.manifest.json");
    if std::fs::read_to_string(&path).ok().as_deref() == Some(CONFIG_SYNC_MANIFEST) {
        return Ok(());
    }
    std::fs::write(path, CONFIG_SYNC_MANIFEST)
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct HotkeyConfig {
    /// 修饰键：Alt / Ctrl / Shift / Win。
    pub modifiers: Vec<String>,
    /// 主键，如 "Space"、"K"。
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct ScanConfig {
    pub start_menu: bool,
    pub desktop: bool,
    /// 用户手动添加的文件夹（递归扫描其中的快捷方式 / 程序）。
    pub extra_folders: Vec<String>,
    /// 网址条目的本地数据文件路径（相对配置目录）。
    pub url_file: String,
}

/// 本地文件检索后端：自动（优先 Everything，失败回退 Arke）/ 仅 Everything / 仅 Arke。
/// 默认使用 Arke（用户确认 Arke 在本机检索体验更好）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileBackend {
    Auto,
    Everything,
    Arke,
}

impl Default for FileBackend {
    fn default() -> Self {
        Self::Arke
    }
}

impl FileBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Everything => "everything",
            Self::Arke => "arke",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Some(Self::Auto),
            "everything" | "everything1.5a" | "everything_1.5a" => Some(Self::Everything),
            "arke" => Some(Self::Arke),
            _ => None,
        }
    }
}

/// 本地文件检索结果的排序方式。
/// 默认保持相关度排序；其余排序在统一召回池中去重、筛选后再排序并截断。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FileSort {
    /// 相关度（默认，保持统一打分排序）。
    #[default]
    Relevance,
    /// 名称升序（A→Z）。
    Name,
    /// 修改日期，最新优先。
    #[serde(alias = "date_modified", alias = "modified_date", alias = "mtime")]
    Modified,
    /// 创建日期，最新优先。
    #[serde(alias = "date_created", alias = "created_date", alias = "ctime", alias = "birthtime")]
    Created,
    /// 文件大小，最大优先。
    Size,
}

impl FileSort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::Name => "name",
            Self::Modified => "modified",
            Self::Created => "created",
            Self::Size => "size",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "relevance" | "default" | "" => Some(Self::Relevance),
            "name" => Some(Self::Name),
            "modified" | "date_modified" | "modified_date" | "mtime" => Some(Self::Modified),
            "created" | "date_created" | "created_date" | "ctime" | "birthtime" => {
                Some(Self::Created)
            }
            "size" => Some(Self::Size),
            _ => None,
        }
    }
}

/// 最大结果数允许范围：1–1000（Arke 单次 IPC 查询上限为 1000）。
/// 配置加载时统一收敛到该范围，避免手工改大后后端池上限出现非法 clamp。
pub const MAX_RESULTS_LIMIT: usize = 1000;
pub const DEFAULT_MAX_RESULTS: usize = 30;

pub fn clamp_max_results(value: usize) -> usize {
    value.clamp(1, MAX_RESULTS_LIMIT)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    pub max_results: usize,
    /// 本地文件检索后端。默认 Arke；可选 auto（优先 Everything，失败回退 Arke）/ everything。
    pub file_backend: FileBackend,
    /// Everything.exe 路径；留空则自动查找默认安装目录（含 Everything 1.5a）。
    pub everything_path: String,
    /// arke.exe 路径；留空则自动查找默认安装目录（%LOCALAPPDATA%\\Programs\\Arke）。
    pub arke_path: String,
    /// 启动器启动时是否用 `arke.exe --background` 在后台拉起 Arke（不弹窗口）。
    pub auto_start_arke: bool,
    /// 本地文件搜索时若 Everything 未运行，是否自动用 `-startup` 在后台拉起。
    pub auto_start_everything: bool,
    /// 本地文件结果排序方式；默认相关度。
    #[serde(default)]
    pub file_sort: FileSort,
    /// 是否在本地搜索结果中保留网络驱动器 / UNC 共享路径；默认关闭（不加载网络驱动器结果）。
    pub include_network_drives: bool,
    /// 本地文件搜索结果黑名单：右键排除的完整路径，默认不显示。
    pub excluded_paths: Vec<String>,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            max_results: DEFAULT_MAX_RESULTS,
            file_backend: FileBackend::Arke,
            everything_path: String::new(),
            arke_path: String::new(),
            auto_start_arke: true,
            auto_start_everything: false,
            file_sort: FileSort::Relevance,
            include_network_drives: false,
            excluded_paths: Vec::new(),
        }
    }
}

/// 窗口模糊效果：默认无玻璃（纯深色），可选旧版亚克力模糊。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GlassMode {
    /// 默认：不透明纯深色。
    #[default]
    #[serde(alias = "solid")]
    None,
    /// 旧版亚克力模糊（SetWindowCompositionAttribute，ACCENT_ENABLE_ACRYLICBLURBEHIND）。
    /// 旧配置里曾出现过的其它模糊方案名统一归一为旧版亚克力。
    #[serde(
        alias = "legacy_acrylic",
        alias = "acrylic",
        alias = "acrylic_sca",
        alias = "blur",
        alias = "mica",
        alias = "mica_alt"
    )]
    LegacyAcrylic,
}

/// 旧版亚克力默认叠色：深灰蓝 + 约 90% 不透明度（#RRGGBBAA）。
pub const DEFAULT_GLASS_TINT: &str = "#14171CE6";

/// 解析磨砂主题色：支持 `#RRGGBB`（不透明）与 `#RRGGBBAA`，返回 AABBGGRR。
pub fn parse_glass_tint(raw: &str) -> Option<u32> {
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() != 6 && hex.len() != 8 {
        return None;
    }
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()? as u32;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()? as u32;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()? as u32;
    let a = if hex.len() == 8 {
        u8::from_str_radix(&hex[6..8], 16).ok()? as u32
    } else {
        0xFF
    };
    Some((a << 24) | (b << 16) | (g << 8) | r)
}

/// 窗口外观设置：模糊效果开关 + 可自定义的磨砂主题色（含透明度）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub glass: GlassMode,
    /// `#RRGGBBAA`；默认深灰蓝 + 约 90% 不透明度，减轻亮色壁纸上的文字灰边。
    pub glass_tint: String,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            glass: GlassMode::None,
            glass_tint: DEFAULT_GLASS_TINT.to_string(),
        }
    }
}

impl AppearanceConfig {
    /// 传给旧版亚克力 AccentPolicy 的 AABBGGRR；非法值回退默认主题色。
    pub fn glass_tint_argb(&self) -> u32 {
        parse_glass_tint(&self.glass_tint)
            .or_else(|| parse_glass_tint(DEFAULT_GLASS_TINT))
            .unwrap_or(0xE61C_1714)
    }
}

/// 界面显示选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// 结果列表是否显示详情第二行（路径/网址 + 标签/备注）。可随时在设置中关闭。
    pub show_details: bool,
    /// 是否在右侧显示详情/预览面板（应用/网址详情 + 本地文件预览）。可用 Ctrl+D 临时切换显示/隐藏。
    pub show_preview: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            show_details: true,
            show_preview: true,
        }
    }
}

/// 系统启动行为：登录 Windows 时自动在后台启动 QuickLaunch（写入当前用户 Run 启动项）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartupConfig {
    pub with_windows: bool,
}

impl Default for StartupConfig {
    fn default() -> Self {
        Self { with_windows: true }
    }
}

/// Agent 接入总开关：关闭后 `quicklaunch mcp` 拒绝所有请求。
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    pub enabled: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    #[allow(dead_code)]
    pub hotkey: HotkeyConfig,
    pub scan: ScanConfig,
    pub search: SearchConfig,
    /// 窗口模糊效果；旧配置没有 [appearance] 段时默认无玻璃（纯深色）。
    #[serde(default)]
    pub appearance: AppearanceConfig,
    /// 界面显示选项（详情行等）；旧配置没有 [ui] 段时默认显示详情。
    #[serde(default)]
    pub ui: UiConfig,
    /// 系统启动行为；旧配置没有 [startup] 段时默认随 Windows 启动。
    #[serde(default)]
    pub startup: StartupConfig,
    /// 旧版 config.toml 没有 [agent] 段时默认开启，保持兼容。
    #[serde(default)]
    pub agent: AgentConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: HotkeyConfig {
                // 设计热键为 Win+Alt+Space；若该组合被系统或其它程序注册（RegisterHotKey 返回 1409），
                // 启动器会自动退回 WH_KEYBOARD_LL 低层钩子截获同一组合。
                modifiers: vec!["Win".to_string(), "Alt".to_string()],
                key: "Space".to_string(),
            },
            scan: ScanConfig {
                start_menu: true,
                desktop: true,
                extra_folders: Vec::new(),
                url_file: "urls.json".to_string(),
            },
            search: SearchConfig::default(),
            appearance: AppearanceConfig::default(),
            ui: UiConfig::default(),
            startup: StartupConfig::default(),
            agent: AgentConfig { enabled: true },
        }
    }
}

impl Config {
    /// 从 TOML 文件加载；文件缺失或解析失败时返回错误，不静默回退吞掉配置问题。
    pub fn load(path: &PathBuf) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("读取配置失败 {path:?}: {e}"))?;
        let cfg: Config = toml::from_str(&text).map_err(|e| format!("解析配置失败: {e}"))?;
        let mut cfg = cfg;
        cfg.search.max_results = clamp_max_results(cfg.search.max_results);
        Ok(cfg)
    }

    /// 写回 config.toml（先写临时文件再替换，保证原子性）。
    pub fn save(&self, path: &PathBuf) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| format!("序列化配置失败: {e}"))?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("写入临时文件失败: {e}"))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("替换配置文件失败: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_results_clamp_allows_up_to_1000() {
        assert_eq!(clamp_max_results(0), 1);
        assert_eq!(clamp_max_results(30), 30);
        assert_eq!(clamp_max_results(200), 200);
        assert_eq!(clamp_max_results(500), 500);
        assert_eq!(clamp_max_results(MAX_RESULTS_LIMIT), MAX_RESULTS_LIMIT);
        assert_eq!(clamp_max_results(5000), MAX_RESULTS_LIMIT);
    }

    #[test]
    fn old_config_without_agent_section_defaults_enabled() {
        let old = r#"
[hotkey]
modifiers = ["Win", "Alt"]
key = "Space"

[scan]
start_menu = true
desktop = true
extra_folders = []
url_file = "urls.json"

[search]
max_results = 30
"#;
        let cfg: Config = toml::from_str(old).expect("old config should parse");
        assert!(cfg.agent.enabled);
        assert!(cfg.ui.show_details);
        assert!(cfg.startup.with_windows);
        // 旧配置没有本地检索后端字段：默认使用 Arke 并自动后台启动 Arke；Everything 自动启动默认关闭。
        assert_eq!(cfg.search.file_backend, FileBackend::Arke);
        assert!(cfg.search.auto_start_arke);
        assert!(!cfg.search.auto_start_everything);
        assert!(cfg.ui.show_preview);
        assert!(cfg.search.everything_path.is_empty());
        assert!(cfg.search.arke_path.is_empty());
        assert_eq!(cfg.search.file_sort, FileSort::Relevance);
        assert!(!cfg.search.include_network_drives);
        assert!(cfg.search.excluded_paths.is_empty());
    }

    #[test]
    fn excluded_paths_roundtrip_through_toml() {
        let mut cfg = Config::default();
        cfg.search.excluded_paths.push(r"C:\Temp\secret.png".to_string());
        let text = toml::to_string_pretty(&cfg).expect("serialize");
        assert!(text.contains("excluded_paths"));
        let back: Config = toml::from_str(&text).expect("parse");
        assert_eq!(back.search.excluded_paths, vec![r"C:\Temp\secret.png".to_string()]);
    }

    #[test]
    fn startup_with_windows_defaults_enabled_and_roundtrips() {
        let cfg = Config::default();
        assert!(cfg.startup.with_windows);
        let text = toml::to_string_pretty(&cfg).expect("serialize");
        let back: Config = toml::from_str(&text).expect("parse");
        assert!(back.startup.with_windows);
        let mut off = cfg;
        off.startup.with_windows = false;
        let text = toml::to_string_pretty(&off).expect("serialize");
        let back: Config = toml::from_str(&text).expect("parse");
        assert!(!back.startup.with_windows);
    }

    #[test]
    fn include_network_drives_roundtrips_through_toml() {
        let mut cfg = Config::default();
        assert!(!cfg.search.include_network_drives);
        cfg.search.include_network_drives = true;
        let text = toml::to_string_pretty(&cfg).expect("serialize");
        assert!(text.contains("include_network_drives = true"));
        let back: Config = toml::from_str(&text).expect("parse");
        assert!(back.search.include_network_drives);
    }

    #[test]
    fn file_sort_roundtrips_and_parses_aliases() {
        for sort in [
            FileSort::Relevance,
            FileSort::Name,
            FileSort::Modified,
            FileSort::Created,
            FileSort::Size,
        ] {
            let mut cfg = Config::default();
            cfg.search.file_sort = sort;
            let text = toml::to_string_pretty(&cfg).expect("serialize");
            assert!(text.contains(&format!("file_sort = \"{}\"", sort.as_str())));
            let back: Config = toml::from_str(&text).expect("parse");
            assert_eq!(back.search.file_sort, sort);
            assert_eq!(FileSort::parse(sort.as_str()), Some(sort));
        }
        assert_eq!(FileSort::parse("mtime"), Some(FileSort::Modified));
        assert_eq!(FileSort::parse("date_created"), Some(FileSort::Created));
        assert_eq!(FileSort::parse("unknown"), None);
    }

    #[test]
    fn old_appearance_section_keeps_blur_but_drops_transparency() {
        let old = r#"
[hotkey]
modifiers = ["Win", "Alt"]
key = "Space"

[scan]
start_menu = true
desktop = true
extra_folders = []
url_file = "urls.json"

[search]
max_results = 30

[appearance]
glass = "legacy_acrylic"
transparency = 96

[agent]
enabled = true
"#;
        let cfg: Config = toml::from_str(old).expect("old config with appearance should parse");
        assert_eq!(cfg.appearance.glass, GlassMode::LegacyAcrylic);
        assert_eq!(cfg.appearance.glass_tint, DEFAULT_GLASS_TINT);
        assert!(cfg.ui.show_details);
        let text = toml::to_string_pretty(&cfg).expect("serialize");
        assert!(text.contains("[appearance]"));
        assert!(text.contains("glass = \"legacy_acrylic\""));
        assert!(!text.contains("transparency"));
        assert!(text.contains("[ui]"));
        assert!(text.contains("show_details = true"));

        let mut cfg_plain = Config::default();
        assert_eq!(cfg_plain.appearance.glass, GlassMode::None);
        cfg_plain.appearance.glass = GlassMode::LegacyAcrylic;
        let text = toml::to_string_pretty(&cfg_plain).expect("serialize");
        let back: Config = toml::from_str(&text).expect("parse");
        assert_eq!(back.appearance.glass, GlassMode::LegacyAcrylic);
    }

    #[test]
    fn glass_tint_parses_and_roundtrips() {
        assert_eq!(parse_glass_tint("#14171CE6"), Some(0xE61C_1714));
        assert_eq!(parse_glass_tint("14171c"), Some(0xFF1C_1714));
        assert_eq!(parse_glass_tint("#FFFFFF"), Some(0xFFFF_FFFF));
        assert_eq!(parse_glass_tint("#FFFFFF80"), Some(0x80FF_FFFF));
        assert_eq!(parse_glass_tint("#12345"), None);
        assert_eq!(parse_glass_tint("#GGGGGG"), None);

        let mut cfg = Config::default();
        assert_eq!(cfg.appearance.glass_tint, DEFAULT_GLASS_TINT);
        assert_eq!(cfg.appearance.glass_tint_argb(), 0xE61C_1714);
        cfg.appearance.glass = GlassMode::LegacyAcrylic;
        cfg.appearance.glass_tint = "#202124CC".to_string();
        let text = toml::to_string_pretty(&cfg).expect("serialize");
        assert!(text.contains("glass_tint = \"#202124CC\""));
        let back: Config = toml::from_str(&text).expect("parse");
        assert_eq!(back.appearance.glass_tint, "#202124CC");
        assert_eq!(back.appearance.glass_tint_argb(), 0xCC24_2120);
    }

    #[test]
    fn ui_show_details_roundtrips_through_toml() {
        let mut cfg = Config::default();
        assert!(cfg.ui.show_details);
        cfg.ui.show_details = false;
        cfg.ui.show_preview = false;
        let text = toml::to_string_pretty(&cfg).expect("serialize");
        assert!(text.contains("show_details = false"));
        assert!(text.contains("show_preview = false"));
        let back: Config = toml::from_str(&text).expect("parse");
        assert!(!back.ui.show_details);
        assert!(!back.ui.show_preview);
    }

    #[test]
    fn file_search_backend_roundtrips() {
        let mut cfg = Config::default();
        cfg.search.file_backend = FileBackend::Arke;
        cfg.search.arke_path = r"D:\Tools\Arke\arke.exe".to_string();
        cfg.search.auto_start_everything = false;
        cfg.search.auto_start_arke = false;
        let text = toml::to_string_pretty(&cfg).expect("serialize");
        let back: Config = toml::from_str(&text).expect("parse");
        assert_eq!(back.search.file_backend, FileBackend::Arke);
        assert_eq!(back.search.arke_path, r"D:\Tools\Arke\arke.exe");
        assert!(!back.search.auto_start_everything);
        assert!(!back.search.auto_start_arke);
        assert_eq!(FileBackend::parse("Everything"), Some(FileBackend::Everything));
        assert_eq!(FileBackend::parse("unknown"), None);
    }

    #[test]
    fn agent_switch_roundtrips_through_toml() {
        let mut cfg = Config::default();
        cfg.agent.enabled = false;
        let text = toml::to_string_pretty(&cfg).expect("serialize");
        let back: Config = toml::from_str(&text).expect("parse");
        assert!(!back.agent.enabled);
    }

    #[cfg(windows)]
    #[test]
    fn data_dir_uses_local_appdata() {
        let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
        let expected = PathBuf::from(local).join("quicklaunch");
        assert_eq!(data_dir(), expected);
        assert_eq!(config_dir(), expected.join("config"));
        assert_eq!(secrets_dir(), expected.join("secrets"));
        assert_ne!(data_dir(), install_dir());
    }

    #[test]
    fn config_sync_manifest_is_standard_v1() {
        let value: serde_json::Value =
            serde_json::from_str(CONFIG_SYNC_MANIFEST).expect("manifest json");
        assert_eq!(value["schema"], 1);
        assert_eq!(value["app_id"], "quicklaunch");
        assert!(CONFIG_SYNC_MANIFEST.len() <= 64 * 1024);
    }

    #[test]
    fn ensure_manifest_creates_and_repairs_install_manifest() {
        let dir = std::env::temp_dir().join(format!(
            "ql-manifest-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ensure_config_sync_manifest_in(&dir).unwrap();
        let path = dir.join("config-sync.manifest.json");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), CONFIG_SYNC_MANIFEST);
        std::fs::write(&path, "{broken").unwrap();
        ensure_config_sync_manifest_in(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), CONFIG_SYNC_MANIFEST);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
