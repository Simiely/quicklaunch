# CHANGELOG

本项目从 v0.2.5 起按 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 风格记录；版本号与 `Cargo.toml` 一致。

## v0.3.2 — 2026-12-30

### 新增

- **开机自启（默认开启）**：首次启动与设置保存时同步当前用户 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `QuickLaunch` 启动项，指向当前 exe 的带引号绝对路径；默认随 Windows 登录在后台启动，可在「基本设置 → 唤起与结果」中关闭，关闭后移除启动项；配置存于 `state.json` 的 `startup.with_windows`。

### 修复

- **在线更新握手时机**：`--update-ready` 标记改在主窗口、热键均初始化成功后才写入，并把手动等待上限从 20 秒放宽到 60 秒；新版本初始化失败时助手会回滚，不再提前删除备份。
- **重复启动清理竞态**：启动清理移到单实例互斥体之后，重复启动不会删除正在运行实例的暂存包、备份或握手标记。
- **更新临时文件清理**：正常启动同时清理遗留的 `ready-*.txt` / `ready-*.tmp`。
- **发布时间显示**：更新清单中的 UTC 时间明确标注 `UTC`，避免误读为本地时间。
- **在线更新请求串扰与进度精度**：设置页的检查/下载请求带单调递增代际号，旧窗口或旧请求的异步事件（含进度）会被丢弃；下载进度改为传递精确字节数而非百分比。
- **更新失败动作与回滚一致**：错误状态记录下一步动作（重新检查 / 重新下载 / 重试安装），安装阶段失败不再退化为重新下载；替换主程序、启动新版、握手超时三个失败分支统一恢复旧版 exe 并重新启动，日志写入 `apply.log`。
- **更新清单平台校验 fail-closed**：只读取 `platforms["windows-x86_64"]`，移除对其他平台资产的 `assets.first()` 回退，清单不符时直接报错。
- **主界面与搜索框闪烁**：主窗口和逐像素 alpha 模式的搜索 EDIT 改为各自维护可复用的 32 位离屏帧缓冲，整帧合成完成后只对窗口表面 `BitBlt` 一次；去掉逐层 `EndBufferedPaint(..., TRUE)` 提交、`RDW_ERASE` 擦除和 `UpdateWindow` 串联重绘，占位层/搜索模式切换改为一次失效合并提交。
- 完成在线更新在线走查报告（见 `docs/walkthrough/report.md`）。

## v0.3.1 — 2026-12-30

### 验证

- **在线更新端到端验证版**：仅版本号递增，用于验证 v0.3.0 → v0.3.1 的清单读取、HTTPS 下载、大小与 SHA-256 校验、独立助手替换、`--update-ready` 握手，以及 `state.json` / `icons/` 不受影响。

## v0.3.0 — 2026-12-30

### 新增

- **在线更新**：设置窗口新增第 5 页「关于与更新」，手动「检查更新」读取 `Simiely/app-releases` schema 2 清单（固定 `quicklaunch/latest.json`），后台线程通过 Windows 原生 WinHTTP 下载 Release 资产并校验大小与 SHA-256，再解压暂存；「立即重启并更新」会复制独立助手进程完成替换，失败自动回滚，结果写入 `update/apply.log`。
- **安全与边界**：启动不联网；清单只接受 HTTPS 地址、`app=quicklaunch`、`windows-x86_64`、`variant=onefile-zip` 和合法的 64 位 SHA-256；只允许 zip 根目录存在 `quicklaunch.exe`，拒绝额外文件与 zip-slip；更新只替换 exe，不触碰 `state.json`、`icons/` 与配置；程序目录不可写时给出错误与「手动下载」入口。
- **发布与 CLI**：新增 `tools/make-release-package.ps1`、`tools/make-manifest.py`；`quicklaunch --check-update` 返回 0 最新 / 3 有新版本 / 1 失败；`--apply-update` 为替换助手入口，`--update-ready <token>` 为新版本启动握手。

### 验证

- 单元测试覆盖版本数字分段比较、schema 2 清单校验、HTTPS 过滤镜像、zip 仅允许根目录 `quicklaunch.exe` 等（`cargo test --release` 58 项通过）。
- 开发机完成更新包生成、真实下载校验与替换流程验证；4070S 部署 v0.3.0 作为可更新基线，再通过 v0.3.1 实测升级（详见验证记录）。

## v0.2.11 — 2026-12-30

### 修复

- **自绘输入光标不闪烁**：逐像素 alpha 玻璃模式下按系统行为补全光标闪烁状态机：读取 `GetCaretBlinkTime()`（`INFINITE` 常亮、失败回退 530ms），用定时器只失效光标所在小竖条并切换显隐；输入、点击、方向键移动、IME 组合结束与重新聚焦时重置为可见并重新计时；失焦/隐藏停止定时器，尊重 `SPI_GETCARETTIMEOUT` 静置后停止闪烁并保持实心可见。
- **alpha 绘制开关遗漏风险**：新增 `AlphaPaintScope` RAII 作用域，所有 alpha 绘制入口（主窗口、EDIT、占位层）自动设置并在离开时恢复合成开关；`ui_alpha_text`、`ui_opaque_layer`、`ui_opaque_mask_layer` 的离屏 GDI 段落只在局部临时切到普通 GDI，避免子窗口/新绘制路径漏开开关导致 alpha=0 的同类问题。

### 验证

- 开发机 `cargo test --release` 52 项通过（新增光标间隔规范化、静置超时判定测试）。
- `check_blink.ps1` 连续采样：输入框为空、聚焦后，光标按约 530ms 间隔在 25px 白色竖条与隐藏之间切换；6240–6940ms 静置超过 5s 后保持实心常亮。
- 光标亮/灭两帧全图像素差仅 25 个像素（x=53、y=24..48），确认定时闪烁只重绘光标小区域，无整窗闪烁或残留。
- 回归：`check_caret2.ps1`、`check_icon_click.ps1` 通过，光标位置仍为 x=53/64/76/64。

## v0.2.10 — 2026-12-30

### 修复

- **输入光标在 4070S 仍不显示**：EDIT 子窗口有独立 WM_PAINT，原先只在主窗口 WM_PAINT 中打开了 `ALPHA_PAINT_ACTIVE` 逐像素 alpha 合成开关；子窗口绘制自绘光标时该开关为 false，`ui_opaque_layer` 退化为直接 GDI `FillRect`，只写 RGB、不写 alpha，光标实际 alpha 为 0，在 DWM 逐像素合成下不可见。现在 EDIT 的 WM_PAINT 内也显式开启 alpha 合成开关，光标与选区背景都通过预乘 alpha 图层绘制，不依赖不同机器的 GDI 子窗口表面表现。
- **Ctrl+A 全选后不刷新**：补发 `InvalidateRect`，选区高亮和光标位置立即按新选区重绘。
- **焦点兜底**：主窗口收到 `WM_SETFOCUS` 或点击非按钮区（含搜索图标、空白区）时，统一把焦点交还输入框，避免焦点停在主窗口导致光标不显示、键盘输入无效。

### 验证

- 开发机 `cargo test --release` 50 项通过。
- 回归截图确认空输入、输入 `a`、`ab`、左移光标均按 x=53/64/76/64 显示 25px 白色实心光标，圆角破边修复无回归。
## v0.2.9 — 2026-12-30

### 修复

- **圆角边缘“破边”黑点**：透明表面上圆角图层原先用逐点圆方程判断不透明范围，与 GDI `RoundRect` 的实际栅格化在 1px 边界存在差异，未被绘制却是纯黑的像素被写成 `alpha=255`，在选中卡片、图标底座、左侧指示条等圆角边缘形成黑色缺口。改用与 `RoundRect` 完全一致的 `CreateRoundRectRgn` 区域判定不透明范围；非黑像素仍直接保留，黑色文字/图标像素判定准确，圆角边缘不再出现黑色破点。

### 验证

- 开发机选中卡片左侧 8 倍放大：圆角边框、图标底座、蓝色指示条周围纯黑异常像素由多处降为 0，卡片边缘连续完整。
- 光标回归：空输入 x=53、输入 `a`/`ab` 后 x=64/x=76、左移回 x=64。
- `cargo test --release`：50 项通过。
## v0.2.8 — 2026-12-30

### 修复

- **输入光标不可见**：逐像素 alpha 表面上不再依赖系统光标的 XOR 反色绘制（不同 Windows/DWM 组合下会完全无法透出，4070S 上点击输入框无光标）。改为隐藏系统光标，在 EDIT 自绘层用显式 alpha 绘制 1px 白色实心光标，跟随原生 EDIT 光标坐标，输入、左右移动、点击与选区变化后即时刷新，失焦不显示。

### 验证

- 开发机真实鼠标点击：空输入光标位于 x=53，输入 `a`/`ab` 后分别移动到 x=64/x=76，按左键后回到 x=64，高度 25px 与字体行盒一致，持续可见。
- `cargo test --release`：50 项通过。
## v0.2.7 — 2026-12-30

### 修复

- **输入框中文文字与光标纵向居中**：搜索框 EDIT 与占位层整体下移 5px，使中文输入文字、占位提示和原生光标的整行盒与搜索图标圆环中心对齐，修正此前文字偏高造成的错位观感。

### 验证

- `cargo test --release` 全部通过。
- 开发机截图测量：输入中文、占位提示、光标行盒中心与搜索图标圆环中心一致，真实鼠标点击后光标可见。
## v0.2.6 — 2026-12-30

### 修复

- **旧版亚克力文字观感**：主窗口文字由灰度抗锯齿改为系统 ClearType 次像素抗锯齿，按 R/G/B 子像素覆盖率转换为预乘 alpha 合成；使用微软雅黑 UI 常规字重，去除额外 gamma 提亮，避免文字发虚或过硬。
- **输入框光标与占位提示**：逐像素 alpha 模式下占位提示改由 EDIT 控件自身绘制，不再使用独立占位子窗口遮挡原生输入光标，文字与光标位置保持一致；保留输入法组合输入期间的占位隐藏逻辑。

### 验证

- `cargo test --release`：50 项通过。
- 开发机回归：ClearType 默认与半透明主题色截图、输入文字与光标对齐、空输入聚焦光标显示、Ctrl+A 选区替换、设置页打开关闭、无玻璃/旧版亚克力热切换。
- 4070S 部署核对：安装文件 SHA-256 与构建一致，进程存活，主题配置保持 `legacy_acrylic` + `#14171CE6`。

## 未发布 — 架构重构（稳定性 / 内存 / 性能）

### 新增

- **统一状态仓库**：新增 `src/repository.rs`，配置/网址/条目注解统一写入 exe 目录 `state.json`；命名互斥锁串行、事务提交、流式临时文件 + `sync_all` + `ReplaceFileW` 原子替换、保留 `.bak`；首次启动自动无损导入旧 `config.toml`/`urls.json`/`catalog.json` 并回填网址注解；`reconcile_shortcuts` / `reconcile_urls` 保留用户注解。
- **外部检索边界**：Arke 命名管道改用重叠 I/O（`FILE_FLAG_OVERLAPPED` + 事件分片等待 + 1200ms 截止时间 + 代际取消）；Everything 主进程不再加载 `Everything3_x64.dll`，统一走旧版 `WM_COPYDATA`，回复增加 2000ms watchdog；超时明确提示而不卡在“正在搜索”。

### 修复

- 非相关度文件排序（名称/修改日期/创建日期/大小）的完整候选池元数据 stat 下放到后台 worker，不再阻塞 UI 线程。
- 低层键盘钩子改在专用消息线程运行，回调只做 O(1) 四修饰键判断并 `PostMessageW`；系统热键注册失败时的备用钩子不再受主线程卡顿影响。
- 设置窗口支持 `WM_DPICHANGED` 重新布局、`Esc` 关闭、`Enter` 保存；保存设置前预检/切换热键，失败则不提交配置并在提交失败时回滚旧热键。
- 快捷方式扫描不再跟随 symlink/junction/reparse point，限制递归深度，按解析后的真实目标/完整路径去重。
- `panic = "unwind"` 并在主窗口/设置窗口 FFI 边界捕获 panic，避免异常穿过 `extern "system"`。

### 验证

- `pwsh tools/check-local.ps1`：repo-kit check / generate check / lock check / `cargo test --release`（43 项通过）/ `cargo build --release` 全部通过。
- 开发机（DESKTOP-T104L9N，未触碰 4070S）隔离目录实测：
  - 旧版 `config.toml`/`urls.json`/`catalog.json` 首次启动自动迁移为 `state.json`，网址显示名/标签/备注完整保留。
  - 隐藏待机工作集 20.2 MB（私有 4.1 MB）；唤出后 36.8 MB；`png` + 修改日期排序 200 项并连续滚动 500 格后 40.9–41.2 MB。
  - 连续滚动 500 格期间 `WM_NULL` 响应最大 6 ms、无超时；修改日期排序结果与预览缩略图正常。
  - 设置窗口打开、`Enter` 保存（`revision` 1→2）、`Esc` 关闭均正常；`WM_HOTKEY` 与系统级 `Win+Alt+Space` 均可切换显隐。
- 暂未实测：跨不同 DPI 显示器触发 `WM_DPICHANGED`（开发机单 DPI）；Everything 未安装，Everything 回复超时 watchdog 未做端到端注入；Arke 管道超时未做故障注入。
- 尚未完成：提交与推送、4070S 部署。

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