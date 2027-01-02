<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Файловый менеджер и рабочая среда для Windows 11"></picture></a>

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

<p>Bosun — нативный файловый менеджер для Windows 11. Именованные рабочие пространства объединяют файлы, предпросмотр, поиск и Git.</p>

<p><a href="https://github.com/Crequency/Bosun/releases/tag/v1.4.0"><strong>Скачать для Windows · v1.4.0</strong></a> · <a href="../docs/getting-started.md">Установка и проверка</a> · <a href="https://github.com/Crequency/Bosun/issues/new?template=bug_report.yml">Сообщить об ошибке</a></p>

[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

</div>

![Bosun Studio workspace with two splits and an image preview](../docs/images/screenshot-workspace.png)

[Снимок светлой темы](../docs/images/screenshot-light.png)

## Начало работы

Распакуйте портативный ZIP и запустите `bosun.exe` или воспользуйтесь установщиком. Версия предназначена для Windows 11 x64; интерфейс поддерживает 12 языков и по умолчанию следует языку отображения Windows.

Для предпросмотра и Monaco нужна среда WebView2 Runtime, для индексированного поиска — Everything, а для Git — `git.exe` в PATH.

## Возможности

- **Рабочая область**: макет в стиле VS Code с вкладками, вложенными разделёнными панелями, деревом папок, боковой панелью предпросмотра и палитрой команд (`Ctrl+Shift+P`). Включает режимы «Подробности» и «Значки», «Этот компьютер», «Корзину», восстановление сеанса и настройки представления для каждой папки.
- **Интеграция с Windows**: окно без рамки с Snap Layouts и фоном Mica, акриловым или сплошным; действия Windows Shell в контекстном меню, значки и эскизы оболочки, перетаскивание и очередь файловых операций.
- **Предпросмотр и редактирование**: WebView2 обеспечивает предпросмотр в боковой панели и вкладки центрального просмотрщика для изображений, PDF, аудио и видео. PDF отображаются через API Windows для PDF; текст и diff — в офлайн-редакторе Monaco. Для этих представлений требуется WebView2 Runtime.
- **Поиск**: глобальные и ограниченные папкой результаты через Everything IPC. Требуется Everything 1.4.1 или новее с включённым IPC.
- **Git и настройки**: боковая панель управления исходным кодом, история коммитов и diff (требуется `git.exe` в `PATH`); отдельное окно настроек (`Ctrl+,`) и оформление «системное / светлое / тёмное».

[Руководство разработчика](../docs/development.md) · [Docs](../docs/README.md) · [Contributing](../CONTRIBUTING.md) · [Security](../SECURITY.md)

## Лицензия

Bosun распространяется по **GNU General Public License v3.0 or later** (GPL-3.0-or-later) — полный текст см. в [LICENSE](../LICENSE).

**Коммерческая лицензия.** Для случаев использования, несовместимых с GPL, Crequency предлагает **дополнительную коммерческую лицензию**. Свяжитесь с Crequency: https://github.com/Crequency.

Сторонние компоненты сохраняют собственные лицензии — см. [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).
