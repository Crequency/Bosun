# 标题栏与图标系统：目录树图标 / Fluent 图标字体 / 最大化语义 / Snap Layouts

- 日期：2026-12-12
- 关联：notes-rust-ui.md（Material 文件图标）、notes-interaction-p3.md（caption hover / hittest）、
  notes-rust-m0.md（WindowControlArea 与 NC 命中）、notes-iconfont.md（Qt 线 Fluent 字体接入）
- 对照实现：`git show 560a9c9:src/platform/window_chrome.cpp`（Qt 的 NC 过程）、
  `git show 560a9c9:qml/Main.qml`（caption 字形与 hover）

## 0. 一句话结论

五件事全部落地，其中两件（最大化按钮不还原、图标字体不出字）都是**探针先定位、再改**：

1. 目录树改用 Material `folder` / `folder-open`、去掉小三角，**点文件夹图标 = 展开/折叠，点行 = 导航**；
2. 控件图标改用 Fluent System Icons（25 个语义名，码位全部从字体 JSON 核过），但**不是**走 GPUI 的
   文本绘制——图标字体没有 U+0020，GPUI 的 DirectWrite 布局会整行失败、什么也不画；
   改为 `AddFontMemResourceExW` + GDI 光栅化成位图（`advanceSpacePx=0 / advanceClosePx=12` 是证据）；
3. 最大化状态由窗口过程在 `WM_SIZE` 里写进一个原子量，标题栏、`state.maximized`、
   `state.captionGlyph`、命中判定读的是**同一个值**；最大化时中间那颗画 `restore`；
4. "最大化后点最大化不还原"的根因：P3 的 `hit_test` **在最大化时提前 return None**，
   于是按钮不按坐标回答，落到 GPUI 的"上一帧悬停元素"那条路 → `HTCLIENT` → 点了等于没点。
   修法：caption 按钮永远按坐标回答；点击由我们自己的窗口过程下发 `WM_SYSCOMMAND`（Qt 同款）；
5. 窗口样式实测已含 `WS_CAPTION`（`style=0x14CF0000`），并且在 frameless 变体上由
   `install_system_style` 保证补齐——但**最小化/最大化过渡与 Snap Layouts 只能人眼确认**，
   下面的 §5 给了步骤与当前可读到的样式证据。

`--self-test` 62 → **64/64 全过**（新增两条：图标字形映射、最大化状态切换）。

## 1. 目录树：Material folder 图标 + 去三角

### 1.1 改法

- 目录行不再画 `▸/▾` 小三角，图标列固定 **16 DIP**，内容来自
  `file_icons::match_icon(name, "", true, expanded)` → `folder.svg` / `folder-open.svg`
  （与中央列表的文件图标同一套，保留 SVG 自身颜色：琥珀色 `folder`）。
- **两个命中区，各管一件事**（这是本轮定的交互语义）：
  | 点哪里 | 做什么 |
  |---|---|
  | 文件夹图标（`nav-icon-<row>`，16×16） | 展开 / 折叠（`stop_propagation`，不导航） |
  | 行内其它地方 | 导航到该目录（Ctrl+点击复用当前页签，与以前一致） |
- 层级的可辨性靠**缩进 12 → 14 DIP + 固定图标列**：小三角去掉后，`▸` 原本承担的
  "这是第几层"由缩进 + folder/folder-open 的状态差表达，标签起点不会因为"有没有图标"而漂。
- 虚拟位置（此电脑 / 回收站）用 Fluent 的 `desktop` / `delete` 单色字形；快速访问与固定项
  复用同一张 Material `folder`（它们确实是目录，多一种图标只是多一种噪音）。
- 图标缓存挂在 `LeftSidebar::nav_icons`（长生命周期）：`uniform_list` 的行渲染闭包每帧重建，
  现解析 SVG 会变成"每帧每行一次"。

### 1.2 为什么不用控件图标字形画目录

Material 的 folder 是**按类型着色**的位图，Fluent 是**单色跟主题色**的字形。目录图标要回答
"这是目录"，颜色是它的一等信息；换成单色字形会和"按钮"混在一起。这条分工与 notes-rust-ui.md §1.4 一致。

## 2. 控件图标：Fluent System Icons（25 个语义名）

### 2.1 覆盖清单

| 场景 | 语义名 | 码位（regular） |
|---|---|---|
| caption 最小化 | `min`（subtract） | `0xF1A3` |
| caption 最大化 | `max`（square） | `0xF133` |
| caption 还原 | `restore`（square_multiple） | `0xF149` |
| caption 关闭 / 页签关闭 / 下栏关闭 | `close`（dismiss） | `0xE6D3` |
| 工具条 后退 / 前进 / 上一级 | `back` / `forward` / `up` | `0xE115` / `0xE141` / `0xE1A7` |
| 工具条 详情 / 大图标 | `view-details` / `view-grid` | `0xF30C` / `0xE9C1` |
| 工具条 左右分栏 / 上下分栏 | `split-side-by-side` / `split-stacked` | `0xF121` / `0xF11F` |
| 过滤框 搜索 | `search` | `0xEFD7` |
| 左栏三个视图（侧栏切换） | `folder` / `clock` / `desktop` | `0xE8EB` / `0xE508` / `0xE685` |
| 右栏图标栏（预览） | `eye` | `0xE883` |

码位全部从 `assets/fonts/FluentSystemIcons-Resizable.json` 逐条查得（该文件与 TTF `cmap` 一致，
5706 条），不是按"filled = regular - 1"推的。自检第 62 条钉住"每条都在私用区、成对且不相等、
关键码位与 JSON 一致"。

### 2.2 字体怎么进程序

- TTF `include_bytes!` 进二进制（1,585,940 B；便携包不会漏拷）；
- 启动时 `AddFontMemResourceExW(bytes)` 注册成**进程私有内存字体**（不需要磁盘文件，
  不污染系统字体表；字节必须活到进程结束，所以签名里是 `&'static [u8]`）；
- 族名 `FluentSystemIcons-Resizable`（TTF `name` 表 nameID 1，实测），只在 `icon_font::FAMILY` 写一次。

**为什么不是 `AddFontResourceExW`**：那个版本要磁盘上的路径，而字体是编进 exe 的；
`AddFontMemResourceExW` 是同一个 API 族的内存版，语义相同。

### 2.3 为什么不能直接用 GPUI 的文本元素画字形（本轮最大的坑）

第一版按"给 div 设 `font_family` + `text_color` + 码位字符"实现，结果**界面一个字形都没有**
（caption 三键、工具条、页签关闭全空）。逐步定位：

| 实验 | 结果 | 结论 |
|---|---|---|
| 不带 `font_family`、只放码位字符 | 画出**三个红色豆腐块** | 文本元素本身没问题，字符也进了排版 |
| 带 `font_family`、28px 纯红 | 什么都没有（连豆腐块都没有） | 失败发生在"这个字体"这条路径上 |
| 探针：家族是否在文本系统里 | `familyInSystem=true`、`resolvedFamily=FluentSystemIcons-Resizable` | 字体注册没问题 |
| 探针：字形宽度 | `advanceClosePx=12`（能取到字形） | 字体与 cmap 没问题 |
| 探针：**空格**宽度 | `advanceSpacePx=0` | 关键差异 |

根因在 `gpui_platform_windows/src/direct_write.rs` 的 `layout_line`：
它先用**首个 font run 的空格字形**算 tab 步长——

```rust
let space = self.glyph_for_char(first_run.font_id, ' ')?;   // 图标字体没有 U+0020 → .notdef
let advance = self.get_advance(first_run.font_id, space)?.width;  // .notdef 的 advance = 0
let interval = font_size * (4.0 * advance / units_per_em);        // = 0
format.SetIncrementalTabStop(interval.as_f32())?;                 // 0 个 DIP → E_INVALIDARG
```

失败后平台层又把它吞掉：`layout_line(...).log_err().unwrap_or(LineLayout::default())`，
于是**行布局是空的、宽度 0**，文本元素什么都不画。任何"没有 U+0020 的字体"在 GPUI 0.3 里都用不了。
（`GetGlyphIndices` 对缺字符返回 glyph 0 而不是失败，所以连"找不到空格"这一步都报不出来。）

### 2.4 实际做法：GDI 光栅化 + 位图缓存

- `bosun-win::glyph_font::rasterize(family, ch, pixel_height, rgb)`：
  内存 DC + 32bpp 负高度 DIB（自上而下，省一次翻转）→ `CreateFontW(-px, …, ANTIALIASED_QUALITY)`
  → 白字 + `SetBkMode(TRANSPARENT)` → `TextOutW` → 逐像素取覆盖率当 alpha、乘目标色。
  画白色再乘色是为了避开 ClearType 的亚像素通道差异（亮度 = 覆盖率这一条语义最干净）。
- `bosun-ui::icon_font::icon(name, size, color)`：按 `(语义名, 设备像素, RGB)` 查缓存
  （上限 256 项，超了整表清空，与 `file_icons::MaterialIcons` 同一策略），
  未命中就光栅化 → `RenderImage`（RGBA→BGRA，与 `icons::render_image` 同一条转换）→ `img()`。
- 设备像素 = 逻辑尺寸 × UI 缩放比。缩放比由 `refresh_metrics` 每轮写进
  `icon_font::set_scale_factor()`（caption 的渲染路径拿不到 `Window`，只能走这个全局值）。
  本机 150%：11 DIP 的 caption 字形按 17 px 光栅化，1:1 贴上屏。

### 2.5 首帧竞争：注册完必须显式要一帧

字体注册在 `pump` 里（窗口任务返回之后），而**首帧很可能已经画过了**——那一帧 `rasterize` 还没
字体可用，图标位图取不到、退化成空占位。标题栏没有别的状态变化会让它重绘，于是 caption 三键
会一直空着（实测遇到过一次：整窗截图里三颗按钮全空，重启又不复现）。

修法：注册 + `install_system_style` 之后 `run_root(cx, window, |_, _, cx| cx.notify())` 显式要一帧。
新的一帧重新走 `icon()`，这次能拿到位图。**这类"启动期一次性资源 + 只在状态变化时重绘"的组合是
可复现的坑**，不是偶发；先要帧再交付，比靠"用户点一下就好了"稳。

### 2.6 尺寸档位

`SIZE_CAPTION=11` / `SIZE_TOOLBAR=14` / `SIZE_TAB_CLOSE=11` / `SIZE_NAV=13` / `SIZE_RAIL=15`（逻辑像素）。
字形都在固定方盒里居中——按钮的命中区与图标尺寸无关，图标自己撑开会让对齐每换一个字形就漂一像素。

## 3. 最大化按钮图标跟随窗口状态

### 3.1 状态从哪来（只有一个来源）

窗口过程（`window_chrome::chrome_window_proc`）在 `WM_SIZE` 里现读 `IsZoomed` 写进
`MAXIMIZED: AtomicBool`；`install_hittest` 装上时也同步一次（会话恢复成最大化启动时首帧就对）。

读这个值的三处：
- `titlebar::render` → `icon_font::caption_glyph("max", maximized)` → `max` / `restore`；
- `state.maximized` / `state.captionGlyph`（runtime 的 `snapshot()`）；
- 探针 `shell window` 把三个口径一起报出来对账。

`bridge::refresh_metrics` 每轮从 GPUI 侧 `window.is_maximized()` **兜底再写一次**：
防止"我们 SetWindowPos 改样式"那一轮没被当成尺寸变化派发。三口径实测始终一致
（`{"isZoomed":true,"cachedMaximized":true,"gpuiMaximized":true,"agree":true}`）。

### 3.2 为什么不让标题栏自己问 GPUI

`titlebar::render` 只有 `(mica, title, hover)` 三个入参（P3 的签名，root 侧调用），拿不到 `Window`；
而命中判定在窗口过程里，更拿不到 `App`。让窗口过程维护一个原子量是唯一能保证"画出来的字形"
和"命中判定按的状态"是同一次读取的做法——标题栏与 `state` 各读一次 GPUI 只会得到两个可能不同的时刻。

## 4. 最大化后点最大化不还原：根因与修法

### 4.1 根因（两处叠在一起）

1. **P3 的 `hit_test` 在最大化时提前返回 None**：

   ```rust
   if IsZoomed(hwnd) { return None; }   // ← 在 caption 按钮判定之前
   ```

   于是最大化窗口的三颗按钮**不按坐标回答**，落到 GPUI 的 `handle_hit_test_msg`——它返回的是
   `window.mouse_hit_test`（**上一帧渲染时按最后鼠标位置算出来的**命中集），而不是
   `WM_NCHITTEST` 给的坐标。最大化刚把布局换掉、光标又没动，那一份是旧的 → `HTCLIENT`。
2. **点击动作原本由 GPUI 执行**：它在 `WM_NCLBUTTONDOWN` 记下 `nc_button_pressed`、
   `WM_NCLBUTTONUP` 时 `ShowWindowAsync`。既然第 1 步的命中码没落到按钮上，这条链整段不触发。
   而"最大化后还原"依赖 `IsZoomed`，重新布局过的窗口与旧悬停状态对不上时连命中也拿不到。

### 4.2 修法

- `hit_test`：**caption 按钮永远按坐标回答**（在任何最大化判断之前）；最大化时只跳过 8 DIP 边框，
  其余区域仍交回 GPUI（标题栏拖动、双击、内容区点击都是它的地盘）。
- `WM_NCLBUTTONDOWN`（HTCLOSE / HTMINBUTTON / HTMAXBUTTON）由我们自己的窗口过程下发
  `WM_SYSCOMMAND`（`SC_CLOSE` / `SC_MINIMIZE` / `SC_MAXIMIZE` 或 `SC_RESTORE`），并吞掉这次
  `NCLBUTTONDOWN`：动作只有一个执行者，不再依赖 GPUI 的悬停记忆；`SC_*` 也是标准窗口路径，
  DWM 的过渡不会被绕过。这正是 Qt `window_chrome.cpp` 的做法（它没有 GPUI 那套 NC 记忆）。
- 最近一次下发的命令码记在 `LAST_SYSCOMMAND`，探针据此证明"点击真的走到了系统命令"。

### 4.3 探针证据（`--debug-pipe bosun-chrome`，150% DPI）

| 步骤 | 命令 | 结果 |
|---|---|---|
| 最大化前，按钮区 | `shell hittest x=1816 y=36` | `{"result":9,"hit":"maxbutton"}` |
| 最大化前，左缘 | `shell hittest x=4 y=600` | `{"result":10,"hit":"left"}`（8 DIP 边框仍在） |
| 点最大化 | `shell captionClick target=max` | `sysCommand=maximize(61488), maximizedBefore=false, maximizedAfter=true` |
| 最大化后，按钮区（新位置） | `shell hittest x=5017 y=36` | `{"result":9,"hit":"maxbutton"}` ← **修复点** |
| 最大化后，旧位置 | `shell hittest x=1816 y=36` | `{"result":1,"hit":"client"}`（那里已经不是按钮） |
| 再点一次 | `shell captionClick target=max` | `sysCommand=restore(61728), maximizedBefore=true, maximizedAfter=false` |

（注意 `hittest` 的坐标系是**客户区物理像素**；最大化时客户区 5120 宽，窗口态 1920 宽，
所以按钮中心从 1816 挪到 5017。窗口本身 1924×1202 是含阴影外框的物理尺寸。）

## 5. Snap Layouts 与最小化/最大化过渡（**只能人眼确认**）

### 5.1 样式现状（可读到的证据）

`state.windowStyle` / `shell style`：

```json
{"style":"0x14CF0000","exStyle":"0x00240100",
 "flags":["caption","sysmenu","thickFrame","maximizeBox","minimizeBox"],
 "exFlags":["noRedirectionBitmap","appWindow"]}
```

最大化后 `style=0x15CF0000`（多 `WS_MAXIMIZE`）。`WS_CAPTION`、`WS_MAXIMIZEBOX`、
`WS_THICKFRAME` 都在——按 Qt 线 dev-notes §14 的结论（"只给标准窗口播过渡；Snap Layouts
只对可最大化窗口弹"），**样式位这一层是满足的**。

P3 之前的窗口是 GPUI 直接建的 `WS_SYSMENU|WS_THICKFRAME|WS_MAXIMIZEBOX|WS_MINIMIZEBOX`
（**没有 `WS_CAPTION`**）。本轮新增 `window_chrome::install_system_style()`：
`style |= WS_CAPTION | WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX`、清 `WS_POPUP`、
`SetWindowPos(SWP_FRAMECHANGED)`。客户区不会因此多出一条系统标题栏：GPUI 的
`handle_calc_client_size` 会把 `WM_NCCALCSIZE` 的顶边还原成窗口顶边（与 Qt"客户区覆盖整窗"等价）。

### 5.2 还不能声称"动画一定在"的原因

`WS_EX_NOREDIRECTIONBITMAP` 在（`exFlags` 里能看到）：GPUI 的 DirectComposition 窗口没有重定向表面，
DWM 拿不到窗口位图快照，而最小化/最大化过渡正是靠这张快照做的动画。Qt 线**没有**这一位
（它是普通 HWND + 自己的 swapchain），所以 Qt 的"加 `WS_CAPTION` 就有动画"不能直接套到这里。
本轮做了能做的部分（样式位补齐 + 走 `SC_*` 系统命令），动画本身**必须人眼确认**。

### 5.3 人工验证步骤

1. 起实例：`.	argetdebugosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-chrome --session-dir D:\Temp\Bosun-Test\chrome`；
2. **Snap Layouts**：鼠标移到标题栏右侧**最大化按钮**上停 0.3–0.5 s，不点击。
   预期：弹出 Win11 的贴靠布局面板（2/3/4 宫格）；点其中一个格子应把窗口贴到该区域。
   当前样式前提已满足（`WS_MAXIMIZEBOX` + `HTMAXBUTTON` 由坐标回答），若面板不弹，
   下一步查的是 `DwmSetWindowAttribute(DWMWA_SYSTEMBACKDROP_TYPE)` 与"窗口是否被系统当成
   layered/DComp 窗口"，不再是样式位；
3. **最小化过渡**：点最小化按钮，观察窗口是否"缩放 + 淡出"到任务栏。若为瞬变，
   结论就是 5.2 的 `WS_EX_NOREDIRECTIONBITMAP`（DWM 无快照）；
4. **最大化过渡**：点最大化按钮，观察是否"从窗口态平滑铺满"而不是瞬间跳变；
5. `shell window` 对账：最大化期间三个 `maximized` 口径必须 `agree=true`。

### 5.4 亚克力后端诊断

主窗口和设置窗口优先使用 DWM Desktop Acrylic（`TRANSIENTWINDOW = 3`）。
先关掉 GPUI 写入的 Accent Policy，保留 DirectComposition 的透明绘制；DWM 不可用时尝试旧 Accent Acrylic。
没有透明交换链、或两条路径都不成功时，使用纯色。日志中的 `acrylic=dwm` / `acrylic=accent`
记录通过 API 检查的路径；`dwm=Some(3)` 不代表系统一定绘制了模糊。

复测黑底时，使用同一版本，在 Bosun 后面移动一块纯白／深色分区的测试窗口，前台观察亚克力是否跟随。
设置下拉列表和内容区右键菜单各用独立的弹出 HWND，继承当前生效的材质。内容区菜单按落点所在显示器的工作区摆放，
弹出时按内容和落点两侧的可用空间确定方向；异步补入 Shell 项时，朝下固定顶边，朝上固定底边并把固定按钮放到底部。
超长菜单在可用空间内滚动，距工作区上下边缘至少 12 DIP。
默认保留主窗口焦点，由主窗口转发菜单键盘操作。已安装兼容的 Windows App Runtime 时，菜单下方的非交互窗口使用系统 MicaController，并单独指定材质的输入活动状态。GPUI 菜单窗口在上层绘制正文。
双窗口模式默认去掉 GPUI 弹窗的系统窗框，Mica 菜单自身不画描边。背景 HWND 只覆盖菜单主体。上层每侧多留 18 DIP，绘制模糊半径 5 DIP、下移 2 DIP 的黑色外阴影，深色主题提高阴影不透明度。打开「云母右键菜单使用系统阴影」时恢复系统窗框并撤掉这层阴影。

菜单先隐藏建窗，完成定位和窗框调整后调用 `window.bounds_changed(cx)`，让 GPUI 首帧使用正确的客户区。两个 HWND 禁用各自的 DWM 过渡，以 `DeferWindowPos` 同批显示。Shell 项到达时，根视图观察器在布局前一次提交最终高度，按展开方向固定顶边或底边。系统允许动画时，默认云母菜单用 130 ms 逐步露出新增区域，裁切、阴影和命中同步更新，不缩放文字。

圆角半径为 9 DIP。只裁切根视觉对象会漏掉下方的 `SystemBackdrop`。从目标取出 MicaController 的原生画刷交给 `SpriteVisual`，清除底层副本，用 `RectangleClip` 保留圆角的部分覆盖率。GPUI 根据到圆弧的距离衰减阴影，内容遮罩边界向内退 1/4 物理像素，防止向外取整造成重复叠加。二值像素轮廓用于命中测试和缺少合成裁切时的 GDI 回退。

Windows App Runtime 不可用时，菜单使用系统默认的非活动材质。材质设置中选择「优先右键菜单」会在菜单打开时临时转移焦点，由 DWM 为活动菜单显示云母。菜单关闭时，焦点回到主窗口。切到其他应用时，Windows 保持当前前台窗口。
亚克力菜单使用 Windows 的背景模糊加应用色调。系统关闭透明效果、高对比度开启或相应材质不可用时，菜单使用纯色。
材质设置里的亚克力亮度按深浅主题分别保存，作用于窗口底色和弹出菜单。
`shot`（`settingsWindow: true` 或 `fileMenu: true`）只捕获目标窗口的应用内容，不包含 DWM 合成材质。
双窗口菜单另有 `shot`（`menuMaterial: true, alpha: true`）单独捕获背景 HWND 的合成内容。检查四角 alpha 从 0 到 255 之间存在多个中间值。在 `shell` 的 `window` 探针中，向下展开时 `clientOrigin.y` 应保持不变，向上展开时 `clientOrigin.y + client.height` 应保持不变。
验证可用 `contextMenu` 的 `popup` 操作打开菜单，分别在 `state.fileMenu.loading` 为真和为假时用 `shot`（`fileMenu: true, alpha: true`）采样。检查四边向外渐隐到透明，四角无矩形缺口，内侧与同一主题的底色一致。对菜单使用 `shell` 的 `window` / `hittest` 操作时传 `target: "fileMenu"`。命中坐标为客户区物理像素，阴影应返回 `transparent`，主体应返回 `client`。分别检查主窗和弹窗的 `keyboardFocus`、`foreground` 和 `dwmBackdrop`。控制器的 `active` 状态和窗口截图都不能代替前台目视确认最终材质与系统阴影。

### 5.5 原生菜单加载诊断

文件列表在右键按下后查询选中项的菜单，松开才显示；只有同窗格、同请求且未超过一秒时复用这次查询。
菜单关闭后释放 `IContextMenu` 和 `HMENU`；只保留一个空闲 STA 及宿主窗口，不缓存菜单条目或命令 ID。

`state.fileMenu.nativeTimings` 分别记录绑定、`QueryContextMenu`、初始化与读项、归属识别的耗时；
`prefetchMs` 记录查询提前了多久。可用 `clickProbe` 的 `phase: "down"`、`phase: "up"` 分两次发送，
和直接 `contextMenu popup` 交替比较可见等待。本机同一选择各跑八次、按住约 230 ms 时，
松手到条目就绪的中位数约为 149 ms，直接请求约为 451 ms；耗时最大的仍是 Windows 和扩展执行的 `QueryContextMenu`。

## 6. 自检

`target\debug\bosun.exe --self-test` → **64 passed / 0 skipped / 0 failed of 64**，
`SELF-TEST: ALL PASSED`、退出码 0。新增两条：

- 62. `iconFont: 语义名 → 码位映射`：25 条都在私用区、regular/filled 成对且不相等、
  关键码位（`dismiss=0xE6D3` `subtract=0xF1A3` `square=0xF133` `square_multiple=0xF149`
  `search=0xEFD7`）与 JSON 一致、`include_bytes!` 的 TTF 长度 > 1 MB 且头部魔数正确；
- 63. `caption: 最大化/还原切换字形`：`caption_glyph("max", false)="max"`、
  `("max", true)="restore"`、min/close 恒定、两个名字都登记在表里，
  并附带`window_chrome::set_maximized/is_maximized` 的读写往返。

（第 35 条剪贴板断言偶发失败是**环境**问题——远控/剪贴板管理器占着剪贴板时
Preferred DropEffect 读不回来；连跑两次都过，与本轮改动无关。）

## 7. 截图清单（`D:\Temp\Bosun-Test\`）

| 文件 | 内容 |
|---|---|
| `m6-final-window2.png` | 整窗（含首帧修复后的 caption）：目录树 Material folder / folder-open、无小三角；工具条（← → ↑ 左右 上下 详情 大图标 搜索）与 caption 三键 |
| `m6-final-tree.png` | 裁剪：左栏三个视图的图标 + 树（D: 展开态是 folder-open） |
| `m6-final-toolbar.png` | 裁剪：左右/上下分栏、详情、大图标、搜索 |
| `m6-final-caption.png` / `m6-final-caption3.png` | 裁剪：caption 三键（— □ ✕）常态 |
| `m6-final-maximized.png` + `m6-final-max-caption.png` | 最大化态（5120×2088）：中间那颗变成 restore（两个错位方框） |
| `m6-caption-maximized.png` | 最大化态整窗（同一结论的另一份证据） |

## 8. 妥协与已知限制

1. **图标不是矢量绘制**：GDI 光栅化，每个 (语义名, 像素尺寸, 颜色) 一张位图。150% 屏幕上
   caption 11 DIP → 17 px 位图，1:1 贴屏，锐度足够；但**换 DPI 会重做**，且极限放大
   （例如把 SIZE_TOOLBAR 调到 40）会比矢量软。根因是 §2.3 的 GPUI 限制，不是选择。
2. **颜色进缓存键**：同一字形三种主题色就有三张位图（16px 一张 1 KB，可忽略）。
   上限 256 项、超了整表清空——与 Material 图标同一策略。
3. **caption 悬停仍是 60ms 轮询**（P3 设计，未动）：NC 区收不到 GPUI 的 enter/leave。
4. **`hittest` 只对我们接管的部分有坐标语义**：交回 GPUI 的区域（最大化时的标题栏、
   内容区）回答的是"当前悬停元素"，与入参坐标无关。§4.3 的表格里已经用"新/旧位置"两个点
   把这件事显式区分开。
5. **`install_system_style` 改了窗口样式**：属于"窗口模型"层面的改动，超出 P1/P2/P3 的交互语义，
   但不改任何交互；实测布局、`state.windowRect`、8 DIP 边框命中都没变。若将来 GPUI 升级
   自带 `WS_CAPTION`，这个函数会退化成 no-op（`changed=false`）。
6. **Snap Layouts / 过渡动画没有自动化证据**：见 §5.2/5.3，只能人眼确认（本项目禁止合成键鼠）。

### 8.1 超出既定文件清单的改动（如实记录）

任务给的"可改"清单里没有 `file_panel.rs` / `root.rs` / `left_sidebar.rs` / `lib.rs` / 新文件，
但验收项（工具条与页签图标、`state.maximized`/`captionGlyph`、目录树图标缓存）必须落在这几处。
都是**外科手术式**改动，没有重构：

| 文件 | 改动 |
|---|---|
| `bosun-ui/src/icon_font.rs`（新） | 语义名表 + GDI 位图渲染 + 缓存 + DPI 缩放 |
| `bosun-win/src/glyph_font.rs`（新） | `AddFontMemResourceExW` + GDI 字形光栅化 |
| `bosun-ui/src/file_panel.rs` | 只换字形/图标子元素（导航箭头、分栏、视图切换、过滤框、页签关闭） |
| `bosun-ui/src/left_sidebar.rs` | 只加一个字段 `nav_icons: MaterialIcons` |
| `bosun-ui/src/lib.rs` / `bosun-win/src/lib.rs` | 各加一行 `pub mod` |
| `runtime.rs` | 只加 `maximized`/`captionGlyph`/`iconFont`/`windowStyle` 快照字段 |

## 9. 复现命令

```powershell
.\scripts\rust-build.ps1
.\scripts\rust-build.ps1 -SelfTest                     # 64/64

Start-Process .\target\debug\bosun.exe -ArgumentList @(
  '--path','D:\Temp\Bosun-Test','--debug-pipe','bosun-chrome',
  '--session-dir','D:\Temp\Bosun-Test\chrome') -NoNewWindow

.\scripts\ui.ps1 -Pipe bosun-chrome -Command @(
  '{"cmd":"state"}',
  '{"cmd":"shell","action":"window"}',
  '{"cmd":"shell","action":"hittest","x":1816,"y":36}',
  '{"cmd":"shell","action":"captionClick","target":"max"}',
  '{"cmd":"shell","action":"hittest","x":5017,"y":36}',
  '{"cmd":"shell","action":"captionClick","target":"max"}',
  '{"cmd":"shot","path":"D:/Temp/Bosun-Test/m6.png"}')
```

`captionClick` 的 `target` 只接受 `min|max`（`close` 会真的走关闭过渡并退出进程，
那是 `shell close` 的地盘）；`window`/ `style` 只读，不改变窗口。
