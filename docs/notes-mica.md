# 系统背景（Mica / MicaAlt / Acrylic）

- 状态：C++ 侧已实现并实机验证（backdrop 属性下发成功、读回正确）；QML 侧半透明面板与根背景待集成。
- 日期：2026-10-21
- 关联：ADR 0005、ADR 0001
- 代码：`src/platform/mica_effect.{h,cpp}`
- 验证：`--screenshot` 烟测通过；对照探针见第 9 节（本地脚本，不进仓库）

## 1. 先看结论

- 本机 Windows 11 25H2 build 26200.9711、主屏 5120×2160 @150%：
  `isBackdropSupported() == true`、`applySystemBackdrop() == true`，
  `DwmGetWindowAttribute(DWMWA_SYSTEMBACKDROP_TYPE)` 读回 `2`（Mica）、暗色属性读回 `1`。
- **Qt 6.8.3 在 Windows 上只有 frameless 的 QQuickWindow 才会被 QPA 建成分层窗口
  （`WS_EX_LAYERED`）**，也才可能让客户区透明、把 Mica 透出来。带原生标题栏的窗口客户区始终不透明，
  上了 backdrop 也只有标题栏区域有 Mica。
- 实测 Mica 渲染为**纯色 #202020** 而不是模糊壁纸：本机壁纸由 Wallpaper Engine 接管
  （`WallpaperEngineOverride_*.jpg`），DWM 采样不到静态壁纸时会回退成系统纯色。换成静态壁纸应能看到
  模糊壁纸（未改动用户系统设置，所以没有复测这一项）。

## 2. API

```cpp
namespace bosun::platform
{
enum class Backdrop { Mica, MicaAlt, Acrylic };

/// 给窗口套系统 backdrop；非 Win11 22621+ 或调用失败返回 false，调用方继续用普通窗口。
bool applySystemBackdrop(QWindow *window, Backdrop kind = Backdrop::Mica, bool darkMode = true);

/// 当前系统是否支持系统 backdrop（Win11 22621+ 且能解析到 dwmapi 接口）。
bool isBackdropSupported();
}
```

对应 DWM 取值：

| Backdrop | DWMWA_SYSTEMBACKDROP_TYPE(38) | 说明 |
| --- | --- | --- |
| `Mica` | `DWMSBT_MAINWINDOW = 2` | 桌面壁纸的模糊采样，最贴合文件管理器 |
| `Acrylic` | `DWMSBT_TRANSIENTWINDOW = 3` | 磨砂半透明，视觉最"重" |
| `MicaAlt` | `DWMSBT_TABBEDWINDOW = 4` | 对比度更高的 Tabbed 变体 |

暗色：`DWMWA_USE_IMMERSIVE_DARK_MODE = 20`（Win10 1809 起；1803 用 19）。

## 3. 系统要求与支持判定

| 系统 | backdrop(38) | 暗色标题栏 | `applySystemBackdrop` |
| --- | --- | --- | --- |
| Windows 11 22621+（22H2 及以后） | 生效 | 生效 | 成功下发返回 `true` |
| Windows 11 22000（21H2） | 属性存在但 DWM 不绘制 | 生效 | `false`（build < 22621） |
| Windows 10 1809–21H2 | 无 | 生效（先试属性 20，失败回退 19） | `false`（只设暗色标题栏） |
| Windows 10 1803 及更早 | 无 | 无 | `false` |
| 非 Windows | 无 | 无 | `false`（`#ifdef Q_OS_WIN` 直接降级） |

判定实现：

- 版本用 `ntdll!RtlGetVersion`：`GetVersionEx` 在没声明 Win10/11 兼容性的清单里会谎报 6.2，不能用。
- 接口用 `LoadLibraryW("dwmapi.dll") + GetProcAddress` 动态解析，解析失败即判不支持。
- 两个结果都在首次调用时算一次并缓存，不会反复加载 DLL。

## 4. 窗口侧前置条件（最容易踩的一条）

1. 窗口必须 **frameless**：`Qt::FramelessWindowHint`（QML `flags: Qt.FramelessWindowHint`）。
   带原生边框时 Qt 不会建分层窗口，客户区不透明，Mica 只在标题栏露一点。
2. `QQuickWindow::setDefaultAlphaBuffer(true)` 必须在**创建第一个窗口之前**调用。
3. `QWindow::setColor(Qt::transparent)`，且 QML 根节点（ApplicationWindow / 根 Rectangle）不能画不透明底色。
4. 面板底色必须带 alpha（量级 `#CC1b1b1b`），否则不透明面板会把 Mica 全部盖住。
5. `applySystemBackdrop` 在窗口 `show()` 之后调用（或至少原生窗口已创建），且必须在窗口所属 GUI 线程。
6. 窗口被重建（切换 flags、换父窗口、全屏进出）后 DWM 属性丢失，需要重新调用。

实测对照（900×560 的 ApplicationWindow，屏幕 150%，同一份 QML）：

| 窗口形态 | 后端 | 窗口 exstyle | 客户区表现 |
| --- | --- | --- | --- |
| 原生标题栏 | D3D11（默认） | `0x100`（无 LAYERED） | 不透明白底，Mica 不可见 |
| 原生标题栏 | OpenGL | `0x108` | 能透出桌面，但 Mica 行为不稳定，未采纳 |
| frameless | D3D11（默认） | `0x80088`（含 `WS_EX_LAYERED`） | 透明背景正常，Mica 正常 |
| frameless | OpenGL | `0x80088` | 与 D3D11 一致 |

结论：**不需要切换渲染后端**，默认 D3D11 + frameless 即可。

## 5. 实现要点

- 属性号写死为本地常量：`DWMWA_SYSTEMBACKDROP_TYPE` 在 MinGW 13.1 的 SDK 头文件里没有声明，
  但属性号是稳定 ABI。
- 不链接 `dwmapi.lib`：CMakeLists 不归本模块维护；动态解析还能在缺少该 DLL 的裁剪系统上干净地返回
  `false`，而不是可执行文件加载失败。`MARGINS` 也用本地的四 int 结构代替，保持"完全不依赖 dwmapi
  头文件/导入库"。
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
  否则 `GetWindowRect` 返回的是逻辑坐标，和实际像素差 1.5 倍（见 notes-preview 第 10 节踩坑 2）。
- 跨屏拖动（不同 DPI）不会丢属性；只有窗口重建才会丢，重建后重新调用。
  多屏不同缩放未实机切换验证。

## 8. 失败场景

| 场景 | 表现 |
| --- | --- |
| `window == nullptr` / 窗口无原生句柄 | `qWarning` + `false` |
| 非 GUI 线程调用 | `qWarning` + `false` |
| `dwmapi.dll` 缺失 / 解析不到接口 | `qWarning` + `false` |
| Win10 / Win11 21H2 / 非 Windows | 只设暗色标题栏（能设的话）并返回 `false` |
| `DwmSetWindowAttribute(38)` 被 DWM 拒绝 | `qWarning` + `false` |
| `DwmExtendFrameIntoClientArea` 失败 | 告警但继续尝试 backdrop；Mica 可能只出现在标题栏 |
| 远程桌面 / 虚拟机 / 关闭透明效果 | 调用仍返回 `true`，视觉上退化为纯色 |

## 9. 验证方法

构建：

```powershell
. .\scripts\env.ps1
cmake --preset agent-mica
cmake --build --preset agent-mica
```

烟测（不依赖 Mica 是否可见，只确认接入后进程不崩）：

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = 1
Start-Process .\build\agent-mica\bin\Bosun.exe `
    -ArgumentList @('--path','D:\Temp\Bosun-Test','--screenshot','D:\Temp\Bosun-Test\shots\mica-smoke.png') `
    -RedirectStandardError D:\Temp\Bosun-Test\shots\mica-smoke.log -Wait
```

看日志确认 `isBackdropSupported` / `applySystemBackdrop` 的返回值；失败时日志里有 `[mica]` 开头的
`qWarning` 和 HRESULT，成功时不打日志（避免每次启动刷屏）。

肉眼 / 截图验证：

- `grabWindow()` 与 `PrintWindow` 抓不到 DWM 合成出来的系统背景，**必须屏幕抓取**
  （`scripts/capture.ps1` 或 DPI 感知的 `CopyFromScreen`）。
- 同一窗口位置分别跑"开 Mica"和"关 Mica"两次，比较客户区像素：
  关闭时透明区域显示桌面内容，开启时变成统一的 Mica 背景。
- 本机探针脚本（`D:\Temp\Bosun-Test\tools\mica-harness`，只用于本地验证）：
  用 `QQmlApplicationEngine + ApplicationWindow` 复现真实窗口结构，可分别切 frameless /
  Mica 开关 / 渲染后端，并自行截屏输出 PNG，对比结果就是第 4 节那张表。

## 10. 已知限制

- **frameless 耦合**：客户区 Mica 依赖分层窗口，而 Qt 只对无边框窗口这么做。接入意味着 Bosun 要自绘
  标题栏/窗口按钮（拖动、双击最大化、系统菜单都要自己补），这是第 2 步之外的 UI 决策。
- **动态壁纸**：Wallpaper Engine 等接管壁纸时 Mica 退化为系统纯色（本机实测 `#202020`）。
- **远程桌面 / 虚拟机**：DWM 可能直接禁用背景效果，调用成功但没有视觉效果。
- **窗口重建**：切换 flags / 全屏 / 换父窗口后属性丢失，需要重新调用；当前没有监听重建事件。
- **Win10 降级**：只有暗色标题栏，没有 Mica；面板半透明在纯色窗口底色上仍然可读。
- **截图**：只能屏幕抓取；受限环境（锁屏、无交互桌面）无法验证。
- 不处理 Windows"透明效果"关闭、对比度主题、高对比度模式下的自动配色，交给 DWM 自己退化。
