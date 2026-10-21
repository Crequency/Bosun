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
- 自绘标题栏（`Main.qml` 的 `header`）承担拖动、双击最大化、最小化/最大化/关闭；窗口缩放由
  `src/platform/window_chrome.{h,cpp}` 里的原生 `WM_NCHITTEST` 处理，QML 不需要铺边缘热区。
- 面板底色统一用带 20% alpha 的深色（`#CC1B1B1B`）：Mica 可见的同时保持文字对比度；
  `--no-mica` 时回到不透明 `#1b1b1b`。

## 后果

- 优点：系统原生合成，应用侧零绘制成本；随壁纸 / 主题 / 明暗模式自动变化；不引入新依赖。
- 优点：非 Win11、非分层窗口、DWM 拒绝都无损降级，QML 面板在纯色窗口底色上仍然可读。
- 代价：必须 frameless，于是窗口 chrome（拖动、缩放、最小化/最大化/关闭、双击切换）都要自己做。
  实测原生行为完整（Aero Snap、跨屏拖动、最大化到工作区不盖任务栏），但 Win11 的贴靠布局悬停面板
  （Snap Layouts）需要 `HTMAXBUTTON` 命中区域，当前未实现。
- 代价：视觉结果依赖 DWM 与用户设置（透明效果开关、动态壁纸、远程桌面），只能降级不能保证。
  本机因 Wallpaper Engine 接管壁纸，Mica 实测退化为系统纯色 `#202020`，因此默认与 `--no-mica`
  的静态截图差别很小。
- 代价：窗口重建后 DWM 属性丢失，需要重新调用；目前没有监听窗口重建。
- 代价：系统背景抓不到（`grabWindow` / `PrintWindow` 只能拿到应用自己画的内容），验证必须屏幕抓取。
