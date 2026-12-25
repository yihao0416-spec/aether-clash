<#
.SYNOPSIS
    Fetch the pinned mihomo GeoIP / GeoSite databases and verify size + SHA-256.

.DESCRIPTION
    Reads the geo section of scripts/release-resources.lock.json and prepares
    exactly five databases in DestDir:
      geoip.metadb, geoip.dat, geosite.dat, Country.mmdb, ASN.mmdb.

    Upstream is fixed to MetaCubeX/meta-rules-dat at the immutable 40-character
    commit recorded in the lock file (never a moving branch or 'latest' tag):
      https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/<commit>/<source>

    FAIL-CLOSED BY DESIGN:
      * Lock entries must name all five canonical files exactly once, with a
        valid 40-hex commit, 64-hex sha256, and expected byte size.
      * Existing destination files and cache entries are ONLY reused after
        passing size + SHA-256 + format checks. They are never trusted merely
        because a file of the same name exists in another local folder.
      * Downloads and local source files are verified in a temporary directory
        BEFORE replacing anything in DestDir. Corrupt downloads are discarded.
      * Never copies databases from other VPN clients or user profile folders.

.PARAMETER DestDir
    Directory receiving the five databases. Defaults to <repo>\data.

.PARAMETER CacheDir
    Optional directory for verified cached copies (keyed by commit + sha256 by
    verification on read). Only used when its contents pass verification.

.PARAMETER BaseUrl
    Optional URL override (HTTPS, or HTTP on loopback for local tests). Defaults
    to the commit-pinned raw.githubusercontent.com URL for MetaCubeX/meta-rules-dat.

.PARAMETER LocalSourceDir
    Optional directory of local source files for offline/air-gapped builds and
    tests. Looks ONLY for each entry's <source> or <name> directly inside this
    directory and verifies every file. Never falls back to network if specified.

.PARAMETER Offline
    Never access the network. Fails if a required file cannot be supplied from
    a verified DestDir file, verified CacheDir file, or LocalSourceDir.

.EXITCODES
    0 success; 1 invalid arguments / missing lock / missing LocalSourceDir;
    2 malformed or unpinned lock entry / untrusted source URL;
    3 SHA-256, size, or format verification failure; 5 download/offline failure.
#>
[CmdletBinding()]
param(
    [string]$DestDir = "",
    [string]$CacheDir = "",
    [string]$BaseUrl = "",
    [string]$LocalSourceDir = "",
    [string]$LockPath = "",
    [switch]$Force,
    [switch]$Offline,
    [ValidateRange(1, 3600)][int]$TimeoutSec = 120,
    [ValidateRange(1, 10)][int]$Retries = 3
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12 } catch {}

$script:FailCode = 1
$tmpDir = $null

function Fail([int]$Code, [string]$Message) {
    $script:FailCode = $Code
    throw $Message
}

function Get-Prop {
    param($Obj, [string]$Name)
    if ($null -eq $Obj) { return $null }
    if ($Obj -is [System.Collections.IDictionary]) {
        if ($Obj.Contains($Name)) { return $Obj[$Name] }
        return $null
    }
    $p = $Obj.PSObject.Properties[$Name]
    if ($null -eq $p) { return $null }
    return $p.Value
}

function Assert-HttpBaseUrl([string]$Value) {
    $uri = $null
    if (-not [uri]::TryCreate($Value, [System.UriKind]::Absolute, [ref]$uri)) {
        Fail 2 "BaseUrl is not an absolute URI: '$Value'"
    }
    if ($uri.Scheme -eq 'https') { return $Value.TrimEnd('/') }
    $h = $uri.Host.ToLowerInvariant()
    if ($uri.Scheme -eq 'http' -and ($h -eq '127.0.0.1' -or $h -eq 'localhost' -or $h -eq '::1')) {
        return $Value.TrimEnd('/')
    }
    Fail 2 "Refusing non-HTTPS BaseUrl (only loopback HTTP allowed for tests): '$Value'"
}

function Get-Sha256Lower([string]$Path) {
    $fs = [System.IO.File]::OpenRead($Path)
    try {
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try { return ([BitConverter]::ToString($sha.ComputeHash($fs))).Replace('-', '').ToLowerInvariant() }
        finally { $sha.Dispose() }
    } finally {
        $fs.Dispose()
    }
}

function Get-GeoMismatchReason([string]$Path, [string]$Name, [long]$ExpectedSize, [string]$ExpectedSha) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return 'file does not exist' }
    $item = Get-Item -LiteralPath $Path
    if ($item.Length -ne $ExpectedSize) {
        return "size mismatch: expected $ExpectedSize bytes, got $($item.Length)"
    }
    $hash = Get-Sha256Lower $Path
    if ($hash -ne $ExpectedSha) {
        return "SHA-256 mismatch: expected $ExpectedSha, got $hash"
    }
    if ($Name.EndsWith('.mmdb') -or $Name.EndsWith('.metadb')) {
        $stream = [System.IO.File]::OpenRead($Path)
        try {
            $tailLen = [int][Math]::Min(131072L, $stream.Length)
            [void]$stream.Seek(-$tailLen, [System.IO.SeekOrigin]::End)
            $buf = New-Object byte[] $tailLen
            $read = 0
            while ($read -lt $tailLen) {
                $n = $stream.Read($buf, $read, $tailLen - $read)
                if ($n -le 0) { break }
                $read += $n
            }
        } finally {
            $stream.Dispose()
        }
        $tailText = [System.Text.Encoding]::ASCII.GetString($buf, 0, $read)
        if (-not $tailText.Contains('MaxMind.com')) {
            return 'invalid MMDB/metadb format: MaxMind metadata marker not found'
        }
    } elseif ($Name.EndsWith('.dat')) {
        $fs = [System.IO.File]::OpenRead($Path)
        try { $b0 = $fs.ReadByte() } finally { $fs.Dispose() }
        if ($b0 -ne 0x0A) { return 'unexpected .dat protobuf header byte' }
    }
    return $null
}

function Install-VerifiedFile([string]$SourcePath, [string]$DestinationPath) {
    $parent = Split-Path -Parent $DestinationPath
    if (-not (Test-Path -LiteralPath $parent -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }
    $tmpDest = Join-Path $parent ('.install-' + [Guid]::NewGuid().ToString('N') + '.tmp')
    try {
        Copy-Item -LiteralPath $SourcePath -Destination $tmpDest -Force
        Move-Item -LiteralPath $tmpDest -Destination $DestinationPath -Force
    } finally {
        if (Test-Path -LiteralPath $tmpDest -PathType Leaf) {
            Remove-Item -LiteralPath $tmpDest -Force -ErrorAction SilentlyContinue
        }
    }
}

try {
    $repoRoot = Split-Path -Parent $PSScriptRoot
    if ([string]::IsNullOrWhiteSpace($LockPath)) {
        $LockPath = Join-Path $repoRoot 'scripts\release-resources.lock.json'
    }
    if ([string]::IsNullOrWhiteSpace($DestDir)) {
        $DestDir = Join-Path $repoRoot 'data'
    }
    if (-not (Test-Path -LiteralPath $LockPath -PathType Leaf)) {
        Fail 1 "resource lock file not found: $LockPath"
    }
    try {
        $lock = [System.IO.File]::ReadAllText($LockPath) | ConvertFrom-Json
    } catch {
        Fail 2 "resource lock file is not valid JSON: $($_.Exception.Message)"
    }

    $geo = Get-Prop $lock 'geo'
    if ($null -eq $geo) { Fail 2 'resource lock has no geo section' }

    $repository = [string](Get-Prop $geo 'repository')
    if ($repository -cne 'MetaCubeX/meta-rules-dat') {
        Fail 2 "geo.repository must be 'MetaCubeX/meta-rules-dat' (got '$repository')"
    }
    $commit = [string](Get-Prop $geo 'commit')
    if ($commit -notmatch '^[0-9a-fA-F]{40}$') {
        Fail 2 "geo.commit must be a full 40-character git commit SHA (got '$commit')"
    }
    $commit = $commit.ToLowerInvariant()

    $expectedNames = @('geoip.metadb', 'geoip.dat', 'geosite.dat', 'Country.mmdb', 'ASN.mmdb')
    $rawFiles = @(Get-Prop $geo 'files')
    if ($null -eq (Get-Prop $geo 'files') -or $rawFiles.Count -ne $expectedNames.Count) {
        Fail 2 "geo.files must contain exactly $($expectedNames.Count) entries"
    }

    $byName = @{}
    foreach ($f in $rawFiles) {
        $name = [string](Get-Prop $f 'name')
        $source = [string](Get-Prop $f 'source')
        $sha = [string](Get-Prop $f 'sha256')
        $sizeProp = Get-Prop $f 'size'
        if ($expectedNames -cnotcontains $name) {
            Fail 2 "unexpected or mis-cased geo file name in lock: '$name'"
        }
        if ($byName.ContainsKey($name)) {
            Fail 2 "duplicate geo file entry in lock: '$name'"
        }
        if ($source -notmatch '^[A-Za-z0-9._-]+$' -or $source -eq '.' -or $source -eq '..') {
            Fail 2 "invalid upstream source filename for '$name': '$source'"
        }
        if ($sha -notmatch '^[0-9a-fA-F]{64}$') {
            Fail 2 "missing or malformed sha256 for '$name'; refusing (fail-closed)"
        }
        $size = 0L
        if ($null -eq $sizeProp -or -not [long]::TryParse([string]$sizeProp, [ref]$size) -or $size -lt 1048576 -or $size -gt 536870912) {
            Fail 2 "missing or implausible size for '$name'; refusing (fail-closed)"
        }
        $byName[$name] = [pscustomobject]@{
            name   = $name
            source = $source
            sha256 = $sha.ToLowerInvariant()
            size   = $size
        }
    }

    if ($BaseUrl -eq '') {
        $BaseUrl = "https://raw.githubusercontent.com/$repository/$commit"
    }
    $BaseUrl = Assert-HttpBaseUrl $BaseUrl

    if ($LocalSourceDir -ne '' -and -not (Test-Path -LiteralPath $LocalSourceDir -PathType Container)) {
        Fail 1 "LocalSourceDir does not exist: $LocalSourceDir"
    }

    New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
    if ($CacheDir -ne '') { New-Item -ItemType Directory -Force -Path $CacheDir | Out-Null }

    $tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ('aether-geo-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null

    # When LocalSourceDir is supplied, verify ALL five source files BEFORE writing
    # anything into DestDir so a corrupt/missing source never half-updates DestDir.
    if ($LocalSourceDir -ne '') {
        foreach ($name in $expectedNames) {
            $entry = $byName[$name]
            $localPath = Join-Path $LocalSourceDir $entry.source
            if (-not (Test-Path -LiteralPath $localPath -PathType Leaf)) {
                $altPath = Join-Path $LocalSourceDir $entry.name
                if (Test-Path -LiteralPath $altPath -PathType Leaf) { $localPath = $altPath }
            }
            $preReason = Get-GeoMismatchReason $localPath $name $entry.size $entry.sha256
            if ($null -ne $preReason) {
                Fail 3 "LocalSourceDir '$name' failed verification (nothing written to DestDir): $preReason"
            }
        }
    }

    foreach ($name in $expectedNames) {
        $entry = $byName[$name]
        $dst = Join-Path $DestDir $name
        $cacheFile = if ($CacheDir -ne '') { Join-Path $CacheDir $name } else { '' }

        if ($LocalSourceDir -ne '') {
            $localPath = Join-Path $LocalSourceDir $entry.source
            if (-not (Test-Path -LiteralPath $localPath -PathType Leaf)) {
                $altPath = Join-Path $LocalSourceDir $entry.name
                if (Test-Path -LiteralPath $altPath -PathType Leaf) { $localPath = $altPath }
            }
            $reason = Get-GeoMismatchReason $localPath $name $entry.size $entry.sha256
            if ($null -ne $reason) {
                Fail 3 "LocalSourceDir '$name' failed verification: $reason"
            }
            Install-VerifiedFile $localPath $dst
            if ($cacheFile -ne '') { Install-VerifiedFile $localPath $cacheFile }
            Write-Host "Verified $name from LocalSourceDir"
            continue
        }

        if (-not $Force) {
            $reason = Get-GeoMismatchReason $dst $name $entry.size $entry.sha256
            if ($null -eq $reason) {
                Write-Host "Reusing verified $name in $DestDir"
                continue
            }
            if (Test-Path -LiteralPath $dst -PathType Leaf) {
                Write-Warning "Existing $dst is invalid ($reason); will replace with verified copy."
            }
            if ($cacheFile -ne '') {
                $cacheReason = Get-GeoMismatchReason $cacheFile $name $entry.size $entry.sha256
                if ($null -eq $cacheReason) {
                    Install-VerifiedFile $cacheFile $dst
                    $dstReason = Get-GeoMismatchReason $dst $name $entry.size $entry.sha256
                    if ($null -ne $dstReason) { Fail 3 "cached copy for $name did not verify after install: $dstReason" }
                    Write-Host "Installed $name from verified cache"
                    continue
                }
            }
        }

        if ($Offline) {
            Fail 5 "offline mode: $name is missing or corrupt in '$DestDir' and no verified cache is available"
        }

        $url = "{0}/{1}" -f $BaseUrl, $entry.source
        $downloaded = $false
        $lastReason = 'download failed'
        $lastWasMismatch = $false
        for ($attempt = 1; $attempt -le $Retries; $attempt++) {
            $dlPath = Join-Path $tmpDir ("{0}.{1}.download" -f $name, $attempt)
            Write-Host "downloading $url (attempt $attempt/$Retries)"
            try {
                Invoke-WebRequest -Uri $url -OutFile $dlPath -UseBasicParsing -TimeoutSec $TimeoutSec -MaximumRedirection 5 | Out-Null
            } catch {
                $lastReason = $_.Exception.Message
                $lastWasMismatch = $false
                if (Test-Path -LiteralPath $dlPath -PathType Leaf) {
                    Remove-Item -LiteralPath $dlPath -Force -ErrorAction SilentlyContinue
                }
                if ($attempt -lt $Retries) { Start-Sleep -Seconds $attempt }
                continue
            }

            $mismatch = Get-GeoMismatchReason $dlPath $name $entry.size $entry.sha256
            if ($null -ne $mismatch) {
                Remove-Item -LiteralPath $dlPath -Force -ErrorAction SilentlyContinue
                $lastReason = $mismatch
                $lastWasMismatch = $true
                if ($attempt -lt $Retries) { Start-Sleep -Seconds $attempt }
                continue
            }

            Install-VerifiedFile $dlPath $dst
            if ($cacheFile -ne '') { Install-VerifiedFile $dlPath $cacheFile }
            $dstReason = Get-GeoMismatchReason $dst $name $entry.size $entry.sha256
            if ($null -ne $dstReason) {
                Fail 3 "installed $name failed verification: $dstReason"
            }
            $downloaded = $true
            break
        }

        if (-not $downloaded) {
            if ($lastWasMismatch) { Fail 3 "$name download failed verification: $lastReason" }
            Fail 5 "$name download failed from $url after $Retries attempt(s): $lastReason"
        }
    }

    $summary = @()
    foreach ($name in $expectedNames) {
        $entry = $byName[$name]
        $dst = Join-Path $DestDir $name
        $reason = Get-GeoMismatchReason $dst $name $entry.size $entry.sha256
        if ($null -ne $reason) { Fail 3 "final verification failed for ${dst}: $reason" }
        $summary += [pscustomobject]@{
            Name   = $name
            Length = $entry.size
            SHA256 = $entry.sha256
        }
    }
    $summary | Format-Table -AutoSize | Out-Host
    exit 0
} catch {
    [Console]::Error.WriteLine("fetch-geo.ps1 failed (exit $script:FailCode): $($_.Exception.Message)")
    exit $script:FailCode
} finally {
    if ($null -ne $tmpDir -and (Test-Path -LiteralPath $tmpDir -PathType Container)) {
        Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
