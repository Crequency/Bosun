<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Файловый менеджер и рабочая среда для Windows 11"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="../README.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/zh-CN-inactive-dark.svg"><img src="../assets/readme/languages/zh-CN-inactive-light.svg" alt="简体中文" height="30"></picture></a>
  <a href="README.en-US.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/en-US-inactive-dark.svg"><img src="../assets/readme/languages/en-US-inactive-light.svg" alt="English" height="30"></picture></a>
  <a href="README.ja-JP.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ja-JP-inactive-dark.svg"><img src="../assets/readme/languages/ja-JP-inactive-light.svg" alt="日本語" height="30"></picture></a>
  <a href="README.ko-KR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ko-KR-inactive-dark.svg"><img src="../assets/readme/languages/ko-KR-inactive-light.svg" alt="한국어" height="30"></picture></a>
  <a href="README.es-ES.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/es-ES-inactive-dark.svg"><img src="../assets/readme/languages/es-ES-inactive-light.svg" alt="Español" height="30"></picture></a>
  <a href="README.fr-FR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/fr-FR-inactive-dark.svg"><img src="../assets/readme/languages/fr-FR-inactive-light.svg" alt="Français" height="30"></picture></a>
  <a href="README.de-DE.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/de-DE-inactive-dark.svg"><img src="../assets/readme/languages/de-DE-inactive-light.svg" alt="Deutsch" height="30"></picture></a>
  <a href="README.ru-RU.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ru-RU-active-dark.svg"><img src="../assets/readme/languages/ru-RU-active-light.svg" alt="Русский" height="30"></picture></a>
</p>
<!-- languages:end -->

[![Rust](https://img.shields.io/badge/Rust-stable-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/GPUI-0.3.0-4A86E8)](https://gpui.rs/)
[![Platform](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)](#сборка)
[![Status](https://img.shields.io/badge/status-v1.0.0--alpha.1-orange)](#статус)
[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

<p>
  <a href="#скриншоты">Скриншоты</a> · <a href="#возможности">Возможности</a> · <a href="#сборка">Сборка</a> · <a href="#упаковка-и-ci">Упаковка и CI</a> · <a href="#документация">Документация</a> · <a href="#star-history">Star History</a> · <a href="#лицензия">Лицензия</a>
</p>

</div>

## Скриншоты

<table>
  <tr>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-light.png" alt="Bosun в светлой теме с фоном Mica">
      <br><sub><b>Светлая · Mica</b></sub>
    </td>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-dark.png" alt="Bosun в тёмной теме с фоном Mica">
      <br><sub><b>Тёмная · Mica</b></sub>
    </td>
  </tr>
</table>


> На снимках — демонстрационная папка и временные обои с градиентом; Mica отображается, когда окно активно.
## Статус

Версия после переписывания на Rust — **v1.0.0-alpha.1**. Реализованы просмотр файлов, интеграция с Windows Shell, рабочая область с разделёнными панелями, предпросмотр, настройки, а также процессы сборки и упаковки для Windows. Предыдущая версия на Qt 6 / C++20 доступна в [Releases](https://github.com/Crequency/Bosun/releases) и в истории репозитория под тегом `v0.3.1`.

## Возможности

- **Рабочая область**: макет в стиле VS Code с вкладками, вложенными разделёнными панелями, деревом папок, боковой панелью предпросмотра и палитрой команд (`Ctrl+Shift+P`). Включает режимы «Подробности» и «Значки», «Этот компьютер», «Корзину», восстановление сеанса и настройки представления для каждой папки.
- **Интеграция с Windows**: окно без рамки с Snap Layouts и фоном Mica, акриловым или сплошным; действия Windows Shell в контекстном меню, значки и эскизы оболочки, перетаскивание и очередь файловых операций.
- **Предпросмотр и редактирование**: WebView2 обеспечивает предпросмотр в боковой панели и вкладки центрального просмотрщика для изображений, PDF, аудио и видео. PDF отображаются через API Windows для PDF; текст и diff — в офлайн-редакторе Monaco. Для этих представлений требуется WebView2 Runtime.
- **Поиск**: глобальные и ограниченные папкой результаты через Everything IPC. Требуется Everything 1.4.1 или новее с включённым IPC.
- **Git и настройки**: боковая панель управления исходным кодом, история коммитов и diff (требуется `git.exe` в `PATH`); отдельное окно настроек (`Ctrl+,`) и оформление «системное / светлое / тёмное».

## Сборка

Требования: **Rust 1.100 или новее (инструментарий MSVC)** — GPUI 0.3.0 использует `std::mem::DropGuard`, нестабильный в старых компиляторах (например, 1.98 — ошибка E0658) — **Visual Studio Build Tools** (любая редакция с рабочими компонентами C++) и **Windows 11 SDK** с `fxc.exe` для шейдеров Direct3D 11 в GPUI.

```powershell
.\scripts\rust-build.ps1              # отладочная сборка (импортирует vcvars64, ограничивает -j 4)
.\scripts\rust-build.ps1 -SelfTest    # сборка + самопроверка
.\scripts\rust-build.ps1 -Release     # релизная сборка
```

Запустите изолированный экземпляр разработки с временным каталогом:

```powershell
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
```

`--path` задаёт временный каталог данных и по умолчанию отключает сохранение сеанса. `--debug-pipe` предоставляет JSON-протокол «одна строка — один JSON» для проверки состояния и автоматизации интерфейса. Список команд — в [bridge.rs](../crates/bosun-app/src/bridge.rs), правила изоляции тестов и автоматизации — в [AGENTS.md](../AGENTS.md).

## Упаковка и CI

Запустите `.\scripts\package.ps1`, чтобы собрать и проверить релизную сборку, а затем записать переносимый ZIP и установщик Inno Setup 6 в `dist\`. Используйте `-SkipInstaller`, чтобы получить только ZIP.
[CI](../.github/workflows/ci.yml) запускается при каждом push в `main`: модульные тесты, упаковка релиза и загрузка установщика и ZIP как артефакта `bosun-release`. Push тега вида `v<Cargo.toml version>` (например, `v1.0.0-alpha.1`) запускает [release workflow](../.github/workflows/release.yml): проверка тега по версии workspace, повторное использование CI-артефакта этого коммита и публикация GitHub Release (версии с суффиксом помечаются как prerelease).

## Структура проекта

```
crates/bosun-core/     URI местоположений, модель каталога, макет, настройки, сеанс, модель отмены
crates/bosun-win/      Win32/COM, операции Shell, облик окна, адаптеры Everything и Git
crates/bosun-preview/  Узлы WebView2, рендеринг PDF, маршрутизация локальных ресурсов и медиа
crates/bosun-ui/       Рабочая область GPUI, панели файлов, поиск, представления Git, настройки
crates/bosun-app/      CLI, запуск окна, отладочный мост, самопроверка
web/preview/           Интерфейсы бокового предпросмотра и центрального просмотрщика
docs/                  ADR, заметки разработки и исторические планы
```

## Документация

- [ADR 0015](../docs/adr/0015-vscode-shell-layout.md) — макет и навигация рабочей области
- [ADR 0014](../docs/adr/0014-rust-gpui-rewrite.md) — почему Bosun перешёл на Rust и GPUI
- [План переписывания на Rust](../docs/plan-rust-rewrite.md) — исходные этапы и дизайн
- [Заметки об упаковке Rust](../docs/notes-rust-m6.md) — детали релизной сборки и упаковки
- [Документ передачи по Qt](../docs/handoff.md) — историческая реализация и спецификации взаимодействия
- [Проверка рабочих процессов Windows](../docs/notes-windows-workflows.md) — скрипт приёмки и измеренная базовая линия
- [Руководство по участию](../CONTRIBUTING.md) — сборка, изоляция тестов и ожидания от PR
- [Политика безопасности](../SECURITY.md) — как сообщать об уязвимостях конфиденциально

## Star History

<a href="https://star-history.com/#Crequency/Bosun&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date" alt="Bosun Star History">
  </picture>
</a>

## Лицензия

Bosun распространяется по **GNU General Public License v3.0 or later** (GPL-3.0-or-later) — полный текст см. в [LICENSE](../LICENSE).

**Коммерческая лицензия.** Для случаев использования, несовместимых с GPL, Crequency предлагает **дополнительную коммерческую лицензию**. Свяжитесь с Crequency: https://github.com/Crequency.

Сторонние компоненты сохраняют собственные лицензии — см. [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).

<div align="center">
<br>
<sub>Bosun · Файловый менеджер и рабочая среда для Windows 11 · © 2026 Crequency</sub>
</div>
