# Rust + GPUI 重写评估

- 状态：**评估草案，未决策**
- 写于 2026-12-11，盘点基线 `560a9c9`（v0.3.2 功能齐备，版本号仍 0.3.1）
- 关联：[handoff.md](handoff.md)、[ADR 0013](adr/0013-webview2-preview-surface.md)、[plan-0.4.0.md](plan-0.4.0.md)

> 一句话结论：**GPUI 现在已经够格做技术验证，但还不足以直接承载一个文件管理器；现在开始全量重写会打断 v0.4.0 的可用性目标。建议先用 1 周做 5 个 spike，用数据决定，而不是现在决定。**

---

## 1. 盘点：要被重写的是什么

| 层 | 规模 | 性质 | 重写代价 |
|---|---|---|---|
| `src/core/` | 30 文件 / 5,717 行 | Location、EntrySource、SessionStore、SettingsStore、排序搜索 | **中**：业务逻辑照搬，Qt 只当容器 |
| `src/platform/` | 43 文件 / 10,496 行 | Win32 / COM / WinRT / WebView2 / PDF / 缩略图 | **高**：逻辑能搬，Qt 桥（`QQuickImageProvider` ×22、`QQuickItem` 子类 ×58）要重做 |
| `src/dev/` | 2 文件 / 1,006 行 | debug bridge（45 命令，命名管道 + JSON） | **低**：协议照搬 |
| `src/main.cpp` | 1,001 行 | 入口、数据目录、引擎装配、self-test | **低** |
| `qml/` | 17 文件 / 11,319 行 | 全部界面：`FilePane` 2,553 / `Main` 2,281 / `PreviewPanel` 1,983 | **最高**：声明式 DSL 全部重写为命令式 view |
| `web/preview/` | 4 文件 / 1,009 行 | WebView2 里跑的预览前端 | **零**：与语言无关，100% 复用 |

**QML 侧的关键量化**（决定 UI 重写成本）：

| 指标 | 数量 | 含义 |
|---|---|---|
| `anchors.` | 288 次 | Qt Quick 的锚点布局在 GPUI 里**没有对应物**，只能改 flexbox，逐处推平 |
| `Layout.` 附加属性 | 192 次 | 同上 |
| 属性绑定（`:` 赋值） | ~515 处 | 响应式绑定要改成"状态 → view 重算" |
| `function` 声明 | 334 个 | 交互逻辑，需要逐条翻译 |
| `onXxx:` 信号处理 | 420 处 | 同上 |
| `states/transitions` | 0 | 好消息：没用状态机与转场 |

**C++ 侧桥接面积**：`Q_PROPERTY` 68、`Q_INVOKABLE` 139、`QML_ELEMENT` 17、`QQuickImageProvider` 22。
这 200+ 处手写桥接正是"Qt 拖慢开发"最实际的来源——每个新 UI 能力都要在 C++ 声明、在 QML 绑定、改一处对一处。

### 1.1 项目真实节奏（用于校准估算）

| 事实 | 值 |
|---|---|
| 首次提交 → 当前 HEAD | 2026-10-21 → 2026-10-30，**9 天** |
| 提交数 | 121（单月） |
| 净增行（src + qml） | +38,042 / −5,307 |

也就是说：**这套 Qt 代码是 9 天内长出来的 3.8 万行**。任何"重写要几个月"的估算都偏保守；
但反过来，这也意味着重写同样需要一次同量级的集中投入——不是"顺手迁一下"。

---

## 2. "Qt 拖慢开发"到底慢在哪（归因，含反向证据）

用户判断"Qt 大大影响开发速度"是**部分成立**，但拆开后收益并不都在重写里：

| 痛点 | 是否 Qt 引起 | 重写能不能解决 |
|---|---|---|
| 200+ 处 C++/QML 手写桥接（property/invokable/provider） | ✅ 是 | ✅ 能。GPUI 里 UI 直接读结构体，无桥接层 |
| `anchors`+`Layout` 两套布局系统混用、调试靠肉眼 | ✅ 是 | ⚠️ 部分。flexbox 更简单，但表达力弱（`FilePane` 2,553 行的复杂布局会更啰嗦） |
| 增量构建慢（MinGW + Qt + 自包含 toolchain） | ✅ 是 | ⚠️ 部分。cargo 依赖管理更好，但 GPUI 首次构建同样重（D3D11 + 文本栈） |
| C++ 段错误 / 生命周期 / 线程安全（`QThread` 29 处） | ✅ 是 | ✅ 能。这是 Rust 最确定的收益 |
| 10 万行列表性能调优（两个 `var` 绑定每帧摊平） | ⚠️ 部分是 QML 绑定语义 | ✅ 能。GPUI 的 `uniform_list` 是显式数据源，无隐式绑定 |
| 现成能力：`ListView` 虚拟化、`QQuickImageProvider` 缓存、Multimedia、IME、Mica、DPI | — | ❌ **反向**：这些 GPUI 都要自己补或找社区 crate |

**结论**：重写的收益集中在"去掉桥接层 + 内存安全"，成本集中在"UI 框架自建 + 现成能力缺失"。
这两者在项目当前阶段（还没有第二个开发者、也没有崩溃率数据）是**收益与成本同量级**。

---

## 3. GPUI 现状（2026-12-11 实测，不是印象）

| 项 | 状态 |
|---|---|
| 仓库 | `zed-industries/gpui`，**2026-12-09 从 Zed monorepo 拆出**，crates.io `gpui 0.3.0` 同日发布 |
| 许可 | Apache-2.0（单一，非 MIT 双许可） |
| 版本定位 | **pre-1.0**，官方明确"release 可含破坏性 API 变更"；0.3.0 刚把所有平台/渲染器 crate 改名 |
| Windows 后端 | 一等公民：Win32 + **D3D11 direct** + DirectWrite；DPI、无边框、Mica(`DWMWA_SYSTEMBACKDROP_TYPE`)、多窗口、IMM/IME（含候选窗定位）、accesskit 无障碍均已实现；Zed 2025 已出货 |
| 关键缺口 | **托盘**（无 `Shell_NotifyIcon`）、**原生菜单**（无 `CreatePopupMenu`，菜单全自绘）、**外部渲染内容合成**（issue #14 open） |
| 列表性能 | `uniform_list` + `UniformListScrollHandle`，官方 `data_table` 示例 10,000 行；**无 10 万行公开基准** |
| WebView | 核心只在 macOS 有 `native_view.rs`（WKWebView 合成），Windows 无路径。可行做法是 **WebView2 child HWND 覆盖在 GPUI 表面之上**（gpui-kit 的 WebView 组件即此），代价是裁剪/层叠/焦点手处理 |
| 视频 | 核心无；社区 `alhazen-gpui`（纯 Rust 解码 + 硬解） |
| PDF | 社区 `gpui-pdf`（hayro 纯 Rust 光栅化 + 页面虚拟化） |
| 拖放 | 双向完整：`OleInitialize` + `RegisterDragDrop`/`IDropTarget`、`DoDragDrop`/`IDropSource` |
| 生态 | `gpui-kit`（原 gpui-component）22k★、0.13.0、日更；另有 gpui-tray / gpui-pdf / gpui-router / alhazen-gpui |
| 已知 Windows bug（当日仍开） | `WM_PASTE` 未映射 Ctrl+V（#369）、无效窗口反复 invalidate（#358）、无边界鼠标捕获（#320） |
| 构建要求 | MSVC + Win SDK；**release 需 `fxc.exe` 编 shader**；强制 D3D11 GPU |

**成熟度判分：可试用（Trial），未到生产可用。**

---

## 4. 能力映射：Bosun 的每个硬需求落在哪

| Bosun 现有能力 | Qt 实现 | GPUI 现状 | 重写工作量 |
|---|---|---|---|
| 目录列表（10 万项、框选、竖条、多视图） | `ListView`/`GridView` + 委托 | `uniform_list` 有，但委托/多视图/框选交互要自写 | 🔴 大 |
| 缩略图 / Shell 图标缓存（4 个 ImageProvider） | `QQuickImageProvider` + 异步池 | `Image`/`Svg` 有，**无 provider 缓存层** | 🟡 中 |
| 右键菜单 = Windows **原生** `IContextMenu`（ADR 0003） | 手写 COM 调用 | 全仓无先例，需 unsafe COM 自写 | 🟡 中（逻辑可照搬） |
| 原生预览宿主 `IPreviewHandler`（WS_CHILD 子窗口） | 已在 Qt 里手同步裁剪/滚动/叠层 | **GPUI 表面是 D3D11，子 HWND 叠在上面**——issue #14 open，风险最高 | 🔴 大 |
| WebView2 预览面（ADR 0013，当前主路径） | child HWND + 手动 `put_Bounds` | 同上；`web/preview/` 前端本身可 100% 复用 | 🔴 大 |
| 视频播放 | Qt Multimedia（FFmpeg 后端） | 核心无；需 alhazen-gpui 或自接 ffmpeg | 🟡 中 |
| PDF 封面 + Chromium 阅读器 | WinRT `pdf_render` + WebView2 | gpui-pdf 可用；封面仍走自有渲染 | 🟡 中 |
| Mica / frameless / 自绘标题栏 | `window_chrome` + `mica_effect` | 两者都有原生支持 | 🟢 小 |
| 设置窗口（7 类 24 项） | QML + `SettingsStore` | 纯表单，可直译 | 🟢 小 |
| 平滑滚动条 / 惯性滚动 | `SmoothScrollBar.qml` 418 行 | 无，自写 | 🟡 中 |
| 中文输入法 | Qt + IMM | 有 `ImmGetContext`/`ImmSetCandidateWindow` | 🟢 小（但要实测） |
| debug bridge 45 命令 | 命名管道 + JSON | 与框架无关，**协议原样复刻** | 🟢 小 |
| 托盘 / 任务栏状态 | 暂无 | 无，需 `gpui-tray` | 🟢 小（本就没做） |

红色项只有三个，但**其中两个是预览子系统**——也就是最近两轮全部工作投入的地方。

---

## 5. 工作量估算

| 批次 | 内容 | AI 协作日 | 人类参照 |
|---|---|---|---|
| S0 框架验证 | 5 个 spike（见 §7） | 3–5 | 1–2 周 |
| S1 界面骨架 | 窗口/布局/标签/分栏/滚动/选择/快捷键 | 6–8 | 4–6 周 |
| S2 core 移植 | 5,717 行 → Rust（Location/EntrySource/Store/排序） | 4–6 | 2–3 周 |
| S3 platform 移植 | 10,496 行 → windows-rs（含 COM/WebView2/PDF/缩略图） | 10–14 | 8–12 周 |
| S4 UI 重写 | 11,319 行 QML → 约 20–25k Rust view | 10–14 | 8–12 周 |
| S5 预览子系统 | WebSurface 宿主重做 + 交接验证 | 3–5 | 2–4 周 |
| S6 打磨与工程 | 打包、CI、self-test 对拍、文档 | 3–4 | 2 周 |
| **合计** | | **39–56 AI 协作日** | **约 5–7 个人月** |

**不确定性来源**（按影响排序）：
1. WebView2 / IPreviewHandler 在 D3D11 表面上的合成是否可控（issue #14）——决定 S5 是 3 天还是 3 周；
2. `uniform_list` 在 10 万行 + 图标异步加载下的帧时（无公开基准）；
3. GPUI 破坏性变更频率——0.3.0 才改名全套 crate，锁版本 + 预留迁移工时是硬要求。

---

## 6. 三个方案

| 方案 | 做法 | 代价 | 适用前提 |
|---|---|---|---|
| **A 保持 Qt，逐项还债** | 把 200+ 桥接收敛成少量宏/统一 provider；布局统一到一套；构建切 ccache/sccache | 1–2 周 | 目标是"尽快可用 + 尽快发版" |
| **B 渐进：Qt 壳 + Rust 内核** | 先把 `core/` + `file_operations` + 搜索/缩略图池拆成独立 Rust crate（`dylib`/`staticlib` + 稳定 C ABI），QML 继续做 UI | 2–3 周起，长期双语言 | 目标是"降低 C++ 风险"但不动 UI |
| **C 全量重写 GPUI** | 按 §5 分批，Qt 线冻结只修 bug，双线并存对拍 | 39–56 AI 协作日 | 目标是"长期产品 + 摆脱 Qt 工具链" |

**评估立场**：
- 现在（v0.4.0 M1 中途）**不做 C**。v0.4.0 是"可以不再打开 Explorer"的可用性版本，重写会让它归零。
- **B 的收益低于直觉**：被拆出去的那部分（文件操作、搜索、缩略图）恰恰已经是最稳的 C++，不是痛点；而痛点在 UI 层，B 碰不到。
- **A 是唯一与当前里程碑兼容的动作**，同时它也是做 C 之前应该先做的事——先把桥接收敛，才知道"Qt 到底慢在哪、慢多少"（有了基线数据，C 的收益才有对照）。
- 若 S0 spike 全绿，**推荐 C 在 v0.4.0 发布后启动**，作为 v0.5 的并行分支；若 #2 或 #4 红，则 C 降级为"只重写非预览部分"，或直接不做。

---

## 7. S0 验证清单（先跑这个，再谈重写）

每个 spike 1–3 天，**必须在 `DEV-W11-001` 远程机上做**（不碰用户本机 Edge）：

| # | spike | 通过标准 | 失败意味着 |
|---|---|---|---|
| 1 | 10 万项目录 `uniform_list` | 滚动 ≥55 fps @150% DPI，内存 ≤ Qt 版 | 列表层要自建虚拟化，工作量 +5 天 |
| 2 | **Shell 集成**：`IShellItemImageFactory` 缩略图 + `SHGetFileInfo` 图标 + `IContextMenu` 弹出（含第三方扩展） | 与 Qt 版截图逐项一致、不闪退 | 文件管理器的生死项，红则方案 C 不可行 |
| 3 | 双向拖放（`CF_HDROP` + `Preferred DropEffect` 复制/移动语义） | Explorer ↔ Bosun 双向往返 | S3 增加大量 COM 工时 |
| 4 | **WebView2 child HWND 叠在 GPUI D3D11 表面上**：滚动裁剪、DPI 切换、Mica 背景遮挡、焦点与 IME | 几何 0px 偏差 + 可输入 | 预览子系统保留 Qt 宿主，或换合成方案 |
| 5 | 无边框 + Mica + `put_Bounds` 物理像素下的 150% 观感验收 | 与 Qt 版并排截图一致 | 观感回退，需重做窗口层 |

**复用现有验收资产**：`--debug-pipe` 的 45 个命令 + `--self-test` 是这次重写最有价值的资产。
Rust 版应**原样复刻同一个探针协议**（命名管道名、JSON 字段、15 个常用命令），这样两个实现可以用
同一批 `scripts/ui.ps1` 脚本直接对拍，而不是靠肉眼。

---

## 8. 需要用户拍板的三件事

1. **目标是"更快的迭代"还是"更长的生命周期"？** 前者选 A，后者才值得 C。
2. **v0.4.0 是否允许推迟？** 重写期间功能是倒退的（v0.3.1 可用性 → 骨架）。
3. **远程机 `DEV-W11-001` 能否先接通？** S0 的 5 个 spike 都需要一个能反复起窗口的隔离机器；
   在这台机器上做 WebView2/D3D11 实验有再次误伤用户 Edge 的风险（历史事故：三次）。
