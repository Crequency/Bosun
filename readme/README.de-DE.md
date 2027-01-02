<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Dateimanager und Arbeitsumgebung für Windows 11"></picture></a>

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

<p>Bosun ist ein nativer Dateimanager für Windows 11. Organisiere Dateien, Vorschauen, Suche und Git in benannten Arbeitsbereichen.</p>

<p><a href="https://github.com/Crequency/Bosun/releases/tag/v1.4.0"><strong>Für Windows herunterladen · v1.4.0</strong></a> · <a href="../docs/getting-started.md">Installation und Prüfung</a> · <a href="https://github.com/Crequency/Bosun/issues/new?template=bug_report.yml">Fehler melden</a></p>

[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

</div>

![Bosun Studio workspace with two splits and an image preview](../docs/images/screenshot-workspace.png)

[Screenshot des hellen Designs](../docs/images/screenshot-light.png)

## Erste Schritte

Entpacke die portable ZIP-Datei und starte `bosun.exe` oder führe das Installationsprogramm aus. Diese Version ist für Windows 11 x64 vorgesehen; die Oberfläche unterstützt 12 Sprachen und folgt standardmäßig der Windows-Anzeigesprache.

Vorschau und Monaco benötigen die WebView2 Runtime. Die indizierte Suche nutzt Everything, der Git-Arbeitsbereich benötigt `git.exe` im PATH.

## Funktionen

- **Arbeitsbereich:** ein VS-Code-artiges Layout mit Tabs, verschachtelten geteilten Bereichen, Ordnerbaum, Vorschau-Seitenleiste und Befehlspalette (`Ctrl+Shift+P`). Enthält Detail- und Symbolansicht, Dieser PC, Papierkorb, Sitzungswiederherstellung und ansichtseinstellungen pro Ordner.
- **Windows-Integration:** rahmenloses Fenster mit Snap Layouts und Mica-, Acryl- oder einfarbigem Hintergrund; Windows-Shell-Aktionen im Kontextmenü, Shell-Symbole und Miniaturbilder, Drag & Drop und eine Dateivorgangswarteschlange.
- **Vorschau und Bearbeitung:** WebView2 versorgt die Vorschau in der Seitenleiste und die zentralen Viewer-Tabs für Bilder, PDFs, Audio und Video. PDFs werden über die Windows-PDF-APIs gerendert; Text und Diffs nutzen einen Offline-Monaco-Editor. Diese Ansichten erfordern die WebView2-Runtime.
- **Suche:** globale und ordnerbezogene Ergebnisse über Everything IPC. Die Suche erfordert Everything 1.4.1 oder neuer mit aktiviertem IPC.
- **Git und Einstellungen:** Quellcodeverwaltung in der Seitenleiste, Commit-Verlauf und Diffs (erfordert `git.exe` im `PATH`); eigenständiges Einstellungsfenster (`Ctrl+,`) sowie System-, helles oder dunkles Erscheinungsbild.

[Entwicklungsleitfaden](../docs/development.md) · [Docs](../docs/README.md) · [Contributing](../CONTRIBUTING.md) · [Security](../SECURITY.md)

## Lizenz

Bosun steht unter der **GNU General Public License v3.0 or later** (GPL-3.0-or-later) — den vollständigen Text finden Sie in [LICENSE](../LICENSE).

**Kommerzielle Lizenz.** Für Anwendungsfälle, die die GPL nicht erfüllen können, bietet Crequency eine **zusätzliche kommerzielle Lizenz** an. Kontaktieren Sie Crequency unter https://github.com/Crequency.

Drittanbieter-Komponenten behalten ihre eigenen Lizenzen — siehe [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).
