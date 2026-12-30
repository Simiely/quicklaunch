---
id: docs.walkthrough.capabilities
title: 在线更新能力清单
summary: 按场景走查方法 v3 盘点 QuickLaunch 手动在线更新的真实入口、状态机、边界与清理能力。
type: reference
kind: report
status: active
owner: "@simiely"
topics: [desktop, development]
source_type: code
source: src/updater.rs
last_reviewed: 2026-12-30
related: ["docs.release:see-also"]
---
# 在线更新能力清单

本页只登记当前程序真实存在的能力，供 `docs/walkthrough/scenarios.md` 引用；不把计划中的能力写成现状。

## 入口

- **C-01 设置页「关于与更新」**：设置窗口第 5 页，展示当前版本、更新状态、检查更新、手动下载、主操作按钮（`src/platform/win.rs:8333`）。
- **C-02 手动检查更新**：点击「检查更新」后台读取 `latest.json`，不阻塞 UI；启动时不联网（`src/platform/win.rs:8600`、`src/updater.rs:561`）。
- **C-03 下载并暂存**：点击「下载并安装」后后台下载 zip、校验大小与 SHA-256、只解出根目录 `quicklaunch.exe`（`src/platform/win.rs:8619`、`src/updater.rs:656`）。
- **C-04 立即重启并更新**：用户点击后复制独立助手 `update/apply-<pid>.exe`，退出主进程，由助手替换 exe 并启动新版（`src/platform/win.rs:8660`）。
- **C-05 新版启动握手**：新版带 `--update-ready <token>` 启动，在主窗口与热键初始化成功后写 `update/ready-<token>.txt`（`src/platform/win.rs:11971`、`src/updater.rs:823`）。
- **C-06 失败回滚**：助手在 60 秒内未等到就绪标记时结束新版、恢复 `quicklaunch.exe.old` 并重启旧版（`src/updater.rs:968`）。
- **C-07 启动清理**：单实例接管后的正常启动清理暂存目录、残包、旧备份、助手副本与遗留握手文件（`src/main.rs:106`、`src/updater.rs:1094`）。

## 数据与校验边界

- **C-08 清单校验**：只接受 schema 2、`app=quicklaunch`、数字分段版本、`windows-x86_64`、`onefile-zip`、HTTPS URL、合法 SHA-256、大小 1 字节到 64 MB；过滤非 HTTPS 镜像（`src/updater.rs:148`）。
- **C-09 版本比较**：按数字分段比较，`0.10 > 0.9`，不按字符串比较（`src/updater.rs:106`）。
- **C-10 HTTPS 下载**：Windows 原生 WinHTTP；带超时、重定向上限、禁止 HTTPS 降级 HTTP、内容长度与 64 MB 上限、协作式取消（`src/updater.rs:366`）。
- **C-11 更新包解压边界**：zip 必须且只能含根目录 `quicklaunch.exe`，拒绝额外文件、嵌套路径、盘符、`..`、重复 exe、小于 64 KB 与超过 64 MB 的解出文件（`src/updater.rs:605`）。

## 权限与运行环境

- **C-12 程序目录可写性检查**：下载前探测 `update/` 写入权限，失败时提示改用「手动下载」（`src/updater.rs:592`）。
- **C-13 单实例互斥**：正常启动在单实例互斥体之后才执行更新残留清理；重复启动静默退出，不干扰已运行实例（`src/main.rs:78`、`src/main.rs:106`）。
- **C-14 CLI 检查入口**：`--check-update` 返回 0（最新）、3（有新版）、1（失败）（`src/updater.rs:1133`）。
- **C-15 CLI 助手入口**：`--apply-update --pid --target --staged --token` 仅走替换流程，不进入启动器主流程（`src/updater.rs:900`）。

## 状态机

- **C-16 设置页状态机**：`Idle → Checking → UpToDate | Available | Error`；`Available → Downloading → Ready → Installing`；`Downloading → Error` 可重试；关闭设置窗在 Checking/Downloading 阶段会置取消标记（`src/platform/win.rs:5751`、`src/platform/win.rs:9065`）。
- **C-17 界面反馈**：检查中/下载中禁用检查按钮，下载中显示进度与已下载/总量，Ready 时主按钮为「立即重启并更新」，错误态显示原因并可重试或手动下载（`src/platform/win.rs:8333`）。

## 非能力（明确不做）

- 启动时自动检查更新或自动下载安装；后台常驻更新线程/服务；差分更新或增量补丁；多平台更新包；自动保留多个历史版本备份。
