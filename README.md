<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/banner-dark.svg"><img src="assets/readme/banner-light.svg" alt="Bosun — Windows 11 的文件管理器与工作台"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="README.md">简体中文</a> ·
  <a href="readme/README.en-US.md">English</a> ·
  <a href="readme/README.ja-JP.md">日本語</a> ·
  <a href="readme/README.ko-KR.md">한국어</a> ·
  <a href="readme/README.es-ES.md">Español</a> ·
  <a href="readme/README.fr-FR.md">Français</a> ·
  <a href="readme/README.de-DE.md">Deutsch</a> ·
  <a href="readme/README.ru-RU.md">Русский</a>
</p>
<!-- languages:end -->

<p>Bosun 是一个面向 Windows 11 的原生文件管理器。把文件、预览、搜索和 Git 放在可切换的命名工作区里。</p>

<p><a href="https://github.com/Crequency/Bosun/releases/tag/v1.0.0-alpha.1"><strong>下载 Windows Alpha · v1.0.0-alpha.1</strong></a> · <a href="docs/getting-started.md">安装与校验</a> · <a href="https://github.com/Crequency/Bosun/issues/new?template=bug_report.yml">问题反馈</a></p>

[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

</div>

![Bosun 的 Studio 工作区，显示两个独立分栏和图片预览](docs/images/screenshot-workspace.png)

[浅色截图](docs/images/screenshot-light.png)

## 快速开始

解压便携 ZIP 后运行 `bosun.exe`，或运行安装器。当前发布面向 Windows 11 x64，应用界面为简体中文。

WebView2 Runtime 用于预览和 Monaco。Everything 用于索引搜索，Git 工作区需要系统 PATH 中的 `git.exe`。

## 特性

- **工作区**：命名工作区记住嵌套分栏、独立标签页和当前布局。目录树、预览侧栏、命令面板（`Ctrl+Shift+P`）与按文件夹的视图设置都随手可用。
- **Windows 集成**：无边框窗口与 Snap Layouts、Mica / 亚克力 / 纯色背景；右键菜单包含 Windows Shell 动作；Shell 图标与缩略图；拖放以及文件操作队列。
- **预览与编辑**：WebView2 驱动侧栏预览与中央查看页签——图片、PDF、音频、视频。PDF 通过 Windows PDF API 渲染；文本与 diff 使用离线的 Monaco 编辑器。这些视图需要安装 WebView2 Runtime。
- **搜索**：通过 Everything IPC 提供全局与文件夹内搜索。需要 Everything 1.4.1 或更新版本，并启用 IPC。
- **Git 与设置**：源码管理侧栏、提交历史与 diff（需要 `git.exe` 在 `PATH` 中）；独立设置窗口（`Ctrl+,`）以及跟随系统 / 浅色 / 深色外观。

[开发指南](docs/development.md) · [文档](docs/README.md) · [贡献指南](CONTRIBUTING.md) · [安全报告](SECURITY.md)

## 许可证

Bosun 依据 **GNU General Public License v3.0 or later**（GPL-3.0-or-later）发布——完整文本见 [LICENSE](LICENSE)。

**商业授权。** 如果你的使用场景无法满足 GPL 条款，可以向 Crequency 获取**额外的商业许可**：请通过 https://github.com/Crequency 联系 Crequency。

第三方组件保留各自的许可证——见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
