# AGENTS.md — Bosun 协作约定（人和 AI 都读）

> 本文件是**硬约定**清单，不是建议。改动实现前先读，违反的条目会被要求返工。
> 技术栈已切换为 Rust + GPUI（ADR 0014）；下面所有命令都是 Rust 工作流的。

## 0. 每轮对话收尾：必须把开发实例留在运行状态（最高优先级）

**用户会在每轮对话结束后亲自看界面。所以每次交付前必须做到：**

1. 构建：`.\scripts\rust-build.ps1`（会先导入 MSVC 环境，再 `cargo build -j 4` 并把进程降到 BelowNormal）；
   debug 产物是 `target\debug\bosun-dev.exe`，标题栏和关于页会显示「（开发版）」。
2. 用 debug 产物启动开发实例，**并且不要关掉它**：
   ```powershell
   Start-Process .\target\debug\bosun-dev.exe -ArgumentList '--path','D:\Temp\Bosun-Test','--debug-pipe','bosun-dev'
   ```
3. 回复里给出**当前进程号**，并用一句话说明这轮界面上能看什么、去哪点。

自动化验证可以杀进程，但**交付前必须重新起一个并留着**。

## 1. 测试隔离（安全红线）

- 任何自动化 UI 操作（点击、拖拽、删除、重命名）**只允许在 `D:\Temp\Bosun-Test\`** 内进行；该目录已备夹具，可随意破坏。
- 启动测试实例必须带 `--path D:\Temp\Bosun-Test`：会跳过会话读写，不污染真实布局。
- **绝不在工作区 `D:\Projects\Crequency\Bosun` 上跑会改文件系统的自动化流程**——一次误点就可能删掉源码。

## 2. UI 自动化：走应用内调试接口，不要抢鼠标

```powershell
Start-Process .\target\debug\bosun-dev.exe -ArgumentList @('--path','D:\Temp\Bosun-Test','--debug-pipe','bosun-dev') -PassThru
.\scripts\ui.ps1 -Pipe bosun-dev -Command @('{"cmd":"state"}','{"cmd":"shot","path":"D:/Temp/Bosun-Test/x.png"}')
```

- 命名管道一行一个 JSON。**当前已实现**：`ping / state / resize / shot / quit`（命令表以 `crates/bosun-app/src/bridge.rs` 为准，会随里程碑增加）。
- 事件不走真实键鼠：**禁止** `SetCursorPos` + `mouse_event` + `SetForegroundWindow` 那一套，也不要 `SendInput`。
- `shot` 走 **Windows.Graphics.Capture 窗口项**（`source:"wgc"`）：直接抓目标窗口自己的画面，
  **不得从屏幕 DC 抓**（不读桌面像素、不用 gdigrab、不用 `BitBlt(GetDC(NULL))`）。
  老系统降级到 `PrintWindow(PW_RENDERFULLCONTENT)`，响应里会标 `"source":"printwindow"`。
- **窗口截屏拿不到 DWM 材质**（acrylic/Mica/圆角是窗口之下的独立合成层，WGC 窗口项与 PrintWindow 都不含）。
  所以背景材质**只能人眼确认**，不要为了"抓材质"去截整屏——那会把用户桌面的其他内容带进来。
- `state.windowRect` 是**含阴影外框**的物理像素（宽 = 逻辑×DPI + 22，高 = 逻辑×DPI + 11），写布局断言或裁剪时记得减掉。

## 3. 构建与验证

```powershell
.\scripts\rust-build.ps1                 # debug 构建（自动导入 vcvars64 + 限流）
.\scripts\rust-build.ps1 -SelfTest       # 构建 + 自检
.\scripts\rust-build.ps1 -Release        # release
.\target\debug\bosun-dev.exe --self-test     # 必须输出 SELF-TEST: ALL PASSED，退出码 0
```

- **不导入 vcvars64 就会 `LNK1104: 无法打开文件 msvcrt.lib`**。`scripts/msvc-env.ps1` 是唯一入口，不要绕过。
- **限流**：`CARGO_BUILD_JOBS=4` + 进程 BelowNormal。GPUI 的 debug 构建很重，本机是用户日常使用的机器。
- 新增 crate 要写进 `Cargo.toml` 的 `members`；新增 UI 模块要真正接入 `bosun-ui`，不要留注释占位。
- GPUI 锁 `=0.3.0`：pre-1.0，升级必须单开任务并重跑全部验收（ADR 0014）。

## 4. 文档与提交

- **只有用户明确要求发版时，才允许修改版本号。** 讨论版本规划、合并功能、开发、测试或构建均不授权升版或预改版本号。工作区版本、锁文件中的项目版本和界面显示版本均遵守此约定。

- 决策写 ADR（`docs/adr/`），坑与操作手册写 `docs/dev-notes.md`，子系统细节写 `docs/notes-*.md`
  （M0 的实测结论在 `docs/notes-rust-m0.md`）。
- 代码坚持 Code as Document：注释讲"为什么"和约束；不要复述代码，不留 TODO/调试输出。
- 提交信息说清"做了什么 + 怎么验证的"；不要提交 `target/`、`dist/`。

## 5. 上下文纪律

- 上下文到 70% 就要准备 compact；大文件用 grep 定位 + `read` 的 offset/limit，不要整文件灌入。
- 截图、日志只取需要的那几行/那几张；`state` 断言优先于看图。
