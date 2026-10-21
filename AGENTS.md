# AGENTS.md — Bosun 协作约定（人和 AI 都读）

> 本文件是**硬约定**清单，不是建议。改动实现前先读，违反的条目会被要求返工。

## 0. 每轮对话收尾：必须把开发实例留在运行状态（最高优先级）

**用户会在每轮对话结束后亲自看界面。所以每次交付前必须做到：**

1. 构建最新代码：`. .\scripts\env.ps1; cmake --preset debug; cmake --build --preset debug`；
2. 用 debug preset 的产物启动开发实例，**并且不要关掉它**：
   ```powershell
   Start-Process .\build\debug\bin\Bosun.exe -WorkingDirectory D:\Projects\Crequency\Bosun
   ```
3. 把窗口置到前台（`SetForegroundWindow` 跨进程常静默失败，先发一次 Alt 再置前，或直接 `[Microsoft.VisualBasic.Interaction]::AppActivate($pid)`）；
4. 回复里给出**当前进程号**，并用一句话说明这轮界面上能看什么、去哪点。

不要用 `--screenshot` 代替真实实例：`--screenshot` 会在 1.5s 后自己退出，且抓不到原生子窗口。
自动化验证可以杀进程，但**交付前必须重新起一个并留着**。

## 1. 语言

- 面向用户的回复、计划、总结、提交信息、文档：**简体中文**。
- 代码标识符、命令、路径、日志、API 名保持原文。

## 2. 测试隔离（安全红线）

- 任何自动化 UI 操作（点击、拖拽、删除、重命名）**只允许在 `D:\Temp\Bosun-Test\`** 内进行；该目录已备夹具，可随意破坏。
- 启动测试实例必须带 `--path D:\Temp\Bosun-Test`：会跳过会话读写，不污染真实布局。
- **绝不在工作区 `D:\Projects\Crequency\Bosun` 上跑会改文件系统的自动化流程**——一次误点就可能删掉源码。

## 3. UI 自动化：走应用内调试接口，不要抢鼠标

```powershell
Start-Process .\build\debug\bin\Bosun.exe -ArgumentList @('--path','D:\Temp\Bosun-Test','--debug-pipe','bosun-dev') -PassThru
.\scripts\ui.ps1 -Pipe bosun-dev -Command @('{"cmd":"state"}','{"cmd":"click","x":420,"y":380}','{"cmd":"shot","path":"D:/Temp/Bosun-Test/x.png"}')
```

- 可用命令：`state / click / press / release / move / drag / key / type / resize / shot / ping / quit`（详见 `src/dev/debug_bridge.h`）。
- 事件直接注入窗口事件链，**不需要前台、不移动系统光标**；坐标是窗口内逻辑像素。
- 禁止再用 `SetCursorPos` + `mouse_event` + `SetForegroundWindow` 那一套。
- `shot` 与 `--screenshot` 都走 `grabWindow`，**抓不到原生子窗口**（预览宿主）；这类验证必须屏幕抓取，且注意 `scripts/capture.ps1` 不感知 DPI（150% 会截偏）。

## 4. 构建与验证

```powershell
. .\scripts\env.ps1                      # 必须点号 source，只影响当前进程
cmake --preset debug; cmake --build --preset debug
.\build\debug\bin\Bosun.exe --self-test  # 文件操作自测，必须 ALL PASSED
```

- 重新链接前必须先关掉运行中的 Bosun（Windows 锁 exe，否则 `Permission denied`）。
- 新增 `src/**/*.cpp|h` 不用改 CMake（`CONFIGURE_DEPENDS` glob）；新增 QML 组件要加进 `CMakeLists.txt` 的 `QML_FILES`，否则报 `X is not a type`，新增静态资源加 `RESOURCES`。
- 程序是 WIN32 子系统：看日志需要 `$env:QT_ASSUME_STDERR_HAS_CONSOLE=1` + `Start-Process -RedirectStandardError`。
- 并行开发时每个工作流用自己的 preset（`agent-search` / `agent-preview` / `agent-mica` / `agent-icon`），不要共用 `build/debug`。

## 5. 文档与提交

- 决策写 ADR（`docs/adr/`），坑与操作手册写 `docs/dev-notes.md`，子系统细节写 `docs/notes-*.md`。
- 代码坚持 Code as Document：头文件讲"为什么"和约束；`.cpp` 里不要复述代码，不留 TODO/调试输出。
- 提交信息用中文，说清"做了什么 + 怎么验证的"；不要提交 `build/`、`.toolchain/`。

## 6. 上下文纪律

- 上下文到 70% 就要准备 compact；大文件用 grep 定位 + `read` 的 offset/limit，不要整文件灌入。
- 截图、日志只取需要的那几行/那几张；`state` 断言优先于看图。
