---
id: docs.release
title: 构建、测试与发布
summary: QuickLaunch 的本地构建、测试、本地门禁、Windows 发布部署与在线更新发布步骤。
type: how-to
kind: standard
status: active
owner: "@simiely"
topics: [development]
defines: release-process
source_type: code
source: Cargo.toml
last_reviewed: 2026-12-31
related: []
---
# 构建、测试与发布

## 环境

- Windows 10/11 x64；Rust 1.101.0（`x86_64-pc-windows-gnu` 工具链可用于本机 Windows 构建）。
- Python 3（本地文档门禁与生成清单）：`python -m pip install -r requirements.txt`。
- GitHub CLI `gh`（上传 Release 资产，可选）。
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

当前测试数：97（`cargo test --release`）。已知 `cargo build --release` 有编译告警，作为技术债记录，暂不作为门禁失败条件。

## Windows 发布/部署步骤（手动覆盖）

1. 停止正在运行的 `quicklaunch.exe`。
2. 备份现有 `quicklaunch.exe`。
3. 复制 `target\release\quicklaunch.exe` 到发布目录。
4. 启动新版；首次启动会在同目录生成 `config-sync.manifest.json`，并把旧版 exe 同目录的 `state.json` 自动迁移到 `%LOCALAPPDATA%\quicklaunch\`（`settings.json`/`urls.json` 在 `config\`）；旧文件保留不覆盖，`icons/` 与 `local-state.json` 等本机数据不被同步。
5. 打开设置窗口确认版本号为 `v0.3.18`（或本次版本）。

## 在线更新发布

客户端约定：

- 清单固定读取 `https://raw.githubusercontent.com/Simiely/app-releases/main/quicklaunch/latest.json`，`schema: 2`。
- 安装包托管在 `Simiely/quicklaunch` 的 GitHub Release：命名 `QuickLaunch-<版本>-win-x64.zip`，zip 根目录只有 `quicklaunch.exe`。
- Release 标签 `v<版本>`；清单 `version` 不带 `v`；`platforms.windows-x86_64` 包含 `variant: "onefile-zip"`、`url`、`size`、`sha256`。
- 发布顺序必须是：**先上传 zip 资产 → 再提交 app-releases 清单**；否则客户端会拿到尚不存在的下载地址。

本地生成发布物：

```powershell
# 1) 同步版本号并提交后：测试 + 构建 + zip + size/sha256
pwsh tools/make-release-package.ps1 -Version 0.3.1

# 2) 生成 app-releases 清单（自动校验 zip 只含根目录 quicklaunch.exe）
python tools/make-manifest.py --version 0.3.1 ^
  --zip dist\QuickLaunch-0.3.1-win-x64.zip ^
  --notes "本次更新说明" ^
  --out ..\app-releases\quicklaunch\latest.json

# 3) 上传 Release 资产（已存在则覆盖上传）
gh release view v0.3.1 --repo Simiely/quicklaunch *> $null
if ($LASTEXITCODE -ne 0) {
  gh release create v0.3.1 --repo Simiely/quicklaunch --title "QuickLaunch v0.3.1" --notes "本次更新说明"
}
gh release upload v0.3.1 dist\QuickLaunch-0.3.1-win-x64.zip --repo Simiely/quicklaunch --clobber

# 4) 提交并推送 app-releases 清单（等 zip 可下载后再推）
git -C ..\app-releases add quicklaunch/latest.json
git -C ..\app-releases commit -m "quicklaunch: v0.3.1"
git -C ..\app-releases push
```

验证：

```powershell
# 退出码 0=最新，3=发现新版，1=失败
target\release\quicklaunch.exe --check-update
```

- 应用内路径：设置 →「关于与更新」→「检查更新」→「下载并安装」→「立即重启并更新」。下载、SHA-256 校验和解压都在后台线程完成；UI 线程零网络 I/O。
- 替换过程：复制当前 exe 为 `update/apply-<pid>.exe`（`CREATE_NO_WINDOW`），旧进程退出后备份为 `update/quicklaunch.exe.old`、同盘原子替换、启动新版并用 `--update-ready <token>` 握手；新版在主窗口与热键初始化成功后写入就绪标记（等待上限 60 秒），失败自动回滚并重启旧版。结果写入 `update/apply.log`。
- 兼容性：只替换 `quicklaunch.exe`，不触碰 `config-sync.manifest.json` 与 `%LOCALAPPDATA%\quicklaunch` 下的配置、网址、图标缓存；程序目录不可写时设置页给出明确错误与「手动下载」。
- 配置同步标准 v1：安装根目录清单 `config-sync.manifest.json` 由程序启动时确保存在并指向 `%LOCALAPPDATA%\quicklaunch\config\`；发布 zip 仍只含 `quicklaunch.exe`，因此旧版自更新器可平滑升级，清单在首次启动后自动生成。
- 已知注意：`raw.githubusercontent.com` 有约 5 分钟 CDN 缓存（清单附带时间戳尽量绕开）；PowerShell 脚本如需在 Windows PowerShell 5.1 运行须保存 UTF-8 BOM；隐藏子进程用 `CREATE_NO_WINDOW`，不要用 `DETACHED_PROCESS`。

## 发布检查清单

- [ ] 设置窗口版本号与 `Cargo.toml` 一致
- [ ] 开机自启：默认开启时 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `QuickLaunch` 指向当前 exe，关闭后移除
- [ ] `cargo test --release` 全部通过（当前 97 项）
- [ ] 本地门禁 `pwsh tools/check-local.ps1` 通过
- [ ] 在线更新：zip 已上传 Release，`latest.json` 已推送，`--check-update` 返回预期退出码
- [ ] 真实升级验证：升级后版本号正确、`config-sync.manifest.json` 存在且为 `{"schema":1,"app_id":"quicklaunch"}`、`config\settings.json` 与 `config\urls.json` 在 `%LOCALAPPDATA%\quicklaunch\config\`、`local-state.json`/`icons/` 哈希不变、`update/apply.log` 记录成功
- [ ] 配置同步验证：旧版 exe 同目录 `state.json` 自动迁移且旧文件保留；只有 `config\` 被同步；`settings.json` 与 `urls.json` 分别更新互不扰动
- [ ] 运行数据和个人配置未被提交到 Git
- [ ] `third_party/Everything/` 的 DLL 与许可证说明随仓库保留

