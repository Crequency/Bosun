# M4：预览数据通道、选择集与空闲销毁

- 日期：2026-12-12
- 环境：Windows 11 10.0.26200；WebView2 Runtime 159.0.4402.55；DPI 144（150%）；
  GPUI 0.3.0；webview2-com 0.38.2（windows 0.61）；debug 构建
- 前置：`docs/notes-rust-m4-spike.md`（合成/几何/销毁三条路已验证，本次**不推翻**）
- 前端：`web/preview/`（1009 行）**一行未改**。宿主按页面既有协议供数据

## 交付清单

| 文件 | 内容 |
|---|---|
| `crates/bosun-preview/src/route.rs`（新） | 虚拟主机的纯逻辑：URL 解码 / Range 解析 / 路径白名单 / MIME / kind |
| `crates/bosun-preview/src/pdf.rs`（新） | WinRT `Windows.Data.Pdf`：页数、首页尺寸、封面 PNG（MTA 工作线程 + 超时） |
| `crates/bosun-preview/src/webview.rs` | 路由实现（`/app/*`、`/file/*` + Range、`/pdfthumb`、`/pdfinfo`）、白名单、选择集下发、页面命令队列、快捷键拦截转发、请求留痕 |
| `crates/bosun-win/src/host_window.rs` | `is_minimized`（`IsIconic`；GPUI 的 is_visible 在最小化时仍为 true） |
| `crates/bosun-win/src/clipboard.rs` | `set_text` / `read_text`（CF_UNICODETEXT，copyPath 用） |
| `crates/bosun-win/src/shell_open.rs`（新） | `open`（ShellExecuteW）/ `reveal`（explorer /select,） |
| `crates/bosun-ui/src/root.rs` | 选择集快照与签名、白名单来源、空闲销毁状态机、选择集重放、页面命令执行、探针扩展 |
| `crates/bosun-app/src/bridge.rs` | `webSelection` / `webEval` / `pdfThumbProbe` / `webCommand` / `webIdle idle|forward` |
| `crates/bosun-app/src/selftest.rs` | 新增 3 条：白名单判定、Range 解析、PDF/文件请求解析 |
| `crates/bosun-preview/Cargo.toml`、`crates/bosun-app/Cargo.toml` | WinRT 特性（`Data_Pdf`/`Storage`/`Storage_Streams`/`Foundation*`）；self-test 直接依赖 preview 的纯逻辑 |

截图（不在仓库内，`D:\Temp\Bosun-Test\m4f-*.png`）：

| 文件 | 证明什么 |
|---|---|
| `m4f-01-pdf-cover.png` | PDF：文件信息段 + 真实封面（WinRT 渲染） |
| `m4f-02-image.png` | 图片：/file/ 200 → naturalWidth=256 |
| `m4f-03-video.png` | 视频：解码出画面（readyState=4，播放中 currentTime≈1.59s） |
| `m4f-04-mixed.png` | 多选 PDF+图片+MP4：页面按 kind 分组堆叠（info/图片/视频/PDF） |
| `m4f-05-403.png` | 越权：C:\Windows\win.ini 的 /file/ 被 403，图片显示为断图 |
| `m4f-06-rebuilt.png` | 销毁重建后选择集自动重放（封面与信息段都在） |
| `m4f-07-window.png` / `m4f-08-window-preview.png` | WGC 抓主窗口：预览面是真实子窗口、叠在右栏里 |
| `m4f-verify.log` | 上面每一步的探针原始回包（含 206/416/403 的逐条请求） |

## A. 虚拟主机路由

`AddWebResourceRequestedFilter("https://bosun.local/*")` 之后按 **path** 分派
（`Request.Uri` 是绝对地址，必须先 strip 主机名——spike 踩坑 4）：

| 路径 | 行为 |
|---|---|
| `/app/index.html`（/、/app/、/index.html 同） | include_str! 的 index.html |
| `/app/app.js` `/app/style.css` `/app/mock.js` | 同名嵌入资源 |
| `/file/<percent-encoded 绝对路径>` | 文件字节；支持 Range |
| `/pdfthumb/<路径>?page=0&w=360` | 首页封面 PNG（WinRT） |
| `/pdfinfo/<路径>` | {"ok":true,"pages":6,"pageWidth":794.72,"pageHeight":1124} |
| 其余 | 404（/favicon.ico 也走这条，页面没有 icon） |

### Path → 磁盘的唯一入口是白名单

`route::path_allowed` 先做**纯词法**清洗（拒绝 `..`/`.` 组件、NUL、非法转义），
再做"根 + 分隔符"边界的前缀比较（大小写不敏感，Windows 语义；`D:\Temp\a` 不会匹配
`D:\Temp\ab`，盘符根 `D:\` 单独处理）。白名单来源：

1. 当前活动窗格的 `location`（`fs:` 才算）；
2. 左侧栏固定项：快速访问六个标准目录 + 用户 pin 的目录（`nav_tree.pinned()`）。

**没有**"同盘符兜底"、"按扩展名放宽"这类东西——那是把 ADR 0013 的安全边界拆掉。
越权返回 `403 path is outside the allowed roots`，并计入 `deniedCount`。

### Range

`route::parse_range` 是 RFC 7233 的单区间子集：`bytes=a-b` / `bytes=a-` / `bytes=-n`。
多区间（逗号）按"整份 200"处理（视频 seek 只发单区间，多区间实现成本远高于收益）。
`start >= size` → 416 + `Content-Range: bytes */size`；`end` 越界收敛到 `size-1`。
响应一律带 `Accept-Ranges: bytes`；206 额外带 `Content-Range` 与 `Content-Length`；
`/file` 的 HEAD 只回头（Chromium 对媒体元素会先 HEAD 探长度）。

实测（m4f-verify.log）：

```text
206  e-clip.mp4  Range: bytes=0-      → 369130 B（整份）
206  e-clip.mp4  Range: bytes=360448- → 8682 B
206  e-clip.mp4  Range: bytes=100-199 → Content-Range: bytes 100-199/369130, Accept-Ranges: bytes, 100 B
416  e-clip.mp4  Range: bytes=99999999- → Content-Range: bytes */369130
```

### PDF：WinRT + MTA 工作线程

为什么用 `Windows.Data.Pdf`：页数/首页尺寸/封面位图与 Edge 的 Chromium 阅读器同源，
不用额外背一个 PDF 解析器与字体依赖。

线程模型：所有 WinRT 调用都在 `pdf::run_mta` 新起的 **MTA** 线程上做，带 5s 超时。
原因：`IAsyncOperation::get()` 会阻塞等待；在 WebView2 的 STA 线程上等一个可能回到
同一消息泵的完成回调就是死锁（同 spike 踩坑 3）。MTA 线程不需要泵消息。

踩坑（新）：**不要显式设 `PdfPageRenderOptions.BitmapEncoderId`**。
本机把 `PngEncoderId` 写进去，`RenderWithOptionsToStreamAsync` 会以 E_FAIL（"未指定的错误"）失败；
不设置时默认编码器就是 PNG（输出以 `89 50 4E 47` 开头，`pdf::png_dimensions` 会校验 IHDR）。
所以这里靠"默认 PNG + 校验 IHDR"，不靠 GUID。

封面在 WebView 线程上**同步**渲染（首次 ~31ms，360KB/6 页 PDF），结果按
`(路径, 页, 宽)` 缓存在内存里（最多 24 张）。首次失败返回 404，页面侧已有占位兜底。

注意：`DestinationWidth` 是 DIP，系统 DPI 150% 下 `w=360` 得到 540×764 的 PNG。
页面 CSS 会把封面缩回卡片尺寸，视觉上无影响；探针里读到 540 属于预期。

### 路径规范化（WinRT 只认反斜杠）

实测同一份 PDF 的三种写法：

| 写法 | WinRT `StorageFile` |
|---|---|
| `D:\Temp\...\a.pdf` | OK |
| `D:/Temp/.../a.pdf`（正斜杠） | **E_INVALIDARG**，报错文本是"指定的路径…过长"（误导性极强） |
| `\\?\D:\Temp\...\a.pdf`（verbatim） | **同样失败** |

所以 `pdf::winrt_path` 只做两件事：**正斜杠 → 反斜杠**、**剥掉 `\\?\` / `\\?\UNC\` / `\\.\` 前缀**
（UNC 形式转回 `\\server\share`）。`/pdfthumb`、`/pdfinfo` 与 `pdfThumbProbe` 都走这一个入口，
探针传正斜杠、反斜杠、verbatim 三种写法都能出封面（实测 104 / 36 / 25ms）。

自检第 60 条（编号 59）就是这件事：现场生成一份最小 PDF（xref 偏移现算），
用两种写法各渲染一次，断言尺寸一致、页数为 1——不依赖本机任何夹具。

## B. 选择集与命令

### 协议以页面为准

`web/preview/app.js` 只认 `{"type":"selection","items":[…]}`（`data.items`）。
所以宿主发的消息是：

```json
{"type":"selection","items":[{"path":"…","name":"…","size":360587,"kind":"pdf"}],
 "paths":["…"],"index":0,"kind":"pdf"}
```

`items` 给页面渲染，`paths/index/kind` 给探针与日志。`index` 是"当前行在该 kind
分组里的位置"；页面内的翻页（‹ ›）只改它自己的 `state.indexes`，**不动选中集**（Qt 设计意图 #4）。

### 签名与重放

UI 线程每帧只算一个**便宜签名**（项数 + 当前行 + 选中字节数 + 前 32 条路径/大小），
变了才重建完整的 items 并 bump `preview_revision`；宿主只在 `pushedRevision != revision` 时下发。
所以"选中 10 万项"不会每帧把整张表序列化进 PostWebMessage。

页面 `boot()` 会 post `{"type":"ready"}`；宿主收到后置 `replay_pending`，
在下一轮消息泵里把 `selection_json` 原样重放。**重建/重载/导航完成都走这条**，
所以销毁重建后选择集自动回来（实测探针 `selectionRevision == pushedRevision`，页面 `total=1`、`tools=["info","pdf"]`）。

为什么不在事件回调里直接 Post：回调里重入 `PostWebMessage` 在 spike 阶段偶发卡住；
放到消息泵这一轮里做，时序稳定且 `hostPostCount` 只有一处写。

### 页面 → 宿主的命令

页面 `postMessage({type:"webCommand",command:"copyPath"|"open"|"reveal",paths:[…]})`：
WebView 线程只把命令塞进共享队列，**UI 线程**下一帧取走执行（剪贴板/Shell 都是 UI 线程的活）：

- `copyPath`：`clipboard::set_text`（路径按行拼接）写完回读；
- `open` / `reveal`：`ShellExecuteW` / `explorer /select,`。

当前前端 `app.js` **没有**发 `webCommand` 的代码（它只有 `ready`），
所以这条链路是宿主侧先接好，等前端加按钮；探针 `{"cmd":"webCommand"}` 走同一个 `web_command`。

### 快捷键

页面有焦点时 `WM_KEYDOWN` 只发给 WebView2 子窗口，主窗的 `on_key_down` 收不到。
实现：`AcceleratorKeyPressed` 识别 `Ctrl + {B,J,P,T,W,F,N,=,-,0,Tab,,}`（主窗真的绑定过的组合），
把键记进共享队列并 `SetHandled(true)`（否则 Ctrl+F 会同时触发 Chromium 的页内查找）；
UI 线程下一帧：`SetFocus(顶层 HWND)` → `focus_active_list` → 走 `handle_shortcut_keys` 同一条逻辑。
其余组合（如 Ctrl+C）仍然归页面。

`Esc` 保持 spike 的实现：`escCount++` → UI 线程回焦列表。实测 Esc 之后
`selection` 仍在（"确保选择集还在"）。

## C. 空闲销毁

| 条件 | 阈值 | 动作 |
|---|---|---|
| 右栏收起 / 切到别的工具 | 立即 | 销毁（下一帧面板需要时重建） |
| 面板可见但无活动 | 5 分钟 | 销毁，reason=`visible-idle` |
| 面板不可见（被覆盖层压住） | 1 分钟 | 销毁，reason=`hidden` |
| 窗口最小化 | 1 分钟 | 销毁，reason=`minimized` |

- "活动"只认**页面真的收发过东西**（消息数 / 按键数变化）和**选择集变化**，不认 render 帧数——
  否则面板一直在重绘就永远不会空闲销毁。
- 最小化判据是 `IsIconic(顶层 HWND)`（`bosun_win::host_window::is_minimized`）。
  GPUI 的 `Window::is_visible()` 在最小化时仍可能是 true，不能用。
- 销毁后置 `preview_await_activity` **挂起自动重建**，直到出现新的预览需求：
  选择集变化 / 面板重新可见 / 探针 `webIdle rebuild`。重建的第一帧把最近一次选择集重放。
- 销毁/重建都写 `output`（下栏"输出"能看到"预览面空闲销毁：visible-idle（空闲 301s，44ms）"）。

## D. 探针

`{"cmd":"webProbe"}` 在 spike 的字段之上补（需求点名的那几个在最外层）：

```json
{"ready":true,"pageUrl":"https://bosun.local/app/index.html",
 "requests":[{"path":"…","status":200,"bytes":27956,"range":""}],
 "allowedRoots":["…"],"deniedCount":0,
 "selection":{"paths":["…"],"index":0,"kind":"pdf","count":1},
 "idleMs":1836,"lastIdleDestroy":{"reason":"visible-idle","agoMs":0},
 "awaitActivity":false,"selectionRevision":7,"pushedRevision":7,
 "forwardedCount":1,"escCount":0,"msgCount":8,"hostPostCount":4,"createMs":104}
```

其它：

- `{"cmd":"webSelection","paths":[…],"index":0,"kind":"image"}`：直接下发选择集（`kind` 可强制，
  用来让页面去请求一个越权路径）；
- `{"cmd":"webEval","script":"…"}`：在预览页里 `ExecuteScript` 并回读（不是键鼠注入），
  用来断言封面/视频/HTTP 状态；
- `{"cmd":"pdfThumbProbe","path":"…"}`：封面尺寸/页数/耗时，不依赖预览面是否挂载；
- `{"cmd":"webIdle","action":"idle"}`：把空闲计时往前拨，让**真实判定**立刻成立；
- `{"cmd":"webIdle","action":"forward","key":"f","modifier":"ctrl"}`：把一条"页面里的主窗快捷键"
  塞进 AcceleratorKeyPressed 拦下后的同一条队列；
- `{"cmd":"webCapture","path":"…"}`：WebView2 `CapturePreview`（页面自己的画面）。

## 实测

1. `.\scripts\rust-build.ps1 -SelfTest` 与 `bosun.exe --self-test` 都 **exit 0**；
   汇总 `59 passed / 1 skipped / 0 failed of 60`，末行 `SELF-TEST: ALL PASSED (1 skipped)`。
   第 35 条（`clipboard: CF_HDROP + Preferred DropEffect 往返`）在本机是 **SKIP**，
   原文：`环境占用: Win32 0x80070005，可能被远控/剪贴板管理器持有`。

   **自检分层语义**（见 `selftest.rs` 的 `check` / `skip`）：
   - 打不开剪贴板 = 外部环境占用 → `SKIP`，不计失败、不改退出码，但必须打印 Win32 错误码；
   - 打得开但往返内容不对 → `FAIL`（那才是我们的 bug）；
   - 往返中途被抢占（第二次探测也打不开）→ `SKIP`，理由写明"中途被抢占"，仍带错误码与细节。
   实测证据链：与 Bosun 无关的新 pwsh（MTA / `-Sta` 都试过、所有 bosun 实例都关掉之后）
   调用 `OpenClipboard(NULL)` 同样返回 `0x80070005`；`GetClipboardOwner()==0`、
   `GetOpenClipboardWindow()==0`（占用者没有窗口，典型形态就是 `OpenClipboard(NULL)` 之后没关）；
   `Set-Clipboard x; Get-Clipboard` 读回空串 → **写也失败**（所以"Get-Clipboard 正常、len=0"
   不能证明剪贴板可用）。进程令牌未受限、窗口站/桌面为 `WinSta0\Default`、session 1，
   不是沙箱或桌面隔离。最可能的原因是本机常驻的远控软件（RustDesk / ToDesk 的剪贴板同步
   会长期持有 `OpenClipboard`）；那属于用户环境，不归本任务处置。
   同一原因也让 `copyPath` 在本机无法完成写入验证，代码路径是"写 CF_UNICODETEXT 再回读"。
   机器上另有 2026-12-11 遗留的 `bosun.exe --self-test` 进程（PID 56360 / 87868，`taskkill` 报"没有正在运行的实例"），
   真僵尸、只能重启回收；**未做任何处置**。
2. PDF：`/pdfthumb` 200 / 27956 B，封面 `naturalWidth=540`、`pdfThumbProbe` 31ms；
   `/pdfinfo` 200 `{"pages":6,"pageWidth":794.72,"pageHeight":1124}`。
3. 图片：`/file/` 200 / 14445 B，`naturalWidth=256`。
4. 视频：`e-clip.mp4` 首轮 `206 Range bytes=0-`，之后 `bytes=360448-`；
   `readyState=4, duration=2.8, muted play() → currentTime≈1.59s, paused=false, error=null`。
5. 混选：`tools=["info","image","video","pdf"]`，3 项 / 727 KB / 3 种类型（`m4f-04-mixed.png`）。
6. 越权：`C:\Windows\win.ini` → 403 + `deniedCount=1`；同步 XHR 回读
   `{"status":403,"body":"path is outside the allowed roots"}`。
7. 空闲销毁：`webIdle destroy` 52–54ms（`teardown.stage=coUninitialized`）；
   `rebuild` `createMs=79–121`，选择集自动重放（`selectionRevision == pushedRevision`，页面 `total=1`）；`webIdle idle` →
   `destroyed=true, lastIdleDestroy.reason="visible-idle", idleMs=301051`；
   最小化后再 `idle` → `reason="minimized"`，恢复后 `offForMs=null`。
8. 快捷键转发：`webIdle forward key=f ctrl` → `filterFocused=true, focusIsWebview=false`，
   `forwardedCount=1`，选中集不变；`key=b` → 左栏收起。

## 妥协与已知限制

1. **selection 里不带 `pages`**：页面 `setSelection` 的"相同集合"判定只比 `path/name/size`，
   后补的 `pages` 不会触发重渲染；而在 render 里同步读页数会卡住 UI（选一个大 PDF 就是一帧 100ms+）。
   所以 PDF 卡片显示 `352 KB · —`。页数由 `/pdfinfo` 提供（已实现、已缓存），
   等前端愿意改一行（把 `pages` 纳入相等判定）再接。
2. **封面在 WebView 线程上同步渲染**：首次约 31ms（这个 PDF），大文件/首帧更慢时会短暂卡住页面的
   其它资源回调。没上 `GetDeferral`（webview2-com 0.38.2 没封装，跨线程 `SetResponse` 的
   线程约束也没验证）——缓存 + 404 兜底是当前性价比最高的做法。
3. **加速键白名单是硬编码的**：新增主窗快捷键要同步改 `is_main_window_shortcut`。
   没做成"从 root 的快捷键表推导"，因为那需要跨 crate 的静态表，收益不抵耦合。
4. **真实按键路径没有自动化**（全局规则禁止合成键鼠）：`AcceleratorKeyPressed → VK 映射 → GetKeyState`
   这一段只能人工按一次 Ctrl+F 验证；队列消费之后的链路已用同一共享状态测到。
5. **PDF 缓存只在内存**、随 controller 一起销毁；重建后第一张封面要重新渲染（31ms 量级，可接受）。
6. `/pdfthumb` 的宽度是 DIP（见上文），不是物理像素；页面 CSS 负责缩放。
7. **超过 MAX_PATH 的路径**：WinRT 只接受不带 verbatim 前缀的路径，而 std 的 fs 也不自动加 `\\?\`，
   所以 >260 字符的文件在预览里表现为 404 / 封面不可用（文件列表本身不受影响）。
8. `web/preview/mock.js` 仍然按嵌入资源供着：页面 `?mock=1` 自测路径不能因为宿主而断掉。

## 手工验收（需要用户按一下）

1. 选中 `preview-media/a-problem.pdf`，在右栏点"全屏预览 ⤢"：应打开页内全屏 PDF（Chromium 阅读器），
   Esc 关闭。
2. 点右栏页面内部（比如视频控件），按 Ctrl+F：文件列表的过滤框应获得焦点（列表出现过滤输入框），
   页面不应弹出自己的查找条。
3. 点页面内部后按 Esc：焦点回到文件列表，方向键可继续选行；右栏选择集不变。
