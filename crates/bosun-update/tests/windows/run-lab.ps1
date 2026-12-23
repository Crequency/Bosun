$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ([Environment]::UserName -ne 'WDAGUtilityAccount') {
    throw 'This script may only run inside Windows Sandbox.'
}

$old = '1.1.1'
$new = '1.1.2'
$InputDir = 'C:\BosunLab'
$run = Join-Path 'C:\Bosun-Update-Lab' ([Guid]::NewGuid().ToString('N'))
$install = 'C:\Bosun-Update-Lab\app'
$profile = Join-Path $run 'profile'
$cache = Join-Path $run 'cache'
$staged = Join-Path $run 'staged'
$feed = Join-Path $InputDir 'feed'
$root = Join-Path $feed 'metadata\1.root.json'
$ca = Join-Path $feed 'tls.pem'
$tool = Join-Path $InputDir 'update-lab.exe'
$output = Join-Path $InputDir 'result.txt'
$journal = Join-Path $InputDir 'transaction.json'
$app = Join-Path $install 'bosun.exe'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{A96E2602-81FD-404D-8E9C-60D9F990A89F}_is1'
$publisher = (Get-Content -Raw (Join-Path $feed 'signer-sha256.txt')).Trim()
New-Item -ItemType Directory -Path $profile -Force | Out-Null
$guard = [IO.File]::Open('C:\Bosun-Update-Lab\install.lock', 'OpenOrCreate', 'Write', 'None')

function Write-Evidence([string]$Message) {
    Add-Content -LiteralPath $output -Value $Message -Encoding UTF8
}

function Write-Phase([string]$Scenario, [string]$Phase) {
    $entry = @{ scenario = $Scenario; phase = $Phase; old = $old; candidate = $new; install = $install; run = $run }
    $pending = "$journal.tmp"
    [IO.File]::WriteAllText($pending, ($entry | ConvertTo-Json -Compress))
    if (Test-Path -LiteralPath $journal) {
        [IO.File]::Replace($pending, $journal, [NullString]::Value)
    } else {
        [IO.File]::Move($pending, $journal)
    }
    Write-Evidence "$Scenario $Phase"
}

function Invoke-Tool([string[]]$Arguments, [string]$ExpectedError) {
    $notice = Join-Path $run 'tool-error.txt'
    $response = Join-Path $run 'tool-response.json'
    $execution = Start-Process -FilePath $tool -ArgumentList $Arguments -PassThru -Wait -NoNewWindow `
        -RedirectStandardOutput $response -RedirectStandardError $notice
    $code = $execution.ExitCode
    $detail = [string](Get-Content -Raw -Encoding UTF8 $notice)
    if ($ExpectedError) {
        if ($code -eq 0 -or $detail -notmatch $ExpectedError) {
            throw "Unexpected updater result (exit $code). Expected $ExpectedError. $detail"
        }
        Write-Evidence ("rejected " + $detail.Trim())
        return
    }
    if ($code -ne 0) { throw "Updater exited with code ${code}: $detail" }
    Get-Content -Raw $response | ConvertFrom-Json
}

function Assert-Publisher([string]$Installer) {
    $signature = Get-AuthenticodeSignature -LiteralPath $Installer
    if ($signature.Status -ne 'Valid' -or !$signature.SignerCertificate) {
        throw "Authenticode rejected $Installer ($($signature.Status))"
    }
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $digest = [BitConverter]::ToString($sha.ComputeHash($signature.SignerCertificate.RawData)).Replace('-', '')
    } finally { $sha.Dispose() }
    if ($digest -ne $publisher) { throw 'Unexpected installer publisher certificate.' }
}

function Get-VerifiedPackages([switch]$RollbackOnly) {
    $mode = if ($RollbackOnly) { 'verify-rollback' } else { 'verify' }
    $packages = Invoke-Tool @($mode, $root, $cache, $staged, $old, $new)
    Assert-Publisher (Join-Path $staged $packages.current)
    if (!$RollbackOnly) { Assert-Publisher (Join-Path $staged $packages.candidate) }
    $packages
}

function Assert-AppStopped {
    $running = @(Get-Process bosun -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $app })
    if ($running.Count) { throw 'An installed Bosun process still holds the installation.' }
}

function Get-Registration {
    if (Test-Path -LiteralPath $uninstallKey) {
        $registration = Get-ItemProperty -LiteralPath $uninstallKey
        if ([IO.Path]::GetFullPath($registration.InstallLocation).TrimEnd('\') -ne $install) {
            throw 'Refusing to alter an installation outside the lab directory.'
        }
        $registration
    }
}

function Install-Package([string]$Name, [string]$Version, [string]$Phase) {
    Assert-AppStopped
    $null = Get-Registration
    $path = Join-Path $staged $Name
    $log = Join-Path $InputDir "$Phase.inno.log"
    $setup = Start-Process -PassThru -FilePath $path -ArgumentList @(
        '/VERYSILENT', '/SUPPRESSMSGBOXES', '/SP-', '/NORESTART', '/RESTARTEXITCODE=31',
        '/NOCLOSEAPPLICATIONS', '/NORESTARTAPPLICATIONS', '/CURRENTUSER', "/DIR=$install", "/LOG=$log"
    )
    # If setup is still running, the transaction cannot safely start recovery.
    if (!$setup.WaitForExit(120000)) {
        throw [TimeoutException]::new('Installer is still running. Recovery is blocked.')
    }
    if ($setup.ExitCode -ne 0) { throw "Installer exited with code $($setup.ExitCode)." }
    $registration = Get-Registration
    if (!$registration -or $registration.DisplayVersion -ne $Version -or
        (Get-Item -LiteralPath $app).VersionInfo.ProductVersion -ne $Version) {
        throw "Installed executable or HKCU registration does not match $Version."
    }
    $shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Bosun.lnk'
    if (!(Test-Path -LiteralPath $shortcut)) { throw 'Expected per-user Start menu shortcut is missing.' }
    $target = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath
    if ($target -ne $app) { throw "Start menu shortcut points outside the lab: $target" }
}

function Request-Bosun([string]$Pipe, [hashtable]$Request, [int]$Timeout = 1500) {
    $client = [IO.Pipes.NamedPipeClientStream]::new('.', $Pipe, 'InOut')
    try {
        $client.Connect($Timeout)
        $writer = [IO.StreamWriter]::new($client)
        $writer.AutoFlush = $true
        $reader = [IO.StreamReader]::new($client)
        $writer.WriteLine(($Request | ConvertTo-Json -Compress))
        $read = $reader.ReadLineAsync()
        if (!$read.Wait($Timeout) -or !$read.Result) { throw 'Bosun pipe response timed out.' }
        $reply = $read.Result | ConvertFrom-Json
        if (!$reply.ok) { throw $read.Result }
        $reply
    } finally { $client.Dispose() }
}

function Start-Bosun([switch]$FailBeforeWindow) {
    $pipe = "bosun-lab-$([Guid]::NewGuid().ToString('N'))"
    $arguments = @('--path', $profile, '--session-dir', $profile, '--debug-pipe', $pipe)
    if ($FailBeforeWindow) { $arguments = @('--help') }
    $child = Start-Process -PassThru -FilePath $app -ArgumentList $arguments
    @{ process = $child; pipe = $pipe }
}

function Confirm-Ready($Instance, [string]$Version) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt 40) {
        if ($Instance.process.HasExited) { throw 'Bosun exited before the window and settings were ready.' }
        try {
            $state = (Request-Bosun $Instance.pipe @{cmd = 'state'}).state
            $Instance.process.Refresh()
            if ($Instance.process.MainWindowHandle -ne [IntPtr]::Zero -and
                $state.version -eq $Version -and $state.paneCount -gt 0 -and $null -ne $state.settingsFile) {
                return $state
            }
        } catch {
            Start-Sleep -Milliseconds 200
        }
    }
    throw 'Bosun is still running without a verified health response.'
}

function Close-Bosun($Instance) {
    $null = Request-Bosun $Instance.pipe @{cmd = 'quit'}
    if (!$Instance.process.WaitForExit(15000)) { throw 'Bosun did not exit normally.' }
}

function Invoke-Upgrade($Instance, [switch]$FailBeforeWindow, [switch]$FailInstallVerification) {
    $scenario = if ($FailBeforeWindow) { 'startup-failure' }
                elseif ($FailInstallVerification) { 'install-verification-failure' }
                else { 'success' }
    $packages = Get-VerifiedPackages
    Write-Phase $scenario 'prepared'
    Close-Bosun $Instance
    Assert-AppStopped
    $candidate = $null
    Write-Phase $scenario 'installing'
    try {
        $expected = if ($FailInstallVerification) { '99.0.0' } else { $new }
        Install-Package $packages.candidate $expected "$scenario-install"
        Write-Phase $scenario 'awaiting-health'
        $candidate = Start-Bosun -FailBeforeWindow:$FailBeforeWindow
        $state = Confirm-Ready $candidate $new
    } catch {
        if ($_.Exception -is [TimeoutException] -or ($candidate -and !$candidate.process.HasExited)) {
            Write-Phase $scenario 'recovery-blocked-by-running-process'
            throw
        }
        Write-Evidence $_.Exception.Message
        if ($FailBeforeWindow) {
            $failedPackage = Join-Path $staged $packages.candidate
            [IO.File]::Move($failedPackage, "$failedPackage.unavailable")
            Write-Evidence 'candidate installer unavailable during rollback'
        }
        Write-Phase $scenario 'restoring'
        $packages = Get-VerifiedPackages -RollbackOnly
        Install-Package $packages.current $old "$scenario-restore"
        $restored = Start-Bosun
        $state = Confirm-Ready $restored $old
        Write-Phase $scenario 'restored'
        return @{ instance = $restored; state = $state }
    }
    Write-Phase $scenario 'confirmed'
    @{ instance = $candidate; state = $state }
}

$server = $null
try {
    Set-Content -LiteralPath $output -Value ("guest " + [Environment]::OSVersion.VersionString) -Encoding UTF8
    $server = Start-Process powershell.exe -WindowStyle Hidden -PassThru -ArgumentList @(
        '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $InputDir 'serve-feed.ps1'), '-Feed', $feed, '-Control', $run
    ) -RedirectStandardError (Join-Path $InputDir 'server-errors.txt') `
      -RedirectStandardOutput (Join-Path $InputDir 'server-output.txt')
    for ($i = 0; $i -lt 50 -and !(Test-Path (Join-Path $run 'server-ready')); $i++) { Start-Sleep -Milliseconds 100 }
    if (!(Test-Path (Join-Path $run 'server-ready'))) { throw 'HTTPS listener did not become ready.' }
    $flag = Join-Path $run 'truncate-target'
    New-Item -ItemType File $flag | Out-Null
    $null = Invoke-Tool @('stage', $root, $cache, $staged, $old, $ca) -ExpectedError 'Bosun-1\.1\.1-win64-setup\.exe'
    if (Test-Path -LiteralPath $staged) { throw 'An interrupted transfer promoted staging.' }
    Remove-Item -LiteralPath $flag
    $received = Invoke-Tool @('stage', $root, $cache, $staged, $old, $ca)
    Write-Evidence "signed HTTPS feed staged $($received.current) and $($received.candidate)"
    $server.Kill()
    $server.WaitForExit()
    Write-Evidence 'HTTPS origin stopped before installation and rollback'

    $payload = Join-Path $staged $received.candidate
    $file = [IO.File]::Open($payload, 'Open', 'ReadWrite', 'None')
    $byte = $file.ReadByte()
    $file.Position = 0
    $file.WriteByte($byte -bxor 1)
    $file.Dispose()
    $null = Invoke-Tool @('verify', $root, $cache, $staged, $old, $new) -ExpectedError 'staged installer hash mismatch'
    $file = [IO.File]::Open($payload, 'Open', 'Write', 'None')
    $file.WriteByte($byte)
    $file.Dispose()

    $packages = Get-VerifiedPackages
    Install-Package $packages.current $old 'baseline'
    $baseline = Start-Bosun
    $null = Confirm-Ready $baseline $old
    $null = Request-Bosun $baseline.pipe @{cmd = 'settings'; action = 'set'; key = 'view.showHidden'; value = $true}
    Set-Content -LiteralPath (Join-Path $profile 'user-data.txt') -Value 'untouched'
    $upgraded = Invoke-Upgrade $baseline
    if ($upgraded.state.version -ne $new -or !$upgraded.state.settings.'view.showHidden') {
        throw 'Normal upgrade did not preserve the ready version and user setting.'
    }
    Close-Bosun $upgraded.instance

    $packages = Get-VerifiedPackages
    Install-Package $packages.current $old 'reset-baseline'
    $baseline = Start-Bosun
    $null = Confirm-Ready $baseline $old
    $unverified = Invoke-Upgrade $baseline -FailInstallVerification
    if ($unverified.state.version -ne $old -or !$unverified.state.settings.'view.showHidden') {
        throw 'Recovery after installer verification failed did not restore the old version and settings.'
    }

    $baseline = $unverified.instance
    $rolledBack = Invoke-Upgrade $baseline -FailBeforeWindow
    if ($rolledBack.state.version -ne $old -or !$rolledBack.state.settings.'view.showHidden' -or
        (Get-Content -LiteralPath (Join-Path $profile 'user-data.txt')) -ne 'untouched') {
        throw 'Rollback did not restore the old ready version and preserve user data.'
    }
    Close-Bosun $rolledBack.instance
    $uninstaller = Join-Path $install 'unins000.exe'
    $result = Start-Process -Wait -PassThru -FilePath $uninstaller -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART')
    if ($result.ExitCode -ne 0 -or (Test-Path $app) -or (Test-Path -LiteralPath $uninstallKey) -or
        !(Test-Path (Join-Path $profile 'user-data.txt'))) {
        throw 'Uninstall did not remove the app cleanly or touched user data.'
    }
    Write-Evidence 'PASS upgrade, offline rollback, user data and per-user uninstall'
} catch {
    Write-Evidence ("FAIL " + $_.ToString() + " " + $_.ScriptStackTrace)
    throw
} finally {
    if ($server -and !$server.HasExited) { $server.Kill(); $server.WaitForExit() }
    $guard.Dispose()
}
