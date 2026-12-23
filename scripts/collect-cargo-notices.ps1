[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Repository,
    [Parameter(Mandatory)][string]$Destination
)
$ErrorActionPreference = 'Stop'
$manifest = Join-Path $Repository 'Cargo.toml'
$metadataJson = & cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { throw 'Could not resolve Windows dependencies for the license inventory.' }
$metadata = $metadataJson | ConvertFrom-Json
New-Item -ItemType Directory -Path $Destination -Force | Out-Null
$rows = foreach ($package in $metadata.packages | Where-Object source | Sort-Object name, version) {
    $packageRoot = Split-Path -Parent $package.manifest_path
    $packageDir = Join-Path $Destination "$($package.name)-$($package.version)"
    $licenseNames = '^(LICEN[CS]ES?|COPYING|COPYRIGHT|NOTICES?|UNLICENSE)([-_.].*)?$'
    $files = @(Get-ChildItem -LiteralPath $packageRoot -File | Where-Object Name -Match $licenseNames)
    if ($package.license_file) {
        $explicit = Get-Item -LiteralPath (Join-Path $packageRoot $package.license_file)
        if ($explicit.FullName -notin $files.FullName) { $files += $explicit }
    }
    if ($files.Count) {
        New-Item -ItemType Directory -Path $packageDir -Force | Out-Null
        Copy-Item -LiteralPath $files.FullName -Destination $packageDir
    }
    [pscustomobject]@{
        Crate = $package.name
        Version = $package.version
        License = $package.license
        Source = if ($package.repository) { $package.repository } else { "https://crates.io/crates/$($package.name)/$($package.version)" }
        IncludedTexts = ($files.Name -join '; ')
    }
}
$rows | Export-Csv -LiteralPath (Join-Path $Destination 'index.csv') -NoTypeInformation -Encoding utf8
