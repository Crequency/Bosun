<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Gestionnaire de fichiers et espace de travail pour Windows 11"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="../README.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/zh-CN-inactive-dark.svg"><img src="../assets/readme/languages/zh-CN-inactive-light.svg" alt="简体中文" height="30"></picture></a>
  <a href="README.en-US.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/en-US-inactive-dark.svg"><img src="../assets/readme/languages/en-US-inactive-light.svg" alt="English" height="30"></picture></a>
  <a href="README.ja-JP.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ja-JP-inactive-dark.svg"><img src="../assets/readme/languages/ja-JP-inactive-light.svg" alt="日本語" height="30"></picture></a>
  <a href="README.ko-KR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ko-KR-inactive-dark.svg"><img src="../assets/readme/languages/ko-KR-inactive-light.svg" alt="한국어" height="30"></picture></a>
  <a href="README.es-ES.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/es-ES-inactive-dark.svg"><img src="../assets/readme/languages/es-ES-inactive-light.svg" alt="Español" height="30"></picture></a>
  <a href="README.fr-FR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/fr-FR-active-dark.svg"><img src="../assets/readme/languages/fr-FR-active-light.svg" alt="Français" height="30"></picture></a>
  <a href="README.de-DE.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/de-DE-inactive-dark.svg"><img src="../assets/readme/languages/de-DE-inactive-light.svg" alt="Deutsch" height="30"></picture></a>
  <a href="README.ru-RU.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ru-RU-inactive-dark.svg"><img src="../assets/readme/languages/ru-RU-inactive-light.svg" alt="Русский" height="30"></picture></a>
</p>
<!-- languages:end -->

[![Rust](https://img.shields.io/badge/Rust-stable-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/GPUI-0.3.0-4A86E8)](https://gpui.rs/)
[![Platform](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)](#compilation)
[![Status](https://img.shields.io/badge/status-v1.0.0--alpha.1-orange)](#état)
[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

<p>
  <a href="#captures-décran">Captures d'écran</a> · <a href="#fonctionnalités">Fonctionnalités</a> · <a href="#compilation">Compilation</a> · <a href="#empaquetage-et-ci">Empaquetage et CI</a> · <a href="#documentation">Documentation</a> · <a href="#star-history">Star History</a> · <a href="#licence">Licence</a>
</p>

</div>

## Captures d'écran

<table>
  <tr>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-light.png" alt="Bosun en thème clair avec un arrière-plan Mica">
      <br><sub><b>Clair · Mica</b></sub>
    </td>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-dark.png" alt="Bosun en thème sombre avec un arrière-plan Mica">
      <br><sub><b>Sombre · Mica</b></sub>
    </td>
  </tr>
</table>


> Les captures utilisent un dossier de démonstration et le fond d'écran du système ; le Mica s'affiche lorsque la fenêtre est active.
## État

La réécriture en Rust est en **v1.0.0-alpha.1**. La navigation de fichiers, l'intégration Windows Shell, l'espace de travail à panneaux divisés, l'aperçu, les paramètres ainsi que les flux de compilation et d'empaquetage Windows sont implémentés. La version précédente Qt 6 / C++20 est disponible dans [Releases](https://github.com/Crequency/Bosun/releases) et dans l'historique du dépôt au tag `v0.3.1`.

## Fonctionnalités

- **Espace de travail** : une disposition de type VS Code avec onglets, panneaux divisés imbriqués, arborescence de dossiers, barre latérale d'aperçu et palette de commandes (`Ctrl+Shift+P`). Inclut les vues détail et icônes, Ce PC, la Corbeille, la restauration de session et les paramètres de vue par dossier.
- **Intégration Windows** : fenêtre sans cadre avec Snap Layouts et arrière-plans Mica, acrylique ou unis ; actions Windows Shell dans le menu contextuel, icônes et miniatures Shell, glisser-déposer et file d'opérations de fichiers.
- **Aperçu et édition** : WebView2 alimente les aperçus latéraux et les onglets de visionneuse centraux pour les images, PDF, audio et vidéo. Les PDF sont rendus par les API PDF de Windows ; le texte et les diffs utilisent un éditeur Monaco hors ligne. Ces vues nécessitent le WebView2 Runtime.
- **Recherche** : résultats globaux et par dossier via Everything IPC. La recherche nécessite Everything 1.4.1 ou plus récent avec IPC activé.
- **Git et paramètres** : barre latérale de contrôle de source, historique des commits et diffs (nécessite `git.exe` dans `PATH`) ; fenêtre de paramètres autonome (`Ctrl+,`) et apparence système, claire ou sombre.

## Compilation

Prérequis : **Rust 1.100 ou plus récent (chaîne MSVC)** — GPUI 0.3.0 utilise `std::mem::DropGuard`, instable sur les compilateurs plus anciens (p. ex. 1.98 échoue avec E0658) — **Visual Studio Build Tools** (toute édition avec la charge de travail C++), et un **Windows 11 SDK** avec `fxc.exe` pour les shaders Direct3D 11 de GPUI.

```powershell
.\scripts\rust-build.ps1              # compilation debug (importe vcvars64, limite à -j 4)
.\scripts\rust-build.ps1 -SelfTest    # compilation + autotest
.\scripts\rust-build.ps1 -Release     # compilation release
```

Lancez une instance de développement isolée sur un répertoire temporaire :

```powershell
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
```

`--path` choisit le répertoire de données temporaire et désactive par défaut la persistance de session. `--debug-pipe` expose un protocole JSON délimité par des fins de ligne pour l'inspection de l'état et l'automatisation de l'interface. Voir [bridge.rs](../crates/bosun-app/src/bridge.rs) pour la liste des commandes et [AGENTS.md](../AGENTS.md) pour les règles d'isolation des tests et d'automatisation.

## Empaquetage et CI

Exécutez `.\scripts\package.ps1` pour compiler et autotester la version release, puis écrire un ZIP portable et un installateur Inno Setup 6 dans `dist\`. Utilisez `-SkipInstaller` pour le ZIP seul.
[CI](../.github/workflows/ci.yml) s'exécute à chaque push sur `main` : tests unitaires, empaquetage release, et téléverse l'installateur et le ZIP portable sous l'artefact `bosun-release`. Pousser un tag correspondant à `v<Cargo.toml version>` (par exemple `v1.0.0-alpha.1`) exécute le [flux de release](../.github/workflows/release.yml), qui valide le tag par rapport à la version du workspace, réutilise l'artefact CI de ce commit et publie la GitHub Release (marquée prerelease pour les versions avec suffixe).

## Structure du projet

```
crates/bosun-core/     URI d'emplacement, modèle de dossier, disposition, paramètres, session, modèle d'annulation
crates/bosun-win/      Win32/COM, opérations Shell, apparence de fenêtre, adaptateurs Everything et Git
crates/bosun-preview/  Hôtes WebView2, rendu PDF, routage des ressources et médias locaux
crates/bosun-ui/       Espace de travail GPUI, panneaux de fichiers, recherche, vues Git, paramètres
crates/bosun-app/      CLI, démarrage de fenêtre, pont de débogage, autotest
web/preview/           Interfaces d'aperçu latéral et de visionneuse centrale
docs/                  ADR, notes de développement et plans historiques
```

## Documentation

- [ADR 0015](../docs/adr/0015-vscode-shell-layout.md) — disposition et navigation de l'espace de travail
- [ADR 0014](../docs/adr/0014-rust-gpui-rewrite.md) — pourquoi Bosun est passé à Rust et GPUI
- [Plan de réécriture Rust](../docs/plan-rust-rewrite.md) — jalons et conception d'origine
- [Notes d'empaquetage Rust](../docs/notes-rust-m6.md) — détails de compilation release et d'empaquetage
- [Document de passation Qt](../docs/handoff.md) — implémentation historique et spécifications d'interaction
- [Validation des flux Windows](../docs/notes-windows-workflows.md) — script d'acceptation et référence mesurée
- [Guide de contribution](../CONTRIBUTING.md) — compilation, isolation des tests et attentes de PR
- [Politique de sécurité](../SECURITY.md) — comment signaler une vulnérabilité en privé

## Star History

<a href="https://star-history.com/#Crequency/Bosun&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date" alt="Bosun Star History">
  </picture>
</a>

## Licence

Bosun est distribué sous la **GNU General Public License v3.0 ou ultérieure** (GPL-3.0-or-later) — consultez [LICENSE](../LICENSE) pour le texte intégral.

**Licence commerciale.** Une **licence commerciale supplémentaire est proposée par Crequency** pour les cas d'utilisation incompatibles avec la GPL. Contactez Crequency (https://github.com/Crequency) pour l'obtenir.

Les composants tiers conservent leurs propres licences — voir [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).

<div align="center">
<br>
<sub>Bosun · Gestionnaire de fichiers et espace de travail pour Windows 11 · © 2026 Crequency</sub>
</div>
