<div align="center">

<a href="https://github.com/Crequency/Bosun"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/readme/banner-dark.svg"><img src="../assets/readme/banner-light.svg" alt="Bosun — Windows 11 파일 관리자 및 작업 공간"></picture></a>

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

<p>Bosun은 Windows 11용 네이티브 파일 관리자입니다. 이름이 있는 작업 공간에서 파일, 미리 보기, 검색, Git을 관리할 수 있습니다.</p>

<p><a href="https://github.com/Crequency/Bosun/releases/tag/v1.4.0"><strong>Windows 다운로드 · v1.4.0</strong></a> · <a href="../docs/getting-started.md">설치 및 검증</a> · <a href="https://github.com/Crequency/Bosun/issues/new?template=bug_report.yml">버그 신고</a></p>

[![CI](https://github.com/Crequency/Bosun/actions/workflows/ci.yml/badge.svg)](https://github.com/Crequency/Bosun/actions/workflows/ci.yml)
[![GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](../LICENSE)

</div>

![Bosun Studio workspace with two splits and an image preview](../docs/images/screenshot-workspace.png)

[밝은 테마 스크린샷](../docs/images/screenshot-light.png)

## 시작하기

포터블 ZIP을 풀고 `bosun.exe`를 실행하거나 설치 프로그램을 실행하세요. 이 버전은 Windows 11 x64용이며, 앱 인터페이스는 12개 언어를 지원하고 기본적으로 Windows 표시 언어를 따릅니다.

미리 보기와 Monaco에는 WebView2 Runtime, 인덱스 검색에는 Everything, Git 작업 공간에는 PATH의 `git.exe`가 필요합니다.

## 기능

- **작업 공간**: VS Code 스타일 레이아웃——탭, 중첩 분할 창, 폴더 트리, 미리 보기 사이드바, 명령 팔레트(`Ctrl+Shift+P`). 세부 정보 및 아이콘 보기, 내 PC, 휴지통, 세션 복원, 폴더별 보기 설정을 포함합니다.
- **Windows 통합**: 테두리 없는 창과 Snap Layouts, Mica / 아크릴 / 단색 배경; 컨텍스트 메뉴의 Windows Shell 동작, Shell 아이콘 및 썸네일, 드래그 앤 드롭, 파일 작업 대기열.
- **미리 보기 및 편집**: WebView2가 사이드바 미리 보기와 중앙 뷰어 탭(이미지, PDF, 오디오, 비디오)을 제공합니다. PDF는 Windows PDF API로 렌더링되고 텍스트와 diff는 오프라인 Monaco 편집기를 사용합니다. 이 보기에는 WebView2 Runtime이 필요합니다.
- **검색**: Everything IPC를 통한 전역 및 폴더별 검색. Everything 1.4.1 이상에서 IPC가 활성화되어 있어야 합니다.
- **Git 및 설정**: 소스 제어 사이드바, 커밋 기록, diff(`git.exe` 가 `PATH` 에 있어야 함), 독립 설정 창(`Ctrl+,`), 시스템 / 라이트 / 다크 모양.

[개발 가이드](../docs/development.md) · [Docs](../docs/README.md) · [Contributing](../CONTRIBUTING.md) · [Security](../SECURITY.md)

## 라이선스

Bosun은 **GNU General Public License v3.0 or later**(GPL-3.0-or-later)로 라이선스됩니다——전문은 [LICENSE](../LICENSE) 를 참고하세요.

**상용 라이선스.** GPL 조건을 충족할 수 없는 용도를 위해 Crequency로부터 **추가 상용 라이선스**를 받을 수 있습니다. https://github.com/Crequency 에서 Crequency에 문의하세요.

서드파티 구성 요소는 각자의 라이선스를 유지합니다——[THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) 를 참고하세요.
