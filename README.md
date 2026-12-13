<div align="center">

<img src="assets/logo/bosun-256.png" width="120" alt="Bosun logo" />

# Bosun

**A fast, native-feeling file manager for Windows 11 — being rewritten in Rust + GPUI.**

[![Rust](https://img.shields.io/badge/Rust-1.100-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/GPUI-0.3.0-4A86E8)](https://gpui.rs/)
[![Platform](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)](#build)
[![Status](https://img.shields.io/badge/status-v1.0.0--alpha-orange)](#status)

</div>

## Status

This branch is the **v1.0.0-alpha** line: a full rewrite on **Rust + GPUI** (decision record:
[ADR 0014](docs/adr/0014-rust-gpui-rewrite.md), plan: [plan-rust-rewrite.md](docs/plan-rust-rewrite.md)).

The previous Qt 6 / C++20 implementation reached **v0.3.1** and is available from
[Releases](https://github.com/Crequency/Bosun/releases); its source lives in this repository's
history (tag `v0.3.1`). Product decisions from the Qt line (native shell context menu, Mica /
frameless chrome, split-pane workspace, Location URI abstraction, a single WebView2 preview
surface) carry over unchanged — only the implementation is new.

| Milestone | Content | State |
|---|---|---|
| M0 | workspace, frameless window, acrylic backdrop, debug pipe | **done** |
| M1 | directory list, selection, views, session restore | next |
| M2 | shell integration: icons, context menu, drag & drop, file operations | planned |
| M3 | panes, tabs, sidebar, This PC / Recycle Bin | planned |
| M4 | preview subsystem (WebView2 surface, PDF, video) | planned |
| M5–M6 | settings, polish, packaging, CI | planned |

## Features (target)

### Windows-native by design
- Frameless window with self-drawn caption buttons, Snap Layouts, DWM rounded corners.
- Window background: platform acrylic (see `docs/notes-rust-m0.md` for why not DWM Mica yet).
- Native shell context menu (`IContextMenu`), shell drag & drop, icon overlays.

### Workspace
- Split panes (nestable, draggable dividers), tabs with their own history.
- Breadcrumb address bar, drive capacity in the sidebar.

### Preview
- A single WebView2 surface renders the preview tool stack (ADR 0013, inherited).
- PDF via Chromium, video via ffmpeg-backed decoding, image transforms.

### Search
- Thin client over the Everything IPC, full Everything query syntax.

## Build

Prerequisites: **Rust stable (MSVC toolchain)**, **Visual Studio Build Tools** (any edition with the
C++ workload) and a **Windows 11 SDK**. GPUI renders through Direct3D 11; release builds also need
`fxc.exe` from the SDK.

```powershell
.\scripts\rust-build.ps1              # debug build (imports vcvars64, limits to -j 4)
.\scripts\rust-build.ps1 -SelfTest    # build + self-test
.\scripts\rust-build.ps1 -Release     # release build
```

Run the development instance:

```powershell
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
```

`--debug-pipe` exposes a line-delimited JSON protocol over a named pipe
(`ping / state / resize / shot / quit` today); see `crates/bosun-app/src/bridge.rs`.

## Project layout

```
crates/bosun-core/      Location URI, path normalization, settings, session (no UI, unit-tested)
crates/bosun-win/       Win32/COM: DPI, DWM backdrop, GDI capture (grows into shell integration)
crates/bosun-preview/   WebView2 surface, PDF, video (M4)
crates/bosun-ui/        GPUI views: title bar, file panel, status bar, theme
crates/bosun-app/       binary: args, window, debug bridge, self-test
web/preview/            preview front-end served inside WebView2 (carried over from the Qt line)
docs/                   ADRs, dev notes, rewrite plan; docs/handoff.md is the technical handover
```

## Docs

- [docs/adr/0015-vscode-shell-layout.md](docs/adr/0015-vscode-shell-layout.md) — workspace layout and navigation in the Rust implementation
- [docs/handoff.md](docs/handoff.md) — technical handover of the Qt line + rewrite pointers
- [docs/plan-rust-rewrite.md](docs/plan-rust-rewrite.md) — milestones, crate layout, risks
- [docs/adr/0014-rust-gpui-rewrite.md](docs/adr/0014-rust-gpui-rewrite.md) — why the rewrite
- [docs/notes-rust-m0.md](docs/notes-rust-m0.md) — measured GPUI 0.3.0 API facts and traps
