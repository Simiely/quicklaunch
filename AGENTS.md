# AGENTS.md · quicklaunch 项目规则

> 📌 **文档基线**：2026-12-30（`a20259a`）—— 从 knowledge-base 单项目规范与 monorepo profile 初始化
> **更新文档/代码后，请更新此行**（日期 + 新 commit hash），并在 CHANGELOG 追加版本

本仓库是 QuickLaunch（Windows 快速启动器）。回答相关问题前先读这份，再读 [docs/index.md](docs/index.md)。

## 技术栈

- Rust 1.101.0，edition 2021；二进制应用，提交 `Cargo.lock`
- Win32 依赖：`windows-sys 0.59`（仅 `cfg(windows)`，集中在 `src/platform/`）
- 纯 Rust 依赖：`serde 1` / `serde_json 1` / `toml 0.8` / `pinyin 0.11`
- 运行环境：Windows 10/11 x64；Linux 仅用于核心逻辑单测
- 第三方二进制：`third_party/Everything/Everything3_x64.dll`（voidtools Everything SDK 3.0.1.12，仅随仓库保留；主进程不再加载，Everything 统一走旧版 `WM_COPYDATA` IPC）

## 关键坑（3~5 条，越具体越好）

- **「在文件夹中显示」参数**：`explorer.exe /select,` 必须拆成两个独立参数（`.arg("/select,").arg(path)`），拼成一个含引号参数会被 Rust 再次转义，导致打开桌面/文档目录。
- **列表鼠标点选**：更新选中索引后必须显式重绘列表区域（`invalidate_list_region`），否则选中框停在旧行。
- **长列表交互**：本地文件检索、排序、预览加载不能阻塞 UI 线程；长距离滚动卡顿优先从统一异步检索与重绘范围根因修复，不要靠反复调参。
- **双后端**：默认本地文件后端是 Arke；Everything 需客户端后台运行，主进程只用 `WM_COPYDATA` IPC 查询（不加载 `Everything3_x64.dll`），等待回复有超时 watchdog。禁止直读 `Everything.db`。
- **外部检索边界**：Arke 命名管道使用重叠 I/O，连接/写入/读取共享总超时并支持代际取消；`sort_file_results` 的日期/大小 stat 在后台 worker 执行，不阻塞 UI；低层键盘钩子运行在专用消息线程。
- **跨进程重载**：MCP / 本地管理网页修改配置或网址后写 `reload.signal`，运行中实例约 800ms 内热重载；不要让外部进程直接改内存状态。

## 约定

- 核心 `core/` 不接触 Win32 / UI 类型；系统调用封在 `platform/`。
- 配置和运行数据便携存放在 exe 所在目录，统一持久化为单文件 `state.json`（事务提交、原子替换并保留 `.bak`）；首次启动自动导入旧 `config.toml`/`urls.json`/`catalog.json`。个人 `state.json`、`icons/` 不入库。
- 中文文档；标题与文件名一致；同一命令、清单、约束只保留一个权威位置，别处链接。
- 改真源（源码/配置/版本）时，同一个提交带上对应文档；未验证的内容标注「暂未验证」。
- `docs/_generated/`、`AGENTS.md`、`llms.txt` 由生成器产出，不要手改；改 `schema/agents.template.md` 后重新生成。
- 提交前运行本地门禁（本项目不使用 GitHub Actions；CI 通过由本地门禁替代）。

## 常用命令

```bash
python -m pip install -r requirements.txt
python tools/repo-kit/check_repo.py --root .
python tools/repo-kit/generate.py --root . --check
pwsh tools/update-repo-kit.ps1 -Check

# 本地门禁（文档检查 + Rust 测试 + release 构建）
pwsh tools/check-local.ps1

# Rust
cargo test --release
cargo build --release
```

## 当前规模

- 页面：12（critical=0）
- 按 type：explanation=6, how-to=2, reference=4
- 词表版本：2.10.0

## 边界

机器只保结构、链接、真源与新鲜度；语义正确性靠人审。不要把本文件写成第二本规范。详细约束见 [DEVELOPMENT.md](DEVELOPMENT.md) 与 [docs/architecture.md](docs/architecture.md)。