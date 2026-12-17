<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Windows 11 のファイルマネージャーとワークスペース"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="../README.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/zh-CN-inactive-dark.svg"><img src="../assets/readme/languages/zh-CN-inactive-light.svg" alt="简体中文" height="30"></picture></a>
  <a href="README.en-US.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/en-US-inactive-dark.svg"><img src="../assets/readme/languages/en-US-inactive-light.svg" alt="English" height="30"></picture></a>
  <a href="README.ja-JP.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ja-JP-active-dark.svg"><img src="../assets/readme/languages/ja-JP-active-light.svg" alt="日本語" height="30"></picture></a>
  <a href="README.ko-KR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ko-KR-inactive-dark.svg"><img src="../assets/readme/languages/ko-KR-inactive-light.svg" alt="한국어" height="30"></picture></a>
  <a href="README.es-ES.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/es-ES-inactive-dark.svg"><img src="../assets/readme/languages/es-ES-inactive-light.svg" alt="Español" height="30"></picture></a>
  <a href="README.fr-FR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/fr-FR-inactive-dark.svg"><img src="../assets/readme/languages/fr-FR-inactive-light.svg" alt="Français" height="30"></picture></a>
  <a href="README.de-DE.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/de-DE-inactive-dark.svg"><img src="../assets/readme/languages/de-DE-inactive-light.svg" alt="Deutsch" height="30"></picture></a>
  <a href="README.ru-RU.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ru-RU-inactive-dark.svg"><img src="../assets/readme/languages/ru-RU-inactive-light.svg" alt="Русский" height="30"></picture></a>
</p>
<!-- languages:end -->

[![Rust](https://img.shields.io/badge/Rust-stable-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/GPUI-0.3.0-4A86E8)](https://gpui.rs/)
[![Platform](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)](#ビルド)
[![Status](https://img.shields.io/badge/status-v1.0.0--alpha.1-orange)](#ステータス)
[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

<p>
  <a href="#スクリーンショット">スクリーンショット</a> · <a href="#特徴">特徴</a> · <a href="#ビルド">ビルド</a> · <a href="#パッケージと-ci">パッケージと CI</a> · <a href="#ドキュメント">ドキュメント</a> · <a href="#star-history">Star History</a> · <a href="#ライセンス">ライセンス</a>
</p>

</div>

## スクリーンショット

<table>
  <tr>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-light.png" alt="Bosun のライトテーマ・Mica 背景">
      <br><sub><b>ライト · Mica</b></sub>
    </td>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-dark.png" alt="Bosun のダークテーマ・Mica 背景">
      <br><sub><b>ダーク · Mica</b></sub>
    </td>
  </tr>
</table>


> スクリーンショットはデモフォルダーとデモ用のグラデーション壁紙を使用しています。Mica はウィンドウがアクティブなときに表示されます。
## ステータス

Rust 書き換え版は現在 **v1.0.0-alpha.1** です。ファイル閲覧、Windows Shell 統合、分割ペインのワークスペース、プレビュー、設定、そして Windows のビルドとパッケージのワークフローが実装されています。以前の Qt 6 / C++20 版は [Releases](https://github.com/Crequency/Bosun/releases) およびリポジトリ履歴のタグ `v0.3.1` で確認できます。

## 特徴

- **ワークスペース**：VS Code 風のレイアウト——タブ、入れ子の分割ペイン、フォルダーツリー、プレビューサイドバー、コマンドパレット（`Ctrl+Shift+P`）。詳細とアイコンの表示、This PC、ごみ箱、セッション復元、フォルダごとの表示設定を含みます。
- **Windows 統合**：枠なしウィンドウと Snap Layouts、Mica / アクリル / 単色の背景。右クリックメニューの Windows Shell アクション、Shell アイコンとサムネイル、ドラッグ＆ドロップ、ファイル操作キュー。
- **プレビューと編集**：WebView2 によりサイドバープレビューと中央ビューアタブ（画像、PDF、音声、動画）を提供します。PDF は Windows PDF API で描画され、テキストと diff はオフラインの Monaco エディターを使用します。これらのビューには WebView2 Runtime が必要です。
- **検索**：Everything IPC によるグローバル検索とフォルダー内検索。Everything 1.4.1 以降で IPC を有効にする必要があります。
- **Git と設定**：ソース管理サイドバー、コミット履歴、diff（`git.exe` が `PATH` に必要）、独立した設定ウィンドウ（`Ctrl+,`）、システム / ライト / ダークの外観。

## ビルド

前提：**Rust 1.100 以降（MSVC ツールチェーン）**——GPUI 0.3.0 は `std::mem::DropGuard` を使用しており、古いコンパイラ（例：1.98 は E0658）では失敗します——**Visual Studio Build Tools**（C++ ワークロードを含む任意のエディション）、および `fxc.exe` を含む **Windows 11 SDK**（GPUI の Direct3D 11 シェーダー用）。

```powershell
.\scripts\rust-build.ps1              # debug ビルド（vcvars64 を読み込み、-j 4 に制限）
.\scripts\rust-build.ps1 -SelfTest    # ビルド + 自己テスト
.\scripts\rust-build.ps1 -Release     # release ビルド
```

隔離された一時ディレクトリで開発インスタンスを実行します：

```powershell
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
```

`--path` は一時データディレクトリを指定し、既定でセッション保存を無効にします。`--debug-pipe` は状態検査と UI 自動化のための 1 行 1 JSON のプロトコルを公開します。コマンド一覧は [bridge.rs](../crates/bosun-app/src/bridge.rs)、テスト分離と自動化の規則は [AGENTS.md](../AGENTS.md) を参照してください。

## パッケージと CI

`.\scripts\package.ps1` を実行すると release をビルドして自己テストを行い、ポータブル ZIP と Inno Setup 6 インストーラーを `dist\` に書き出します。`-SkipInstaller` で ZIP のみにできます。
[CI](../.github/workflows/ci.yml) は `main` への push ごとに実行され、単体テスト、release のパッケージ、そしてインストーラーとポータブル ZIP を `bosun-release` artifact としてアップロードします。`v<Cargo.toml version>` 形式のタグ（例：`v1.0.0-alpha.1`）を push すると [release workflow](../.github/workflows/release.yml) が実行され、タグと workspace バージョンの一致を検証し、そのコミットの CI artifact を再利用して GitHub Release を公開します（サフィックス付きのバージョンは prerelease になります）。

## プロジェクト構成

```
crates/bosun-core/     Location URI、ディレクトリモデル、レイアウト、設定、セッション、取り消しモデル
crates/bosun-win/      Win32/COM、Shell 操作、ウィンドウ外観、Everything と Git のアダプター
crates/bosun-preview/  WebView2 ホスト、PDF レンダリング、ローカルアセットとメディアのルーティング
crates/bosun-ui/       GPUI ワークスペース、ファイルパネル、検索、Git ビュー、設定
crates/bosun-app/      CLI、ウィンドウ起動、デバッグブリッジ、自己テスト
web/preview/           サイドバープレビューと中央ビューアーのフロントエンド
docs/                  ADR、開発ノート、過去の計画
```

## ドキュメント

- [ADR 0015](../docs/adr/0015-vscode-shell-layout.md) — ワークスペースのレイアウトとナビゲーション
- [ADR 0014](../docs/adr/0014-rust-gpui-rewrite.md) — Bosun が Rust + GPUI へ移行した理由
- [Rust 書き換え計画](../docs/plan-rust-rewrite.md) — 当初のマイルストーンと設計
- [Rust パッケージングノート](../docs/notes-rust-m6.md) — release ビルドとパッケージの詳細
- [Qt 引き継ぎ文書](../docs/handoff.md) — 過去の実装とインタラクション仕様
- [Windows ワークフロー検証](../docs/notes-windows-workflows.md) — 受け入れスクリプトと実測ベースライン
- [コントリビューションガイド](../CONTRIBUTING.md) — ビルド、テスト分離、PR のルール
- [セキュリティポリシー](../SECURITY.md) — 脆弱性の非公開報告方法

## Star History

<a href="https://star-history.com/#Crequency/Bosun&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date" alt="Bosun Star History">
  </picture>
</a>

## ライセンス

Bosun は **GNU General Public License v3.0 or later**（GPL-3.0-or-later）でライセンスされています——全文は [LICENSE](../LICENSE) を参照してください。

**商用ライセンス。** GPL の条件を満たせない用途向けに、Crequency から**追加の商用ライセンス**を取得できます。https://github.com/Crequency から Crequency に連絡してください。

サードパーティのコンポーネントはそれぞれのライセンスのままです——[THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) を参照してください。

<div align="center">
<br>
<sub>Bosun · Windows 11 のファイルマネージャーとワークスペース · © 2026 Crequency</sub>
</div>
