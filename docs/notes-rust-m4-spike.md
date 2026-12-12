# M4 spike：WebView2 叠在 GPUI 的 D3D11/DComp 表面上

- 日期：2026-12-12
- 环境：Windows 11 专业版 10.0.26200；WebView2 Runtime 159.0.4402.55；屏幕缩放 150%
  （DPI 144）；GPUI 0.3.0；webview2-com 0.38.2（windows 0.61）；调试构建
  §TICK§target\debug\bosun.exe§TICK§
- 关联：ADR 0013（WebView2 单一渲染面）、gpui issue #14（外部渲染内容合成）
- 任务边界：**只验证可行性**，不做完整预览；前端 §TICK§web/preview/§TICK§ 原样复用

## 结论：可行，不需要退路

右侧栏的预览面用**真实子 HWND**（§TICK§CreateWindowExW(WS_CHILD)§TICK§）承载
§TICK§CreateCoreWebView2Controller§TICK§，叠在 GPUI 的
§TICK§WS_EX_NOREDIRECTIONBITMAP + CreateSwapChainForComposition§TICK§ 顶层窗口上，
**实际渲染成功、能被 WGC 抓到、几何逐像素跟随、销毁后进程与句柄回落干净**：

- 主窗口截图（WGC，包含子窗口内容）里右侧栏显示的就是 §TICK§https://bosun.local/app/index.html§TICK§ 的
  真实页面；WebView2 自己的 §TICK§CapturePreview§TICK§ 也抓到同一画面
  （450×1047 / 480×1047 物理像素）。
- 窗口宽度 1280→1600、右栏内容宽 240/300/600 DIP 时，
  §TICK§controller.Bounds == uiRect == expectedRect§TICK§（**物理像素**，§TICK§BoundsMode = USE_RAW_PIXELS§TICK§）。
- 销毁 controller 后 §TICK§msedgewebview2§TICK§ 子进程 6 → 0、进程句柄 913 → 881；
  重建 397ms 内就绪（§TICK§createMs§TICK§），句柄回到 917、子进程回到 6。

但有 **三条硬约束**（不是可选项，完整实现必须照做）：

1. **GPUI 的 DComp 内容永远盖不住子窗口**：命令面板/设置窗口/toast 这类 GPUI 覆盖层
   一旦与预览区重叠，就会被 WebView2 咬掉。必须在覆盖层出现时把预览面
   §TICK§ShowWindow(SW_HIDE) + SetIsVisible(false)§TICK§，关闭后再显示（本 spike 已实现）。
2. **销毁 WebView2 不能按常规写法**：§TICK§ICoreWebView2Controller::Close()§TICK§ 与
   §TICK§DestroyWindow(容器)§TICK§ 在“消息循环即将退出”的线程上都会**同步阻塞 > 6s**。
   正确做法是只释放 COM（controller 会连带销毁它自己的子窗口），容器窗口交给线程退出时
   由系统回收（见「踩坑 2」）。按这个写法销毁 51–70ms 完成。
3. **UI 线程不能为 WebView2 泵消息**：所有等待（CreateEnvironment / ExecuteScript /
   CapturePreview）都在 GPUI render 所在线程里泵消息会重入 GPUI 的 RefCell。
   WebView2 必须放在独立 STA 线程 + 自己的消息循环里（本 spike 的线程模型）。

## 交付物

| 文件 | 内容 |
|---|---|
| §TICK§crates/bosun-preview/src/webview.rs§TICK§ | WebView2 宿主：独立 STA 线程、容器子窗口、虚拟主机、握手、几何同步、销毁/重建、探针 |
| §TICK§crates/bosun-preview/src/lib.rs§TICK§ | 注册 §TICK§webview§TICK§ 模块 |
| §TICK§crates/bosun-win/src/host_window.rs§TICK§ | GPUI 窗口 → HWND 的唯一转换点；Esc 回焦用的 §TICK§focus_window§TICK§ |
| §TICK§crates/bosun-ui/src/root.rs§TICK§ | 右栏预览面的几何计算、每帧 §TICK§sync_preview§TICK§、§TICK§probe_web/web_capture/web_idle§TICK§ |
| §TICK§crates/bosun-ui/src/shell.rs§TICK§ | 右侧栏占位换成预览承载区（底色 + 提示，WebView2 盖上之前的兜底） |
| §TICK§crates/bosun-app/src/bridge.rs§TICK§ | 探针命令 §TICK§webProbe / webCapture / webIdle§TICK§ |
| §TICK§Cargo.toml§TICK§、各 crate 的 §TICK§Cargo.toml§TICK§ | webview2-com 0.38.2（windows 0.61）、raw-window-handle |
| §TICK§docs/notes-rust-m4-spike.md§TICK§ | 本文 |

截图（不在仓库内）：§TICK§D:\Temp\Bosun-Test\m4-*.png§TICK§

| 文件 | 证明什么 |
|---|---|
| §TICK§m4-10-sidebar.png§TICK§ | 页面在右侧栏里，主窗口 WGC 截图（含子窗口） |
| §TICK§m4-10-page.png§TICK§ | WebView2 自己 CapturePreview 的同一画面 |
| §TICK§m4-11-resize-wide.png§TICK§ | 窗口 1600×1000 后预览跟随 |
| §TICK§m4-12-narrow-240.png§TICK§ / §TICK§m4-13-wide-600.png§TICK§ | 右栏 240 / 600 DIP |
| §TICK§m4-08-settings-overlay.png§TICK§ | 设置覆盖层打开时预览被隐藏，覆盖层完整 |
| §TICK§m4-14-destroyed.png§TICK§ | destroy 后右栏回到 GPUI 占位，无黑块/残影 |
| §TICK§m4-15-rebuilt.png§TICK§ / §TICK§m4-15-page.png§TICK§ | rebuild 后页面重新出现 |
| §TICK§m4-03-scrolled.png§TICK§ | 列表滚动 + 选行时预览不被遮挡、不露白 |

## 一、子窗口能否叠上去：能

承载结构：

§TICK§§TICK§text
GPUI 顶层 HWND（WS_POPUP + NOREDIRECTIONBITMAP，内容走 DirectComposition）
  └─ BosunWebView2Host（CreateWindowExW，WS_CHILD|WS_CLIPCHILDREN，本模块）
       └─ Chrome_WidgetWin_0 / Chrome_WidgetWin_1（WebView2 自建）
§TICK§§TICK§

实测（§TICK§{"cmd":"webProbe"}§TICK§，1.5 倍屏）：

§TICK§§TICK§json
{"ready":true,"childClass":"Chrome_WidgetWin_0","pageUrl":"https://bosun.local/app/index.html",
 "navCompleted":true,"navSuccess":true,"createMs":368,
 "boundsModeName":"useRawPixels","controllerBounds":{"width":450,"height":1047},
 "containerRect":{"left":3016,"top":553,"right":3466,"bottom":1600},
 "hostClient":{"width":1280,"height":800},"dpi":144,"rasterizationScale":1.5}
§TICK§§TICK§

- 子窗口在 DComp 内容之上：WGC 抓主窗口时右侧栏显示的是页面本身
  （§TICK§m4-10-sidebar.png§TICK§），证明 **gpui issue #14 描述的“外部渲染内容合成”在
  Windows 上可以用子 HWND 绕开**，不需要 GPUI 提供 visual 挂载点。
- 创建耗时（CreateEnvironment + CreateController + Navigate 首次完成）：
  176 / 318 / 323 / 342 / 368 / 397 / 510 / 832 / 928ms，多数 300–500ms。
- 冷启动到画面出现 ≈ 0.4–1.0s；页面自身资源（4 个文件）由虚拟主机内存返回，
  首次 §TICK§CapturePreview§TICK§ 在页面就绪后 35–45ms。

## 二、几何跟随：逐帧同一份真值，物理像素

几何来源与 render 完全同源（§TICK§root.rs::preview_geometry§TICK§）：
§TICK§x = 窗宽 − 36(rail) − 右栏内容宽§TICK§、§TICK§y = 标题栏 48 + 右栏 header 28§TICK§、
高 = 内容高 − header；然后乘 §TICK§window.scale_factor()§TICK§ 取整成物理像素。

§TICK§BoundsMode§TICK§ 的语义（旧 Qt 实现踩过）：默认是
§TICK§COREWEBVIEW2_BOUNDS_MODE_USE_RASTERIZATION_SCALE§TICK§，此时传入的 450 会被
再乘一次 1.5 → 675；必须显式
§TICK§SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS)§TICK§ 再传物理像素。

实测（§TICK§m4-metrics.txt§TICK§ 同样内容；DPI 144、raster 1.5）：

| 场景 | UI 期望 rect（物理 px） | controller.Bounds | 容器屏幕 rect 宽 | 结论 |
|---|---|---|---|---|
| 1280×800，右栏 300 DIP | 450×1047 @ (1416,114) | 0,0,450,1047 | 450 | 一致 |
| resize 1600×1000 | 450×1347 @ (1896,114) | 0,0,450,1347 | 450 | 一致 |
| 右栏 240 DIP | 360×1347 @ (1986,114) | 0,0,360,1347 | 360 | 一致 |
| 右栏 600 DIP | 900×1347 @ (1446,114) | 0,0,900,1347 | 900 | 一致 |
| destroy→rebuild（右栏 320） | 480×1047 @ (1386,114) | 0,0,480,1047 | 480 | 一致 |

- 窗口移动不需要每帧同步：子窗口跟着父窗口走；只有“父窗口客户区内的位置/尺寸”
  变了才发 §TICK§SetRect§TICK§（render 里比较后去重，拖动分隔条不会刷爆消息）。
- 容器 §TICK§GetClientRect§TICK§ == §TICK§GetWindowRect§TICK§ 尺寸（无边框无标题），
  所以 §TICK§controller.Bounds§TICK§ 直接用容器客户区坐标 0,0,w,h。

## 三、裁剪与 z 序：不遮挡、不露白、不闪烁

- 列表滚到第 25 行并选中一行（§TICK§scroll§TICK§ + §TICK§select§TICK§）后截图
  §TICK§m4-03-scrolled.png§TICK§：右栏预览完整，行悬停/选中色正常，没有“预览压住列表”
  或“列表盖住预览”的错位。
- 滚动/选行不重建 WebView2、不重设 bounds（探针 §TICK§msgCount§TICK§、§TICK§createMs§TICK§ 不变），
  不存在“每次选中闪一下”。
- **覆盖层**：命令面板 / 设置窗口是 GPUI 的 DComp 内容，**画不到子窗口上面**。
  实测打开设置后若不隐藏，预览会把设置面板右下角咬掉一块。当前实现：
  §TICK§coveredByOverlay§TICK§ 时 §TICK§SetIsVisible(false)+SW_HIDE§TICK§，关闭后恢复，
  见 §TICK§m4-08-settings-overlay.png§TICK§（设置窗口完整，右栏露出 GPUI 占位）。
- **acrylic 共存**：WebView2 默认白底，在暗色亚克力外壳里首帧会闪白块；
  已用 §TICK§SetDefaultBackgroundColor(0xFF1E1E1E)§TICK§ 压掉。窗口整体是 acrylic 时，
  预览区是 WebView2 自己的不透明表面（Chromium 页面底色），这是预期行为，
  不会透出桌面、也没有黑块。
- 已知边界：GPUI 的 toast 浮层如果与预览区重叠，同样会被子窗口盖住。当前 toast 在
  状态栏上方，预览区止于状态栏上方，**本机实测不重叠**；完整实现若把 toast 做进右栏，
  需要走同一条“隐藏预览”逻辑。

## 四、焦点与键盘

- 页面内确实有可编辑元素：启动脚本在页面里创建 §TICK§#__bosunProbeInput§TICK§ 并 focus。
  §TICK§webProbe focus=true§TICK§ 返回
  §TICK§activeElement=__bosunProbeInput§TICK§、§TICK§value=bosun-typed§TICK§、
  §TICK§title=Bosun 预览§TICK§、§TICK§htmlLen=957§TICK§ —— 页面 DOM、CSS、JS 全部跑通。
- §TICK§controller.MoveFocus(PROGRAMMATIC)§TICK§ 后，WebView2 线程读 §TICK§GetFocus()§TICK§：
  §TICK§focusIsWebview=true, focusClass="Chrome_WidgetWin_1"§TICK§；之前是
  §TICK§"Zed::Window"§TICK§（GPUI 顶层）。说明焦点能进页面。
- **Esc 回列表的宿主侧链路**：§TICK§AcceleratorKeyPressed§TICK§ 里识别 VK_ESCAPE →
  共享状态 §TICK§escCount++§TICK§ → GPUI 下一帧 §TICK§SetFocus(顶层 HWND)§TICK§ +
  §TICK§focus_active_list()§TICK§。实测 §TICK§webIdle action="esc"§TICK§ 触发后
  §TICK§focusIsWebview=false, focusClass="Zed::Window", escCount=1§TICK§。
  注意这是**测试钩子**（直接走同一段共享状态），不是合成键鼠。
- **主窗口快捷键不会吞页面按键**：WebView2 子窗口持有系统焦点时，
  §TICK§WM_KEYDOWN§TICK§ 只会发给子窗口，GPUI 的 §TICK§on_key_down§TICK§ 收不到；
  需要转发的快捷键必须挂 §TICK§AcceleratorKeyPressed§TICK§（ADR 0013 §5），
  这一点在架构上已确认，但**没有做真实按键注入验证**（见「手工验收」）。
- 限制：§TICK§MoveFocus§TICK§ 在窗口不是前台时可能失败（Windows 前台锁）。
  spike 首次探针时 §TICK§focusIsWebview=false§TICK§，切到前台后再探为 true。

## 五、虚拟主机：https://bosun.local + 握手

- §TICK§AddWebResourceRequestedFilter("https://bosun.local/*", ALL)§TICK§ +
  §TICK§CreateWebResourceResponse(IStream, status, reason, headers)§TICK§，
  内容是 §TICK§include_str!§TICK§ 进来的 §TICK§web/preview/{index.html,app.js,style.css,mock.js}§TICK§。
- 实测资源日志（§TICK§webProbe.resourceLog§TICK§）：

§TICK§§TICK§text
200 /app/index.html
200 /app/style.css
200 /app/mock.js
200 /app/app.js
404 /favicon.ico        ← 预期（页面没放 icon，返回 404 而不是回退到网络）
§TICK§§TICK§

- 导航：§TICK§navSuccess=true§TICK§、§TICK§pageUrl=https://bosun.local/app/index.html§TICK§、
  §TICK§title=Bosun 预览§TICK§。
- 握手双向：
  - 页面 → 宿主：§TICK§chrome.webview.postMessage({type:"pageReady"...})§TICK§，
    §TICK§msgCount=6§TICK§（scriptStart / domReady / focusProbe / pageReady / hostMessageReceived / …）；
  - 宿主 → 页面：§TICK§PostWebMessageAsJson({"type":"hostReady"})§TICK§，
    §TICK§hostPostCount=1§TICK§，页面回显 §TICK§hostMessageReceived§TICK§（§TICK§lastMsg§TICK§ 可见）。
- 安全边界：路由表是**显式白名单**（只有 /app/ 四个文件），其余一律 404；
  URL 不参与磁盘路径拼接。
- Range：本 spike 没做（没有媒体流），完整预览必须补（视频 seek 依赖 206 + Content-Range）。

## 六、销毁与重建：干净

| 动作 | 实测 |
|---|---|
| §TICK§webIdle destroy§TICK§ | 51–100ms 完成，§TICK§teardown.stage = coUninitialized§TICK§ |
| destroy 前/后进程句柄 | 913 → 881（回收 32 个） |
| destroy 前/后 §TICK§msedgewebview2§TICK§（按 §TICK§--user-data-dir=D:\Temp\Bosun-Test\webview2§TICK§ 过滤） | 6 → 0 |
| §TICK§webIdle rebuild§TICK§ | §TICK§createMs§TICK§ 397ms，页面 §TICK§pageReady§TICK§ ≈ 1–2.4s（轮询粒度 400ms） |
| rebuild 后 | 句柄 917，子进程 6，URL/消息计数恢复 |
| 面板收起（右键预览图标） | 探针返回 §TICK§"reason":"preview surface is not mounted"§TICK§，controller 已销毁 |
| 面板重新展开 | 自动重建，§TICK§createMs=928§TICK§ |

- 收起即销毁（不是隐藏）：验收项要求“面板隐藏/展开时销毁/重建”，
  也让空闲内存真正回落。展开时重建的代价就是 0.3–1s 的冷启动。
- §TICK§webIdle destroy§TICK§ 后必须**挂起自动重建**（§TICK§preview_suspended§TICK§）：
  否则下一帧 render 立刻重建，探针永远观察不到“已销毁”（第一次实测就是这样）。

## 踩坑（按代价从高到低）

1. **webview2-com 0.39 + windows 0.62 会把整个 workspace 的 §TICK§Into§TICK§ 推断搞坏。**
   webview2-com 打开 §TICK§Win32_System_Variant§TICK§，特性按 package 全局合并，
   bosun-core 测试里的 §TICK§0.75.into()§TICK§ 多出 §TICK§VARIANT: From<f64>§TICK§ 候选，
   直接编译失败；而 bosun-core 不在本次可改范围。改用 **webview2-com 0.38.2 + windows 0.61**
   （依赖树里本来就有一份 0.61，不会被再编译一遍），两套 windows 互不污染。
   > 顺带发现：bosun-core 的 §TICK§cargo test§TICK§ 本身就有 §TICK§into()§TICK§ 歧义（去掉 windows
   > 候选后仍有 serde_json 候选），CI 只跑 §TICK§cargo build§TICK§ + self-test，所以一直没暴露。
   > 不在本 spike 范围，留给 M4 完整实现时修。
2. **§TICK§controller.Close()§TICK§ 与 §TICK§DestroyWindow§TICK§ 都会把这个线程卡死。**
   实测各阻塞 > 6s（stage 停在 closed / comDropped）。Chromium 子进程其实 500ms 内就退干净了，
   卡住的是调用本身（等消息循环/异步拆除）。最终写法：**只 drop COM，不 Close、不 DestroyWindow**；
   容器窗口属于该线程，线程退出时系统统一销毁。销毁 51–70ms，进程/句柄干净回落。
3. **不能借用 GPUI 的消息循环等 WebView2 回调。** §TICK§GetMessage/DispatchMessage§TICK§ 在
   GPUI render 里重入会把 §TICK§RefCell§TICK§ 借两次直接 panic。WebView2 整套（COM 单元 +
   消息循环 + 回调）必须独立线程；UI 线程只用 channel 发命令、读共享快照。
4. **§TICK§Request.Uri§TICK§ 是绝对 URL。** 第一版直接拿整条去 match 路由表，
   index.html 判成 404，页面变成“只有启动脚本的空白页”（title 为空、app.js 不执行）。
   必须先 strip §TICK§https://bosun.local§TICK§ 再匹配。
5. **§TICK§BoundsMode§TICK§ 默认不是 RAW_PIXELS。** 不显式设置时传物理像素会二次缩放，
   表现为“右栏 300 DIP，页面只有 2/3 宽”。探针里的 §TICK§boundsModeName§TICK§ 就是钉这个的。
6. **WebView2 默认白底**，暗色外壳下首帧闪白块；§TICK§SetDefaultBackgroundColor§TICK§ 压掉。
7. **显式 destroy 之后会被 render 自动重建**（见上）。
8. **§TICK§join§TICK§ 没有超时。** 第一版 quit 在 Drop 里 join WebView 线程，直接把关窗卡成
   “无响应”（进程还在、Responding=False）。改成有上限的 §TICK§join_bounded§TICK§，超时 detach。
9. **进程数不能按名字数。** 本机同时有其它应用的 §TICK§msedgewebview2.exe§TICK§（实测 60 个），
   必须按 §TICK§--user-data-dir§TICK§ 过滤才算“我们的”。
10. **第一次 §TICK§CapturePreview§TICK§/§TICK§ExecuteScript§TICK§ 偶尔会慢**：页面刚 ready 就调用时
    出现过一次 8s 超时，之后稳定 35–45ms。完整实现里要给“首次取证”留重试。

## 退路评估：独立顶层预览窗

**结论：技术上可行，但不值得做。** 如果子窗口方案失败（黑块/被覆盖/焦点抢不到），
独立顶层窗能绕开“合成”问题，却绕不开“面板内嵌”本身：

做法：
- 建一个无边框 §TICK§WS_POPUP | WS_EX_TOOLWINDOW§TICK§ 的顶层窗（不进 Alt-Tab/任务栏），
  里面照同样的 §TICK§CreateCoreWebView2Controller§TICK§；
- 选中文件/点击预览按钮时显示，跟随主窗口 §TICK§WM_MOVE/WM_SIZE§TICK§ 重新定位，
  主窗最小化时隐藏；多显示器用 §TICK§WM_DPICHANGED§TICK§ 重算；
- 用 §TICK§SetWindowPos§TICK§ 保持紧贴主窗右缘，或做成“悬浮卡片”。

代价（按严重程度）：
1. **焦点/激活语义**：点预览窗会把前台从主窗拿走，主窗快捷键立刻失效；要么做
   §TICK§WS_EX_NOACTIVATE§TICK§ + 手动转发键盘（WebView2 输入会变得很别扭），要么接受
   “点预览=切应用”。这是它相对子窗口方案**唯一真正不可行的一步**。
2. **几何跟随**：移动/缩放/跨屏 DPI/最小化/最大化都要自己同步，参考 Qt 旧实现，
   至少 2–3 天打磨，且拖动时容易抖动。
3. **z 序与遮挡**：它永远在所有窗口之上或之下，无法表现为“侧栏的一部分”；
   主窗口的模态/覆盖层还是得隐藏它。
4. **用户预期**：不是“右侧栏预览”，而是“弹窗”；ADR 0013 的“单一渲染面 + 可移动宿主”
   反而更难落地。

所以：本 spike 的结论是 **主方案成立，退路不需要启用**；上面这些作为 Plan B 记录，
真要用时唯一需要重新设计的是“焦点归属”，其余都是工程量。

## 完整预览的工作量估计

spike 已落地（约 1.5 人日当量的代码 + 实测）：宿主线程/容器窗口/几何/生命周期/
虚拟主机/握手/3 个探针。

剩余（不含 PDF/Office 的格式逻辑——那些由 Chromium 内置阅读器提供）：

| 项 | 估算 |
|---|---|
| 文件字节通道（§TICK§/file/<id>§TICK§ + Range/206 + 白名单 + 大文件分块） | 1.5–2 天 |
| 选择集 → 页面路由（选中/文件信息/错误/空状态，§TICK§web/preview/app.js§TICK§ 对接） | 2–3 天 |
| 右栏内嵌细节（header 融合、拖动分隔条不闪、覆盖层/toast 隐藏恢复） | 1 天 |
| 键盘：§TICK§AcceleratorKeyPressed§TICK§ 转发 Ctrl+F/F2/Delete、Esc 回列表的完整键位表 | 1–2 天 |
| 空闲销毁（5 分钟）、内存压力、§TICK§ProcessFailed§TICK§ 崩溃恢复、user data 清理 | 1–2 天 |
| 打包/运行时缺失检测（§TICK§WebView2LoaderStatic§TICK§ 已静态链接，不必带 DLL） | 0.5 天 |
| 探针/自检/人工验收清单 | 1–2 天 |

合计 **8–12 人日**（含联调与回归），其中风险最大的是 Range 通道与键盘转发的验收，
其余都是 spike 已验证路径的工程化。

## 手工验收（本 spike 没做的部分）

全局规则禁止合成键鼠，所以下面三项需要人工点一下（实例已留在运行状态）：

1. **真实打字**：点右栏页面里的输入框，敲几个字符，确认字符出现在页面里；
   再点主窗列表，确认焦点离开页面（探针 §TICK§focusIsWebview§TICK§ 应为 false）。
2. **Esc 回列表**：点页面内部后按 Esc，确认焦点回到文件列表（列表出现焦点框/可用方向键）。
   探针里 §TICK§acceleratorCount/escCount§TICK§ 应各 +1。
3. **主窗快捷键**：页面有焦点时按 Ctrl+F / F2，确认**不**触发主窗行为；
   焦点回列表后再按，确认恢复。

## 遗留风险

- §TICK§CapturePreview§TICK§/§TICK§ExecuteScript§TICK§ 首次调用偶发超时（见踩坑 10），
  完整实现要有重试与超时提示。
- 覆盖层/toast 依赖“隐藏预览”这一约定；以后新增任何 GPUI 浮层都要记得走
  §TICK§preview_geometry§TICK§ 的 §TICK§coveredByOverlay§TICK§ 判断，否则会被子窗口咬掉。
- §TICK§MoveFocus§TICK§ 受前台锁影响：窗口不在前台时可能拿不到焦点。
- 容器窗口随线程退出被系统回收，销毁瞬间会有一个空 HWND 挂到主窗上（极短）；
  不适合高频 destroy/rebuild 循环（本 spike 的 5 分钟空闲销毁频率完全够用）。
