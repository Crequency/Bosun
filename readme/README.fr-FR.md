<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Gestionnaire de fichiers et espace de travail pour Windows 11"></picture></a>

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

<p>Bosun est un gestionnaire de fichiers natif pour Windows 11. Organisez vos fichiers, aperçus, recherches et dépôts Git dans des espaces de travail nommés.</p>

<p><a href="https://github.com/Crequency/Bosun/releases/tag/v1.4.0"><strong>Télécharger pour Windows · v1.4.0</strong></a> · <a href="../docs/getting-started.md">Installation et vérification</a> · <a href="https://github.com/Crequency/Bosun/issues/new?template=bug_report.yml">Signaler un problème</a></p>

[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

</div>

![Bosun Studio workspace with two splits and an image preview](../docs/images/screenshot-workspace.png)

[Capture du thème clair](../docs/images/screenshot-light.png)

## Démarrage

Décompressez le ZIP portable et lancez `bosun.exe`, ou exécutez l’installateur. Cette version cible Windows 11 x64 ; l’interface prend en charge 12 langues et suit par défaut la langue d’affichage de Windows.

Les aperçus et Monaco utilisent WebView2 Runtime. La recherche indexée utilise Everything et l’espace Git requiert `git.exe` dans PATH.

## Fonctionnalités

- **Espace de travail** : une disposition de type VS Code avec onglets, panneaux divisés imbriqués, arborescence de dossiers, barre latérale d'aperçu et palette de commandes (`Ctrl+Shift+P`). Inclut les vues détail et icônes, Ce PC, la Corbeille, la restauration de session et les paramètres de vue par dossier.
- **Intégration Windows** : fenêtre sans cadre avec Snap Layouts et arrière-plans Mica, acrylique ou unis ; actions Windows Shell dans le menu contextuel, icônes et miniatures Shell, glisser-déposer et file d'opérations de fichiers.
- **Aperçu et édition** : WebView2 alimente les aperçus latéraux et les onglets de visionneuse centraux pour les images, PDF, audio et vidéo. Les PDF sont rendus par les API PDF de Windows ; le texte et les diffs utilisent un éditeur Monaco hors ligne. Ces vues nécessitent le WebView2 Runtime.
- **Recherche** : résultats globaux et par dossier via Everything IPC. La recherche nécessite Everything 1.4.1 ou plus récent avec IPC activé.
- **Git et paramètres** : barre latérale de contrôle de source, historique des commits et diffs (nécessite `git.exe` dans `PATH`) ; fenêtre de paramètres autonome (`Ctrl+,`) et apparence système, claire ou sombre.

[Guide de développement](../docs/development.md) · [Docs](../docs/README.md) · [Contributing](../CONTRIBUTING.md) · [Security](../SECURITY.md)

## Licence

Bosun est distribué sous la **GNU General Public License v3.0 ou ultérieure** (GPL-3.0-or-later) — consultez [LICENSE](../LICENSE) pour le texte intégral.

**Licence commerciale.** Une **licence commerciale supplémentaire est proposée par Crequency** pour les cas d'utilisation incompatibles avec la GPL. Contactez Crequency (https://github.com/Crequency) pour l'obtenir.

Les composants tiers conservent leurs propres licences — voir [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md).
