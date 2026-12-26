# 崩溃看门狗笔记（bosun-watchdog）

- 日期：2026-12-24
- 范围：`advanced.crashHelper`（默认开）与 `advanced.logRetentionDays`（默认 7，1–30）
- 关联：[notes-rust-m6.md](notes-rust-m6.md)、[notes-rust-m5.md](notes-rust-m5.md)、`crates/bosun-watchdog/`

> 只写实际实现与实测结果；没验证的边界在最后一节如实列出。

## 1. 一句话结构

主程序 `bosun.exe`（GPUI）在常态化启动时按 `advanced.crashHelper` 拉起**同目录**的独立纯 Win32
进程 `bosun-watchdog.exe`（不依赖 GPUI/WebView2）。主进程经当前用户 ACL 的命名管道发给它
`hello` / `heartbeat` / `expected_exit` / `clean_exit`；看门狗同时 `OpenProcess` 等待主进程退出并读
退出码。收到退出预告或退出码为 0 → 静默退出；否则写有上限的崩溃 JSON，按滑动窗口限制重启，
并弹原生 `TaskDialogIndirect`（重新启动 Bosun / 打开日志 / 退出）。主进程另外装了 panic hook
与 Windows unhandled exception filter，直接写 panic/异常 JSON（可选 MinidumpNormal）。

为什么独立 exe：主进程崩溃（尤其 GPUI/WebView2 崩）之后，弹框与诊断必须还活着；它不能链接
GPUI/Qt 或 WebView2，整个 crate 只依赖 `windows` 与 `serde`/`serde_json`。

## 2. 启动接线与隔离矩阵

`crates/bosun-app/src/main.rs` 的顺序：解析参数 → `--self-test` 分支 → `managed::startup` 放行
（`Startup::Exit` 直接退出）→ 加载设置 → 初始化日志 → `client::start(...)` → GPUI `run`。
`client::start` 只在下面**全部**成立时调用：

| 条件 | 结果 |
| --- | --- |
| `advanced.crashHelper = true`（默认） | 允许 |
| `--no-crash-helper` | 不拉起、不装 hook |
| `--self-test` | 分支提前返回，不拉起 |
| `--debug-pipe <name>` | 不拉起（ui.ps1 / 自动化探针） |
| `--session-dir <dir>` | 不拉起（会话恢复测试隔离） |
| `--path <dir>` / `--data-dir <dir>` | 不拉起（AGENTS.md §1 隔离） |
| `bosun-watchdog.exe` 不在 `bosun.exe` 同目录 | 不拉起；只写一条 `watchdog unavailable` 警告日志 |

看门狗自己对 `Local\BosunWatchdog-<pid>` 命名互斥量做单实例；同一个被观察 PID 只有一个看门狗，
重复启动直接退出。

### 2.1 退出信号（含更新）

- GPUI 事件循环 `application().run(...)` 返回后，主线程无条件调用 `client::finish_clean_exit()`，
  发 `clean_exit\t<reason>`（默认 `normal`）。正常关窗、`ui.ps1` 的 `quit`、`cx.quit()` 都走这里。
- **更新退出**：`crates/bosun-ui/src/root.rs` 的 `install_github_update`（下载安装包）与
  `install_managed_update`（managed policy.arm）在 `cx.quit()` 前调用
  `bosun_watchdog::client::notify_expected_exit("update")`：立刻发 `expected_exit\tupdate`，
  并记下原因；后续 `clean_exit` 也带 `update`。安装器即使用 Restart Manager 杀掉进程、或
  进程在 clean_exit 之前死掉，看门狗也已经收到“预期退出”，**不弹框、不写崩溃报告、不重启**。
- 更新 worker（`--managed-update-worker`）在 `main` 顶部提前返回，不会启动看门狗。
- 外部安装器（例如开始菜单升级）让 Restart Manager 优雅关闭 Bosun → 退出码 0 →
  `Verdict::Normal`，同样不弹框、不重启。

## 3. 最小协议（主进程 → 看门狗）

主进程先 `CreateNamedPipeW`（`PIPE_ACCESS_OUTBOUND`；`PIPE_NOWAIT`；64 KiB 输出缓冲；
`PIPE_REJECT_REMOTE_CLIENTS`），再 `Command::spawn` 同目录 `bosun-watchdog.exe` 并把管道名作为参数
传过去；看门狗用 `OpenOptions::read` 连接并以 `ReadFile` 读取。写端非阻塞，看门狗卡住也不会
把主进程退出卡死。

安全描述符：`GetTokenInformation(TokenUser)` 拿当前用户 SID → `ConvertSidToStringSidW` →
`D:P(A;;GA;;;<SID>)` → `ConvertStringSecurityDescriptorToSecurityDescriptorW` → `SECURITY_ATTRIBUTES`。
不继承、不含其他用户/Everyone。

每行 UTF-8，`\t` 分隔，单行 ≤256 字节，未知行忽略：

| 行 | 例子 | 含义 |
| --- | --- | --- |
| `hello` | `hello\t4242\t1.2.3` | 主进程 PID 与版本（仅展示/报告） |
| `heartbeat` | `heartbeat\t17` | 每 10s 一条，报告里记条数 |
| `expected_exit` | `expected_exit\tupdate` | 预告退出原因（update）；收到即不再视为崩溃 |
| `clean_exit` | `clean_exit\tnormal` | GPUI 返回后的最后一条；带 reason |

`safe_token` 把 reason/version 中非 `[A-Za-z0-9._-]` 的字符换成 `_`、限长 24/64 字节，防止注入换行。

## 4. 判定与重启

看门狗 `OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION)` →
`WaitForSingleObject(INFINITE)` → `GetExitCodeProcess`；退出后在 2s 内等读管线程排空最后消息。

| 观察 | 判定 |
| --- | --- |
| 收到 `expected_exit` 或 `clean_exit`（退出码任意） | `Expected` → 静默退出 |
| 未收到退出信号且退出码 0 | `Normal` → 静默退出 |
| 未收到退出信号且退出码非 0（含 0xC0000005 等） | `Crash` → 写报告 + 弹框/受限重启 |

崩溃时写 `<dataDir>/crashes/crash-<UTC>-<pid>-<seq>.json`（见 §5）。重启是**用户点按钮**或测试
`--auto-restart` 时执行；是否允许由滑动窗口决定：

- 默认 **600 秒内最多 3 次重启**（`DEFAULT_RESTART_LIMIT` / `DEFAULT_RESTART_WINDOW_SECS`）；
- 计数持久化在 `<dataDir>/crashes/watchdog-restarts.json`（新看门狗进程读回）；超限时
  `restartBlocked: true`，TaskDialog 不再给「重新启动」按钮，只留「打开日志 / 退出」；
- 每次真正重启前 `try_record(now)` 并通过原子写（`.tmp` + rename）落盘；落盘失败则**取消重启**，
  防止“状态永远存不下来 → 无限重启”；
- 重启目标只来自看门狗自身位置校验：`canonicalize` 后必须与 `bosun-watchdog.exe` 同目录、文件名
  为同目录的 `bosun.exe`（release）或 `bosun-dev.exe`（debug，按看门狗自身构建配置），不区分大小写。
  **崩溃报告只写不读**；报告/日志内容从不决定执行路径。
  `--test-mode` 才会接受任意 `--exe`（集成测试用，生产启动不传）。
- 重启用 `Command::new(safe_exe)`、stdout/stderr/stdin null，不等待新进程。

## 5. 崩溃 JSON 与上限

`CrashReport`（`crates/bosun-watchdog/src/report.rs`，`schema = 1`）：

- 公共字段：`schema/source/kind/createdAt/createdUnixMs/version/pid`；
- 看门狗：`exitCode/exitCodeHex/helloReceived/helloVersion/heartbeats/expectedReason/`
  `restartAttemptsInWindow/restartLimit/restartWindowSecs/restartBlocked/logTail`；
- panic（`source: app-panic`, `kind: panic`）：`message/location/threadId/threadName/backtrace/logTail`；
- 未处理异常（`source: app-exception`, `kind: unhandled-exception`）：`exceptionCode/exceptionAddress/`
  `threadId/minidump/logTail`。

上限：消息/位置/模块/回溯经 `sanitize::redact`（单行化、`C:\Users\<name>`→`<user>`、password/token/
Authorization 等字段→`***`），`logTail` ≤12 行 × 240 字节，回溯 ≤4096 字节；序列化后如果 >
**64 KiB**，依次丢弃 logTail → backtrace → message → location/module 并置 `truncated: true`；
写盘前还有最小报告兜底。写盘：同目录 `.<name>.tmp` → `write_all` + `sync_all` → `rename`（同卷原子）。
轮转：`crashes/crash-*.json|.dmp` 最多 **40** 份，超过 `retention_days` 的 mtime 旧文件删除；
残留 `.tmp` 超过 1 小时清理。

`app-exception` 的 `SetUnhandledExceptionFilter` 在过滤器里写报告后返回 `EXCEPTION_CONTINUE_SEARCH`
（继续让进程死亡/走 WER，绝不吞异常）。可选 `MiniDumpWriteDump(MiniDumpNormal, exception_pointers)`
写到 `crashes/crash-<UTC>-<pid>.dmp`；超过 **8 MiB** 或写失败即删除，JSON 只记文件名（不记路径）。
panic hook 先写报告再调用之前的 hook，随后进程以 Rust 默认的非 0 退出码结束，由看门狗处理弹框。

崩溃捕获只在 `client::start` 成功启动看门狗后安装（`CrashContext` 为 `OnceLock`）；自检/隔离
模式不写报告。

## 6. 滚动日志

`crates/bosun-watchdog/src/logging.rs`：

- 主进程 `<dataDir>/logs/bosun.log`；看门狗 `<dataDir>/logs/watchdog.log`（两进程不共写同一文件）。
- 单文件 ≤512 KiB；写前超限就轮转 `name → name.1 → name.2 → name.3`（最多 3 个备份，旧的最先删）。
- 启动时按 `advanced.logRetentionDays`（1–30，默认 7）删掉 mtime 过期的该前缀文件。
- `Logger::log` 先 `sanitize::redact`（折单行、用户名、口令字段），再截到 ≤2048 字节/行；
- 不记命令行参数、环境变量、设置值、文件名列表；主进程只写 `app start version=…`、`watchdog launched/disabled`、
  `app exit` 等事件；看门狗写启动/退出判定/重启/报告路径（路径也会脱敏用户名）。

日志文件在 `logs/`；「打开日志」用 `explorer.exe <dataDir>/logs`（看门狗自己构造的路径）。

## 7. 文件与职责

| 文件 | 内容 |
| --- | --- |
| `crates/bosun-watchdog/Cargo.toml` / `build.rs` | 独立 crate + bin；图标/版本资源、Common-Controls v6 manifest（TaskDialogIndirect 需要；`<dependency><dependentAssembly>` 必须完整，否则 SxS 报 14001） |
| `src/protocol.rs` | 行协议与 safe_token（单测） |
| `src/state.rs` | `WatchState::verdict`（Normal/Expected/Crash）、`RestartLimiter` 滑动窗口 + 文件读写（单测） |
| `src/report.rs` | CrashReport 上限/脱敏/原子写/轮转/日志尾巴（单测） |
| `src/logging.rs` | 滚动日志（单测） |
| `src/sanitize.rs` | 用户名/口令脱敏（单测） |
| `src/crash.rs` | panic hook + SetUnhandledExceptionFilter + MiniDump |
| `src/client.rs` | 当前用户 ACL 命名管道服务端、spawn 看门狗、heartbeat、expected/clean 发送 |
| `src/win.rs` | 单实例互斥量、等进程、TaskDialogIndirect、打开日志、安全 exe 校验/重启（单测） |
| `src/main.rs` | 看门狗主循环（`--help` / `--self-check` / 参数 `--parent --pipe --data-dir --exe --version --retention-days --restart-limit --restart-window --auto-restart --no-dialog --test-mode`） |
| `tests/watchdog_process.rs` | 真子进程集成测试（不依赖真实崩溃） |

主程序接线：`crates/bosun-app/src/main.rs`（日志 init + 看门狗启动 + finish_clean_exit）、
`crates/bosun-app/src/args.rs`（帮助文案）、`crates/bosun-core/src/settings.rs`（`CRASH_HELPER`/`LOG_RETENTION_DAYS`，两项 `applied: true` 与新提示）、
`crates/bosun-ui/src/root.rs`（两处更新退出 `notify_expected_exit("update")`）与 `crates/bosun-ui/Cargo.toml`。

打包：`scripts/package.ps1` 断言 `target\release\bosun-watchdog.exe` 存在、版本资源正确，并复制进
`dist\Bosun\`（便携 zip 与安装器共用）；`scripts/verify-release.ps1` 把 `bosun-watchdog.exe` 列入
便携包/安装后必须存在的清单；`packaging/bosun.iss` 缺看门狗直接 `#error`；`scripts/rust-build.ps1`
断言 debug/release 产物；`.github/workflows/ci.yml` 跑 `target\debug\bosun-watchdog.exe --self-check`。

## 8. 验证记录

<!-- VERIFICATION -->
以下均为 2026-12-24 本机实测（编译/测试均 `-j 4`、`--test-threads=4`、进程 BelowNormal）：

- `cargo test -p bosun-watchdog --locked -j 4 -- --test-threads=4` →
  **23 个单测 + 5 个子进程集成测试全部通过**（unit 0.04s；integration 6.20s；0 failed）。
  集成测试逐项：`unexpected_exit_writes_bounded_report_without_pipe`、`zero_exit_is_normal_and_silent`、
  `expected_exit_update_suppresses_crash_and_restart_even_with_nonzero_code`、
  `hello_and_heartbeats_reach_the_crash_report`、`restart_window_blocks_auto_restart_after_recent_attempts`。
  测试只用 `cmd.exe /C "ping … & exit N"` 伪造非 0 退出码，不触发真实崩溃、不弹 TaskDialog、
  不写 `D:\Temp\Bosun-Test\watchdog-it` 之外的自动化数据。
- `cargo check --workspace --locked -j 4` → exit 0（`cargo check --workspace` 先行更新了 `Cargo.lock`：
  新增 `bosun-watchdog` 包与 app/ui 依赖）。
- `cargo test -p bosun-core --locked -j 4 -- --test-threads=4` → 37 passed（设置定义/默认表仍对齐）。
- `target\debug\bosun-watchdog.exe --self-check` → `bosun-watchdog self-check: OK`，exit 0。
- `.\scripts\rust-build.ps1 -SelfTest` → debug 构建 exit 0，`[self-test] 70 passed / 0 skipped / 0 failed of 70`，
  `SELF-TEST: ALL PASSED`。自检实例带 `--self-test`，没有拉起真实看门狗，也没有写日志/崩溃报告。
- `.\scripts\package.ps1` → release 构建 + 自检通过；`dist\Bosun\` 同时包含 `bosun.exe`（43.87 MB）与
  `bosun-watchdog.exe`（0.64 MB）；成功产出 `Bosun-1.2.3-win64-portable.zip`（20.49 MB，含看门狗）与
  `Bosun-1.2.3-win64-setup.exe`（15.10 MB，Inno Setup 6 / lzma2）。
- 把本次 `Bosun-1.2.3-win64-{portable.zip,setup.exe,SHA256SUMS.txt}` 复制到干净的
  `D:\Temp\Bosun-Test\watchdog\verify-dist` 后运行 `verify-release.ps1 -Directory <该目录> -ExpectedCommit 82bcbf73…`
  → `Verified Bosun-1.2.3-win64 package contents, source commit and SHA-256 manifest.`（便携 zip 的
  `Bosun/bosun-watchdog.exe` 存在且非空；SHA-256 清单校验通过）。
  注意本机 `dist\` 还留着上一轮 1.1.0 的三件产物，直接对 `dist\` 跑 verify-release 会因为看到两个
  SHA256SUMS 而报 `Expected a single Bosun SHA-256 manifest.`；需用干净目录或清掉旧产物。
  同时运行 `dist\Bosun\bosun-watchdog.exe --self-check` → OK，版本资源 `ProductName=Bosun /
  ProductVersion=1.2.3 / FileDescription=Bosun crash watchdog`。
  本轮没有跑 `-SmokeInstall`（本机已有同 AppId 的 Bosun 安装，按 m6 笔记不覆盖用户安装）。

构建过程中踩到的两个 Windows 资源坑（已在 build.rs 注释写明）：

1. **manifest 必须带 `<dependency>` 包裹 `<dependentAssembly>`**，否则进程启动报
   `应用程序的并行配置不正确`（SideBySide 事件：dependentAssembly 不是 assembly 的合法子元素）；
2. **不能用 winres 的 `compile()` 吐出的全局 `cargo:rustc-link-lib=dylib=resource`**——它被
   `bosun-app` 依赖后会和主程序自己的 resource.lib 撞 `VERSION 1 / 0x0409`（`CVT1100 资源重复`、
   `LNK1123`）。看门狗改为自行调 `rc.exe` 生成 `bosun-watchdog-resource.lib`，用
   `cargo:rustc-link-arg-bins=…` 只链到自己的 bin；`--self-check`、版本资源
   （ProductName=Bosun / ProductVersion=1.2.3 / FileDescription=Bosun crash watchdog）均验证正常。

实机手动验证建议（未自动化，禁止模拟键鼠）：把 `target\debug\bosun-dev.exe` 的看门狗开关保持默认，
在不带 `--path/--debug-pipe/--session-dir` 的情况下真实启动一次（会使用 `%USERPROFILE%\.dev\bosun`），
确认 `%USERPROFILE%\.dev\bosun\logs\bosun.log` 出现 `watchdog launched`；关窗后 `watchdog.log` 出现
`clean exit ... exiting silently`，没有弹框；异常退出后可观察 `crashes/crash-*.json` 与 TaskDialog。

## 9. 未验证 / 已知风险

- **TaskDialog 的真实人眼点击**未在自动化里验证（禁止模拟键鼠；自动化只用 `--test-mode --no-dialog`）。
  manifest 修复后由 `mt.exe`（提取资源）+ SideBySide 事件日志确认可启动；用户手动验证路径：
  真实崩溃或测试子进程非 0 退出，看门狗弹框，点「打开日志 / 重新启动 Bosun / 退出」。
- **真实访问违例触发 UEF**未在自动化里跑（不故意让桌面程序真崩）；过滤器/报告结构由编译与手写报告单测
  覆盖；`MiniDumpWriteDump` 的运行时大小与成功率未在真实崩溃现场抓过。若 dbghelp 在某些系统上失败，
  代码会删掉 dump 并继续保留 JSON 报告。
- `--auto-restart` 在真实生产启动里不传：生产重启是用户点 TaskDialog 的按钮；`--auto-restart` 只是
  测试/运维可选开关，且同样受滑动窗口限制。
- 看门狗二进制随安装器升级时，旧看门狗若还活着（正常途径会在主进程退出后自行退出），可能短暂锁住
  `bosun-watchdog.exe`；Inno 的 `CloseApplications` 会处理正在运行的程序，极端情况需重试安装。
- 中文/非 ASCII 的用户名在路径脱敏里已覆盖 `Users` 段；若日志自由文本含与 `\Users\` 无关的
  个人路径（例如自定义目录），`redact` 不会识别，这是尽力而为的脱敏而非安全边界。
