# 开发环境与构建（原 README 的开发部分，2026-10-28 迁移至此）

> 历史资料。当前 Rust 版的开发、构建和发布步骤请查阅[开发指南](development.md)。

> README 现在只保留项目介绍；构建/环境/验证这类开发细节集中在这里，
> 日常踩坑与验证手法见 [dev-notes.md](dev-notes.md)，决策见 [adr/](adr/)。

## 工具链

工具链**完全落在项目目录内**（`.toolchain/`，约 1.76 GB，不入版本库），不修改系统 PATH、注册表或用户环境变量。
删除 `.toolchain/` 即可完全回滚。

| 组件 | 版本 | 位置 |
|---|---|---|
| Qt | 6.8.3 (win64_mingw) | `.toolchain/qt/6.8.3/mingw_64` |
| MinGW-w64 | 13.1.0 | `.toolchain/qt/Tools/mingw1310_64` |
| CMake | 4.4.4（系统） | — |
| Ninja | 1.13.2（系统） | — |

换机器 / 换版本重新引导：

```powershell
.\scripts\bootstrap.ps1          # 首次，约 1.2 GB 下载
.\scripts\bootstrap.ps1 -Force   # 强制重装
```

## 构建与运行

```powershell
.\scripts\build.ps1              # 配置 + 构建（debug）
.\scripts\run.ps1                # 运行

# 或者手动：
. .\scripts\env.ps1              # 必须点号 source，只影响当前进程
cmake --preset debug
cmake --build --preset debug
.\build\debug\bin\Bosun.exe
```

并行开发时每个工作流用自己的 preset（`agent-search` / `agent-preview` / `agent-mica` / `agent-icon` / `agent-tab`），
不要共用 `build/debug`（Windows 会锁 exe）。

## 验证手段

| 手段 | 用法 |
|---|---|
| 文件操作自测 | `Bosun.exe --self-test`（必须 exit 0 / ALL PASSED） |
| UI 快照 | `Bosun.exe --screenshot build\ui.png` |
| 应用内调试接口 | `--debug-pipe <名字>` + `scripts\ui.ps1 -Pipe <名字> -Command @('{"cmd":"state"}')` |
| 测试隔离 | 所有自动化必须带 `--path D:\Temp\Bosun-Test`，绝不指向源码目录 |
| 演示钩子 | `--demo-menu` / `--demo-search <text>` / `--demo-preview <file>` / `--view icons` |

调试接口支持 `state / click / press / release / move / drag / key / type / resize / shot / ping / quit`，
事件直接注入窗口事件链，不抢系统鼠标、不要求窗口在前台。细节见 [dev-notes.md](dev-notes.md) 与 `src/dev/debug_bridge.h`。

## 目录结构（完整）

```
Bosun/
├─ .toolchain/          # 项目内工具链（Qt + MinGW，不入库）
├─ build/               # 构建产物（不入库）
├─ qml/                 # 全部 QML 类型（拍平，一个目录 = 一个 QML 模块）
├─ docs/
│  ├─ adr/              # 架构决策记录
│  ├─ images/           # README 用的界面截图
│  └─ dev-notes.md      # 开发笔记：构建 / 验证 / 踩坑（接手必读）
├─ scripts/             # bootstrap / env / build / run / ui / capture
├─ src/
│  ├─ core/             # 纯 C++ 逻辑（目录模型、页签、文件操作、剪贴板、会话、Everything 搜索）
│  ├─ platform/         # Windows 集成层（拖放 / 图标 / 缩略图 / 预览宿主 / 右键菜单 / Mica / 窗口壳）
│  └─ dev/              # 应用内调试接口
├─ Main.qml             # 主窗口
├─ FilePane.qml         # 文件窗格
├─ PaneArea.qml         # 分栏渲染与框选
├─ PreviewPanel.qml     # 预览面板
└─ CMakeLists.txt
```

## 已知事项 / 限制

- Qt 官方 MinGW 包使用 **msvcrt** 运行时，不能混用 UCRT 版 MinGW。
- Qt 6.10+ 的在线仓库目录结构变更，aqtinstall 3.3.0 尚不支持；当前锁定 6.8 LTS。
- Windows 原生集成（拖放、菜单、预览）只能在宿主验证，容器内不可测（见 ADR 0002）。
- 全盘搜索强依赖 Everything 服务；未安装/未运行时搜索不可用（见 ADR 0009）。
- 运行期杀掉 Everything 再拉起的自愈链路、Everything < 1.4.1 的 QUERYW 分支尚未实机验证。

## 文档索引

- [dev-notes.md](dev-notes.md)：构建/验证/测试隔离硬规则、踩坑记录、并行开发约定。
- [notes-search.md](notes-search.md)：Everything IPC 链路、两个实测坑、性能数字。
- [notes-preview.md](notes-preview.md)：原生预览宿主的 COM / DPI / z-order 细节与降级策略。
- [notes-iconfont.md](notes-iconfont.md)：图标字体来源与许可、码位表、加图标流程。
- [adr/](adr/)：架构决策记录。
