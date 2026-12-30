---
id: docs.generated.backlinks
title: 反向链接
summary: 从 related 与 pitfall 的 applies_to 自动派生的反向链接；勿手改。
type: reference
kind: index
status: active
owner: "@platform"
source_type: doc
source: schema/taxonomy.json
last_reviewed: 2026-11-11
related: []
---

# 反向链接

> 生成文件，勿手改。方向性关系只存一侧，本页是派生结果；对称关系按规范边去重。
> `applies_to` 是 pitfall 的专用字段，可指向页面 id 或技能 name；技能没有页面可链，故只出现在目标列。

| 目标 id / 技能 | 来源 id | 关系 | 来源页面 |
|---|---|---|---|
| `docs.architecture` | [在文件夹中显示：/select, 必须与路径分开传参](../pitfalls/explorer-reveal-select-arg.md) | applies-to（反向：has-pitfall；来自 applies_to 字段） | `docs/pitfalls/explorer-reveal-select-arg.md` |
| `docs.architecture` | [列表点选：更新选中状态后必须重绘列表区域](../pitfalls/list-click-redraw.md) | applies-to（反向：has-pitfall；来自 applies_to 字段） | `docs/pitfalls/list-click-redraw.md` |
| `docs.mcp` | [QuickLaunch 使用指南](../usage.md) | see-also | `docs/usage.md` |
| `docs.release` | [QuickLaunch 架构说明](../architecture.md) | see-also | `docs/architecture.md` |
| `docs.usage` | [在文件夹中显示：/select, 必须与路径分开传参](../pitfalls/explorer-reveal-select-arg.md) | see-also | `docs/pitfalls/explorer-reveal-select-arg.md` |
| `docs.usage` | [列表点选：更新选中状态后必须重绘列表区域](../pitfalls/list-click-redraw.md) | see-also | `docs/pitfalls/list-click-redraw.md` |
