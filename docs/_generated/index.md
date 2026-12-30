---
id: docs.generated.index
title: 生成索引
summary: 从 frontmatter 自动生成的导航；勿手改。
type: reference
kind: index
status: active
owner: "@platform"
source_type: doc
source: schema/taxonomy.json
last_reviewed: 2026-11-11
related: []
---

# 生成索引

> 生成文件，勿手改。运行 `python tools/repo-kit/generate.py --root . --write` 重建。

## 按 type

### how-to

| 页面 | kind | status | owner | tier | source |
|---|---|---|---|---|---|
| [构建、测试与发布](../release.md) | standard | active | @simiely | normal | `Cargo.toml` |
| [QuickLaunch 使用指南](../usage.md) | standard | active | @simiely | normal | `src/config.rs` |

### reference

| 页面 | kind | status | owner | tier | source |
|---|---|---|---|---|---|
| [QuickLaunch 文档索引](../index.md) | index | active | @simiely | normal | `README.md` |
| [MCP 与本地管理网页](../mcp.md) | standard | active | @simiely | normal | `src/mcp.rs` |

### explanation

| 页面 | kind | status | owner | tier | source |
|---|---|---|---|---|---|
| [QuickLaunch 架构说明](../architecture.md) | note | active | @simiely | normal | `src/main.rs` |

## Reports

| 页面 | status | owner | tier | source |
|---|---|---|---|---|
| [在线更新能力清单](../walkthrough/capabilities.md) | active | @simiely | normal | `src/updater.rs` |
| [在线更新场景走查报告（v0.3.1）](../walkthrough/report.md) | active | @simiely | normal | `src/updater.rs` |
| [在线更新场景素材与覆盖矩阵](../walkthrough/scenarios.md) | active | @simiely | normal | `docs/walkthrough/capabilities.md` |

## Pitfalls

| 坑 | severity | 症状 | applies_to | status |
|---|---|---|---|---|
| [在文件夹中显示：/select, 必须与路径分开传参](../pitfalls/explorer-reveal-select-arg.md) | high | 点击「在文件夹中显示」后打开 Desktop 或 Documents，而不是目标文件夹。 | `docs.architecture` | resolved |
| [启动清理：更新残留只能在单实例接管之后清理](../pitfalls/update-cleanup-before-single-instance.md) | high | 用户更新下载中或已下载完成后再次双击 exe，第一实例下载报错或提示“暂存程序不存在”，update/staging 与 package.zip 被清空。 | `docs.walkthrough.capabilities`, `docs.release` | resolved |
| [更新握手：必须等主窗口与热键就绪后再写就绪标记](../pitfalls/update-handshake-before-ready.md) | high | 新版 exe 启动后初始化失败（如 state.json 损坏、窗口创建或热键注册失败），更新助手仍记录“更新完成”并删除 quicklaunch.exe.old，旧版无法自动恢复。 | `docs.walkthrough.capabilities`, `docs.release` | resolved |
| [列表点选：更新选中状态后必须重绘列表区域](../pitfalls/list-click-redraw.md) | medium | 点击结果列表任意一行，选中框仍停留在第一行或键盘上次停留的行。 | `docs.architecture` | resolved |

## 全部页面

| id | 标题 | type | kind | status |
|---|---|---|---|---|
| `docs.architecture` | [QuickLaunch 架构说明](../architecture.md) | explanation | note | active |
| `docs.index` | [QuickLaunch 文档索引](../index.md) | reference | index | active |
| `docs.mcp` | [MCP 与本地管理网页](../mcp.md) | reference | standard | active |
| `docs.pitfalls.explorer-reveal` | [在文件夹中显示：/select, 必须与路径分开传参](../pitfalls/explorer-reveal-select-arg.md) | explanation | pitfall | resolved |
| `docs.pitfalls.list-click-redraw` | [列表点选：更新选中状态后必须重绘列表区域](../pitfalls/list-click-redraw.md) | explanation | pitfall | resolved |
| `docs.pitfalls.update-cleanup-before-single-instance` | [启动清理：更新残留只能在单实例接管之后清理](../pitfalls/update-cleanup-before-single-instance.md) | explanation | pitfall | resolved |
| `docs.pitfalls.update-handshake-before-ready` | [更新握手：必须等主窗口与热键就绪后再写就绪标记](../pitfalls/update-handshake-before-ready.md) | explanation | pitfall | resolved |
| `docs.release` | [构建、测试与发布](../release.md) | how-to | standard | active |
| `docs.usage` | [QuickLaunch 使用指南](../usage.md) | how-to | standard | active |
| `docs.walkthrough.capabilities` | [在线更新能力清单](../walkthrough/capabilities.md) | reference | report | active |
| `docs.walkthrough.report` | [在线更新场景走查报告（v0.3.1）](../walkthrough/report.md) | explanation | report | active |
| `docs.walkthrough.scenarios` | [在线更新场景素材与覆盖矩阵](../walkthrough/scenarios.md) | reference | report | active |
