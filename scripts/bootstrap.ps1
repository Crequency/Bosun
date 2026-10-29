<#
.SYNOPSIS
  Bosun 自包含工具链引导脚本。

.DESCRIPTION
  在项目目录内建立完整开发环境，不修改系统 PATH、注册表或用户环境变量：
    .toolchain/venv          Python venv（仅用于 aqtinstall）
    .toolchain/qt/6.8.3      Qt 6.8.3 win64_mingw
    .toolchain/qt/Tools      MinGW-w64 13.1 编译器
  删除 .toolchain 目录即可完全回滚。

.EXAMPLE
  .\scripts\bootstrap.ps1
#>
[CmdletBinding()]
param(
    [string]$QtVersion = '6.8.3',
    [string]$QtArch = 'win64_mingw',
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$root      = Split-Path -Parent $PSScriptRoot
$tcDir     = Join-Path $root '.toolchain'
$venvDir   = Join-Path $tcDir 'venv'
$qtOut     = Join-Path $tcDir 'qt'
$qtDir     = Join-Path $qtOut (Join-Path $QtVersion 'mingw_64')
$mingwDir  = Join-Path $qtOut (Join-Path 'Tools' 'mingw1310_64')

# 镜像按速度排序，逐个尝试
$mirrors = @(
    'https://mirrors.cloud.tencent.com/qt/',
    'https://mirrors.tuna.tsinghua.edu.cn/qt/',
    'https://mirrors.aliyun.com/qt/',
    'https://download.qt.io/'
)
$pyMirror = 'https://pypi.tuna.tsinghua.edu.cn/simple'

function Write-Step([string]$msg) { Write-Host ''; Write-Host "==> $msg" -ForegroundColor Cyan }
function Write-Ok([string]$msg)   { Write-Host "    $msg" -ForegroundColor Green }
function Write-Warn2([string]$msg){ Write-Host "    $msg" -ForegroundColor Yellow }

if ($Force) {
    Write-Step 'Force: removing .toolchain'
    Remove-Item $tcDir -Recurse -Force -ErrorAction SilentlyContinue
}

New-Item -ItemType Directory -Path $tcDir -Force | Out-Null

# ---------- 1. Python venv ----------
Write-Step 'Python venv (.toolchain/venv)'
$venvPy = Join-Path $venvDir 'Scripts\python.exe'
if (-not (Test-Path $venvPy)) {
    $candidates = @()
    $launcher = Get-Command py -ErrorAction SilentlyContinue
    if ($launcher) {
        foreach ($v in @('3.12', '3.13', '3.14')) {
            $p = & py -$v -c "import sys; print(sys.executable)" 2>$null
            if ($p -and (Test-Path $p)) { $candidates += $p }
        }
    }
    foreach ($p in @('C:\Program Files\Python312\python.exe',
                     'C:\Program Files\Python313\python.exe',
                     'C:\Program Files\Python314\python.exe')) {
        if (Test-Path $p) { $candidates += $p }
    }
    if ($candidates.Count -eq 0) { throw 'No Python 3.12+ found. Install Python first.' }
    $py = $candidates[0]
    Write-Ok "using $py"
    & $py -m venv $venvDir
}
Write-Ok ((& $venvPy -V) -join ' ')

# ---------- 2. aqtinstall ----------
Write-Step 'aqtinstall'
& $venvPy -m pip install --quiet --disable-pip-version-check -i $pyMirror --upgrade aqtinstall
Write-Ok (((& $venvPy -m aqt version) -join ' ').Trim())

# ---------- 3. Qt ----------
$qtCore = Join-Path $qtDir 'bin\Qt6Core.dll'
if ((Test-Path $qtDir) -and (Test-Path $qtCore)) {
    Write-Ok "Qt $QtVersion already present: $qtDir"
} else {
    Write-Step "Qt $QtVersion ($QtArch)"
    $installed = $false
    foreach ($m in $mirrors) {
        Write-Warn2 "trying $m"
        Remove-Item $qtOut -Recurse -Force -ErrorAction SilentlyContinue
        & $venvPy -m aqt install-qt windows desktop $QtVersion $QtArch -O $qtOut -b $m --timeout 60
        if ($LASTEXITCODE -eq 0 -and (Test-Path $qtCore)) {
            Write-Ok "installed from $m"
            $installed = $true
            break
        }
        Write-Warn2 "failed from $m"
    }
    if (-not $installed) { throw 'Qt installation failed on all mirrors.' }
}

# ---------- 3b. Qt Multimedia ----------
# 视频预览要 MediaPlayer + VideoOutput，这个模块不在 Qt 的默认安装集里，必须单独装。
# 装到临时目录再"缺什么补什么"合并进现有 Qt：直接装进现有目录会连带重写已装的基础模块，
# 一旦镜像给的是另一次构建，"一半 DLL 新、一半旧"是最难查的一类问题。
$qtMultimediaDll = Join-Path $qtDir 'bin\Qt6Multimedia.dll'
if (Test-Path $qtMultimediaDll) {
    Write-Ok 'Qt Multimedia already present'
} else {
    Write-Step 'Qt Multimedia (qtmultimedia)'
    $multimediaStage = Join-Path $qtOut '_multimedia_stage'
    $multimediaInstalled = $false
    foreach ($m in $mirrors) {
        Write-Warn2 "trying $m"
        Remove-Item $multimediaStage -Recurse -Force -ErrorAction SilentlyContinue
        & $venvPy -m aqt install-qt windows desktop $QtVersion $QtArch -m qtmultimedia -O $multimediaStage -b $m --timeout 120
        $stagedQt = Join-Path $multimediaStage (Join-Path $QtVersion 'mingw_64')
        if ($LASTEXITCODE -eq 0 -and (Test-Path (Join-Path $stagedQt 'bin\Qt6Multimedia.dll'))) {
            $addedFiles = 0
            Get-ChildItem $stagedQt -Recurse -File | ForEach-Object {
                $relativePath = $_.FullName.Substring($stagedQt.Length + 1)
                $destination = Join-Path $qtDir $relativePath
                $destinationDir = Split-Path $destination -Parent
                if (-not (Test-Path $destinationDir)) {
                    New-Item -ItemType Directory -Path $destinationDir -Force | Out-Null
                }
                if (-not (Test-Path $destination)) {
                    Copy-Item $_.FullName $destination
                    $addedFiles++
                }
            }
            Remove-Item $multimediaStage -Recurse -Force -ErrorAction SilentlyContinue
            if (Test-Path $qtMultimediaDll) {
                Write-Ok "installed from $m (+$addedFiles files)"
                $multimediaInstalled = $true
                break
            }
        }
        Write-Warn2 "failed from $m"
    }
    if (-not $multimediaInstalled) { throw 'Qt Multimedia installation failed on all mirrors.' }
}

# ---------- 4. MinGW ----------
$gxx = Join-Path $mingwDir 'bin\g++.exe'
if (Test-Path $gxx) {
    Write-Ok "MinGW already present: $mingwDir"
} else {
    Write-Step 'MinGW-w64 13.1 (tools_mingw1310)'
    $installed = $false
    foreach ($m in $mirrors) {
        Write-Warn2 "trying $m"
        & $venvPy -m aqt install-tool windows desktop tools_mingw1310 -O $qtOut -b $m --timeout 60
        if (Test-Path $gxx) { Write-Ok "installed from $m"; $installed = $true; break }
        Write-Warn2 "failed from $m"
    }
    if (-not $installed) { throw 'MinGW installation failed on all mirrors.' }
}

# ---------- 5. 自检 ----------
Write-Step 'Self-check'
Write-Ok ((& $gxx --version | Select-Object -First 1))
$qtVersionFile = Join-Path $qtDir 'bin\qt.conf'
if (Test-Path $qtVersionFile) { Write-Ok "qt.conf present" }

Write-Host ''
Write-Host 'Bootstrap complete. Next:' -ForegroundColor Green
Write-Host '  . .\scripts\env.ps1' -ForegroundColor Cyan
Write-Host '  cmake --preset debug' -ForegroundColor Cyan
Write-Host '  cmake --build --preset debug' -ForegroundColor Cyan
