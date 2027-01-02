<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Windows 11 file manager and workspace"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="../README.md">简体中文</a> ·
  <a href="README.en-US.md">English</a> ·
  <a href="README.ja-JP.md">日本語</a> ·
  <a href="README.ko-KR.md">한국어</a> ·
  <a href="README.es-ES.md">Español</a> ·
  <a href="README.fr-FR.md">Français</a> ·
  <a href="README.de-DE.md">Deutsch</a> ·
  <a href="README.ru-RU.md">Русский</a>
</p>
<!-- languages:end -->

<p>Bosun is a native file manager for Windows 11. Organize files, previews, search and Git in named workspaces.</p>

<p><a href="https://github.com/Crequency/Bosun/releases/tag/v1.4.0"><strong>Download for Windows · v1.4.0</strong></a> · <a href="../docs/getting-started.md">Installation and verification</a> · <a href="https://github.com/Crequency/Bosun/issues/new?template=bug_report.yml">Report a bug</a></p>

[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

</div>

![Bosun Studio workspace with two splits and an image preview](../docs/images/screenshot-workspace.png)

[Light theme screenshot](../docs/images/screenshot-light.png)

## Get started

Extract the portable ZIP and run `bosun.exe`, or run the installer. This release targets Windows 11 x64. The app interface supports 12 languages and follows the Windows display language by default.

Previews and Monaco need WebView2 Runtime. Indexed search uses Everything, and the Git workspace needs `git.exe` on PATH.

## Features

- **Workspace:** a VS Code-style layout with tabs, nested split panes, a folder tree, a preview sidebar, and a command palette (`Ctrl+Shift+P`). Includes detail and icon views, This PC, Recycle Bin, session restore, and per-folder view settings.
- **Windows integration:** frameless window with Snap Layouts and Mica, acrylic, or solid backdrops; Windows Shell actions in the context menu, file icons and thumbnails, drag and drop, and a file-operation queue.
- **Preview and editing:** WebView2 powers sidebar previews and central viewer tabs for images, PDFs, audio, and video. PDFs render through Windows PDF APIs; text and diffs use an offline Monaco editor. These views require the WebView2 Runtime.
- **Search:** global and folder-scoped results via Everything IPC. Search requires Everything 1.4.1 or newer with IPC enabled.
- **Git and settings:** source control sidebar, commit history, and diffs (requires `git.exe` on `PATH`); a standalone settings window (`Ctrl+,`) and system, light, or dark appearance.

[Development guide](../docs/development.md) · [Docs](../docs/README.md) · [Contributing](../CONTRIBUTING.md) · [Security](../SECURITY.md)

## License

Bosun is licensed under the **GNU General Public License v3.0 or later** (GPL-3.0-or-later) — see [LICENSE](../LICENSE) for the full text.

**Commercial licensing.** An additional **commercial license is available from Crequency** for use cases that cannot comply with the GPL. Contact Crequency (https://github.com/Crequency) to obtain an additional license.

Third-party components remain under their own licenses — see [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).
