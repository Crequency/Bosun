<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Windows 11 のファイルマネージャーとワークスペース"></picture></a>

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

<p>Bosun は Windows 11 向けのネイティブファイルマネージャーです。名前付きワークスペースにファイル、プレビュー、検索、Git をまとめられます。</p>

<p><a href="https://github.com/Crequency/Bosun/releases/tag/v1.0.0-alpha.1"><strong>Windows Alpha をダウンロード · v1.0.0-alpha.1</strong></a> · <a href="../docs/getting-started.md">インストールと検証</a> · <a href="https://github.com/Crequency/Bosun/issues/new?template=bug_report.yml">不具合を報告</a></p>

[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

</div>

![Bosun Studio workspace with two splits and an image preview](../docs/images/screenshot-workspace.png)

[ライトテーマのスクリーンショット](../docs/images/screenshot-light.png)

## はじめに

ポータブル ZIP を展開して `bosun.exe` を起動するか、インストーラーを実行してください。この Alpha は Windows 11 x64 向けで、アプリの表示言語は現在、簡体字中国語です。

プレビューと Monaco には WebView2 Runtime、インデックス検索には Everything、Git ワークスペースには PATH 上の `git.exe` が必要です。

## 特徴

- **ワークスペース**：VS Code 風のレイアウト——タブ、入れ子の分割ペイン、フォルダーツリー、プレビューサイドバー、コマンドパレット（`Ctrl+Shift+P`）。詳細とアイコンの表示、This PC、ごみ箱、セッション復元、フォルダごとの表示設定を含みます。
- **Windows 統合**：枠なしウィンドウと Snap Layouts、Mica / アクリル / 単色の背景。右クリックメニューの Windows Shell アクション、Shell アイコンとサムネイル、ドラッグ＆ドロップ、ファイル操作キュー。
- **プレビューと編集**：WebView2 によりサイドバープレビューと中央ビューアタブ（画像、PDF、音声、動画）を提供します。PDF は Windows PDF API で描画され、テキストと diff はオフラインの Monaco エディターを使用します。これらのビューには WebView2 Runtime が必要です。
- **検索**：Everything IPC によるグローバル検索とフォルダー内検索。Everything 1.4.1 以降で IPC を有効にする必要があります。
- **Git と設定**：ソース管理サイドバー、コミット履歴、diff（`git.exe` が `PATH` に必要）、独立した設定ウィンドウ（`Ctrl+,`）、システム / ライト / ダークの外観。

[開発ガイド](../docs/development.md) · [Docs](../docs/README.md) · [Contributing](../CONTRIBUTING.md) · [Security](../SECURITY.md)

## ライセンス

Bosun は **GNU General Public License v3.0 or later**（GPL-3.0-or-later）でライセンスされています——全文は [LICENSE](../LICENSE) を参照してください。

**商用ライセンス。** GPL の条件を満たせない用途向けに、Crequency から**追加の商用ライセンス**を取得できます。https://github.com/Crequency から Crequency に連絡してください。

サードパーティのコンポーネントはそれぞれのライセンスのままです——[THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) を参照してください。
