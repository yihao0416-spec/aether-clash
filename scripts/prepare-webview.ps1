<#
.SYNOPSIS
    Prepare the official x64 WebView2 Evergreen Standalone Installer for NSIS.

.DESCRIPTION
    Downloads Microsoft's official offline x64 Evergreen installer (never the
    small online bootstrapper) to:
      <repo>\target\installer-tools\MicrosoftEdgeWebView2RuntimeInstallerX64.exe

    The installer.nsi script bundles this file into the setup executable so an
    installation on a machine without WebView2 also works completely offline.

    Every reused or newly downloaded file is verified before use:
      * final download URL is on Microsoft's official dl.delivery.mp.microsoft.com
        filestreamingservice path with the expected standalone filename;
      * non-trivial offline payload size and valid MZ executable header;
      * valid Authenticode signature issued to Microsoft Corporation;
      * Microsoft company metadata.

    Usage (no arguments; safe to invoke from any working directory):
      powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\prepare-webview.ps1
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

# Windows PowerShell 5.1 otherwise negotiates only older TLS versions on some hosts.
[Net.ServicePointManager]::SecurityProtocol =
    [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$repoRoot = Split-Path -Parent $PSScriptRoot
$toolDir = Join-Path $repoRoot 'target\installer-tools'
$targetPath = Join-Path $toolDir 'MicrosoftEdgeWebView2RuntimeInstallerX64.exe'

# Official Evergreen Standalone Installer (x64) link. LinkId=2124703 is the tiny
# online bootstrapper and must NOT be used for offline installation.
$officialUrl = 'https://go.microsoft.com/fwlink/?linkid=2124701'
$minimumOfflineBytes = 50L * 1024L * 1024L

function Assert-OfficialWebView2Installer {
    param([Parameter(Mandatory = $true)][string]$Path)

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "WebView2 installer not found: $Path"
    }

    $item = Get-Item -LiteralPath $Path
    if ($item.Length -lt $minimumOfflineBytes) {
        throw ("Refusing WebView2 payload '{0}': size {1} bytes is smaller than {2} bytes " +
            '(looks like an online bootstrapper or truncated download).') -f
            $Path, $item.Length, $minimumOfflineBytes
    }

    $stream = [System.IO.File]::OpenRead($item.FullName)
    try {
        $b0 = $stream.ReadByte()
        $b1 = $stream.ReadByte()
    } finally {
        $stream.Dispose()
    }
    if ($b0 -ne 0x4D -or $b1 -ne 0x5A) {
        throw "Refusing WebView2 payload '$Path': not an MZ executable."
    }

    $sig = Get-AuthenticodeSignature -LiteralPath $item.FullName
    if ($null -eq $sig -or $sig.Status -ne [System.Management.Automation.SignatureStatus]::Valid) {
        $statusText = if ($null -eq $sig) { 'no signature object' } else { "$($sig.Status) ($($sig.StatusMessage))" }
        throw "WebView2 installer '$Path' failed Authenticode verification: $statusText"
    }
    if ($null -eq $sig.SignerCertificate -or
        $sig.SignerCertificate.Subject -notlike '*CN=Microsoft Corporation*') {
        $subject = if ($null -ne $sig.SignerCertificate) { $sig.SignerCertificate.Subject } else { '<none>' }
        throw "WebView2 installer '$Path' is not signed by Microsoft Corporation (signer: $subject)."
    }

    $vi = $item.VersionInfo
    if ($null -eq $vi -or [string]::IsNullOrWhiteSpace($vi.CompanyName) -or
        $vi.CompanyName -notlike '*Microsoft*') {
        $company = if ($null -ne $vi) { $vi.CompanyName } else { '<none>' }
        throw "WebView2 installer '$Path' has unexpected CompanyName metadata: '$company'."
    }

    return (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
}

New-Item -ItemType Directory -Force -Path $toolDir | Out-Null

if (Test-Path -LiteralPath $targetPath -PathType Leaf) {
    try {
        $cachedHash = Assert-OfficialWebView2Installer -Path $targetPath
        Write-Host "Using cached verified WebView2 x64 standalone installer: $targetPath"
        Write-Host "SHA-256: $cachedHash"
        exit 0
    } catch {
        Write-Warning "Existing WebView2 installer cache is invalid and will be replaced: $($_.Exception.Message)"
    }
}

Add-Type -AssemblyName System.Net.Http

$tmpPath = Join-Path $toolDir ('.webview2-download-' + [Guid]::NewGuid().ToString('N') + '.tmp')
$handler = $null
$client = $null
$response = $null

try {
    $handler = New-Object System.Net.Http.HttpClientHandler
    $handler.AllowAutoRedirect = $true
    $handler.MaxAutomaticRedirections = 10

    $client = New-Object System.Net.Http.HttpClient($handler)
    $client.Timeout = [TimeSpan]::FromMinutes(30)
    $client.DefaultRequestHeaders.UserAgent.ParseAdd('AetherClash-Installer-Builder/1.0')

    Write-Host "Downloading official WebView2 x64 standalone installer from $officialUrl ..."
    $response = $client.GetAsync(
        $officialUrl,
        [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead
    ).GetAwaiter().GetResult()

    if (-not $response.IsSuccessStatusCode) {
        throw "WebView2 download failed with HTTP $([int]$response.StatusCode) ($($response.ReasonPhrase))."
    }

    $finalUri = $response.RequestMessage.RequestUri
    if ($null -eq $finalUri -or $finalUri.Scheme -ne 'https') {
        throw "WebView2 download redirected to a non-HTTPS URI: $finalUri"
    }
    $hostLower = $finalUri.Host.ToLowerInvariant()
    $isMicrosoftDeliveryHost =
        $hostLower -eq 'msedge.sf.dl.delivery.mp.microsoft.com' -or
        $hostLower.EndsWith('.dl.delivery.mp.microsoft.com')
    if (-not $isMicrosoftDeliveryHost -or
        $finalUri.AbsolutePath -notlike '/filestreamingservice/files/*/MicrosoftEdgeWebView2RuntimeInstallerX64.exe') {
        throw "WebView2 download redirected to an unexpected URI (not Microsoft's x64 standalone filestream): $finalUri"
    }

    $expectedLength = $null
    if ($null -ne $response.Content.Headers.ContentLength) {
        $expectedLength = [long]$response.Content.Headers.ContentLength
    }

    $bodyStream = $response.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
    try {
        $fileStream = [System.IO.File]::Open(
            $tmpPath,
            [System.IO.FileMode]::CreateNew,
            [System.IO.FileAccess]::Write,
            [System.IO.FileShare]::None
        )
        try {
            $bodyStream.CopyTo($fileStream, 1048576)
        } finally {
            $fileStream.Dispose()
        }
    } finally {
        $bodyStream.Dispose()
    }

    $actualLength = (Get-Item -LiteralPath $tmpPath).Length
    if ($null -ne $expectedLength -and $actualLength -ne $expectedLength) {
        throw "WebView2 download was truncated: expected $expectedLength bytes, received $actualLength bytes."
    }

    $downloadHash = Assert-OfficialWebView2Installer -Path $tmpPath

    # Publish only after full signature/hash/size verification of the temp file.
    [System.IO.File]::Copy($tmpPath, $targetPath, $true)
    $publishedHash = Assert-OfficialWebView2Installer -Path $targetPath
    if ($publishedHash -ne $downloadHash) {
        throw "Published WebView2 installer hash mismatch ($publishedHash != $downloadHash)."
    }

    Write-Host "Prepared WebView2 x64 standalone installer: $targetPath"
    Write-Host "Size: $actualLength bytes"
    Write-Host "SHA-256: $publishedHash"
} finally {
    if ($null -ne $response) { $response.Dispose() }
    if ($null -ne $client) { $client.Dispose() }
    if ($null -ne $handler) { $handler.Dispose() }
    if (Test-Path -LiteralPath $tmpPath) {
        Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
    }
}
