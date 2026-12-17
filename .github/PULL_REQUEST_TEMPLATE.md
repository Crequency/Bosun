## What changed

<!-- A short description of the change. -->

## Why

<!-- The problem it solves, or the issue it closes. Use "Closes #..." when applicable. -->

## Verification

- [ ] `cargo test --workspace --locked -j 4 -- --test-threads=4` passes
- [ ] `.\scripts\rust-build.ps1 -SelfTest` prints `SELF-TEST: ALL PASSED`
- [ ] Manually verified on Windows 11 (describe the configuration: display scale, theme, WebView2 runtime)

## Notes

<!-- Screenshots, tradeoffs, follow-ups, or anything reviewers should know. -->
