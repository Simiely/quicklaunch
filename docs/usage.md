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
last_reviewed: 2026-12-30
related: ["docs.mcp:see-also"]
---
# QuickLaunch 使用指南

本页是 QuickLaunch 日常使用的权威入口。配置键以 `src/config.rs` 为准。

## 启动与便携数据

- 直接运行 `quicklaunch.exe`，程序常驻系统托盘。首次启动会在 exe 同目录创建 `config.toml`。
- 配置、索引和缓存都保持在 exe 所在目录（便携模式）：
  - `config.toml`：热键、扫描路径、最大结果数、文件后端、窗口效果、详情/预览开关、Agent 开关
  - `catalog.json`：条目事实与注解层（标签、备注、显示名、分组、置顶、隐藏、排序权重）
  - `urls.json`：网址书签
  - `icons/`：网址 favicon 缓存
  - `preview.html` / `reload.signal`：卡片预览与热重载信号
- 迁移机器时把 exe、`Everything3_x64.dll`（如需 Everything 后端）和这些数据文件一起复制即可。

## 热键与窗口

- 默认全局热键：`Win + Alt + Space`。如果组合键已被其他程序注册，会退回低层键盘钩子处理（此时会占用该热键）。
- 再次按热键隐藏窗口；`Esc` 隐藏；回车或双击启动选中条目；方向键移动选中项。
- 托盘图标：左键切换显示/隐藏；右键菜单提供打开搜索、锁定常显、设置、管理网页与退出。

## 两种检索模式

窗口顶部有「应用与网址」和「本地文件」两个 Tab：

### 应用与网址

- 扫描开始菜单、桌面与附加目录的 `.lnk` / `.exe` 快捷方式，以及 `urls.json` 中的网址。
- 检索字段：显示名、标签、备注、来源关键词；支持中文名称与拼音/首字母检索。
- 条目注解：标签、备注、分组、收藏置顶、隐藏、排序权重；可通过 MCP 或设置窗口维护。
- 输入框下方的旧提示词按钮已删除；详见 [MCP 与本地管理](mcp.md)。

### 本地文件

- 通过 Arke 或 Everything 官方 SDK 查询文件，不直接读取索引数据库。
- `search.file_backend`：
  - `arke`：默认后端；可用 `auto_start_arke = true` 在启动时后台拉起 Arke。
  - `everything`：使用 Everything 客户端；需客户端后台运行，并把 `third_party/Everything/Everything3_x64.dll` 放在 exe 同目录。
  - `auto`：优先 Everything，失败回退 Arke。
- `everything_path` / `arke_path` 留空时自动查找默认安装目录；也可手动填写可执行文件路径。
- 结果排序在输入框右侧「排序：…」选择：相关度（默认）、名称、修改日期（最新优先）、创建日期（最新优先）、大小（最大优先）；对应配置 `search.file_sort`：`relevance` / `name` / `modified` / `created` / `size`。
- 鼠标点选、方向键选择、双击或「打开」按钮启动/打开文件；「在文件夹中显示」定位并选中目标文件。

## 详情与预览

- 右侧面板显示条目详情与只读预览（图片、文本、文件信息等）。
- `Ctrl+D` 切换右侧详情/预览面板显隐；中间分界线可拖动；底部「锁定」可常显窗口。
- 窗口效果在设置中选择：默认「无玻璃效果（纯深色）」，可选「旧版亚克力（模糊）」。

## 设置窗口

- 设置窗口分三页：**基本设置** / **网址书签** / **Agent 与网页**。
- 左侧显示当前版本号（如 `v0.2.5`），右上角关闭窗口。
- 「基本设置」可调整热键、最大结果数、扫描来源、附加扫描目录、窗口效果和是否显示详情。
- 「Agent 与网页」可开关 Agent 接入（MCP）并打开本地管理网页。

## 相关文档

- [MCP 与本地管理](mcp.md)
- [发布与验证](release.md)
- [架构说明](architecture.md)