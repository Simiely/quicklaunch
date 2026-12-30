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

## Pitfalls

| 坑 | severity | 症状 | applies_to | status |
|---|---|---|---|---|
| [在文件夹中显示：/select, 必须与路径分开传参](../pitfalls/explorer-reveal-select-arg.md) | high | 点击「在文件夹中显示」后打开 Desktop 或 Documents，而不是目标文件夹。 | `docs.architecture` | resolved |
| [列表点选：更新选中状态后必须重绘列表区域](../pitfalls/list-click-redraw.md) | medium | 点击结果列表任意一行，选中框仍停留在第一行或键盘上次停留的行。 | `docs.architecture` | resolved |

## 全部页面

| id | 标题 | type | kind | status |
|---|---|---|---|---|
| `docs.architecture` | [QuickLaunch 架构说明](../architecture.md) | explanation | note | active |
| `docs.index` | [QuickLaunch 文档索引](../index.md) | reference | index | active |
| `docs.mcp` | [MCP 与本地管理网页](../mcp.md) | reference | standard | active |
| `docs.pitfalls.explorer-reveal` | [在文件夹中显示：/select, 必须与路径分开传参](../pitfalls/explorer-reveal-select-arg.md) | explanation | pitfall | resolved |
| `docs.pitfalls.list-click-redraw` | [列表点选：更新选中状态后必须重绘列表区域](../pitfalls/list-click-redraw.md) | explanation | pitfall | resolved |
| `docs.release` | [构建、测试与发布](../release.md) | how-to | standard | active |
| `docs.usage` | [QuickLaunch 使用指南](../usage.md) | how-to | standard | active |
