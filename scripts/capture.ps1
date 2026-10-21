<#
.SYNOPSIS
  开发期截图工具：启动 Bosun，等待窗口出现，截取窗口区域后关闭。
.DESCRIPTION
  仅用于本地验证 UI，不参与构建。截图输出到 build/capture-<时间戳>.png。
#>
[CmdletBinding()]
param(
    [string]$Preset = 'debug',
    [int]$WaitMs = 6000,
    [string]$OutFile = '',
    # 传给 Bosun 的额外参数，例如 -AppArgs '--path','D:\Temp\Bosun-Test'
    [string[]]$AppArgs = @()
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'env.ps1')

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms

if (-not ('BosunCapture' -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class BosunCapture {
    public struct RECT { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
}
"@
}

$root = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path (Join-Path $root "build\$Preset\CMakeCache.txt"))) {
    throw "Unknown preset '$Preset'（build\$Preset 未配置）"
}
$exe = Join-Path $root "build\$Preset\bin\Bosun.exe"
if (-not (Test-Path $exe)) { throw "Not built: $exe" }

$env:QT_ASSUME_STDERR_HAS_CONSOLE = '1'
$log = Join-Path $root "build\run-$Preset.log"
if (-not $OutFile) {
    $OutFile = Join-Path $root ("build\capture-" + (Get-Date -Format 'yyyyMMdd-HHmmss') + ".png")
}

$p = Start-Process -FilePath $exe -ArgumentList $AppArgs -PassThru -RedirectStandardError $log -RedirectStandardOutput ($log + '.out')
Start-Sleep -Milliseconds $WaitMs
$p.Refresh()

if ($p.HasExited) {
    Write-Host "process exited early, code=$($p.ExitCode)" -ForegroundColor Red
    Get-Content $log -ErrorAction SilentlyContinue | Select-Object -First 20
    exit 1
}

$h = $p.MainWindowHandle
if ($h -eq 0) {
    Write-Host 'no main window handle' -ForegroundColor Red
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    exit 1
}

[BosunCapture]::ShowWindow($h, 9) | Out-Null
[BosunCapture]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 1500

$r = New-Object BosunCapture+RECT
[BosunCapture]::GetWindowRect($h, [ref]$r) | Out-Null
$w = $r.Right - $r.Left
$hh = $r.Bottom - $r.Top

if ($w -le 0 -or $hh -le 0) {
    Write-Host 'invalid window rect' -ForegroundColor Red
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    exit 1
}

$bmp = New-Object System.Drawing.Bitmap($w, $hh)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($r.Left, $r.Top, 0, 0, (New-Object System.Drawing.Size($w, $hh)))
$bmp.Save($OutFile, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()

Write-Host ("captured " + $w + "x" + $hh + " -> " + $OutFile) -ForegroundColor Green
Get-Content $log -ErrorAction SilentlyContinue | Select-Object -First 10

Start-Sleep -Milliseconds 200
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
