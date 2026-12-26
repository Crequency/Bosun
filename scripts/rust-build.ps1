<#
.SYNOPSIS
  Rust 构建脚本：导入 MSVC 环境 -> cargo build（限流）-> 可选 --self-test。
.DESCRIPTION
  为什么要限流：本机是用户日常使用的机器（32 核），GPUI 的 debug 构建会长时间吃满 CPU。
  统一在这里落 `CARGO_BUILD_JOBS=4` + BelowNormal 优先级 + `-j 4`，不给调用方留出错空间。
.EXAMPLE
  .\scripts\rust-build.ps1
.EXAMPLE
  .\scripts\rust-build.ps1 -SelfTest
.EXAMPLE
  .\scripts\rust-build.ps1 -Release
#>
[CmdletBinding()]
param(
    [switch]$SelfTest,
    [switch]$Release
)

$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
Push-Location $repo
try {
    # 必须点号 source：vcvars 只影响当前进程。
    . (Join-Path $PSScriptRoot 'msvc-env.ps1')

    $env:CARGO_BUILD_JOBS = '4'
    try {
        (Get-Process -Id $PID).PriorityClass = 'BelowNormal'
    } catch {
        Write-Warning "无法降低进程优先级（$($_.Exception.Message)），继续构建"
    }

    $profileArgs = @()
    if ($Release) { $profileArgs += '--release' }

    Write-Host "[rust-build] cargo build -j 4 $($profileArgs -join ' ')" -ForegroundColor Cyan
    & cargo build -j 4 @profileArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build 失败（exit $LASTEXITCODE）"
    }

    $profileDir = if ($Release) { 'release' } else { 'debug' }
    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }
    # Cargo 的 bin target 统一叫 bosun-dev（避免 cargo build 在 debug 下又生成
    # 一个和安装版同名的 bosun.exe）。发布构建在脚本里复制为 dist 使用的 bosun.exe。
    $builtExe = Join-Path $targetDir "$profileDir\bosun-dev.exe"
    if (-not (Test-Path -LiteralPath $builtExe)) {
        throw "构建成功但找不到产物：$builtExe"
    }
    $exe = $builtExe
    if ($Release) {
        $exe = Join-Path $targetDir 'release\bosun.exe'
        Copy-Item -LiteralPath $builtExe -Destination $exe -Force
        if (-not (Test-Path -LiteralPath $exe)) { throw "release 产物组装失败：$exe" }
    } else {
        # 清理改名前的 debug 产物，避免误启动成旧名字。
        $legacyExe = Join-Path $targetDir "$profileDir\bosun.exe"
        if (Test-Path -LiteralPath $legacyExe) {
            Remove-Item -LiteralPath $legacyExe -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $legacyExe) {
                Write-Warning "旧 debug 产物无法删除（可能仍在运行）：$legacyExe"
            }
        }
    }
    $watchdogExe = Join-Path $targetDir "$profileDir\bosun-watchdog.exe"
    if (-not (Test-Path $watchdogExe)) {
        throw "构建成功但找不到看门狗产物：$watchdogExe"
    }
    Write-Host "[rust-build] 产物：$exe" -ForegroundColor Green
    Write-Host "[rust-build] 看门狗：$watchdogExe" -ForegroundColor Green

    if ($SelfTest) {
        Write-Host '[rust-build] --self-test' -ForegroundColor Cyan
        $test = Start-Process -FilePath $exe -ArgumentList '--self-test' -NoNewWindow -Wait -PassThru
        if ($test.ExitCode -ne 0) {
            throw "--self-test 失败（exit $($test.ExitCode)）"
        }
    }
} finally {
    Pop-Location
}
