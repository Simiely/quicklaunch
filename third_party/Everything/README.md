# third_party · Everything SDK

本目录随仓库分发 `Everything3_x64.dll`，供 QuickLaunch 的 Everything 检索后端通过官方 SDK / IPC 使用。

- 文件：`Everything3_x64.dll`
- 产品：Everything SDK
- 版本：3.0.1.12
- 版权：Copyright © 2025 voidtools
- 来源：<https://www.voidtools.com/support/everything/sdk/>
- 许可证原文：见同目录 `LICENSE.txt`（下载自 <https://www.voidtools.com/License.txt>）

## 使用方式

- 运行 QuickLaunch 时，把 `Everything3_x64.dll` 放在 `quicklaunch.exe` 同目录。
- 源码仓库中保留在 `third_party/Everything/`，构建/发布脚本需要把它复制到发布目录。
- 不直接读取 `Everything.db`，只通过 SDK / IPC 查询；Everything 客户端需要在后台运行。