# QuickLaunch

低常驻、快响应的 Windows 快速启动器：本地应用/网址启动、Arke / Everything 本地文件检索、卡片注解、MCP 接入与本地管理网页。

当前版本：**v0.3.18**

## 特性

- **低占用**：Rust 原生 Win32 程序，无 WebView / Electron / GC，常驻托盘、事件驱动。
- **开机自启**：默认随 Windows 登录在后台启动（写入当前用户 Run 启动项），可在设置中关闭。
- **应用与网址检索**：扫描开始菜单、桌面和自定义目录；支持标签、备注、分组、置顶、隐藏。
- **本地文件检索**：默认使用 Arke 索引，可切换 Everything 或自动回退；支持相关度 / 名称 / 修改日期 / 创建日期 / 大小排序。
- **右侧详情与预览**：图片、文本和文件信息预览；支持 `Ctrl+D` 显隐面板、拖动分界线、锁定常显。
- **AI 接入**：独立 stdio MCP 服务，可查询和维护卡片注解；本地管理网页仅监听 `127.0.0.1`。
- **轻量外观**：默认无玻璃纯深色；可选旧版亚克力模糊，不依赖系统 DWM 亚克力。
- **配置同步**：按配置同步标准 v1，配置 `settings.json` 与网址数据 `urls.json` 同目录放在 `%LOCALAPPDATA%\quicklaunch\config\`，安装根目录提供 `config-sync.manifest.json`；本机快捷方式与缓存不参与同步。
- **在线更新**：启动不联网；设置「关于与更新」手动检查，下载包校验大小与 SHA-256，只替换 `quicklaunch.exe`，失败自动回滚，可改用 GitHub Releases 手动下载。

## 快速开始

环境要求：Windows 10/11 64 位；从源码构建需要 Rust 工具链。

```powershell
# 构建（产物：target\release\quicklaunch.exe）
cargo build --release

# 运行测试
cargo test --release

# 启动后可执行 `quicklaunch mcp` 进入 MCP stdio 服务
```

发布时只需把 `quicklaunch.exe` 放在同一目录即可；首次启动会在同目录生成 `config-sync.manifest.json`，可同步的配置与网址统一保存在 `%LOCALAPPDATA%\quicklaunch\config\`（`settings.json`、`urls.json`），本机运行数据在 `%LOCALAPPDATA%\quicklaunch\` 下。Everything 后端通过本机 IPC 查询，不再要求把 `Everything3_x64.dll` 放进程序目录。

详细说明见 [使用指南](docs/usage.md)、[MCP 与本地管理](docs/mcp.md)、[发布与验证](docs/release.md)。

## 文档

- [docs/index.md](docs/index.md) — 人工文档导航
- [docs/_generated/index.md](docs/_generated/index.md) — 生成索引
- [AGENTS.md](AGENTS.md) — AI / 维护者入口：技术栈、关键坑、约定、命令
- [DEVELOPMENT.md](DEVELOPMENT.md) — 架构说明与关键问题
- [CHANGELOG.md](CHANGELOG.md) — 版本历史
- [docs/architecture.md](docs/architecture.md) — 模块边界与数据流
- [docs/pitfalls/explorer-reveal-select-arg.md](docs/pitfalls/explorer-reveal-select-arg.md) — 在文件夹中显示参数坑
- [docs/pitfalls/list-click-redraw.md](docs/pitfalls/list-click-redraw.md) — 列表点选不重绘坑
- [third_party/Everything/README.md](third_party/Everything/README.md) — Everything SDK 来源与许可证

## 本地门禁

仓库使用 repo-kit 文档规范，不使用 GitHub Actions；提交前运行：

```powershell
python -m pip install -r requirements.txt
pwsh tools/check-local.ps1
```

## 许可证

本项目采用 [MIT License](LICENSE)。`third_party/Everything/Everything3_x64.dll` 归 voidtools 所有，随附其许可证与版权声明，详见 [third_party/Everything/README.md](third_party/Everything/README.md)。