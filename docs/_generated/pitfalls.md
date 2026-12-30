---
id: docs.generated.pitfalls
title: 踩坑索引
summary: 从 kind=pitfall 页面自动生成的失败模式索引；勿手改。
type: reference
kind: index
status: active
owner: "@platform"
source_type: doc
source: schema/taxonomy.json
last_reviewed: 2026-11-11
related: []
---

# 踩坑索引

> 生成文件，勿手改。运行 `python tools/repo-kit/generate.py --root . --write` 重建。
> 每个坑的权威内容在它自己的页面；本页只做导航。

## 未解决（0）

（无）

## 已解决（4）

| 严重度 | 坑 | 症状 | scope |
|---|---|---|---|
| high | [在文件夹中显示：/select, 必须与路径分开传参](../pitfalls/explorer-reveal-select-arg.md) | 点击「在文件夹中显示」后打开 Desktop 或 Documents，而不是目标文件夹。 | `general` |
| high | [启动清理：更新残留只能在单实例接管之后清理](../pitfalls/update-cleanup-before-single-instance.md) | 用户更新下载中或已下载完成后再次双击 exe，第一实例下载报错或提示“暂存程序不存在”，update/staging 与 package.zip 被清空。 | `general` |
| high | [更新握手：必须等主窗口与热键就绪后再写就绪标记](../pitfalls/update-handshake-before-ready.md) | 新版 exe 启动后初始化失败（如 state.json 损坏、窗口创建或热键注册失败），更新助手仍记录“更新完成”并删除 quicklaunch.exe.old，旧版无法自动恢复。 | `general` |
| medium | [列表点选：更新选中状态后必须重绘列表区域](../pitfalls/list-click-redraw.md) | 点击结果列表任意一行，选中框仍停留在第一行或键盘上次停留的行。 | `general` |

## 按适用范围

### `docs.architecture`

- [在文件夹中显示：/select, 必须与路径分开传参](../pitfalls/explorer-reveal-select-arg.md)（high）
- [列表点选：更新选中状态后必须重绘列表区域](../pitfalls/list-click-redraw.md)（medium）

### `docs.release`

- [启动清理：更新残留只能在单实例接管之后清理](../pitfalls/update-cleanup-before-single-instance.md)（high）
- [更新握手：必须等主窗口与热键就绪后再写就绪标记](../pitfalls/update-handshake-before-ready.md)（high）

### `docs.walkthrough.capabilities`

- [启动清理：更新残留只能在单实例接管之后清理](../pitfalls/update-cleanup-before-single-instance.md)（high）
- [更新握手：必须等主窗口与热键就绪后再写就绪标记](../pitfalls/update-handshake-before-ready.md)（high）


## 按 scope

### `general`（4）

- [在文件夹中显示：/select, 必须与路径分开传参](../pitfalls/explorer-reveal-select-arg.md)（high）
- [启动清理：更新残留只能在单实例接管之后清理](../pitfalls/update-cleanup-before-single-instance.md)（high）
- [更新握手：必须等主窗口与热键就绪后再写就绪标记](../pitfalls/update-handshake-before-ready.md)（high）
- [列表点选：更新选中状态后必须重绘列表区域](../pitfalls/list-click-redraw.md)（medium）
