# Bosun 交接文档

> 写于 2026-12-11，对应提交 `560a9c9`（main），最新发布 tag `v0.3.1`。
> 读这份文档的人应该能在半小时内接手：知道现在做到哪、为什么这么做、哪里还不能用、下一步该干什么。

> **状态变更（2026-12-11 下午）**：本 Qt 线**已冻结**，不再加功能，只留一个 commit 做冻结标记。
> 当前 Rust 线的工作区布局见 [ADR 0015](adr/0015-vscode-shell-layout.md)。本文档保留为交互、预览和外壳的历史规格。
> 项目转入 Rust + GPUI 全量重写：决策见 [ADR 0014](adr/0014-rust-gpui-rewrite.md)，实施见
> [plan-rust-rewrite.md](plan-rust-rewrite.md)，Qt 线的最后一份可运行产物与验收基线归档在
> `.meta\special\archive\bosun\v0.3.1-qt\`（不在仓库内）。下文关于 Qt 实现的描述仍然有效，
> 作为重写的规格来源（产品决策不重来）。

---

## 1. 这是什么

Bosun 是一个 Windows 11 文件管理器（对标 OneCommander / Files），单人项目，全部代码在本仓库。

- **技术栈**：Qt 6.8.3 Quick/QML + C++20 + MinGW 13.1 + Ninja；Windows 专用（大量 Win32 / COM / WinRT 调用）
- **规模**：C++ 76 个文件 / 约 18k 行；QML 17 个文件 / 约 11k 行；web 预览前端 4 个文件 / 约 1k 行
- **构建**：工具链自包含在 `.toolchain/`（由 `scripts/bootstrap.ps1` 装），不污染系统环境
- **发布**：推 `v*.*.*` tag → GitHub Actions 构建 Inno Setup 安装器 + 便携 zip

---

## 2. 现在是什么状态（一句话）

**v0.3.2 的功能已经全部在 main 上，但这个版本号还没发。** 版本号仍是 0.3.1（`CMakeLists.txt` 与 `src/main.cpp`），等验收后 bump 并发版。

### 已经做完并验证过的（v0.3.2 内容）

| 主题 | 状态 | 关键提交 |
|---|---|---|
| 设置子系统（7 类 / 24 项，实时生效，`settings.json`） | ✅ 完成 | 见 `docs/dev-notes.md` 第 22 节 |
| 10 万文件目录框选性能（30 步 4ms） | ✅ 完成 | `7083696`、`97c7461` |
| 窗口位置/尺寸/侧栏宽度/布局持久化（`session.json`） | ✅ 完成 | `7083696` |
| 每窗格 viewMode 会话恢复 | ✅ 完成 | `7083696` |
| 预览：常驻工具栈 + 文件信息段 + 每类型工具 | ✅ 完成 | `572ea15`、`67fcbf9`、`886615f` |
| 预览：每组拖拽调高 / 临时展开 / 图片旋转镜像 | ✅ 完成 | `68f5024` |
| 预览：PDF 改为 Chromium 阅读器（封面 + 单击全屏） | ✅ 完成 | `3ae64f9`、`7e50b15`、`560a9c9` |
| 预览：视频真播放（Qt Multimedia + FFmpeg 后端） | ✅ 完成 | `3ae64f9` |
| 预览：WebView2 渲染面（ADR 0013）+ 空闲销毁 | ✅ 完成 | `71de22a`…`9326efa` |
| CI 只在 tag 触发 + 修 qtmultimedia 缺失 | ✅ 完成 | `8959d52`、`17407e7` |

### 还没有的（详见第 7 节）

- Office 文档在 web 后端下**没有实际预览**（只有占位提示）
- 图片工具没有缩放/平移（只有旋转/镜像）
- 侧栏复用同一 WebSurface（Git 工作区面板）**未开始**
- v0.3.2 未 bump、未打包、未发版

---

## 3. 构建 / 运行 / 验证

### 3.1 构建

```powershell
cd D:\Projects\Crequency\Bosun
. .\scripts\env.ps1                  # 必须点号 source，只影响当前进程
cmake --preset debug
cmake --build --preset debug
```

**必须知道的四件事**：

1. **构建前先关掉运行中的 `Bosun.exe` 和 `CrashHelper.exe`** —— Windows 锁 exe，否则链接报 `Permission denied`。只按**精确 PID** 关，不要按进程名批量杀（本机同时跑着别的开发工具）。
2. **构建要限流**：本机是用户日常使用的机器。用 `$env:CMAKE_BUILD_PARALLEL_LEVEL = "4"` + `(Get-Process -Id $PID).PriorityClass = "BelowNormal"`，不要吃满 32 核。
3. `ninja: warning: premature end of file; recovering` 是 `.ninja_log` 被截断的**已知无害警告**，不是失败。
4. 程序是 WIN32 子系统，控制台看不到输出：`$env:QT_ASSUME_STDERR_HAS_CONSOLE=1` + `Start-Process -RedirectStandardError`。

### 3.2 自测

```powershell
.\build\debug\bin\Bosun.exe --self-test --no-crash-helper
```

必须 `SELF-TEST: ALL PASSED` + exit 0。目前覆盖文件操作、设置、会话、预览宿主池、WebSurface（快捷键白名单 / 路径白名单 / 二次创建销毁）、PDF 渲染缓存等。

> **自测不碰 QML** —— 预览、视频、WebView2 页面坏了它照样绿。真正兜底靠 3.3 节的探针。

### 3.3 自动化验证：只用应用内调试接口

```powershell
Start-Process .\build\debug\bin\Bosun.exe -ArgumentList @(
  '--path','D:\Temp\Bosun-Test',        # 测试隔离：跳过会话读写
  '--debug-pipe','bosun-dev',
  '--no-crash-helper'
) -PassThru
.\scripts\ui.ps1 -Pipe bosun-dev -Command @('{"cmd":"state"}')
```

- **45 个命令**，详见 `src/dev/debug_bridge.h`。常用的：
  - 通用：`state / shot / resize / moveWindow / maximize / click / press / key / quit`
  - 文件列表：`navigate / select / selectByExt / viewMode / zoom / split / addTab / delete`
  - 预览：`toolResize / toolExpand / imageTransform / sectionStep / webSelection`
  - WebView2：`webProbe / webCapture / webCommand / webAccelerator / webIdle / webSurfaceProbe`
  - PDF：`pdfThumbProbe`；视频：`videoProbe`；原生宿主：`previewHostProbe`
  - 选择：`bandDragProbe / bandSynthetic / band / clearRegion`
- **禁止用 `SetCursorPos` / `mouse_event` / `SendInput` 之类的真实键鼠模拟**——那会抢用户焦点。调试接口是把事件注入窗口事件链，不需要前台。
- **`shot` 走 `grabWindow`，抓不到原生子窗口**。WebView2 用 `{"cmd":"webCapture","path":"..."}`（走 WebView2 自己的 `CapturePreview`）。
- 页面内部状态暂时只能看 `webProbe().requests` 与截图，见第 7 节的已知缺口。

### 3.4 交付纪律

每轮结束**必须留一个在跑的开发实例**并给出 PID（用户会亲自看界面）。构建/自动化可以杀进程，但交付前要重新起一个留着。

---

## 4. 目录结构

```
src/
  core/          Location 抽象、EntrySource、SessionStore、SettingsStore、AppPaths、排序/搜索
  platform/      Win32/COM 交互：window_chrome、mica、shell_context_menu、drag_helper、
                 crash_reporter、preview_host(+pool)、pdf_render、web_surface、webview2_abi、video_frame_provider
  dev/           debug_bridge（--debug-pipe 调试接口）
  main.cpp       入口：参数解析、数据目录、mica 优先级、QML 引擎装配、--self-test
qml/             全部 QML 平铺（子目录会被 Qt 当成子模块，所以不建子目录）
  Main.qml           窗口外壳、布局树、会话持久化、全局 state / 探针
  FilePane.qml       文件视图（详情/图标/双栏）、框选、选区维护（约 110 KB，最大单文件）
  PaneArea.qml       分栏容器、bandPress / bandMove / bandRelease、applyBand
  PreviewPanel.qml   预览窗格：双后端（web / native 工具栈）
  RightSidebar.qml / VideoPreviewTool.qml / SettingsWindow.qml / ThisPcView.qml / SmoothScrollBar.qml …
web/preview/      WebView2 前端：index.html / app.js / style.css / mock.js（无构建链、无依赖）
docs/             adr/、dev-notes.md、dev-setup.md、packaging.md、notes-*.md
scripts/          env.ps1、bootstrap.ps1、package.ps1、ui.ps1、capture.ps1
packaging/        bosun.iss（Inno Setup）、app.rc.in
third_party/      webview2/x64/WebView2Loader.dll
```

---

## 5. 预览子系统（本轮改动最大的部分，务必先读 ADR 0013）

### 5.1 双后端架构

`SettingsStore` 的 `preview.backend`：**默认 `web`**，`native` 是回退。

| 后端 | 实现 | 何时用 |
|---|---|---|
| `web` | 一个 WebView2 实例渲染 `https://bosun.local/app/index.html`，工具栈全部是 HTML/CSS/JS | 默认。PDF 走 Chromium 阅读器，体验最好 |
| `native` | QML 写的工具栈（`PreviewPanel.qml` 里那套） | web 创建失败（`backendState` 以 `failed:` 开头）时自动回退；也可手动切 |

**核心决策见 `docs/adr/0013-webview2-preview-surface.md`**：单一可移动渲染面、`https://bosun.local` 虚拟主机（不是自定义 scheme）、按需创建 + 空闲销毁。ADR 里同时写了否决条件与评测数据。

### 5.2 数据通道（两条，别混用）

| 通道 | 用途 |
|---|---|
| `https://bosun.local/file/<percent-encoded 绝对路径>` | 文件字节。**必须支持 Range**（视频 seek 依赖），实测返回 `206 + Content-Range` |
| `/pdfthumb/...?page=0&w=360`、`/pdfinfo/...` | PDF 封面 PNG、页数与首页尺寸 |
| `/app/*` | 页面自身资源（从 QRC 读，前缀是 `:/qt/qml/Bosun/web/preview/`） |
| `PostWebMessageAsJson` / `WebMessageReceived` | 选择集、命令、状态回传（只传结构化小数据） |

**路径白名单是硬要求**：只有 `setAllowedRoots()` 下发的根之内才允许访问，越权 403。

### 5.3 三个已经踩过并修好的坑（再踩会浪费一整天）

1. **`put_Bounds` 的单位**：`BoundsMode` 默认是 `USE_RAW_PIXELS`，所以**必须传物理像素**（DIP × DPR）。组合 A（`USE_RASTERIZATION_SCALE` + DIP bounds）在本机 runtime 156 上"只缩放宽高、不缩放位置"，会偏左上。当前实现在 150% 下四边偏差 **0 px**。
2. **qrc 前缀**：`qt_add_qml_module(... URI Bosun ...)` 的实际前缀是 `:/qt/qml/Bosun/…`，写成 `:/qt/qml/…` 会 500 白屏。
3. **页面初始化时序**：宿主下发 selection 可能**早于**页面 `boot()`，早期版本在 boot 末尾无条件 `setSelection([])` 会把刚渲染好的选择集清空（表现为"请求了 /file/ 但显示 0 项"）。现在宿主模式一律等宿主消息，只有 `?mock=1` 才用内置数据。

### 5.4 内存

WebView2 常驻约 +300 MB（渲染进程独立），且关掉文档后 Chromium 不会及时还内存。所以做了**空闲销毁**：

- 面板可见但 5 分钟无活动 → 销毁；
- 面板不可见 / 窗口最小化 1 分钟 → 销毁；
- 销毁后下次预览需求自动重建并**重放最近一次选择集**；
- 实测进程树 RSS：预览中 1379 MB → 销毁后 831 MB（−548 MB）→ 重建 1190 MB。

> 注意：Windows 上**最小化时 `isVisible()` 仍为 true**，判断不可见必须用 `windowState() & Qt::WindowMinimized`。

### 5.5 PDF 的交互（用户明确要求）

- 默认态：**封面 + 文件名 + 大小 + 页数**，右下角「全屏预览 ⤢」；**不创建 `<embed>`**（省内存）；
- 单击封面 / 文件名 → 预览窗格内覆盖层（`position:absolute; inset:0`）里才创建 `<embed>`，交给 Chromium 阅读器；顶部工具条含文件名 / 上一份 / 下一份 / 关闭；**Esc 关闭并销毁 embed**；
- 封面渲染失败（个别 PDF 结构不严格，WinRT 报 `0x80048207`，但 Chromium 能渲染）→ 占位 + 琥珀提示「封面不可用，可点击全屏查看」，**仍允许全屏**。

---

## 6. 关键决策（ADR 索引）

| ADR | 内容 | 状态 |
|---|---|---|
| 0001 | Qt 6.8 LTS + C++20 + MinGW-w64 | 已接受 |
| 0003 | 右键菜单走 Windows 原生 IContextMenu | 已接受 |
| 0004 | 预览用 IPreviewHandler 承载原生预览 | **已被 0013 部分取代**（PDF 不再走它，Office 仍可能用） |
| 0005 | 系统 Mica backdrop + frameless 自绘标题栏 | 已接受 |
| 0006 | 工作区布局：分栏树 + 自算矩形 + 右侧工具边栏 | 已接受 |
| 0009 | 搜索强依赖 Everything，移除本地索引 | 已接受 |
| 0011 | Location 抽象：fs / thispc / recycle / search 统一为 URI | 已接受 |
| **0013** | **预览窗格改用单一可移动 WebView2 渲染面** | **已接受（当前架构）** |

---

## 7. 已知缺陷 / 未完成项（接手后按这个清单排查）

### 7.1 功能缺口

0. **`thispc:`（此电脑）导航会卡死**（2026-12-11 归档时两次复现）：`{"cmd":"navigate","target":"thispc:"}`
   发出后 15 s 无响应、进程 `Responding=False` 且 CPU 满载，此后所有探针命令超时。出在 `qml/ThisPcView.qml`
   （v0.4 M1 新增）。重写时此页要按"能承载大目录"的标准重新验证，不要照抄现状。
1. **Office 在 web 后端下没有预览**：`web/preview/app.js` 里 office 段只渲染「Office 预览暂用系统预览器」占位。native 后端才走 `IPreviewHandler`。
   → 建议：web 段检测到 office 时仍落到原生宿主（`previewHostPool` 已有多实例能力），或明确降级为"用系统程序打开"。
2. **图片工具没有缩放/平移**：只有旋转 90°、左右镜像、上下镜像、复位。滚轮缩放与拖动平移未实现。
3. **混合选择的分组是 O(n) 内存对象**：页面只实例化每组的"当前项"，但 1000 项混选时的分组数组未做压测。
4. **`__bosunTest` 状态没有接到 debug-pipe**：页面内部有 `getState() / getLayout() / getRequestCount()`，但宿主没有 `ExecuteScript` 桥把它捞出来，断言只能靠 `webCapture` 截图 + `webProbe().requests`。
   → 建议：加 `{"cmd":"webEval","script":"..."}` 或专门的 `webState` 探针。

### 7.2 未验证 / 有风险

5. **release 打包链路在 WebView2 之后没有重新跑过**：上次打包（0.3.1 时代）产出 zip 38.5 MB / setup 26.7 MB，之后新增了 WebView2 与 `WebView2Loader.dll`。`package.ps1` 的断言已包含 Loader 与 FFmpeg 后端，但**没有端到端验证过**。
6. **CI 修好后没实际跑过**：`8959d52` 把 CI 改成只手动触发，`17407e7` 补了 `qtmultimedia` 模块。下次推 tag 时才算真验证。
7. **native 后端回归覆盖不足**：web 是默认路径，native 只在失败回退时用到。
8. **PDF 封面依赖 WinRT**：结构不严格的 PDF 封面会失败（有占位兜底，但页数显示 `—`）。

### 7.3 未开始

9. **P2-B：侧栏复用同一 WebSurface**（首个目标 Git 工作区面板）。ADR 0013 里规划了，用户明确说"先不急，先把预览做好"。
10. **跨平台**：只支持 Windows x64，暂无计划。

### 7.4 发版阻塞

11. **版本号未 bump**：`CMakeLists.txt` 的 `project(Bosun VERSION 0.3.1)` 与 `src/main.cpp` 的 `setApplicationVersion` 都还是 0.3.1。用户验收后才 bump 到 0.3.2、打 tag、发版。

---

## 8. 已踩过的坑（精选，完整版在 `docs/dev-notes.md`）

| 坑 | 一句话结论 |
|---|---|
| GCC 13.1 去虚化 | `-O2/-O3` 会对手写 COM/WinRT ABI 的纯虚槽错误去虚化 → 必须给这类编译单元加 `-fno-devirtualize`（`pdf_render.cpp`、`web_surface.cpp`）。debug 永远看不到，release 必崩 |
| `IAsyncOperation` | 在 ABI 里**不继承** `IAsyncInfo`，必须单独 QI 才能轮询 `get_Status`，否则读到 `get_Completed`（永远 0） |
| VideoOutput | Qt6 既无 `source` 也不能写 `videoSink`（只读），正确接线是 `MediaPlayer { videoOutput: ... }`；静音走 `AudioOutput.muted` |
| `AcceleratorKeyPressed` | 不在 `CoreWebView2` 而在 `CoreWebView2Controller` 上；写错编译期就 CS1061 |
| 框选"纯垂直拖动没反应" | `selectRect.width == 0` 被当成"框空了"→ 列表分支要兜底成整行宽 |
| 10 万行框选卡顿 | 根因不是委托 O(N²)，而是 `PaneHost` 上两个 `var` 绑定每帧摊平 10 万行 |
| 原生子窗口 | `IPreviewHandler` 的 `WS_CHILD` 窗口不在 Qt 场景树里，滚动/裁剪/叠层都要自己同步；`shot` 抓不到它 |
| QML 子目录 | 会变成子模块，所以所有 QML 平铺在 `qml/`；新增文件必须加进 `CMakeLists.txt` 的 `QML_FILES` |
| 设置项 `padding` | `ColumnLayout` 没有 `padding` 属性，写错会让整个应用加载失败（白屏） |

---

## 9. 协作与安全规则（硬约定，来自 `AGENTS.md`）

1. **测试隔离**：任何会改文件系统的自动化只能在 `D:\Temp\Bosun-Test\` 内；启动测试实例带 `--path`。
2. **不模拟真实键鼠**：用 `--debug-pipe`；确实需要人眼的验证交给用户。
3. **不按进程名批量杀**：只按核实过的精确 PID；本机同时跑着用户的其他工具与浏览器。
4. **每轮交付留实例**：给出 PID，并说明这轮界面上能看什么。
5. **构建限流**：4 并行 + BelowNormal。
6. **提交用中文**，说清"做了什么 + 怎么验证的"；不要提交 `build/`、`.toolchain/`。
7. **GPG 签名开启**：`commit.gpgsign = true`，pinentry 弹窗需要用户输入密码——这是正常路径，不要绕过（禁止 `--no-gpg-sign`）。
8. **不擅自合并 PR / 发版**：只有用户明确表态才能合并或打 tag。
9. **敏感信息不进仓库**：内网地址、机器名、凭据放工作区 `.meta/`（见第 11 节）。

---

## 10. 下一步建议（按优先级）

1. **补 Office 在 web 后端的落地**（要么接原生宿主，要么明确"用系统程序打开"）——当前最明显的功能空洞。
2. **把 `__bosunTest` 接到 debug-pipe**，让预览断言不再依赖肉眼截图。
3. **跑一次完整的 `package.ps1`**（含 WebView2 与多媒体），确认 dist 里 `WebView2Loader.dll` 与 FFmpeg 后端齐全，记下体积。
4. **bump 到 0.3.2 并打 tag**（需用户验收后）。
5. 图片工具补缩放/平移。
6. 再考虑 P2-B（侧栏复用）。

---

## 11. 环境相关（不在仓库里）

以下内容涉及本机与内网细节，放在工作区辅助目录，**不进仓库**：

- `D:\Projects\.meta\special\verify\bosun\` —— 验证截图、WebView2 评测数据、远程探针脚本
- `D:\Projects\.meta\special\handoff\bosun\` —— 本交接文档的完整版（含内网地址、远程开发机、事故记录）

测试夹具：`D:\Temp\Bosun-Test\`（约 700 MB，含 10 万文件目录、真实 PDF、ffmpeg 生成的 mp4）
