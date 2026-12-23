# Contributing to Bosun

Thanks for your interest in Bosun.

Bosun is licensed under **GPL-3.0-or-later**. By submitting a contribution you agree that it may be
distributed under the same license.

## Before you start

- For anything beyond a small fix, [open an issue](https://github.com/Crequency/Bosun/issues/new/choose) first so the approach can be agreed on.
- Bosun targets **Windows 11** only for now. Cross-platform support is a long-term goal, but it is
  not on the current roadmap; see issue #1 for the maintainers' position.

## Development environment

Prerequisites:

- **Rust 1.100 or newer** with the MSVC toolchain,
- **Visual Studio Build Tools** with the C++ workload,
- a **Windows 11 SDK** with `fxc.exe` (GPUI compiles its Direct3D 11 shaders at build time).

Use PowerShell 7. See the [development guide](docs/development.md) for setup, tests and packaging.

```powershell
.\scripts\rust-build.ps1              # debug build (imports vcvars64, limits to -j 4)
.\scripts\rust-build.ps1 -SelfTest    # build + self-test, must print SELF-TEST: ALL PASSED
.\scripts\rust-build.ps1 -Release     # release build
```

GPUI is pinned to `=0.3.0`. Upgrading it is a dedicated task (see ADR 0014), because the
pre-1.0 API breaks between releases.

## Test isolation

Automated UI and file operations must only run against a scratch directory outside the checkout
(for example `D:\Temp\Bosun-Test`). Never point automation at the repository itself.

Prefer the in-process debug pipe (`--debug-pipe`) over simulated mouse/keyboard input for
verification; `scripts/ui.ps1` is the client. See [AGENTS.md](AGENTS.md) for the full rules.

## Code style

- Comments explain *why* and the constraints, not what the code literally does.
- Match the surrounding naming, module layout, and error handling.
- Keep commits focused. Describe what changed and how it was verified.
- Self-test items are expected to be real assertions, not placeholders.

## Pull requests

- One concern per PR; link the issue it addresses.
- Pull requests run the read-only Windows build and test check. Run the same checks locally:

  ```powershell
  . .\scripts\msvc-env.ps1
  cargo test --workspace --locked -j 4 -- --test-threads=4
  .\scripts\rust-build.ps1 -SelfTest
  ```

- For UI changes, describe how you verified the result (Windows build, display scale, theme,
  WebView2 runtime, etc.); screenshots help.
- Security issues: follow [SECURITY.md](SECURITY.md) instead of opening a public PR first.
