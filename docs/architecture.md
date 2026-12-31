---
id: docs.architecture
title: QuickLaunch 架构说明
summary: QuickLaunch 的模块分层、检索与持久化数据流、Win32 隔离和约束边界。
type: explanation
kind: note
status: active
owner: "@simiely"
topics: [development]
defines: architecture-overview
source_type: code
source: src/main.rs
last_reviewed: 2026-12-31
related: ["docs.release:see-also"]
---
# QuickLaunch 架构说明

## 分层与依赖

依赖方向单向：

```text
core（纯逻辑） ← provider（来源）
repository（统一状态仓库：config/+local-state）
platform（Win32 隔离） → ui（渲染）
mcp / web（外围接口，共用 repository）
```

- `src/core/`：`item`（Fact / Annotation / Item）、`provider`（SourceProvider 契约）、`catalog`（事实合并与注解黑板）、`query`（过滤→打分→排序管道）、`preview`（只读 HTML 预览与变更对照）。不依赖 Windows。
- `src/provider/`：`shortcuts`、`urls`、`everything`、`arke` 来源适配。
- `src/repository.rs`：统一状态仓库（`config/settings.json`、`config/urls.json`、`local-state.json`、schema 版本、命名锁、事务、带 `.bak` 的原子替换、旧数据导入）。
- `src/config.rs`：配置结构与默认值；数据根目录为 `%LOCALAPPDATA%\quicklaunch`（非 Windows 为 `./data/quicklaunch`），可同步配置在 `config\`，凭据目录 `secrets\` 不同步，程序目录只放 exe 与配置同步清单 `config-sync.manifest.json`。
- `src/platform/`：`win.rs`（主窗口、自绘列表/详情、预览、热键与独立钩子线程、托盘、窗口效果、本地文件检索、设置窗口）、`winres.rs`（资源/图标）；`everything.rs` 仅保留未编译使用的 SDK3 绑定，主进程不加载 DLL。
- `src/mcp.rs`：标准 MCP stdio 服务；`src/web.rs`：本地管理网页；`src/ui/mod.rs`：`Render` trait 与无 Windows 文本壳。

## 启动与查询数据流

1. `main.rs` 判断 `quicklaunch mcp` 进入 MCP；否则通过命名互斥体保证单实例。
2. `Repository::load` 读取新布局：`config\settings.json`（应用设置）、`config\urls.json`（网址书签及注解）与 `local-state.json`（本机快捷方式等非网址条目与 revision）；首次启动自动从旧版 exe 同目录的 `state.json` 或更早的 `config.toml`/`urls.json`/`catalog.json` 拆分迁移，旧文件保留不动。配置与网址同目录，便于配置同步；本机目录与缓存不参与同步。扫描快捷方式与网址后通过 `Repository::update_ex` 对账，无变化时不写盘、不发 reload，并直接复用事务回传的状态，保留现有注解；仅配置或网址内容变化时才更新对应同步文件。
3. Windows 消息循环中，输入变化触发查询：应用/网址从内存 Catalog 检索；本地文件调用 Arke 或 Everything 后端获取候选，再统一去重、筛选、排序并截断到 `max_results`。非相关度排序的元数据 stat 下放后台 worker。
4. 右侧详情面板按选中项异步加载预览；`Ctrl+D` 切换显隐；窗口效果为默认纯深色或旧版亚克力。
5. MCP / 网页通过 `Repository::update` 事务写入配置、网址或注解，成功后写 `reload.signal`；800ms 定时器检测并热重载配置、重注册热键与刷新列表。

## 约束与已知技术债

- **核心隔离**：Win32 / UI 类型不得进入 `core/`。
- **外部检索边界**：不直读 `Everything.db`；主进程 Everything 只走旧版 `WM_COPYDATA` IPC（2s watchdog），不加载 `Everything3_x64.dll`；Arke 命名管道使用重叠 I/O（总预算 1.2s、代际取消）。Everything SDK3 如确需使用，只能放外部 helper 进程。
- **配置同步**：可同步数据仅 `%LOCALAPPDATA%\quicklaunch\config\settings.json` 与 `config\urls.json`；`local-state.json`、`icons/`、`usage.json`、`preview.html`、`reload.signal` 与 `secrets/` 均不进入同步目录，运行时文件不进入 Git。
- **代码规模**：`src/platform/win.rs` 仍是后续拆分重点；`src/storage.rs` 已不再编译引用，待删除。
- **第三方**：`third_party/Everything/Everything3_x64.dll`（SDK 3.0.1.12）及其许可证说明见 [third_party/Everything/README.md](../third_party/Everything/README.md)。

## 相关

- [使用指南](usage.md)
- [发布与验证](release.md)
- [在文件夹中显示参数坑](pitfalls/explorer-reveal-select-arg.md)
- [列表点选不重绘坑](pitfalls/list-click-redraw.md)