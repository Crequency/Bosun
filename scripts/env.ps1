<#
.SYNOPSIS
  进入 Bosun 开发环境（只修改当前 PowerShell 进程的环境变量，不写系统/用户环境）。

.DESCRIPTION
  把项目内的 MinGW 编译器与 Qt 6.8.3 加入 PATH，设置 QT_PLUGIN_PATH，
  然后可以通过 cmake/mingw32-make/ninja/qml 等命令工作。

.EXAMPLE
  . .\scripts\env.ps1        # 在当前会话中激活
  .\scripts\env.ps1          # 子进程方式：仅打印导出语句
#>
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$qtRoot = Join-Path $root '.toolchain\qt'
$qtDir = Join-Path $qtRoot '6.8.3\mingw_64'
$mingwDir = Join-Path $qtRoot 'Tools\mingw1310_64'

if (-not (Test-Path $mingwDir)) {
    throw "MinGW toolchain not found at $mingwDir. Run: .\scripts\bootstrap.ps1"
}
if (-not (Test-Path $qtDir)) {
    throw "Qt not found at $qtDir. Run: .\scripts\bootstrap.ps1"
}

$env:BOSUN_ROOT = $root
$env:QT_ROOT = $qtDir
$env:QTDIR = $qtDir
$env:PATH = "$mingwDir\bin;$qtDir\bin;$env:PATH"
$env:QT_PLUGIN_PATH = "$qtDir\plugins"
$env:QT_QUICK_CONTROLS_STYLE = 'FluentWinUI3'

Write-Host "Bosun dev shell ready" -ForegroundColor Green
Write-Host "  Qt      : $qtDir"
Write-Host "  MinGW   : $mingwDir"
Write-Host "  g++     : $((Get-Command g++ -ErrorAction SilentlyContinue).Source)"
Write-Host "  cmake   : $((Get-Command cmake -ErrorAction SilentlyContinue).Source)"
Write-Host "  ninja   : $((Get-Command ninja -ErrorAction SilentlyContinue).Source)"
Write-Host ""
Write-Host "构建:  cmake --preset debug; cmake --build --preset debug" -ForegroundColor Cyan
Write-Host "运行:  .\build\debug\bin\Bosun.exe" -ForegroundColor Cyan
