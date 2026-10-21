# 系统背景（Mica / MicaAlt / Acrylic）

- 状态：已实现并实机验证。默认 frameless + 自绘标题栏 + Mica + 系统窗口装饰（圆角/阴影/Snap Layouts/强调色边框）；
  `--no-mica` / `--native-frame` 两条降级路径都验证过。
- 日期：2026-10-21
- 关联：ADR 0005、ADR 0001
- 代码：`src/platform/mica_effect.{h,cpp}`、`src/platform/window_chrome.{h,cpp}`、`src/main.cpp`、
  `Main.qml`、`FilePane.qml`、`NavigationSidebar.qml`、`PreviewPanel.qml`、`components/Icons.qml`
- 截图：`D:/Temp/Bosun-Test/shots/final-default.png`、`final-maximized-full.png`、
  `deco-border-active.png`、`deco-nomica.png`、`snap-layouts.png`、`deco-nativeframe.png`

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
- **窗口装饰与 Mica 可以兼得**：给 frameless 窗口补上 `WS_THICKFRAME | WS_CAPTION` 后，
  `WS_EX_LAYERED` 仍在（实测 exstyle `0x80100`）、backdrop 仍读回 `2`；DWM 的阴影、圆角、
  Snap Layouts、强调色边框都在分层窗口上正常绘制（见第 11 节）。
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

同一个文件还负责窗口装饰，实现方式是**子类化窗口过程**（`SetWindowLongPtr(GWLP_WNDPROC)`），
不是 `QAbstractNativeEventFilter`：见第 11 节"为什么必须子类化"。

- `WM_NCCALCSIZE`：把客户区扩到整窗；最大化时收进显示器工作区。
- `WM_NCHITTEST`：最大化按钮返回 `HTMAXBUTTON`（Snap Layouts），四边/四角 6 px 返回
  `HTLEFT/HTTOP/...`；其余消息原样交回 Qt。
- `WM_WINDOWPOSCHANGED` / `WM_ACTIVATE` / `WM_DWMCOLORIZATIONCOLORCHANGED`：先让 Qt 处理，
  再按最新状态刷新圆角与边框颜色。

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
| `final-default.png` | 带系统装饰的默认窗口：圆角、DWM 阴影、Active 强调色边框 |
| `final-maximized-full.png` | 系统最大化：内容铺满工作区、任务栏可见、四边无亮边 |
| `deco-border-active.png` | Active 边框实测像素 `(0,120,212)`＝本机强调色 #0078D4 |
| `deco-nomica.png` | `--no-mica`：仍 frameless + 装饰，底色不透明 |
| `snap-layouts.png` | 悬停最大化按钮弹出的快速布局面板（Snap Layouts） |
| `deco-nativeframe.png` | `--native-frame`：不加装饰，系统自己画原生标题栏 |

另外 `Bosun.exe --self-test` 全部 PASS；`--screenshot` 模式正常出图（2160×1320）。

## 11. 系统窗口装饰（仅 Windows）

需求：圆角、DWM 阴影、最大化按钮的 Snap Layouts、最小化/最大化动画、Active 时的强调色边框。
入口是 `bosun::platform::enableSystemDecorations(QQuickWindow *)`，只在 frameless 窗口上调用。

### 11.1 做法

frameless 窗口是 `WS_POPUP`，DWM 不给它画阴影/圆角。窗口 show 之后依次做：

1. 清掉 `WS_POPUP`，补 `WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX`；
2. `SetWindowLongPtrW(GWLP_WNDPROC)` **子类化窗口过程**，在 `WM_NCCALCSIZE` 里把客户区扩回整窗
   （所以不会出现原生标题栏）；
3. `SetWindowPos(SWP_FRAMECHANGED ...)` 让 DWM 按"有边框窗口"重新计算；
4. `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`、`DWMWA_BORDER_COLOR`。

**分层窗口没有被破坏**：实测补完样式后 exstyle 仍是 `0x80100`（含 `WS_EX_LAYERED`），
`DwmGetWindowAttribute(38)` 仍读回 `2` → Mica 与系统装饰可以兼得，不需要取舍。

### 11.2 为什么必须子类化，而不是 QAbstractNativeEventFilter

实测：用 native event filter 截 `WM_NCCALCSIZE` 后，Qt 在最大化那一次拿不到尺寸变化——
QWindow 停在 1440×880，原生 HWND 却已经是工作区大小，QML 内容不重排、最大化后四周一片黑。
改成子类化窗口过程（其它消息 `CallWindowProc` 交回 Qt）后几何跟随正常。
结论：NC 计算必须走 WndProc 子类化，Qt 的过滤器链不适合接管这一层。

### 11.3 最大化：用系统 ShowWindow，不用 QWindow::showMaximized

补过装饰之后 `window->showMaximized()` 只把原生 HWND 拉到工作区，QWindow 尺寸与状态不同步
（`root.visibility` 不变，还原按钮字形都不对）。`toggleMaximize` 改成直接
`ShowWindow(hwnd, IsZoomed(hwnd) ? SW_RESTORE : SW_MAXIMIZE)`：Windows 发
`WM_SIZE(SIZE_MAXIMIZED)`，Qt 自己更新状态与尺寸，最大化/还原动画也交回系统。

- 最大化实测窗口矩形 `(-11,-11)-(5131,2099)` 物理：工作区外扩 11 px 的不可见边框（Windows 常规行为），
  客户区由 `WM_NCCALCSIZE` 收进 `(0,0)-(5120,2088)`；任务栏 72 px 没被盖住。
- 最大化时切 `DWMWCP_DONOTROUND` + `DWMWA_COLOR_NONE`：DWM 的"最大化自动直角"依赖原生
  最大化几何，客户区覆盖整窗的窗口不满足它的判定，会留圆角和 1~2 px 边框，所以手动切掉。

### 11.4 caption 按钮：DWM 停画、QML 自绘 + 原生命中

用户接受"三个按钮完全自绘"，前提是保留 Snap Layouts。实测结论：

**让 DWM 停画**：`WS_SYSMENU` 是 DWM 在右上角画 caption 按钮（以及 caption hover）的开关。
只去掉它：字形消失，但 DWM 仍会给关闭键画一块红底 hover（位置是它自己的旧布局，会和自绘按钮
错开约 8 DIP）。所以连 `WS_CAPTION` 一起去掉，最终样式：

```text
style   = WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WS_THICKFRAME | WS_MAXIMIZEBOX
          （0x16050000；无 WS_CAPTION / WS_SYSMENU / WS_MINIMIZEBOX）
exstyle = WS_EX_LAYERED | WS_EX_WINDOWEDGE | WS_EX_TOPMOST（0x00080108，Mica 仍在）
```

- `WS_THICKFRAME`：DWM 阴影 / 圆角 / 缩放边的前提；
- `WS_MAXIMIZEBOX`：**Snap Layouts 面板必需**（去掉后实测悬停最大化键不再弹面板，字形无关）；
- 去掉 `WS_CAPTION | WS_SYSMENU` 后阴影、圆角、强调色边框（实测边框像素 `(0,120,212)`）、
  Snap Layouts 面板全部保留（`fin-corner.png`、`fin-border-active.png`、`fin-snap.png`）。

**几何（唯一定义在 C++）**：三个 46×**48** DIP 的矩形（高度 = 整条顶栏）贴着客户区右上角、
无缝隙，右起依次关闭/最大化/最小化：窗口坐标 `x = W - 46*(k+1)`、`y = 0..48`（k=0 关闭）。
`captionButtonRect()` 返回 **header contentItem 坐标**（窗口坐标再减 `(8,8)`——Fluent 的 header
内容区自带 8 DIP 内边距），QML 直接拿它摆放按钮和高亮，天然零偏移。
命中区高度必须同样是 48 DIP（`y = 0..72` 物理 @150%），否则按钮下半截点不到。

**命中与点击**：`WM_NCHITTEST` 把三个矩形分别回答成 `HTCLOSE` / `HTMAXBUTTON` / `HTMINBUTTON`
（优先于缩放热区，否则贴边的按钮会被边角吃掉）；因为没有 `WS_SYSMENU`，`WM_NCLBUTTONDOWN` 里
自己执行关闭/最小化/最大化（`ShowWindow`），`HTMAXBUTTON` 的 Snap Layouts 面板仍由系统按命中
结果弹出。

实测（`SendMessageTimeout(WM_NCHITTEST)`，窗口内物理像素）：

| 位置 | 返回 |
| --- | --- |
| 最小化按钮中心 / 顶边 / 底边 | `HTMINBUTTON` (8) / (8) / (8) |
| 最大化按钮中心 / 顶边 / 底边 | `HTMAXBUTTON` (9) / (9) / (9) |
| 关闭按钮中心 / 顶边 / 底边 | `HTCLOSE` (20) / (20) / (20) |
| 按钮下沿再往下 4 px | `HTCLIENT` (1) |
| 左右边 / 右上角（按钮外侧） | `HTLEFT` (10) / `HTRIGHT` (11) / `HTBOTTOMLEFT` (16) / `HTBOTTOMRIGHT` (17) |
| 标题栏空白（搜索框左侧） | `HTCLIENT` (1) → QML 收到拖动/双击 |

真实鼠标：最小化 → `IsIconic=true`；最大化 → `IsZoomed=true`；双击标题栏空白 → `IsZoomed=true`；
关闭 → 进程退出。悬停最大化键会弹出快速布局面板（`fin-snap.png`）。

**给 QML 的约束**：三个按钮现在是原生 NC 命中区，QML 上的 `MouseArea` / `onClicked` 收不到点击；
按钮只负责画，hover 态用 `titleChrome.hoveredCaptionButton`，点击由原生处理。

### 11.5 强调色边框

- `DWMWA_BORDER_COLOR`：Active 用系统强调色，**失活用固定深色 `#1B1B1B`**，最大化用
  `DWMWA_COLOR_NONE`（见 11.3）。
- 失活**不能**回落到 `DWMWA_COLOR_DEFAULT`：窗口去掉 `WS_CAPTION` 后，系统默认边框是浅色的，
  会在窗口四周留一圈白线（用户反馈的就是它）。改成显式深色后与面板底色连续。
- 强调色读 `HKCU\Software\Microsoft\Windows\DWM\AccentColor`（ABGR），转 COLORREF（0x00BBGGRR）：
  `AccentColor = 0xFFD47800` → `#0078D4`。读不到再回退 `DwmGetColorizationColor`。
- `WM_ACTIVATE` 切档；`WM_DWMCOLORIZATIONCOLORCHANGED` 重读强调色（系统改主题色即时生效）。
- 本机实测（150%，四边都采样）：Active 上/左/右/下 `(0,120,212)`；失活 `(27,27,27)`（即 `#1B1B1B`）；
  最大化时四边都是内容色（`32,32,32` / `28,28,28`），没有浅色线。

### 11.6 动画

最小化/最大化/还原走 `ShowWindow`，没有 `SWP_NOREDRAW`、没有禁用 DWM 动画，动画由系统负责。
本机实测 `SystemParametersInfo(SPI_GETANIMATION)` 返回 `iMinAnimate = 0`（系统里关闭了窗口动画），
所以无法用截帧证明动画存在——这是用户系统设置，不是应用覆盖。

### 11.7 失败与降级

| 场景 | 表现 |
| --- | --- |
| 非 Windows | `enableSystemDecorations` 返回 false，窗口保持 Qt 默认外观 |
| `--native-frame` | 不调用装饰，系统自己画标题栏；backdrop 也自动降级 |
| Win11 22000 以下 | 圆角/边框属性返回 false，窗口保持直角；阴影/贴靠布局仍由系统按样式提供 |
| 窗口为空 / 跨线程 | 返回 false，不崩 |

### 11.8 原生状态镜像（激活 / caption hover）与还原重绘

WndProc 子类化后有三处状态不能只靠 Qt：

1. **激活状态**：强调色边框用原生 `WM_ACTIVATE` 驱动；QML 的 `window.active` 在这条路径上会滞后。
   `WindowChrome` 新增 `windowActive` 属性（`NOTIFY windowActiveChanged`），在 `WM_ACTIVATE`
   和 `WM_NCACTIVATE` 里更新；后者用来兜底最小化还原/任务栏点击这类消息到达顺序不定的场景。
   实测：失活时边框像素 `(65,65,65)`（系统默认），激活时 `(0,120,212)`（本机强调色）。
   `--native-frame` 没有 WndProc 子类化，退回 Qt 的 `QWindow::activeChanged`。
2. **caption hover**：DWM 不给"客户区覆盖整窗"的窗口画按钮 hover，所以改由 QML 画。C++ 侧只负责
   算鼠标在哪个按钮上：`WindowChrome.hoveredCaptionButton`（`QString`：`"none"` / `"minimize"` /
   `"maximize"` / `"close"`，`NOTIFY hoveredCaptionButtonChanged`），来源是 `WM_NCMOUSEMOVE`
   （按钮上走非客户区消息）与 `WM_MOUSEMOVE`（客户区），用 `TrackMouseEvent` 的
   `WM_MOUSELEAVE` / `WM_NCMOUSELEAVE` 清空。QML 画高亮块的位置用
   `Q_INVOKABLE QRect captionButtonRect("minimize"|"maximize"|"close")` 取（窗口内容逻辑像素，
   与命中矩形同源，QML 不再维护第二套常量）。
3. **最小化还原后画面空白**：分层窗口恢复时 DWM 会保留旧帧，Qt 也没提交新帧。
   `WindowChrome::scheduleRepaint(forceFrame)` 在 `WM_SHOWWINDOW(TRUE)` 与恢复激活时执行：
   先 `SetWindowPos(..., SWP_FRAMECHANGED)` 强制 DWM 重新取帧，再 `update()` + 排队一次
   `update()`；`WM_SIZE` 只投递 update（不 FRAMECHANGED，避免递归触发尺寸消息）。
   实测：最小化↔还原、最大化↔还原各连续 3 次，内容都在（`state-min-1..3`、`state-max-1..3`）。

QML 侧的接法（Main.qml，Lead 负责）：

```qml
WindowChrome { id: titleChrome }
// 激活态：把 root.active 的用法换成 titleChrome.windowActive
// caption 按钮：自绘三个 CaptionButton，位置直接用 captionButtonRect("close"|"maximize"|"minimize")
//   （返回 header contentItem 坐标，已处理 8 DIP 内边距，零偏移）
// hover 态：titleChrome.hoveredCaptionButton !== "none" 时给对应按钮画高亮；
//   按钮本身不要挂 MouseArea/onClicked——三键是原生 NC 命中区，点击由 window_chrome 处理
```
### 11.9 交互 resize 的条纹与"白圈"

**条纹（已修）**：拖动窗口边缘缩放时整片竖条纹盖住内容，只出现在 Mica/分层窗口路径
（`--no-mica` 与 `--native-frame` 都正常）。根因是 `WM_NCCALCSIZE` 里用 `GetWindowRect()` 覆盖了
系统提出的新矩形：交互 resize 时 `GetWindowRect()` 还是**旧**尺寸，客户区与实际窗口不一致，
Qt 按旧尺寸渲染、DWM 按新尺寸合成，就成了条纹。修法：`rgrc[0]` 本来就是新窗口矩形，直接保留
（最大化时仍收敛到工作区），不要再用 `GetWindowRect()` 覆盖。

resize 期间的重绘策略也收敛了：
- `WM_ENTERSIZEMOVE` 到 `WM_EXITSIZEMOVE` 之间不主动投递 update（Qt 自己的 resize 重绘足够）；
- `WM_EXITSIZEMOVE` 之后补一次 `scheduleRepaint(true)`（FRAMECHANGED + 一帧 update）回收旧帧；
- `updateFrameState()` 缓存上次的 (maximized, active)，只在状态变化时调 `DwmSetWindowAttribute`
  （交互 resize 时 `WM_WINDOWPOSCHANGED` 每帧都来，逐帧下发会让 DWM 合成变慢）；
- `scheduleRepaint()` 只投递一帧 update。

**白圈（不是边框色，是 QML 没铺到边）**：边框本身实测是 2 px 强调色/深色
（激活 `(0,120,212)`、失活 `(27,27,27)`）。白圈是窗口最外侧一条**未绘制条带**：顶部约 8 px、
底部约 3 px 露出的是 Mica 的壁纸色调（本机该位置 `(211,211,217)`），把窗口移到屏幕下方后
同一位置变成 `(32,32,32)`；`--no-mica` 下完全没有这条带子。结论：QML 根/header/footer 的
背景没有覆盖窗口最外几像素，Mica 从缝里透出来。修法在 QML：给 `ApplicationWindow` 一个铺满的
`background`（例如与面板同色 `#CC1B1B1B`），或把 header/footer 背景延伸到窗口边缘。
## 12. 已知限制

- **caption 按钮完全自绘**：DWM 已停画（见 11.4），字形与高亮都在 QML；原生只负责命中
  （`HTMINBUTTON`/`HTMAXBUTTON`/`HTCLOSE`）与执行动作。
- **Snap Layouts 只能用真实光标验证**：面板由系统指针驱动，应用内注入事件不触发；出截图时移动过
  系统光标，截完已还原原位。
- **多显示器不同 DPI**：装饰属性的坐标全是物理像素、按窗口当前 `devicePixelRatio` 换算；
  跨不同缩放的屏幕拖动后未实机复测（窗口重建/缩放变化后应重新调用装饰与边框刷新）。
- **Win10 上的装饰**：圆角/边框属性不可用；`WS_THICKFRAME` 的阴影与 Snap Layouts 行为不同，
  本机没有 Win10 环境，未验证。
- **`DWMWA_BORDER_COLOR` 无法读回**：`DwmGetWindowAttribute(34)` 返回 `E_INVALIDARG`（属性只写），
  验证只能靠屏幕像素采样。
- **动态壁纸**：Wallpaper Engine 等接管壁纸时 Mica 退化为系统纯色（本机实测 `#202020`）。
- **远程桌面 / 虚拟机**：DWM 可能直接禁用背景效果，调用成功但视觉无变化。
- **窗口重建**：切换 flags / 全屏 / 换父窗口后属性丢失，需要重新调用；当前没有监听重建事件。
- **Win10 降级**：没有 Mica，只有暗色标题栏；面板在纯色窗口底色上仍然可读。
- **截图**：只能屏幕抓取；锁屏、无交互桌面无法验证。
- 不处理 Windows"透明效果"关闭、对比度主题、高对比度模式下的自动配色，交给 DWM 自己退化。
