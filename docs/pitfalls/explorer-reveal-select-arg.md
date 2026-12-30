---
id: docs.pitfalls.explorer-reveal
title: "在文件夹中显示：/select, 必须与路径分开传参"
summary: Rust Command 把 /select,"path" 作为单个参数传给 explorer 时会被二次转义，导致打开桌面或文档目录。
type: explanation
kind: pitfall
status: resolved
owner: "@simiely"
topics: [desktop]
severity: high
symptom: "点击「在文件夹中显示」后打开 Desktop 或 Documents，而不是目标文件夹。"
cause: "拼成单个参数 /select,\"path\" 后，Rust 对内部引号再转义，explorer.exe/Arke 解析失败回退默认目录。"
detect: "对无空格与含空格路径分别物理点击「在文件夹中显示」，检查是否打开目标目录并选中目标文件。"
avoid: "使用 Command::new(\"explorer.exe\").arg(\"/select,\").arg(path) 两个独立参数。"
recover: "抽出 explorer_reveal_command 并补单测；实测无空格/含空格路径都打开 files 目录且文件被选中。"
applies_to: ["docs.architecture"]
source_type: code
source: src/platform/win.rs
last_reviewed: 2026-12-30
related: ["docs.usage:see-also"]
---
# 在文件夹中显示：`/select,` 必须与路径分开传参

**TL;DR**：`explorer.exe /select,"path"` 不能作为一个参数传给 Rust `Command`；应拆成 `.arg("/select,").arg(path)`。

- **问题**：点击「在文件夹中显示」没有定位目标文件，甚至打开桌面或文档目录；路径含空格时更明显。
- **根因**：单个参数里包含引号，Rust 会再次加引号并转义内部引号，explorer / Arke 的命令解析失败。
- **解决**：抽出 `explorer_reveal_command(path)`，依次传入 `/select,` 和路径；在 `mod tests` 增加参数分离单测。
- **预防**：Windows shell 参数一律用独立参数传递；回归时同时覆盖无空格与含空格路径，并确认目标文件处于选中状态。