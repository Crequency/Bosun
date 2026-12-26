# ADR 0016 — Windows 26H2 的材质 fallback：进程内模糊壁纸

- 状态：已接受（替代上一版"合成控制器 + 承载窗口"方案）
- 日期：2026-12-17
- 关联：ADR 0005、ADR 0014
- 证据：`target/bosun-diagnosis/REPORT.md`（同机对照，2026-12-17）与本轮实机截图

## 背景

本机升到 Windows 11 26H2（`10.0.26300.9974`）后，Bosun 的云母与亚克力都变成一片平色：
浅色云母 `#F2F2F2`、深色云母 `#202020`、亚克力深色接近纯黑、右键菜单是均匀暗灰块。
系统透明效果、DWM 合成、壁纸、主题都是正常值（报告 §2.1），所以问题在绘制路径上。

同机对照给出两条硬结论（报告 §1、§2.2）：

1. **`DWMWA_SYSTEMBACKDROP_TYPE` 仍然被接受，但不再为无重定向位图的窗口画材质。**
   Bosun 的窗口读回 `2/3` 完全正常，屏幕上却只有平底色；资源管理器（有重定向表面）
   读回 `4` 且正常。GPUI 的窗口是 `WS_EX_NOREDIRECTIONBITMAP`，正是这条路径的例外。
2. **`SetWindowCompositionAttribute` 的 accent 亚克力与 accent 模糊也只画黑/灰块。**
   `ACCENT_ENABLE_ACRYLICBLURBEHIND` 返回 TRUE、`GetWindowCompositionAttribute` 不支持
   查询——调用成功但模糊没了，`GradientColor` 的黑色成了平涂底色。

原开发者的验证环境是 25H2 `26200.9711`，在那里 DWM 路径一直是对的——所以修复必须是
**按系统版本分叉的后端**，不能把 25H2 的默认行为换掉。

## 走过的弯路：合成控制器 + 承载窗口（已废弃）

26H2 不是"没有材质引擎"：WinUI 的 `MicaController` 画进 `Windows.UI.Composition` 的
视觉树仍然正常（系统「设置」就是这条路径）。但它只认 `ICompositionTarget`，而 GPUI 用的
是老的 DComp 视觉树，两者不互通，于是上一版给每个窗口垫了一个透明承载窗口，用
`SetWinEventHook` 逐帧跟随宿主。

用户实测否决了这条路线，理由都是结构性的：

- **拖动不跟手**：承载窗口要在模态移动循环里逐帧 `SetWindowPos` 追赶宿主，且每次都让
  DWM 重排一层；即使收窄到本进程事件、只在几何真变时下发，手感仍然明显发飘。
- **亚克力并不半透明**：Windows 不把"宿主背后的其他窗口"跨窗口模糊给另一个窗口，
  承载窗口拿到的只是壁纸级模糊，观感与云母同级。
- **菜单永远是平色**：菜单的承载窗口不可能成为前台窗口，控制器的 `SystemBackdropState`
  一直是 `fallback`。像素实测菜单内部恒为 `243,245,250`（浅色）——正是用户说的"死灰块"。
  只有把承载窗口 `SetForegroundWindow` 之后 mica 才真的出现，这条路径无法用在菜单上。

## 备选方案

| 方案 | 效果 | 成本 | 结论 |
| --- | --- | --- | --- |
| 继续试 DWM 属性（例如换 `DWMSBT_TABBEDWINDOW=4`） | 资源管理器用 4 能出材质，但它有重定向表面；26H2 对 DComp 客户区不采样，换值不改变"平底色" | 低 | 放弃：同机已证属性被接受但不出图 |
| `DwmExtendFrameIntoClientArea(-1,-1,-1,-1)` | 仓库 M0 已实测：客户区变成均匀深灰 | 低 | 放弃（`docs/notes-rust-m0.md`） |
| 合成控制器 + 承载窗口 | 材质真实，但拖动不跟手、亚克力等同云母、菜单恒为 fallback 平色 | 中高：额外窗口 + 事件钩子 + WinAppSDK 依赖 | 放弃（用户实测否决） |
| **进程内自绘模糊壁纸** | 材质画在自己的客户区里：零额外窗口、拖动同帧更新、云母/亚克力有真实差异 | 中：一次解码 + 模糊，之后只改图片偏移 | **采纳** |

自绘的已知边界写在"后果"一节：它不模糊"窗口背后的其他窗口"，只模糊壁纸。这是系统不向
进程暴露跨窗口内容的必然结果，也是这条路线的取舍——用户明确选择接受它，换取跟手与
亚克力的真实半透明。

## 决策

### 1. 按 build 选后端，25H2 及更早完全不变

- `bosun_win::mica::backend_for(build, override)`：
  - `build >= 26300`（26H2）→ `composition`（本 ADR 的进程内路径）；
  - 其余 → `dwm`（原路径）。
- build 用 `ntdll!RtlGetVersion` 读；`GetVersionEx` 在没有兼容性清单的进程里谎报 6.2，
  读到 26200 就会把 26H2 判成 25H2。解析不到时按 0 处理，落回 `dwm`。
- `BOSUN_BACKDROP_BACKEND=dwm|composition|auto` 覆盖上述判断：25H2 的开发者无法触发
  build 分支，需要能手动把新后端打开做 A/B；反过来 26H2 上也要能强制回 DWM 路径对照。
  拼错的值按 `auto` 处理，不能把人悄悄推到实验分支上。
- `state.backdropBackend` 与 `state.windowsBuild` 把这两项事实暴露给调试管道。

### 2. 主窗口与设置窗口：进程内画模糊壁纸

`bosun_win::wallpaper::frosted()` 在启动时做一次：

1. 用 `ImageReader::with_guessed_format()` 解 `TranscodedWallpaper`——**不能**用
   `image::open`，它只按扩展名选解码器，而这个文件名没有扩展名（此前壁纸采样因此一直
   静默退回 32px Shell 缩略图，`state.wallpaper.source` 会写成 `thumb`）。
2. 按"覆盖虚拟桌面"缩放到 ≤1280 宽（`Fill` 填充方式），居中裁切，再高斯模糊
   （σ = 短边 × 0.022，1280 宽图上约 16px，屏幕上约 48 物理像素）。
3. 结果按 RGBA 常驻（约 3.7 MB），**只此一份**。

`bosun_ui::frost` 把它转成 GPUI 的 `RenderImage`，并按 `Window::bounds()`（客户区在屏幕上的
逻辑原点，Windows 平台由 `WM_MOVE` 提供）× DPI 换算成"该透出底图的哪一段"：图片元素按
整张虚拟桌面大小绘制、用负偏移对齐，外面套一层裁切容器。于是：

- 窗口移动 / 缩放时只有 `left/top` 变化，不重新解码、不重新模糊，拖动与内容**同帧**更新；
- 同一屏幕位置永远显示同一段壁纸——实测窗口平移 500px 后，`p(x+500) == q(x)` 逐点
  平均绝对差为 **0**（不是"看起来差不多"，是像素级相等）。

底色仍走原来的 `theme::window_background` 颜色，但叠了一层"可读性面纱"
（`theme::frost_*_background`）：系统材质本身已经把壁纸压平、去饱和，自绘时若沿用同一份
alpha，花色壁纸会顶掉正文对比度（26H2 实测：浅色云母下左侧导航的 `text_secondary`
几乎看不清）。云母保留 25% 壁纸、亚克力保留 62%。

### 3. 右键菜单同样进程内绘制

菜单的 GPUI 窗口保持透明（圆角外的阴影要透出桌面），菜单卡自己铺底图 + tint，并按圆角
裁切；卡片在窗口内的原点（阴影内边距 + 展开动画的位移）要算进底图偏移，否则壁纸会跟着
卡片一起漂。这样 26H2 上不再有承载窗口，也不再需要 Windows App Runtime。

25H2 的菜单行为保持不变：云母 + `micaMenuFocus=menu` 时菜单窗口自己吃 DWM 材质；
云母 + 跟随窗口时仍用控制器 + 承载窗口（那条路径在 25H2 上是能出图的）；
亚克力菜单仍走 accent 模糊。

### 4. Win11 22H2+ 不再用 accent 亚克力兜底

`enable_acrylic` 在 `DWMSBT_TRANSIENTWINDOW` 失败后，只有 `build < 22621` 才回退到
`ACCENT_ENABLE_ACRYLICBLURBEHIND`。22H2 起系统公开的亚克力路径就是 DWM 的那条；
accent 只会在 26H2 上留下黑底，把"API 返回 TRUE"误当成"材质可见"。

## 后果

- 优点：26H2 上恢复"看起来像材质"的背景，且云母与亚克力有真实差别（更不透 vs 更透）。
- 优点：**零额外窗口**。没有 `WS_EX_TOOLWINDOW` 的伴生窗口、没有 WinEvent 钩子、
  没有被抢走的输入精度；`Alt+Tab`、窗口枚举、截图工具看到的都只有一个窗口。
- 优点：拖动与缩放时材质与内容同帧变化，不存在"材质窗口追赶宿主"的滞后。
- 优点：26H2 上不再依赖 Windows App Runtime（没装 WinAppSDK 也能出材质）。
- 代价：**不模糊"窗口背后的其他窗口"**，只模糊壁纸。这是系统不向进程暴露跨窗口内容的
  结果，也是这条路线的定义性限制。
- 代价：壁纸按"填充"方式映射；用户选"适应/平铺/跨屏"时底图会偏一点。底图随后被大幅
  模糊，位移误差在观感上不可分辨，所以没有为它去读 `WallpaperStyle` 注册表。
- 代价：多屏各自设置壁纸（Win11 22H2+）时只用 `SPI_GETDESKWALLPAPER` 给的那一张。
- 代价：启动时多一次 JPEG 解码 + 缩放 + 模糊（本机 4K 壁纸约 100ms），内存 +3.7 MB；
  之后每帧只多画一张被裁切的图片（GPU 一个 quad）。
- 代价：底图只在启动时建一次，**运行中换壁纸/幻灯片轮换不会跟着更新**，重启才生效。
  要跟随的话得注册 `WM_SETTINGCHANGE` + 监视 `TranscodedWallpaper`，但换壁纸时重算一次
  （解码 + 模糊）会让那一帧卡一下，收益也不大——记在这里当已知限制。
- 限制：系统「透明效果」开关关闭、高对比度模式下仍按原判断走纯色
  （`popup_materials_enabled()` / 设置里的 `appearance.mica`）。
- 限制：材质**现在能截到了**——它就在窗口内容里，`shot` 命令（WGC/PrintWindow）就能
  抓到并做像素断言；但截图必须带上窗口自身，整屏截图仍然禁止。

## 验证

- 单元测试：`backend_for`（build 边界 + 覆盖值 + 拼错/空值）、`accent_acrylic_allowed`
  （22621 边界）、`Material` → 控制器类名映射、空句柄不能挂材质。
- 实机（`--path target\bosun-fallback-test --debug-pipe bosun-dev`）：
  - 云母 / 亚克力 × 浅色 / 深色四张窗口截图：背景是壁纸的低频渐变，不是平色；
  - 设置窗口云母与亚克力各一张；
  - 右键菜单云母（浅色）与亚克力（深色）：菜单内部像素随壁纸变化，不再是恒定的
    `243,245,250`；
  - 窗口平移 500px 前后对同一屏幕像素做逐点比较，平均绝对差 0；
  - `BOSUN_BACKDROP_BACKEND=dwm` 下不画底图、仍走 `DWMSBT_TRANSIENTWINDOW`（日志
    `acrylic=dwm dwm=Some(3)`），与改动前一致。
- `.\scripts\rust-build.ps1 -SelfTest` 与 `cargo test -j 4` 见 PR 正文。
