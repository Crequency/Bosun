# GitHub Actions 的 Windows runner 环境准备：设置 GPUI_FXC_PATH、确保 Inno Setup 6 可用。
#
# 只被 .github/workflows/{ci,release}.yml 调用；本地开发用 rust-build.ps1 / package.ps1
# （它们会自己探测 fxc 与 ISCC）。写给后序 step 的 GPUI_FXC_PATH 必须走 GITHUB_ENV。
param([switch]$SkipInstaller)
$ErrorActionPreference = 'Stop'

# ---- fxc.exe（Windows SDK 的 Direct3D shader 编译器；GPUI 的 build.rs 依赖它）----
$sdkRoots = @(
    'C:\Program Files (x86)\Windows Kits\10\bin',
    'C:\Program Files\Windows Kits\10\bin'
)
$fxc = $null
foreach ($root in $sdkRoots) {
    if (-not (Test-Path $root)) { continue }
    $fxc = Get-ChildItem $root -Directory |
        Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64\fxc.exe' } |
        Where-Object { Test-Path $_ } |
        Select-Object -First 1
    if ($fxc) { break }
}
if (-not $fxc) { throw '找不到 Windows SDK 的 x64 fxc.exe' }
if ($env:GITHUB_ENV) { "GPUI_FXC_PATH=$fxc" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding utf8 }
Write-Host "GPUI_FXC_PATH=$fxc"
if ($SkipInstaller) { return }

# ---- Inno Setup 6（package.ps1 需要 ISCC.exe）----
$pf86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
function Find-Iscc {
    @(
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path $pf86 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
}

$iscc = Find-Iscc
if (-not $iscc) {
    Write-Host 'Inno Setup 6 不在镜像里，choco install innosetup ...'
    choco install innosetup --no-progress -y | Out-Host
    $iscc = Find-Iscc
}
if (-not $iscc) { throw '找不到 Inno Setup 6 的 ISCC.exe' }
Write-Host "ISCC=$iscc"
