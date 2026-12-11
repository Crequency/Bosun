# M0 笔记：Rust + GPUI 骨架

- 里程碑：M0（清场与骨架）
- 日期：2026-12-11
- 关联：[plan-rust-rewrite.md](plan-rust-rewrite.md)、[ADR 0014](adr/0014-rust-gpui-rewrite.md)、[notes-mica.md](notes-mica.md)

> 本文只写**实测结论**：哪一行 API 真的存在、哪个坑真的踩了。
> 计划里写的"应该怎样"不重复抄。

## 1. 目录与构建

```
Cargo.toml                    workspace，resolver = "2"，锁定 gpui =0.3.0
crates/bosun-core/            纯逻辑（Location URI / 路径规范 / settings / session）
crates/bosun-win/             Win32：DPI、DWM(Mica)、GDI 抓屏
crates/bosun-preview/         占位（WebView2/PDF/视频，M4）
crates/bosun-ui/              GPUI 视图：标题栏 / 文件面板 / 状态栏
crates/bosun-app/             bin `bosun`：参数、窗口、debug bridge、self-test
scripts/msvc-env.ps1          点号 source 导入 vcvars64
scripts/rust-build.ps1        一行构建（限流 + 可选 --self-test）
```

```powershell
.\scripts\rust-build.ps1 -SelfTest          # debug
.\scripts\rust-build.ps1 -Release           # release
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
.\scripts\ui.ps1 -Pipe bosun-dev -Command @('{"cmd":"state"}','{"cmd":"shot","path":"D:/Temp/Bosun-Test/x.png"}')
```

## 2. GPUI 0.3.0 实际用到的 API

`gpui` 0.3.0 的文档站点没跟上改名，以下都来自
`%USERPROFILE%\.cargo\registry\src\index.crates.io-*\gpui-0.3.0\src` 的源码。

### 2.1 无边框窗口

```rust
WindowOptions {
    titlebar: Some(TitlebarOptions {
        title: Some("Bosun".into()),
        appears_transparent: true,   // ← Windows 上等价于 hide_title_bar = true
        traffic_light_position: None,
    }),
    window_bounds: Some(WindowBounds::Windowed(bounds)),
    is_resizable: true,
    is_minimizable: true,
    window_background: WindowBackgroundAppearance::MicaBackdrop,
    ..Default::default()
}
```

- `window_decorations` 字段存在，但 **Windows 后端不读它**；真正决定是否带 `WS_CAPTION` 的是
  `TitlebarOptions::appears_transparent`（`gpui_platform_windows/src/window.rs` 里
  `hide_title_bar`）。GPUI 用它决定 `WS_POPUP | WS_THICKFRAME` 还是带 `WS_CAPTION`。
- `is_resizable` = `WS_THICKFRAME | WS_MAXIMIZEBOX`；`is_minimizable` = `WS_MINIMIZEBOX`。
  隐藏标题栏时 GPUI 自己在 `WM_NCHITTEST` 里算边框厚度（`get_frame_thicknessx/y`），
  所以边缘缩放不需要我们重写。

### 2.2 窗口拖动与 caption 按钮

**不要自己算鼠标位移去 `SetWindowPos`。** 正确做法是给元素声明非客户区角色：

```rust
div()
    .id("bosun-titlebar")
    .window_control_area(WindowControlArea::Drag)   // 拖动 + 双击最大化
    .child(div().id("caption-close").window_control_area(WindowControlArea::Close))
```

Windows 后端把它翻译成 `WM_NCHITTEST` 的返回值（`gpui_platform_windows/src/events.rs:978`）：

| 元素声明 | 返回 | 效果 |
|---|---|---|
| `WindowControlArea::Drag` | `HTCAPTION` | 拖动、双击最大化/还原、Win+方向键、Snap Layouts |
| `Min` | `HTMINBUTTON` | 系统最小化 |
| `Max` | `HTMAXBUTTON` | 系统最大化/还原 |
| `Close` | `HTCLOSE` | 系统关闭 |

代价（必须知道）：
- 这些区域**不会**进入 GPUI 的事件链，`.hover()` / `.on_click()` 在按钮上不会触发；
  悬停高亮如果要还原成 Win11 那种，得自己用 `WM_NCHITTEST` 之外的方案（M5 再做）。
- 元素必须有 hitbox（`.id(...)` + 交互能力），否则 `insert_window_control_hitbox`
  不会被调用，声明等于没写。

### 2.3 背景材质：DWM Mica 不出图，真正可见的是 acrylic

这是 M0 唯一返工过的点，结论按实测写（细节见 §3.8）：

1. `WindowOptions::window_background` 决定 **D3D11 清屏色**
   （`directx_renderer.rs:424`）：`Opaque` → `[1,1,1,1]`，其它 → `[0,0,0,0]`。
   所以只要不是 `Opaque`，窗口表面就是 alpha 预乘的透明表面。
2. `MicaBackdrop` 只设 `DWMWA_SYSTEMBACKDROP_TYPE`。**在 GPUI 的
   DirectComposition 窗口（`WS_EX_NOREDIRECTIONBITMAP`）上它不产生任何可见材质**：
   客户区退化成"纯透明"，直接露出下层窗口，没有模糊。`bosun-win::mica` 保留
   （`DWMWA_USE_IMMERSIVE_DARK_MODE` / 圆角 / DWM 接受状态），但**不要**
   调用 `DwmExtendFrameIntoClientArea`，见 §3.8。
3. `Blurred` 走 `SetWindowCompositionAttribute(ACCENT_ENABLE_ACRYLICBLURBEHIND)`，
   本机**是唯一能拿到"壁纸模糊透出"的路径**。当前实现用它。
4. UI 侧必须配合：根/标题栏透明，面板 `rgba(0x1b1b1bcc)`（80%），状态栏
   `rgba(0x1b1b1bdc)`（86%）。任何一层 `rgb()` 不透明色都会把材质彻底盖住。

`state.backdrop` 报实际生效的材质名（当前是 `"acrylic"`）；
`state.micaEnabled` 仍报 `DwmSetWindowAttribute` 是否被接受，**不代表看得见材质**。

### 2.4 DPI

- GPUI 0.3.0 **不调用** `SetProcessDpiAwarenessContext`（grep 整个 crate 无命中），
  所以进程默认是 DPI-unaware；150% 屏幕上界面会被系统位图拉伸且 `scale_factor()` 恒为 1.0。
  （本机的实测状态见 §3.6：调用返回失败，但进程实际上已经是 per-monitor aware。）
- 由 `bosun_win::dpi::enable_per_monitor_dpi_awareness()` 在 `main` 最前面调用
  `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`。
- `state.dpiScale` = `window.scale_factor()` = `GetDpiForWindow/96`。

## 3. 踩到的坑

### 3.1 vcvars64 必须先导入，否则 LNK1104

`rustc` 不会自己找 `vcvarsall`。不导入时链接失败：

```
LNK1104: 无法打开文件“msvcrt.lib”
```

报错点在**最后一个 crate 的链接阶段**，看起来像 GPUI 的依赖问题，很容易往错误方向查。
`scripts/msvc-env.ps1` 是唯一入口：`vswhere` 找 VS → `cmd /c call vcvars64.bat && set`
→ 逐行灌回 pwsh（`PATH` 额外补 `%USERPROFILE%\.cargo\bin`）。

### 3.2 抓图：**屏幕 BitBlt 抓不到 GPUI 窗口，PrintWindow 反而可以**

任务说明里写的是"gdigrab 能抓到 GPUI 的 D3D11 表面，PrintWindow 可能是黑图"。
在本机实测**结论相反**：

| 方法 | 结果 |
|---|---|
| 屏幕 `BitBlt`（`GetDC(NULL)` → 窗口区域，`SRCCOPY` 或 `| CAPTUREBLT`） | 抓到的是**窗口后面的桌面内容**；连官方 hello world（rust-probe）也抓不到 |
| `PrintWindow(hwnd, hdc, 0)` | 全黑（extrema 全 0） |
| `PrintWindow(hwnd, hdc, PW_RENDERFULLCONTENT=2)` | **完整抓到**：标题栏、文字、面板、状态栏都在 |

原因：GPUI 走 D3D11 + DirectComposition（swapchain 用
`CreateSwapChainForComposition` + `DXGI_ALPHA_MODE_PREMULTIPLIED`，窗口带
`WS_EX_NOREDIRECTIONBITMAP`），这类表面的合成结果不进屏幕 DC。
`PW_RENDERFULLCONTENT` 会要求 DWM 渲染窗口的完整内容，这是唯一可用路径。

所以 `bosun-win::gdi::capture_window_png` 的实现是：先 `PrintWindow(RENDERFULLCONTENT)`，
若失败或整帧全黑再回退屏幕 `BitBlt`（普通 GDI 窗口/未来子窗口仍需要它）。
注意抓到的图**不含 DWM 材质**（背景模糊/圆角是 DWM 画的，不在窗口像素里）——
判断背景材质只能看真实屏幕：

```powershell
# windowRect 是物理像素；ffmpeg 也是物理像素（manifest 声明了 DPI aware）
ffmpeg -y -f gdigrab -i desktop -frames:v 1 -vf "crop=<w>:<h>:<x>:<y>" D:/Temp/out.png
```

`gdigrab` 偶发 `Failed to capture image (error 5)`（DWM 忙/桌面切换），重试一两次即可。

另一个容易踩的坑：`GetWindowRect` 在 DPI-unaware 的下游进程里返回**虚拟化**尺寸。
本机 python/pwsh 进程 unaware、bosun 进程 aware，两边读同一个窗口会得到
`1295x807` 与 `1942x1211` 两套数字，排查时先确认调用方自己的 DPI 上下文。

### 3.3 命名管道：一连接多命令 + 非法命令不能断流

旧 `scripts/ui.ps1` 用一个 `NamedPipeClientStream` 连发多条命令，所以服务端必须：
- 逐行读取（累积缓冲按 `\n` 切）；
- 每行都回一行 JSON，**包括解析失败**；
- 客户端断开后 `DisconnectNamedPipe` 并重新 `CreateNamedPipe` 等下一个连接。

读线程不能碰窗口（resize/DWM 都要求主线程），命令经 futures mpsc 投给 GPUI task；
GPUI 的空闲帧间隔约 33ms，读线程发送后额外投一个空 task 唤醒主线程，把延迟压到一帧。

### 3.8 背景材质四选一的真实屏幕表现

用 `ffmpeg gdigrab` 抓 `windowRect` 区域（物理像素），同一份 UI 下逐个试：

| `window_background` | 真实屏幕表现 | 结论 |
|---|---|---|
| `Opaque` | 不透明纯色（清屏 `[1,1,1,1]`） | 材质被清屏盖死 |
| `MicaBackdrop` | 纯透明：直接看到下层窗口文字，**无模糊** | DWM Mica 在 DComp 窗口上不出图 |
| `Blurred` | **壁纸/下层内容的模糊版**，文字仍清晰 | 采用 |
| `Transparent` | 窗口内容整体不可见（只剩个别文字） | accent state=2 与 DComp 冲突，别用 |

另一个必须记住的坑：**`DwmExtendFrameIntoClientArea(-1,-1,-1,-1)` 会让客户区变成黑色**。
微软 Mica 示例都带这句，是因为它们假设窗口有 DWM 重定向表面；GPUI 的 DComp 窗口上，
调用后整个客户区变成均匀深灰（M0 第一次验收"看不到壁纸"就是这个原因）。
去掉之后 `Blurred` 的模糊才透出来。`bosun-win::mica` 里已删掉这个调用并写明原因。

### 3.9 `windowRect` 含 DWM 阴影外框，不是客户区

实测（dpiScale = 1.5）：

| 逻辑窗口 | `windowGeometry` | `windowRect`（物理） | 差值 |
|---|---|---|---|
| 1280x800 | 1280x800 | 1942x1211 | +22 / +11 |
| 1200x800（resize 后） | 1200x800 | 1822x1211 | +22 / +11 |

即 **宽 = 逻辑×dpi + 22，高 = 逻辑×dpi + 11**（左右各 11、上下合计 11 的不可见 resize
边框/阴影外框）。写布局断言、`shot` 裁剪、像素级对比时必须减掉，不能拿 `windowRect`
直接当客户区。

### 3.4 `--path` 只影响数据目录，不影响窗口

M0 的窗口尺寸是常量（1280x800 居中）；`--path` 只写进 `state.dataDir` 与状态栏。
会话/设置的读写按里程碑再接入，测试隔离（`D:\Temp\Bosun-Test`）已经能通过 state 断言。

### 3.5 管道线程不能唤醒主线程：`AsyncApp` 是 `!Send`

`AsyncApp` 内部是 `Weak<AppCell>` + `ForegroundExecutor`（含 `PhantomData<Rc<()>>`），
既不是 `Send` 也不是 `Sync`。所以"管道线程发完命令后主动唤醒 UI 线程"这个思路编译不过。

实测：GPUI 的窗口在空闲时仍按 `inactive_frame_interval`（默认约 33ms）出帧，
主线程 task 因此被周期性 poll，命令延迟上限就是一帧，**不需要额外唤醒机制**。
`ui.ps1` 连续 state/shot 的实测延迟都在 1s 以内（ps1 自身启动开销为主）。

### 3.6 DPI awareness 状态

`SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` 在本机返回错误
（进程已经被设为 aware），但行为是对的：

- `state.dpiScale = 1.5`（`window.scale_factor()`，150% 缩放）；
- `state.windowRect` 是真实物理像素（`GetWindowRect`）；
- `GetDpiForSystem()/96 = 1.5`。

即 main 里的调用"失败"是幂等的正常分支，不是故障。反过来，如果它**成功**也说明
manifest 没声明感知级别——两种状态都要能跑。

### 3.7 自绘标题栏按钮的预期表现

三个按钮用 `WindowControlArea::{Min,Max,Close}`，命中后由 `DefWindowProc` 走
`WM_NCLBUTTONDOWN`/`WM_SYSCOMMAND`，最小化/最大化切换/关闭都是系统行为。
代价：它们不进 GPUI 事件链，`.hover()`/`.on_click()` 不会触发，M0 截图里也看不到悬停态。
要还原 Win11 那种"悬停渐显背景"需要自己在 `Render` 里读鼠标位置或 M5 再做。

## 4. 下一里程碑从哪里接着写

M1（文件列表）按这个顺序：

1. `bosun-core::entry`：`Entry`（名字/大小/时间/属性）+ `FsSource` 列目录（先同步，够了再异步池）；
2. `bosun-core::sort`：排序/分组键，直接对照旧 `directory_model.cpp`；
3. `bosun-ui::file_panel`：把占位换成 `uniform_list`，第一列用 `bosun-win::shell` 的图标（M2 才做真图标，
   M1 先用纯文本行，保证十万行虚拟化性能先到位）；
4. `bosun-app`：会话恢复读 `session.json` → 窗口几何/页签；
5. 探针补命令：`click/press/release/move/drag/key/type`（旧 `debug_bridge.h` 的命令表 1:1 搬过来）。

### 4.1 M0 留下的占位
- `bosun-preview` 是空 crate（注释说明职责）；
- `--no-crash-helper` 只接受不实现（M6 与 `package.ps1` 一起做）；
- `Settings` 的 24 个默认值已 1:1 搬过来，但写盘（`save()` 原子替换）与会话恢复属于 M1。