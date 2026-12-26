# M6 笔记：release 打包与发行

- 里程碑：M6a（release 打包与发行）
- 日期：2026-12-12
- 关联：[plan-rust-rewrite.md](plan-rust-rewrite.md)、[notes-rust-m0.md](notes-rust-m0.md)

> 只写实测结论与"为什么这么定"，不抄计划。
> 所有数字都来自本机（Windows 11 10.0.26200，x64，32 核）实际跑出来的结果。

> **后续更新（2026-12-24）**：`crates/bosun-watchdog` 落地。release 产物现在成对：`bosun.exe` + `bosun-watchdog.exe`；`scripts/package.ps1`、`scripts/verify-release.ps1`、`packaging/bosun.iss` 与 CI 都同步校验/携带看门狗。下文 §1 的产物表是 M6a 当时的历史数字（不含看门狗），以 [notes-crash-watchdog.md](notes-crash-watchdog.md) 为准。

## 1. 本轮产物

| 产物 | 体积 | 说明 |
|---|---|---|
| `target\release\bosun.exe` | 18.69 MB（19,599,360 B） | 静态 CRT、图标与版本资源已嵌入 |
| `dist\Bosun-1.0.0-alpha.1-win64-portable.zip` | 7.13 MB | 解压得到 `Bosun\bosun.exe`，与 exe 逐字节相同（SHA256 `6351E171…F12D9E`） |
| `dist\Bosun-1.0.0-alpha.1-win64-setup.exe` | 6.33 MB | Inno Setup 6.7.3，lzma2/max |

一条命令出全部产物：`.\scripts\package.ps1`（构建 → 自检 → dist → zip → 安装器，全流程 12.7s，含增量构建；`-SkipBuild` 复跑 9.1s）。

## 2. 版本与元信息

### 2.1 版本号只有一个来源

`Cargo.toml` 的 `[workspace.package] version = "1.0.0-alpha.1"`。三处消费它，都不另存副本：

- `state.version` / 状态栏：`env!("CARGO_PKG_VERSION")`（`crates/bosun-app/src/runtime.rs:18`、`bosun-ui/src/root.rs:3093`）；
- `build.rs` 的版本资源；
- `package.ps1` 读同一个字段，再 `/DAppVersion` 传给 Inno。

自检第 12 项断言 `state["version"] == VERSION`，改为 1.0.0-alpha.1 后 56/56 仍全过。

### 2.2 图标与版本资源：build.rs + winres

`crates/bosun-app/build.rs` + `winres = "0.1"`（build-dependency）。实测产物：

```
ProductName = Bosun
CompanyName = Crequency
FileDescription = Bosun file manager (Rust + GPUI)
FileVersion = 1.0.0.1
ProductVersion = 1.0.0-alpha.1
Icon = 32x32（[System.Drawing.Icon]::ExtractAssociatedIcon 可取出）
```

三个坑写在这里，免得下次重踩：

1. **Windows 的 FILEVERSION 是 4 个 u16，装不下 `-alpha.1`**。数值段取语义版本前三位 + 预发布尾部序号：
   `1.0.0-alpha.1 -> 1.0.0.1`、`1.0.0 -> 1.0.0.0`、`2.3.4-rc2 -> 2.3.4.2`。人读的
   `ProductVersion` 字符串保留完整版本。**build.rs 与 package.ps1 是同一套换算规则**，
   改一处必须改另一处（安装器的 `VersionInfoVersion` 只收数字，必须传第二个 define）。
2. **版本资源里的字符串只写 ASCII**。rc.exe 按系统代码页解析 .rc（中文 Windows cp936、
   英文 cp1252），写中文会让同一个 .rc 在不同机器上编出乱码。`FileDescription` 因此是英文。
3. winres 的 `compile()` 依赖 `rc.exe`：手工构建前先导入 vcvars64（`scripts\msvc-env.ps1`）。
   `package.ps1` 已经做了。

`package.ps1` 不轻信"编进去了"，而是读 `(Get-Item exe).VersionInfo` 断言 `ProductName` 与
`ProductVersion`，不匹配直接失败。

## 3. release 构建

### 3.1 fxc 到底是谁要的

计划里写的是"release 需要 fxc"，实测更严格：**debug 也编 shader**。真正的调用方是
`gpui_renderer_d3d11-0.3.0/build.rs`（GPUI 的依赖），不是 gpui 自己的 build.rs：

- Windows 目标一律调 `fxc.exe`，debug 用 `/Od /Zi`、release 用 `/O3`；
- 找不到时它自己会用 `find_msvc_tools` 去探 Windows SDK —— 这就是"之前没设环境变量也能编"的原因；
- 显式设置仍然值得做：`GPUI_FXC_PATH` 最短路径、行为可预期，且会触发 `rerun-if-env-changed`。

`package.ps1` 的探测顺序：`GPUI_FXC_PATH`（有效则用）→
`C:\Program Files (x86)\Windows Kits\10\bin\<版本>\x64\fxc.exe` 里挑版本号最高的一份。
本机命中 `10.0.26100.0`。只取 x64（构建目标是 x64）。

### 3.2 限流与耗时

固定 `CARGO_BUILD_JOBS=4` + `cargo build -j 4` + 进程 BelowNormal（GPUI release 编译很重，
本机是用户日常在用的机器）。实测：

| 场景 | 耗时 |
|---|---|
| 冷构建：依赖树 + 工作区（-j 4） | 约 2 分 52 秒（172s；中途因 build.rs 类型错误中断，所以是下界） |
| 修好 build.rs 后的成功构建（依赖已缓存，含 link） | 24.2s |
| `package.ps1` 二次运行（无改动） | 构建 0.6s，全流程 12.7s |

即**冷启动全量 release 构建约 3 分钟出头**，不是计划里担心的 5–15 分钟；日常增量在 30s 内。

### 3.3 CRT：静态，发行包不需要 VC++ 运行库（已实测）

`RUSTFLAGS=-C target-feature=+crt-static`，**与 GPUI / windows 0.62 / image 全链路不冲突**。
证据是 `dumpbin /dependents target\release\bosun.exe` 的输出里**没有** `vcruntime140.dll`、
`msvcp140.dll`、`ucrtbase.dll`，只有系统 DLL：kernel32 / user32 / dwmapi / d3d11 / dxgi /
dcomp / d3dcompiler_47（延迟）/ shell32 / ole32 / combase / dwrite / uiautomationcore 等。

一个容易误判的点：依赖表里有 **`icuuc.dll`**，它不是第三方 DLL，而是 Windows 11 自带
（`C:\Windows\System32\icuuc.dll`，同目录还有 icu.dll / icuin.dll）。`where.exe icuuc.dll`
可复核，别因此往 dist 里塞 ICU。

### 3.4 与 `rust-build.ps1 -Release` 的差异（必须知道）

`scripts\rust-build.ps1 -Release` **不带** `RUSTFLAGS`，产物是**动态 CRT**；`package.ps1` 的产物是静态 CRT。
两者共用 `target\release`，所以先跑前者再跑后者会触发整树重编（RUSTFLAGS 变化会改指纹）。
出包一律走 `package.ps1`；`rust-build.ps1 -Release` 只用于快速冒烟。
（本轮边界不允许改 rust-build.ps1，故只在此记录。）

## 4. scripts/package.ps1（新写）

流程与断言（任何一步失败都抛错退出，不会产出半成品）：

1. 从 `Cargo.toml` 读版本（只读 `[workspace.package]` 段，避免误取依赖的 version）；
2. 探测 fxc → 设置 `GPUI_FXC_PATH`；导入 vcvars64；限流参数；
3. `cargo build --release -j 4`，计时；
4. 跑 `target\release\bosun.exe --self-test`：**必须退出码 0 且输出 `SELF-TEST: ALL PASSED`**，
   带 120s 超时兜底（自检卡死不能让打包挂着）；
5. 断言 exe 的 `ProductName` / `ProductVersion`；
6. 组装 `dist\Bosun`（先清空）；随包 DLL 列表目前为空——见下；
7. 便携 zip：整目录打包，解压得到 `Bosun` 一层（不是把 exe 撒在下载目录）；
8. ISCC：`/DAppVersion=<cargo version>`（+ `/DAppVersionNumeric`）；断言安装器按
   `Bosun-<version>-win64-setup.exe` 落地；
9. 汇总打印 exe / zip / setup 体积与路径。

**随包 DLL 为空是结论，不是漏做**：windows crate 只链系统 DLL，静态 CRT 不带 vcruntime，
`WebView2Loader.dll` 属于 M4 预览子系统（当前 `bosun-preview` 还是占位 crate）。脚本里留了
`$runtimeDlls` 列表，M4 落地时把 DLL 加进去即可。

## 5. packaging/bosun.iss（改成 Rust 产物）

- 源：`dist\Bosun\*`；图标 `assets\logo\bosun.ico`；AppName `Bosun`；AppId 沿用 Qt 线的 GUID
  （`{A96E2602-…}`），升级时才能被识别成同一个应用；
- 版本：`/DAppVersion`（显示）+ `/DAppVersionNumeric`（`VersionInfoVersion` 只收数字）；
- 安装到 `{autopf}\Bosun`：非管理员时即 `%LOCALAPPDATA%\Programs\Bosun`，
  用户选"为所有用户安装"时才是 Program Files；开始菜单快捷方式照旧，桌面图标默认不勾；
- `[InstallDelete]` 只清 Qt 线遗留的部署目录（platforms / imageformats / qml …），
  **没有** `[UninstallDelete]`：用户的 `settings.json` / `session.json` 在数据目录
  （默认 `%USERPROFILE%\.bosun`），不在 `{app}` 下，卸载只删安装目录；
- 去掉了 Qt 线的 CrashHelper 断言与 Everything/ffmpeg 下载入口（Rust 线当前两者都没有实现，
  留入口等于承诺不存在的功能）。

安装器实测元数据：`ProductName=Bosun`、`FileVersion=1.0.0-alpha.1`、
`ProductVersion=1.0.0.1`、安装器自身图标可取（32x32）。

**没有跑真实安装**，原因写在 §7.5：本机已有一份 Qt 线 v0.3.1 装在同一 AppId 下，静默安装会把它
"升级"掉（改写卸载项、很可能复用旧目录），不是可以随手做的验证。

## 6. CI

- `.github/workflows/ci.yml` **未改动**（仍是 debug 构建 + `--self-test`）；
- 新增 `.github/workflows/release.yml`：只 `push tag v*` 触发 →
  `dtolnay/rust-toolchain@stable` + rust-cache（独立前缀）→ 校验 tag 与 Cargo.toml 版本一致 →
  用 vswhere 确认 VS、在 Windows SDK 里挑 x64 fxc 写进 `GITHUB_ENV` → 确保 Inno Setup 6 →
  `.\scripts\package.ps1` → `softprops/action-gh-release@v2` 上传 zip/setup（**draft**）。
  发布用草稿是刻意的：仓库约定"验证在前、发布在后"，自动把 tag 变成线上版等于跳过人工确认。
- **本轮没有真跑 CI**：既没有推 tag 的授权，也没有远端 runner 可用。release.yml 的 YAML 用
  PyYAML 解析通过，但"在 GitHub 上跑通"这件事未经验证，如实标注。

## 7. 验收记录

### 7.1 release 构建与自检

```
cargo build --release -j 4（GPUI_FXC_PATH + crt-static）→ exit 0，24.2s（增量）
target\release\bosun.exe --self-test → exit 0，3550ms
[self-test] 56/56 checks passed (dataDir=C:\Users\...\.dev\bosun)
SELF-TEST: ALL PASSED
```

### 7.2 package.ps1

```
[package] Bosun 1.0.0-alpha.1
[package] GPUI_FXC_PATH=C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\fxc.exe
[package] self-test: [self-test] 56/56 checks passed | SELF-TEST: ALL PASSED
[package] 版本资源：ProductName=Bosun FileVersion=1.0.0.1 ProductVersion=1.0.0-alpha.1
[package] 便携包：…-win64-portable.zip（7.13 MB）
[package] 安装器：…-win64-setup.exe（6.33 MB）
[package] 版本 1.0.0-alpha.1 · release 构建 0.6s · 全流程 12.7s
```

### 7.3 便携包解压后能启动（release 版窗口）

解压到 `D:\Temp\Bosun-Test\portable-1.0.0-alpha.1`，用解压出来的 exe 起实例：

```
Bosun\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-rel
```

pipe 探针结果（`scripts\ui.ps1`）：

```
version=1.0.0-alpha.1  uiBackend=gpui  dpi=1.5  backdrop=acrylic
windowRect=1942x1211
navigate fs:D:/Temp/Bosun-Test/m1-session → ok，location 切换成功，entryCount=1
shot → source=wgc，1924x1202
```

截图 `D:\Temp\Bosun-Test\m6-release-shot2.png`（另存一份到 `.meta` 备查）：导航树、页签、
文件列表（session.json 有图标/类型/大小）、状态栏 `Bosun 1.0.0-alpha.1 · GPUI 0.3.0` 都在。

### 7.4 10 分钟 soak

20 次 `{"cmd":"ping"}`，间隔 30s（首尾跨 570s），每次同时读进程计数器。工作集单位 MB：

```
 n  时间      运行秒  工作集  私有内存  CPU秒  句柄  线程
 1  18:35:33     49   93.6    90.6    2.5   863   121
 5  18:37:34    169   93.7    90.6    6.1   862   119
10  18:40:04    320   94.0    90.6   11.0   860   119
15  18:42:34    470   94.0    90.7   16.4   854   118
20  18:45:04    620   94.0    90.7   21.4   858   119
```

- ping 20/20 全回 `{"ok":true}`；
- 预热 1 分钟后工作集 **93.5–94.2 MB**，首 93.7 → 末 94.0（净 +0.3 MB，峰差 0.7 MB），
  没有持续增长的趋势；私有内存稳定在 90.5–90.8 MB；
- 句柄 858–863、线程 118–119，10 分钟无泄漏迹象；
- CPU 累计 2.5s → 21.4s（约 19s / 570s ≈ 单核 3%，对 32 核机器可忽略）。

结论：release 版在"窗口开着、只被 ping"的空闲状态下内存稳定在 **约 94 MB 工作集**。

### 7.5 本轮明确没做 / 没验证

1. **真实安装与卸载**：本机 `%LOCALAPPDATA%\Bosun` 已有一份 Qt 线 **v0.3.1**（HKCU 卸载项
   `DisplayVersion=0.3.1`、开始菜单 `Bosun.lnk` 都在），安装器沿用同一 AppId；静默安装会被
   Inno 当成"升级"，改写用户的卸载项并很可能复用旧目录，属于会动用户已安装应用的破坏性操作。
   交付前应在一台干净机器/虚拟机里跑：
   `Bosun-…-setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART`（默认装到
   `%LOCALAPPDATA%\Programs\Bosun`）→ 验证开始菜单快捷方式与程序启动 → 卸载 → 确认
   `%USERPROFILE%\.bosun` 下的设置与会话仍在。
2. **GitHub Actions 实际执行**：见 §6，没有 runner，只能保证 YAML 可解析、步骤与本地脚本一致。
3. **8 小时挂机**：按任务边界改为 10 分钟 soak（§7.4）。
4. **代码签名**：没有证书，安装器与 exe 未签名，SmartScreen 会提示"未知发布者"；
   `bosun.iss` 里保留了 `UseSignTool` 钩子，有证书时脚本传 `/Sbosun` 即可。
