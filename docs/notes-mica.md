# 系统背景（Mica / MicaAlt / Acrylic）

- 状态：已实现并实机验证。默认 frameless + 自绘标题栏 + Mica；`--no-mica` / `--native-frame` 两条降级路径都验证过。
- 日期：2026-10-21
- 关联：ADR 0005、ADR 0001
- 代码：`src/platform/mica_effect.{h,cpp}`、`src/platform/window_chrome.{h,cpp}`、`src/main.cpp`、
  `Main.qml`、`FilePane.qml`、`NavigationSidebar.qml`、`PreviewPanel.qml`、`components/Icons.qml`
- 截图：`D:/Temp/Bosun-Test/shots/mica-default.png`、`mica-maximized.png`、`mica-restored.png`、
  `frameless-nomica.png`、`mica-moved.png`、`mica-resized.png`

## 1. 先看结论

- 本机 Windows 11 25H2 build 26200.9711、主屏 5120×2160 @150%：`isBackdropSupported() == true`、
  `applySystemBackdrop() == true`，`DwmGetWindowAttribute(DWMWA_SYSTEMBACKDROP_TYPE)` 读回 `2`（Mica）、
  暗色属性读回 `1`。
- **Mica 只在"分层窗口"上可见**：Qt 6.8 的 Windows QPA 只把 **frameless** 的 QQuickWindow 建成分层窗口
  （`WS_EX_LAYERED`，逐像素 alpha）；带原生标题栏时客户区永远不透明，DWM 属性下发成功也看不到背景。
  这条是本轮最贵的实测结论，`applySystemBackdrop` 现在会先检查 `WS_EX_LAYERED`，不满足直接返回
  `false`，避免调用方误以为 Mica 已经可见。
- 因此 Bosun 默认改成 **frameless + 自绘标题栏**（拖动、缩放、最小化/最大化/关闭都在 QML 里，见第 9 节）；
  `--native-frame` 保留原生标题栏作逃生舱（此时 backdrop 自动降级）。
- 本机 Mica 渲染为**纯色 #202020**、不是模糊壁纸：壁纸由 Wallpaper Engine 接管
  （`WallpaperEngineOverride_*.jpg`），DWM 采样不到静态壁纸时回退成系统纯色。没有改动用户系统设置，
  所以没有复测"静态壁纸下的模糊效果"；换静态壁纸应当能看到模糊壁纸。
- 因为 Mica 是 #202020、主题窗口色也是 #202020，**默认与 `--no-mica` 的静态截图肉眼差别很小**
  （面板像素差 1 级：`(28,28,28)` vs `(27,27,27)`）。判断 backdrop 是否真的生效要看：
  ① 日志 `[mica] backdrop applied: true`；② 窗口覆盖在亮色桌面上时标题栏仍是均匀 #202020
  （如果没上 backdrop，透明区域会直接露出桌面内容）。

## 2. API

```cpp
namespace bosun::platform
{
enum class Backdrop { Mica, MicaAlt, Acrylic };

/// 给窗口套系统 backdrop；非 Win11 22621+ / 窗口不是分层窗口 / 调用失败返回 false。
bool applySystemBackdrop(QWindow *window, Backdrop kind = Backdrop::Mica, bool darkMode = true);

/// 当前系统是否支持系统 backdrop（Win11 22621+ 且能解析到 dwmapi 接口）。
bool isBackdropSupported();
}
```

| Backdrop | DWMWA_SYSTEMBACKDROP_TYPE(38) | 说明 |
| --- | --- | --- |
| `Mica` | `DWMSBT_MAINWINDOW = 2` | 桌面壁纸的模糊采样，最贴合文件管理器 |
| `Acrylic` | `DWMSBT_TRANSIENTWINDOW = 3` | 磨砂半透明，视觉最"重" |
| `MicaAlt` | `DWMSBT_TABBEDWINDOW = 4` | 对比度更高的 Tabbed 变体 |

暗色：`DWMWA_USE_IMMERSIVE_DARK_MODE = 20`（Win10 1809 起；更早的系统回退属性 19）。

## 3. 系统要求与支持判定

| 系统 | backdrop(38) | 暗色标题栏 | `applySystemBackdrop` |
| --- | --- | --- | --- |
| Windows 11 22621+（22H2 及以后） | 生效 | 生效 | 窗口是分层窗口时返回 `true` |
| Windows 11 22000（21H2） | 属性存在但 DWM 不绘制 | 生效 | `false`（build < 22621） |
| Windows 10 1809–21H2 | 无 | 生效（先试属性 20，失败回退 19） | `false`（只设暗色标题栏） |
| Windows 10 1803 及更早 | 无 | 无 | `false` |
| 非 Windows | 无 | 无 | `false`（`#ifdef Q_OS_WIN` 直接降级） |

判定实现：

- 版本用 `ntdll!RtlGetVersion`：`GetVersionEx` 在没声明 Win10/11 兼容性的清单里会谎报 6.2，不能用。
- 接口用 `LoadLibraryW("dwmapi.dll") + GetProcAddress` 动态解析，解析失败即判不支持。
- 分层窗口用 `GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_LAYERED` 判断；没有它时直接拒绝。
- 三个结果都在首次调用时算一次并缓存（分层检查每次调用都做，因为窗口可能被重建）。

## 4. 前置条件（每一条都是实测踩出来的）

1. 窗口必须 **frameless**：`Qt::FramelessWindowHint`。带原生边框时 Qt 不会建分层窗口，客户区不透明。
2. `QQuickWindow::setDefaultAlphaBuffer(true)` 必须在**创建第一个窗口之前**调用。
3. 窗口颜色必须透明，且 QML 根节点不能画不透明底色；面板自己给带 alpha 的底色（第 9 节）。
4. `applySystemBackdrop` 在窗口 `show()` 之后调用（原生 HWND 已创建），且必须在窗口所属 GUI 线程。
5. 窗口被重建（切换 flags、换父窗口、全屏进出）后 DWM 属性丢失，需要重新调用。

实测对照（900×560 的 ApplicationWindow，屏幕 150%，同一份 QML）：

| 窗口形态 | 后端 | 窗口 exstyle | 客户区表现 |
| --- | --- | --- | --- |
| 原生标题栏 | D3D11（默认） | `0x100`（无 LAYERED） | 不透明白底，Mica 不可见 |
| 原生标题栏 | OpenGL | `0x108` | 能透出桌面，但 Mica 行为不稳定，未采纳 |
| frameless | D3D11（默认） | `0x80088`（含 `WS_EX_LAYERED`） | 透明背景正常，Mica 正常 |
| frameless | OpenGL | `0x80088` | 与 D3D11 一致 |

结论：**不需要切换渲染后端**，默认 D3D11 + frameless 即可。

## 5. 实现要点（mica_effect）

- 属性号写死为本地常量：`DWMWA_SYSTEMBACKDROP_TYPE` 在 MinGW 13.1 的 SDK 头文件里没有声明，
  但属性号是稳定 ABI。
- 不链接 `dwmapi.lib`：CMakeLists 不归本模块维护；动态解析还能在缺少该 DLL 的裁剪系统上干净地返回
  `false`，而不是可执行文件加载失败。`MARGINS` 也用本地的四 int 结构代替，保持"完全不依赖
  dwmapi 头文件/导入库"。
- `FARPROC` → 具体函数指针用 `memcpy` 转换（`static_assert` 保证同宽），避免 GCC
  `-Wcast-function-type` 告警。
- 调用顺序：暗色属性 → `DwmExtendFrameIntoClientArea({-1,-1,-1,-1})` → backdrop 属性。
  `DwmExtendFrameIntoClientArea` 失败只告警不返回 false（backdrop 仍可能在标题栏生效）；
  backdrop 属性设置失败才返回 `false`。
- 失败路径全部 `qWarning` 后返回 `false`，不改窗口样式、不弹窗、不留半初始化状态。
- `winId()` 在窗口尚未创建时会触发原生窗口创建，这是有意为之：属性必须落在真实 HWND 上。

## 6. 主题跟随

- `darkMode` 参数只控制系统绘制的标题栏/边框；Mica 的深浅也由这个属性决定（暗色 Mica ≈ `#202020`）。
- QML 内容的深浅由应用自己负责：Bosun 固定深色主题，所以固定传 `true`；如果将来支持浅色主题，
  在窗口重建或主题切换后重新调用一次即可。
- 不读取 Windows"透明效果"开关：关闭时 DWM 自己会退化成纯色，应用侧无需特殊处理。

## 7. DPI 与多屏

- 接口本身不涉及坐标：DWM 属性落在 HWND 上，与缩放无关，150% 下无需任何换算。
- 截图/自动化脚本必须 DPI 感知（`SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)`），
  否则 `GetWindowRect` 返回逻辑坐标，和实际像素差 1.5 倍。
- 跨屏拖动（不同 DPI）不会丢属性；只有窗口重建才会丢，重建后重新调用。多屏不同缩放未实机切换验证。
- 本机实测：最大化后窗口矩形是 `(0,0) 5120×2088`（物理），正好等于工作区（任务栏 72 px 没被盖住），
  四边像素都是 `#202020`，没有越界亮边。

## 8. 失败场景

| 场景 | 表现 |
| --- | --- |
| `window == nullptr` / 窗口无原生句柄 | `qWarning` + `false` |
| 非 GUI 线程调用 | `qWarning` + `false` |
| `dwmapi.dll` 缺失 / 解析不到接口 | `qWarning` + `false` |
| 窗口不是分层窗口（带原生标题栏等） | `qWarning` + `false`，`--native-frame` 走这条 |
| Win10 / Win11 21H2 / 非 Windows | 只设暗色标题栏（能设的话）并返回 `false` |
| `DwmSetWindowAttribute(38)` 被 DWM 拒绝 | `qWarning` + `false` |
| `DwmExtendFrameIntoClientArea` 失败 | 告警但继续尝试 backdrop；Mica 可能只出现在标题栏 |
| 远程桌面 / 虚拟机 / 关闭透明效果 | 调用可能返回 `true`，视觉上退化为纯色 |

## 9. 应用内接线（main.cpp / QML）

### 9.1 命令行开关

| 开关 | 行为 |
| --- | --- |
| 默认 | frameless + 自绘标题栏 + Mica（Win11 22621+） |
| `--no-mica` | 仍然 frameless + 自绘标题栏，但底色不透明（`#1b1b1b`），外观与接入前一致 |
| `--native-frame` | 保留原生标题栏；backdrop 自动降级为 false（客户区无法透明） |
| `--screenshot` | 不启用 backdrop（`grabWindow` 抓不到合成背景），标题栏照常渲染，截图内容不变 |

### 9.2 main.cpp

```cpp
const bool framelessWindow = !parser.isSet(nativeFrameOption);
const bool micaRequested = !parser.isSet(noMicaOption) && !parser.isSet(shotOption)
                          && bosun::platform::isBackdropSupported();
QQuickWindow::setDefaultAlphaBuffer(micaRequested);          // 必须在建窗前
// ...
engine.rootContext()->setContextProperty("framelessWindow", framelessWindow);
engine.rootContext()->setContextProperty("micaEnabled", false);   // 先按不透明建窗
// objectCreated（QueuedConnection）里：
//   applySystemBackdrop(window) 成功 → window->setColor(transparent) + micaEnabled = true
//   失败 → 保持 false，QML 用不透明配色，不出现半成品界面
```

先不透明、成功后才切半透明，是为了避免"半透明面板叠在没上 backdrop 的窗口上"那一帧的白色/错色。

### 9.3 QML

- `Main.qml`：`flags: framelessWindow ? Qt.FramelessWindowHint : Qt.Window`；
  `color: micaEnabled ? "transparent" : root.palette.window`；`header` 改成自绘标题栏
  （底层 MouseArea 调 `startSystemMove`、双击 `toggleMaximize`，右侧三个 `IconButton`）。
- 面板底色：`FilePane` / `NavigationSidebar` / `PreviewPanel` / 表头 / 状态栏都用
  `micaEnabled ? "#CC1B1B1B" : "#1b1b1b"`。列表行的 hover（`#242424`）与选中
  （`#2f4d76` / `#3a3a3a`）保持不透明，文字对比度不变。
- 窗口缩放用 C++ 侧的原生 `WM_NCHITTEST`（见 9.4），不在 QML 里铺一圈热区，
  避免挡住滚动和拖放。

### 9.4 window_chrome

`src/platform/window_chrome.{h,cpp}` 是 QML_ELEMENT，暴露 `startSystemMove` /
`startSystemResize` / `minimize` / `toggleMaximize` / `close` / `isMaximized`。
QWindow 的这两个 startSystem* 不是 Q_INVOKABLE，QML 直接调不到，必须包一层。

同一个文件里装了一个 `QAbstractNativeEventFilter`：frameless 窗口没有 `WS_THICKFRAME`，
系统不会自己给缩放边，所以在 `WM_NCHITTEST` 里对窗口四边/四角 6 px 热区回答
`HTLEFT/HTTOP/HTTOPRIGHT/...`。其余消息一律放行给 Qt；最大化/全屏时跳过（由系统处理）。

## 10. 验证方法

构建：

```powershell
. .\scripts\env.ps1
cmake --preset agent-mica
cmake --build --preset agent-mica
```

屏幕抓取（`grabWindow` / `PrintWindow` 抓不到 DWM 合成出来的背景，必须屏幕抓取）：

```powershell
.\scripts\capture.ps1 -Preset agent-mica -AppArgs '--path','D:\Temp\Bosun-Test'
```

注意：`scripts/capture.ps1` 没有 DPI 感知，150% 缩放下截取区域会偏。本轮证据用的是 DPI 感知的
本地脚本（`D:/Temp/Bosun-Test/tools/capture-app.ps1`、`cap-live.ps1`，不进仓库）。

本轮实测证据：

| 截图 | 内容 |
| --- | --- |
| `mica-default.png` | 默认：frameless + 自绘标题栏 + Mica，面板可见、按钮正常 |
| `frameless-nomica.png` | `--no-mica`：同样 frameless，底色不透明，无回归 |
| `mica-maximized.png` | 点最大化按钮后的全屏（工作区 5120×2088，不盖任务栏、无亮边） |
| `mica-restored.png` | 再点一次还原到 2160×1320 原位置 |
| `mica-moved.png` | 窗口移到 (400,260) 后：标题栏仍是均匀 #202020（证明 backdrop 在画） |
| `mica-resized.png` | 缩到 1180×720：布局重排正常 |

另外 `Bosun.exe --self-test` 全部 PASS；`--screenshot` 模式正常出图（2160×1320）。

## 11. 已知限制

- **自绘标题栏**：Win11 的"最大化按钮悬停弹出贴靠布局（Snap Layouts）"需要窗口暴露
  `HTMAXBUTTON` 命中区域，当前没实现（点按钮最大化/还原、拖动贴靠、双击切换都正常）。
- **动态壁纸**：Wallpaper Engine 等接管壁纸时 Mica 退化为系统纯色（本机实测 `#202020`）。
- **远程桌面 / 虚拟机**：DWM 可能直接禁用背景效果，调用成功但视觉无变化。
- **窗口重建**：切换 flags / 全屏 / 换父窗口后属性丢失，需要重新调用；当前没有监听重建事件。
- **Win10 降级**：没有 Mica，只有暗色标题栏；面板在纯色窗口底色上仍然可读。
- **截图**：只能屏幕抓取；锁屏、无交互桌面无法验证。
- 不处理 Windows"透明效果"关闭、对比度主题、高对比度模式下的自动配色，交给 DWM 自己退化。
