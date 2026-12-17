<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Windows 11 file manager and workspace"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="../README.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/zh-CN-inactive-dark.svg"><img src="../assets/readme/languages/zh-CN-inactive-light.svg" alt="简体中文" height="30"></picture></a>
  <a href="README.en-US.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/en-US-active-dark.svg"><img src="../assets/readme/languages/en-US-active-light.svg" alt="English" height="30"></picture></a>
  <a href="README.ja-JP.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ja-JP-inactive-dark.svg"><img src="../assets/readme/languages/ja-JP-inactive-light.svg" alt="日本語" height="30"></picture></a>
  <a href="README.ko-KR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ko-KR-inactive-dark.svg"><img src="../assets/readme/languages/ko-KR-inactive-light.svg" alt="한국어" height="30"></picture></a>
  <a href="README.es-ES.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/es-ES-inactive-dark.svg"><img src="../assets/readme/languages/es-ES-inactive-light.svg" alt="Español" height="30"></picture></a>
  <a href="README.fr-FR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/fr-FR-inactive-dark.svg"><img src="../assets/readme/languages/fr-FR-inactive-light.svg" alt="Français" height="30"></picture></a>
  <a href="README.de-DE.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/de-DE-inactive-dark.svg"><img src="../assets/readme/languages/de-DE-inactive-light.svg" alt="Deutsch" height="30"></picture></a>
  <a href="README.ru-RU.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ru-RU-inactive-dark.svg"><img src="../assets/readme/languages/ru-RU-inactive-light.svg" alt="Русский" height="30"></picture></a>
</p>
<!-- languages:end -->

[![Rust](https://img.shields.io/badge/Rust-stable-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/GPUI-0.3.0-4A86E8)](https://gpui.rs/)
[![Platform](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)](#build)
[![Status](https://img.shields.io/badge/status-v1.0.0--alpha.1-orange)](#status)
[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

<p>
  <a href="#screenshots">Screenshots</a> · <a href="#features">Features</a> · <a href="#build">Build</a> · <a href="#packaging-and-ci">Packaging and CI</a> · <a href="#docs">Docs</a> · <a href="#star-history">Star History</a> · <a href="#license">License</a>
</p>

</div>

## Screenshots

<table>
  <tr>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-light.png" alt="Bosun light theme with a Mica backdrop">
      <br><sub><b>Light · Mica</b></sub>
    </td>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-dark.png" alt="Bosun dark theme with a Mica backdrop">
      <br><sub><b>Dark · Mica</b></sub>
    </td>
  </tr>
</table>


> Screenshots use a demo directory and a temporary demo gradient wallpaper; Mica is rendered by Windows while the window is active.
## Status

The Rust rewrite is at **v1.0.0-alpha.1**. File browsing, Windows Shell integration, the split-pane workspace, preview, settings, and the Windows build and packaging workflows are implemented. The previous Qt 6 / C++20 version is available on [Releases](https://github.com/Crequency/Bosun/releases) and in repository history at tag `v0.3.1`.

## Features

- **Workspace:** a VS Code-style layout with tabs, nested split panes, a folder tree, a preview sidebar, and a command palette (`Ctrl+Shift+P`). Includes detail and icon views, This PC, Recycle Bin, session restore, and per-folder view settings.
- **Windows integration:** frameless window with Snap Layouts and Mica, acrylic, or solid backdrops; Windows Shell actions in the context menu, file icons and thumbnails, drag and drop, and a file-operation queue.
- **Preview and editing:** WebView2 powers sidebar previews and central viewer tabs for images, PDFs, audio, and video. PDFs render through Windows PDF APIs; text and diffs use an offline Monaco editor. These views require the WebView2 Runtime.
- **Search:** global and folder-scoped results via Everything IPC. Search requires Everything 1.4.1 or newer with IPC enabled.
- **Git and settings:** source control sidebar, commit history, and diffs (requires `git.exe` on `PATH`); a standalone settings window (`Ctrl+,`) and system, light, or dark appearance.

## Build

Prerequisites: **Rust 1.100 or newer (MSVC toolchain)** — GPUI 0.3.0 uses `std::mem::DropGuard`, which is unstable on older compilers (e.g. 1.98 fails with E0658) — **Visual Studio Build Tools** (any edition with the C++ workload), and a **Windows 11 SDK** with `fxc.exe` for GPUI's Direct3D 11 shaders.

```powershell
.\scripts\rust-build.ps1              # debug build (imports vcvars64, limits to -j 4)
.\scripts\rust-build.ps1 -SelfTest    # build + self-test
.\scripts\rust-build.ps1 -Release     # release build
```

Run an isolated development instance against a scratch directory:

```powershell
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
```

`--path` selects the scratch data directory and disables session persistence by default. `--debug-pipe` exposes a line-delimited JSON protocol for state inspection and UI automation. See [bridge.rs](../crates/bosun-app/src/bridge.rs) for the command list and [AGENTS.md](../AGENTS.md) for test isolation and automation rules.

## Packaging and CI

Run `.\scripts\package.ps1` to build and self-test the release, then write a portable ZIP and an Inno Setup 6 installer to `dist\`. Use `-SkipInstaller` for just the ZIP.
[CI](../.github/workflows/ci.yml) runs on every push to `main`: unit tests, release packaging, and uploads the installer and portable ZIP as the `bosun-release` artifact. Pushing a tag matching `v<Cargo.toml version>` (for example `v1.0.0-alpha.1`) runs the [release workflow](../.github/workflows/release.yml), which validates the tag against the workspace version, reuses that commit's CI artifact, and publishes the GitHub Release (marked prerelease for versions with a suffix).

## Project layout

```
crates/bosun-core/     Location URIs, directory model, layout, settings, session, undo model
crates/bosun-win/      Win32/COM, Shell operations, window chrome, Everything and Git adapters
crates/bosun-preview/ WebView2 hosts, PDF rendering, local asset and media routing
crates/bosun-ui/      GPUI workspace, file panels, search, Git views, settings
crates/bosun-app/     CLI, window startup, debug bridge, self-test
web/preview/          Sidebar preview and central viewer front ends
docs/                 ADRs, development notes, and historical plans
```

## Docs

- [ADR 0015](../docs/adr/0015-vscode-shell-layout.md) — workspace layout and navigation
- [ADR 0014](../docs/adr/0014-rust-gpui-rewrite.md) — why Bosun moved to Rust and GPUI
- [Rust rewrite plan](../docs/plan-rust-rewrite.md) — original milestones and design
- [Rust packaging notes](../docs/notes-rust-m6.md) — release build and packaging details
- [Qt handoff](../docs/handoff.md) — historical implementation and interaction specs
- [Windows workflow validation](../docs/notes-windows-workflows.md) — acceptance script and measured baseline
- [Contributing](../CONTRIBUTING.md) — build, test isolation, and pull-request expectations
- [Security policy](../SECURITY.md) — how to report vulnerabilities privately

## Star History

<a href="https://star-history.com/#Crequency/Bosun&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date" alt="Bosun Star History">
  </picture>
</a>

## License

Bosun is licensed under the **GNU General Public License v3.0 or later** (GPL-3.0-or-later) — see [LICENSE](../LICENSE) for the full text.

**Commercial licensing.** An additional **commercial license is available from Crequency** for use cases that cannot comply with the GPL. Contact Crequency (https://github.com/Crequency) to obtain an additional license.

Third-party components remain under their own licenses — see [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).

<div align="center">
<br>
<sub>Bosun · Windows 11 file manager and workspace · © 2026 Crequency</sub>
</div>
