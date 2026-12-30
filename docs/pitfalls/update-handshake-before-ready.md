---
id: docs.pitfalls.update-handshake-before-ready
title: "更新握手：必须等主窗口与热键就绪后再写就绪标记"
summary: 新版启动即写 --update-ready 标记会让助手误判成功并删除旧版备份，初始化失败时无法回滚。
type: explanation
kind: pitfall
status: resolved
owner: "@simiely"
topics: [desktop]
severity: high
symptom: "新版 exe 启动后初始化失败（如 state.json 损坏、窗口创建或热键注册失败），更新助手仍记录“更新完成”并删除 quicklaunch.exe.old，旧版无法自动恢复。"
cause: "main.rs 在进入 Repository::load、窗口创建和热键注册之前就调用 write_ready_marker(token)。"
detect: "用损坏 state.json 搭配 --update-ready <token> 启动新版，检查 update/ready-<token>.txt 是否被写入，以及助手日志是否误报完成。"
avoid: "就绪标记只能在全部启动关键步骤成功之后写入；助手等待窗口要覆盖冷启动耗时，并使用失败回滚分支。"
recover: "把 write_ready_marker 移到 win::run 的窗口创建、DPI 布局与热键注册成功之后；将握手等待放宽到 60 秒；用坏 state 与正常启动两个用例回归。"
applies_to: ["docs.walkthrough.capabilities", "docs.release"]
source_type: code
source: src/platform/win.rs
last_reviewed: 2026-12-30
related: ["docs.walkthrough.report:see-also"]
---
# 更新握手：必须等主窗口与热键就绪后再写就绪标记

**TL;DR**：`--update-ready` 不是“进程已创建”的信号，而是“新版已可用”的信号。

- **问题**：新版初始化中途失败时，助手已经看到就绪标记，删除旧版备份并留下不可用版本。
- **根因**：标记写入点早于配置加载、状态仓库加载、主窗口创建与热键注册。
- **解决**：标记写入移到 `src/platform/win.rs` 热键注册成功之后（`src/platform/win.rs:11971`），握手等待上限改为 60 秒（`src/updater.rs:1029`）；损坏 `state.json` 时实测不写标记，正常启动可写标记。
- **预防**：任何“健康握手/就绪哨兵”都要放在进程可用性的最后一步；故障注入测试必须覆盖初始化各阶段失败，而不是只测成功路径。
