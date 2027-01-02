<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Administrador de archivos y espacio de trabajo para Windows 11"></picture></a>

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

<p>Bosun es un gestor de archivos nativo para Windows 11. Organiza archivos, vistas previas, búsquedas y Git en espacios de trabajo con nombre.</p>

<p><a href="https://github.com/Crequency/Bosun/releases/tag/v1.4.0"><strong>Descargar para Windows · v1.4.0</strong></a> · <a href="../docs/getting-started.md">Instalación y verificación</a> · <a href="https://github.com/Crequency/Bosun/issues/new?template=bug_report.yml">Notificar un error</a></p>

[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

</div>

![Bosun Studio workspace with two splits and an image preview](../docs/images/screenshot-workspace.png)

[Captura del tema claro](../docs/images/screenshot-light.png)

## Primeros pasos

Descomprime el ZIP portátil y ejecuta `bosun.exe`, o utiliza el instalador. Esta versión es para Windows 11 x64; la interfaz admite 12 idiomas y, de forma predeterminada, sigue el idioma de visualización de Windows.

Las vistas previas y Monaco necesitan WebView2 Runtime. La búsqueda indexada usa Everything y el espacio Git requiere `git.exe` en PATH.

## Características

- **Espacio de trabajo**: diseño estilo VS Code con pestañas, paneles divididos anidados, árbol de carpetas, barra lateral de vista previa y paleta de comandos (`Ctrl+Shift+P`). Incluye vistas de detalles e iconos, Este equipo, Papelera de reciclaje, restauración de sesión y ajustes de vista por carpeta.
- **Integración con Windows**: ventana sin marco con Snap Layouts y fondos Mica, acrílico o sólido; acciones de Windows Shell en el menú contextual, iconos y miniaturas del Shell, arrastrar y soltar y cola de operaciones de archivos.
- **Vista previa y edición**: WebView2 alimenta las vistas previas de la barra lateral y las pestañas del visor central para imágenes, PDF, audio y vídeo. Los PDF se representan con las API de PDF de Windows; el texto y los diffs usan un editor Monaco sin conexión. Estas vistas requieren WebView2 Runtime.
- **Búsqueda**: resultados globales y por carpeta mediante Everything IPC. La búsqueda requiere Everything 1.4.1 o posterior con IPC habilitado.
- **Git y configuración**: barra lateral de control de código fuente, historial de commits y diffs (requiere `git.exe` en `PATH`); ventana de configuración independiente (`Ctrl+,`) y apariencia del sistema, clara u oscura.

[Guía de desarrollo](../docs/development.md) · [Docs](../docs/README.md) · [Contributing](../CONTRIBUTING.md) · [Security](../SECURITY.md)

## Licencia

Bosun se distribuye bajo la **GNU General Public License v3.0 o posterior** (GPL-3.0-or-later) — consulte [LICENSE](../LICENSE) para el texto completo.

**Licencia comercial.** Existe una **licencia comercial adicional de Crequency** para casos de uso que no puedan cumplir con la GPL. Póngase en contacto con Crequency (https://github.com/Crequency) para obtenerla.

Los componentes de terceros conservan sus propias licencias — consulte [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).
