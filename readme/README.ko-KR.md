<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Windows 11 파일 관리자 및 작업 공간"></picture></a>

<!-- languages:start -->
<p align="center">
  <a href="../README.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/zh-CN-inactive-dark.svg"><img src="../assets/readme/languages/zh-CN-inactive-light.svg" alt="简体中文" height="30"></picture></a>
  <a href="README.en-US.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/en-US-inactive-dark.svg"><img src="../assets/readme/languages/en-US-inactive-light.svg" alt="English" height="30"></picture></a>
  <a href="README.ja-JP.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ja-JP-inactive-dark.svg"><img src="../assets/readme/languages/ja-JP-inactive-light.svg" alt="日本語" height="30"></picture></a>
  <a href="README.ko-KR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ko-KR-active-dark.svg"><img src="../assets/readme/languages/ko-KR-active-light.svg" alt="한국어" height="30"></picture></a>
  <a href="README.es-ES.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/es-ES-inactive-dark.svg"><img src="../assets/readme/languages/es-ES-inactive-light.svg" alt="Español" height="30"></picture></a>
  <a href="README.fr-FR.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/fr-FR-inactive-dark.svg"><img src="../assets/readme/languages/fr-FR-inactive-light.svg" alt="Français" height="30"></picture></a>
  <a href="README.de-DE.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/de-DE-inactive-dark.svg"><img src="../assets/readme/languages/de-DE-inactive-light.svg" alt="Deutsch" height="30"></picture></a>
  <a href="README.ru-RU.md"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/languages/ru-RU-inactive-dark.svg"><img src="../assets/readme/languages/ru-RU-inactive-light.svg" alt="Русский" height="30"></picture></a>
</p>
<!-- languages:end -->

[![Rust](https://img.shields.io/badge/Rust-stable-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/GPUI-0.3.0-4A86E8)](https://gpui.rs/)
[![Platform](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)](#빌드)
[![Status](https://img.shields.io/badge/status-v1.0.0--alpha.1-orange)](#상태)
[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

<p>
  <a href="#스크린샷">스크린샷</a> · <a href="#기능">기능</a> · <a href="#빌드">빌드</a> · <a href="#패키징과-ci">패키징과 CI</a> · <a href="#문서">문서</a> · <a href="#star-history">Star History</a> · <a href="#라이선스">라이선스</a>
</p>

</div>

## 스크린샷

<table>
  <tr>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-light.png" alt="Bosun 라이트 테마 · Mica 배경">
      <br><sub><b>라이트 · Mica</b></sub>
    </td>
    <td align="center" width="50%">
      <img src="../docs/images/screenshot-dark.png" alt="Bosun 다크 테마 · Mica 배경">
      <br><sub><b>다크 · Mica</b></sub>
    </td>
  </tr>
</table>


> 스크린샷은 데모 폴더와 데모용 그라디언트 배경을 사용했습니다. Mica는 창이 활성화된 상태에서 표시됩니다.
## 상태

Rust 재작성 버전은 현재 **v1.0.0-alpha.1** 입니다. 파일 탐색, Windows Shell 통합, 분할 창 작업 공간, 미리 보기, 설정, Windows 빌드 및 패키징 워크플로가 구현되어 있습니다. 이전 Qt 6 / C++20 버전은 [Releases](https://github.com/Crequency/Bosun/releases) 및 저장소 기록의 태그 `v0.3.1` 에서 확인할 수 있습니다.

## 기능

- **작업 공간**: VS Code 스타일 레이아웃——탭, 중첩 분할 창, 폴더 트리, 미리 보기 사이드바, 명령 팔레트(`Ctrl+Shift+P`). 세부 정보 및 아이콘 보기, 내 PC, 휴지통, 세션 복원, 폴더별 보기 설정을 포함합니다.
- **Windows 통합**: 테두리 없는 창과 Snap Layouts, Mica / 아크릴 / 단색 배경; 컨텍스트 메뉴의 Windows Shell 동작, Shell 아이콘 및 썸네일, 드래그 앤 드롭, 파일 작업 대기열.
- **미리 보기 및 편집**: WebView2가 사이드바 미리 보기와 중앙 뷰어 탭(이미지, PDF, 오디오, 비디오)을 제공합니다. PDF는 Windows PDF API로 렌더링되고 텍스트와 diff는 오프라인 Monaco 편집기를 사용합니다. 이 보기에는 WebView2 Runtime이 필요합니다.
- **검색**: Everything IPC를 통한 전역 및 폴더별 검색. Everything 1.4.1 이상에서 IPC가 활성화되어 있어야 합니다.
- **Git 및 설정**: 소스 제어 사이드바, 커밋 기록, diff(`git.exe` 가 `PATH` 에 있어야 함), 독립 설정 창(`Ctrl+,`), 시스템 / 라이트 / 다크 모양.

## 빌드

필수 조건: **Rust 1.100 이상(MSVC 툴체인)**——GPUI 0.3.0은 `std::mem::DropGuard` 를 사용하므로 오래된 컴파일러(예: 1.98은 E0658)에서는 실패합니다——**Visual Studio Build Tools**(C++ 워크로드가 있는 모든 에디션), 그리고 `fxc.exe` 를 포함한 **Windows 11 SDK**(GPUI의 Direct3D 11 셰이더용).

```powershell
.\scripts\rust-build.ps1              # debug 빌드(vcvars64 가져오기, -j 4 제한)
.\scripts\rust-build.ps1 -SelfTest    # 빌드 + 자체 테스트
.\scripts\rust-build.ps1 -Release     # release 빌드
```

격리된 임시 디렉터리에서 개발 인스턴스를 실행합니다:

```powershell
.\target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
```

`--path` 는 임시 데이터 디렉터리를 지정하고 기본적으로 세션 저장을 비활성화합니다. `--debug-pipe` 는 상태 검사와 UI 자동화를 위한 줄 단위 JSON 프로토콜을 노출합니다. 명령 목록은 [bridge.rs](../crates/bosun-app/src/bridge.rs), 테스트 격리와 자동화 규칙은 [AGENTS.md](../AGENTS.md) 를 참고하세요.

## 패키징과 CI

`.\scripts\package.ps1` 를 실행하면 release를 빌드하고 자체 테스트한 뒤 포터블 ZIP과 Inno Setup 6 설치 프로그램을 `dist\` 에 작성합니다. `-SkipInstaller` 로 ZIP만 만들 수 있습니다.
[CI](../.github/workflows/ci.yml) 는 `main` 에 push할 때마다 실행되어 단위 테스트, release 패키징을 수행하고 설치 프로그램과 포터블 ZIP을 `bosun-release` artifact로 업로드합니다. `v<Cargo.toml version>` 형식의 태그(예: `v1.0.0-alpha.1`)를 push하면 [release workflow](../.github/workflows/release.yml) 가 실행되어 태그와 workspace 버전이 일치하는지 검증하고 해당 커밋의 CI artifact를 재사용해 GitHub Release를 게시합니다(접미사가 있는 버전은 prerelease로 표시).

## 프로젝트 구조

```
crates/bosun-core/     Location URI, 디렉터리 모델, 레이아웃, 설정, 세션, 실행 취소 모델
crates/bosun-win/      Win32/COM, Shell 작업, 창 모양, Everything 및 Git 어댑터
crates/bosun-preview/  WebView2 호스트, PDF 렌더링, 로컬 자산 및 미디어 라우팅
crates/bosun-ui/       GPUI 작업 공간, 파일 패널, 검색, Git 보기, 설정
crates/bosun-app/      CLI, 창 시작, 디버그 브리지, 자체 테스트
web/preview/           사이드바 미리 보기 및 중앙 뷰어 프런트엔드
docs/                  ADR, 개발 노트, 과거 계획
```

## 문서

- [ADR 0015](../docs/adr/0015-vscode-shell-layout.md) — 작업 공간 레이아웃과 탐색
- [ADR 0014](../docs/adr/0014-rust-gpui-rewrite.md) — Bosun이 Rust + GPUI로 옮겨간 이유
- [Rust 재작성 계획](../docs/plan-rust-rewrite.md) — 초기 마일스톤과 설계
- [Rust 패키징 노트](../docs/notes-rust-m6.md) — release 빌드와 패키징 세부 사항
- [Qt 인수인계 문서](../docs/handoff.md) — 과거 구현과 상호작용 사양
- [Windows 워크플로 검증](../docs/notes-windows-workflows.md) — 수용 스크립트와 실측 기준선
- [기여 가이드](../CONTRIBUTING.md) — 빌드, 테스트 격리, PR 규칙
- [보안 정책](../SECURITY.md) — 취약점을 비공개로 보고하는 방법

## Star History

<a href="https://star-history.com/#Crequency/Bosun&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=Crequency/Bosun&type=Date" alt="Bosun Star History">
  </picture>
</a>

## 라이선스

Bosun은 **GNU General Public License v3.0 or later**(GPL-3.0-or-later)로 라이선스됩니다——전문은 [LICENSE](../LICENSE) 를 참고하세요.

**상용 라이선스.** GPL 조건을 충족할 수 없는 용도를 위해 Crequency로부터 **추가 상용 라이선스**를 받을 수 있습니다. https://github.com/Crequency 에서 Crequency에 문의하세요.

서드파티 구성 요소는 각자의 라이선스를 유지합니다——[THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) 를 참고하세요.

<div align="center">
<br>
<sub>Bosun · Windows 11 파일 관리자 및 작업 공간 · © 2026 Crequency</sub>
</div>
