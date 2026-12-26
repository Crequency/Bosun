[CmdletBinding()]
param(
    [ValidateSet('Chrome', 'Edge', 'Both')]
    [string]$Browser = 'Both',

    [string]$HostPath = (Join-Path (Split-Path -Parent $PSScriptRoot) 'bosun-native-host.exe'),

    [string]$ManifestDirectory = (Join-Path $env:LOCALAPPDATA 'BosunBrowserIntegration'),

    [switch]$Unregister,

    [switch]$ManifestOnly
)

$ErrorActionPreference = 'Stop'
$hostName = 'com.crequency.bosun.downloads'
$origin = 'chrome-extension://dadpdjfklbhbijehhibcbbmfbmcelmod/'
$manifestPath = Join-Path ([IO.Path]::GetFullPath($ManifestDirectory)) "$hostName.json"
$registryRoots = @{
    Chrome = 'Software\Google\Chrome\NativeMessagingHosts'
    Edge = 'Software\Microsoft\Edge\NativeMessagingHosts'
}
$browsers = if ($Browser -eq 'Both') { 'Chrome', 'Edge' } else { $Browser }

if ($ManifestOnly -and $Unregister) {
    throw '-ManifestOnly cannot be combined with -Unregister.'
}

if (-not $Unregister) {
    $hostFile = Get-Item -LiteralPath $HostPath
    if ($hostFile.PSIsContainer -or $hostFile.Name -ne 'bosun-native-host.exe') {
        throw 'HostPath must point to bosun-native-host.exe.'
    }
    $null = New-Item -ItemType Directory -Path ([IO.Path]::GetDirectoryName($manifestPath)) -Force
    $manifest = [ordered]@{
        name = $hostName
        description = 'Bosun browser download integration'
        path = $hostFile.FullName
        type = 'stdio'
        allowed_origins = @($origin)
    }
    [IO.File]::WriteAllText($manifestPath, ($manifest | ConvertTo-Json), [Text.UTF8Encoding]::new($false))
    if ($ManifestOnly) {
        Write-Output $manifestPath
        return
    }
}

foreach ($target in $browsers) {
    $registryPath = "$($registryRoots[$target])\$hostName"
    if ($Unregister) {
        $registration = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($registryPath)
        if ($null -eq $registration) { continue }
        try {
            $registeredManifest = $registration.GetValue('')
        } finally {
            $registration.Dispose()
        }
        if ($registeredManifest -eq $manifestPath) {
            [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey($registryPath, $false)
        }
        continue
    }

    $registration = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($registryPath)
    try {
        $registration.SetValue('', $manifestPath, [Microsoft.Win32.RegistryValueKind]::String)
    } finally {
        $registration.Dispose()
    }
    Write-Output "$target registered: $manifestPath"
}
