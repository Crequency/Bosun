# ADR 0005 — 系统背景用 DWM backdrop（Mica / MicaAlt / Acrylic）

- 状态：已接受
- 日期：2026-10-21
- 关联：ADR 0001

## 背景

对标 OneCommander 的观感之一是"窗口背景跟随系统 Mica"。Qt 6.8 LTS 没有任何 Mica / Acrylic 的内置支持，
而自绘毛玻璃既跟不准壁纸，也不会随系统主题、强调色、壁纸切换变化。Windows 11 22H2 起提供了
`DWMWA_SYSTEMBACKDROP_TYPE`，让系统合成器直接绘制背景，是唯一能做到"和系统一致"的路径。

## 备选方案

| 方案 | 效果 | 成本 | 结论 |
| --- | --- | --- | --- |
| QML 自绘毛玻璃（截图模糊 / 自定义 shader） | 跟不准壁纸，切壁纸要重采样，动效开销大 | 高 | 放弃 |
| `SetWindowCompositionAttribute`（未文档化 accent policy） | Win11 上只有模糊/纯色，没有 Mica | 中 | 放弃 |
| 第三方库（如 MicaWPF 的移植） | 只是同一套 DWM 调用的封装 | 低 | 放弃：多一个依赖 |
| **`DwmSetWindowAttribute(DWMWA_SYSTEMBACKDROP_TYPE)`** | 系统原生 Mica / MicaAlt / Acrylic，随系统状态变化 | 低 | **采纳** |

## 决策

- 新增 `bosun::platform::applySystemBackdrop(QWindow *, Backdrop, bool darkMode)` 与
  `isBackdropSupported()`（`src/platform/mica_effect.{h,cpp}`），只负责 C++ 侧下发 DWM 属性；
  Win11 22621+ 才下发 backdrop，其它系统只设暗色标题栏并返回 `false`。
- **不链接 `dwmapi.lib`**：CMakeLists 由 Lead 维护，且动态解析（`LoadLibraryW` + `GetProcAddress`）
  让缺少该 DLL 的环境能干净降级。属性号写成代码内常量，因为 MinGW 13.1 的 SDK 头文件里没有
  `DWMWA_SYSTEMBACKDROP_TYPE`。
- 失败一律 `qWarning` + 返回 `false`，不改窗口样式、不弹窗；调用方照常显示普通窗口。
- **窗口形态定为 frameless + 自绘标题栏**：实测 Qt 6.8 只把 frameless 的 QQuickWindow 建成分层窗口
  （`WS_EX_LAYERED`），带原生标题栏时客户区不透明，Mica 无法透出。因此 `applySystemBackdrop`
  会检查 `WS_EX_LAYERED`，不满足直接拒绝；`--native-frame` 作为保留原生标题栏的逃生舱。
- `Main.qml` 的 `header` 只保留拖动区、双击最大化与全盘搜索框；最小化/最大化/关闭交给 DWM 画的原生
  caption 按钮（窗口有 `WS_CAPTION`），QML 不再重画按钮。窗口缩放与按钮命中由
  `src/platform/window_chrome.{h,cpp}` 里的原生 `WM_NCHITTEST` 处理。
- **caption 按钮必须逐键回答命中**：DWM 画出的三个按钮由 `WM_NCHITTEST` 分别返回
  `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE`（每个 46×32 DIP、右距 8 DIP、顶贴客户区），
  否则点击会被当成客户区事件吞掉。右侧 150 DIP 预留条返回 `HTCAPTION`；其余标题栏保持
  `HTCLIENT`，否则 QML 的搜索框和品牌按钮会变成纯拖动区。
- **按钮几何按 DWM 的基准算**：普通状态右缘用 `DWMWA_EXTENDED_FRAME_BOUNDS`（可见边框；
  `GetWindowRect` 外框多一圈不可见缩放边框），最大化状态按客户区右缘、右边距 2 DIP；
  `captionButtonRect()` 返回 header contentItem 坐标（Fluent ToolBar 内容区内边距 8 DIP），
  否则 QML 的 hover 高亮会整体偏一个边距。
- **原生状态回传给 QML**：子类化之后 DWM 不再画 caption hover，QML 的 `window.active` 也会滞后。
  `WindowChrome` 暴露 `windowActive`、`hoveredCaptionButton` 与 `captionButtonRect()`，分别由
  `WM_ACTIVATE`/`WM_NCACTIVATE`、`WM_NCMOUSEMOVE`/`WM_MOUSEMOVE`（+ `TrackMouseEvent`）与
  命中矩形同源计算；最小化还原后的空白用 `scheduleRepaint()`（`SWP_FRAMECHANGED` + 两帧
  `update()`）修复，在 `WM_SHOWWINDOW`、恢复激活与 `WM_SIZE` 时触发。
- **系统窗口装饰与 Mica 兼得**：`enableSystemDecorations()` 清掉 `WS_POPUP`、补
  `WS_CAPTION | WS_THICKFRAME`，用 **WndProc 子类化**在 `WM_NCCALCSIZE` 里把客户区扩回整窗，
  DWM 因此按"有边框窗口"绘制阴影、圆角、Snap Layouts 与强调色边框。实测分层窗口未受影响
  （exstyle 仍含 `WS_EX_LAYERED`、backdrop 仍读回 2）。
- **子类化是必需的**：用 `QAbstractNativeEventFilter` 截 `WM_NCCALCSIZE` 会让 Qt 错过最大化时的
  尺寸变化（QWindow 停在旧尺寸、QML 不重排）；子类化窗口过程后几何跟随正常。
- **最大化走系统 `ShowWindow(SW_MAXIMIZE/SW_RESTORE)`**：补过装饰后 `QWindow::showMaximized()`
  只改原生 HWND、不同步 QWindow 尺寸与状态；系统路径还能保留最大化/还原动画。
- **强调色边框**：`DWMWA_BORDER_COLOR`，Active 取 `HKCU\...\DWM\AccentColor`（ABGR），
  失活恢复系统默认，最大化时去掉边框（`DWMWA_COLOR_NONE`，避免贴边亮线）；
  `WM_ACTIVATE` 与 `WM_DWMCOLORIZATIONCOLORCHANGED` 负责刷新。
- 面板底色统一用带 20% alpha 的深色（`#CC1B1B1B`）：Mica 可见的同时保持文字对比度；
  `--no-mica` 时回到不透明 `#1b1b1b`。

## 后果

- 优点：系统原生合成，应用侧零绘制成本；随壁纸 / 主题 / 明暗模式自动变化；不引入新依赖。
- 优点：非 Win11、非分层窗口、DWM 拒绝都无损降级，QML 面板在纯色窗口底色上仍然可读。
- 代价：必须 frameless，于是窗口 chrome（拖动、缩放、双击切换）都要自己做，原生 caption 按钮的
  命中也要自己回答。实测原生行为完整（Aero Snap、跨屏拖动、最大化到工作区不盖任务栏、
  最小化/最大化/还原、Snap Layouts、关闭），按钮的 hover 高亮由 DWM 自己绘制。
- 代价：装饰依赖 Win32 窗口过程子类化与 DWM 属性，行为只能靠实机验证（`DWMWA_BORDER_COLOR`
  甚至无法读回）；Win10 与多显示器不同 DPI 未验证。
- 代价：视觉结果依赖 DWM 与用户设置（透明效果开关、动态壁纸、远程桌面），只能降级不能保证。
  本机因 Wallpaper Engine 接管壁纸，Mica 实测退化为系统纯色 `#202020`，因此默认与 `--no-mica`
  的静态截图差别很小。
- 代价：窗口重建后 DWM 属性丢失，需要重新调用；目前没有监听窗口重建。
- 代价：系统背景抓不到（`grabWindow` / `PrintWindow` 只能拿到应用自己画的内容），验证必须屏幕抓取。
