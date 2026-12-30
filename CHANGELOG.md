# CHANGELOG

本项目从 v0.2.5 起按 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 风格记录；版本号与 `Cargo.toml` 一致。

## v0.2.5 — 2026-12-30

### 新增

- 按 knowledge-base 单项目规范整理仓库：四件套、`docs/`、repo-kit 机器层、`LICENSE`（MIT）、本地门禁脚本。
- 随仓库保留 `third_party/Everything/Everything3_x64.dll`（voidtools Everything SDK 3.0.1.12）及其许可证说明。

### 修复

- **「在文件夹中显示」**：`explorer.exe /select,` 改为 `/select,` 与路径两个独立参数，修复无空格/含空格路径打开桌面或文档目录的问题；新增参数分离单测。
- 文档与代码对齐：更新当前版本、Arke/Everything 双后端、5 种本地文件排序、详情/预览、窗口效果和 23 个 MCP 工具清单。

### 验证

- `cargo test --release`：39 项通过。
- 开发机交互回归：PNG/TXT 预览、打开文件、在文件夹中显示（含空格路径）、排序菜单、鼠标点选、`Ctrl+D`、分界线拖动、锁定按钮、设置窗口与 `Esc`/`Win+Alt+Space` 显隐。
- 已知：`cargo build --release` 仍有 27 条编译告警，作为后续清理项，不阻塞本地门禁。