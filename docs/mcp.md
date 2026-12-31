---
id: docs.mcp
title: MCP 与本地管理网页
summary: QuickLaunch 的 stdio MCP 工具清单、配置、本地管理网页与安全边界。
type: reference
kind: standard
status: active
owner: "@simiely"
topics: [development]
defines: mcp-interface
source_type: code
source: src/mcp.rs
last_reviewed: 2026-12-31
related: []
---
# MCP 与本地管理网页

本页是 `mcp-interface` 的权威说明；实现真源为 `src/mcp.rs` 与 `src/web.rs`。

## stdio MCP 服务

- 启动方式：`quicklaunch mcp`，与启动器本体共用同一个统一状态仓库（`%LOCALAPPDATA%\quicklaunch\config\settings.json`、`config\urls.json` 与本机 `local-state.json`），不监听网络端口。
- 传输：标准 MCP stdio，每条消息一行 JSON；兼容 LSP 风格 `Content-Length` 帧头；无 `id` 的通知不回包。
- 客户端配置模板见仓库根目录 [mcp-config.json](../mcp-config.json)。Windows 下把 `command` 改成 `quicklaunch.exe` 的绝对路径，`args` 保留 `["mcp"]`。
- 关闭「设置 → Agent 与网页 → 启用 Agent 接入（MCP）」并保存后，`quicklaunch mcp` 对所有请求返回 `-32001` 拒绝；重新开启即恢复，无需重启。

## 工具清单（23 项）

### 查询（只读）

- `list_items` — 按来源 / 标签 / 分组列出卡片，可包含隐藏条目
- `search_items` — 关键词检索
- `get_item` — 按 ID 读取卡片
- `list_tags` / `list_groups` — 列出全部去重标签、单层分组
- `get_settings` / `list_urls` — 读取当前设置与网址书签

### 写入（注解层 + 人工条目）

- `create_item` — 新增卡片（`Program` / `Url` / `File`），来源标记 `manual`
- `update_item` — 修改显示名、标签、备注、分组、收藏、隐藏、排序权重；落盘后生成预览页
- `delete_item` — 彻底删除卡片（非软删除）
- `add_tag` / `remove_tag` — 增删标签
- `set_group` — 设置或清除单层分组
- `pin_item` / `unpin_item` — 收藏置顶 / 取消
- `hide_item` / `show_item` — 隐藏 / 恢复
- `import_items` — 批量导入，逐条校验后一次落盘
- `preview_item` — 生成单张卡片的只读 HTML 预览页
- `update_settings` — 修改热键、最大结果数、扫描来源与附加目录
- `add_url` / `update_url` / `delete_url` — 增删改网址书签

## 边界与持久化

- MCP 不启动程序；启动仍由启动器热键、回车或打开按钮触发。
- 来源扫描得到的 Fact 不被改写；MCP 写入落在 Annotation。
- 所有写操作先改内存 Catalog，再通过临时文件 + 原子替换落盘；配置与网址写入 `config\`，本机目录条目写入 `local-state.json`。
- MCP 或本地管理网页修改配置/网址后写 `reload.signal`，运行中的启动器约 800ms 内热重载并刷新界面。

## 本地管理网页

- 随程序启动，仅监听 `127.0.0.1`；默认端口 `47820`，被占用时依次尝试 `47820–47829`。
- 入口：设置 →「Agent 与网页」或托盘菜单「管理网页（程序与网址）」。
- 数据接口：`/api/data`（带 ETag，内容未变时返回 304）；图标接口 `/icon?f=<缓存文件名>` 直接读取缓存文件并校验 ETag。页面展示程序与网页及其标签、备注、分组、置顶/隐藏状态，支持搜索、按程序/网页筛选、复制网址或路径，每 5 秒自动刷新；仅当数据确有变化时才重建列表与图标节点。
- 安全边界：不对外网开放，无额外依赖（纯标准库 HTTP/1.1）。