#Requires -Version 5.1
<#
.SYNOPSIS
    Fetch the pinned mihomo release for a desktop platform and verify it (fail-closed).

.DESCRIPTION
    Reads cores.lock.json for -Platform and cross-checks scripts/release-resources.lock.json
    (which pins the unpacked mihomo binary SHA-256 and byte size in addition to the
    release archive SHA-256).

    Trust model:
      * Only official MetaCubeX/mihomo GitHub release URLs are accepted
        (https://github.com/MetaCubeX/mihomo/releases/download/...), unless Url is
        overridden to a loopback HTTP endpoint for tests.
      * Local binaries already present on disk are NEVER trusted because they
        exist: an existing core is reused only when release-resources.lock.json
        pins its binary_sha256 and the binary matches it byte-for-byte.
      * Archives are SHA-256 verified BEFORE extraction, extracted only after
        rejecting traversal/symlink entries, and must contain EXACTLY ONE root
        mihomo executable (never 'pick the first .exe found recursively').
      * Extracted binaries are checked for MZ, pinned binary size/SHA-256, and
        -v output matching the locked mihomo version BEFORE touching DestRoot.
      * manifest.json uses the same shape as the in-app kernel updater
        (sha256 = archive sha256) plus binarySha256 and is written without a
        timestamp so repeated runs are deterministic.

    Exit codes:
      0  success
      1  missing/unreadable lock file, undefined platform, or invalid arguments
      2  unpinned/malformed lock entry, missing binary pin (with -RequireBinaryPin),
         or untrusted download URL
      3  SHA-256 / byte-size mismatch (archive or binary pin); target is NOT updated
      4  invalid archive layout, non-MZ binary, or -v version mismatch
      5  network download failure or -Offline when the pinned resource is unavailable

.PARAMETER DestRoot
    Destination data root. Defaults to <repo>\data. Kernels land in
    <DestRoot>\cores\<version>\{mihomo.exe, manifest.json}.
#>
[CmdletBinding()]
param(
    [string]$Platform = "windows-x86_64",
    [string]$DestRoot = "",
    [string]$CacheDir = "",
    [string]$LocalAssetPath = "",
    [string]$Url = "",
    [string]$ResourceLockPath = "",
    [switch]$RequireBinaryPin,
    [switch]$Offline,
    [switch]$Force,
    [ValidateRange(1, 3600)][int]$TimeoutSec = 180,
    [ValidateRange(1, 10)][int]$Retries = 3
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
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

function Assert-OfficialAssetUrl([string]$Value) {
    if ([string]::IsNullOrWhiteSpace($Value)) { Fail 2 'download URL is empty' }
    $uri = $null
    if (-not [uri]::TryCreate($Value, [System.UriKind]::Absolute, [ref]$uri)) {
        Fail 2 "URL is not an absolute URI: '$Value'"
    }
    if ($uri.Scheme -eq 'https' -and $uri.Host -ieq 'github.com' -and
        $uri.AbsolutePath.StartsWith('/MetaCubeX/mihomo/releases/download/', [System.StringComparison]::Ordinal) -and
        [string]::IsNullOrEmpty($uri.UserInfo)) {
        return $uri.AbsoluteUri
    }
    if ($uri.Scheme -eq 'http') {
        $h = $uri.Host.ToLowerInvariant()
        if (($h -eq '127.0.0.1' -or $h -eq 'localhost' -or $h -eq '::1') -and [string]::IsNullOrEmpty($uri.UserInfo)) {
            return $uri.AbsoluteUri
        }
    }
    Fail 2 "Refusing non-official mihomo download URL (expected https://github.com/MetaCubeX/mihomo/releases/download/...): '$Value'"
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

function Assert-Mz([string]$Path, [string]$Label) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { Fail 4 "$Label is missing: $Path" }
    $fs = [System.IO.File]::OpenRead($Path)
    try {
        $b0 = $fs.ReadByte()
        $b1 = $fs.ReadByte()
    } finally {
        $fs.Dispose()
    }
    if ($b0 -ne 0x4D -or $b1 -ne 0x5A) { Fail 4 "$Label is not a PE executable (missing MZ header): $Path" }
}

function Invoke-CheckedVersionProbe([string]$ExePath, [string]$ExpectedVersionTag) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $ExePath
    $psi.Arguments = '-v'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $psi
    try {
        [void]$p.Start()
        $outTask = $p.StandardOutput.ReadToEndAsync()
        $errTask = $p.StandardError.ReadToEndAsync()
        if (-not $p.WaitForExit(20000)) {
            try { $p.Kill() } catch {}
            Fail 4 "mihomo -v timed out: $ExePath"
        }
        $stdout = $outTask.Result
        $stderr = $errTask.Result
        if ($p.ExitCode -ne 0) {
            Fail 4 "mihomo -v failed (exit $($p.ExitCode)) for ${ExePath}: $stderr"
        }
        $combined = ($stdout + [Environment]::NewLine + $stderr).Trim()
        $bareVer = $ExpectedVersionTag.TrimStart('v', 'V')
        if ($combined -notmatch 'Mihomo' -or $combined.IndexOf($bareVer, [System.StringComparison]::OrdinalIgnoreCase) -lt 0) {
            Fail 4 "mihomo -v output does not report expected version ${ExpectedVersionTag}: $combined"
        }
        return $combined
    } finally {
        $p.Dispose()
    }
}

function Expand-VerifiedCoreZip([string]$ZipPath, [string]$ExtractDir) {
    # Load System.IO.Compression BEFORE FileSystem so ZipArchiveMode resolves on PS5.1/.NET 4.7.
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        if ($zip.Entries.Count -eq 0 -or $zip.Entries.Count -gt 16) {
            Fail 4 "archive entry count implausible ($($zip.Entries.Count)): $ZipPath"
        }
        $totalBytes = 0L
        $exeEntries = New-Object System.Collections.Generic.List[string]
        foreach ($entry in $zip.Entries) {
            $n = $entry.FullName
            if ([string]::IsNullOrWhiteSpace($n) -or $n.StartsWith('/') -or $n.StartsWith('\') -or
                $n.Contains(':') -or $n.Contains([char]0)) {
                Fail 4 "unsafe archive entry path: '$n'"
            }
            $segments = $n.Replace('\', '/').Split('/')
            foreach ($seg in $segments) {
                if ($seg -eq '..') { Fail 4 "archive entry contains path traversal: '$n'" }
            }
            # Unix symlink mode (S_IFLNK = 0xA000) in high 16 bits of ExternalAttributes.
            $mode = ([int64]$entry.ExternalAttributes -band 0xFFFFFFFFL) -shr 16
            if (($mode -band 0xF000) -eq 0xA000) { Fail 4 "archive contains symlink entry: '$n'" }
            $totalBytes += [long]$entry.Length
            if ($totalBytes -gt 1073741824) { Fail 4 'archive uncompressed size exceeds 1 GiB limit' }
            $isDir = $n.EndsWith('/') -or $n.EndsWith('\')
            if (-not $isDir -and $n.EndsWith('.exe', [System.StringComparison]::OrdinalIgnoreCase)) {
                [void]$exeEntries.Add($n.Replace('\', '/'))
            }
        }
        if ($exeEntries.Count -ne 1) {
            Fail 4 "archive must contain exactly one .exe at its root; found $($exeEntries.Count): $($exeEntries -join ', ')"
        }
        $exeName = $exeEntries[0]
        if ($exeName.Contains('/')) {
            Fail 4 "kernel executable must be at the zip root, got nested path '$exeName'"
        }
        if ($exeName -ine 'mihomo.exe' -and $exeName -notmatch '^mihomo-[A-Za-z0-9._-]+\.exe$') {
            Fail 4 "archive root .exe is not a mihomo binary name: '$exeName'"
        }
    } finally {
        $zip.Dispose()
    }

    # Extract ONLY the verified root mihomo entry manually via ZipArchive (no Expand-Archive quirks).
    New-Item -ItemType Directory -Force -Path $ExtractDir | Out-Null
    $zip2 = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        $matchingEntries = @($zip2.Entries | Where-Object { -not $_.FullName.EndsWith('/') -and -not $_.FullName.EndsWith('\') -and $_.FullName.Replace('\', '/') -ceq $exeName })
        if ($matchingEntries.Count -ne 1) { Fail 4 "expected exactly one verified '$exeName' entry, got $($matchingEntries.Count)" }
        $entryToExtract = $matchingEntries[0]
        $outExe = Join-Path $ExtractDir 'mihomo.exe'
        $inStream = $entryToExtract.Open()
        try {
            $outStream = [System.IO.File]::Open($outExe, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
            try { $inStream.CopyTo($outStream) } finally { $outStream.Dispose() }
        } finally { $inStream.Dispose() }
    } finally {
        $zip2.Dispose()
    }
    $extracted = @(Get-ChildItem -LiteralPath $ExtractDir -File -Filter '*.exe')
    if ($extracted.Count -ne 1) { Fail 4 "expected exactly one root .exe after extraction, got $($extracted.Count)" }
    return $extracted[0].FullName
}

try {
    $repoRoot = Split-Path -Parent $PSScriptRoot
    $coresLockPath = Join-Path $repoRoot 'cores.lock.json'
    if ([string]::IsNullOrWhiteSpace($ResourceLockPath)) {
        $ResourceLockPath = Join-Path $repoRoot 'scripts\release-resources.lock.json'
    }
    if ([string]::IsNullOrWhiteSpace($DestRoot)) { $DestRoot = Join-Path $repoRoot 'data' }

    if ($Platform -notmatch '^[a-z0-9][a-z0-9_-]*$') { Fail 1 "invalid platform name: '$Platform'" }
    if (-not (Test-Path -LiteralPath $coresLockPath -PathType Leaf)) { Fail 1 "lock file not found: $coresLockPath" }
    try {
        $lock = [System.IO.File]::ReadAllText($coresLockPath) | ConvertFrom-Json
    } catch {
        Fail 1 "cores.lock.json is not valid JSON: $($_.Exception.Message)"
    }

    $matching = @(@(Get-Prop $lock 'assets') | Where-Object { [string](Get-Prop $_ 'platform') -ceq $Platform })
    if ($matching.Count -ne 1) {
        Fail 1 "platform '$Platform' must appear exactly once in cores.lock.json (found $($matching.Count))"
    }
    $entry = $matching[0]

    $version = [string](Get-Prop $lock 'version')
    if ($version -notmatch '^v\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?$') {
        Fail 2 "invalid or unpinned mihomo version in cores.lock.json: '$version'"
    }

    $asset = [string](Get-Prop $entry 'asset')
    if ([string]::IsNullOrWhiteSpace($asset) -or $asset.Contains('/') -or $asset.Contains('\') -or
        $asset.Contains('..') -or -not $asset.EndsWith('.zip', [System.StringComparison]::OrdinalIgnoreCase)) {
        Fail 2 "lock entry for '$Platform' has invalid/empty zip asset name: '$asset'"
    }

    $archiveSha = [string](Get-Prop $entry 'sha256')
    if ($archiveSha -notmatch '^[0-9a-fA-F]{64}$') {
        Fail 2 "lock entry for '$Platform' has a missing or malformed sha256; refusing to download (fail-closed)"
    }
    $archiveSha = $archiveSha.ToLowerInvariant()

    $baseUrl = [string](Get-Prop $lock 'release_base_url')
    if ([string]::IsNullOrWhiteSpace($baseUrl)) {
        $baseUrl = 'https://github.com/MetaCubeX/mihomo/releases/download'
    }
    $baseUri = $null
    if (-not [uri]::TryCreate($baseUrl, [System.UriKind]::Absolute, [ref]$baseUri) -or
        $baseUri.Scheme -ne 'https' -or $baseUri.Host -ine 'github.com' -or
        $baseUri.AbsolutePath.TrimEnd('/') -ine '/MetaCubeX/mihomo/releases/download') {
        Fail 2 "release_base_url in cores.lock.json must be https://github.com/MetaCubeX/mihomo/releases/download (got '$baseUrl')"
    }

    # Cross-check the release resource pin (unpacked binary sha256/size) for Windows releases.
    $binaryShaPin = $null
    $binarySizePin = $null
    if (Test-Path -LiteralPath $ResourceLockPath -PathType Leaf) {
        try {
            $resLock = [System.IO.File]::ReadAllText($ResourceLockPath) | ConvertFrom-Json
        } catch {
            Fail 2 "resource lock file is not valid JSON: $($_.Exception.Message)"
        }
        $corePin = Get-Prop $resLock 'core'
        if ($null -ne $corePin) {
            $pinPlatform = [string](Get-Prop $corePin 'platform')
            $pinAsset = [string](Get-Prop $corePin 'asset')
            $pinArchiveSha = [string](Get-Prop $corePin 'archive_sha256')
            if ($pinPlatform -ceq $Platform) {
                if ($pinAsset -and $pinAsset -cne $asset) {
                    Fail 2 "release-resources.lock.json core.asset ('$pinAsset') does not match cores.lock.json asset ('$asset')"
                }
                if ($pinArchiveSha -and ($pinArchiveSha -notmatch '^[0-9a-fA-F]{64}$' -or $pinArchiveSha.ToLowerInvariant() -ne $archiveSha)) {
                    Fail 2 "release-resources.lock.json core.archive_sha256 does not match cores.lock.json sha256"
                }
            }
            if ($pinPlatform -ceq $Platform) {
                $pSha = [string](Get-Prop $corePin 'binary_sha256')
                $pSize = 0L
                $rawSize = Get-Prop $corePin 'binary_size'
                if ($pSha -notmatch '^[0-9a-fA-F]{64}$' -or $null -eq $rawSize -or
                    -not [long]::TryParse([string]$rawSize, [ref]$pSize) -or $pSize -lt 1048576 -or $pSize -gt 536870912) {
                    Fail 2 "release-resources.lock.json core binary pin is malformed for '$Platform'"
                }
                $binaryShaPin = $pSha.ToLowerInvariant()
                $binarySizePin = $pSize
            }
        }
    } elseif ($RequireBinaryPin) {
        Fail 2 "resource lock file required for -RequireBinaryPin was not found: $ResourceLockPath"
    }
    if ($RequireBinaryPin -and [string]::IsNullOrWhiteSpace($binaryShaPin)) {
        Fail 2 "missing unpacked binary_sha256 pin for '$Platform' in $ResourceLockPath; refusing (fail-closed)"
    }

    $downloadUrl = if ($Url -ne '') {
        Assert-OfficialAssetUrl $Url
    } else {
        Assert-OfficialAssetUrl ("{0}/{1}/{2}" -f $baseUrl.TrimEnd('/'), $version, $asset)
    }

    $coresRoot = Join-Path $DestRoot 'cores'
    $versionDir = Join-Path $coresRoot $version
    $destExe = Join-Path $versionDir 'mihomo.exe'
    $destManifest = Join-Path $versionDir 'manifest.json'

    New-Item -ItemType Directory -Force -Path $coresRoot | Out-Null
    if ($CacheDir -ne '') { New-Item -ItemType Directory -Force -Path $CacheDir | Out-Null }

    # Fast path: reuse an existing installed core ONLY when its unpacked bytes
    # match the binary pin. Never trust a local binary merely because it exists.
    if (-not $Force -and $LocalAssetPath -eq '' -and -not [string]::IsNullOrWhiteSpace($binaryShaPin)) {
        if (Test-Path -LiteralPath $destExe -PathType Leaf) {
            $existingItem = Get-Item -LiteralPath $destExe
            $existingHash = Get-Sha256Lower $destExe
            if (($null -eq $binarySizePin -or $existingItem.Length -eq $binarySizePin) -and $existingHash -eq $binaryShaPin) {
                Assert-Mz $destExe 'existing mihomo.exe'
                [void](Invoke-CheckedVersionProbe $destExe $version)
                $manifestObj = [ordered]@{
                    kernel       = 'mihomo'
                    version      = $version
                    platform     = $Platform
                    asset        = $asset
                    sha256       = $archiveSha
                    binarySha256 = $binaryShaPin
                    source       = "https://github.com/MetaCubeX/mihomo/releases/tag/$version"
                }
                $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
                [System.IO.File]::WriteAllText($destManifest, ($manifestObj | ConvertTo-Json -Depth 4), $utf8NoBom)
                Write-Host "Reusing verified pinned mihomo core $version in $versionDir"
                exit 0
            }
            Write-Warning "Existing $destExe does not match the binary pin; replacing from verified archive."
        }
    }

    $tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ('aether-core-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null

    $archiveLocal = $null
    if ($LocalAssetPath -ne '') {
        if (-not (Test-Path -LiteralPath $LocalAssetPath -PathType Leaf)) {
            Fail 1 "LocalAssetPath does not exist: $LocalAssetPath"
        }
        $archiveLocal = Join-Path $tmpDir $asset
        Copy-Item -LiteralPath $LocalAssetPath -Destination $archiveLocal -Force
        $actualSha = Get-Sha256Lower $archiveLocal
        if ($actualSha -ne $archiveSha) {
            Fail 3 "LocalAssetPath SHA-256 mismatch for ${asset}: expected $archiveSha, got $actualSha (target untouched)"
        }
    } else {
        $cacheFile = if ($CacheDir -ne '') { Join-Path $CacheDir $asset } else { '' }
        if (-not $Force -and $cacheFile -ne '' -and (Test-Path -LiteralPath $cacheFile -PathType Leaf)) {
            $cacheSha = Get-Sha256Lower $cacheFile
            if ($cacheSha -eq $archiveSha) {
                $archiveLocal = Join-Path $tmpDir $asset
                Copy-Item -LiteralPath $cacheFile -Destination $archiveLocal -Force
                Write-Host "Using verified cached archive $cacheFile"
            } else {
                Write-Warning "Ignoring corrupt cached archive $cacheFile"
            }
        }

        if ($null -eq $archiveLocal) {
            if ($Offline) {
                Fail 5 "offline mode: verified archive '$asset' is not in cache and cannot be downloaded"
            }
            $archiveLocal = Join-Path $tmpDir $asset
            $downloadedOk = $false
            $lastErr = 'download failed'
            $lastWasHashMismatch = $false
            for ($attempt = 1; $attempt -le $Retries; $attempt++) {
                if (Test-Path -LiteralPath $archiveLocal -PathType Leaf) {
                    Remove-Item -LiteralPath $archiveLocal -Force -ErrorAction SilentlyContinue
                }
                Write-Host "downloading $downloadUrl (attempt $attempt/$Retries)"
                try {
                    Invoke-WebRequest -Uri $downloadUrl -OutFile $archiveLocal -UseBasicParsing -TimeoutSec $TimeoutSec -MaximumRedirection 5 | Out-Null
                } catch {
                    $lastErr = $_.Exception.Message
                    $lastWasHashMismatch = $false
                    if ($attempt -lt $Retries) { Start-Sleep -Seconds $attempt }
                    continue
                }
                $actualSha = Get-Sha256Lower $archiveLocal
                if ($actualSha -ne $archiveSha) {
                    Remove-Item -LiteralPath $archiveLocal -Force -ErrorAction SilentlyContinue
                    $lastWasHashMismatch = $true
                    $lastErr = "SHA-256 mismatch: expected $archiveSha, got $actualSha. Download discarded."
                    if ($attempt -lt $Retries) { Start-Sleep -Seconds $attempt }
                    continue
                }
                $lastWasHashMismatch = $false
                $downloadedOk = $true
                break
            }
            if (-not $downloadedOk) {
                if ($lastWasHashMismatch) { Fail 3 "SHA-256 verification failed for ${asset}: $lastErr" }
                Fail 5 "download failed from $downloadUrl after $Retries attempt(s): $lastErr"
            }
            Write-Host "archive sha256 verified: $archiveSha"
            if ($cacheFile -ne '') {
                $tmpCache = "$cacheFile.tmp.$([Guid]::NewGuid().ToString('N'))"
                Copy-Item -LiteralPath $archiveLocal -Destination $tmpCache -Force
                Move-Item -LiteralPath $tmpCache -Destination $cacheFile -Force
            }
        }
    }

    # Verify unpacked binary before touching $versionDir.
    $extractDir = Join-Path $tmpDir 'extract'
    $extractedExe = Expand-VerifiedCoreZip $archiveLocal $extractDir
    Assert-Mz $extractedExe 'extracted mihomo executable'

    $exeItem = Get-Item -LiteralPath $extractedExe
    $exeSha = Get-Sha256Lower $extractedExe
    if (-not [string]::IsNullOrWhiteSpace($binaryShaPin)) {
        if ($exeSha -ne $binaryShaPin -or ($null -ne $binarySizePin -and $exeItem.Length -ne $binarySizePin)) {
            Fail 3 "extracted binary SHA-256/size pin mismatch: expected size=$binarySizePin sha256=$binaryShaPin, got size=$($exeItem.Length) sha256=$exeSha"
        }
    }
    $verText = Invoke-CheckedVersionProbe $extractedExe $version
    Write-Host "verified kernel binary: $verText"

    # Stage sibling directory inside cores/ and swap into place (only this version dir).
    $stagingDir = Join-Path $coresRoot ('.staging-' + $version + '-' + [Guid]::NewGuid().ToString('N'))
    $backupDir = Join-Path $coresRoot ('.backup-' + $version + '-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $stagingDir -Force | Out-Null
    try {
        Copy-Item -LiteralPath $extractedExe -Destination (Join-Path $stagingDir 'mihomo.exe') -Force
        $manifestObj = [ordered]@{
            kernel       = 'mihomo'
            version      = $version
            platform     = $Platform
            asset        = $asset
            sha256       = $archiveSha
            binarySha256 = $exeSha
            source       = "https://github.com/MetaCubeX/mihomo/releases/tag/$version"
        }
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText(
            (Join-Path $stagingDir 'manifest.json'),
            ($manifestObj | ConvertTo-Json -Depth 4),
            $utf8NoBom
        )

        $hadOld = Test-Path -LiteralPath $versionDir -PathType Container
        if ($hadOld) {
            Move-Item -LiteralPath $versionDir -Destination $backupDir -Force
        }
        try {
            Move-Item -LiteralPath $stagingDir -Destination $versionDir -Force
        } catch {
            if ($hadOld -and (Test-Path -LiteralPath $backupDir -PathType Container) -and -not (Test-Path -LiteralPath $versionDir)) {
                Move-Item -LiteralPath $backupDir -Destination $versionDir -Force
            }
            throw
        }
        if ($hadOld -and (Test-Path -LiteralPath $backupDir -PathType Container)) {
            Remove-Item -LiteralPath $backupDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    } finally {
        if (Test-Path -LiteralPath $stagingDir -PathType Container) {
            Remove-Item -LiteralPath $stagingDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

    # Final post-install check of exactly what will be packaged.
    Assert-Mz $destExe 'installed mihomo.exe'
    $installedSha = Get-Sha256Lower $destExe
    if (-not [string]::IsNullOrWhiteSpace($binaryShaPin) -and $installedSha -ne $binaryShaPin) {
        Fail 3 "installed mihomo.exe hash does not match binary pin after install"
    }
    Write-Host "Installed verified mihomo $version ($Platform) -> $versionDir"
    exit 0
} catch {
    [Console]::Error.WriteLine("fetch-core.ps1 failed (exit $script:FailCode): $($_.Exception.Message)")
    exit $script:FailCode
} finally {
    if ($null -ne $tmpDir -and (Test-Path -LiteralPath $tmpDir -PathType Container)) {
        Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
