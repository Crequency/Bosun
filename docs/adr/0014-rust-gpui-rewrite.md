# ADR 0014 — 技术栈切换到 Rust + GPUI，重写全部代码

- 状态：已接受
- 日期：2026-12-11
- 关联：[ADR 0001](0001-tech-stack.md)（本 ADR 取代它）、[ADR 0002](0002-dev-environment.md)（工具链随之简化）、
  [ADR 0003](0003-shell-context-menu.md)、[ADR 0005](0005-mica-backdrop.md)、[ADR 0006](0006-workspace-layout.md)、
  [ADR 0011](0011-location-abstraction.md)、[ADR 0013](0013-webview2-preview-surface.md)（这三项决策继续有效）
- 实施计划：[plan-rust-rewrite.md](../plan-rust-rewrite.md)

## 背景

v0.3.x 的 Qt 实现是 **9 天 / 121 提交 / +38k 行**长出来的。速度本身不是问题，问题在于**每次改动都要跨过三道摩擦**：

1. **200+ 处手写桥接**：`Q_PROPERTY` 68、`Q_INVOKABLE` 139、`QQuickImageProvider` 22、`QML_ELEMENT` 17。
   每加一个 UI 能力，要在 C++ 声明、在 QML 绑定、改一处要对一处，C++ 与 QML 之间没有类型检查。
2. **两套布局系统并存**：`anchors.` 288 次 + `Layout.` 192 次。同一份界面里混用，调试靠肉眼，
   出过"设置项写 `padding` 导致整个应用白屏"这类只有放到真机才发现的错误。
3. **60k 行级 C++ 的生命周期与线程风险**：`QThread` 29 处、手工 COM/WinRT ABI 绑定的去虚化坑（ADR 内已记录两次）。
   这类问题 debug 永远看不到，release 才崩。

同时，**2026-12-09 GPUI 从 Zed monorepo 拆出独立仓库并发布 crates.io `gpui 0.3.0`**，
"外部项目不可用"这一条否决理由不再成立：Windows 后端是 D3D11 + DirectWrite 一等实现，
Mica、DPI、IMM/IME、无障碍、双向拖放、无边框窗口均已具备。

## 备选方案

| 方案 | 做法 | 代价 | 不选的原因 |
|---|---|---|---|
| A. 保持 Qt，逐项还债 | 桥接收敛、布局统一、上 ccache | 1–2 周 | 收益封顶；且这是做 C 之前本来就该做的事，不是替代品 |
| B. Qt 壳 + Rust 内核 | `core/` 等拆成独立 crate + C ABI | 2–3 周起 | 能拆出去的（文件操作、搜索、缩略图）恰好已是最稳的 C++；痛点在 UI 层，B 碰不到 |
| **C. 全量重写为 Rust + GPUI** | 删除 Qt 实现，按里程碑重建 | 36–45 协作日 | **采纳** |

## 决策

**采纳 C**，并明确三条边界：

1. **不保留双实现**。Qt 代码不进仓库现状，只在 commit history 与 `v0.3.1` tag 里；
   `main` 直接换代，不维护第二个 UI 后端，不做长期双线对拍（对拍只在 M0 基线归档与最终验收时各做一次）。
2. **产品决策不重来**。ADR 0003（原生 `IContextMenu`）、0005（Mica + 自绘标题栏）、0006（分栏树 + 自算矩形）、
   0011（Location URI 抽象）、0013（单一 WebView2 预览面）的结论原样继承，只是换语言实现。
   `web/preview/` 前端与 `--debug-pipe` 协议**原样复用**，它们与宿主语言无关。
3. **版本号另起新线**：`v1.0.0-alpha.N`。v0.4.0 的里程碑语义属于 Qt 线，不继承；1.0 的验收口径是
   "与 v0.3.2 + v0.4.0 M1/M2 已验收部分功能对齐"。

## 后果

**正面**

- 单一语言，无桥接层：UI 直接读写状态，新增能力不再需要跨三处声明。
- 工具链从「Qt + MinGW + 自包含 `.toolchain/`」简化为「Rust + MSVC + Win SDK」，`bootstrap.ps1` 大幅变薄。
- 内存/线程安全由编译器兜底，不再依赖"记得加 `-fno-devirtualize`"这类知识。
- `web/preview/`（1,009 行）与全部验收资产（45 条探针、self-test 用例、测试夹具）零成本继承。

**负面（必须承认）**

- **3–6 周内功能倒退**：从 v0.3.1 的可用性退到骨架。期间不接受"顺手补个功能"。
- **UI 代码量上升**：QML 的声明式语法换成命令式 view，预估 11.3k QML → 20–25k Rust。
- **GPUI 是 pre-1.0**：官方明确 release 可含破坏性变更，0.3.0 刚改名全套 crate。必须锁版本并预留迁移工时。
- **三个框架缺口要自建**：托盘（本就没做）、原生菜单（本项目走自绘菜单，影响小）、
  **外部渲染内容合成（issue #14 open）——直接影响 WebView2 / IPreviewHandler 叠在 D3D11 表面上**，是最大风险项。

**缓解**

- 动工前先归档 Qt 版可运行产物与截图基线（见计划 M0），否则对拍基准永久丢失。
- 框架缺口前置到 M0 spike，不放到 M4 才发现。
- 每个里程碑保留 `--self-test` 与探针可跑，拒绝"整块做完再验"。
