# ADR 0013 — 预览窗格改用单一 WebView2 渲染面（取代 QML 原生工具栈渲染）

- 状态：已接受
- 日期：2026-10-29
- 关联：ADR 0004（IPreviewHandler 原生预览宿主，本 ADR 将其降级为 Office 兜底）、ADR 0001

## 背景

预览窗格当前的渲染路线是"每种格式各写一套 QML 工具"：图片用 `Image` + `transform`、视频用 Qt Multimedia、
PDF 用 WinRT `Windows.Data.Pdf` 渲染成位图、Office 用 `IPreviewHandler` 原生子窗口。这套实现踩过三类硬伤：

1. **原生子窗口不可组合**：`IPreviewHandler` 的 `WS_CHILD` 窗口不在 Qt 场景树里，滚动/裁剪/叠层都要自己同步，
   历史上出过"滚动时 PDF 绘图区不跟随"的问题，最后靠把 PDF 改成位图才绕开；
2. **每种格式都要自己实现交互**：PDF 只有一张位图（不能选文字、不能搜索、缩放要重渲染），文本没有高亮，
   Markdown/HTML 根本不能显示；
3. **每加一种能力都要再写一套 QML**：右侧边栏后续还要放 Git 工作区、diff、日志这类"复杂画面"，用 QML 做成本极高。

2026-10-29 做了一次完整的 WebView2 评测（探针程序，非本仓库代码），实测数据如下（本机 Win11 26200、
Edge WebView2 Runtime 156.0.4314.50、150% 缩放）：

| 指标 | 现有实现 | 单页 WebView2 |
|---|---|---|
| PDF 首屏（5.6 MB / 735 KB） | 600–1000 ms（位图，不可选字） | **50.8 ms / 30.3 ms**（Chromium 阅读器，矢量、可选择搜索） |
| PDF 二次打开 | 同首次 | **17.6 ms**，截图逐像素一致 |
| 视频 MP4/H.264 起播 | Qt FFmpeg，格式最全 | 242–292 ms，seek 82–83 ms |
| 视频 MKV/HEVC 起播 | 由 FFmpeg 解码 | **303–332 ms 直接可播**，seek 65.9 ms |
| 进程树 RSS（未创建 → 空白 → +PDF → 关闭后 3s） | 486.5 / 502.5 / 536.6 MB（预览本身 +16~50 MB） | 107.5 → 408.9 → 657.3 → 476.2 MB（**+300 MB 常驻，峰值 +550 MB，关闭后回收不干净**） |
| 预热额外开销 | — | 564.9 ms（`CreateAsync + Ensure` 472 ms） |
| 窗口快捷键归属 | 天然在 QML | 钩子挂在 `CoreWebView2Controller.AcceleratorKeyPressed`（不在 `CoreWebView2` 上），可拦截 |

结论：**唯一退步是内存**，其余指标全部持平或大幅提升。

## 备选方案

| 方案 | 功能 | 性能 | 内存 | 结论 |
|---|---|---|---|---|
| A. 维持 QML 原生工具栈 | 文档类能力弱（PDF 位图、无 Markdown/HTML） | PDF 慢、缩放要重渲染 | 最省 | 可作为回退，但不满足"预览要好用" |
| B. 每种格式各嵌一个 WebView2 | 同 C，但能隔离 | 尚可 | **每实例 +300 MB，不可接受** | 放弃 |
| C. **单一 WebView2 渲染面 + 自建本地页面** | 最强（PDF/Office/Markdown/HTML/代码/Git diff 全可） | 文档类显著更快，媒体持平 | +300 MB 常驻，可按需创建/销毁 | **采纳** |
| D. QtWebEngine | 同 C | 同 C | 同 C + 体积更大 | 放弃：MinGW 工具链不提供预编译 WebEngine |
| E. 全 web 重写整个应用 | 同 C | 文件列表等热路径要重做 | 同 C | 放弃：会丢掉已调优的 10 万行列表/框选性能 |

## 决策

采用 **C**：预览窗格（以及未来右侧边栏的复杂面板）共用一个 **可移动的 WebView2 渲染面**，页面由应用自建的本地资源提供。

### 1. 只有一个实例，可在宿主间移动

```
QML 外壳（标题栏 / 文件列表 / 侧栏框架）   ← 不变
        │
        ├─ WebSurface（唯一 WebView2 实例）
        │     ├─ 宿主 A：预览窗格
        │     └─ 宿主 B：右侧栏面板（Git 工作区等，后续）
        └─ 页面内路由：bosun://preview/...  vs  bosun://panel/...
```

- 新增/切换侧栏面板**不得**新建 WebView2 实例；只移动窗口矩形并切页面路由。

### 2. 数据通道

| 通道 | 用途 | 约束 |
|---|---|---|
| 虚拟主机 `https://bosun.local/file/<id>?range=...`（`WebResourceRequested` 拦截） | 文件字节、缩略图、视频流 | 必须支持 Range（视频 seek 依赖）；路径必须经宿主白名单校验 |

> **P0 修正（2026-10-29）**：原计划用自定义 scheme `bosun://`，实测未注册的 scheme 导航会被 WebView2 直接拒绝；
> 注册它需要额外实现 `ICoreWebView2EnvironmentOptions4::SetCustomSchemeRegistrations` 与 `ICoreWebView2CustomSchemeRegistration`
> 共 5–6 个私有 ABI 接口，而**「https 虚拟主机 + WebResourceRequested 拦截」实测完全等价**（Range 请求返回 `206 + Content-Range`），
> 且 https 源天然是 secure context（更接近真实浏览器行为）。故改用 `https://bosun.local/*`，不再注册自定义 scheme。
| `PostWebMessageAsJson` / `WebMessageReceived` | 选择集、文件信息、命令、状态回传 | 只传结构化小数据，不传二进制 |

### 3. 生命周期：按需创建 + 空闲销毁

- 默认**不创建** WebView2（未创建时预览侧内存 ≈ 0，实测 107.5 MB 基线）；
- 首次需要渲染时创建（预热约 340–565 ms，可接受）；
- 空闲（默认 5 分钟无预览）或内存压力时销毁并重建；
- 设置项暴露"预览后端：Web（默认）/ 原生（回退）"，出问题时用户可切回。

### 4. 分工边界（硬约束）

| 留在 QML | 搬到 web |
|---|---|
| 文件列表（10 万行虚拟化、框选、键盘导航、图标流水线） | 预览内容（PDF/图片/视频/文本/Markdown/HTML/Office） |
| 窗口外壳、标题栏、标签栏、侧栏框架 | 右侧栏复杂面板（Git 工作区、diff、日志、图表） |
| 与 Win32 强耦合的部分（拖放、右键菜单、Mica） | 富文本/表格/表单类交互 |

### 5. 键盘与焦点

- 钩子必须挂 `CoreWebView2Controller.AcceleratorKeyPressed`（`CoreWebView2` 上没有该事件，写错会编译失败）；
- 窗口级快捷键（Ctrl+F / F2 / Delete / Ctrl+A 等）在宿主侧拦截后转发，不依赖页面；

### 6. 可测性

- 页面内暴露 `window.__bosunTest`（方法集合），经 `PostWebMessageAsJson` 与 `--debug-pipe` 的探针互通；
- 所有预览相关验收断言都走这个通道，不依赖截图肉眼判断。

## 后果

- **优点**：PDF 从"能看"到"能用"（选字/搜索/缩放/链接）、Markdown/HTML/代码高亮白捡、视频无需转封装、
  右侧栏后续能力有了统一渲染平台；文档类性能提升 10×；原生子窗口不可组合的问题彻底消失。
- **代价**：常驻 +300 MB（看 PDF 峰值 +550 MB），且 Chromium 关闭文档后回收不干净 → 必须实现空闲销毁；
  冷启动 +340–565 ms（可预热）；包体增加 `WebView2Loader.dll` 与 Runtime 依赖检查。
- **代价**：MinGW 调 WebView2 需要手写 COM ABI（参照 `pdf_render.cpp` 的做法），该编译单元必须 `-fno-devirtualize`
  （GCC 13.1 MinGW 会对纯虚 ABI 接口做错误去虚化，见 65b8731）。
- **代价**：预览逻辑变成"QML + HTML/JS"两套技术，需要同时维护主题变量（通过 CSS 变量对齐配色）。
- **回退线**：若 P0 spike 在 MinGW ABI、DPI（RasterizationScale）或快捷键转发的任一项上失败，
  则保留现有 QML 工具栈实现，本 ADR 退回"已拒绝"。

## 实施阶段

| 阶段 | 内容 | 验收线 |
|---|---|---|
| P0 spike | MinGW 嵌入 WebView2 + `bosun://` 协议 + 渲染一张图与一份 PDF | 进得了我们的窗口、150% DPI 正确、快捷键可转发、应用内 RSS 有实测数字 |
| P1 预览迁移 | 工具栈（信息/图片/视频/文本/PDF/Office）全部在页面内实现 | 现有六条预览需求全部复现，PDF 首屏 < 100 ms |
| P2 侧栏平台 | 同一实例服务右侧栏面板（首个目标：Git 工作区） | 内存不随面板增加而叠加 |

评测原始数据（探针工程已删除）：`.meta/special/verify/bosun/webview2-eval/`（不在仓库内）。