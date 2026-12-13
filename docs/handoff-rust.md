# Bosun 交接文档（Rust + GPUI 线）

- 写于 2026-12-13，对应提交 `fe9a857`，版本 **1.0.0-alpha.1**
- 适用对象：接手这个仓库的人或 AI。读完应能知道"这是什么、为什么这么做、东西都在哪、现在到哪了、下一步做什么"
- 历史文档：`docs/handoff.md` 是 **Qt 线**的技术交接（已冻结），现在主要作为**规格来源**（交互/预览/外壳的产品决策都在里面）

---

## 1. 项目背景

Bosun 是一个 **Windows 11 文件管理器**，单人项目，全部代码在本仓库。

**两代实现**

| 代 | 时间 | 技术栈 | 状态 |
|---|---|---|---|
| 第一代 | 2026-10-21 → 10-30（9 天，121 提交，+38k 行） | Qt 6.8.3 Quick/QML + C++20 + MinGW | 发到 **v0.3.1**，冻结 |
| 第二代（当前） | 2026-12-11 起 | **Rust + GPUI 0.3.0** + MSVC | **1.0.0-alpha.1** |

**为什么重写**（决策记录：`docs/adr/0014-rust-gpui-rewrite.md`）

Qt 线不是"做不出来"，是**每次改动都要跨过三道摩擦**：

1. 200+ 处手写 C++/QML 桥接（`Q_PROPERTY` 68、`Q_INVOKABLE` 139、`QQuickImageProvider` 22），改一处要对一处；
2. 两套布局系统混用（`anchors` 288 次 + `Layout` 192 次），调试靠肉眼；
3. 60k 行级 C++ 的生命周期/线程风险（手写 COM/WinRT ABI 曾被 GCC 去虚化坑过两次，debug 永远看不到、release 必崩）。

同时 2026-12-09 GPUI 从 Zed monorepo 拆出独立仓库并发布 crates.io 0.3.0，"外部项目不可用"的否决理由消失。

**重写边界**（ADR 0014）：不保留双实现，Qt 代码只留在 git 历史与 `v0.3.1` tag；产品决策不重来（ADR 0003/0005/0006/0011/0013 的结论全部继承）；`web/preview/` 前端与调试探针协议原样复用。

---

## 2. 定位

**从"文件管理器"向"文件工作台"靠拢**（ADR 0015）。

- 对标产品：OneCommander / Files（文件管理能力），VSCode（工作区形态）
- 平台：**Windows 11 x64 专用**（大量 Win32 / COM / WinRT / WebView2 调用），暂无跨平台计划
- 形态：VSCode 式外壳

```
标题栏（Mica / acrylic + 自绘 caption 三键）
├─ 左侧栏：目录树 / 快速访问 / 此电脑   （宽 180–480，点已激活页签即收起）
├─ 中央区：页签 + 文件列表（内部保留分栏树，最多 4 窗格）
│    └─ 下栏：输出 / 操作队列          （高 120–480，Ctrl+J）
├─ 右侧栏：预览（单一 WebView2 渲染面，360 DIP 图标栏 + 内容）
└─ 状态栏：toast / 当前路径 / 版本
命令面板：Ctrl+Shift+P（命令）、Ctrl+P（跳转）
```

---

## 3. 目的

1. **可替代 Windows 资源管理器**：浏览、选择、复制粘贴、删除撤销、原生右键菜单、拖放、文件操作队列（大文件不冻界面）。
2. **长期可维护**：单一语言、无桥接层、内存安全由编译器兜底、工具链只要 Rust + MSVC。
3. **可分发**：安装器 + 便携包；静态 CRT，不依赖 VC++ 运行库。

当前是 **alpha**：功能面已与 Qt v0.3.1 对齐，还在打磨与验证阶段（见第 6 节）。

---

## 4. `.meta` 目录（不进仓库）

工作区辅助数据的根：`D:\Projects\.meta`（规则见全局 `~/.dsh/AGENTS.md`，总索引 `.meta/README.md`）。

与 Bosun 相关的部分：

| 路径 | 内容 | 说明 |
|---|---|---|
| `.meta/special/archive/bosun/v0.3.1-qt/` | **Qt 线最后一份可运行产物** + 验收基线 | setup/portable zip（SHA256 已记）、`--self-test` 输出、`state-*.json`、性能基线、10 张界面截图、采集脚本。**Qt 代码删了以后，这是唯一的可运行参照** |
| `.meta/special/archive/bosun/gpui-probe/` | GPUI hello world 探针截图 | 重写前的工具链可行性证据 |
| `.meta/special/handoff/bosun/` | Qt 线交接的**敏感版** | 内网环境、远程开发机接入状态、用户硬约束、未验证清单（不进仓库） |
| `.meta/special/verify/bosun/` | 验证资产 | `webview2-eval/`（ADR 0013 的数据来源）、`remote-probe/`（远程机采集脚本） |
| `.meta/local/bosun/` | 会话产物 | `drive-probe`、`scroll-probe`（Qt 时代的独立探针）、`screenshots/`（含 release 便携包实拍） |
| `.meta/special/incidents/2026-10-30-edge-terminated-during-webview2.md` | 事故 | WebView2 开发期间用户 Edge 被关闭三次；第一次确认是按进程名批量杀 `msedgewebview2` |
| `.meta/special/incidents/2026-12-12-clipboard-lock-blocks-selftest.md` | 事故 | 剪贴板被无窗口持有者锁死导致自检失败；判断方法与自检分层语义 |

**规则要点**（详见全局 AGENTS）：仓库里不放私有内容、凭据、内网地址；截图/日志/一次性脚本都进 `.meta`；每个目录要有 `README.md` 自解释；新目录要登记到 `.meta/README.md`。

---

## 5. 遵循的 AGENTS.md

三层，越具体越优先：

| 文件 | 作用 | 与 Bosun 最相关的内容 |
|---|---|---|
| `C:\Users\Dynesshely\.dsh\AGENTS.md`（约 33 KB） | **用户全局规则** | 简体中文输出；**重资源任务必须限流**（并行 ≤2、线程 ≤核数/4、BelowNormal、后台作业）；**禁止模拟键鼠**做验证；**禁止按进程名批量杀**；**未经同意不得重启 dsh 实例**；GPG 签名必须等 pinentry；**合并/发版只有用户明确表态才可**；内容卫生（issue/PR/commit 不含隐私）；本地预览端口 56800–56999；`.meta` 存放规则 |
| `D:\Projects\AGENTS.md`（约 1.1 KB） | **工作区级** | 指向全局规则；工作区别名 `!/` = `D:\Projects`；调试浏览器（ungoogled-chromium）的约定 |
| `D:\Projects\Crequency\Bosun\AGENTS.md`（约 4.2 KB） | **项目级硬约定** | 每轮交付**留一个运行中的实例并给 PID**；测试隔离只碰 `D:\Temp\Bosun-Test`；UI 自动化只走 `--debug-pipe`；`shot` 走 WGC 窗口截屏（**不许截屏**）；构建必须 `rust-build.ps1`（导入 vcvars + 4 线程 + BelowNormal）；GPUI 锁 `=0.3.0` |

> 一句话：**全局 AGENTS 管"怎么对用户和机器负责"，项目 AGENTS 管"这个仓库怎么改、怎么验"**。

---

## 6. 当前进度

### 6.1 里程碑

| 里程碑 | 内容 | 状态 | 关键提交 |
|---|---|---|---|
| M0 | cargo workspace 五件套、无边框窗口、acrylic、debug pipe、`--self-test` | ✅ | `5ff76ee` |
| M1 | 文件列表：`uniform_list` 10 万项、框选、排序过滤、会话持久化 | ✅ | `b81728b` |
| M2 | Shell 集成：图标/缩略图、原生 `IContextMenu`、双向拖放、`IFileOperation` 队列 + 进度、撤销栈 + 剪贴板 + 快捷键 | ✅ | `b267ddb`…`68d851e` |
| M3 | VSCode 式外壳（左右侧栏/下栏/状态栏/命令面板）、分栏树 + 页签、左栏三视图、中央 `thispc:`/`recycle:` 页签 | ✅ | `23a8502`、`0a86164` |
| 交互对齐 | P1 选择/框选/视觉 token、P2 平滑滚动/滚轮 EMA/六档缩放、P3 侧栏折叠/caption hover/surfaceAlpha/关闭过渡 | ✅ | `ac615a9`、`3cf88c8`、`f109898` |
| M5 | 设置窗口：7 分类 24 项、实时生效、恢复默认 | ✅ | `82b0522` |
| M6 | release 打包：`package.ps1`、Inno Setup、便携 zip、静态 CRT、CI release workflow | ✅（安装器待 VM 验） | `e415424` |
| M4 | 预览：WebView2 子窗口合成 spike + 完整数据通道（白名单/Range/PDF/视频/空闲销毁） | ✅ | `e7cd7d0`、`c6da390` |
| UI 美化 | Material 文件图标、Fluent 控件图标、框选边界修复、cursor、splitter hover | ✅ | `cd4ad70`、`fe9a857` |

### 6.2 规模与数字

| 项 | 值 |
|---|---|
| Rust 代码 | 56 个 `.rs` / **34,760 行**（app 6、core 10、preview 4、ui 16、win 20） |
| 自检 | **64 项**，当前 64 passed / 0 failed（剪贴板项在环境占用时记 SKIP，不计失败） |
| 版本 | 1.0.0-alpha.1（`Cargo.toml` 唯一来源） |
| 产物 | exe 18.69 MB / 便携 zip 7.13 MB / setup 6.33 MB；静态 CRT |
| 10 万项目录 | `loadMs` 196–308 ms（Qt 基线 319 ms）、滚动/框选时 `ping` 5–21 ms |
| 文件操作 | 2 GB 复制 1.17 s，期间 `ping` 0–2 ms（不冻界面） |

### 6.3 还没做 / 已知问题

**功能缺口**
1. 设置 24 项里 **6 项是占位**（`view.rememberZoomPerFolder`、`preview.videoFrames`、`preview.backend`、`search.resultLimit`、`advanced.logRetentionDays`、`advanced.crashHelper`）——面板上有「占位」徽标。
2. **Everything 搜索未接**（Qt 版的 `everything_index` 没搬），命令面板的跳转只有路径式。
3. **Office 预览仍无**（Qt 版也只有占位；现在 `preview.videoFrames`/`backend` 预留了位置）。
4. 预览的**选择集不带 PDF 页数**（前端相等判定只比 path/name/size，卡片显示 `352 KB · —`）。
5. 中央区**分栏之间的分隔条仍不可拖**（比例持久化在，拖动没做）。
6. 缩略图**白名单式**（新扩展名要手工加），无图标叠加角标（快捷方式箭头/云状态）。

**工程债**
1. `bosun-core` 的 `cargo test` 有 `into()` 歧义——**这个仓库的 `cargo test` 从来没成功跑过**，目前靠 `--self-test` 兜底。
2. 安装器**没在干净 VM 验过**（本机有 Qt v0.3.1 且同 AppId，装会被当成升级）；卸载不删用户 settings/session 已验证是代码事实。
3. CI 的 `release.yml` **没真跑过**（无 tag 推送授权、无 runner）；未签名，SmartScreen 会提示未知发布者。
4. 两个僵尸进程 `56360` / `87868`（2026-12-11 的自检进程）**只能重启清**；它们（或本机 RustDesk/ToDesk 的剪贴板同步）锁着系统剪贴板。
5. Snap Layouts 与最小化/最大化**过渡动画未人眼确认**（`WS_EX_NOREDIRECTIONBITMAP` 可能让 DWM 拿不到快照）。

**环境事实（重要，别误判）**
- 本机 150% DPI、单屏 5120×2160；`state.windowRect` 是**含阴影外框的物理像素**（宽 = 逻辑×DPI + 22、高 +11）。
- 本机剪贴板可能被远控软件长期占用：`Get-Clipboard` 返回空串是**静默失败**，判断要看 `OpenClipboard` 返回值。
- WGC 连续截图可能返回上一帧，截图之间要隔一拍。

---

## 7. 上手（最短路径）

```powershell
cd D:\Projects\Crequency\Bosun
.\scripts\rust-build.ps1 -SelfTest     # 构建 + 自检（自动导入 vcvars、4 线程、BelowNormal）
.\scripts\package.ps1                  # release 打包（zip + setup）
```

```powershell
# 开发实例（测试隔离 + 调试管道）
Start-Process .\target\debug\bosun.exe -ArgumentList '--path','D:\Temp\Bosun-Test','--debug-pipe','bosun-dev'
.\scripts\ui.ps1 -Pipe bosun-dev -Command @('{"cmd":"state"}','{"cmd":"shot","path":"D:/Temp/Bosun-Test/x.png"}')
```

**必须知道的构建前提**：release/ debug 都编 D3D11 shader，`GPUI_FXC_PATH` 指到 Win SDK 的 `fxc.exe`（脚本已处理）；不导入 `vcvars64` 会 `LNK1104: msvcrt.lib`。

**文档索引**
- 规格来源（Qt 线）：`docs/handoff.md`、`docs/dev-notes.md`
- 重写：`docs/adr/0014-rust-gpui-rewrite.md`、`docs/plan-rust-rewrite.md`
- 外壳：`docs/adr/0015-vscode-shell-layout.md`
- 交互规格：`docs/notes-interaction-audit.md`（Qt 交互全量对照 + 设计意图 + 踩坑表）
- 各里程碑实测：`docs/notes-rust-m0.md` … `notes-rust-chrome.md`

---

## 8. 下一轮建议

1. **修 `cargo test` 歧义**（工程债里最便宜、收益最大的一项）。
2. **打磨**：多屏 DPI 切换、空状态/错误态、对话框统一、缩略图白名单补常用扩展名。
3. **验证**：干净 VM 装一次安装器、跑一次 tag CI、决定是否签名/是否换 AppId（与 Qt v0.3.1 并存）。
4. **功能**：Everything 搜索、Office 预览、中央区分隔条拖拽。
5. 用户日常用一段时间，把体感问题攒一批再集中改。
