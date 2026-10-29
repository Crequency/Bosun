<#
.SYNOPSIS
  一条命令出包：release 构建 → dist\Bosun → 便携 ZIP →（装了 Inno Setup 时）安装器。

.DESCRIPTION
  版本号的唯一来源是 CMakeLists.txt 的 project(Bosun VERSION x.y.z)，本脚本自己解析；
  -Version 只用于覆盖（CI 用 tag 覆盖，覆盖值与声明值不一致时告警）。

  dist\Bosun 里的文件是两个产物的唯一来源：便携 ZIP 直接打包它，安装器的 [Files] 也从它取。
  两套产物共用同一份部署结果，就不会出现"便携能跑、装完少一个插件"这类分叉问题。

  MinGW 运行时不归 windeployqt 管（--compiler-runtime 只对 MSVC 有效），这里显式补
  libgcc_s_seh-1.dll / libstdc++-6.dll / libwinpthread-1.dll：少一个，用户双击只会看到
  "找不到 libgcc_s_seh-1.dll"，而没有任何提示能指向打包流程。

.PARAMETER Version
  覆盖版本号（默认取 CMakeLists.txt 的 project VERSION）。只接受 x.y.z。
  CI 里通常传 git tag 去掉前缀后的值。

.PARAMETER SignTool
  可选的签名命令，原样交给 ISCC 的 /S 定义（bosun.iss 里用 SignTool=sbosun 引用）。形如
  'signtool.exe sign /fd sha256 /f C:\path\cert.pfx /p 密码 $f'——其中 $f 由 Inno 替换成
  待签名文件。不传就不签名，安装器里也不会写 SignTool。

.PARAMETER SkipBuild
  跳过 cmake 构建，直接拿 build\release\bin\Bosun.exe 出包（构建与打包分成两步跑时用）。

.PARAMETER SkipInstaller
  只出便携 ZIP，不碰 Inno Setup（没装 Inno 或只想验证便携包时用）。

.EXAMPLE
  pwsh -File scripts\package.ps1

.EXAMPLE
  pwsh -File scripts\package.ps1 -Version 0.2.2 -SkipBuild
#>
[CmdletBinding()]
param(
    [string]$Version,
    [string]$SignTool,
    [switch]$SkipBuild,
    [switch]$SkipInstaller
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$distDir = Join-Path $repoRoot 'dist'
$stageDir = Join-Path $distDir 'Bosun'
$releaseExe = Join-Path $repoRoot 'build\release\bin\Bosun.exe'
$issPath = Join-Path $repoRoot 'packaging\bosun.iss'

Set-Location $repoRoot

function Write-Step {
    param([string]$Text)
    Write-Host ''
    Write-Host "==> $Text" -ForegroundColor Cyan
}

function Write-Note {
    param([string]$Text)
    Write-Host "    $Text" -ForegroundColor DarkGray
}

function Resolve-AppVersion {
    param([string]$Override)
    $cmake = Get-Content -Raw (Join-Path $repoRoot 'CMakeLists.txt')
    $match = [regex]::Match($cmake, 'project\s*\(\s*Bosun\s+VERSION\s+(?<v>[0-9]+\.[0-9]+\.[0-9]+)')
    if (-not $match.Success) {
        throw '无法从 CMakeLists.txt 解析 project(Bosun VERSION x.y.z)'
    }
    $declared = $match.Groups['v'].Value
    if ([string]::IsNullOrWhiteSpace($Override)) {
        return $declared
    }
    if ($Override -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
        throw "-Version 必须是 x.y.z 形式，收到：$Override"
    }
    if ($Override -ne $declared) {
        Write-Warning "-Version $Override 与 CMakeLists.txt 声明的 $declared 不一致：产物按 $Override 打包，版本号请记得同步"
    }
    return $Override
}

function Invoke-Build {
    Write-Step 'release 构建'
    if (-not (Test-Path (Join-Path $repoRoot 'build\release\CMakeCache.txt'))) {
        cmake --preset release
        if ($LASTEXITCODE -ne 0) { throw "cmake --preset release 失败（$LASTEXITCODE）" }
    }
    cmake --build --preset release
    if ($LASTEXITCODE -ne 0) { throw "cmake --build --preset release 失败（$LASTEXITCODE）" }
}

function Invoke-WindeployQt {
    param([string]$Stage)
    $windeployqt = (Get-Command windeployqt.exe -ErrorAction SilentlyContinue).Source
    if (-not $windeployqt) {
        throw '找不到 windeployqt.exe：先在当前会话里 . .\scripts\env.ps1'
    }
    Write-Step 'windeployqt 部署 Qt 运行时与插件'
    $deployArgs = @(
        '--release',
        # 界面文案全部由 QML 的 qsTr 与系统语言决定，Qt 自带的几十 MB .qm 对本应用没有用处。
        '--no-translations',
        # Qt 6 在 Windows 上默认走 D3D11（QRhi），opengl32sw.dll 这 20 MB 只在
        # "强制 OpenGL 后端且没有显卡驱动"时才用得到。
        '--no-opengl-sw',
        # QML 都编译进 qrc 了，windeployqt 扫不出运行时才会加载的 QtQuick.Controls 样式模块，
        # 必须给源码目录让它按 import 语句把依赖一起拷出来（含 FluentWinUI3 样式）。
        '--qmldir', (Join-Path $repoRoot 'qml'),
        '--dir', $Stage,
        (Join-Path $Stage 'Bosun.exe')
    )
    # windeployqt 会给每个拷贝的文件打一行，几千行输出会把真正的告警淹掉：这里只留计数与告警。
    $deployOutput = & $windeployqt @deployArgs 2>&1
    if ($LASTEXITCODE -ne 0) {
        $deployOutput | Write-Host
        throw "windeployqt 失败（$LASTEXITCODE）"
    }
    $warnings = @($deployOutput | Where-Object { $_ -match 'Warning|warning' })
    Write-Note ("已部署；输出 {0} 行，告警 {1} 条" -f @($deployOutput).Count, $warnings.Count)
    foreach ($warning in $warnings) {
        # dxcompiler/dxil 是 Qt 6.8 新渲染后端要的 D3D12 着色器编译器，D3D11 路径用不到。
        if ($warning -match 'dxcompiler|dxil') {
            Write-Note ("可忽略：$warning")
        } else {
            Write-Note ("告警：$warning")
        }
    }
}

function Copy-MingwRuntime {
    param([string]$Stage)
    Write-Step '补齐 MinGW 运行时 DLL'
    $gxx = (Get-Command g++.exe -ErrorAction SilentlyContinue).Source
    if (-not $gxx) {
        throw '找不到 g++.exe：先在当前会话里 . .\scripts\env.ps1'
    }
    $binDir = Split-Path $gxx
    foreach ($name in @('libgcc_s_seh-1.dll', 'libstdc++-6.dll', 'libwinpthread-1.dll')) {
        $target = Join-Path $Stage $name
        if (Test-Path $target) {
            Write-Note "$name 已由 windeployqt 带上"
            continue
        }
        $source = Join-Path $binDir $name
        if (-not (Test-Path $source)) {
            throw "MinGW 运行时目录里没有 $name（$binDir）"
        }
        Copy-Item $source $target
        Write-Note "复制 $name"
    }
}

function Assert-StageLayout {
    param([string]$Stage)
    Write-Step '检查部署结果'
    $required = @(
        'Bosun.exe',
        'CrashHelper.exe',
        'WebView2Loader.dll',
        'Qt6Core.dll', 'Qt6Gui.dll', 'Qt6Qml.dll', 'Qt6Quick.dll', 'Qt6QuickControls2.dll',
        'Qt6QuickControls2FluentWinUI3StyleImpl.dll',
        'Qt6Test.dll',
        'platforms\qwindows.dll',
        'imageformats\qico.dll',
        'qml\QtQuick\Controls\FluentWinUI3\qmldir',
        'qml\QtQuick\Controls\FluentWinUI3\qtquickcontrols2fluentwinui3styleplugin.dll',
        'Qt6Multimedia.dll', 'Qt6MultimediaQuick.dll',
        'multimedia\ffmpegmediaplugin.dll',
        'qml\QtMultimedia\qmldir',
        'libgcc_s_seh-1.dll', 'libstdc++-6.dll', 'libwinpthread-1.dll'
    )
    $missing = @()
    foreach ($relative in $required) {
        if (-not (Test-Path (Join-Path $Stage $relative))) {
            $missing += $relative
        }
    }
    if ($missing.Count -gt 0) {
        $detail = ($missing | ForEach-Object { '  ' + $_ }) -join [Environment]::NewLine
        throw ('部署结果缺文件，产物不可用：' + [Environment]::NewLine + $detail)
    }
    if (-not (Test-Path (Join-Path $Stage 'imageformats\qjpeg.dll'))) {
        Write-Note '注意：imageformats\qjpeg.dll 不存在，JPEG 图片预览会退化成无图（不影响自检）'
    }
    # FFmpeg 后端的 DLL 带版本号（avcodec-61 之类），文件名会随 Qt 升级变化，只能按通配断言。
    # 这一条是视频预览的硬依赖：缺了它 MediaPlayer 能加载但解不了码，而 --self-test
    # 根本不碰 QML，自检会照常通过——所以必须在这里单独拦。
    $missingFfmpeg = @()
    foreach ($pattern in @('avcodec-*.dll', 'avformat-*.dll', 'avutil-*.dll',
                           'swresample-*.dll', 'swscale-*.dll')) {
        if (@(Get-ChildItem $Stage -Filter $pattern -File -ErrorAction SilentlyContinue).Count -eq 0) {
            $missingFfmpeg += $pattern
        }
    }
    if ($missingFfmpeg.Count -gt 0) {
        $detail = ($missingFfmpeg | ForEach-Object { '  ' + $_ }) -join [Environment]::NewLine
        throw ('视频解码后端缺文件（windeployqt 没带上 FFmpeg）：' + [Environment]::NewLine + $detail)
    }
    Write-Note 'Qt DLL / 插件 / QML 样式 / Qt Multimedia + FFmpeg 后端 / MinGW 运行时 齐全'
}

function Test-PortableSelfTest {
    param([string]$Exe)
    Write-Step '在 dist 目录里跑 --self-test（等价于用户解压后直接双击）'
    # Bosun 是 WIN32 子系统程序：PowerShell 用 & 直接调它既拿不到输出、也不会刷新
    # $LASTEXITCODE（会留着上一条命令的 0，让失败悄悄通过）。必须显式重定向并等进程退出。
    # QT_ASSUME_STDERR_HAS_CONSOLE=1 让 qInfo 在无控制台时仍然写 stderr，否则日志是空的。
    $logDir = Join-Path ([IO.Path]::GetTempPath()) ('bosun-selftest-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $logDir -Force | Out-Null
    $errLog = Join-Path $logDir 'stderr.log'
    $outLog = Join-Path $logDir 'stdout.log'
    $previous = $env:QT_ASSUME_STDERR_HAS_CONSOLE
    $env:QT_ASSUME_STDERR_HAS_CONSOLE = '1'
    $failed = $false
    try {
        $process = Start-Process -FilePath $Exe -ArgumentList '--self-test' -PassThru -Wait -WindowStyle Hidden -RedirectStandardError $errLog -RedirectStandardOutput $outLog
        $lines = @(Get-Content $errLog -ErrorAction SilentlyContinue)
        if ($process.ExitCode -ne 0) {
            $failed = $true
            throw ("自检失败（exit {0}）：dist 里的部署不完整，先别发布。日志：{1}" -f $process.ExitCode, $errLog)
        }
        $summary = ($lines | Select-String 'SELF-TEST' | Select-Object -Last 1).Line
        Write-Note ('自检通过：' + $(if ($summary) { $summary } else { 'exit 0' }))
    } finally {
        if ($null -eq $previous) {
            Remove-Item Env:\QT_ASSUME_STDERR_HAS_CONSOLE -ErrorAction SilentlyContinue
        } else {
            $env:QT_ASSUME_STDERR_HAS_CONSOLE = $previous
        }
        if (-not $failed) {
            Remove-Item $logDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

function New-PortableZip {
    param([string]$Stage, [string]$AppVersion)
    Write-Step '生成便携 ZIP'
    $zipPath = Join-Path $distDir ("Bosun-{0}-win64-portable.zip" -f $AppVersion)
    # -Path "$Stage\*" 让压缩包根目录就是 Bosun.exe（解压即用），而不是再套一层 Bosun\。
    Compress-Archive -Path (Join-Path $Stage '*') -DestinationPath $zipPath -CompressionLevel Optimal -Force
    return $zipPath
}

function Find-Iscc {
    $candidates = @()
    $onPath = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
    if ($onPath) { $candidates += $onPath }
    if ($env:LOCALAPPDATA) {
        $candidates += (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
        $candidates += (Join-Path $env:LOCALAPPDATA 'Inno Setup 6\ISCC.exe')
    }
    $programFilesX86 = [Environment]::GetFolderPath('ProgramFilesX86')
    if ($programFilesX86) {
        $candidates += (Join-Path $programFilesX86 'Inno Setup 6\ISCC.exe')
    }
    $programFiles = [Environment]::GetFolderPath('ProgramFiles')
    if ($programFiles) {
        $candidates += (Join-Path $programFiles 'Inno Setup 6\ISCC.exe')
    }
    foreach ($candidate in $candidates) {
        if (Test-Path $candidate) {
            return $candidate
        }
    }
    return $null
}

function Find-ChineseIsl {
    param([string]$Iscc)
    # Inno 6 不自带简体中文（属于非官方翻译）。仓库里放一份、或装进 Inno 的 Languages\ 里都认；
    # 都没有就只出英文界面——这是明确允许的降级，不能让编译失败。
    $repoIsl = Join-Path $repoRoot 'packaging\ChineseSimplified.isl'
    if (Test-Path $repoIsl) {
        return 'packaging\ChineseSimplified.isl'
    }
    $innoIsl = Join-Path (Split-Path $Iscc) 'Languages\ChineseSimplified.isl'
    if (Test-Path $innoIsl) {
        return 'compiler:Languages\ChineseSimplified.isl'
    }
    return $null
}

function New-Installer {
    param([string]$AppVersion, [string]$Iscc, [string]$ChineseIsl)
    Write-Step '生成 Inno Setup 安装器'
    $isccArgs = @("/DAppVersion=$AppVersion")
    if ($ChineseIsl) {
        $isccArgs += "/DChineseIsl=$ChineseIsl"
        Write-Note "安装界面语言：英文 + 简体中文（$ChineseIsl）"
    } else {
        Write-Note '安装界面语言：仅英文（没找到 ChineseSimplified.isl，属预期降级）'
    }
    if ($SignTool) {
        $isccArgs += '/DUseSignTool'
        $isccArgs += "/Sbosun=$SignTool"
        Write-Note '签名：已启用（ISCC /Sbosun）'
    } else {
        Write-Note '签名：跳过（未传 -SignTool）'
    }
    $isccArgs += $issPath

    # ISCC 会为每个打进安装器的文件打一行 "Compressing: ..."，上千行里真正有用的只有
    # 最后那句 "Successful compile" 和告警：只留这两类，失败时才铺开全部输出。
    $isccOutput = @(& $Iscc @isccArgs 2>&1)
    if ($LASTEXITCODE -ne 0) {
        $isccOutput | Select-Object -Last 30 | Write-Host
        throw "ISCC 失败（$LASTEXITCODE）"
    }
    # ISCC 把"编译成功"和产物路径分两行打印，两行都有用。
    foreach ($line in @($isccOutput | Where-Object { $_ -match 'Successful compile' -or $_ -match 'setup\.exe\s*$' })) {
        Write-Note ($line.Trim())
    }
    foreach ($warning in @($isccOutput | Where-Object { $_ -match 'Warning|warning' })) {
        Write-Note ("告警：$warning")
    }
}

# ---- 主流程 ----------------------------------------------------------------

$appVersion = Resolve-AppVersion -Override $Version
Write-Step "打包 Bosun $appVersion（目标 win64）"

# 开发环境（Qt 的 windeployqt、MinGW 的运行时 DLL）只在子进程里生效，必须先 source 再干活；
# -SkipBuild 也要 source，否则跳过构建就等于跳过整个工具链。
. (Join-Path $PSScriptRoot 'env.ps1')

if (-not $SkipBuild) {
    Invoke-Build
} else {
    Write-Step '跳过构建（-SkipBuild）'
}
if (-not (Test-Path $releaseExe)) {
    throw "找不到 release 产物：$releaseExe（去掉 -SkipBuild 先构建一次）"
}

# 幂等：dist 是纯产物目录，整块重来比"增量覆盖"更可靠——上一版留下的 DLL 混进新包，
# 是最难查的一类运行时故障。
Write-Step '清理 dist'
if (Test-Path $distDir) {
    Remove-Item $distDir -Recurse -Force
}
New-Item -ItemType Directory -Path $stageDir -Force | Out-Null
Copy-Item $releaseExe (Join-Path $stageDir 'Bosun.exe')
Write-Note ("Bosun.exe  {0:N1} MB" -f ((Get-Item $releaseExe).Length / 1MB))

# 崩溃看门狗是独立目标（不链接 Qt），windeployqt 不认识它，必须手动放进 dist。
$releaseHelper = Join-Path (Split-Path -Parent $releaseExe) 'CrashHelper.exe'
if (-not (Test-Path $releaseHelper)) {
    throw "找不到 release 产物：$releaseHelper（去掉 -SkipBuild 先构建一次）"
}
Copy-Item $releaseHelper (Join-Path $stageDir 'CrashHelper.exe')
Write-Note ("CrashHelper.exe  {0:N1} MB" -f ((Get-Item $releaseHelper).Length / 1MB))

# WebView2Loader.dll 同样是运行时 LoadLibraryW 加载的（MinGW 用不了 MSVC import lib），
# windeployqt 不认识它；CMake POST_BUILD 会把它复制到 release bin，这里再进 dist。
$releaseLoader = Join-Path (Split-Path -Parent $releaseExe) 'WebView2Loader.dll'
if (-not (Test-Path $releaseLoader)) {
    throw "找不到 WebView2Loader.dll：$releaseLoader（确认 CMake 的 POST_BUILD 复制跑过）"
}
Copy-Item $releaseLoader (Join-Path $stageDir 'WebView2Loader.dll')
Write-Note ("WebView2Loader.dll  {0:N0} KB" -f ((Get-Item $releaseLoader).Length / 1KB))

Invoke-WindeployQt -Stage $stageDir
Copy-MingwRuntime -Stage $stageDir
Assert-StageLayout -Stage $stageDir
Test-PortableSelfTest -Exe (Join-Path $stageDir 'Bosun.exe')

$zipPath = New-PortableZip -Stage $stageDir -AppVersion $appVersion

if ($SkipInstaller) {
    Write-Step '跳过安装器（-SkipInstaller）'
} else {
    $iscc = Find-Iscc
    if ($iscc) {
        Write-Note "ISCC：$iscc"
        $chineseIsl = Find-ChineseIsl -Iscc $iscc
        New-Installer -AppVersion $appVersion -Iscc $iscc -ChineseIsl $chineseIsl
        $setupPath = Join-Path $distDir ("Bosun-{0}-win64-setup.exe" -f $appVersion)
        if (-not (Test-Path $setupPath)) {
            throw "ISCC 返回成功但没找到安装器：$setupPath"
        }
    } else {
        Write-Step '跳过安装器：没找到 Inno Setup 6'
        Write-Host '    装上之后重跑本脚本即可产出安装器：' -ForegroundColor Yellow
        Write-Host '      winget install --id JRSoftware.InnoSetup -e' -ForegroundColor Yellow
        Write-Host '    或从 https://jrsoftware.org/isdl.php 下载安装，让 ISCC.exe 出现在 PATH 或默认安装目录里' -ForegroundColor Yellow
        Write-Host '    便携 ZIP 已经产出，不受影响。' -ForegroundColor Yellow
    }
}

Write-Step '产物'
$artifacts = Get-ChildItem $distDir -File | Sort-Object Name
foreach ($artifact in $artifacts) {
    Write-Host ("    {0,-40} {1,8:N1} MB" -f $artifact.Name, ($artifact.Length / 1MB))
}
Write-Note ("便携目录：{0}" -f $stageDir)
Write-Host ''
Write-Host 'OK' -ForegroundColor Green
