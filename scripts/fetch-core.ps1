<#
.SYNOPSIS
    Fetch the pinned mihomo release for a desktop platform and verify its SHA-256.

.DESCRIPTION
    Reads cores.lock.json, picks the entry for -Platform, downloads the official
    release asset and verifies the SHA-256 before anything is written to the
    destination directory.

    FAIL-CLOSED BY DESIGN:
      * If the lock entry has an empty/malformed sha256 or empty asset name, the
        script exits with code 2 and downloads nothing. Fill the lock file with the
        official release values first.
      * On hash mismatch the downloaded file is deleted and the script exits 3.
      * Verification happens on the downloaded file BEFORE it is extracted or
        moved into place.

.PARAMETER Platform
    One of: windows-x86_64 (default on Windows), windows-aarch64, macos-universal,
    linux-x86_64.

.PARAMETER DestRoot
    Destination data root. Defaults to <repo>\data. Kernels land in
    <DestRoot>\cores\<version>\.
#>
[CmdletBinding()]
param(
    [string]$Platform = "windows-x86_64",
    [string]$DestRoot = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$lockPath = Join-Path $repoRoot "cores.lock.json"

if (-not (Test-Path -LiteralPath $lockPath)) {
    Write-Error "lock file not found: $lockPath"
    exit 1
}

$lock = Get-Content -LiteralPath $lockPath -Raw | ConvertFrom-Json
$entry = $lock.assets | Where-Object { $_.platform -eq $Platform } | Select-Object -First 1
if ($null -eq $entry) {
    Write-Error "platform '$Platform' is not defined in cores.lock.json"
    exit 1
}

if ([string]::IsNullOrWhiteSpace($entry.asset)) {
    Write-Error ("lock entry for '{0}' has no asset name yet; refusing to download (fail-closed)." -f $Platform)
    exit 2
}

$sha = [string]$entry.sha256
if ($sha -notmatch '^[0-9a-fA-F]{64}$') {
    Write-Error ("lock entry for '{0}' has a missing or malformed sha256; refusing to download (fail-closed)." -f $Platform)
    exit 2
}
$sha = $sha.ToLowerInvariant()

if ([string]::IsNullOrWhiteSpace($DestRoot)) {
    $DestRoot = Join-Path $repoRoot "data"
}

$url = "{0}/{1}/{2}" -f $lock.release_base_url.TrimEnd('/'), $lock.version, $entry.asset
$versionDir = Join-Path (Join-Path $DestRoot "cores") $lock.version
$tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("aether-core-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
$downloadPath = Join-Path $tmpDir $entry.asset

try {
    Write-Host "downloading $url"
    Invoke-WebRequest -Uri $url -OutFile $downloadPath -UseBasicParsing

    $actual = (Get-FileHash -LiteralPath $downloadPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $sha) {
        Write-Error ("SHA-256 mismatch for {0}: expected {1}, got {2}. Download discarded." -f $entry.asset, $sha, $actual)
        exit 3
    }
    Write-Host "sha256 verified: $actual"

    New-Item -ItemType Directory -Path $versionDir -Force | Out-Null

    if ($entry.asset.ToLowerInvariant().EndsWith(".zip")) {
        $extractDir = Join-Path $tmpDir "extract"
        Expand-Archive -LiteralPath $downloadPath -DestinationPath $extractDir -Force
        foreach ($bin in $entry.binaries) {
            $found = Get-ChildItem -LiteralPath $extractDir -Recurse -File -Filter $bin | Select-Object -First 1
            if ($null -eq $found) {
                # Upstream release zips name the executable after the asset
                # (e.g. mihomo-windows-amd64-compatible.exe). If the archive has
                # exactly one .exe, install it under the logical name (mihomo.exe).
                $exes = @(Get-ChildItem -LiteralPath $extractDir -Recurse -File -Filter "*.exe")
                if ($exes.Count -eq 1) {
                    $found = $exes[0]
                    Write-Host ("using {0} from archive as {1}" -f $found.Name, $bin)
                }
            }
            if ($null -eq $found) {
                Write-Error ("expected binary '{0}' not found inside {1}" -f $bin, $entry.asset)
                exit 4
            }
            Copy-Item -LiteralPath $found.FullName -Destination (Join-Path $versionDir $bin) -Force
        }
    } else {
        foreach ($bin in $entry.binaries) {
            Copy-Item -LiteralPath $downloadPath -Destination (Join-Path $versionDir $bin) -Force
        }
    }

    # Record the verified manifest next to the binaries (self-describing data dir).
    $manifest = [ordered]@{
        kernel = $lock.kernel
        version = $lock.version
        platform = $Platform
        asset = $entry.asset
        sha256 = $sha
        fetchedAtUtc = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    }
    $manifest | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $versionDir "manifest.json") -Encoding UTF8

    Write-Host ("installed {0} -> {1}" -f $lock.version, $versionDir)
    exit 0
}
finally {
    if (Test-Path -LiteralPath $tmpDir) { Remove-Item -LiteralPath $tmpDir -Recurse -Force }
}
