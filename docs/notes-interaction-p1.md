# 交互对齐 P1：列表与选择语义 + 框选 + 自动滚动 + 视觉 token

> 规格来源：`docs/notes-interaction-audit.md`（已逐条对 Qt `560a9c9` 核对）+ 本轮任务书。
> Qt 原文引用集中在 `qml/FilePane.qml:1880-2140 / 2260-2380` 与 `qml/PaneArea.qml`。
> 本文记录：每条行为的实现位置、每个数值的来源、怎么自动验收、以及还没做的部分。

## 0. 一句话结论

A–F 六组全部落地（A/B/C/D/E/F 逐条见下），唯一主动放弃的是 **B10 Alt 跨分栏框选**：
GPUI 里做跨窗格矩形分发要重做 PaneArea 那一层（矩形盖在所有窗格之上 + 按窗格求交），
本轮按任务书允许的范围**只做单窗格**，选项留空。除此之外没有已知偏差。

## 1. A 选择语义

| # | 要求 | 实现 |
|---|---|---|
| A1 | 已选中行：按下不改选择；松手未拖动（<4 DIP）→ 收缩单选，Ctrl 则取消该项 | `file_panel.rs` `list_mouse_down` / `list_mouse_up` + `RowPress{ctrl}` |
| A2 | Ctrl/Shift 判定在**按下时**记录 | `RowPress.ctrl` 与 `BandDrag.additive` 都在 `mouse_down` 写入，松手只读它 |
| A3 | 空白单击只清本窗格、延迟 250ms；双击清所有窗格 | `root.rs` `blank_click_single` / `apply_pending_blank_clear` / `clear_all_pane_selections` + `blank_click_consumed` |
| A4 | gutter 28 DIP 永不抢点击；3 DIP 竖条只表示选中 | `hit_test` 在 `local.x < 28` 直接返回 None（空白）；行的可交互区从 gutter 之后开始；竖条由 `row_chrome` 决定 |
| A5 | 点窗格任意处先激活 | `render_pane` 的 `on_mouse_down` 仍先 `activate_pane` |

Qt 的语义细节（照抄，不是发明）：

- **未选中的行按下即选中**，且这一笔随后拖动就是**框选**（Qt `rowDragMode = wasSelected`）；
- **已选中的行按下不动选择**，拖动 = 拖出文件；所以"从第 1 行往下拖框"在 Qt 里必须先选中第 1 行。
  这一条改变了 M2b2 的旧行为（原来任何行按下都能直接拖出），是对齐 Qt 的**有意变更**，
  与 `notes-interaction-audit.md` §"明确的设计意图"第 6 条（同窗格拖文件先单击选中再按住拖）一致。
- 空白单击的 250ms 延迟是为了让双击来作废它；`blank_click_consumed` 只在"双击之后的那一次 release"
  生效，**下一次按下时复位**（Qt `bandPress` 开头做同样的事）。不复位的话，双击之后的下一次普通
  空白单击会被静默吞掉。

数值来源：`bandThreshold = 4`、`blankClickDelay = 250`（`PaneArea.qml` 顶部常量）。

## 2. B 框选

| # | 要求 | 实现 / 数值 |
|---|---|---|
| B6 | 位移 > 4 DIP 才进入框选 | `band_threshold_reached(dx, dy)`：**逐轴** `|dx|<4 && |dy|<4` 才算没动（Qt 原样；欧氏距离会把 3.9×3.9 的斜向手抖判成 5.5 DIP 的框选） |
| B7 | 自动滚动：`clamp(移出量×12, ±1200)` DIP/s、16ms 一帧、单帧 ≤19.2；直接累加 offset | `auto_scroll_speed` / `auto_scroll_step` + `FilePanel::band_autoscroll_tick` + `RootView::ensure_band_autoscroll`（16ms 的 `cx.spawn` 循环，指针回到窗格内/到顶到底就停表） |
| B8 | 锚点钉内容坐标 | `BandDrag.start_content/current_content` 存 `y + scroll`；`screen_rect(scroll)` 每次现算屏幕矩形。探针结果里 `startRow == startRowAfter` 就是这条断言 |
| B9 | 纯垂直拖动也能选整行 | 详情视图的矩形**宽度不参与**行命中；图标视图 `band_cells` 在 `width<=0` 时兜底整行宽 |
| B10 | Alt 跨分栏 | **未做**（见 §8 妥协） |

基线（Qt `bandPress`）：`bases[id] = extend ? snapshot : {}`，即**非 Ctrl 的框选从空集开始**，
框外的旧选中一律落选。行上起手也一样（"那一笔红利要能被框结果覆盖掉"）。

自动滚动的上限用 `max_scroll_offset()` 自己夹（`rows × 行高 − 视口高`），不指望滚动句柄下一帧替你夹——
否则最后一帧会多滚出一截。

## 3. C 视觉 token

| 项 | 值 | 位置 |
|---|---|---|
| hover | `#242424` | `theme::list_row_hover()`（与侧栏用的 `row_hover_background()` 白叠加**故意分开**：文件行要能在截图里直接取 RGB 对照 Qt） |
| 选中（活动窗格） | `#2f4d76` | `theme::row_selected_background()` |
| 选中（非活动） | `#3a3a3a` | `theme::row_selected_inactive()` |
| 强调/竖条 | `#4c9aff` | `theme::accent()` |
| 竖条宽 | 3 DIP | `theme::ACCENT_BAR_WIDTH`（Qt 的条件是 `选中 && activePane` 才亮，非活动窗格没有条） |
| gutter | 28 DIP | `theme::GUTTER_WIDTH`；行内容左内边距 = gutter + 10，右内边距 30（Qt `anchors.leftMargin: pane.gutter + 10`） |
| 行高 | 28 | 保持原值（Qt 的 `contentHeight/count` 实测也是 28） |
| 网格六档 | cellWidth `[72,96,116,140,168,200]`、iconSize `[32,40,48,60,72,88]` | `theme::ZOOM_CELL_WIDTHS` / `ZOOM_ICON_SIZES`（P2 才接 Ctrl+滚轮） |
| 网格高度 | `max(cellWidth-12, iconSize+38)` | `theme::icon_cell_height()`，每帧按**实际列宽**现算（默认 104 宽 + 64 图标 → 102；旧值写死 92） |

颜色与竖条带 `activePane` 条件是照 Qt 委托里两个 `Rectangle` 抄的：
行底色 `selected ? (active ? #2f4d76 : #3a3a3a) : hovered ? #242424 : transparent`。

一行/一格的命中区从 gutter 之后开始：Qt 的行 `MouseArea` 是 `anchors.leftMargin: pane.gutter`，
所以最左 28 DIP 在任何行高上都是空白区，可以从最左缘起手框选。

## 4. D footer toast

- 高 **30 DIP**、**2800ms** 自动消失、绿 `#6fcf97` / 红 `#e06c75`、最大宽 **窗口×60%**，中间省略。
- 实现：`status_bar.rs` 的 `Toast` / `ToastKind` / `render_toast` / `elide_middle`；`root.rs` 的
  `show_toast`（每个 toast 一个 2800ms 定时器，按代号只摘同一条）+ `toast_layer`（绝对定位在
  状态栏上方 8 DIP）。
- 数据源：`poll_all` 里窗格 `status_message` 一变化就同时进下栏 output 与 toast。
  语气由 `ToastKind::classify` 按失败词表判定（宁可把成功说成失败，也不要把失败说成成功）。
- 中间省略：GPUI 只有尾部省略（`text_ellipsis`），这里按"最大字符数"手工截成 头55%/尾45%，
  字符预算 = 窗口宽×60% / 7 DIP。**这是近似**：中文字形比 7 DIP 宽，长中文串会比"刚好 60%"短一点。

## 5. E 键盘补齐

| 键 | 行为 | 位置 |
|---|---|---|
| Alt+Enter | 属性（复用 context_menu 的 properties verb） | 早已存在于 `handle_key_text`（`open_properties` → `show_properties`），本轮只做回归验证 |
| Ctrl+F | 聚焦过滤框 | `root.rs` `focus_filter`（同时置 `filterFocused`，state 可断言） |
| Ctrl+Shift+N | 新建文件夹（走 file_ops 队列） | `file_panel.rs` `create_folder_here` + `unique_folder_name`（新建文件夹 / (2) / (3)） |
| Ctrl+Shift+Tab | 反向切页签 | `file_panel.rs` `prev_tab`（Ctrl+Tab 原本就有） |
| 删除双通道守卫 | 输入框有焦点时窗口/列表快捷键不许吞键 | `probe_key` 现在按焦点分流：过滤框有焦点时按键只进 `filter_key_down`；列表的 Delete 不会被触发 |

Qt 的做法是 `Shortcut.enabled = !textInputFocused()`；GPUI 里过滤框不是列表的祖先，
键本来就不会冒泡到列表，所以"守卫"落在**探针与真实派发的一致性**上：探针也按焦点分流，
这样"Ctrl+A / Delete 在输入框里被吞"能被自动化测出来（见 §7 第 5 条）。

## 6. F 探针（无人值守验收接口）

```jsonc
{"cmd":"bandDragProbe","from":[8,33],"steps":60,"stepPx":24}
// 等价真实框选：阈值、内容坐标锚点、自动滚动与鼠标路径共用同一批函数
// -> {thresholdCrossed, startContentY, startRow, startRowAfter,
//     startScreenYBefore, startScreenYAfter, firstRow, lastRow,
//     selectedSamples[], autoScrollFrames, scrollOffset, bandDragMs}

{"cmd":"clickProbe","x":10,"y":300,"double":false,"ctrl":false,"shift":false}
// 走真实按下/松开：按下即选中、4 DIP 阈值、空白单击延迟、双击清所有窗格
// -> {selectedCount, selectedRows, clearedAll, blankClearScheduled, blankActive, blankClearDelayMs}

{"cmd":"hover","row":3}          // 设置悬停行（截图 hover 色，不注入真实鼠标；省略 row = 清除）
{"cmd":"toast","text":"已删除 3 项","kind":"success"}   // 弹 toast，验收配色与 2800ms 超时
{"cmd":"focusPane","pane":"p2"}  // 切活动窗格（多窗格断言先切再读 state）
{"cmd":"key","key":"N","modifier":"ctrl+shift"}         // 组合键走真实快捷键路径
```

`state` 新增字段（全部与界面同源）：

| 字段 | 含义 |
|---|---|
| `bandThreshold` | 4.0（DIP） |
| `blankClearDelayMs` | 250 |
| `hoverRow` | 当前悬停行 / null |
| `accentBarRows` | 竖条出现的行，**必须与 `selectedRows` 逐项一致**（由 `row_chrome` 反推，结构上不可能不一致） |
| `selectedRows` | 选中行 |
| `bandActive` | 框选是否已越过阈值 |
| `filterFocused` | 过滤框是否有焦点 |
| `toast` | {text, kind, ageMs} / null |
| `layoutSummary.activeTab` | 活动页签序号（验 Ctrl+Tab） |

`--self-test` 从 41 条加到 **46 条**，新增 5 条（编号以实际输出为准）：

1. `band: 4 DIP 逐轴阈值 + 自动滚动档位`
2. `selection: 空白单击延迟 250ms / 双击清所有窗格`
3. `visual: 竖条 == 选中集 + hover/选中/accent 色值`（含六档表与网格高度公式）
4. `toast: 2800ms 超时 + 绿/红语气 + 中间省略`
5. `toast: 绿 #6fcf97 / 红 #e06c75`

## 7. 实测证据（`--path D:\Temp\Bosun-Test --debug-pipe bosun-ix`，窗口 1280×800 @1.5x）

1. **4 DIP 阈值**：`bandDragProbe from=[8,2] steps=3 stepPx=1` → `thresholdCrossed=false`、
   `selectedCount=0`；同一行连点两次 `clickProbe` → `selectedCount` 恒为 1、`bandActive=false`。
2. **框选 + 自动滚动 + 锚点不漂**：`from=[8,33] steps=60 stepPx=24`（从第 1 行往下拖出视口）→
   `firstRow=1 lastRow=75 selectedCount=75 autoScrollFrames=36 scrollOffset=644.16`，
   `startContentY=33.0`、`startRow=1`、`startRowAfter=1`（**起点不漂**），
   `startScreenYBefore=33 → startScreenYAfter=-611.16`（内容确实滚上去了，锚点跟着内容走），
   `selectedSamples=[3,6,8,11,14,16,19,21,24,29,33,38,43,47,52,57,61,66,70,75]` 单调增长。
3. **空白单击 / 双击**：单击 gutter（x=10，等价空白）→ 立即读 `selectedCount=1`、`blankClearScheduled=true`，
   320ms 后 `selectedCount=0`；双击 → `clearedAll=true` 且**两个窗格**都变 0（先 `focusPane p1/p2`
   各选一项，再在 p2 双击空白，读 p1 = 0）；单击则只清本窗格（p2 → 0，p1 仍 1）。
4. **视觉 token（截图取样，`ix-*.png`）**：
   - `ix-hover.png`：行 2（逻辑 y=200..228）取到 **#242424**；
   - `ix-selected-active.png`：行底 **#2f4d76**，竖条 **#4c9aff** 宽 4 物理像素（=3 DIP×1.5 取整）；
   - `ix-selected-inactive.png`：另一窗格变活动后，同一行变 **#3a3a3a** 且**竖条消失**；
   - `ix-toast.png`：toast 顶边逻辑 y=736（= 800 − 26 − 8 − 30），文字/边框取到 **#6fcf97**；
     3000ms 后 `state.toast = null`。
5. **单击语义（走完整 click 路径）**：Ctrl+单击未选中行 → 选中 1 项（**只 toggle 一次**）；
   再 Ctrl+单击同一行 → 0 项；普通单击 → 单选；Shift+单击 → 从锚点连选。
   （这一条是靠"探针也跑 on_click"才测出来的，见 §9 第一行。）
6. **删除双通道**：`Ctrl+F` 后 `state.filterFocused=true`，再敲 `a` → `filter="a"` 且
   `currentIndex` 不变（键进了输入框，没有变成列表首字母跳转）；过滤框有焦点时按 Delete →
   `entryCount` 668→668、选中集不变；焦点回到列表后 Delete → 文件真的进回收站
   （`status="已删除 1 项到回收站 · Ctrl+Z 可还原"`）。
7. **键盘**：`Ctrl+F` 聚焦过滤框；`Ctrl+Shift+N` 连续两次建出「新建文件夹」「新建文件夹 (2)」；
   `Ctrl+T` 新页签后 `Ctrl+Shift+Tab` → `activeTab 0`（location 回到上级），`Ctrl+Tab` → `activeTab 1`；
   `Alt+Enter`（`key=Key_Return modifier=alt`）走属性路径（空选时 `status="属性：没有选中项"`，
   有选中项时调 Shell 的 properties verb）。
8. **10 万项目录（big10w）**：`entryCount=100000`；`ping` 空闲 5–15ms；`bandDragProbe`（60 步、
   36 帧自动滚动）**往返 8ms**、内部 `bandDragMs=0`（`apply_band_range` 只处理区间差集，O(Δ)）；
   框选后立刻连续 `ping` 为 5–11ms，**远低于 50ms** 阈值。
9. **图标视图**：`viewMode=icons` 后 `bandDragProbe from=[100,40] steps=12 stepPx=20` →
   3 个栅格行 × 9 列 = 27 格（`width==0` 兜底整行宽的实证），`startRow==startRowAfter==8`。

截图：`D:\Temp\Bosun-Test\ix-hover.png`、`ix-selected-active.png`、`ix-selected-inactive.png`、
`ix-toast.png`、`ix-details.png`、`ix-icons.png`（连同 `-crop` 版）。

## 8. 妥协与已知偏差

1. **B10 Alt 跨分栏框选未做**：本轮只做单窗格。做跨分栏要在 RootView 之上再有一层
   "盖住所有窗格的框选矩形 + 按窗格求交分发"，与 PaneArea 同构；成本主要在把 `band` 从
   FilePanel 提到 RootView（以及每帧给每个窗格分发一次）。任务书允许本轮留空，选项（`alt`）
   也没加，避免出现"能按 Alt 但没效果"的假象。
2. **网格默认列宽仍是 104**（不是六档之一）：六档与 Ctrl+滚轮缩放属于 P2。P1 只把
   "列宽 → 单元高度"的公式与档位表立起来；默认 104 + 图标 64 算得 102（旧值写死 92）。
   P2 接缩放时只该改"当前档位"，几何全部由公式推。
3. **toast 的中间省略是字符数近似**，不是像素级 ElideMiddle（GPUI 没有）。
4. **Ctrl+Shift+N 不弹命名对话框**：Qt 给的是一个预填「新建文件夹」的输入框。本期的自绘输入
   只有 F2 重命名框（无 IME/无选区），把它扩成通用输入会把这些限制扩散到创建流程；所以直接按
   Explorer 默认名建、重名补 (2)/(3)，建完 F2 改名。
5. **拖文件的手势变了**（见 §1）：按下已选中的行才能拖出，未选中的行按下会先选中并把这一笔
   转成框选。这是 Qt 的语义，不是退化。
6. 图标视图没有左侧 3 DIP 竖条（Qt 网格委托同样没有；竖条是行视图的概念）。

## 9. 踩过的坑（本轮新增）

| 现象 | 根因 | 正解 |
|---|---|---|
| **Ctrl+单击等于什么都没发生** | 一次点击改了两遍选中集：`mouse_down`（按下即选中）+ `on_click`（旧逻辑又 toggle 一次） | 一次点击只留一条设置选中的路径：`on_click` 只负责双击打开；探针 `clickProbe` 也要跑 `on_click` 那一段，否则测不出来 |
| 双击空白之后，**下一次**空白单击静默失效 | `blankClickConsumed` 只在"双击那一次 release"被消费，之后没人复位 | 每次按下复位一次（Qt `bandPress` 开头做同样的事），并同时作废待办的延迟清除 |
| 点空白后 250ms 内点一行，刚选的又被清掉 | 延迟清除只检查"仍是同一次"，没检查"期间有没有新手势" | 按下即作废待办（`begin_pointer_gesture`）；到点时再查一次 `bandActive` |
| 从第 1 行往下拖会带着按下前那批选中 | 框选基线错误地取了当前选中集 | 非 Ctrl 的基线是空集（Qt `bases[id] = extend ? snapshot : {}`） |
| 3 DIP 的斜向抖动误触框选 | 用欧氏距离判 5.5 DIP | 逐轴 `|dx|<4 && |dy|<4`（Qt 原样） |

## 10. 复现命令

```powershell
.\scripts\rust-build.ps1 -SelfTest
Start-Process .\target\debug\bosun.exe -ArgumentList '--path','D:\Temp\Bosun-Test','--debug-pipe','bosun-dev'
.\scripts\ui.ps1 -Pipe bosun-dev -Command @(
  '{"cmd":"navigate","target":"fs:D:/Temp/Bosun-Test/big10w"}',
  '{"cmd":"bandDragProbe","from":[8,33],"steps":60,"stepPx":24}',
  '{"cmd":"clickProbe","x":10,"y":300}',
  '{"cmd":"state"}'
)
```
