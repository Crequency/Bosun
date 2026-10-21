<#
.SYNOPSIS
  Bosun 应用内调试客户端：往命名管道发 JSON 命令，事件直接注入应用自己的事件链。
.DESCRIPTION
  不用 SetCursorPos/mouse_event，不抢系统鼠标键盘，也不需要窗口在前台——
  验证 UI 时不会再干扰用户正常操作。

  必须先用 --debug-pipe <名字> 启动 Bosun，例如：
    .\build\debug\bin\Bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev

  命令参考 src/dev/debug_bridge.h：
    state / click / press / release / move / drag / key / type / resize / shot / ping / quit
.EXAMPLE
  .\scripts\ui.ps1 -Pipe bosun-dev -Command '{"cmd":"state"}'
.EXAMPLE
  .\scripts\ui.ps1 -Pipe bosun-dev -Command '{"cmd":"click","x":700,"y":380,"button":"left"}'
.EXAMPLE
  # 框选：从空白处往左上拖
  .\scripts\ui.ps1 -Pipe bosun-dev -Command '{"cmd":"drag","from":[700,800],"to":[700,430],"steps":10}'
#>
[CmdletBinding()]
param(
    [string]$Pipe = 'bosun-dev',
    [Parameter(Mandatory = $true)][string[]]$Command,
    [int]$TimeoutMs = 5000
)

$ErrorActionPreference = 'Stop'

$client = [System.IO.Pipes.NamedPipeClientStream]::new('.', $Pipe, [System.IO.Pipes.PipeDirection]::InOut)
try {
    $client.Connect($TimeoutMs)
} catch {
    Write-Error "连不上管道 '$Pipe'：确认 Bosun 是用 --debug-pipe $Pipe 启动的（临时服务器在进程退出后会被清理）"
    exit 1
}

$writer = [System.IO.StreamWriter]::new($client)
$writer.AutoFlush = $true
$reader = [System.IO.StreamReader]::new($client)

try {
    foreach ($item in $Command) {
        $writer.WriteLine($item)
        $reply = $reader.ReadLine()
        if ($null -eq $reply) {
            Write-Error "管道已断开（应用可能退出了）"
            exit 1
        }
        Write-Output $reply
    }
} finally {
    $writer.Dispose()
    $reader.Dispose()
    $client.Dispose()
}
