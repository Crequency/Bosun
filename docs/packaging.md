# 打包（Windows）

> 历史资料。当前 Rust 版的开发、构建和发布步骤请查阅[开发指南](development.md)。

一条命令出包：

```powershell
pwsh -File scripts\package.ps1
```

跑完在 `dist\` 下得到三样东西（版本号取自 `CMakeLists.txt` 的 `project(Bosun VERSION ...)`，当前 `0.2.1`）：

| 产物 | 大小（参考） | 说明 |
| --- | --- | --- |
| `dist\Bosun\` | ~69 MB / 1289 个文件 | 部署好的可运行目录，两个产物的共同来源 |
| `dist\Bosun-<version>-win64-portable.zip` | ~27 MB | 便携包，解压即用，不写注册表 |
| `dist\Bosun-<version>-win64-setup.exe` | ~19 MB | Inno Setup 6 安装器（per-user，免 UAC） |

`dist\` 整个目录在 `.gitignore` 里，不进版本库。

## 四个可调参数

| 参数 | 默认 | 用途 |
| --- | --- | --- |
| `-Version <x.y.z>` | 读 `CMakeLists.txt` | 覆盖产物版本号；CI 用 tag 覆盖。与声明值不一致时告警但不中断（CI 自己决定要不要拦） |
| `-SignTool "<命令>"` | 空（不签名） | 原样交给 ISCC 的 `/Sbosun=...`，`bosun.iss` 里用 `SignTool=sbosun` 引用。命令里的 `$f` 由 Inno 替换成待签名文件 |
| `-SkipBuild` | 关 | 跳过 cmake，直接用 `build\release\bin\Bosun.exe`（构建与打包分两步跑时用） |
| `-SkipInstaller` | 关 | 只出便携 ZIP，完全不碰 Inno |

例子：

```powershell
# 只出便携包（没装 Inno 时也能跑）
pwsh -File scripts\package.ps1 -SkipInstaller

# CI：tag v0.2.2 -> 覆盖版本号并带签名
pwsh -File scripts\package.ps1 -Version 0.2.2 -SignTool 'signtool.exe sign /fd sha256 /f C:\secrets\bosun.pfx /p $env:PFX_PASSWORD $f'
```

## 脚本做了什么

1. **解析版本**：正则读 `CMakeLists.txt` 的 `project(Bosun VERSION x.y.z)`，`-Version` 可覆盖。版本号只有一个来源，避免"CMake 写 0.2.1、安装器写 0.2.2"这种对不上的状态。
2. **release 构建**：`. .\scripts\env.ps1` 之后 `cmake --preset release` + `cmake --build --preset release`。即使 `-SkipBuild` 也会先 source 环境——`windeployqt` 与 MinGW 运行时都在那套 PATH 里。
3. **清理 `dist\`**：产物目录整块重来。上一版残留的 DLL 混进新包，是最难查的一类运行时故障。
4. **windeployqt**：`--release --no-translations --no-opengl-sw --qmldir qml --dir dist\Bosun`。
   - `--qmldir qml` 是必须的：QML 都编译进 qrc 了，windeployqt 扫可执行文件看不出运行时才加载的 QtQuick.Controls 样式模块，给它源码目录才会把 qml\ 下的依赖（含 FluentWinUI3 样式）一起拷出来。
   - `--no-translations` 省掉几十 MB 用不上的 .qm（界面文案由 QML 的 qsTr 决定）。
   - `--no-opengl-sw` 省掉 20 MB 的 opengl32sw.dll：Qt 6 在 Windows 上默认走 D3D11（QRhi），只有"强制 OpenGL 后端 + 没显卡驱动"时才需要它。
5. **补 MinGW 运行时**：`libgcc_s_seh-1.dll` / `libstdc++-6.dll` / `libwinpthread-1.dll`。`windeployqt --compiler-runtime` 只覆盖 MSVC 的情形，MinGW 这三个不显式抄进来，用户双击就只会看到"找不到 libgcc_s_seh-1.dll"。
6. **检查部署结果**：逐项断言关键文件（Qt DLL、`platforms\qwindows.dll`、`imageformats\qico.dll`、FluentWinUI3 的 qmldir 与样式插件、三个 MinGW DLL），缺一个就报错退出并列出缺哪些——比等到用户那边闪退强。
7. **自检闸门**：在 `dist\Bosun` 里跑 `Bosun.exe --self-test`，非 0 就中止。等价于"用户解压后直接双击"的最强证据：DLL、插件、CRT 任何一样缺了，这一步就过不去。注意 Bosun 是 WIN32 子系统程序，PowerShell 用 `&` 直接调它既拿不到输出也不刷新 `$LASTEXITCODE`，所以脚本用 `Start-Process -Wait -RedirectStandardError` 显式等待并重定向日志。
8. **便携 ZIP**：`Compress-Archive dist\Bosun\*`，压缩包根目录就是 `Bosun.exe`（解压即用，不套一层目录）。
9. **安装器**：找 `ISCC.exe`（PATH → `%LOCALAPPDATA%\Programs\Inno Setup 6` → `%ProgramFiles(x86)%\Inno Setup 6` → `%ProgramFiles%\Inno Setup 6`），找到就 `ISCC /DAppVersion=<v> packaging\bosun.iss`；**没找到只打印安装指引并继续**，便携包照常产出，退出码仍为 0。
10. 打印 `dist\` 下的产物清单与大小。

## 安装器（packaging\bosun.iss）

- **per-user 默认**：`DefaultDirName={localappdata}\Bosun` + `PrivilegesRequired=lowest`，装上不需要管理员、不弹 UAC，卸载项进 HKCU。想装到 Program Files 的用户可以在欢迎页切到"为所有用户安装"（`PrivilegesRequiredOverridesAllowed=dialog`），目录仍是 `{localappdata}\Bosun`——提权后跑的还是同一个用户的令牌，路径不变，行为可预期。
- **AppId 不可改**：`{A96E2602-81FD-404D-8E9C-60D9F990A89F}` 是"同一个应用"的身份证，升级认旧版本、卸载清注册表都靠它。改了会让新旧版本在"已安装应用"里共存，卸载也清不干净。
- **向导 3 步**：选目录 → 安装 → 完成（没有组件页，开始菜单组页也关掉了）。
- **单实例**：`SetupMutex` 保证安装器同一时刻只跑一份；`CloseApplications=yes` 让正在运行的 Bosun 被 Restart Manager 关掉，避免"文件被占用"这种要用户猜的失败。应用自身的单实例由程序负责（它没有可供 `AppMutex` 复用的命名互斥量，所以这里没写 `AppMutex`）。
- **升级时清旧插件**：`[InstallDelete]` 先删掉 `platforms`、`imageformats`、`iconengines`、`qml`、`tls` 等 Qt 侧目录再装新的。Qt 一换版本，插件改名/消失是常态，残留旧 DLL 会被加载器优先选中，表现成"装完图标或样式随机坏掉"。
- **不捆绑依赖，只在完成页给入口**：Finish 页有两个默认不勾选的下载项——Everything（全盘搜索索引）与 ffmpeg（视频帧预览）。缺了它们 Bosun 照样能开，只是对应功能为空，所以不做强依赖也不预装。
- **语言**：`Default.isl`（英文）恒在；简体中文属 Inno 的非官方翻译，Inno 6 安装包不自带，脚本探测到 `packaging\ChineseSimplified.isl` 或 Inno 的 `Languages\` 里有它时才加进 `[Languages]`，并作为默认语言。都没有就只有英文界面，**不会因此编译失败**。
- **签名可选**：传了 `-SignTool` 才定义 `UseSignTool` 与 `/Sbosun`，`.iss` 里对应写 `SignTool=sbosun`；没传就什么都不写，产物是未签名安装器。

## 为什么这样选

- **per-user 优先**：文件管理器是个人工具，装到自己账户下不需要管理员权限，卸载也不会留下"管理员装的东西当前用户删不掉"这种烂摊子；代价是多人共用一台机器时每个用户各装一份。
- **不做自动更新**：自动更新要维护更新源、签名、回滚，收益却低于"用户自己下载新版覆盖安装"。手册里写清楚即可。
- **不捆绑 Everything / ffmpeg**：两者的版本、许可证、升级节奏都不该由 Bosun 承担；Everything 的服务/索引器尤其不该被静默装进用户机器。默认不勾选、给官方下载地址，是最小惊讶的做法。
- **不签名**：目前没有代码签名证书。未签名安装器首次运行会被 SmartScreen 拦一次（"更多信息 → 仍要运行"），这是明确的已知代价；`-SignTool` 参数位留好了，证书到位就能一键带上。

## 验证方法

```powershell
# 1) 便携包：解压到临时目录后直接跑自检
Expand-Archive dist\Bosun-0.2.1-win64-portable.zip -DestinationPath D:\Temp\pack-verify\portable -Force
D:\Temp\pack-verify\portable\Bosun.exe --self-test   # 期望 exit 0 / SELF-TEST: ALL PASSED

# 2) 安装器：静默装到临时目录，再跑自检，再卸载
dist\Bosun-0.2.1-win64-setup.exe /VERYSILENT /CURRENTUSER /DIR=D:\Temp\pack-verify\installed /LOG=D:\Temp\pack-verify\install.log
D:\Temp\pack-verify\installed\Bosun.exe --self-test
D:\Temp\pack-verify\installed\unins000.exe /VERYSILENT
```

自检只覆盖文件操作，**不碰 QML**。要验证 Qt 插件/样式/QML 链路是否齐全，用应用自带的 `--screenshot`（不是模拟输入，只是让窗口渲染一次就退出）：

```powershell
dist\Bosun\Bosun.exe --screenshot D:\Temp\pack-verify\shot.png --path D:\Temp\Bosun-Test
```

`shot.png` 能生成、日志里没有 QML 报错，就说明 `qml\` 下的样式模块与插件都到位了。

## CI 怎么用

```yaml
- name: Package
  shell: pwsh
  run: |
    choco install innosetup --no-progress -y   # 或 winget install --id JRSoftware.InnoSetup -e
    .\scripts\package.ps1 -Version ${{ github.ref_name }}
- uses: actions/upload-artifact`v4
  with:
    name: Bosun-win64
    path: dist\Bosun-*-win64-*
```

要点：

- `-Version` 传 tag 去掉 `v` 的值；脚本会检查与 `CMakeLists.txt` 是否一致，不一致会告警，CI 可以拿这条告警当"忘了改版本号"的信号。
- 想只出便携包（例如没有 Inno 的 runner）：加 `-SkipInstaller`，脚本不会失败。
- 签名证书用 secret 落到临时文件，再把 `-SignTool` 里的 `$f` 占位符交给 Inno；证书路径与口令都别硬编码进脚本。

## 已知限制 / 可做的后续

- **安装器未在 CI 上验过**：本机（Inno Setup 6.7.3）已验证静默安装 + 自检 + 卸载，但 CI runner 上的 Inno 版本与路径需要在接线时确认。
- **未裁剪体积**：windeployqt 会把 QtQuick.Controls 的**所有**样式（Basic/Fusion/Imagine/Material/Universal/Windows/FluentWinUI3）都拷进来，即使程序固定用 FluentWinUI3；`qmltooling\`（11 个调试插件）也在包里。要减体积得在部署后删目录，但那会跟 Qt 版本的目录结构绑定，属于"知道自己在做什么再做"的优化，当前优先保证能跑。
- **中文安装界面需要自备语言文件**：把官方非官方翻译 `ChineseSimplified.isl`（对应 Inno 6 的版本）放到 `packaging\ChineseSimplified.isl`，重跑脚本即生效。
- **未签名**：SmartScreen 会提示未知发布者；证书参数位已留。
- **没有自动更新**：升级靠下载新版覆盖安装，`AppId` 相同会被识别为同一应用（用户目录与设置在 `%LOCALAPPDATA%\Crequency\Bosun`，安装不动它）。
