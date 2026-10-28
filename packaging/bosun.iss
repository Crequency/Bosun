; Bosun Windows 安装器（Inno Setup 6）
;
; 编译入口不是直接双击本文件，而是 scripts\package.ps1 —— 它负责先构建、windeployqt 组装
; dist\Bosun，再用 ISCC 把这里的 [Files] 打进安装器。手工编译示例：
;   ISCC.exe /DAppVersion=0.2.1 packaging\bosun.iss
;
; 版本号不写死：唯一来源是 CMakeLists.txt 的 project(Bosun VERSION ...)，由脚本 /D 传入。
#ifndef AppVersion
  #error 缺少 /DAppVersion=<x.y.z>：请用 scripts\package.ps1 出包，或手工 ISCC /DAppVersion=...
#endif

; dist\Bosun 是便携包与安装器的共同来源，没组装过就不该进 Inno（否则会打出一个空安装器）。
#if !FileExists(AddBackslash(SourcePath) + '..\dist\Bosun\Bosun.exe')
  #error 找不到 ..\dist\Bosun\Bosun.exe：先跑 scripts\package.ps1 组装 dist
#endif

; 崩溃看门狗：Bosun 启动时会拉起同目录的 CrashHelper.exe，缺了它崩溃就没有弹窗。
#if !FileExists(AddBackslash(SourcePath) + '..\dist\Bosun\CrashHelper.exe')
  #error 找不到 ..\dist\Bosun\CrashHelper.exe：先跑 scripts\package.ps1 组装 dist
#endif

#define AppName "Bosun"
#define AppExeName "Bosun.exe"
#define AppPublisher "Crequency"
#define AppUrl "https://github.com/Crequency/Bosun"
; AppId 是"同一个应用"的身份证：升级时靠它认出旧版本、卸载时靠它清理注册表项。
; 一旦发布就不能改，改了会让新版本与旧版本共存在"已安装应用"里，卸载也清不干净。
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

; 默认按用户安装：不需要管理员权限、不弹 UAC，卸载项进 HKCU。
; PrivilegesRequiredOverridesAllowed=dialog 允许想装到 Program Files 的用户在欢迎页自己切到
; "为所有用户安装"。注意目录仍是 {localappdata}\Bosun：提权后运行的是同一个用户的令牌，
; {localappdata} 还是同一个路径，行为可预期。
DefaultDirName={localappdata}\Bosun
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog

ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Qt 6.8 的 Windows 下限就是 10 1809；更老的系统连 Qt6Core 都加载不起来。
MinVersion=10.0.17763

; 单实例：安装器同一时刻只允许跑一份（应用自身的单实例由程序负责，它没有可供 AppMutex 复用的
; 命名互斥量，所以这里只管安装器自己）。CloseApplications 让正在运行的 Bosun 被安装程序
; 通过 Restart Manager 关掉，避免"文件占用"这种需要用户猜的失败。
SetupMutex=Crequency.Bosun.Setup
CloseApplications=yes
RestartApplications=no

OutputDir={#SourcePath}..\dist
OutputBaseFilename=Bosun-{#AppVersion}-win64-setup
SetupIconFile={#SourcePath}..\assets\logo\bosun.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}

Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
AllowNoIcons=yes

VersionInfoVersion={#AppVersion}
VersionInfoCompany={#AppPublisher}
VersionInfoDescription={#AppName} installer
VersionInfoProductName={#AppName}
VersionInfoProductVersion={#AppVersion}
VersionInfoCopyright={#AppPublisher}

; 签名是可选的：脚本传了 -SignTool 才会定义 UseSignTool 与 /Sbosun 签名工具。
; 没有证书时这里什么都不写，安装器就是未签名产物（SmartScreen 会提示"未知发布者"）。
#ifdef UseSignTool
SignTool=sbosun
#endif

[Languages]
; 简体中文属于 Inno 的非官方翻译，Inno 6 安装包并不自带；脚本探测到 packaging\ChineseSimplified.isl
; 或 Inno 的 Languages\ 里有它时才加，并以它作为默认语言，否则仅英文（不因缺翻译而编译失败）。
#ifdef ChineseIsl
Name: "chinesesimplified"; MessagesFile: "{#ChineseIsl}"
#endif
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[InstallDelete]
; 升级时先清掉旧版本的 Qt 侧目录：Qt 一换版本，插件改名/消失是常态，残留的旧 DLL 会被
; 加载器优先选中，表现成"装完图标或样式随机坏掉"。只删我们自己部署的那几个目录，不动用户数据。
Type: filesandordirs; Name: "{app}\platforms"
Type: filesandordirs; Name: "{app}\imageformats"
Type: filesandordirs; Name: "{app}\iconengines"
Type: filesandordirs; Name: "{app}\styles"
Type: filesandordirs; Name: "{app}\qml"
Type: filesandordirs; Name: "{app}\tls"
Type: filesandordirs; Name: "{app}\networkinformation"
Type: filesandordirs; Name: "{app}\generic"
Type: filesandordirs; Name: "{app}\platforminputcontexts"

[Files]
Source: "{#SourcePath}..\dist\Bosun\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
; 可选依赖不做捆绑，只在完成页给两个默认不勾选的下载入口：
; Everything 提供全盘搜索索引，ffmpeg 提供视频抽帧；缺了它们 Bosun 能正常开，只是对应功能为空。
Filename: "https://www.voidtools.com/"; Description: "下载 Everything（全盘搜索索引依赖，装好后重开 Bosun 生效）"; Flags: shellexec postinstall unchecked nowait
Filename: "https://ffmpeg.org/download.html"; Description: "下载 ffmpeg（视频帧预览依赖，解压后把 bin 目录加入 PATH）"; Flags: shellexec postinstall unchecked nowait
