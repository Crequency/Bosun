# 交互对齐 P2：滚动系统（平滑滚动条 / 滚轮速度自适应 / Ctrl+滚轮缩放）

> 规格来源：`docs/notes-interaction-audit.md` §3 与 §C、任务书 P2、以及 Qt `560a9c9` 的
> `qml/SmoothScrollBar.qml`（418 行，逐行对照）与 `qml/FilePane.qml:1-240`（档位/缩放锚定）。
> 本文记录：每条行为的实现位置、数值来源、实测数字、以及主动放弃/打折扣的部分。

## 0. 一句话结论

A–D 全部落地。滚动条是**唯一**改内容偏移的入口（`set_scroll_offset`），滚轮一格 **84px**
实测成立，速度自适应实测 1.00×→3.00×、时长 200ms→90ms；六档缩放 + 列表档 + 双栏档
（双栏**真的做了**，不是只记状态）与 `Ctrl+0` 复位档 3 全部可用；档位写进
`session.json` 的 `fileZoomLevel`，重启后恢复。两处已知接口损耗见 §9。

## 1. A 平滑滚动条（唯一滚动入口）

| # | 要求 | 实现 | 数值来源 |
|---|---|---|---|
| A1 | 8 DIP 透明轨道 / 6 DIP 滑块 / 最小 24 DIP | `theme::SCROLL_TRACK_WIDTH / SCROLL_HANDLE_THICKNESS / SCROLL_MIN_HANDLE_HEIGHT` | Qt 同名 property |
| A2 | 内容不溢出整体隐藏 | `file_panel::scroll_metrics(viewport, content, offset).visible`（span > 0.5） | Qt `scrollable` |
| A3 | 静置 0.35 → 活跃 1.0，停手 1200ms 回落 0.35 | `ScrollBarState` + `scrollbar_frame()`；淡入淡出 160ms OutCubic | settings `scroll.idleOpacity / fadeDelay` |
| A4 | 点轨道 = 翻一页；拖滑块跟手（grabOffset） | `scrollbar_press / scrollbar_drag_to / scrollbar_release`；翻页 = `max(40, 视口×0.9)` | Qt `pageBy` |
| A5 | 内容偏移只能由一处写 | `FilePanel::set_scroll_offset`（唯一 `base_handle.set_offset` 调用点，夹紧到 0..max） | Qt 踩坑表「滚轮和滚动条各写 contentY」 |

透明度按**时间**插值而不是按 tick 数累加：16ms 定时器的实际间隔会被调度拉长，
按拍数累加会卡在 0.4 而不是 0.35（首版实测就是这个值）。改成
`alpha = from + (to − from) × out_cubic(elapsed/160ms)` 后 1.5s 读到精确 0.35。

滚动条几何（滑块高/位置）由 `scroll_metrics()` 纯函数算，**渲染与探针读同一份**，
所以不可能出现"探针说在滚动、滑块没动"。

## 2. B 滚轮

| # | 要求 | 实现 | 实测 |
|---|---|---|---|
| B1 | 一格 120 × 0.7 = 84px | `wheel_base_px(angle) = −angle × WHEEL_STEP`；`WHEEL_NOTCH_PX = 84` | 单格：`stepPx=84`、落位 `scrollOffset=84` |
| B2 | EMA τ=80ms | `WheelSpeed::feed`：`α = 1 − e^(−dt/80)` | 16ms 节奏第 5 拍 speed 4.00 px/ms |
| B3 | 间隔 >200ms 或反向归零 | `feed` 的两个早退分支（返回 `reset=true`） | self-test 覆盖两种边界 |
| B4 | k=smoothstep((speed−0.5)/(2.5−0.5))，倍率 1–3×、时长 200–90ms | `speed_norm / smoothstep / wheel_gain_for_speed / wheel_duration_for_speed` | 慢 1.00×/200ms，快 3.00×/90ms |
| B5 | pixelDelta 优先于 angleDelta | `wheel(angle, pixel_delta)`：pixel_delta ≠ 0 时按像素算 | 纯函数 + 代码路径 |
| B6 | 无惯性/fling | 只有"到达目标即停"的 OutCubic 动画 | — |

滚动实现与 Qt 一致：`animateTo` 从**当前** offset 重启到新目标（不是排队累积），
所以连滚时内容连续；代价是"落位总位移 < 各拍 stepPx 之和"，Qt 同样如此。

实测（`big10w` 10 万项，探针连发 5 格）：

| 拍 | stepPx | 倍率 | 时长 | 速度(px/ms) | 新手势 |
|---|---|---|---|---|---|
| 1 | 84.0 | 1.000 | 200ms | 0.00 | 是 |
| 2 | 113.8 | 1.354 | 181ms | 1.04 | 否 |
| 3 | 228.6 | 2.722 | 105ms | 2.03 | 否 |
| 4 | 252.0 | 3.000 | 90ms | 3.03 | 否 |
| 5 | 252.0 | 3.000 | 90ms | 4.00 | 否 |

## 3. C Ctrl+滚轮缩放

| # | 要求 | 实现 |
|---|---|---|
| C1 | 六档 cellWidth / iconSize / cellHeight | `theme::ZOOM_CELL_WIDTHS / ZOOM_ICON_SIZES / zoom_geometry()`（高度 = `max(w−12, icon+38)`） |
| C2 | 0..5 网格 → −1 列表 → −2 双栏 | `theme::clamp_zoom` / `FilePanel::set_zoom_level`（唯一入口） |
| C3 | 每格 ±1 档 | `zoom_step(delta)`；Ctrl+滚轮与 Ctrl+=/− 同一入口 |
| C4 | Ctrl+= / Ctrl+- / Ctrl+0（复位档 3） | `RootView::handle_shortcut_keys`；键名同时认 `=`/`+`/`equal`/`add` 与 `-`/`minus`/`subtract`/`0`/`numpad0` |
| C5 | 缩放后锚定当前行（居中） | `anchor_row()` + `zoom_anchor_offset()`；在 render 里几何算完后落位（Qt 的 `Qt.callLater` + `positionViewAtIndex(anchor, Center)`） |
| C6 | 档位进 session.json 并重启恢复 | `bosun_core::session::PaneState.file_zoom_level`（camelCase → `fileZoomLevel`） |

六档实测 `gridCell`（本机 150% DPI，窗格宽 ~998 DIP）：0→**72×70**、1→**96×84**、
2→**116×104**、3→**140×128**、4→**168×156**、5→**200×188**；−1 列表、−2 双栏 →**499×34**（列宽 = 窗格宽/2）。

**双栏是真的做了**，不是"只记录状态"：Qt `twoColGrid` 的 `cellHeight: 34`、`cellWidth: width/2`、
图标 18、图标与名称横排——`render_two_column_cell` 按这套实现（选中/hover 底色仍走
`row_chrome`，与网格档同色）。

锚定实测：选中第 50000 行，档 3→2 后屏幕 y=276（视口 656），2→1 后 y=286——
两档都正好落在 `(视口−单元高)/2` 的居中位置，没有飞出视口。

## 4. D 探针

| 命令 | 行为 | 返回 |
|---|---|---|
| `{"cmd":"scroll","angle":-120}` | 走真实滚轮路径（EMA + 动画） | 增加 `offset`、`target`、`offsetBefore`、`basePx`、`stepPx`、`gain`、`speed`、`durationMs`、`reset`、`wheelStepPx` |
| `{"cmd":"scroll","rows":N}` | 定位到某行顶部（原有语义） | 同上（不带 stepPx 字段） |
| `{"cmd":"scrollbar","action":"state"}` | 只读几何 | `scrollbar:{visible,thumb,thumbTop,alpha,dragging,hovered,span}` |
| `{"cmd":"scrollbar","action":"page","direction":±1}` | 翻一页 | 同上 |
| `{"cmd":"scrollbar","action":"drag","y":N}` / `"dy":N` | 按下 / 继续拖（跟手） | 同上 + `dragging` |
| `{"cmd":"scrollbar","action":"release"}` | 松手（开始淡化计时） | 同上 |
| `{"cmd":"zoom","delta":±1}` / `{"cmd":"zoom","level":N}` | 换一档 / 直接落档 | `zoomLevel`、`viewMode`、`gridCell`、`scrollOffset`、`anchorRow`、`viewportHeight` |

`state` 追加：`wheelStepPx`、`scrollbar:{visible,thumb,alpha}`、`viewportHeight`、
`gridCols`、`gridCellWidth`、`gridCellHeight`、`zoomLevel`、`gridCell`、`zoomAnchorRow`。

## 5. 自检

`--self-test` **50/50 通过**（原 46 条 + 本轮 4 条）：

- 44. 一格滚轮 = 84px（120×0.7；`Lines(3) → 120` 的反算也一起钉住）
- 45. EMA 速度倍率边界：慢 200ms/格 → 1.00×/200ms；快 16ms/格 → 3.00×/90ms；间隔 500ms 与反向都归零
- 46. 六档几何 + 档位夹紧（9→5、−9→−2、−1→−1）+ `Ctrl+0` 档 3
- 47. 锚定行换档后仍在视口内（网格与列表两种行高都算一遍）

## 6. 实机验收（`--path D:\Temp\Bosun-Test --debug-pipe bosun-ix2 --session-dir D:\Temp\Bosun-Test\ix2`）

| 验收项 | 实测 |
|---|---|
| 10 万项载入 | `modelCount=100000` |
| 单格滚轮 | `stepPx=84`、落位 `offset=84`（row 3） |
| 连发 5 格 | `84 / 113.8 / 228.6 / 252 / 252`，倍率 1.00→3.00，时长 200→90ms |
| 六档往返 | 72×70 → 96×84 → 116×104 → 140×128 → 168×156 → 200×188；再降到 −1（列表）→ −2（双栏 499×34） |
| Ctrl+0 | 任意档 → 3（140×128），`handled=true` |
| Ctrl+= / Ctrl+- | 3→4→3，`handled=true` |
| 缩放锚定 | 第 50000 行换档后屏幕 y=276/286（视口 656），居中不丢 |
| 点轨道翻页 | `offset 0 → 567`（= 0.9 × 视口 630） |
| 拖滑块跟手 | 按下不改 offset（grabOffset 生效）；+60px → offset 279574（≈ 10% 内容），再 −40px 回落 |
| 1200ms 回落 | 松手瞬间 `alpha=1.0` → 1.5s 后 `alpha=0.35`（精确值，不是 0） |
| 滚动期间 ping | 10 万项连续滚动时各跑一轮：20 次 → 最大 **9ms** / 均值 6.5ms；15 次 → 最大 **21ms** / 均值 10.7ms（首次冷启动那次 54ms，之后不再出现） |
| 会话恢复 | `session.json` 里 `fileZoomLevel=3`，重启后 `zoom=3 / grid=140×128` |

截图（`D:\Temp\Bosun-Test\`）：

- `ix2-scrollbar-active.png`（滚动后 100ms，`scrollbar.alpha=0.95`，滑块亮）
- `ix2-scrollbar-idle.png`（停手 1.6s，`alpha=0.35`，滑块暗但仍可见）
- `ix2-scrollbar-active-crop.png` / `ix2-scrollbar-idle-crop.png`（右缘 40px 条带放大对照）
- `ix2-zoom-0.png`（72×70）、`ix2-zoom-3.png`（140×128）、`ix2-zoom-5.png`（200×188）、
  `ix2-zoom-two-column.png`（499×34 双栏）

## 7. 改动落点

- `crates/bosun-ui/src/theme.rs`：滚动/缩放常量（轨道 8、滑块 6、最小 24、0.35/1.0、1200ms、
  τ=80、0.5/2.5、1–3×、200–90ms、六档表、双栏 34/18）
- `crates/bosun-ui/src/file_panel.rs`：`WheelSpeed`、`ScrollAnim`、`ScrollBarState`、
  `scroll_metrics`、`zoom_anchor_offset`、`wheel/`wheel_event`、`scroll_frame_tick`、
  `scrollbar_press/drag_to/release/page/hover`、`set_zoom_level/zoom_step/zoom_reset`、
  滚动条覆盖层与双栏格渲染
- `crates/bosun-ui/src/root.rs`：16ms 滚动节拍器、`probe_scroll` / `probe_scrollbar` / `probe_zoom`、
  Ctrl+= / Ctrl+- / Ctrl+0
- `crates/bosun-app/src/bridge.rs`：`scrollbar` / `zoom` 两个请求与 UiCommand
- `crates/bosun-app/src/runtime.rs`：`state` 新字段
- `crates/bosun-app/src/selftest.rs`：第 44–47 条断言
- `crates/bosun-core/src/session.rs`：`PaneState.file_zoom_level`（含 `clamp_zoom`、读盘兼容 `zoomLevel`）

## 8. 与 P1 的边界

P1 的选择/框选语义没动：`BandDrag`、`list_mouse_*`、空白单击 250ms、4 DIP 阈值、
自动滚动 16ms/±1200 全部原样。本轮只新增"滚动/缩放"两条独立路径；框选自动滚动仍直接
走 `set_scroll_offset`（与滚轮同一个落点）。

## 9. 妥协与已知损耗（如实记录）

1. **GPUI 不给原始 angleDelta**：Windows 后端把滚轮换算成 `ScrollDelta::Lines`
   （行数 = 系统"每次滚动行数"，默认 3）。要还原 Qt 的 84px/格只能按默认值反算
   （`lines/3×120`，见 `theme::WHEEL_LINES_PER_NOTCH`）。**系统把行数改成 5 行时，
   一格会变成 140px**——这条只能等 GPUI 暴露原始刻度或接 `SPI_GETWHEELSCROLLLINES`
   （要动 bosun-win，超出本轮改动范围）。
2. **滚轮手感未做真人验证**：本会话禁止模拟鼠标键盘，所以"滚轮事件的真实到达路径"
   （`on_scroll` → `wheel_event`）只由代码与探针同源逻辑保证，没有真人滚一次。
   探针走的是同一个 `wheel()`，EMA/倍率/时长都是真代码算的。
3. **拖滑块只覆盖轨道内**：GPUI 的 `on_mouse_move` 只在指针命中元素时派发，指针移出
   8 DIP 轨道后不会再跟手（Qt 的 MouseArea 有隐式抓取）。松手已在列表区兜底收尾，
   所以不会卡住 dragging 状态。要完全一致需要 `on_drag_move` 那套捕获机制。
4. **停留位置**：会话只存档位（`fileZoomLevel`），不存"按文件夹记忆档位"
   （Qt 的 `zoomMemory`），这一项属于设置界面范畴。
5. **翻页位移用的是上一帧的视口高**：探针在换档后立刻翻页会拿到旧视口（实测 630 vs 656），
   差 4%；真人操作时帧已经刷新，不构成问题。
