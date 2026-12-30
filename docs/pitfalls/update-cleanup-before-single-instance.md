---
id: docs.pitfalls.update-cleanup-before-single-instance
title: "启动清理：更新残留只能在单实例接管之后清理"
summary: 第二实例在单实例互斥体之前清理 update 目录，会删除正在运行实例的暂存下载与已下载更新包。
type: explanation
kind: pitfall
status: resolved
owner: "@simiely"
topics: [desktop]
severity: high
symptom: "用户更新下载中或已下载完成后再次双击 exe，第一实例下载报错或提示“暂存程序不存在”，update/staging 与 package.zip 被清空。"
cause: "main.rs 先调用 cleanup_update_artifacts()，之后才尝试获取 Local\\QuickLaunchSingleInstance 互斥体。"
detect: "第一实例运行中创建 update/staging/keep.bin、package.zip、ready-old.txt，再启动第二实例，检查第二实例退出后文件是否仍在。"
avoid: "启动清理必须在确认本进程是唯一实例之后执行；重复启动应只做静默退出，不产生任何文件副作用。"
recover: "把 cleanup_update_artifacts() 移到互斥体判定通过之后，并在 --update-ready 启动时跳过；同时把 ready-*.txt/ready-*.tmp 纳入清理。"
applies_to: ["docs.walkthrough.capabilities", "docs.release"]
source_type: code
source: src/main.rs
last_reviewed: 2026-12-30
related: ["docs.walkthrough.report:see-also"]
---
# 启动清理：更新残留只能在单实例接管之后清理

**TL;DR**：清理更新残留是“主实例”的职责，不是每个启动进程的职责。

- **问题**：重复启动本应静默退出，却顺手清掉了正在运行实例的更新暂存与就绪状态。
- **根因**：`cleanup_update_artifacts()` 位于单实例互斥体之前（旧 `src/main.rs:78`）。
- **解决**：清理移到互斥体判定通过之后且仅在普通启动时执行（`src/main.rs:92-107`）；`is_stale_update_file()` 同时匹配 `ready-*.txt` 与 `ready-*.tmp`。本地实测第二实例退出后三份文件保留，主实例退出后再次单实例启动被清理。
- **预防**：所有“启动时修复/清理”逻辑先问“我是否拥有操作权”；并发测试要观察第二实例对第一实例文件的副作用。
