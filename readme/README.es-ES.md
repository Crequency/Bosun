<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Administrador de archivos y espacio de trabajo para Windows 11"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="../README.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/zh-CN-inactive-dark.svg"><img src="../assets/readme/languages/zh-CN-inactive-light.svg" alt="简体中文" height="30"></picture></a>
  <a href="README.en-US.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/en-US-inactive-dark.svg"><img src="../assets/readme/languages/en-US-inactive-light.svg" alt="English" height="30"></picture></a>
  <a href="README.ja-JP.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ja-JP-inactive-dark.svg"><img src="../assets/readme/languages/ja-JP-inactive-light.svg" alt="日本語" height="30"></picture></a>
  <a href="README.ko-KR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ko-KR-inactive-dark.svg"><img src="../assets/readme/languages/ko-KR-inactive-light.svg" alt="한국어" height="30"></picture></a>
  <a href="README.es-ES.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/es-ES-active-dark.svg"><img src="../assets/readme/languages/es-ES-active-light.svg" alt="Español" height="30"></picture></a>
  <a href="README.fr-FR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/fr-FR-inactive-dark.svg"><img src="../assets/readme/languages/fr-FR-inactive-light.svg" alt="Français" height="30"></picture></a>
  <a href="README.de-DE.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/de-DE-inactive-dark.svg"><img src="../assets/readme/languages/de-DE-inactive-light.svg" alt="Deutsch" height="30"></picture></a>
  <a href="README.ru-RU.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ru-RU-inactive-dark.svg"><img src="../assets/readme/languages/ru-RU-inactive-light.svg" alt="Русский" height="30"></picture></a>
</p>
<!-- languages:end -->

[![Rust](https://img.shields.io/badge/Rust-stable-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/GPUI-0.3.0-4A86E8)](https://gpui.rs/)
[![Platform](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)](#compilación)
[![Status](https://img.shields.io/badge/status-v1.0.0--alpha.1-orange)](#estado)
[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

<p>
  <a href="#capturas-de-pantalla">Capturas de pantalla</a> · <a href="#características">Características</a> · <a href="#compilación">Compilación</a> · <a href="#empaquetado-y-ci">Empaquetado y CI</a> · <a href="#documentación">Documentación</a> · <a href="#star-history">Star History</a> · <a href="#licencia">Licencia</a>
</p>

</div>

## Capturas de pantalla

<table>
  <tr>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-light.png" alt="Bosun en tema claro con fondo Mica">
      <br><sub><b>Claro · Mica</b></sub>
    </td>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-dark.png" alt="Bosun en tema oscuro con fondo Mica">
      <br><sub><b>Oscuro · Mica</b></sub>
    </td>
  </tr>
</table>


> Las capturas usan una carpeta de demostración y el fondo de pantalla del sistema; Mica se muestra cuando la ventana está activa.
## Estado

La reescritura en Rust está en **v1.0.0-alpha.1**. Están implementados la navegación de archivos, la integración con Windows Shell, el espacio de trabajo con paneles divididos, la vista previa, la configuración y los flujos de compilación y empaquetado de Windows. La versión anterior Qt 6 / C++20 está disponible en [Releases](https://github.com/Crequency/Bosun/releases) y en el historial del repositorio en la etiqueta `v0.3.1`.

## Características

- **Espacio de trabajo**: diseño estilo VS Code con pestañas, paneles divididos anidados, árbol de carpetas, barra lateral de vista previa y paleta de comandos (`Ctrl+Shift+P`). Incluye vistas de detalles e iconos, Este equipo, Papelera de reciclaje, restauración de sesión y ajustes de vista por carpeta.
- **Integración con Windows**: ventana sin marco con Snap Layouts y fondos Mica, acrílico o sólido; acciones de Windows Shell en el menú contextual, iconos y miniaturas del Shell, arrastrar y soltar y cola de operaciones de archivos.
- **Vista previa y edición**: WebView2 alimenta las vistas previas de la barra lateral y las pestañas del visor central para imágenes, PDF, audio y vídeo. Los PDF se representan con las API de PDF de Windows; el texto y los diffs usan un editor Monaco sin conexión. Estas vistas requieren WebView2 Runtime.
- **Búsqueda**: resultados globales y por carpeta mediante Everything IPC. La búsqueda requiere Everything 1.4.1 o posterior con IPC habilitado.
- **Git y configuración**: barra lateral de control de código fuente, historial de commits y diffs (requiere `git.exe` en `PATH`); ventana de configuración independiente (`Ctrl+,`) y apariencia del sistema, clara u oscura.

## Compilación

Requisitos: **Rust 1.100 o posterior (toolchain MSVC)** — GPUI 0.3.0 usa `std::mem::DropGuard`, inestable en compiladores más antiguos (p. ej., 1.98 falla con E0658) — **Visual Studio Build Tools** (cualquier edición con la carga de trabajo de C++), y un **Windows 11 SDK** con `fxc.exe` para los shaders Direct3D 11 de GPUI.

```powershell
.\scripts\rust-build.ps1              # compilación debug (importa vcvars64, limita a -j 4)
.\scripts\rust-build.ps1 -SelfTest    # compilación + autoprueba
.\scripts\rust-build.ps1 -Release     # compilación release
```

Ejecute una instancia de desarrollo aislada con un directorio temporal:

```powershell
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
```

`--path` selecciona el directorio de datos temporal y desactiva de forma predeterminada la persistencia de sesión. `--debug-pipe` expone un protocolo JSON delimitado por saltos de línea para inspeccionar el estado y automatizar la interfaz. Consulte [bridge.rs](../crates/bosun-app/src/bridge.rs) para la lista de comandos y [AGENTS.md](../AGENTS.md) para las reglas de aislamiento de pruebas y automatización.

## Empaquetado y CI

Ejecute `.\scripts\package.ps1` para compilar y autoprobar la versión release; escribe un ZIP portátil y un instalador de Inno Setup 6 en `dist\`. Use `-SkipInstaller` para obtener solo el ZIP.
[CI](../.github/workflows/ci.yml) se ejecuta en cada push a `main`: pruebas unitarias, empaquetado release y sube el instalador y el ZIP portátil como el artefacto `bosun-release`. Al empujar una etiqueta que coincida con `v<Cargo.toml version>` (por ejemplo `v1.0.0-alpha.1`) se ejecuta el [flujo de release](../.github/workflows/release.yml), que valida la etiqueta frente a la versión del workspace, reutiliza el artefacto de CI de ese commit y publica el GitHub Release (marcado como prerelease para versiones con sufijo).

## Estructura del proyecto

```
crates/bosun-core/     URIs de ubicación, modelo de directorio, diseño, ajustes, sesión, modelo de deshacer
crates/bosun-win/      Win32/COM, operaciones Shell, apariencia de ventana, adaptadores de Everything y Git
crates/bosun-preview/  Anfitriones de WebView2, renderizado de PDF, enrutamiento de recursos y medios locales
crates/bosun-ui/       Espacio de trabajo GPUI, paneles de archivos, búsqueda, vistas de Git, ajustes
crates/bosun-app/      CLI, inicio de ventana, puente de depuración, autoprueba
web/preview/           Interfaces de vista previa lateral y visor central
docs/                  ADR, notas de desarrollo y planes históricos
```

## Documentación

- [ADR 0015](../docs/adr/0015-vscode-shell-layout.md) — diseño y navegación del espacio de trabajo
- [ADR 0014](../docs/adr/0014-rust-gpui-rewrite.md) — por qué Bosun pasó a Rust y GPUI
- [Plan de reescritura en Rust](../docs/plan-rust-rewrite.md) — hitos y diseño originales
- [Notas de empaquetado de Rust](../docs/notes-rust-m6.md) — detalles de compilación release y empaquetado
- [Documento de traspaso de Qt](../docs/handoff.md) — implementación histórica y especificaciones de interacción
- [Validación de flujos de Windows](../docs/notes-windows-workflows.md) — script de aceptación y línea base medida
- [Guía de contribución](../CONTRIBUTING.md) — compilación, aislamiento de pruebas y expectativas para PR
- [Política de seguridad](../SECURITY.md) — cómo informar sobre vulnerabilidades de forma privada

## Star History

<a href="https://star-history.com/#Crequency/Bosun&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date" alt="Bosun Star History">
  </picture>
</a>

## Licencia

Bosun se distribuye bajo la **GNU General Public License v3.0 o posterior** (GPL-3.0-or-later) — consulte [LICENSE](../LICENSE) para el texto completo.

**Licencia comercial.** Existe una **licencia comercial adicional de Crequency** para casos de uso que no puedan cumplir con la GPL. Póngase en contacto con Crequency (https://github.com/Crequency) para obtenerla.

Los componentes de terceros conservan sus propias licencias — consulte [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).

<div align="center">
<br>
<sub>Bosun · Administrador de archivos y espacio de trabajo para Windows 11 · © 2026 Crequency</sub>
</div>
