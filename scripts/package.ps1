<#
.SYNOPSIS
  Bosun（Rust + GPUI）发行打包：release 构建 -> dist\Bosun -> 便携 ZIP -> Inno Setup 安装器。

.DESCRIPTION
  这是发行产物的唯一入口；CI 的 release.yml 也直接调用它，所以这里做的断言就是发行门槛。

  三条硬约定：
  1. 版本号只有一个来源：workspace Cargo.toml 的 [workspace.package] version。
     脚本从那里读，再 /DAppVersion 传给 Inno；不要在任何地方写死版本。
  2. GPUI 的 D3D11 shader 在 Windows 上由 gpui_renderer_d3d11 的 build.rs 用 fxc.exe 编
     （GPUI_FXC_PATH）。这里显式探测 Windows SDK 的 x64 fxc.exe 并写进环境变量，
     不依赖调用方 shell 里恰好有什么。
  3. 限流：GPUI 的 release 构建很重，固定 CARGO_BUILD_JOBS=4 + -j 4 + BelowNormal。

  CRT：默认静态链接（-C target-feature=+crt-static），发行包不需要 VC++ 运行库。
  实测与 GPUI / windows crate 不冲突（见 docs/notes-rust-m6.md）；若某天冲突，
  去掉 RUSTFLAGS 里的那一项即可回到动态 CRT，此时安装器需要附带 VC++ 运行库，
  并在 packaging\bosun.iss 的说明里写清楚——不要两个都留一半。

.EXAMPLE
  .\scripts\package.ps1

.EXAMPLE
  # 已经构建过，只重新组装 dist / zip / 安装器（改安装器脚本时用）
  .\scripts\package.ps1 -SkipBuild

.NOTES
  产物：
    dist\Bosun\                                    便携目录（zip 与安装器的共同来源）
      bosun.exe + bosun-watchdog.exe              主程序与独立崩溃看门狗（缺一不可）
    dist\Bosun-<version>-win64-portable.zip        便携包（解压出一个 Bosun 文件夹）
    dist\Bosun-<version>-win64-setup.exe           Inno Setup 安装器
    dist\Bosun-<version>-win64-SHA256SUMS.txt      发行产物 SHA-256
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$SkipZip,
    [switch]$SkipInstaller
)

$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $repo 'dist'
$payload = Join-Path $dist 'Bosun'
if ($SkipZip -and $SkipInstaller) { throw 'Select at least one release archive or installer.' }
$exe = Join-Path $repo 'target\release\bosun.exe'
$watchdogExe = Join-Path $repo 'target\release\bosun-watchdog.exe'
$nativeHostExe = Join-Path $repo 'target\release\bosun-native-host.exe'

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw $Message }
}

function Format-MB {
    param([long]$Bytes)
    '{0:N2} MB' -f ($Bytes / 1MB)
}

# 版本号唯一来源。只读 [workspace.package] 段，避免误取某个依赖的 version。
function Get-CargoVersion {
    param([string]$CargoToml)
    $inPackage = $false
    foreach ($line in Get-Content -LiteralPath $CargoToml) {
        if ($line -match '^\s*\[workspace\.package\]\s*$') { $inPackage = $true; continue }
        if ($line -match '^\s*\[') { $inPackage = $false; continue }
        if ($inPackage -and $line -match '^\s*version\s*=\s*"([^"]+)"\s*$') { return $Matches[1] }
    }
    throw "在 $CargoToml 的 [workspace.package] 里找不到 version"
}

# Windows 的文件版本资源是 4 个 u16，装不下 prerelease 后缀：`1.0.0-alpha.1` -> `1.0.0.1`。
# 与 crates\bosun-app\build.rs 的 numeric_version 保持同一套规则（数值段 + 预发布尾部序号），
# 两边不一致会出现"资源里是 1.0.0.1、安装器里是别的数字"这种只有用户能发现的问题。
function Get-NumericVersion {
    param([string]$Version)
    $numeric, $prerelease = $Version -split '-', 2
    $parts = @($numeric -split '\.')
    while ($parts.Count -lt 3) { $parts += '0' }
    $build = 0
    if ($prerelease) {
        $tail = ($prerelease -split '\.')[-1]
        $digits = ($tail -replace '\D', '')
        if ($digits) { $build = [int]$digits }
    }
    '{0}.{1}.{2}.{3}' -f $parts[0], $parts[1], $parts[2], $build
}

# fxc.exe：优先用调用方显式给的，其次在 Windows SDK 里挑版本号最高的 x64 副本。
# 只挑 x64：GPUI 的 shader 目标是 x64 构建；x86 目录里的 fxc 也能编，但没理由舍近求远。
function Get-FxcPath {
    if ($env:GPUI_FXC_PATH -and (Test-Path -LiteralPath $env:GPUI_FXC_PATH)) {
        return (Resolve-Path -LiteralPath $env:GPUI_FXC_PATH).Path
    }
    $roots = @(
        'C:\Program Files (x86)\Windows Kits\10\bin',
        'C:\Program Files\Windows Kits\10\bin'
    )
    $candidates = foreach ($root in $roots) {
        if (Test-Path -LiteralPath $root) {
            Get-ChildItem -Path $root -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
                Sort-Object { [version]$_.Name } -Descending |
                ForEach-Object { Join-Path $_.FullName 'x64\fxc.exe' } |
                Where-Object { Test-Path -LiteralPath $_ }
        }
    }
    $first = @($candidates)[0]
    if (-not $first) {
        throw '找不到 Windows SDK 的 x64 fxc.exe：请安装 Windows SDK，或显式设置 GPUI_FXC_PATH'
    }
    return $first
}

function Get-IsccPath {
    $pf86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    $candidates = @(
        # 本机（用户级安装）的默认位置；任务约定优先看这里。
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path $pf86 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    )
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate)) { return $candidate }
    }
    $onPath = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    throw '找不到 ISCC.exe（Inno Setup 6）：装好后再跑，或加 -SkipInstaller 只出便携包'
}

# --self-test 必须看到 "SELF-TEST: ALL PASSED" 且退出码 0。加超时兜底：
# 自检卡死时不能让打包流程一直挂着。
function Invoke-SelfTest {
    param([string]$Path, [int]$TimeoutSeconds = 120)
    $stdout = Join-Path ([System.IO.Path]::GetTempPath()) ("bosun-selftest-{0}.out.txt" -f [guid]::NewGuid())
    $stderr = Join-Path ([System.IO.Path]::GetTempPath()) ("bosun-selftest-{0}.err.txt" -f [guid]::NewGuid())
    try {
        $startArgs = @{
            FilePath               = $Path
            ArgumentList           = '--self-test'
            NoNewWindow            = $true
            PassThru               = $true
            RedirectStandardOutput = $stdout
            RedirectStandardError  = $stderr
        }
        $proc = Start-Process @startArgs
        if (-not $proc.WaitForExit($TimeoutSeconds * 1000)) {
            try { $proc.Kill($true) } catch {}
            throw "--self-test 超过 $TimeoutSeconds 秒没有退出：$Path"
        }
        $proc.WaitForExit()
        $exit = $proc.ExitCode
        $lines = if (Test-Path -LiteralPath $stdout) { Get-Content -LiteralPath $stdout } else { @() }
        $summary = ($lines | Where-Object { $_ -match 'SELF-TEST|checks passed' } | Select-Object -Last 2) -join ' | '
        $passed = $exit -eq 0 -and (($lines -join [Environment]::NewLine) -match 'SELF-TEST:\s*ALL PASSED')
        if (-not $passed) {
            # 失败时必须把自检自己的输出打进 CI 日志：只抛"退出码 1"看不出是哪条挂的。
            Write-Host "[package] self-test FAILED（exit $exit）：$summary" -ForegroundColor Red
            $lines | Select-Object -Last 60 | ForEach-Object { Write-Host "  $_" }
        }
        Assert-True ($exit -eq 0) "--self-test 退出码 $exit（$Path）— $summary"
        Assert-True (($lines -join [Environment]::NewLine) -match 'SELF-TEST:\s*ALL PASSED') "--self-test 没有输出 'SELF-TEST: ALL PASSED'（$Path）"
        Write-Host "[package] self-test: $summary" -ForegroundColor Green
    } finally {
        Remove-Item -LiteralPath $stdout, $stderr -Force -ErrorAction SilentlyContinue
    }
}

$swTotal = [System.Diagnostics.Stopwatch]::StartNew()
$cargoToml = Join-Path $repo 'Cargo.toml'
$version = Get-CargoVersion -CargoToml $cargoToml
Write-Host "[package] Bosun $version" -ForegroundColor Cyan

# ---------------------------------------------------------------- 1. release 构建
$buildSeconds = 0
if ($SkipBuild) {
    Write-Host '[package] -SkipBuild：复用 target\release\bosun.exe' -ForegroundColor Yellow
    Assert-True (Test-Path -LiteralPath $exe) "跳过构建但找不到 $exe"
    Assert-True (Test-Path -LiteralPath $watchdogExe) "跳过构建但找不到 $watchdogExe（先 cargo build --release 整工作区）"
} else {
    # 必须点号 source：vcvars 只影响当前进程；不导入会在链接阶段报 LNK1104 msvcrt.lib。
    . (Join-Path $PSScriptRoot 'msvc-env.ps1')

    $fxc = Get-FxcPath
    $env:GPUI_FXC_PATH = $fxc
    Write-Host "[package] GPUI_FXC_PATH=$fxc" -ForegroundColor DarkGray

    $env:CARGO_BUILD_JOBS = '4'
    # 静态 CRT：安装器/README 都不必再让用户装 VC++ 运行库。已有 RUSTFLAGS 时追加而不是覆盖。
    if ($env:RUSTFLAGS -notmatch 'crt-static') {
        $env:RUSTFLAGS = (@($env:RUSTFLAGS, '-C target-feature=+crt-static') | Where-Object { $_ }) -join ' '
    }
    try { (Get-Process -Id $PID).PriorityClass = 'BelowNormal' } catch {
        Write-Warning "无法降低优先级（$($_.Exception.Message)），继续"
    }

    Write-Host '[package] cargo build --release -j 4（限流，GPUI release 编译较重）' -ForegroundColor Cyan
    $swBuild = [System.Diagnostics.Stopwatch]::StartNew()
    & cargo build --release --locked -j 4
    $buildExit = $LASTEXITCODE
    $swBuild.Stop()
    $buildSeconds = [math]::Round($swBuild.Elapsed.TotalSeconds, 1)
    Assert-True ($buildExit -eq 0) "cargo build --release 失败（exit $buildExit，耗时 $buildSeconds 秒）"
    Write-Host ("[package] release 构建完成：{0}s" -f $buildSeconds) -ForegroundColor Green
}
if (-not $SkipBuild) {
    # Cargo 的 bin target 叫 bosun-dev；打包时再组装成发行版文件名 bosun.exe。
    $cargoExe = Join-Path $repo 'target\release\bosun-dev.exe'
    Assert-True (Test-Path -LiteralPath $cargoExe) "找不到 cargo release 产物：$cargoExe"
    Copy-Item -LiteralPath $cargoExe -Destination $exe -Force
}
Assert-True (Test-Path -LiteralPath $exe) "找不到 release 产物：$exe"
Assert-True (Test-Path -LiteralPath $nativeHostExe) "找不到 release 产物：$nativeHostExe"
Assert-True (Test-Path -LiteralPath $watchdogExe) "找不到 release 产物：$watchdogExe（workspace bin 未被构建？）"

# ---------------------------------------------------------------- 2. 自检（发行门槛）
Invoke-SelfTest -Path $exe

# 版本资源是 build.rs（winres）编进去的：Explorer 的"文件属性"读的就是这几项。
# 断言而不是相信，否则图标/版本资源漏编时要用户装完才发现。
$versionInfo = (Get-Item -LiteralPath $exe).VersionInfo
Assert-True ($versionInfo.ProductName -eq 'Bosun') "exe 版本资源缺少 ProductName：'$($versionInfo.ProductName)'"
Assert-True ($versionInfo.ProductVersion -eq $version) "exe 的 ProductVersion 是 '$($versionInfo.ProductVersion)'，期望 '$version'"
$watchdogInfo = (Get-Item -LiteralPath $watchdogExe).VersionInfo
Assert-True ($watchdogInfo.ProductName -eq 'Bosun') "bosun-watchdog.exe 版本资源缺少 ProductName：'$($watchdogInfo.ProductName)'"
Assert-True ($watchdogInfo.ProductVersion -eq $version) "bosun-watchdog.exe 的 ProductVersion 是 '$($watchdogInfo.ProductVersion)'，期望 '$version'"
Write-Host ("[package] 版本资源：ProductName={0} FileVersion={1} ProductVersion={2}" -f $versionInfo.ProductName, $versionInfo.FileVersion, $versionInfo.ProductVersion) -ForegroundColor DarkGray
Write-Host ("[package] watchdog 版本资源：FileVersion={0} ProductVersion={1}" -f $watchdogInfo.FileVersion, $watchdogInfo.ProductVersion) -ForegroundColor DarkGray

# ---------------------------------------------------------------- 3. dist\Bosun
if (Test-Path -LiteralPath $payload) {
    # 只在 dist 下的固定路径上删；dist 整个目录由 .gitignore 忽略，不是源码。
    Remove-Item -LiteralPath $payload -Recurse -Force
}
New-Item -ItemType Directory -Path $payload -Force | Out-Null
Copy-Item -LiteralPath $exe -Destination (Join-Path $payload 'bosun.exe') -Force
Assert-True (Test-Path -LiteralPath (Join-Path $payload 'bosun.exe')) 'dist\Bosun 里没有 bosun.exe'
Copy-Item -LiteralPath $watchdogExe -Destination (Join-Path $payload 'bosun-watchdog.exe') -Force
Assert-True (Test-Path -LiteralPath (Join-Path $payload 'bosun-watchdog.exe')) 'dist\Bosun 里没有 bosun-watchdog.exe'
Copy-Item -LiteralPath $nativeHostExe -Destination $payload
$extensionDir = Join-Path $payload 'browser-extension'
$null = New-Item -ItemType Directory -Path $extensionDir
foreach ($file in @('manifest.json', 'background.js', 'register.ps1', 'README.md')) {
    Copy-Item -LiteralPath (Join-Path $repo "browser-extension\$file") -Destination $extensionDir
}

# ZIP and installer consume this same, fully assembled payload.
Copy-Item -LiteralPath (Join-Path $repo 'LICENSE'), (Join-Path $repo 'THIRD-PARTY-NOTICES.md') -Destination $payload
$licenseRoot = Join-Path $payload 'licenses'
$vendorLicenses = @{
    'monaco/LICENSE' = 'web/preview/monaco/LICENSE'
    'monaco/ThirdPartyNotices.txt' = 'web/preview/monaco/ThirdPartyNotices.txt'
    'mpegts/LICENSE' = 'web/preview/mpegts/LICENSE'
    'material-icons/LICENSE' = 'assets/icons/material/LICENSE'
    'fluent-icons/LICENSE.txt' = 'assets/fonts/LICENSE-FluentSystemIcons.txt'
}
foreach ($entry in $vendorLicenses.GetEnumerator()) {
    $destination = Join-Path $licenseRoot $entry.Key
    New-Item -ItemType Directory -Path (Split-Path -Parent $destination) -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $repo $entry.Value) -Destination $destination
}
& (Join-Path $PSScriptRoot 'collect-cargo-notices.ps1') -Repository $repo -Destination (Join-Path $licenseRoot 'cargo')

$sourceCommit = (& git -C $repo rev-parse HEAD)
Assert-True ($LASTEXITCODE -eq 0) 'Could not determine the source commit.'
@(
    "Bosun $version"
    "Source commit: $sourceCommit"
    "Release source: https://github.com/Crequency/Bosun/tree/v$version"
    "Build instructions: https://github.com/Crequency/Bosun/blob/v$version/docs/development.md"
) | Set-Content -LiteralPath (Join-Path $payload 'BUILD.txt') -Encoding utf8

$payloadFiles = Get-ChildItem -LiteralPath $payload -File -Force
Write-Host ("[package] dist\Bosun：{0} 个文件，{1}" -f $payloadFiles.Count, (Format-MB ($payloadFiles | Measure-Object Length -Sum).Sum)) -ForegroundColor DarkGray

# ---------------------------------------------------------------- 4. 便携 zip
$zip = $null
if (-not $SkipZip) {
    $zip = Join-Path $dist ("Bosun-{0}-win64-portable.zip" -f $version)
    Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
    # 打包整个 $payload 目录（含 Bosun\ 这一层）：解压出来就是一个可直接运行的文件夹，
    # 而不是把 exe 撒在下载目录里。
    Compress-Archive -Path $payload -DestinationPath $zip -CompressionLevel Optimal -Force
    Assert-True (Test-Path -LiteralPath $zip) "便携包没有生成：$zip"
    Write-Host ("[package] 便携包：{0}（{1}）" -f $zip, (Format-MB (Get-Item -LiteralPath $zip).Length)) -ForegroundColor Green
}

# ---------------------------------------------------------------- 5. Inno Setup 安装器
$setup = $null
if (-not $SkipInstaller) {
    $iscc = Get-IsccPath
    $iss = Join-Path $repo 'packaging\bosun.iss'
    Assert-True (Test-Path -LiteralPath $iss) "找不到安装器脚本：$iss"

    $isccArgs = @("/DAppVersion=$version", "/DAppVersionNumeric=$(Get-NumericVersion -Version $version)")
    # 简体中文是 Inno 的非官方翻译；脚本目录里有才启用，没有就用英文，不因缺翻译而失败。
    $chineseIsl = Join-Path $repo 'packaging\ChineseSimplified.isl'
    if (Test-Path -LiteralPath $chineseIsl) { $isccArgs += "/DChineseIsl=$chineseIsl" }

    $expectedSetup = Join-Path $dist ("Bosun-{0}-win64-setup.exe" -f $version)
    Remove-Item -LiteralPath $expectedSetup -Force -ErrorAction SilentlyContinue
    Write-Host '[package] ISCC（Inno Setup 6）' -ForegroundColor Cyan
    & $iscc @isccArgs $iss
    $isccExit = $LASTEXITCODE
    Assert-True ($isccExit -eq 0) "ISCC 失败（exit $isccExit）"
    Assert-True (Test-Path -LiteralPath $expectedSetup) "安装器没有按预期命名生成：$expectedSetup"
    $setup = $expectedSetup
    Write-Host ("[package] 安装器：{0}（{1}）" -f $setup, (Format-MB (Get-Item -LiteralPath $setup).Length)) -ForegroundColor Green
}

# Hash only the artifacts produced by this invocation.
$checksums = Join-Path $dist "Bosun-$version-win64-SHA256SUMS.txt"
@($zip, $setup) | Where-Object { $_ } | ForEach-Object {
    $hash = (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $(Split-Path -Leaf $_)"
} | Set-Content -LiteralPath $checksums -Encoding ascii
Write-Host "[package] SHA-256: $checksums" -ForegroundColor Green

# ---------------------------------------------------------------- 6. 汇总
$swTotal.Stop()
$rows = @(
    [pscustomobject]@{ 产物 = 'target\release\bosun.exe'; 体积 = Format-MB (Get-Item -LiteralPath $exe).Length; 路径 = $exe }
    [pscustomobject]@{ 产物 = 'target\release\bosun-watchdog.exe'; 体积 = Format-MB (Get-Item -LiteralPath $watchdogExe).Length; 路径 = $watchdogExe }
)
if ($zip) { $rows += [pscustomobject]@{ 产物 = '便携 zip'; 体积 = Format-MB (Get-Item -LiteralPath $zip).Length; 路径 = $zip } }
if ($setup) { $rows += [pscustomobject]@{ 产物 = '安装器 setup'; 体积 = Format-MB (Get-Item -LiteralPath $setup).Length; 路径 = $setup } }

Write-Host ''
$rows | Format-Table -AutoSize | Out-String -Width 220 | Write-Host
Write-Host ("[package] 版本 {0} · release 构建 {1}s · 全流程 {2}s" -f $version, $buildSeconds, [math]::Round($swTotal.Elapsed.TotalSeconds, 1)) -ForegroundColor Cyan
