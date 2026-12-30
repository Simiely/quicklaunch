---
id: docs.walkthrough.report
title: 在线更新场景走查报告（v0.3.1）
summary: 按 scenario-walkthrough v3 对 QuickLaunch 在线更新 21 条链路走查的结论、缺陷、修复与残余风险。
type: explanation
kind: report
status: active
owner: "@simiely"
topics: [desktop, development]
source_type: code
source: src/updater.rs
last_reviewed: 2026-12-30
related: ["docs.walkthrough.scenarios:see-also", "docs.release:see-also"]
---
# 在线更新场景走查报告（v0.3.1）

## 总体结论

**21 条链路：19 条通顺，2 个 🔴 真缺陷；复审另发现 2 个中风险与 4 个体验/一致性问题，均已在 v0.3.2 修复闭环。**

- 主流程已在此前的 4070S 实测中走通：v0.3.0 → v0.3.1 的清单读取、下载、SHA-256 校验、助手替换、就绪握手与数据完整性均符合预期。
- 第一轮代码级走查发现 2 个高风险链路问题（握手时机过早、重复启动误清理暂存更新）并已修复；按“奥卡姆剃刀 + 全局根因”复审后，把原列为观察项的 P-05/P-06 升级为必修，并补充 P-07～P-09 更新一致性修复与 P-10 主界面/搜索框闪烁修复。
- 所有修复都以通用机制收敛（单调请求代际、显式重试动作、统一回滚函数、清单平台 fail-closed、单表面离屏帧提交），没有按场景加特判。

## 问题清单

| 编号 | 级别 | 问题 | 位置 | 受影响链路 | 风险分(L×I) | 影响 |
|---|---|---|---|---|---|---|
| P-01 | 🔴 真缺陷（已修复） | 新版在 `run_main` 最开头就写 `ready` 标记；若随后 `state.json` 读取、目录创建或窗口/热键初始化失败，更新助手仍会认为成功并删除旧版备份，失去回滚 | `src/main.rs:66`（旧版）、`src/platform/win.rs:11971`（修复后）、`src/updater.rs:1029` | S-15,S-21 | 4×5=20 | 新版不可用且旧版备份被删，只能手动重装 |
| P-02 | 🔴 真缺陷（已修复） | `cleanup_update_artifacts()` 在单实例互斥体之前执行；更新下载中或 Ready 时再次双击 exe，第二实例会删掉第一实例的 staging/package/ready | `src/main.rs:78`（旧版）、`src/main.rs:92-107`（修复后）、`src/updater.rs:1094` | S-16 | 4×4=16 | 在线更新随机失败，已下载包被清空 |
| P-03 | 🟡 UX/残留（已修复） | 启动清理只删 apply-*.exe，不删遗留的 `ready-*.txt` 与 `ready-*.tmp` | `src/updater.rs:1088`、`src/updater.rs:1094` | S-17 | 2×2=4 | update 目录残留握手文件 |
| P-04 | 🟡 信息准确性（已修复） | 清单 `pub_date` 为 UTC，界面直接显示 `2026-12-30 10:20` 未标注时区，易被误读为本地时间 | `src/updater.rs:254` | S-18 | 3×2=6 | 发布时间信息误导 |
| P-05 | 🟡 中风险（已修复） | 设置窗口销毁后，后台检查/下载线程仍可能把事件投递到被系统复用给其它窗口的 HWND；无请求代际号，旧线程结果可能覆盖新窗口状态 | `src/platform/win.rs` `SettingsState::update_req`、`post_update_event`、`WM_APP_UPDATE` | S-11 | 3×3=9（句柄会被系统回收复用） | 关闭再打开设置页后旧结果串入新页面或进度倒退 |
| P-06 | 🟡 UX（已修复） | 安装阶段失败（复制/启动助手失败）复用 `Error{info:Some}`，主按钮「重试」会重新下载而非重试安装 | `src/platform/win.rs` `UpdUi::Error{retry}`、`settings_install_update` | S-12 | 2×2=4 | 多一次下载；下载源变化时可能无法按原包安装 |
| P-07 | 🟡 一致性（已修复） | 原 “失败自动回滚并重启” 仅握手超时分支成立；替换失败、启动新版失败分支只恢复旧 exe 不重启 | `src/updater.rs` `rollback_restore_and_restart` | S-12,S-15 | 3×3=9 | 失败后程序已退出且不再自动拉起，与更新承诺不符 |
| P-08 | 🟡 安全（已修复） | `parse_manifest` 在找不到目标平台时会回退到 `assets.first()`，未校验平台 | `src/updater.rs` `parse_manifest` | S-18 | 2×4=8 | 清单缺 Windows 资产时可能误选其它平台包 |
| P-09 | 🟡 精准度（已修复） | 下载进度用百分比整数反推字节数，界面进度与校验大小对不上精确值 | `src/platform/win.rs` `WM_APP_UPDATE_PROGRESS` | S-06 | 1×2=2 | 进度显示四舍五入误差 |
| P-10 | 🔴 视觉缺陷（已修复） | 主窗口 `WM_PAINT` 直接在窗口 DC `FillRect` 清空后再逐层 `EndBufferedPaint(..., TRUE)` 提交；搜索区还叠加父窗口 + 独立 EDIT/占位 STATIC 子窗口的串联 `UpdateWindow`，DWM 合成中间态导致搜索背景框和界面闪烁 | `src/platform/win.rs` `WM_PAINT`、`FrameSurface`/`FrameScope`、`paint_edit_alpha`、`edit_proc`、`show_launcher`、`switch_search_mode`、`apply_glass_mode` | S-22 | 4×3=12 | 搜索框背景闪烁、窗口/输入框刷新可见撕裂 |

### 修复说明

1. **P-01**：`--update-ready` 只解析 token，不再在 `run_main` 顶部写标记；`platform::win::run` 在 `CreateWindowExW`、DPI 校正与热键注册成功后才调用 `updater::write_ready_marker`。助手握手等待上限由 20 秒放宽到 60 秒，覆盖冷启动扫描耗时。若初始化失败，进程退出且不写标记，助手回滚旧版。
2. **P-02**：单实例互斥体检查移到 `cleanup_update_artifacts()` 之前；重复启动在互斥体处静默返回，只有单实例接管后的普通启动或更新就绪启动才执行清理。
3. **P-03**：新增 `is_stale_update_file()`，启动清理同时删除 `apply-*.exe`、`ready-*.txt`、`ready-*.tmp`，保留 `apply.log`。
4. **P-04**：`format_pub_date()` 明确输出 `UTC` 后缀，避免把 `10:20Z` 误读为北京时间 10:20。
5. **P-05**：`SettingsState` 新增 `update_req: Option<u64>`，每次发起检查/下载由全局单调 `next_update_req()` 分配新代际并写入任务与 `UpdateEvent`；`WM_APP_UPDATE` / `WM_APP_UPDATE_PROGRESS` 先释放事件再校验当前代际，不匹配直接丢弃；`WM_DESTROY` 取消并清空代际，确保旧线程事件不会命中复用后的窗口。
6. **P-06**：`UpdUi::Error` 携带 `UpdateRetry`（`Recheck` / `Download(UpdateInfo)` / `Install(UpdateInfo)`）；检查失败指向重新检查，下载失败指向重新下载，安装/暂存失败指向重试安装；主按钮按动作分派，暂存 exe 丢失时降级为重新下载。
7. **P-07**：新增 `rollback_restore_and_restart()`，替换失败、启动新版失败、握手超时三个分支统一删除目标、把 `quicklaunch.exe.old` 移回并重新拉起旧版，日志写明回滚与重启结果。
8. **P-08**：`RawManifest` 删除 `assets` 字段，`parse_manifest` 只取 `platforms["windows-x86_64"]`；测试覆盖目标平台被改成 `macos-arm64` 时必须拒绝。
9. **P-09**：下载回调改为发送 `WM_APP_UPDATE_PROGRESS(wparam=req, lparam=done_bytes)`，界面直接按精确字节数计算进度。
10. **P-10**：主窗口与逐像素 alpha 模式的搜索 EDIT 各持有一个可复用的 32 位 top-down DIB 帧缓冲（`FrameSurface`，尺寸不变时零分配）；`FrameScope` RAII 指定当前离屏面，`ui_alpha_text` / `ui_opaque_layer` / `ui_opaque_mask_layer` 把临时 BufferedPaint 的预乘 ARGB 像素软件合成到帧缓冲，最后在 `WM_PAINT` 末尾 `BitBlt` 一次性提交脏矩形到窗口 DC；非 alpha 模式直接在离屏 DIB 上由 GDI 画完后一次 `BitBlt`。同时去掉 `RDW_ERASE`、`show_launcher` / `switch_search_mode` 的 `UpdateWindow` 串联与 EDIT 的 `WM_ERASEBKGND`，占位层显隐只做失效、不做同步强制重绘；窗口销毁时释放两个帧缓冲。

## 覆盖矩阵结论

- 覆盖矩阵无整行/整列空白；L1–L9 均有对应素材。单机桌面应用无多角色权限矩阵，以程序目录写权限边界（S-19）覆盖 L7；替换/清理阶段不联网，离线列仅在检查与下载模块设场景并覆盖。
- 深走查链路均给出源码证据；边界与解压测试由 `cargo test --release` 覆盖（60 项通过）。

## 走查验证的良好点

- 清单解析拒绝非 HTTPS、非法 SHA-256、非法 size 与 platform/variant，版本比较按数字分段而非字符串。
- WinHTTP 下载设置连接/发送/接收超时、重定向上限、禁止 HTTPS→HTTP 降级、64 MB 上限与协作式取消。
- zip 只接受根目录 `quicklaunch.exe`，显式拒绝额外文件、嵌套路径、盘符、`..`、重复 exe、过小/过大解压文件；任何失败都会清理 `package.zip` 与 staging。
- 替换阶段使用独立助手等待旧 PID 退出，旧 exe 备份与目标同盘重命名；握手失败有恢复旧版并重启的回滚分支；日志记录各阶段。
- 设置页后台线程不阻塞 UI，检查/下载中禁用互斥按钮，关闭窗口会置取消标记。

## 结论三问

1. **链路逻辑通顺吗？** 主链路通顺；修复 P-01/P-02 后失败回滚与并发启动链路收敛。
2. **是补丁叠补丁吗？** 不是。更新逻辑集中在 `src/updater.rs`，设置页只通过 `UpdUi` 与 `WM_APP_UPDATE` 交互；本次修复直接调整握手时点与启动清理顺序，没有增加特判。
3. **会无法操作/出 bug 吗？** 已识别风险全部修复闭环：P-05 请求代际隔离窗口复用、P-06 错误动作明确、P-07 失败统一回滚并重启、P-08 清单平台 fail-closed、P-09 精确进度、P-10 单表面提交消除闪烁。无未关闭的高/中风险项。

## 验证记录

- `cargo test --release`：60 项通过（新增 `rollback_restores_old_exe_and_removes_backup`、清单错误平台拒绝与握手/清理断言）。
- 开发机实测（临时目录 `C:\Temp\ql_walkthrough_test*`）：
  - 损坏 `state.json` 且 `--update-ready tokbroken` 时 **不写** `update/ready-tokbroken.txt`（P-01 修复生效）。
  - 正常启动 `--update-ready tokok` 后写入 `ready-tokok.txt`（`version=0.3.1` 本轮构建）。
  - 第一实例运行中预置 `update/staging/keep.bin`、`package.zip`、`ready-old.txt`；启动第二实例后立即退出且三者全部保留；第一实例退出后再次由单实例启动，三者被清理（P-02/P-03 修复生效）。
- 图像回归（开发机 `C:\Temp\ql_frame_test`、4070S `C:\Temp\ql_upd_4070`）：无玻璃与旧版亚克力下空态占位、输入 `ab`、Tab 切本地文件、清空恢复占位均正常，光标在 `ab` 后可见；连续输入 `x/y/z` 的多帧抓拍均为完整一帧（无空白/半帧/旧文字残留）。4070S 截图见 `v032_empty_legacy.png`、`v032_typed_legacy.png`、`v032_files_legacy.png`。
- 此前 4070S 真实升级验证仍有效：v0.3.0 → v0.3.1，`apply.log` 四阶段成功，`icons/` 聚合哈希不变，`state.json` 仅 revision 24→25。

## 残余风险与后续

- 本轮修复后版本升至 v0.3.2（4070S `D:\Tool\QuickLaunch` 已先行部署该构建用于界面/闪烁实测）；仓库尚未发布 v0.3.2 Release/清单，真实 4070S 的 v0.3.1 → v0.3.2 在线升级回归需在发布后补测。
- 普通（无玻璃）模式的占位提示仍是独立 STATIC 子窗口，但已去掉同步串联重绘并处理 `WM_ERASEBKGND`；若后续观察到该子窗口仍有残影，可再评估统一到 EDIT 自绘（需先验证 `EM_SETCUEBANNER` 依赖）。
