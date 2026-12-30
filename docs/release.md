---
id: docs.release
title: 构建、测试与发布
summary: QuickLaunch 的本地构建、测试、本地门禁和 Windows 发布部署步骤。
type: how-to
kind: standard
status: active
owner: "@simiely"
topics: [development]
defines: release-process
source_type: code
source: Cargo.toml
last_reviewed: 2026-12-30
related: []
---
# 构建、测试与发布

## 环境

- Windows 10/11 x64；Rust 1.101.0（`x86_64-pc-windows-gnu` 工具链可用于本机 Windows 构建）。
- Python 3（仅用于本地文档门禁）：`python -m pip install -r requirements.txt`。
- 本项目选择**本地门禁**，不使用 GitHub Actions。

## 本地门禁（提交前）

```powershell
python -m pip install -r requirements.txt
pwsh tools/check-local.ps1
```

脚本依次执行：

1. `python tools/repo-kit/check_repo.py --root .`
2. `python tools/repo-kit/generate.py --root . --check`
3. `pwsh tools/update-repo-kit.ps1 -Check`
4. `cargo test --release`
5. `cargo build --release`

通过信号：`LOCAL GATE: PASS`，且 repo-kit 输出 `REPO CHECK: PASS`、`GENERATE CHECK: PASS`、`KIT LOCK: PASS`。

## 手动构建

```powershell
cargo test --release
cargo build --release
# 产物：target\release\quicklaunch.exe
```

当前测试数：39（`cargo test --release`）。已知 `cargo build --release` 有 27 条编译告警，作为技术债记录，暂不作为门禁失败条件。

## Windows 发布/部署步骤

1. 停止正在运行的 `quicklaunch.exe`。
2. 备份现有 `quicklaunch.exe`。
3. 复制 `target\release\quicklaunch.exe` 到发布目录。
4. 把 `third_party\Everything\Everything3_x64.dll` 复制到 `quicklaunch.exe` 同目录（使用 Everything 后端时需要）。
5. 启动新版；`config.toml`、`catalog.json`、`urls.json`、`icons/` 保持原样，不覆盖。
6. 打开设置窗口确认版本号为 `v0.2.5`。

## 发布检查清单

- [ ] 设置窗口版本号与 `Cargo.toml` 一致
- [ ] `cargo test --release` 全部通过（当前 39 项）
- [ ] 本地门禁 `pwsh tools/check-local.ps1` 通过
- [ ] 运行数据和个人配置未被提交到 Git
- [ ] `third_party/Everything/` 的 DLL 与许可证说明随仓库保留