; Bosun Windows 安装器（Inno Setup 6）——Rust + GPUI 线
;
; 编译入口不是直接双击本文件，而是 scripts\package.ps1 —— 它负责 release 构建、组装
; dist\Bosun（便携目录）并调用 ISCC。手工编译示例：
;   ISCC.exe /DAppVersion=1.0.0-alpha.1 /DAppVersionNumeric=1.0.0.1 packaging\bosun.iss
;
; 版本号不写死：唯一来源是 workspace Cargo.toml 的 [workspace.package] version，
; 由 package.ps1（或 CI）读出来再用 /D 传入。两个 define 分开是因为 Windows 的
; 文件版本资源是 4 个 u16，装不下 "-alpha.1"：AppVersion 是给人看的完整版本，
; AppVersionNumeric 只用于 VersionInfoVersion（数值段 + 预发布序号，1.0.0-alpha.1 -> 1.0.0.1）。
#ifndef AppVersion
  #error 缺少 /DAppVersion=<x.y.z[-pre]>：请用 scripts\package.ps1 出包
#endif
#ifndef AppVersionNumeric
  #error 缺少 /DAppVersionNumeric=<a.b.c.d>：Windows 版本资源只接受数字
#endif

; dist\Bosun 是便携包与安装器的共同来源，没组装过就不该进 Inno（否则会打出一个空安装器）。
#if !FileExists(AddBackslash(SourcePath) + '..\dist\Bosun\bosun.exe')
  #error 找不到 ..\dist\Bosun\bosun.exe：先跑 scripts\package.ps1 组装 dist
#endif
; 看门狗是独立 exe（不依赖 GPUI）；缺了它主程序仍能启动，但崩溃守护静默失效——发行包必须成对。
#if !FileExists(AddBackslash(SourcePath) + '..\dist\Bosun\bosun-watchdog.exe')
  #error 找不到 ..\dist\Bosun\bosun-watchdog.exe：先跑 scripts\package.ps1 组装 dist
#endif

#define AppName "Bosun"
#define AppExeName "bosun.exe"
#define AppPublisher "Crequency"
#define AppUrl "https://github.com/Crequency/Bosun"
; AppId 是"同一个应用"的身份证：升级时靠它认出旧版本、卸载时靠它清理注册表项。
; 一旦发布就不能改——Qt 线（v0.3.x）用的就是这个 GUID，改了会让新旧版本并存。
#define AppIdGuid "{{A96E2602-81FD-404D-8E9C-60D9F990A89F}"

[Setup]
AppId={#AppIdGuid}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppUrl}
AppSupportURL={#AppUrl}/issues
AppUpdatesURL={#AppUrl}/releases

; 运行时依赖：release 产物是**静态 CRT**（RUSTFLAGS=-C target-feature=+crt-static 构建，
; 见 scripts\package.ps1）。暂存目录包含 bosun.exe、bosun-watchdog.exe、许可证、第三方声明和对应源码信息。
; 如果改用动态 CRT，需要另行分发 VC++ 运行时。
; 只链系统 DLL：d3d11 / dwmapi / d3dcompiler_47 / shell32 / ole32 等，都是 Windows 自带。

; 默认按用户安装：不需要管理员权限、不弹 UAC，卸载项进 HKCU。
; {autopf} 在非管理员模式下自动解析为 {localappdata}\Programs；用户切到"为所有用户安装"
; （提权）时才会落到 Program Files，同一个安装器两种模式都成立。
DefaultDirName={autopf}\Bosun
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog

ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 1809 是 GPUI（D3D11 + DirectComposition）在本项目里的最低验证版本。
MinVersion=10.0.17763

; 安装器单实例；CloseApplications 让正在运行的 Bosun 被 Restart Manager 关掉，
; 避免"文件被占用"这种需要用户猜的失败。
SetupMutex=Crequency.Bosun.Setup
CloseApplications=yes
RestartApplications=no

OutputDir={#SourcePath}..\dist
OutputBaseFilename=Bosun-{#AppVersion}-win64-setup
SetupIconFile={#SourcePath}..\assets\logo\bosun.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
; 注意：不要加 UninstallDisplayName 之外的花样，也不要写 [UninstallDelete] 指向用户数据。
; 用户的 settings.json / session.json 在数据目录（默认 %USERPROFILE%\.bosun），
; 不在 {app} 下；卸载只删安装目录，删除用户数据必须是用户自己动手。

Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
AllowNoIcons=yes

VersionInfoVersion={#AppVersionNumeric}
VersionInfoTextVersion={#AppVersion}
VersionInfoCompany={#AppPublisher}
VersionInfoDescription={#AppName} installer
VersionInfoProductName={#AppName}
VersionInfoProductVersion={#AppVersionNumeric}
VersionInfoCopyright={#AppPublisher}

; 签名是可选的：脚本传了 -SignTool 才会定义 UseSignTool 与 /Sbosun 签名工具。
; 没有证书时这里什么都不写，安装器就是未签名产物（SmartScreen 会提示"未知发布者"）。
#ifdef UseSignTool
SignTool=sbosun
#endif

[Languages]
; 简体中文属于 Inno 的非官方翻译，Inno 6 安装包并不自带；package.ps1 探测到
; packaging\ChineseSimplified.isl 时传 /DChineseIsl，否则仅英文（不因缺翻译而编译失败）。
#ifdef ChineseIsl
Name: "chinesesimplified"; MessagesFile: "{#ChineseIsl}"
#endif
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
english.CreateStartMenuShortcut=Create a &Start menu shortcut
#ifdef ChineseIsl
chinesesimplified.CreateStartMenuShortcut=创建开始菜单快捷方式(&S)
#endif

[Tasks]
Name: "startmenuicon"; Description: "{cm:CreateStartMenuShortcut}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[InstallDelete]
; Remove a shortcut left by an older installation if the user opts out on upgrade.
Type: files; Name: "{autoprograms}\{#AppName}.lnk"; Tasks: not startmenuicon
; 只清 Qt 线留下的部署目录：从 v0.3.x 升级上来时它们会和新产物混在一起（旧 Qt 插件
; 被加载器优先选中，表现成"装完就坏"）。这些目录都是安装器自己部署的，不含用户数据。
Type: filesandordirs; Name: "{app}\platforms"
Type: filesandordirs; Name: "{app}\imageformats"
Type: filesandordirs; Name: "{app}\iconengines"
Type: filesandordirs; Name: "{app}\styles"
Type: filesandordirs; Name: "{app}\qml"
Type: filesandordirs; Name: "{app}\tls"
Type: filesandordirs; Name: "{app}\networkinformation"
Type: filesandordirs; Name: "{app}\generic"
Type: filesandordirs; Name: "{app}\platforminputcontexts"
; 旧线的可执行文件名是 Bosun.exe（大写）：Windows 文件系统大小写不敏感，同目录下
; bosun.exe 会直接覆盖它，不需要额外删除。

[Files]
Source: "{#SourcePath}..\dist\Bosun\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: startmenuicon
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
