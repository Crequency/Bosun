# CI/CD 笔记（2026-12-15）

> 历史资料。当前 Rust 版的开发、构建和发布步骤请查阅[开发指南](development.md)。

## 触发规则

| 工作流 | 触发 | 做什么 |
|---|---|---|
| `ci.yml` | **只** `push` 到 `main` | 单测 → `package.ps1`（release 构建 + 自检 + zip + 安装器）→ 上传 artifact `bosun-release` |
| `release.yml` | 推 tag `v*` | 校验 tag → 复用该提交的 CI artifact → 发布 GitHub Release |

- CI 不再跑 `pull_request` / `workflow_dispatch`（"只在 main 上跑，有 push 就执行"）。
- `ci.yml` 里 **不再**单独 `cargo build`：`package.ps1` 自己会 release 构建并运行自检。
  单测用 `cargo test --workspace --locked -j 4 -- --test-threads=4`（与 CI runner 的 4 核一致）。
- `release.yml` 的版本号规则：**tag 必须等于 `v<Cargo.toml 的 [workspace.package] version>`**，
  同时形状必须是 `v<major>.<minor>.<patch>[-pre.release]`。不一致就 throw（不发错版本）。

## 发版流程

1. 改 `Cargo.toml` 的 workspace version（唯一来源）→ 提交 → 推到 `main`；
2. 等 `ci` 跑完（它会上传 `bosun-release` artifact）；
3. 在该提交上推 tag：`git tag v1.0.0-alpha.1 && git push origin v1.0.0-alpha.1`；
4. `release` 校验 tag → 找该 sha 的最近一个成功 ci run → `gh run download <id> --name bosun-release --dir dist`
   → `softprops/action-gh-release` 发布（**非草稿**；版本带 `-` 时自动 `prerelease: true`）。
5. 找不到成功 CI 运行时（或没产物）→ 回退：同一 job 里装 rust toolchain → `scripts/ci-env.ps1` → `package.ps1` 本地重建再发布。

**找不到 CI artifact 的边界**：如果 tag 推得比 ci 还早，ci 的 run 还没 success，就会走回退构建。
所以先等 CI。artifact 保留 30 天（`retention-days: 30`）。

## 依赖的 runner 环境

- fxc：`scripts/ci-env.ps1` 在 Windows SDK 里找 `x64\fxc.exe`，写进 `GITHUB_ENV` 的 `GPUI_FXC_PATH`；
- Inno Setup 6：本来镜像里有；没有就 `choco install innosetup -y`；
- `gh` CLI：windows-latest 自带；用 `GH_TOKEN: ${{ github.token }}` 调 `gh run list/download`；
- 权限：release 要 `contents: write`（发 Release）与 `actions: read`（读 artifact）。

## 本轮顺带修的真 bug：undo copy 被记成 irreversible

自检 69 项有 4 项失败（65/69），根因在 GPT 重写的 `copy_action`：

- 它用 Shell 给的解析名取副本路径（典型是**长路径** `C:\Users\Dynesshely\...`）；
- 而 `prepared.dest` 来自 `std::env::temp_dir()`，本机 `TEMP=C:\Users\DYNESS~1\...` 是 **8.3 短路径**；
- `path.parent() == dest` 逐字符比较失败 → `complete=false` → `UndoAction::Irreversible` → 自检第 32–35 条挂掉。

修法：`same_directory()` 先比相等，不等再对两侧做 `std::fs::canonicalize` 后比较（相同才算）。
修完 `--self-test` **69/69 ALL PASSED**（之前 65 passed / 4 failed）。

> 这个失败只出现在"TEMP 是短路径"的机器上，CI 的 windows-latest 的 TEMP 通常是长路径——
> 也就是说**在 CI 上很可能是绿的，本地才红**。本机测到并修掉反而更重要。

## 本地验证过的东西

- 两个 workflow 用 PyYAML `safe_load` 解析通过；
- 内嵌的 PowerShell 块用 `[Language.Parser]::ParseFile` 全部通过；
- tag 校验脚本模拟：`v1.0.0-alpha.1` → OK（写出 `version=1.0.0-alpha.1`）；`v1.0.0` → 正确抛错；
- `scripts/ci-env.ps1` 本机跑通：输出 `GPUI_FXC_PATH=...10.0.26100.0\x64\fxc.exe`、`ISCC=...`；
- `cargo test --workspace --locked -j 4 -- --test-threads=4` 通过。
- 真正的 GitHub Actions 运行结果未验证（需要 push）。
