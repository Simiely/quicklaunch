---
id: docs.architecture
title: QuickLaunch 架构说明
summary: QuickLaunch 的模块分层、检索与持久化数据流、Win32 隔离和约束边界。
type: explanation
kind: note
status: active
owner: "@simiely"
topics: [development]
defines: architecture-overview
source_type: code
source: src/main.rs
last_reviewed: 2026-12-30
related: ["docs.release:see-also"]
---
# QuickLaunch 架构说明

## 分层与依赖

依赖方向单向：

```text
core（纯逻辑） ← provider（来源） ← storage（持久化）
                                  ↖ config（TOML 配置）
platform（Win32 隔离） → ui（渲染）
mcp / web（外围接口）
```

- `src/core/`：`item`（Fact / Annotation / Item）、`provider`（SourceProvider 契约）、`catalog`（事实合并与注解黑板）、`query`（过滤→打分→排序管道）、`preview`（只读 HTML 预览与变更对照）。不依赖 Windows。
- `src/provider/`：`shortcuts`、`urls`、`everything`、`arke` 来源适配。
- `src/storage.rs`：Catalog JSON 持久化，临时文件 + 原子替换。
- `src/config.rs`：TOML 配置；数据目录固定为 exe 所在目录（非 Windows 为 `./data`）。
- `src/platform/`：`win.rs`（主窗口、自绘列表/详情、预览、热键、托盘、窗口效果、本地文件检索、设置窗口）、`everything.rs`（Everything SDK 绑定）、`winres.rs`（资源/图标）。
- `src/mcp.rs`：标准 MCP stdio 服务；`src/web.rs`：本地管理网页；`src/ui/mod.rs`：`Render` trait 与无 Windows 文本壳。

## 启动与查询数据流

1. `main.rs` 判断 `quicklaunch mcp` 进入 MCP；否则通过命名互斥体保证单实例。
2. 读取数据目录 `config.toml`（不存在则写默认配置）；加载 `catalog.json`；扫描快捷方式与 `urls.json`，`catalog.upsert_facts` 合并事实并保留注解；保存后进入平台层。
3. Windows 消息循环中，输入变化触发查询：应用/网址从内存 Catalog 检索；本地文件调用 Arke 或 Everything 后端获取候选，再统一去重、筛选、排序并截断到 `max_results`。
4. 右侧详情面板按选中项异步加载预览；`Ctrl+D` 切换显隐；窗口效果为默认纯深色或旧版亚克力。
5. MCP / 网页写配置、网址或注解后写 `reload.signal`；800ms 定时器检测并重载配置、重注册热键与刷新列表。

## 约束与已知技术债

- **核心隔离**：Win32 / UI 类型不得进入 `core/`。
- **后端边界**：不直读 `Everything.db`；Everything 依赖官方 SDK / IPC 与后台客户端；`Everything3_x64.dll` 需位于 exe 同目录。
- **便携数据**：运行时文件不进入 Git；`.gitignore` 已忽略配置、索引、图标缓存、预览和信号文件。
- **代码规模**：`src/platform/win.rs` 约 8905 行，是后续拆分的重点；文档整理阶段保持行为不变。
- **第三方**：`third_party/Everything/Everything3_x64.dll`（SDK 3.0.1.12）及其许可证说明见 [third_party/Everything/README.md](../third_party/Everything/README.md)。

## 相关

- [使用指南](usage.md)
- [发布与验证](release.md)
- [在文件夹中显示参数坑](pitfalls/explorer-reveal-select-arg.md)
- [列表点选不重绘坑](pitfalls/list-click-redraw.md)