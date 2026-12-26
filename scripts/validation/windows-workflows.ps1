<#
.SYNOPSIS
  Runs Windows file-workflow checks against an isolated Bosun debug instance.
#>
[CmdletBinding()]
param(
    [string]$Executable = 'target/debug/bosun-dev.exe',
    [ValidateSet('All', 'LargeDirectory', 'Queue', 'MappedDrive', 'DriveAlias')]
    [string]$Scenario = 'All'
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$testRoot = 'D:\Temp\Bosun-Test'
$ui = Join-Path $repo 'scripts/ui.ps1'
if (!(Test-Path -LiteralPath $testRoot -PathType Container)) {
    throw "Missing isolated test root $testRoot"
}
if (![IO.Path]::IsPathRooted($Executable)) {
    $Executable = Join-Path $repo $Executable
}
$Executable = (Resolve-Path -LiteralPath $Executable).Path

function Send-Probe($Command) {
    $reply = & $ui -Pipe $script:pipeName -TimeoutMs 20000 -Command (
        $Command | ConvertTo-Json -Compress -Depth 6
    ) | ConvertFrom-Json
    if (!$reply.ok) { throw "$($Command.cmd) failed: $($reply.error)" }
    $reply
}

function Assert-Check($Condition, [string]$Message) {
    if (!$Condition) { throw $Message }
}

function Read-State {
    (Send-Probe @{cmd='state'}).state
}

function Wait-State([scriptblock]$Ready, [int]$TimeoutSeconds = 12) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $worst = 0
    do {
        $request = [Diagnostics.Stopwatch]::StartNew()
        $state = Read-State
        $worst = [Math]::Max($worst, $request.ElapsedMilliseconds)
        if (& $Ready $state) {
            return [pscustomobject]@{ state=$state; elapsedMs=$clock.ElapsedMilliseconds; worstResponseMs=$worst }
        }
        Start-Sleep -Milliseconds 60
    } until ($clock.Elapsed.TotalSeconds -ge $TimeoutSeconds)
    throw "State did not reach the expected condition. Path $($state.location), count $($state.entryCount), loading $($state.loading), error $($state.panelError)"
}

function Measure-Samples([double[]]$Samples) {
    $sorted = @($Samples | Sort-Object)
    [ordered]@{
        count=$sorted.Count
        p95=$sorted[[Math]::Ceiling($sorted.Count * 0.95) - 1]
        max=$sorted[-1]
    }
}

function Get-Panes($Node) {
    if ($Node.kind -eq 'pane') { return $Node.paneId }
    Get-Panes $Node.first
    Get-Panes $Node.second
}

function Test-LargeDirectory {
    $directory = Join-Path $testRoot 'big10w'
    if (!(Test-Path -LiteralPath $directory -PathType Container)) {
        $directory = (New-Item -ItemType Directory -Path (Join-Path $script:runDirectory 'big10w')).FullName
        for ($i=0; $i -lt 100000; $i++) {
            [IO.File]::WriteAllText((Join-Path $directory ('item-{0:D6}.txt' -f $i)), '')
        }
    }
    $fixture = Get-Item -LiteralPath $directory
    Assert-Check (!($fixture.Attributes -band [IO.FileAttributes]::ReparsePoint)) 'The large-directory fixture must be a real directory.'
    $count = ([IO.Directory]::EnumerateFileSystemEntries($directory) | Measure-Object).Count
    Assert-Check ($count -ge 100000) "Expected at least 100,000 entries in $directory."

    $ready = { param($s) !$s.loading -and !$s.panelError -and $s.entryCount -eq $count }
    Send-Probe @{cmd='navigate';target=$directory} | Out-Null
    Wait-State $ready | Out-Null
    Send-Probe @{cmd='key';key='h';modifier='Alt+Shift'} | Out-Null
    Send-Probe @{cmd='key';key='v';modifier='Alt+Shift'} | Out-Null
    $panes = @(Get-Panes (Read-State).layoutSummary.layout)
    Assert-Check ($panes.Count -eq 3) 'Expected three visible panes.'

    $firstBatches = @()
    $loads = @()
    $handlers = @()
    $roundTrips = @()
    $wheelHandlers = @()
    foreach ($id in $panes) {
        Send-Probe @{cmd='focusPane';pane=$id} | Out-Null
        $state = (Wait-State $ready).state
        $firstBatches += $state.firstBatchMs
        $loads += $state.loadMs
        foreach ($row in @(17,999,10000,25000,50000,65000,75000,90000,98000,1000)) {
            $clock = [Diagnostics.Stopwatch]::StartNew()
            $scroll = (Send-Probe @{cmd='scroll';rows=$row}).result
            $roundTrips += $clock.Elapsed.TotalMilliseconds
            $handlers += $scroll.scrollMs
        }
        $state = Read-State
        Assert-Check ([Math]::Abs($state.scrollRow - 1000) -le 1) "Pane $id did not scroll to row 1000."
        for ($step=0; $step -lt 10; $step++) {
            $wheel = (Send-Probe @{cmd='scroll';angle=-120}).result
            Assert-Check $wheel.animated "Pane $id did not start wheel scrolling."
            $wheelHandlers += $wheel.scrollMs
        }
        Wait-State {param($s) $s.scrollRow -gt 1000} | Out-Null
    }

    $refresh = @()
    $marker = Join-Path $directory "$script:pipeName.txt"
    try {
        for ($sample=0; $sample -lt 5; $sample++) {
            foreach ($added in @($true,$false)) {
                $clock = [Diagnostics.Stopwatch]::StartNew()
                if ($added) { [IO.File]::WriteAllText($marker, 'directory-watch check') }
                else { Remove-Item -LiteralPath $marker }
                $expected = $count + [int]$added
                foreach ($id in $panes) {
                    Send-Probe @{cmd='focusPane';pane=$id} | Out-Null
                    Wait-State {param($s) !$s.loading -and $s.entryCount -eq $expected} | Out-Null
                }
                $refresh += $clock.Elapsed.TotalMilliseconds
            }
        }
    } finally {
        if (Test-Path -LiteralPath $marker) { Remove-Item -LiteralPath $marker }
    }

    [ordered]@{
        scenario='largeDirectory'; entries=$count; panes=$panes.Count
        firstBatchMs=Measure-Samples $firstBatches; fullLoadMs=Measure-Samples $loads
        scrollHandlerMs=Measure-Samples $handlers; scrollPipeRoundTripMs=Measure-Samples $roundTrips
        wheelHandlerMs=Measure-Samples $wheelHandlers
        refreshAllPanesMs=Measure-Samples $refresh
    }
}

function Copy-Fixtures($Items, $Destination) {
    $id = (Send-Probe @{cmd='fileOp';action='copy';items=@($Items);target=$Destination;collision='rename'}).opId
    $queue = (Send-Probe @{cmd='fileOpWait';timeoutMs=12000}).result
    $result = @($queue.recent | Where-Object opId -eq $id)
    Assert-Check ($queue.idle -and $result.Count -eq 1) "No completed queue result for operation $id."
    $result[0]
}

function Test-Queue {
    $sourceDir = (New-Item -ItemType Directory -Path (Join-Path $script:runDirectory 'source')).FullName
    $destination = (New-Item -ItemType Directory -Path (Join-Path $script:runDirectory 'destination')).FullName
    $source = Join-Path $sourceDir 'collision.txt'
    $original = Join-Path $destination 'collision.txt'
    [IO.File]::WriteAllText($source, 'new')
    [IO.File]::WriteAllText($original, 'old')
    $conflict = Copy-Fixtures @($source) $destination
    $copies = @(Get-ChildItem -LiteralPath $destination -File | Where-Object FullName -ne $original)
    Assert-Check ($conflict.ok -and $copies.Count -eq 1 -and
        [IO.File]::ReadAllText($original) -eq 'old' -and [IO.File]::ReadAllText($copies[0].FullName) -eq 'new') 'Conflict handling did not preserve both files.'
    $undo = (Send-Probe @{cmd='undo';timeoutMs=12000}).result
    Assert-Check ($undo.ok -and !(Test-Path -LiteralPath $copies[0].FullName) -and
        (Test-Path -LiteralPath $source) -and [IO.File]::ReadAllText($original) -eq 'old') 'Undo affected the wrong files.'

    $other = Join-Path $sourceDir 'partial.txt'
    $missing = Join-Path $sourceDir 'missing.txt'
    [IO.File]::WriteAllText($other, 'partial success')
    $partial = Copy-Fixtures @($other,$missing) $destination
    Assert-Check (!$partial.ok -and $partial.completed -eq 1 -and $partial.failed -eq 1 -and
        (Test-Path -LiteralPath (Join-Path $destination 'partial.txt')) -and
        !(Test-Path -LiteralPath (Join-Path $destination 'missing.txt'))) 'The mixed result disagrees with the filesystem.'

    $source = Join-Path $sourceDir 'abort.txt'
    [IO.File]::WriteAllText($source, 'abort')
    Send-Probe @{cmd='fileOpAbort'} | Out-Null
    $cancel = Copy-Fixtures @($source) $destination
    Assert-Check ($cancel.cancelled -and !$cancel.ok -and
        !(Test-Path -LiteralPath (Join-Path $destination 'abort.txt'))) 'Cancellation before transfer left output.'
    $retry = Copy-Fixtures @($source) $destination
    Assert-Check ($retry.ok -and (Test-Path -LiteralPath (Join-Path $destination 'abort.txt'))) 'Cancellation leaked into the next operation.'

    $batch = (New-Item -ItemType Directory -Path (Join-Path $script:runDirectory 'batch')).FullName
    $batchDestination = (New-Item -ItemType Directory -Path (Join-Path $script:runDirectory 'batch-destination')).FullName
    $items = foreach ($i in 0..499) {
        $path = Join-Path $batch ('item-{0:D4}.txt' -f $i)
        [IO.File]::WriteAllText($path, 'in-flight cancellation')
        $path
    }
    $id = (Send-Probe @{cmd='fileOp';action='copy';items=$items;target=$batchDestination;collision='rename'}).opId
    $deadline = (Get-Date).AddSeconds(8)
    do {
        $queue = (Send-Probe @{cmd='fileOpState'}).result
        if ($queue.opId -eq $id -and $queue.currentIndex -gt 0) { break }
        Start-Sleep -Milliseconds 5
    } until ((Get-Date) -ge $deadline)
    Assert-Check ($queue.opId -eq $id -and $queue.currentIndex -gt 0) 'The batch finished before in-flight cancellation could be observed.'
    Send-Probe @{cmd='fileOpAbort'} | Out-Null
    $queue = (Send-Probe @{cmd='fileOpWait';timeoutMs=12000}).result
    $cancel = @($queue.recent | Where-Object opId -eq $id)[0]
    $disk = @(Get-ChildItem -LiteralPath $batchDestination -File).Count
    Assert-Check ($queue.idle -and $cancel.cancelled -and $cancel.completed -gt 0 -and
        $cancel.completed -lt $items.Count -and $disk -eq $cancel.completed) 'In-flight cancellation results disagree with the filesystem.'
    [ordered]@{
        scenario='queue'; renameConflict=$conflict.ok; undo=$undo.ok
        partialCompleted=$partial.completed; partialFailed=$partial.failed
        cancelledAndRetried=$retry.ok; inFlightCancelled=$cancel.cancelled
        completedBeforeCancel=$cancel.completed; filesOnDisk=$disk
    }
}

function Test-Drive([bool]$Network) {
    $folder = (New-Item -ItemType Directory -Path (Join-Path $script:runDirectory 'drive-fixture')).FullName
    [IO.File]::WriteAllText((Join-Path $folder 'before.txt'), 'before detach')
    $unc = '\\localhost\D$' + $folder.Substring(2)
    if ($Network -and ![IO.Directory]::Exists($unc)) {
        return [ordered]@{scenario='mappedDrive'; skipped='Loopback D$ is not available to this account.'}
    }
    $available = @(Get-PSDrive -PSProvider FileSystem | Select-Object -ExpandProperty Name)
    $letter = @('Z','Y','X','W' | Where-Object {$_ -notin $available}) | Select-Object -First 1
    Assert-Check $letter 'No free test drive letter from W: through Z:.'
    $drive = "$($letter):"
    if ($Network) {
        Send-Probe @{cmd='navigate';target=$unc} | Out-Null
        $direct = Wait-State {param($s) !$s.loading -and !$s.panelError -and $s.entryCount -eq 1}
    }
    $mounted = $false
    $attach = {
        if ($Network) { New-SmbMapping -LocalPath $drive -RemotePath $unc -Persistent $false | Out-Null }
        else { subst.exe $drive $folder; if ($LASTEXITCODE -ne 0) { throw 'SUBST attach failed.' } }
    }
    $detach = {
        if ($Network) {
            $mapping = Get-SmbMapping -LocalPath $drive -ErrorAction SilentlyContinue
            if ($mapping -and $mapping.RemotePath -eq $unc) { Remove-SmbMapping -LocalPath $drive -Force }
        } else {
            $mapping = @(subst.exe | Where-Object {$_ -like "$drive*" -and $_.EndsWith($folder, [StringComparison]::OrdinalIgnoreCase)})
            if ($mapping.Count) { subst.exe $drive /D; if ($LASTEXITCODE -ne 0) { throw 'SUBST detach failed.' } }
        }
    }
    try {
        & $attach
        $mounted = $true
        Send-Probe @{cmd='navigate';target="$drive\"} | Out-Null
        Wait-State {param($s) !$s.loading -and !$s.panelError -and $s.entryCount -eq 1} | Out-Null
        & $detach
        $mounted = $false
        $offline = Wait-State {param($s) !!$s.panelError}
        [IO.File]::WriteAllText((Join-Path $folder 'while-offline.txt'), 'created while detached')
        & $attach
        $mounted = $true
        $online = Wait-State {param($s) !$s.loading -and !$s.panelError -and $s.entryCount -eq 2}
        [IO.File]::WriteAllText((Join-Path $folder 'after.txt'), 'created after reconnect')
        $watched = Wait-State {param($s) !$s.loading -and !$s.panelError -and $s.entryCount -eq 3}
        [ordered]@{
            scenario=if ($Network) {'mappedDrive'} else {'driveAlias'}
            directUncMs=if ($Network) {$direct.elapsedMs} else {$null}
            offlineMs=$offline.elapsedMs; recoveredMs=$online.elapsedMs; resumedWatchMs=$watched.elapsedMs
            worstStateResponseMs=[Math]::Max($offline.worstResponseMs, $online.worstResponseMs)
        }
    } finally {
        if ($mounted) { & $detach }
    }
}

$scenarios = if ($Scenario -eq 'All') { @('LargeDirectory','Queue','MappedDrive','DriveAlias') } else { @($Scenario) }
foreach ($name in $scenarios) {
    $script:pipeName = "bosun-acceptance-$PID-$name"
    $script:runDirectory = (New-Item -ItemType Directory -Path (Join-Path $testRoot "_tmp/$script:pipeName") -Force).FullName
    $app = Start-Process -FilePath $Executable -ArgumentList '--path', $script:runDirectory, '--debug-pipe', $script:pipeName -PassThru
    try {
        Send-Probe @{cmd='ping'} | Out-Null
        $result = switch ($name) {
            'LargeDirectory' { Test-LargeDirectory }
            'Queue' { Test-Queue }
            'MappedDrive' { Test-Drive $true }
            'DriveAlias' { Test-Drive $false }
        }
        $result | ConvertTo-Json -Depth 6 -Compress
    } finally {
        if (!$app.HasExited) { Send-Probe @{cmd='quit'} | Out-Null }
    }
}
