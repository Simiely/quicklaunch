---
id: docs.pitfalls.list-click-redraw
title: "列表点选：更新选中状态后必须重绘列表区域"
summary: 鼠标点击结果行后选中框停在旧位置，是因为 select_list_row 未让列表区域失效重绘。
type: explanation
kind: pitfall
status: resolved
owner: "@simiely"
topics: [desktop]
severity: medium
symptom: "点击结果列表任意一行，选中框仍停留在第一行或键盘上次停留的行。"
cause: "select_list_row 只更新选中索引，没有调用 invalidate_list_region 触发自绘列表重绘。"
detect: "启动后点击第 4 行、滚轮后点击、点击后按方向键，分别截图确认选中框位置。"
avoid: "所有修改选中项的自绘列表交互都同时调用 invalidation，不只改状态数据。"
recover: "在 select_list_row 末尾调用 invalidate_list_region(app)；回归点选、滚轮后点选和方向键。"
applies_to: ["docs.architecture"]
source_type: code
source: src/platform/win.rs
last_reviewed: 2026-12-30
related: ["docs.usage:see-also"]
---
# 列表点选：更新选中状态后必须重绘列表区域

**TL;DR**：鼠标点击后选中框不移动，不是索引没更新，而是列表没有重绘。

- **问题**：点击结果行后，选中框仍停留在旧行；键盘方向键移动后点击同样异常。
- **根因**：`select_list_row` 只更新状态，末尾没有触发列表区域重绘。
- **解决**：在 `select_list_row` 末尾调用 `invalidate_list_region(app)`；在开发机实测点选、滚轮后点选、方向键均正确跟随。
- **预防**：自绘控件的任何状态变化都要同步检查重绘范围；交互回归脚本应包含点击、滚动后再点击和键盘切换。