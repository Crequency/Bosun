<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Dateimanager und Arbeitsumgebung für Windows 11"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="../README.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/zh-CN-inactive-dark.svg"><img src="../assets/readme/languages/zh-CN-inactive-light.svg" alt="简体中文" height="30"></picture></a>
  <a href="README.en-US.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/en-US-inactive-dark.svg"><img src="../assets/readme/languages/en-US-inactive-light.svg" alt="English" height="30"></picture></a>
  <a href="README.ja-JP.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ja-JP-inactive-dark.svg"><img src="../assets/readme/languages/ja-JP-inactive-light.svg" alt="日本語" height="30"></picture></a>
  <a href="README.ko-KR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ko-KR-inactive-dark.svg"><img src="../assets/readme/languages/ko-KR-inactive-light.svg" alt="한국어" height="30"></picture></a>
  <a href="README.es-ES.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/es-ES-inactive-dark.svg"><img src="../assets/readme/languages/es-ES-inactive-light.svg" alt="Español" height="30"></picture></a>
  <a href="README.fr-FR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/fr-FR-inactive-dark.svg"><img src="../assets/readme/languages/fr-FR-inactive-light.svg" alt="Français" height="30"></picture></a>
  <a href="README.de-DE.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/de-DE-active-dark.svg"><img src="../assets/readme/languages/de-DE-active-light.svg" alt="Deutsch" height="30"></picture></a>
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
  <a href="#screenshots">Screenshots</a> · <a href="#funktionen">Funktionen</a> · <a href="#build">Build</a> · <a href="#paketierung-und-ci">Paketierung und CI</a> · <a href="#dokumentation">Dokumentation</a> · <a href="#star-history">Star History</a> · <a href="#lizenz">Lizenz</a>
</p>

</div>

## Screenshots

<table>
  <tr>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-light.png" alt="Bosun im hellen Design mit Mica-Hintergrund">
      <br><sub><b>Hell · Mica</b></sub>
    </td>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-dark.png" alt="Bosun im dunklen Design mit Mica-Hintergrund">
      <br><sub><b>Dunkel · Mica</b></sub>
    </td>
  </tr>
</table>


> Die Screenshots verwenden einen Demo-Ordner und ein temporäres Verlaufs-Hintergrundbild; Mica wird nur bei aktiven Fenstern angezeigt.
## Status

Die Neufassung in Rust steht bei **v1.0.0-alpha.1**. Dateinavigation, Windows-Shell-Integration, der Arbeitsbereich mit geteilten Bereichen, die Vorschau, die Einstellungen sowie die Windows-Build- und Paketierungsabläufe sind umgesetzt. Die frühere Qt-6- / C++20-Version finden Sie unter [Releases](https://github.com/Crequency/Bosun/releases) und im Repository-Verlauf unter dem Tag `v0.3.1`.

## Funktionen

- **Arbeitsbereich:** ein VS-Code-artiges Layout mit Tabs, verschachtelten geteilten Bereichen, Ordnerbaum, Vorschau-Seitenleiste und Befehlspalette (`Ctrl+Shift+P`). Enthält Detail- und Symbolansicht, Dieser PC, Papierkorb, Sitzungswiederherstellung und ansichtseinstellungen pro Ordner.
- **Windows-Integration:** rahmenloses Fenster mit Snap Layouts und Mica-, Acryl- oder einfarbigem Hintergrund; Windows-Shell-Aktionen im Kontextmenü, Shell-Symbole und Miniaturbilder, Drag & Drop und eine Dateivorgangswarteschlange.
- **Vorschau und Bearbeitung:** WebView2 versorgt die Vorschau in der Seitenleiste und die zentralen Viewer-Tabs für Bilder, PDFs, Audio und Video. PDFs werden über die Windows-PDF-APIs gerendert; Text und Diffs nutzen einen Offline-Monaco-Editor. Diese Ansichten erfordern die WebView2-Runtime.
- **Suche:** globale und ordnerbezogene Ergebnisse über Everything IPC. Die Suche erfordert Everything 1.4.1 oder neuer mit aktiviertem IPC.
- **Git und Einstellungen:** Quellcodeverwaltung in der Seitenleiste, Commit-Verlauf und Diffs (erfordert `git.exe` im `PATH`); eigenständiges Einstellungsfenster (`Ctrl+,`) sowie System-, helles oder dunkles Erscheinungsbild.

## Build

Voraussetzungen: **Rust 1.100 oder neuer (MSVC-Toolchain)** — GPUI 0.3.0 nutzt `std::mem::DropGuard`, das auf älteren Compilern instabil ist (z. B. schlägt 1.98 mit E0658 fehl) — **Visual Studio Build Tools** (jede Edition mit der C++-Workload) und ein **Windows 11 SDK** mit `fxc.exe` für die Direct3D-11-Shader von GPUI.

```powershell
.\scripts\rust-build.ps1              # Debug-Build (importiert vcvars64, begrenzt auf -j 4)
.\scripts\rust-build.ps1 -SelfTest    # Build + Selbsttest
.\scripts\rust-build.ps1 -Release     # Release-Build
```

Starten Sie eine isolierte Entwicklungsinstanz mit einem Temporärverzeichnis:

```powershell
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
```

`--path` wählt das Temporärverzeichnis für Daten und deaktiviert standardmäßig die Sitzungsspeicherung. `--debug-pipe` stellt ein zeilengetrenntes JSON-Protokoll zur Zustandsprüfung und UI-Automatisierung bereit. Die Befehlsliste steht in [bridge.rs](../crates/bosun-app/src/bridge.rs); die Regeln zur Testisolierung und Automatisierung in [AGENTS.md](../AGENTS.md).

## Paketierung und CI

Führen Sie `.\scripts\package.ps1` aus, um den Release-Build zu erstellen und selbst zu testen; das Skript schreibt ein portables ZIP und einen Inno-Setup-6-Installer nach `dist\`. Mit `-SkipInstaller` erzeugen Sie nur das ZIP.
[CI](../.github/workflows/ci.yml) läuft bei jedem Push auf `main`: Unit-Tests, Release-Paketierung, und lädt Installer und portables ZIP als Artefakt `bosun-release` hoch. Das Pushen eines Tags entsprechend `v<Cargo.toml version>` (zum Beispiel `v1.0.0-alpha.1`) startet den [Release-Workflow](../.github/workflows/release.yml), der das Tag gegen die Workspace-Version prüft, das CI-Artefakt dieses Commits wiederverwendet und die GitHub Release veröffentlicht (Versionen mit Suffix werden als Prerelease markiert).

## Projektstruktur

```
crates/bosun-core/     Standort-URIs, Verzeichnismodell, Layout, Einstellungen, Sitzung, Undo-Modell
crates/bosun-win/      Win32/COM, Shell-Operationen, Fenster-Erscheinungsbild, Everything- und Git-Adapter
crates/bosun-preview/  WebView2-Hosts, PDF-Rendering, lokales Asset- und Medien-Routing
crates/bosun-ui/       GPUI-Arbeitsbereich, Dateibereiche, Suche, Git-Ansichten, Einstellungen
crates/bosun-app/      CLI, Fensterstart, Debug-Brücke, Selbsttest
web/preview/           Frontends für Seitenleisten-Vorschau und zentralen Viewer
docs/                  ADRs, Entwicklungsnotizen und historische Pläne
```

## Dokumentation

- [ADR 0015](../docs/adr/0015-vscode-shell-layout.md) — Arbeitsbereich-Layout und Navigation
- [ADR 0014](../docs/adr/0014-rust-gpui-rewrite.md) — warum Bosun auf Rust und GPUI umgestiegen ist
- [Rust-Umschreibungsplan](../docs/plan-rust-rewrite.md) — ursprüngliche Meilensteine und Design
- [Rust-Paketierungsnotizen](../docs/notes-rust-m6.md) — Details zu Release-Build und Paketierung
- [Qt-Übergabedokument](../docs/handoff.md) — historische Implementierung und Interaktionsspezifikationen
- [Windows-Workflow-Validierung](../docs/notes-windows-workflows.md) — Abnahmeskript und gemessene Ausgangswerte
- [Mitwirkungsleitfaden](../CONTRIBUTING.md) — Build, Testisolation und Erwartungen an Pull Requests
- [Sicherheitsrichtlinie](../SECURITY.md) — wie Sie Sicherheitslücken vertraulich melden

## Star History

<a href="https://star-history.com/#Crequency/Bosun&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date" alt="Bosun Star History">
  </picture>
</a>

## Lizenz

Bosun steht unter der **GNU General Public License v3.0 or later** (GPL-3.0-or-later) — den vollständigen Text finden Sie in [LICENSE](../LICENSE).

**Kommerzielle Lizenz.** Für Anwendungsfälle, die die GPL nicht erfüllen können, bietet Crequency eine **zusätzliche kommerzielle Lizenz** an. Kontaktieren Sie Crequency unter https://github.com/Crequency.

Drittanbieter-Komponenten behalten ihre eigenen Lizenzen — siehe [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).

<div align="center">
<br>
<sub>Bosun · Dateimanager und Arbeitsumgebung für Windows 11 · © 2026 Crequency</sub>
</div>
