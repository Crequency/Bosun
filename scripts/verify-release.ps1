[CmdletBinding()]
param(
    [string]$Directory = (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist'),
    [string]$ExpectedCommit,
    [switch]$SmokeInstall
)

$ErrorActionPreference = 'Stop'
$checksum = @(Get-ChildItem -LiteralPath $Directory -File -Filter 'Bosun-*-win64-SHA256SUMS.txt')
if ($checksum.Count -ne 1 -or $checksum[0].Name -notmatch '^(Bosun-.+-win64)-SHA256SUMS\.txt$') {
    throw 'Expected a single Bosun SHA-256 manifest.'
}
$prefix = $Matches[1]
$archives = @("$prefix-portable.zip", "$prefix-setup.exe")
$verified = @{}
foreach ($line in Get-Content -LiteralPath $checksum[0].FullName) {
    if ($line -notmatch '^([0-9a-f]{64})  ([A-Za-z0-9.-]+)$') { throw 'Malformed SHA-256 manifest.' }
    $digest, $filename = $Matches[1], $Matches[2]
    if ($filename -cnotin $archives -or $verified.ContainsKey($filename)) { throw "Unexpected entry $filename." }
    $path = Join-Path $Directory $filename
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ine $digest) { throw "SHA-256 verification failed for $filename." }
    $verified[$filename] = $path
}
if ($verified.Count -ne 2) { throw 'Both the installer and the portable ZIP must be verified.' }

Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($verified[$archives[0]])
$contents = @(
    'bosun.exe', 'bosun-watchdog.exe', 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'BUILD.txt',
    'licenses/monaco/LICENSE', 'licenses/monaco/ThirdPartyNotices.txt',
    'licenses/mpegts/LICENSE', 'licenses/material-icons/LICENSE', 'licenses/fluent-icons/LICENSE.txt',
    'licenses/cargo/index.csv'
)
try {
    $entries = @{}
    foreach ($entry in $zip.Entries) {
        $name = $entry.FullName.Replace('\', '/')
        if (!$name.StartsWith('Bosun/', [StringComparison]::Ordinal) -or $name.Split('/') -contains '..' -or $name.Contains(':')) {
            throw "Unexpected archive path: $name"
        }
        $entries.Add($name, $entry)
    }
    foreach ($item in $contents) {
        if (!$entries.ContainsKey("Bosun/$item") -or !$entries["Bosun/$item"].Length) {
            throw "Missing or empty portable payload file: $item"
        }
    }
    $reader = [IO.StreamReader]::new($entries['Bosun/BUILD.txt'].Open())
    try { $buildInfo = $reader.ReadToEnd() } finally { $reader.Dispose() }
    if ($ExpectedCommit -and ($buildInfo -split '\r?\n') -cnotcontains "Source commit: $ExpectedCommit") {
        throw 'The portable archive was not built from the expected source commit.'
    }
} finally {
    $zip.Dispose()
}

if ($SmokeInstall) {
    $appid = '{A96E2602-81FD-404D-8E9C-60D9F990A89F}_is1'
    foreach ($root in 'HKCU:\Software', 'HKLM:\Software', 'HKLM:\Software\WOW6432Node') {
        $registration = Join-Path $root "Microsoft\Windows\CurrentVersion\Uninstall\$appid"
        if (Test-Path -LiteralPath $registration) { throw 'Run the installer smoke test on a machine without an existing Bosun installation.' }
    }
    $startMenuLink = Join-Path ([Environment]::GetFolderPath('Programs')) 'Bosun.lnk'
    if (Test-Path -LiteralPath $startMenuLink) { throw 'The smoke test requires a clean Start menu.' }
    $scratch = Join-Path 'D:\Temp\Bosun-Test' "release-$([guid]::NewGuid().ToString('N'))"
    New-Item -ItemType Directory -Path $scratch -Force | Out-Null
    $install = Join-Path $scratch 'installed'
    $portable = Join-Path $scratch 'portable'
    $profile = Join-Path $scratch 'data'
    New-Item -ItemType Directory -Path $profile | Out-Null
    $uninstaller = Join-Path $install 'unins000.exe'
    function Invoke-CheckedProcess {
        param([string]$Path, [string[]]$Arguments, [switch]$ShowSelfTest)
        $options = @{ FilePath = $Path; ArgumentList = $Arguments; PassThru = $true; WindowStyle = 'Hidden' }
        if ($ShowSelfTest) {
            $options.RedirectStandardOutput = Join-Path $scratch 'self-test.out.txt'
            $options.RedirectStandardError = Join-Path $scratch 'self-test.err.txt'
        }
        $process = Start-Process @options
        if (!$process.WaitForExit(180000)) {
            $process.Kill($true)
            throw "Timed out running $Path"
        }
        $process.WaitForExit()
        if ($ShowSelfTest) {
            $output = Get-Content -LiteralPath $options.RedirectStandardOutput
            if (($output -join [Environment]::NewLine) -notmatch '(?m)^SELF-TEST: ALL PASSED(?: \(\d+ skipped\))?\r?$') {
                $output | Select-Object -Last 20 | Write-Host
                throw "Self-test of the release executable failed: $Path"
            }
        }
        if ($process.ExitCode -ne 0) { throw "$Path exited with code $($process.ExitCode)." }
    }

    try {
        Expand-Archive -LiteralPath $verified[$archives[0]] -DestinationPath $portable
        $selfTest = @('--self-test', '--skip-clipboard-test', '--path', $profile)
        Invoke-CheckedProcess (Join-Path $portable 'Bosun\bosun.exe') $selfTest -ShowSelfTest
        Invoke-CheckedProcess $verified[$archives[1]] @(
            '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/CURRENTUSER',
            "/DIR=$install", "/LOG=$scratch\installer.log"
        )
        if (!(Test-Path -LiteralPath $startMenuLink -PathType Leaf)) { throw 'Setup did not create its default Start menu shortcut.' }
        foreach ($item in $contents) {
            if (!(Test-Path -LiteralPath (Join-Path $install $item) -PathType Leaf)) { throw "Installer omitted $item." }
        }
        Invoke-CheckedProcess (Join-Path $install 'bosun.exe') $selfTest -ShowSelfTest
    } finally {
        if (Test-Path -LiteralPath $uninstaller) {
            Invoke-CheckedProcess $uninstaller @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART')
        }
    }
    if (Test-Path -LiteralPath (Join-Path $install 'bosun.exe')) { throw 'Uninstall left the executable behind.' }
    if (Test-Path -LiteralPath $startMenuLink) { throw 'Uninstall left the Start menu shortcut behind.' }
    Write-Host 'Portable and installed executables passed smoke checks.'
}

Write-Host "Verified $prefix package contents, source commit and SHA-256 manifest."
