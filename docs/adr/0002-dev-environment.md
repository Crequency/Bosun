# ADR 0002 — 开发环境：宿主原生 + 项目内自包含工具链（不采用容器）

- 状态：已接受
- 日期：2026-10-20
- 关联：ADR 0001

## 背景

评估"能否全程在 Docker 容器内开发 Qt 应用、把产物映射到宿主测试"。

## 实测结论

本机（Windows 11 26200 / Docker 29.7.2 / WSL2 后端）实测：

    DISPLAY=[]              # 无 X11
    WAYLAND=[]              # WSLg 的 socket 不进容器 namespace
    /tmp/.X11-unix          No such file or directory
    /dev/dri                No such file or directory   # 无 GPU

因此容器内：

1. 构建产物是 Linux ELF，宿主 Windows 无法执行（PE/ELF 不兼容）；
2. 即使构建 Linux 版，也没有任何图形输出通道；
3. Windows 容器基底为 Server Core，不含桌面窗口站，GUI 无法显示；
4. 最关键：OLE 拖放、CF_HDROP 剪贴板、IContextMenu、IPreviewHandler 等
   Win32 Shell COM 在容器内不存在，Wine 的实现不能作为验收依据。

## 决策

采用「宿主原生构建 + 项目内自包含工具链」：

- Qt 6.8.3 (win64_mingw) 与 MinGW 13.1 安装在 <repo>/.toolchain/
- Python venv 同样位于 .toolchain/venv（仅用于 aqtinstall）
- 环境通过 scripts/env.ps1 注入**当前 PowerShell 进程**，不写系统/用户环境变量
- 删除 .toolchain/ 即可完全回滚

不使用容器。容器仅在将来做 Linux 版或 CI 静态检查时考虑。

## 后果

- 交付即用，无全局污染，可随仓库迁移（工具链不入版本库）。
- 首次引导需下载约 1.2 GB（模板提供多镜像回退）。
- Windows 相关验收必须在宿主执行。
