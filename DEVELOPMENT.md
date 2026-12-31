# DEVELOPMENT.md · quicklaunch

## 项目概览

- **目标读者**：维护 QuickLaunch 的开发者与 AI。
- **解决什么问题**：在 Windows 上用一个低常驻、低内存的原生启动器统一完成应用/网址启动、Arke/Everything 本地文件检索、预览与 MCP 卡片维护。
- **不做什么**：不引入 WebView/Electron 浏览器进程树；不直接读取 Everything 私有数据库；不通过 MCP 启动目标程序。

## 架构说明

依赖方向单向：`core`（纯逻辑）← `provider`（来源采集）← `repository`（统一状态仓库）→ `platform`（Win32 隔离）→ `ui`（结果渲染）；`mcp` 与 `web` 是并列的外围接口。源码结构：

```text
src/
├── main.rs            入口：参数路由（mcp）/ 单实例 / Repository 加载与同步 / 平台启动
├── config.rs          配置结构与默认值（持久化拆分为 config/settings.json 与 config/urls.json）
├── repository.rs      统一状态仓库：config 文件与本机 local-state.json 事务、原子替换、.bak、跨进程锁、旧数据导入
├── mcp.rs             标准 MCP stdio 服务（查询/写入/配置/网址/预览/导入）
├── web.rs             本地管理网页（127.0.0.1:47820–47829，/api/data，5 秒刷新）
├── core/              纯逻辑：item / provider / catalog / query / preview
├── provider/          来源：shortcuts / urls / everything / arke
├── platform/          Win32：win.rs（界面、热键、托盘、窗口效果、检索后端、预览）、everything.rs、winres.rs
├── ui/                Render trait 与无 Windows 时的文本壳
└── assets/            app.ico
```

### 关键数据流

1. **启动**：`Repository::load` 读取 `%LOCALAPPDATA%\quicklaunch\config\settings.json`、`config\urls.json` 与本机 `local-state.json`；首次启动自动从旧版 exe 同目录的 `state.json` 或 `config.toml`/`urls.json`/`catalog.json` 迁移并保留旧文件；启动时在 exe 同目录确保 `config-sync.manifest.json`。扫描快捷方式与网址后进入 Win32 消息循环。
2. **查询**：输入框文本进入统一查询管道；应用/网址走内存 Catalog，本地文件走 Arke 或 Everything 后端并返回文件候选；排序在完整候选池上去重、筛选、排序后截断到 `max_results`；非相关度排序的元数据 stat 在后台 worker 执行。
3. **预览**：右侧详情面板显示文件信息、PNG/文本等只读预览；`Ctrl+D` 显隐，中间分界线可拖动。
4. **外部写入**：MCP 或本地管理网页修改配置/网址/注解后通过 `Repository::update` 事务提交并写 `reload.signal`；运行中实例的 800ms 定时器检测并热重载。
5. **持久化**：配置与网址按功能拆分到 `config/settings.json`、`config/urls.json`（同目录供配置同步），本机快捷方式等留在 `local-state.json`；写入使用命名互斥锁串行、唯一临时文件、`sync_all`、`ReplaceFileW` 原子替换并保留 `.bak`。配置同步目录固定为 `%LOCALAPPDATA%\quicklaunch\config\`，`secrets\`、`local-state.json`、`icons/`、`usage.json`、`preview.html`、`reload.signal` 均不同步。

### 边界与约束

- `core/` 不依赖 Win32 / UI 类型，保证可在非 Windows 环境跑核心单测。
- 系统调用集中在 `platform/`；`win.rs` 仍较大，后续继续按职责拆分。
- 本地文件后端默认 `arke`；支持 `auto`（优先 Everything，失败回退 Arke）和 `everything`；Everything 禁止直读 `Everything.db`，主进程只用旧版 `WM_COPYDATA` IPC，不加载 `Everything3_x64.dll`。
- Arke 命名管道使用重叠 I/O（`FILE_FLAG_OVERLAPPED` + 事件分片等待 + 截止时间 + 代际取消），默认超时 1200ms；Everything 旧版回复有 2000ms watchdog。
- 低层键盘钩子运行在专用消息线程，回调只做 O(1) 修饰键判断并 `PostMessageW`。
- 运行数据（`%LOCALAPPDATA%\quicklaunch\` 下的 `config\`、`local-state.json`、`icons/`、`usage.json`、`preview.html`、`reload.signal`）不入仓库。
- 第三方 DLL 来源与许可证见 [third_party/Everything/README.md](third_party/Everything/README.md)。

## 关键问题与方案

### 问题：在文件夹中显示打开了桌面或文档而不是目标目录

**TL;DR**：`explorer.exe /select,"路径"` 作为单个参数传给 Rust `Command` 时被二次转义，explorer 解析失败回退到默认目录。

- 问题：点击「在文件夹中显示」后打开 `Desktop` / `Documents`，有时正好是旧目录。
- 根因：`Command::arg(format!("/select,\"{}\"", path))` 生成带引号的单参数，Rust 再对引号转义。
- 解决：抽出 `explorer_reveal_command`，使用 `.arg("/select,").arg(path)` 两个独立参数；新增单测验证参数分离。
- 预防：所有 Windows shell 参数拼接都用真实子进程测试无空格与含空格路径；详见 [docs/pitfalls/explorer-reveal-select-arg.md](docs/pitfalls/explorer-reveal-select-arg.md)。

### 问题：鼠标点选结果行后选中框不移动

**TL;DR**：选中索引已更新，但列表区域没有失效重绘，画面仍显示旧选中行。

- 问题：点击第 4 行，选中框仍停在第 1 行或键盘上次停留的行。
- 根因：`select_list_row` 只更新状态，没有让 Win32 列表区域无效化重绘。
- 解决：在 `select_list_row` 末尾调用 `invalidate_list_region(app)`；鼠标点选、滚轮后点选、方向键切换均实测跟随。
- 预防：任何自绘列表状态变化都同时考虑数据状态与重绘区域；详见 [docs/pitfalls/list-click-redraw.md](docs/pitfalls/list-click-redraw.md)。

### 问题：本地文件长列表滚动卡顿与不刷新

**TL;DR**：检索/预览/排序的同步工作留在 UI 线程上，长距离连续滚动会阻塞刷新；按统一异步检索与最小重绘范围修复，而不是逐场景打补丁。

- 问题：PNG/大结果集下持续向下滚动越来越卡，甚至停止刷新。
- 根因：本地文件后端的查询、结果整形、缩略图/预览和重绘在界面线程同步执行，叠加长列表重复工作。
- 解决：统一异步检索管线与滚动重绘节流；排序对完整候选池一次重排后再截断；覆盖匀速、快速、忽快忽慢滚动与 Arke/Everything 双后端验证。
- 预防：新增长列表相关功能先测持续滚动路径与刷新，不在绘制/滚动回调里做同步 I/O 或重计算。

> 一坑一篇的细节见 [docs/pitfalls](docs/index.md#pitfalls)；跨项目复用的内容在收尾时提炼到 knowledge-base 用户库。