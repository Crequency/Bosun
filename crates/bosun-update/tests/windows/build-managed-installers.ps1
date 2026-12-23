$ErrorActionPreference = 'Stop'
if ([Environment]::UserName -ne 'WDAGUtilityAccount') { throw 'Windows Sandbox only.' }
$workspace = 'C:\BuildManagedInstaller'
New-Item -ItemType Directory -Force "$workspace\packaging","$workspace\assets\logo","$workspace\dist\Bosun" | Out-Null
Copy-Item -LiteralPath C:\BosunLab\bosun.iss -Destination "$workspace\packaging"
Copy-Item -LiteralPath C:\BosunLab\bosun.ico -Destination "$workspace\assets\logo"
foreach ($version in '1.1.2','1.1.3') {
    Copy-Item -LiteralPath "C:\BosunLab\bosun-$version.exe" -Destination "$workspace\dist\Bosun\bosun.exe"
    & C:\InnoLab\ISCC.exe /Qp "/DAppVersion=$version" "/DAppVersionNumeric=$version.0" /OC:\BosunEvidence "$workspace\packaging\bosun.iss"
    if ($LASTEXITCODE -ne 0) { throw "ISCC exited with code $LASTEXITCODE for $version." }
}
