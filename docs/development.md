# Develop Bosun on Windows

Install stable Rust 1.100 or newer with the `x86_64-pc-windows-msvc` toolchain,
Visual Studio Build Tools with **Desktop development with C++**, and a Windows SDK with
the x64 `fxc.exe` shader compiler. Use PowerShell 7. Packaging the installer also requires
[Inno Setup 6](https://jrsoftware.org/isinfo.php).

From the repository root:

```powershell
.\scripts\rust-build.ps1 -SelfTest
. .\scripts\msvc-env.ps1
cargo test --workspace --locked -j 4 -- --test-threads=4
```

The self-test must end with `SELF-TEST: ALL PASSED`. Importing the MSVC environment in the
same shell as `cargo test` supplies the linker and SDK libraries. Set `GPUI_FXC_PATH` to
the Windows SDK's x64 `fxc.exe` if your setup does not discover it automatically.
The CI workflow runs the same checks on pushes to `main` and on pull requests.

Run the debug executable with an isolated directory and its app-local test pipe:

```powershell
New-Item -ItemType Directory -Force D:\Temp\Bosun-Test | Out-Null
Start-Process .\target\debug\bosun-dev.exe -ArgumentList '--path','D:\Temp\Bosun-Test','--debug-pipe','bosun-dev'
.\scripts\ui.ps1 -Pipe bosun-dev -Command '{"cmd":"state"}'
```

Debug builds produce `target\debug\bosun-dev.exe` and show `（开发版）` in the title bar and
About page, so a debug window cannot be confused with an installed release. Release builds keep
the public name: `scripts\rust-build.ps1 -Release` and `scripts\package.ps1` assemble
`target\release\bosun.exe` from Cargo's `bosun-dev.exe` output.

Keep file-operation tests inside the scratch directory. Use the application pipe for automated
input so your tests do not interfere with the desktop.

## Package and verify

```powershell
.\scripts\package.ps1
.\scripts\verify-release.ps1 -ExpectedCommit (git rev-parse HEAD)
```

The portable ZIP, installer and SHA-256 manifest appear under `dist\`. Both packages use the
same staging directory with the executables (`bosun.exe` and the standalone crash watchdog
`bosun-watchdog.exe`), project license, third-party texts and source commit.
Use `-SkipInstaller` to build the portable ZIP without Inno Setup.
On a disposable Windows test machine without an existing Bosun installation, add `-SmokeInstall`
to verify installation, executable self-tests and uninstallation. The tag workflow validates
the tag against the workspace version, verifies the matching artifacts, and attaches them to the release.

## Source layout

| Directory | Responsibility |
| --- | --- |
| `crates/bosun-core` | Locations, directory model, layout, settings and sessions |
| `crates/bosun-win` | Win32, COM, drag and drop, Shell, Everything and Git |
| `crates/bosun-preview` / `web/preview` | WebView2 hosting, previews and editing |
| `crates/bosun-ui` | GPUI workspace, file list, sidebars and settings |
| `crates/bosun-app` | Startup, debug commands and app self-tests |
| `crates/bosun-watchdog` | Pure Win32 crash watchdog binary, panic/UEF crash reports, rolling logs |
| `scripts/` / `packaging/` | Development, validation and distribution |

See the [architecture decisions](adr/README.md) for design history and
[CONTRIBUTING.md](../CONTRIBUTING.md) for review expectations.

## Crash watchdog

`bosun.exe` (release) or `bosun-dev.exe` (debug) starts the sibling `bosun-watchdog.exe` only on normal launches with
`advanced.crashHelper` enabled. `--no-crash-helper`, `--self-test`, `--path`, `--debug-pipe` and
`--session-dir` launches never start a watchdog. Logs and crash JSON live under
`<dataDir>\logs` and `<dataDir>\crashes`; see [notes-crash-watchdog.md](notes-crash-watchdog.md).

```powershell
cargo test -p bosun-watchdog --locked -j 4 -- --test-threads=4
.\target\debug\bosun-watchdog.exe --self-check
```
