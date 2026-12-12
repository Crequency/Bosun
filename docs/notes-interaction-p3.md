# 交互对齐 P3：侧栏语义 + 窗口观感

> 规格来源：`docs/notes-interaction-audit.md` §6（侧栏与外壳）/ §8（反馈）/ §10（窗口与标题栏）/
> 设计意图 #7（边栏开关就是工具图标本身）+ 本轮任务书。Qt 原文只读引用：
> `qml/RightSidebar.qml`（图标栏/折叠语义）、`src/platform/window_chrome.cpp`（caption 命中/
> 悬停/缩放边框）、`src/platform/wallpaper_tone.cpp`（壁纸亮度 → surfaceAlpha）。
> 本文记录：每条行为的实现位置、数值来源、实测数字、主动放弃或打折扣的部分。

## 0. 一句话结论

A–E 五组全部落地：左栏「页签即开关」、右栏**常驻 36 DIP 图标栏** + 内容 150..min(720, 60%)、
收起时三宽度一起归零、700ms 写盘门 + 停手 400ms 合并、caption 悬停 60ms 采样（关闭按钮
`#c42b1c`）、壁纸亮度 → `surfaceAlpha`（实测 0.4003）、8 DIP 缩放边框（真窗口过程）、
关闭过渡 **真的做了**（GPUI 有正式 API `Window::on_window_should_close`）、状态栏三段。
`--self-test` 从 50 条加到 **53 条**，全过。

## 1. A 侧栏折叠语义（设计意图 #7）

| # | 要求 | 实现 |
|---|---|---|
| A1 | 点左栏**已激活**视图页签 = 收起左栏 | `shell.rs` 页签 `on_click` → `RootView::click_left_tab`：`visible && 视图相同` 时置 `left.visible=false` |
| A2 | 点别的页签 = 切换并展开 | 同一个函数走 `set_left_view` + 强制 `visible=true` |
| A3 | 右栏加 36 DIP 图标栏（rail），点已激活图标 = 收起**内容区** | `shell.rs::right_sidebar` = `[内容区(可选)][rail]`；`RootView::click_right_tool` 同一条规则 |
| A4 | 不新增独立开关按钮 | 左栏原来的 `«` 折叠按钮与右栏的 `»` **已删除**；开关就是页签 / 图标 |
| A5 | 右栏总宽 = 36 + 内容宽；内容 min 150 / max min(720, 窗宽×60%) | `theme::{SHELL_RAIL_WIDTH, RIGHT_CONTENT_MIN, RIGHT_CONTENT_MAX, RIGHT_CONTENT_MAX_RATIO}`；`shell::right_content_range / clamp_right_content` |
| A6 | 收起 = 三宽度一起收 0 | `shell::SidebarWidths::COLLAPSED`（preferred/min/max 全 0），渲染读同一个函数 |
| A7 | 首帧后 700ms 内不写宽度 | `RootView::{first_frame_at, width_ready, shell_for_disk}` + `SHELL_WIDTH_GATE_MS = 700` |
| A8 | 拖动每帧只改内存，停手 400ms 才落盘 | `end_shell_drag` 起 400ms 定时器（带代号，新拖动会作废旧约）→ `commit_shell_width` |

折叠语义的细节：

- 左栏收起是**整条消失**（`width=0`、不渲染），所以「点别的页签展开」这条只能在收起**之前**
  或通过 Ctrl+B / 命令面板重新打开。Qt 的左导航栏没有图标栏，用户也是靠快捷键/菜单回来的；
  本轮按任务书不额外造左栏 rail（那会变成第二个入口，违反 #7）。
- 右栏收起只收内容区，rail 仍在（这也是 Qt 刻意的：「收起后也还有地方把面板点回来」）。
- 状态里 `sidebar.right.width` 是**内容宽**（收起时 0），`railWidth` 恒 36，`total` 是
  `rail + 内容`（收起时 36）。`layoutSummary.left/right.width` 保留旧字段（内存里的宽度），
  两处一旦打架以 `state.sidebar` 为准。

### 宽度跨重启（一处妥协，见 §7-2）

core 的 `ShellLayout::sanitized()` 会把 `right.width` 夹到 **240..600**（M3a 的旧 schema），
与 A5 的 150..720 冲突，而本轮边界不允许改 core。于是：

- 夹取在 UI 侧（`shell::clamp_right_content`）；
- 精确内容宽写进**侧车** `<session-dir>/shell.json`（`rightContentWidth`），启动时覆盖会话值。

## 2. B 窗口观感

### 2.1 caption 悬停（NC 区收不到 enter/leave）

- 采样：`bosun_win::window_chrome::caption_hover(hwnd)` = `GetCursorPos` → `WindowFromPoint`
  （必须命中本窗口，否则别的窗口压过来也会亮）→ `ScreenToClient` → 三个 46×48 矩形判定。
- 节奏：`bridge::start_caption_poll` 每 **60ms**（`theme::CAPTION_POLL_MS`）一次，落地为
  `RootView::set_caption_hover`；只在状态变化时 `cx.notify()`。
- 绘制：`titlebar::render(mica, title, hover)`：min/max 用 `theme::hover_background()`（白 8%），
  **close 用 `theme::close_hover_background()` = `#c42b1c` 且字变白**。
- 元素级 `.hover()` 已被移除：NC 区永远不会触发它，留着只会骗人（注释写在 titlebar 模块头）。
- 探针可以强制：`{"cmd":"shell","action":"captionHover","target":"close|min|max|none|auto"}`；
  强制期间忽略真实光标，`auto` 恢复跟随。

### 2.2 8 DIP 缩放边框 + caption 命中（真窗口过程）

GPUI 只接管了 `WindowControlArea` 的 4 个区域，并自己算了**上边**一条 frame 厚度
（`SM_CXSIZEFRAME + SM_CXPADDEDBORDER`），左右下仍是系统的 1px。Qt 的做法（也是本轮的实现）：

- `window_chrome::install_hittest(hwnd)` 用 `SetWindowLongPtrW(GWLP_WNDPROC)` 套一层窗口过程，
  只接管 `WM_NCHITTEST`：**caption 按钮优先**（按钮盖住边框角，和 Windows 原生一致）→ 再判最外
  8 DIP 的边框（四边四角、最大化时跳过）→ 其余 `CallWindowProcW` 交回 GPUI。
- 探针 `{"cmd":"shell","action":"hittest","x":<客户区物理像素>,"y":...}` 用 `SendMessageW(WM_NCHITTEST)`
  读**真实返回值**（不是复算公式）。
- 注意：`hittest` 只对**我们接管的部分**有意义。GPUI 自己的 `HTCAPTION/HTCLOSE...` 由它跟踪的
  “当前悬停元素”决定，与探针给的坐标无关，所以探针在标题栏中点会得到 `client`——这不是 bug。

### 2.3 surfaceAlpha（壁纸亮度）

`surfaceAlpha = 0.35 + 0.30 × L`，L 未知 0.50（Qt 原式）。实现：

- `bosun_win::wallpaper::sample()`：`SystemParametersInfoW(SPI_GETDESKWALLPAPER)` 取路径 →
  `image::open` 直解（本机壁纸是 JPEG；feature 合并让它可解）→ 16×16 最近邻采样 →
  `0.299r + 0.587g + 0.114b` 求均值；解不了再走 Shell 缩略图（`IShellItemImageFactory`，32px）。
- 结果写进 `theme::set_surface_alpha()`（全进程一个原子值）；panel/sidebar/statusbar/chrome 的
  底色 alpha 全部由它现算（`theme::translucent`），不再有写死的 `0xcc`。
- `state.wallpaper = {path, luminance, surfaceAlpha, source}` + `state.surfaceAlpha`，
  **采样值与应用值是同一个原子变量**，不存在两套口径。
- "未知" 用 `source:"unknown"` 标出来，和"采样成功但恰好 0.5"分得开。

### 2.4 关闭过渡（130ms 淡出）——**做了**

GPUI 0.3 有正式 API：`Window::on_window_should_close(cx, f)`（返回 false 可阻止关闭）。实现
（`bridge::register_close_fade`）：

1. 第 1 次 close：`RootView::begin_close` 标记 `closing` 并**先落一次会话** → 返回 false 拦下；
2. 起一个按**真实时间**算进度的循环（10ms 一拍，`progress = elapsed / 130ms`），
   每拍 `set_close_progress` → 渲染层给整棵树 `.opacity(1 - progress)`；
3. 淡完再投一次 `WM_CLOSE`：这一次 `begin_close` 返回 true → 钩子放行 → GPUI 走正常销毁 →
   `QuitMode::LastWindowClosed` 退出，`on_app_quit` 落盘会话。

踩到的坑（重要）：钩子里**不能用 `AnyWindowHandle::update`**。关闭消息是在平台消息循环里派发的，
此刻窗口可能正被 `update_window_erased` 从 map 里 `take()` 出来，`update` 直接返回
`Err("window not found")`，于是“拦下”变成“放行”（实测窗口 48ms 就没了）。改用 `Entity<RootView>`
（只碰实体表）后正常。另外进度**不能按拍数累加**：GPUI 定时器分辨率随帧率浮动，按拍数实测拖成
400ms+，按 elapsed 算才稳定在 130ms。

### 2.5 标题栏 48 / caption 46×48（核对，未改坏）

数值改由 `bosun_win::window_chrome` 唯一定义（`TITLEBAR_HEIGHT_DIP = 48`、
`CAPTION_BUTTON_WIDTH_DIP = 46`、`RESIZE_BORDER_DIP = 8`），`theme` 只做常量转发。
这么做的原因：命中判定在 Win32 侧，界面在 GPUI 侧，两边各写一份 46 迟早会错位。

## 3. C 右键菜单延迟（结论：**风险不存在，故不引入 80ms**）

Qt 的 80ms 是为「press 弹菜单被 ButtonUp 取消」这个坑兜底。现在的 Rust 实现走的是**另一条路**：

- `file_panel::list_right_mouse_up`（**松开**时才请求菜单）→ `request_menu` 把
  `PendingMenu { request, at }` 存进面板，`cx.spawn` 延迟一帧再 `TrackPopupMenuEx`；
- 弹之前 `pending_menu.take()` 取出并持有，菜单对象由 `context_menu` 模块持有到返回
  （`invoke_queried` 之后才 `close()`）。

也就是：**按钮已经松开才弹** + **持有对象到弹完**，Qt 那条竞态在这里构不成。加 80ms 只会让菜单
变迟钝，所以没有加，也没有把“80ms”写进状态。如果之后要与 Qt 的时序一字不差地对齐，改动点是
`file_panel.rs` 那一行 `.timer(Duration::from_millis(1))`（属 P1 的地盘，本轮未动）。

## 4. D 状态栏三段

`status_bar::render(mica, ShellStatus { path, version, toast, path_chars })`：

| 段 | 内容 | 细节 |
|---|---|---|
| 左 | toast 文案 | 绿 `#6fcf97` / 红 `#e06c75`，中间省略，最大 320 DIP；没有 toast 时留空 |
| 中 | 当前路径 | `elide_middle`（头 55% / 尾 45%）+ `.opacity(0.55)`；`flex_1` + `min_w(0)` 防挤掉右段 |
| 右 | `Bosun 0.1.0 · GPUI 0.3.0` | 版本来自 `CARGO_PKG_VERSION`，后端串 `status_bar::BACKEND_LABEL` |

原来那条「637 个项目 · 详情 · 窗格 1 · 页签 1 · 队列 0 · 侧栏 左开…」长文本**已去掉**：它把
“几秒就没的反馈”和“永远不变的版本”塞在同一行，Qt 的结论就是拆三段，统计信息留在下栏输出。
P1 的浮动 toast 药丸保留（那是 P1 的验收产物，本轮不回收）。

## 5. E 探针

```jsonc
{"cmd":"shell","action":"toggleSidebar","target":"left|right"}
{"cmd":"shell","action":"setWidth","target":"left|right","value":320}
{"cmd":"shell","action":"clickTab","view":"tree|quickaccess|thispc"}   // 与真实页签点击同一个函数
{"cmd":"shell","action":"clickTool","view":"preview"}                 // 图标栏：切工具 / 收内容
{"cmd":"shell","action":"captionHover","target":"auto|none|min|max|close"}
{"cmd":"shell","action":"hittest","x":4,"y":600}                      // 真实 WM_NCHITTEST 返回值
{"cmd":"shell","action":"close"}                                       // 走真实关闭路径（会退出）
```

**视图名的对外口径（只有一个）**：`tree | quickaccess | thispc`。

会话里存的 `shell.left.view` 是槽位值 `nav | thispc | recycle`，它**只用于落盘**；
所有对外字段（`state.layoutSummary.left.view`、`state.sidebar.left.view`、`state.leftView`、
`shell` 探针回包）都先过 `view_of_session()`。`shell` 命令的 `view` 参数反过来接受
旧槽位别名（`nav`→tree、`recycle`/`quicknav`→quickaccess），**回显永远是规范名**。
`shell` 探针的回包还带一份 `layoutSummary`，脚本可以在一次回包里比较两处字段。

`state` 追加（与界面同源，全部来自 `RootView::shell_state()`）：

| 字段 | 含义 |
|---|---|
| `sidebar.left.{width, visible, railWidth, total, min, max, view}` | 左栏：width 是内容宽（收起 0），railWidth 0 |
| `sidebar.right.{width, visible, railWidth, total, min, max, tool}` | 右栏：railWidth 36，total = rail + 内容 |
| `widthReady` | 700ms 门是否已开 |
| `widthWritten` | 当前宽度是否**已落盘**（门内/拖动中为 false） |
| `widthGateMs` / `widthCommitMs` / `dragging` | 700 / 400 / 是否正在拖分隔条 |
| `captionHover` | `null` / `min` / `max` / `close` |
| `captionHoverForced` | 探针强制值（null = 跟随真实光标） |
| `captionPollMs` | 60 |
| `surfaceAlpha` | 当前生效的面板透明度（0.35–0.65） |
| `wallpaper.{path, luminance, surfaceAlpha, source}` | 采样证据链（`direct` / `thumb` / `unknown`） |
| `resizeBorder` / `titlebarHeight` / `captionButton` | 8 / 48 / [46, 48] |
| `resizeBorderInstalled` | 8 DIP 窗口过程是否装上 |
| `captionPolls` | caption 采样次数（为 0 = 60ms 循环没跑） |
| `closing` / `closeProgress` / `closeFadeMs` | 关闭过渡 |

## 6. 实测（`--path D:\Temp\Bosun-Test --debug-pipe bosun-ix3 --session-dir D:\Temp\Bosun-Test\ix3`）

窗口 1280×800 @1.5×（客户区 1920×1200 物理像素），默认左栏 260 / 右栏内容 300 + rail 36。

### 6.1 700ms 门（启动瞬间连打 5 次 setWidth）

| 时刻（进程启动起算） | 动作 | widthReady | widthWritten | 磁盘 session/sidecar |
|---|---|---|---|---|
| 773ms | 连上管道 | — | — | — |
| 785ms | clickTool preview（展开右栏） | — | — | — |
| 848–865ms | setWidth right = 170 / 900 / 500 / 650 / 320 | false | false | **300 / 300（旧值）** |
| 868ms | `state` | **false** | **false** | 内存已是 320 |
| 2292ms | `state` | **true** | **true** | **320 / 320** |

即：门内的 5 次写入**没有**进磁盘（会话里仍是 300），门开后第一次落盘才变成 320——
这正是「首帧布局不许把宽度写死」要的行为。

### 6.2 视图名口径一致性（tree / quickaccess / thispc 三轮往返）

| 步骤 | probe.sidebar.left.view | probe.layoutSummary.left.view | state.sidebar | state.layoutSummary | state.leftView | 一致 |
|---|---|---|---|---|---|---|
| clickTab tree | tree | tree | tree | tree | tree | ✅ |
| clickTab quickaccess | quickaccess | quickaccess | quickaccess | quickaccess | quickaccess | ✅ |
| clickTab thispc | thispc | thispc | thispc | thispc | thispc | ✅ |
| 再一轮 tree → quickaccess → thispc → tree | 同上 | 同上 | 同上 | 同上 | 同上 | ✅ |
| clickTab alias **nav** | tree | tree | tree | tree | tree | ✅（回显 tree；此时 tree 已激活，故收起） |
| clickTab alias **recycle** | quickaccess | quickaccess | quickaccess | quickaccess | quickaccess | ✅ |
| clickTab 已激活页签 | quickaccess | quickaccess | quickaccess | quickaccess | quickaccess | ✅（visible=false） |

`recycle` / `nav` 在任何对外字段里都不再出现。

### 6.3 折叠与钳制

| 动作 | 结果（state.sidebar） |
|---|---|
| 点已激活页签 目录树 | `left.visible=false, width=0, min=0, max=0`（无空条，截图见 `ix3-left-collapsed.png`） |
| 点 快速访问 | `left.visible=true, width=260, view=quickaccess` |
| right setWidth 100 | `width=150`（下限） |
| right setWidth 2000 | `width=720`（min(720, 1280×60%=768)） |
| right setWidth 420 | `width=420, total=456, railWidth=36` |
| 点已激活工具图标 | `right.visible=false, width=0, total=36`（只剩 rail） |
| 再点一次 | `right.visible=true, width=420` |

截图量到 rail = **54 物理像素 = 36 DIP × 1.5**。

### 6.4 caption 悬停与命中

像素（WGC 截图，物理像素）：

| 采样点 | 颜色 |
|---|---|
| 关闭按钮 hover 底色 (1890,20) | **#c42b1c** |
| 关闭按钮非 hover (1890,20)（另一张图） | #232323 |
| 最小化按钮 hover 底色 (1780,20) | #323232（面板 #212121 + 白 8%） |
| 最小化按钮外侧 (1700,20) | #212121 |

`hittest`（客户区坐标，真实 `WM_NCHITTEST` 返回值）：

| 点 | 返回值 |
|---|---|
| (4, 600) 左缘 | `left (10)` |
| (1916, 600) 右缘 | `right (11)` |
| (4, 4) 左上角 | `topleft (13)` |
| (960, 4) 上缘 | `top (12)` |
| (1916, 1196) 右下角 | `bottomright (17)` |
| (1900, 20) 关闭按钮 | `close (20)` |
| **(1900, 4) 关闭按钮的顶部 8 DIP 内** | **`close (20)`**（caption 优先于右边框/上边框） |
| (1830, 20) / (1770, 20) | `maxbutton (9)` / `minbutton (8)` |

`captionPolls`：2182 → 2213（2 秒 31 次 ≈ 15.5 次/秒，即 60ms 一拍）。

### 6.5 surfaceAlpha

本机壁纸 `...\Themes\WallpaperEngineOverride_randomUBVPPG.jpg`（JPEG，magic `ff d8 ff e0`）：

- `luminance = 0.167654`，`source = direct`；
- `surfaceAlpha = 0.35 + 0.30 × 0.167654 = **0.4002961**`（`state.surfaceAlpha` 与之一致）。

换壁纸会改用户的桌面，本轮**不动**；公式与采样用灰阶位图在自检里钉住（见 §8 第 52 条：
纯黑 0.350 / 中灰 0.501 / 纯白 0.650）。

### 6.6 关闭过渡

| 采样 | closing | closeProgress |
|---|---|---|
| +0ms（close 返回后立刻 state） | true | 0.000 |
| +14ms | true | 0.077（=10/130） |
| +200ms | 进程已退出 | — |

即 130ms 淡出 + 约 70ms 收尾（`on_app_quit` 落盘会话 + DWM/D3D 销毁）。淡出期间会话已先落过一次，
进程被强杀也不会丢布局。

截图：`D:\Temp\Bosun-Test\ix3-left-collapsed.png`、`ix3-left-quickaccess.png`、
`ix3-right-rail.png`、`ix3-right-collapsed.png`、`ix3-caption-hover-close.png`、
`ix3-caption-hover-min.png`、`ix3-statusbar.png`。

## 7. 自检

`--self-test` **53/53 通过**（原 50 条 + 本轮 3 条）。

> 说明：第 35 条（剪贴板 CF_HDROP 往返）偶发 `OpenClipboard 0x80070005`——本机有程序会短暂
> 占用剪贴板，重跑即过（本轮实测第 1、2 次失败、第 3 次 53/53）。这条属既有代码（`clipboard.rs`，
> 不在 P3 改动范围），与视图名口径无关。

- 50. `shell: 收起时三宽度一起归零（无空条）` — 左 260→0/0/0、右 300→0/0/0，展开态宽度仍正确
- 51. `shell: 右栏内容 150..min(720,60%) + 常驻 36 DIP rail` — 10→150、900→720、1000 宽窗 900→600、
  透传 400、窄窗 200 宽时 900→150、total=rail+内容、收起 total=36
- 52. `surfaceAlpha: 0.35 + 0.30×壁纸亮度（未知 0.50）` — 纯黑/中灰/纯白三张 16×16 位图 →
  0.350 / 0.501 / 0.650，未知亮度 → 0.50

## 8. 妥协与已知偏差（如实记录）

1. **真实鼠标悬停未由人手验证**：本会话禁止注入键鼠，所以 caption 高亮是用探针强制值 + 像素
   取色证明的。60ms 采样循环本身由 `captionPolls` 计数证明在跑（≈15.5 次/秒）。
   `window_chrome::caption_hover` 的另一半（`WindowFromPoint` 是否命中本窗口）要等用户真把鼠标
   移到按钮上才能确认。
2. **右栏宽度跨重启走侧车**：`session.json` 的 `shell.right.width` 仍会被 core 夹到 240..600，
   真值在 `<session-dir>/shell.json`。要彻底干净得改 `bosun-core/src/layout.rs` 的 clamp，
   本轮边界不允许。
3. **左栏收起后只能靠 Ctrl+B / 命令面板回来**：Qt 的左导航栏也没有图标栏；不给左栏加 rail 是
   刻意的（会变成第二个开关入口）。
4. **`hittest` 探针对 GPUI 自己的命中区无效**：GPUI 的 `HTCAPTION/HTCLOSE` 取决于它跟踪的
   “当前悬停元素”，与探针坐标无关（探针在标题栏中点得到 `client`）。只有本轮的 8 DIP 边框与
   caption 优先级是“真的问窗口过程”。
5. **关闭过渡的总耗时 ≈ 200ms**（130ms 淡出 + 70ms 收尾），不是严格 130ms 退出。
6. **状态栏统计信息下移**：项目数/选中数/队列数不再出现在状态栏（Qt 三段式），要看统计读
   `state` 或下栏输出。
7. **`status_bar::BACKEND_LABEL` 写死 `GPUI 0.3.0`**：GPUI 锁版本（ADR 0014），升版本要同步这行。
8. **`crates/bosun-win/src/lib.rs` 改了一行**（注册两个新模块 `wallpaper` / `window_chrome`）：
   新增模块必须登记，属于允许清单的边界外扩，特此说明。
9. **C（右键菜单 80ms）没有新增代码**：见 §3，竞态在按松开弹菜单 + 持有对象的实现下不存在。

## 9. 踩坑（本轮新增）

| 现象 | 根因 | 正解 |
|---|---|---|
| 首帧后 700ms 到了，`widthWritten` 一直 false | 只把门到期检查放在 `render` 里，而空闲时 GPUI 不出帧 | 放到常驻轮询 `poll_all` 里，到期 `cx.notify()` 推一帧 |
| 点关闭按钮窗口 48ms 就没了（没有淡出） | 关闭钩子里用 `AnyWindowHandle::update`，此刻窗口正被 `update_window_erased` 取在栈上 → `Err(window not found)` → 钩子按“放行”处理 | 钩子里改用 `Entity<RootView>`（不碰窗口 map），淡完再 `PostMessage(WM_CLOSE)` 放行 |
| 130ms 的淡出实测 400ms+ | 按拍数累加进度，而 GPUI 定时器分辨率随帧率浮动 | 进度按 `elapsed / 130ms` 算 |
| 探针 `shot` 的路径写成 `D:\Temp\...` 时静默失败 | JSON 里 `\T` 是非法转义，请求被拒 | 探针路径统一用正斜杠（或双反斜杠） |
| `ScreenToClient` 在 `WindowsAndMessaging` 里找不到 | 它和 `ClientToScreen` 在 `Win32::Graphics::Gdi` | 从 Gdi 导入 |
| `layoutSummary.left.view` 是 `nav`/`recycle`，而 `sidebar.left.view` 是 `tree`/`quickaccess` | 前者直接吐了会话槽位，后者过了 `view_of_session`，两处各算一份 | 对外字段**一律**过 `view_of_session`；槽位值只用于写盘；探针回包同时带 `layoutSummary` 便于一次比对 |

## 10. 改动落点

- `crates/bosun-win/src/wallpaper.rs`（新）：壁纸亮度采样 + `alpha_for_luminance` + 全局 surfaceAlpha
- `crates/bosun-win/src/window_chrome.rs`（新）：caption 矩形/悬停采样、8 DIP `WM_NCHITTEST` 接管、`hittest_probe`
- `crates/bosun-win/src/lib.rs`：注册上面两个模块
- `crates/bosun-ui/src/theme.rs`：P3 常量（rail 36、内容 150/720/60%、700/400ms、130ms、8 DIP、46×48/48）+
  `surface_alpha()` 与 `translucent()`（面板底色 alpha 运行时现算）
- `crates/bosun-ui/src/shell.rs`：`SidebarSide` / `SidebarWidths` / `right_content_range` / `clamp_right_content` /
  `sidebar_widths` / `sidebar_total_width`；左栏页签即开关（删 `«`）；右栏 rail + 内容区（删 `»`）
- `crates/bosun-ui/src/titlebar.rs`：caption 悬停三态与 `#c42b1c` 关闭高亮（去掉永不触发的 `.hover()`）
- `crates/bosun-ui/src/status_bar.rs`：三段式（toast / 路径 0.55 / 版本）
- `crates/bosun-ui/src/root.rs`：700ms 门与 `shell.json` 侧车、400ms 拖动合并、`click_left_tab` / `click_right_tool`、
  caption 悬停状态、关闭淡出状态、`shell_state()` / `probe_shell()`、render 的 rail 预留与三段状态栏
- `crates/bosun-app/src/bridge.rs`：`shell` 命令与 UiCommand、启动采样壁纸、安装 8 DIP 窗口过程、60ms caption 采样、
  关闭过渡钩子、`hittest` / `close` 两个动作
- `crates/bosun-app/src/runtime.rs`：`shell_state` / `wallpaper` / `resizeBorderInstalled` / `captionPolls` 并合并进 state
- `crates/bosun-app/src/selftest.rs`：第 50–52 条

## 11. 复现命令

```powershell
.\scripts\rust-build.ps1 -SelfTest
Start-Process .\target\debug\bosun.exe -ArgumentList @('--path','D:\Temp\Bosun-Test','--debug-pipe','bosun-ix3','--session-dir','D:\Temp\Bosun-Test\ix3') -PassThru
.\scripts\ui.ps1 -Pipe bosun-ix3 -Command @(
  '{"cmd":"shell","action":"clickTab","view":"tree"}',
  '{"cmd":"shell","action":"setWidth","target":"right","value":2000}',
  '{"cmd":"shell","action":"captionHover","target":"close"}',
  '{"cmd":"shot","path":"D:/Temp/Bosun-Test/ix3-caption-hover-close.png"}',
  '{"cmd":"shell","action":"hittest","x":1900,"y":4}',
  '{"cmd":"state"}'
)
# 700ms 门：启动后立刻连打 5 次 setWidth，state.widthReady=false 且 widthWritten=false，
# 此时 <session-dir>\session.json 里仍是旧宽度；约 1.4s 后 widthWritten 变 true，磁盘才更新。
```
