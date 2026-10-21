[CmdletBinding()]
param([ValidateSet('debug','release')][string]$Preset = 'debug')

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'env.ps1')

$exe = Join-Path (Split-Path -Parent $PSScriptRoot) "build\$Preset\bin\Bosun.exe"
if (-not (Test-Path $exe)) { throw "Not built yet: $exe  (run scripts\build.ps1)" }
& $exe @args
