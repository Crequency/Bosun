# 把 MSVC 环境（vcvars64）导入当前 pwsh 进程。
#
# 为什么必须显式导入：cargo/rustc 走 link.exe 与 Windows SDK 的 lib 路径，
# 而 rustc 自己不读 vcvars；不导入时链接会在 LNK1104: 无法打开 msvcrt.lib 上失败，
# 且报错发生在最后一个 crate 链接阶段，看起来像 GPUI/依赖的问题。
#
# 用法（必须点号 source，只影响当前进程）：
#   . .\scripts\msvc-env.ps1
# rust-build.ps1 / run.ps1 已经替你调用，手工构建时才需要。

$vswhere = 'C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) {
    throw "找不到 vswhere.exe：先装 Visual Studio 或 Build Tools（$vswhere）"
}

$vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vsPath) {
    throw '找不到带 VC Tools 的 Visual Studio'
}

$vcvars = Join-Path $vsPath 'VC\Auxiliary\Build\vcvars64.bat'
if (-not (Test-Path $vcvars)) {
    throw "找不到 vcvars64.bat: $vcvars"
}

# cmd.exe 里 call vcvars64 再 `set` 出全部变量，逐个灌回 pwsh。
$lines = & cmd.exe /c ('call "' + $vcvars + '" >nul 2>&1 && set')
foreach ($line in $lines) {
    if ($line -match '^([^=]+)=(.*)$') {
        $name = $matches[1]
        $value = $matches[2]
        if ($name -ieq 'PATH') {
            # cargo 可能在 vcvars 之外安装（rustup 默认 ~\.cargo\bin）；补到最前面。
            if ($value -notlike '*\.cargo\bin*') {
                $value = "$env:USERPROFILE\.cargo\bin;$value"
            }
            Set-Item -Path Env:PATH -Value $value
        } else {
            Set-Item -Path ("Env:" + $name) -Value $value
        }
    }
}

if (-not (Get-Command link.exe -ErrorAction SilentlyContinue)) {
    throw 'vcvars64 导入后仍然找不到 link.exe'
}
