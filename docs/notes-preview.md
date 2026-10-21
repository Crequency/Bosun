# 原生预览宿主（IPreviewHandler）

- 状态：已实现。PDF / DOCX 实机渲染通过；MP4 本机无预览处理器，走降级（属性面板 + 灰色说明）。
- 日期：2026-10-21
- 关联：ADR 0001、ADR 0002
- 代码：`src/platform/preview_host.{h,cpp}`、`PreviewPanel.qml`
- 截图：`build/agent-preview/preview-pdf.png`、`preview-docx.png`、`preview-mp4-unsupported.png`

## 1. 实测结果（本机 Win11 26200 / 主屏 5120×2160 @150%，Qt 报 dpr=1.5）

| 文件 | 处理器（注册表） | 形态 | 结果 |
| --- | --- | --- | --- |
| `a-problem.pdf` | Edge PdfPreviewHandler `{3A84F9C2-6164-485C-A7D9-4B27F8AC009E}` | InProcServer32，x64，Apartment | 面板内真实渲染，可滚动 |
| `d-design.docx` | Microsoft Word previewer `{84F66100-FF7C-4fb4-B0C0-02CD7FB668FE}` | LocalServer32（prevhost 代理） | 面板内真实渲染，首帧约 1–2 s |
| `e-clip.mp4` | 无 | — | `Unsupported`，回退属性面板，不留子窗口 |
| `.txt/.md/.png` 等 | 不走原生 | — | 继续用面板自带的文本 / 图片渲染 |

几何实测（预览面板宽 280 逻辑像素）：

- 窗口 3300×1360 物理：宿主子窗口位于 `(2869,170)-(3289,1277)`，即 420×1107 物理像素；
- 窗口缩到 2600×1200 后：宿主跟随到 `(2170,170)-(2590,1118)`，即 420×948；
- 只 resize 窗口、不切文件时 `SetRect` 也会重新下发，PDF 页宽随面板重排。

## 2. 结构

`PreviewHost` 是 QML 组件（`QML_ELEMENT`），头文件只暴露 `state / statusText / attach(container, path) / detach()`，
Windows 类型与 COM 指针全部藏在 `PreviewHost::Private`（pimpl），避免 `windows.h` 污染 QML 侧头文件。

attach 流程：

```
OleInitialize(nullptr)                               // S_OK 记为自己拥有；S_FALSE 说明 Qt 已初始化
SHCreateItemFromParsingName(path, nullptr, IID_IShellItem, &item)
item->QueryInterface(IID_IPreviewHandler)            // 少数扩展直接由 item 暴露，先试
  └─ 失败 → 注册表查 CLSID：
       HKCR\.ext\ShellEx\{8895b1c6-b41f-4c1c-a562-0d564250836f}
       HKCR\.ext 的 ProgID\ShellEx\{...}
       HKCR\SystemFileAssociations\.ext\ShellEx\{...}
     → CoCreateInstance(CLSCTX_INPROC_SERVER|CLSCTX_LOCAL_SERVER, IID_IPreviewHandler)
IInitializeWithItem::Initialize(item, 0)             // 先试
  └─ 失败 → IInitializeWithFile::Initialize(path, 0) // 再试
CreateWindowExW(WS_CHILD|WS_CLIPCHILDREN|WS_CLIPSIBLINGS, parent = QQuickWindow::winId())
IPreviewHandlerVisuals::SetBackgroundColor(RGB(0x1b,0x1b,0x1b))   // 与面板底色一致，避免白闪
applyGeometry() → SetWindow(host, {0,0,w,h})（首次）+ SetRect(...)
DoPreview()
```

- 宿主窗口类 `BosunPreviewHostWindow` 自带 WndProc：`WM_ERASEBKGND` / `WM_PAINT` 直接刷面板底色，
  处理器首帧到达前不会出现白色或上一帧残影。
- `SetWindow(host, rect)` 的 rect 是**宿主客户区坐标**，所以固定传 `{0,0,w,h}`；宿主本身用
  `SetWindowPos` 摆到容器位置。这样无论处理器把自己画进 host 还是另建子窗口，位置都正确。
- 只读注册表、不写任何系统状态；不修改文件关联。

## 3. 坐标与 DPI

- 逻辑坐标 → 物理像素：`container->mapToScene(QPointF(0,0)) × window->devicePixelRatio()`；
  宽高分别用 `round((pos+size)*dpr) - round(pos*dpr)` 计算，避免分别四舍五入后出现 1 px 缝。
- QQuickWindow 的 scene 原点就是窗口客户区原点，所以 `mapToScene` 的结果可以直接当客户区坐标。
- 原生子窗口由 Windows 直接按物理像素布局，不参与 Qt 的缩放；dpr 变化（拖到另一块缩放不同的屏）
  通过 `QWindow::screenChanged` 重算。
- 已知取舍：分数缩放（150%）下边缘可能有 ±1 px 误差，肉眼不可见。

## 4. 几何跟随与信号

监听并统一走 `scheduleGeometry()`（0 ms 单次 QTimer 合并）：

- 容器：`widthChanged / heightChanged / xChanged / yChanged / visibleChanged / windowChanged / destroyed`
- 窗口：`widthChanged / heightChanged / xChanged / yChanged / screenChanged / visibleChanged / destroyed`
- 合并原因：这些信号常在 layout / 渲染过程中触发，此时同步调跨进程 `SetWindow` / `SetRect`
  属于典型的消息循环重入风险；延后到下一轮事件循环既安全，也不会漏帧。
- 容器不可见、窗口不可见、尺寸为 0 时 `ShowWindow(SW_HIDE)`；恢复可见时重新 SetRect 并显示。
- 容器换了 QQuickWindow 时用 `SetParent` 把宿主挂到新窗口。

## 5. COM / STA / 消息循环

- Shell 预览处理器是 STA 组件。Qt 的拖放通常已经 `OleInitialize` 过（返回 `S_FALSE`），
  但启动早期未必，所以 attach 里自己补一次：`S_OK` 记为自己拥有、teardown 时 `OleUninitialize`；
  `S_FALSE` 不碰；`RPC_E_CHANGED_MODE`（线程已是 MTA）直接 `Failed` 并说明原因。
- 只能在 GUI 线程 attach：Office 预览器是 LocalServer 形态，跨进程调用需要一个正在泵消息的 STA
  线程；Qt 主线程满足，工作线程不满足。
- `DoPreview()` 期间处理器可能同步创建窗口、拉 ownerdraw 消息，属于正常重入；不要在这条栈上
  再调 QML 或改布局。

## 6. 卸载顺序

```
handler->Unload()      // 让处理器自己收尾（销毁它的子窗口、断开跨进程连接）
handler->Release()
DestroyWindow(host)    // 处理器释放后再销毁宿主，避免向已死的父窗口发消息
OleUninitialize()      // 仅当 attach 时由我方初始化（S_OK）
```

- 没有做过 `CoMarshalInterThreadInterfaceInStream`，所以不需要 `CoReleaseMarshalData`；
  如果将来跨线程传接口，必须在 `Release` 之后补这一步。
- `teardown()` 幂等，并用 `tearingDown` 标志防重入（Unload 期间可能触发窗口消息回调）。
- `detach()` 在没有宿主资源且已经是 `Idle` 时直接返回，避免每次选择变化都走一遍释放逻辑
  （也就不再刷日志）。

## 7. 降级

| 状态 | 触发条件 | 面板表现 |
| --- | --- | --- |
| `Unsupported` | 没有注册处理器 / 扩展名不受支持 | 回退文本 / 图片 / 属性预览，底部灰色说明「系统没有 .xxx 的预览处理器」 |
| `Failed` | 有处理器但初始化或 `DoPreview` 失败 | 回退同上，说明文字红色，带 HRESULT |
| `Previewing` | 成功 | 隐藏降级内容，原生子窗口覆盖内容区 |

失败路径统一走 `fail()`：先 `teardown()` 再 `setState(...)`，因此**任何失败都不会留下空白子窗口**。
验收时用 `EnumChildWindows` 检查：PDF 预览时宿主存在（hosts=1），切到 MP4/TXT 后 hosts=0。

## 8. z-order / 空域约束

- 原生子窗口永远在 Qt 场景之上（airspace）。因此 PreviewPanel 的结构固定为
  **标题栏（Label「预览」）+ 内容区**，原生落点 `nativeArea` 只覆盖内容区，不跨越标题。
- 不要在 `nativeArea` 上弹 QML 菜单、ToolTip、Popup —— 会被子窗口盖住。需要覆盖层时只能放在
  标题栏或面板外。
- `Pane` 开了 `clip: true`，避免面板缩小时内容溢出到相邻窗格。

## 9. PreviewPanel.qml 集成

- 对外契约不变：仍是 `property string filePath`，Main.qml 的
  `filePath: root.activePane.selectionPath` 原样保留；`onFilePathChanged → refresh()`。
- 内部新增 `activePath`（显式赋值，不用绑定）：`filePath` 的变更信号可能先于派生绑定刷新，
  在 `onFilePathChanged` 里读绑定会读到上一帧的值，于是把**旧路径**交给 attach（实测会 attach 完立刻
  detach，或对 `.clang-format` 报 Unsupported）。显式写 `activePath = target` 后问题消失。
- `--demo-preview` 优先级高于选中项：没有它的话，文件窗格启动时自动选中第一行
  （例如 `.clang-format`）会把 demo 路径顶掉，命令行验证失去意义。
- 面板刚创建时布局未完成，`nativeArea` 是 0×0；此时用 40 ms 单次 Timer 重试（最多 20 次），
  有了尺寸再 attach；已 attach 且路径相同则不重复 `DoPreview`。
- 面板隐藏 / 组件析构 / 容器销毁时立刻 `detach()`。
- 原生预览只对文档与媒体后缀启用；文本、图片继续用面板自带渲染（更快也更可控）。

## 10. 排查记录（按踩坑顺序）

1. **attach 完立刻 detach，且出现 `Unsupported .clang-format`**
   —— 启动时 `filePath` 从空变成自动选中的 `.clang-format`，`refresh()` 在派生绑定刷新前读到旧值，
   先 attach 了 demo PDF；随后真正的选择触发 detach。修法：显式 `activePath` + demo 优先。
2. **截图像素与点击坐标对不上（差 1.5 倍、相差几十像素）**
   —— PowerShell 默认 DPI-unaware：`GetWindowRect` / `CopyFromScreen` / `SetCursorPos` 都在虚拟化坐标里，
   3300 像素宽的窗口被当成 1456 报出来。自动化脚本必须先
   `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` + `SetThreadDpiAwarenessContext(-4)`。
3. **预览停在旧位置，窗口放大后宿主不跟随**
   —— 起因是第 1 条的 attach→detach 把几何信号连接断掉了（`teardown()` 会 disconnect）。
   修好重入之后，`scheduleGeometry` 在 resize 时连续触发，宿主 rect 正确跟随。
4. **自动化点击选不中行**
   —— ① `SetForegroundWindow` 从后台进程必然失败，要先 `WScript.Shell.AppActivate` 或
   `AttachThreadInput` 借前台线程；② 文件列表第一行紧贴表头，点 y≈193 会点中「名称」表头触发排序
   （列表会倒序），行中心约为 `193 + 24*i`；③ 点第一下可能只切 activePane，需要再点一次。
5. **`GetWindowRect(host)` 返回全 0**
   —— 不是 DPI 问题，是那个 HWND 已被 detach 销毁（诊断探针闭包来自上一次 attach）。
   判断"有没有鬼影"最可靠的是枚举子窗口类名，而不是看像素。

## 11. 已知限制

- **视频**：Windows 不自带 `.mp4` 预览处理器；本机也没有第三方注册，所以视频目前只能降级。
  真要做视频预览建议用 QML `Video` + Media Foundation，而不是 IPreviewHandler。
- Office 预览器走 `prevhost.exe` 代理，冷启动首帧 1–2 s；可以加 BusyIndicator 提示（未做）。
- 未实现 `IPreviewHandlerFrame`：处理器的键盘快捷键（PDF 翻页等）不会经宿主转发；
  鼠标点击 / 滚轮 / 内部滚动条可用。
- 只调用 `SetBackgroundColor`，没有设置处理器字体/文字色；深色主题下 PDF 白页正常。
- 多显示器 DPI 切换只做了 `screenChanged` 重算，未在 100%↔150% 之间实机切换验证。

## 12. 验证方法

构建：`cmake --preset agent-preview` 然后 `cmake --build --preset agent-preview`。

屏幕抓取（`grabWindow` 抓不到原生子窗口）：

```powershell
. .\scripts\env.ps1
& 'D:\Temp\Bosun-Test\tools\capture-agent.ps1' `
    -Exe 'build\agent-preview\bin\Bosun.exe' `
    -AppArgs @('--path','D:\Temp\Bosun-Test\preview-media','--demo-preview','D:\Temp\Bosun-Test\preview-media\a-problem.pdf') `
    -WaitMs 8000 -WindowWidth 3300 -WindowHeight 1360 -SettleMs 3500 `
    -OutFile 'build\agent-preview\preview-pdf.png'
```

`D:\Temp\Bosun-Test\tools\` 下的脚本只用于本地验证（DPI 感知的窗口抓取、子窗口枚举、模拟点击），
不参与构建，也不写工作区源码。所有测试都在 `--path D:\Temp\Bosun-Test` 下进行，不读不写用户会话。
