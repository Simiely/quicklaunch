---
id: docs.index
title: QuickLaunch 文档索引
summary: QuickLaunch 人工导航：使用、MCP、架构、发布验收与踩坑记录。
type: reference
kind: index
status: active
owner: "@simiely"
topics: [governance]
source_type: doc
source: README.md
last_reviewed: 2026-12-30
related: []
---
# QuickLaunch 文档索引

本页是人工导航；完整页面索引由生成器产出，见 [生成索引](_generated/index.md)。

## 开始

- [README](../README.md) — 项目简介、特性、快速开始与本地门禁
- [使用指南](usage.md) — 热键、双后端、排序、预览与设置
- [MCP 与本地管理](mcp.md) — stdio MCP 工具、本地网页与安全边界

## 维护与开发

- [架构说明](architecture.md) — 模块边界、数据流与持久化
- [发布与验证](release.md) — 构建、测试、本地门禁与部署步骤
- [AGENTS](../AGENTS.md) — AI / 维护者入口
- [DEVELOPMENT](../DEVELOPMENT.md) — 项目概览与关键问题

## Pitfalls

- [在文件夹中显示参数](pitfalls/explorer-reveal-select-arg.md) — `/select,` 必须独立成参
- [列表点选不重绘](pitfalls/list-click-redraw.md) — 状态更新后要显式重绘

## 边界

不要在这里复制完整页面清单；生成索引与反链由 `tools/repo-kit/generate.py` 产出。