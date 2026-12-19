param([string[]]$Scenarios = @('success', 'health', 'installed', 'installer', 'busy'))

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ([Environment]::UserName -ne 'WDAGUtilityAccount') { throw 'Windows Sandbox only.' }

$install = 'C:\Bosun-Update-Lab\app'
$app = Join-Path $install 'bosun.exe'
$work = Join-Path $env:LOCALAPPDATA 'BosunManagedLab'
$journal = Join-Path $work 'transaction.json'
$feed = 'C:\BosunLab\feed'
$evidence = 'C:\BosunEvidence'
$summary = Join-Path $evidence 'managed-result.txt'
$profile = Join-Path $env:USERPROFILE '.bosun'
$server = $null

function Note([string]$Text) {
    Add-Content -LiteralPath $summary -Value $Text -Encoding UTF8
}

function Message([hashtable]$Data, [int]$Timeout = 1000, [string]$PipeName = 'bosun-managed-lab') {
    $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', $PipeName, 'InOut')
    try {
        $pipe.Connect($Timeout)
        $writer = [IO.StreamWriter]::new($pipe)
        $writer.AutoFlush = $true
        $reader = [IO.StreamReader]::new($pipe)
        $writer.WriteLine(($Data | ConvertTo-Json -Compress))
        $response = $reader.ReadLineAsync()
        if (!$response.Wait($Timeout) -or !$response.Result) { throw 'Probe disconnected.' }
        $result = $response.Result | ConvertFrom-Json
        if (!$result.ok) { throw $response.Result }
        $result
    } finally { $pipe.Dispose() }
}

function Read-Journal {
    if (Test-Path -LiteralPath $journal) {
        Get-Content -LiteralPath $journal -Raw -Encoding UTF8 | ConvertFrom-Json
    }
}

function Wait-For([scriptblock]$Predicate, [string]$Description, [int]$Seconds = 45) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt $Seconds) {
        try {
            $value = & $Predicate
            if ($value) { return $value }
        } catch {}
        Start-Sleep -Milliseconds 250
    }
    throw "$Description timed out"
}

function Current-State([string]$Version) {
    Wait-For {
        $state = (Message @{cmd='state'}).state
        if ($state.version -eq $Version -and $state.paneCount -gt 0 -and $state.updates.managed) { $state }
    } "window for Bosun $Version"
}

function Close-App {
    $active = @(Get-Process bosun -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $app })
    if (!$active.Count) { return }
    $null = Message @{cmd='quit'}
    foreach ($item in $active) {
        if (!$item.WaitForExit(15000)) { throw 'Bosun did not close cleanly.' }
    }
}

function Install-Baseline([string]$Name) {
    Close-App
    $setup = Join-Path $feed 'targets\Bosun-1.1.2-win64-setup.exe'
    $result = Start-Process -Wait -PassThru $setup -ArgumentList @(
        '/VERYSILENT','/SUPPRESSMSGBOXES','/SP-','/NORESTART','/NOCLOSEAPPLICATIONS',
        '/CURRENTUSER',"/DIR=$install","/LOG=$evidence\$Name-baseline.log"
    )
    if ($result.ExitCode -ne 0 -or (Get-Item $app).VersionInfo.ProductVersion -ne '1.1.2') {
        throw "Baseline install failed ($($result.ExitCode))."
    }
}

function Start-App([string]$Scenario) {
    try {
        if ($Scenario -in @('installed','installer')) { $env:BOSUN_MANAGED_LAB_INTERRUPT = $Scenario }
        if ($Scenario -eq 'health') { $env:BOSUN_MANAGED_LAB_HEALTH_FAIL_VERSION = '1.1.3' }
        Start-Process -PassThru $app -ArgumentList '--debug-pipe','bosun-managed-lab'
    } finally {
        Remove-Item Env:BOSUN_MANAGED_LAB_INTERRUPT,Env:BOSUN_MANAGED_LAB_HEALTH_FAIL_VERSION -ErrorAction SilentlyContinue
    }
}

function Click-Update([switch]$Install) {
    # Use the same application-side pointer routing as the "About Bosun" controls.
    for ($vertical = 624; $vertical -ge 528; $vertical -= 6) {
        try {
            $null = Message @{cmd='clickProbe';x=550;y=$vertical;windowRelative=$true}
        } catch {
            if ($Install -and (Read-Journal).phase -ne 'prepared') { return }
            throw
        }
        if ($Install) {
            if ((Read-Journal).phase -ne 'prepared') { return }
        } else {
            $state = (Message @{cmd='state'}).state
            if ($state.updates.downloading -or ($state.updates.transaction -and $state.updates.transaction.phase -eq 'prepared')) { return }
        }
        Start-Sleep -Milliseconds 100
    }
    $null = Message @{cmd='shot';path='C:/BosunEvidence/managed-about.png'}
    throw 'Could not invoke the update button in About.'
}

function Get-InstallerEvidence($Transaction, [string]$Scenario) {
    $dir = Join-Path $work $Transaction.id
    foreach ($filename in 'install.log','restore.log') {
        $file = Join-Path $dir $filename
        if (Test-Path -LiteralPath $file) { Copy-Item -LiteralPath $file -Destination "$evidence\$Scenario-$filename" }
    }
    $Transaction | ConvertTo-Json | Set-Content -LiteralPath "$evidence\$Scenario-transaction.json" -Encoding UTF8
}

Set-Content -LiteralPath $summary -Value ("guest " + [Environment]::OSVersion.VersionString) -Encoding UTF8
try {
    foreach ($scenario in $Scenarios) {
        Install-Baseline $scenario
        $parent = Start-App $scenario
        $null = Current-State '1.1.2'
        $null = Message @{cmd='settings';action='set';key='view.showHidden';value=$true}
        Set-Content -LiteralPath (Join-Path $profile 'managed-lab-data.txt') -Value 'must survive'
        $null = Message @{cmd='resize';width=1100;height=760}
        Start-Sleep -Milliseconds 300
        $null = Message @{cmd='clickProbe';x=30;y=20;windowRelative=$true}
        $screen = (Message @{cmd='state'}).state
        if ($screen.windowPage.kind -ne 'about') { throw 'About page did not open.' }

        $control = Join-Path $env:TEMP ('BosunFeed-' + [Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $control | Out-Null
        $server = Start-Process powershell.exe -PassThru -WindowStyle Hidden -ArgumentList @(
            '-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File','C:\BosunLab\serve-feed.ps1',
            '-Feed',$feed,'-Control',$control
        ) -RedirectStandardError "$evidence\$scenario-server-errors.txt" -RedirectStandardOutput "$evidence\$scenario-server-output.txt"
        $null = Wait-For { Test-Path (Join-Path $control 'server-ready') } 'loopback listener' 10
        Click-Update
        $tx = Wait-For {
            $value = Read-Journal
            if ($value -and $value.phase -eq 'prepared') { $value }
        } 'verified update download' 95
        Note "$scenario prepared $($tx.id)"
        $server.Kill()
        $server.WaitForExit()
        $peer = $null
        if ($scenario -eq 'busy') {
            $peer = Start-Process -PassThru $app -ArgumentList '--debug-pipe','bosun-managed-peer'
            $null = Wait-For { (Message @{cmd='state'} -PipeName 'bosun-managed-peer').state } 'second Bosun instance'
        }
        Click-Update -Install
        if (!$parent.WaitForExit(15000)) { throw 'App did not exit before installation.' }
        if ($scenario -eq 'busy') {
            $tx = Wait-For {
                $pending = Read-Journal
                if ($pending.phase -eq 'prepared' -and $pending.error) { $pending }
            } 'update refused while the second instance was running' 30
            $witness = (Message @{cmd='state'} -PipeName 'bosun-managed-peer').state
            if ($peer.HasExited -or $witness.version -ne '1.1.2' -or
                (Get-Item $app).VersionInfo.ProductVersion -ne '1.1.2' -or
                (Test-Path (Join-Path $work "$($tx.id)\install.log"))) {
                throw 'A running instance was affected or the installer ran before notifying it.'
            }
            Get-InstallerEvidence $tx $scenario
            Note 'busy deferred; other Bosun instance and installed files untouched'
            $null = Message @{cmd='quit'} -PipeName 'bosun-managed-peer'
            if (!$peer.WaitForExit(15000)) { throw 'Second instance did not close.' }
            continue
        }
        if ($scenario -in @('installed','installer')) {
            $null = Wait-For { $tx = Read-Journal; $tx.phase -eq 'installing' } 'installing journal'
            $null = Wait-For { !(Get-Process worker -ErrorAction SilentlyContinue) } 'interrupted native worker'
            $resume = Get-ItemPropertyValue 'HKCU:\Software\Microsoft\Windows\CurrentVersion\RunOnce' '!BosunManagedUpdate'
            if ($resume -notlike '*--managed-update-worker') { throw 'Missing login recovery registration.' }
            Note "$scenario native worker interrupted"
            if (Test-Path -LiteralPath $app) {
                $null = Start-App ''
            } else {
                $null = Start-Process -PassThru (Join-Path $work 'worker.exe') -ArgumentList '--managed-update-worker'
                Note "$scenario resumed using independent helper with missing app"
            }
        }
        $expectedPhase = if ($scenario -eq 'success') { 'confirmed' } else { 'restored' }
        $expectedVersion = if ($scenario -eq 'success') { '1.1.3' } else { '1.1.2' }
        $tx = Wait-For {
            $value = Read-Journal
            if ($value.phase -eq $expectedPhase) { $value }
        } "$scenario $expectedPhase" 100
        $state = Current-State $expectedVersion
        if (!$state.settings.'view.showHidden' -or
            (Get-Content -LiteralPath (Join-Path $profile 'managed-lab-data.txt')) -ne 'must survive') {
            throw 'Settings or user data did not survive.'
        }
        Get-InstallerEvidence $tx $scenario
        Note "$scenario $expectedPhase $expectedVersion"
        Close-App
    }
    Note 'PASS native managed update'
} catch {
    Note ("FAIL " + $_.ToString() + " " + $_.ScriptStackTrace)
    if (Test-Path -LiteralPath $journal) { Copy-Item -LiteralPath $journal -Destination "$evidence\failed-transaction.json" }
    throw
} finally {
    if ($server -and !$server.HasExited) { $server.Kill(); $server.WaitForExit() }
}
