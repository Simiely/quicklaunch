---
id: docs.usage
title: QuickLaunch 使用指南
summary: 热键、应用与网址模式、本地文件双后端、排序、详情预览和设置窗口的使用说明。
type: how-to
kind: standard
status: active
owner: "@simiely"
topics: [desktop]
defines: usage-guide
source_type: code
source: src/config.rs
last_reviewed: 2026-12-31
related: ["docs.mcp:see-also"]
---
# QuickLaunch 使用指南

本页是 QuickLaunch 日常使用的权威入口。配置键以 `src/config.rs` 为准。

## 启动与数据目录

- 直接运行 `quicklaunch.exe`，程序常驻系统托盘。首次启动会在 exe 同目录生成 `config-sync.manifest.json`，并把旧版数据自动迁移到 `%LOCALAPPDATA%\quicklaunch\`（旧版 exe 同目录的 `state.json` 或更早的 `config.toml`/`urls.json`/`catalog.json` 会被导入，原文件保留不动）。
- 默认开启「开机自启」：登录 Windows 时自动在后台启动并常驻托盘，启动项写入当前用户 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `QuickLaunch`，可在设置「基本设置 → 唤起与结果 → 开机自启」关闭，或通过 `startup.with_windows = false` 配置关闭。
- 可同步配置统一位于 `%LOCALAPPDATA%\quicklaunch\config\`（配置与网址在同一目录，供软件管理器配置同步使用）：
  - `settings.json`：热键、扫描路径、最大结果数、文件后端与排序、窗口效果、详情/预览开关、Agent 开关等设置
  - `urls.json`：网址书签、标签、备注、分组、置顶、隐藏与排序（与配置同目录）
  - `config-sync.manifest.json`：安装在 exe 同目录的配置同步标准 v1 清单（`schema: 1`, `app_id: "quicklaunch"`）
- 本机运行数据不进入同步目录，保存在 `%LOCALAPPDATA%\quicklaunch\`：
  - `local-state.json`：本机扫描到的快捷方式等条目及其注解（`.bak` 为上一次成功提交的备份）
  - `icons/`：网址 favicon 缓存（`host-*.ico` 为同一站点共享图标）
  - `usage.json`：使用统计；`preview.html` / `reload.signal`：卡片预览与热重载信号
  - `secrets/`：预留凭据目录，按标准永久不同步
- 迁移机器时优先用软件管理器的配置同步，或复制 `config\settings.json` 与 `config\urls.json`；Everything 后端不要求复制 DLL。

## 热键与窗口

- 默认全局热键：`Win + Alt + Space`。如果组合键已被其他程序注册，会退回低层键盘钩子处理（此时会占用该热键）。
- 再次按热键隐藏窗口；`Esc` 隐藏；回车或双击启动选中条目；方向键移动选中项。
- 托盘图标：左键切换显示/隐藏；右键菜单提供打开搜索、锁定常显、设置、管理网页与退出。

## 两种检索模式

窗口顶部有「应用与网址」和「本地文件」两个 Tab：

### 应用与网址

- 扫描开始菜单、桌面与附加目录的 `.lnk` / `.exe` 快捷方式，以及 `config\urls.json` 中的网址；附加目录最多递归 3 层，跳过隐藏/系统条目与常见依赖/构建目录，并限制单次扫描的条目与结果数。
- 检索字段：显示名、标签、备注、来源关键词；支持中文名称与拼音/首字母检索。
- 条目注解：标签、备注、分组、收藏置顶、隐藏、排序权重；可通过 MCP 或设置窗口维护。
- 输入框下方的旧提示词按钮已删除；详见 [MCP 与本地管理](mcp.md)。

### 本地文件

- 通过 Arke 或 Everything 官方 SDK 查询文件，不直接读取索引数据库。
- `search.file_backend`：
  - `arke`：默认后端；可用 `auto_start_arke = true` 在启动时后台拉起 Arke。
  - `everything`：使用 Everything 客户端；需客户端后台运行，主进程通过旧版 `WM_COPYDATA` IPC 查询，不加载 `Everything3_x64.dll`。
  - `auto`：优先 Everything，失败回退 Arke。
- `everything_path` / `arke_path` 留空时自动查找默认安装目录；也可手动填写可执行文件路径。
- 结果排序在输入框右侧「排序：…」选择：相关度（默认）、名称、修改日期（最新优先）、创建日期（最新优先）、大小（最大优先）；对应配置 `search.file_sort`：`relevance` / `name` / `modified` / `created` / `size`。
- 网络驱动器结果默认不加载：映射网络盘与 UNC 共享路径会从本地搜索结果中过滤，可在设置「本地搜索 → 网络驱动器结果」或 `search.include_network_drives = true` 开启。
- 鼠标点选、方向键选择、双击或「打开」按钮启动/打开文件；预览卡片底部「复制」按类型复制：图片复制图片数据，网址复制网址，应用/文件复制路径或启动目标；「在文件夹中显示」定位并选中目标文件。
- 结果列表右键「排除…（不再显示）」：应用/网址写入隐藏标记，本地文件路径写入 `search.excluded_paths` 黑名单，立即从当前列表移除并在下次启动后继续隐藏。
- 滚轮按 3 行步进移动选中项，选中项到达视口边缘时列表随之滚动；列表右侧提供细滚动条显示当前位置。

## 详情与预览

- 右侧面板显示条目详情与只读预览（图片、文本、文件信息等）。
- `Ctrl+D` 切换右侧详情/预览面板显隐；中间分界线可拖动；底部「锁定」可常显窗口。
- 窗口效果在设置中选择：默认「无玻璃效果（纯深色）」，可选「旧版亚克力（模糊）」。旧版亚克力支持自定义磨砂主题色 `appearance.glass_tint`（`#RRGGBBAA`，默认 `#14171CE6`，后两位为不透明度），也可在「基本设置 → 窗口与显示 → 磨砂主题色」中直接修改并即时预览。

## 设置窗口

- 设置窗口分五页：**基本设置** / **网址书签** / **Agent 与网页** / **本地搜索** / **关于与更新**。
- 左侧显示当前版本号（如 `v0.3.0`），右上角关闭窗口。
- 「基本设置」可调整热键、最大结果数、开机自启、扫描来源、附加扫描目录、窗口效果和是否显示详情。
- 「Agent 与网页」可开关 Agent 接入（MCP）并打开本地管理网页。
- 「关于与更新」可手动检查更新、查看版本说明与安装包大小、下载并安装；安装前会展示状态与进度，安装失败自动回滚；程序目录不可写时可点「手动下载」。
- 命令行 `quicklaunch --check-update`：退出码 `0` 已是最新、`3` 发现新版本、`1` 检查失败。更新助手会在 `update/apply.log` 记录替换与回滚结果；正常启动不会联网，只替换 `quicklaunch.exe`，不会改动 `%LOCALAPPDATA%\quicklaunch` 下的配置、网址与图标缓存。

## 相关文档

- [MCP 与本地管理](mcp.md)
- [发布与验证](release.md)
- [架构说明](architecture.md)