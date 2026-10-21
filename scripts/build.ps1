[CmdletBinding()]
param([ValidateSet('debug','release')][string]$Preset = 'debug', [switch]$Clean)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'env.ps1')

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if ($Clean) {
        Remove-Item (Join-Path $root "build\$Preset") -Recurse -Force -ErrorAction SilentlyContinue
    }
    if (-not (Test-Path (Join-Path $root "build\$Preset\CMakeCache.txt"))) {
        Write-Host "==> cmake --preset $Preset" -ForegroundColor Cyan
        cmake --preset $Preset
        if ($LASTEXITCODE -ne 0) { throw "configure failed ($LASTEXITCODE)" }
    }
    Write-Host "==> cmake --build --preset $Preset" -ForegroundColor Cyan
    cmake --build --preset $Preset
    if ($LASTEXITCODE -ne 0) { throw "build failed ($LASTEXITCODE)" }
    Write-Host ("OK -> " + (Join-Path $root "build\$Preset\bin\Bosun.exe")) -ForegroundColor Green
} finally {
    Pop-Location
}
