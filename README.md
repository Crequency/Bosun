<div align="center">

<img src="assets/logo/bosun-256.png" width="120" alt="Bosun logo" />

# Bosun

**A fast, native-feeling file manager for Windows 11 — built with Qt 6 and C++20.**

[![Qt](https://img.shields.io/badge/Qt-6.8.3-41CD52?logo=qt&logoColor=white)](https://www.qt.io/)
[![C++](https://img.shields.io/badge/C%2B%2B-20-00599C?logo=cplusplus&logoColor=white)](https://en.cppreference.com/w/cpp/20)
[![Platform](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)](#install)
[![Version](https://img.shields.io/badge/version-0.3.0-blue)](https://github.com/Crequency/Bosun/releases)
[![Docs](https://img.shields.io/badge/docs-dev--notes-informational)](docs/dev-notes.md)

</div>

Bosun is a Windows file manager that tries to feel like part of the operating system:
custom window chrome with Mica backdrop and native caption animations, split panes,
native shell context menus, `IPreviewHandler` document previews, and a Everything-powered
full-disk search that speaks the same query syntax you already know.

<!-- Screenshots -->

<div align="center">
  <img src="docs/images/main.png" width="800" alt="Bosun main window" />
  <br />
  <sub>Workspace with navigation sidebar, drive capacity, split panes and the preview sidebar</sub>
</div>

<div align="center">
  <table>
    <tr>
      <td align="center" width="50%">
        <img src="docs/images/split.png" width="100%" alt="Split panes" />
        <br /><sub>Split panes with resizable dividers</sub>
      </td>
      <td align="center" width="50%">
        <img src="docs/images/preview.png" width="100%" alt="Preview sidebar" />
        <br /><sub>Selection-aware preview: aggregate summary for mixed selections</sub>
      </td>
    </tr>
    <tr>
      <td align="center" colspan="2">
        <img src="docs/images/context-menu.png" width="300" alt="Context menu" />
        <br /><sub>Windows 11 style context menu (Shift for the classic shell menu)</sub>
      </td>
    </tr>
  </table>
</div>

## Features

### Windows-native by design

- **Mica backdrop** with wallpaper-adaptive panel opacity, native caption animations,
  Snap Layouts support and DWM rounded corners.
- **Windows 11 style context menu** drawn natively (owner-draw) with per-item icons, submenus and a
  top action bar; `Shift` + right click falls back to the classic shell menu.
- **`IPreviewHandler` integration** — PDFs and Office documents render inside the preview panel.
- **Shell drag & drop** (in and out), `CF_HDROP` clipboard with cut/copy semantics.
- **Shell icon overlays** for shortcuts and symlinks/junctions.

### Workspace

- **Split panes** — up to four, horizontal or vertical, nestable, with draggable dividers.
- **Tabs** with their own history, restored across sessions.
- **Right tool sidebar** with a persistent icon rail: preview now, more tools later.
- **Breadcrumb address bar** that collapses long paths and switches to an editable field on click.
- **Drive capacity** in the sidebar: used/total, percentage and a themed usage bar
  (accent color, amber above 85%, red above 95%).

### Preview

- **Multi-selection aware**: a single file shows details, a mixed selection shows a summary
  (count, total size, type breakdown), and an all-image selection becomes an image viewer
  you can flip through with the arrow keys.
- **Video frame previews** via `ffmpeg` (first frame, cached per path + mtime).
- **Big icons** for `.exe` / `.dll` / `.ico` / `.lnk` files.
- An eye marker in the list gutter shows which item is currently being previewed.

### Search

- **Everything-powered full-disk search** — Bosun is a thin client over the Everything IPC, so
  queries return in milliseconds and **the full Everything syntax works**:
  `*.pdf`, `ext:pdf`, `path:"D:\Projects" ext:exe`, `!temporary`, space-separated AND, regex.
- Results jump straight to the containing folder with the file selected.

### Everyday file management

- Details and icon views, column sorting, live name filtering.
- Copy / move / trash / rename / new folder / new file, with conflict-safe naming.
- Rubber-band selection that keeps working while the view auto-scrolls,
  with `Alt` to extend the selection across split panes.
- Smooth, self-drawn scrollbars in both views.

## Install

Bosun targets **Windows 11** (x64). Every tagged release ships two artifacts on the
[Releases](https://github.com/Crequency/Bosun/releases) page:

| Artifact | What it is |
|---|---|
| `Bosun-<version>-win64-setup.exe` | Installer (Inno Setup). Per-user install into `%LOCALAPPDATA%\Bosun`, no admin rights needed; you can switch to an all-users install in the wizard. |
| `Bosun-<version>-win64-portable.zip` | Portable build — unzip anywhere and run `Bosun.exe`. |

Everything and `ffmpeg` are **not** bundled: the installer's last page links to both (full-disk search needs Everything,
video frame previews need `ffmpeg` on `PATH`). Neither is required to start Bosun.

### Build from source

### Requirements

- Windows 11 (x64)
- [Qt 6.8 LTS](https://www.qt.io/download) for MinGW 64-bit and MinGW-w64 13.1
- CMake 3.24+ and Ninja
- [Everything](https://www.voidtools.com/) (optional but recommended: full-disk search requires it)
- `ffmpeg` on `PATH` (optional: video frame previews)

### Build and run

```powershell
git clone https://github.com/Crequency/Bosun.git
cd Bosun

. .\scripts\env.ps1          # point this shell at the local Qt + MinGW
cmake --preset debug
cmake --build --preset debug
.\build\debug\bin\Bosun.exe
```

If you do not have Qt installed, `scripts\bootstrap.ps1` downloads a project-local toolchain
(Qt + MinGW, ~1.2 GB) and never touches your system PATH.

### Verify

```powershell
.\build\debug\bin\Bosun.exe --self-test   # file operations smoke test, must exit 0
```

## How to Dev

```powershell
. .\scripts\env.ps1                  # required: Qt DLLs live in the project toolchain
cmake --preset debug                  # configure
cmake --build --preset debug          # build
.\build\debug\bin\Bosun.exe --self-test
```

**Automated UI testing** goes through an in-app debug pipe instead of synthetic system input —
no cursor hijacking, no need to keep the window focused:

```powershell
Start-Process .\build\debug\bin\Bosun.exe -ArgumentList @('--path','D:\Temp\Bosun-Test','--debug-pipe','bosun-dev')
.\scripts\ui.ps1 -Pipe bosun-dev -Command @('{"cmd":"state"}','{"cmd":"shot","path":"D:/Temp/shot.png"}')
```

New `src/**/*.cpp|h` files are picked up automatically (`CONFIGURE_DEPENDS`); new QML components must be
added to `QML_FILES` in `CMakeLists.txt`.

Read more:

- [docs/dev-setup.md](docs/dev-setup.md) — toolchain, presets, verification entry points
- [docs/dev-notes.md](docs/dev-notes.md) — hard rules, pitfalls, debugging recipes
- [docs/adr/](docs/adr/) — architecture decision records

## Structure

```
Bosun/
├─ src/
│  ├─ core/          # directory model, tabs, file operations, clipboard, session, search client
│  ├─ platform/      # Windows integration: chrome, Mica, shell menu, preview host, icons, drag & drop
│  └─ dev/           # in-app debug bridge
├─ qml/              # all QML types (one flat directory = one QML module)
│  ├─ Main.qml       # application window and workspace wiring
│  ├─ PaneArea.qml   # split tree rendering, dividers, rubber-band selection
│  ├─ FilePane.qml   # one pane: tabs, views, address bar, selection
│  ├─ PreviewPanel.qml / RightSidebar.qml / NavigationSidebar.qml
│  └─ Icons.qml / IconButton.qml / CaptionButton.qml / AboutDialog.qml / SmoothScrollBar.qml
└─ docs/             # ADRs, dev notes, screenshots
```

## Star History

<div align="center">
  <a href="https://star-history.com/#Crequency/Bosun&Date">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark" />
      <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=light" />
      <img src="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark" width="700" alt="Star history" />
    </picture>
  </a>
</div>

---

<div align="center">
  <sub>Built with Qt 6 / QML and C++20 · <a href="docs/adr/README.md">Architecture decisions</a> · <a href="docs/dev-notes.md">Dev notes</a></sub>
</div>
