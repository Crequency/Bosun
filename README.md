<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/banner-dark.svg"><img src="assets/readme/banner-light.svg" alt="Bosun — Windows 11 的文件管理器与工作台"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="README.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/languages/zh-CN-active-dark.svg"><img src="assets/readme/languages/zh-CN-active-light.svg" alt="简体中文" height="30"></picture></a>
  <a href="readme/README.en-US.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/languages/en-US-inactive-dark.svg"><img src="assets/readme/languages/en-US-inactive-light.svg" alt="English" height="30"></picture></a>
  <a href="readme/README.ja-JP.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/languages/ja-JP-inactive-dark.svg"><img src="assets/readme/languages/ja-JP-inactive-light.svg" alt="日本語" height="30"></picture></a>
  <a href="readme/README.ko-KR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/languages/ko-KR-inactive-dark.svg"><img src="assets/readme/languages/ko-KR-inactive-light.svg" alt="한국어" height="30"></picture></a>
  <a href="readme/README.es-ES.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/languages/es-ES-inactive-dark.svg"><img src="assets/readme/languages/es-ES-inactive-light.svg" alt="Español" height="30"></picture></a>
  <a href="readme/README.fr-FR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/languages/fr-FR-inactive-dark.svg"><img src="assets/readme/languages/fr-FR-inactive-light.svg" alt="Français" height="30"></picture></a>
  <a href="readme/README.de-DE.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/languages/de-DE-inactive-dark.svg"><img src="assets/readme/languages/de-DE-inactive-light.svg" alt="Deutsch" height="30"></picture></a>
  <a href="readme/README.ru-RU.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/languages/ru-RU-inactive-dark.svg"><img src="assets/readme/languages/ru-RU-inactive-light.svg" alt="Русский" height="30"></picture></a>
</p>
<!-- languages:end -->

[![Rust](https://img.shields.io/badge/Rust-stable-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/GPUI-0.3.0-4A86E8)](https://gpui.rs/)
[![Platform](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)](#构建)
[![Status](https://img.shields.io/badge/status-v1.0.0--alpha.1-orange)](#状态)
[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

<p>
  <a href="#截图">截图</a> · <a href="#特性">特性</a> · <a href="#构建">构建</a> · <a href="#打包与-ci">打包与 CI</a> · <a href="#文档">文档</a> · <a href="#star-history">Star History</a> · <a href="#许可证">许可证</a>
</p>

</div>

## 截图

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/images/screenshot-light.png" alt="Bosun 浅色主题 · 云母（Mica）背景">
      <br><sub><b>浅色 · 云母（Mica）</b></sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/images/screenshot-dark.png" alt="Bosun 深色主题 · 云母（Mica）背景">
      <br><sub><b>深色 · 云母（Mica）</b></sub>
    </td>
  </tr>
</table>


> 截图使用演示目录和演示用的渐变壁纸；云母材质在窗口处于活动状态时呈现。
## 状态

Rust 重写版当前为 **v1.0.0-alpha.1**。文件浏览、Windows Shell 集成、分栏工作区、预览、设置以及 Windows 构建与打包流程均已实现。上一代 Qt 6 / C++20 版本可在 [Releases](https://github.com/Crequency/Bosun/releases) 与仓库历史 tag `v0.3.1` 中找到。

## 特性

- **工作区**：VS Code 风格的布局——页签、嵌套分栏、目录树、预览侧栏与命令面板（`Ctrl+Shift+P`）。包含详情与图标视图、此电脑、回收站、会话恢复以及按文件夹的视图设置。
- **Windows 集成**：无边框窗口与 Snap Layouts、Mica / 亚克力 / 纯色背景；右键菜单包含 Windows Shell 动作；Shell 图标与缩略图；拖放以及文件操作队列。
- **预览与编辑**：WebView2 驱动侧栏预览与中央查看页签——图片、PDF、音频、视频。PDF 通过 Windows PDF API 渲染；文本与 diff 使用离线的 Monaco 编辑器。这些视图需要安装 WebView2 Runtime。
- **搜索**：通过 Everything IPC 提供全局与文件夹内搜索。需要 Everything 1.4.1 或更新版本，并启用 IPC。
- **Git 与设置**：源码管理侧栏、提交历史与 diff（需要 `git.exe` 在 `PATH` 中）；独立设置窗口（`Ctrl+,`）以及跟随系统 / 浅色 / 深色外观。

## 构建

前置条件：**Rust 1.100 或更新（MSVC 工具链）**——GPUI 0.3.0 使用了 `std::mem::DropGuard`，更旧的编译器（如 1.98）会报 E0658——**Visual Studio Build Tools**（任意版本，需安装 C++ 工作负载），以及带 `fxc.exe` 的 **Windows 11 SDK**（用于编译 GPUI 的 Direct3D 11 shader）。

```powershell
.\scripts\rust-build.ps1              # debug 构建（导入 vcvars64，限 -j 4）
.\scripts\rust-build.ps1 -SelfTest    # 构建 + 自检
.\scripts\rust-build.ps1 -Release     # release 构建
```

在隔离的临时目录上运行开发实例：

```powershell
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
```

`--path` 指定临时数据目录并默认关闭会话持久化；`--debug-pipe` 暴露一行一个 JSON 的调试协议，用于状态检查与 UI 自动化。命令列表见 [bridge.rs](crates/bosun-app/src/bridge.rs)，测试隔离与自动化规则见 [AGENTS.md](AGENTS.md)。

## 打包与 CI

运行 `.\scripts\package.ps1` 会构建 release 并自检，然后写出一份便携 ZIP 与 Inno Setup 6 安装器到 `dist\`；`-SkipInstaller` 可只出 ZIP。
[CI](.github/workflows/ci.yml) 在每次 push 到 `main` 时运行：单元测试、release 打包，并把安装器与便携 ZIP 作为 `bosun-release` artifact 上传。推送形如 `v<Cargo.toml version>` 的 tag（例如 `v1.0.0-alpha.1`）会运行 [release workflow](.github/workflows/release.yml)：校验 tag 与 workspace 版本一致、复用该提交的 CI artifact，并发布 GitHub Release（带后缀的版本标记为 prerelease）。

## 项目结构

```
crates/bosun-core/     Location URI、目录模型、布局、设置、会话与撤销模型
crates/bosun-win/      Win32/COM、Shell 操作、窗口外观、Everything 与 Git 适配
crates/bosun-preview/ WebView2 宿主、PDF 渲染、本地资源与媒体路由
crates/bosun-ui/       GPUI 工作区、文件列表、搜索、Git 视图与设置
crates/bosun-app/      CLI、窗口启动、调试桥与自检
web/preview/           侧栏预览与中央查看器的前端
docs/                  ADR、开发笔记与历史计划
```

## 文档

- [ADR 0015](docs/adr/0015-vscode-shell-layout.md) — 工作区布局与导航
- [ADR 0014](docs/adr/0014-rust-gpui-rewrite.md) — 为什么从 Qt 迁到 Rust + GPUI
- [Rust 重写计划](docs/plan-rust-rewrite.md) — 最初的里程碑与设计
- [Rust 打包笔记](docs/notes-rust-m6.md) — release 构建与打包细节
- [Qt 交接文档](docs/handoff.md) — 历史实现与交互规格
- [Windows 工作流验证](docs/notes-windows-workflows.md) — 验收脚本与实测基线
- [贡献指南](CONTRIBUTING.md) — 构建、测试隔离与 PR 约定
- [安全策略](SECURITY.md) — 如何私密地报告漏洞

## Star History

<a href="https://star-history.com/#Crequency/Bosun&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date" alt="Bosun Star History">
  </picture>
</a>

## 许可证

Bosun 依据 **GNU General Public License v3.0 or later**（GPL-3.0-or-later）发布——完整文本见 [LICENSE](LICENSE)。

**商业授权。** 如果你的使用场景无法满足 GPL 条款，可以向 Crequency 获取**额外的商业许可**：请通过 https://github.com/Crequency 联系 Crequency。

第三方组件保留各自的许可证——见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。

<div align="center">
<br>
<sub>Bosun · Windows 11 的文件管理器与工作台 · © 2026 Crequency</sub>
</div>
