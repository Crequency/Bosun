# Disposable TLS server. Only the Sandbox loopback interface can reach it.
param([Parameter(Mandatory)][string]$Feed, [Parameter(Mandatory)][string]$Control)
$ErrorActionPreference = 'Stop'
$password = [IO.File]::ReadAllText((Join-Path $Feed 'tls-password.txt'))
$flags = [Security.Cryptography.X509Certificates.X509KeyStorageFlags]::UserKeySet -bor
    [Security.Cryptography.X509Certificates.X509KeyStorageFlags]::PersistKeySet
$cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new(
    (Join-Path $Feed 'tls.pfx'), $password, $flags)
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 8443)
$listener.Start()
[IO.File]::WriteAllText((Join-Path $Control 'server-ready'), 'ready')
try {
    while ($true) {
        $peer = $listener.AcceptTcpClient()
        try {
            $peer.ReceiveTimeout = 5000
            $peer.SendTimeout = 5000
            $tls = [Net.Security.SslStream]::new($peer.GetStream())
            try {
                $tls.AuthenticateAsServer($cert, $false, [Security.Authentication.SslProtocols]::Tls12, $false)
                $reader = [IO.StreamReader]::new($tls, [Text.Encoding]::ASCII, $false, 1024, $true)
                try {
                    $line = $reader.ReadLine()
                    do { $header = $reader.ReadLine() } while ($header)
                } finally { $reader.Dispose() }
                $body = $null
                if ($line -match '^GET /(metadata|targets)/([0-9A-Za-z.-]+) HTTP/1\.[01]$' -and
                    $Matches[2] -notin @('.', '..')) {
                    $path = Join-Path (Join-Path $Feed $Matches[1]) $Matches[2]
                    if (Test-Path -LiteralPath $path -PathType Leaf) { $body = [IO.File]::ReadAllBytes($path) }
                }
                $status = if ($null -eq $body) { '404 Not Found' } else { '200 OK' }
                $length = if ($null -eq $body) { 0 } else { $body.Length }
                $head = [Text.Encoding]::ASCII.GetBytes("HTTP/1.1 $status`r`nContent-Length: $length`r`nConnection: close`r`n`r`n")
                $tls.Write($head, 0, $head.Length)
                if ($length) {
                    if ($line.StartsWith('GET /targets/') -and (Test-Path (Join-Path $Control 'truncate-target'))) {
                        $length = [int]($length / 2)
                    }
                    $tls.Write($body, 0, $length)
                }
                $tls.Flush()
            } finally { $tls.Dispose() }
        } catch {
            Write-Warning $_
        } finally { $peer.Dispose() }
    }
} finally {
    $listener.Stop()
    $cert.Dispose()
}
