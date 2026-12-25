#Requires -Version 5.1
<#
.SYNOPSIS
    Build frontend + Windows release binaries (static CRT, embedded dist assets)
    and update publish\ (plus publish\data\cores and the five Geo databases).

.DESCRIPTION
    - Builds apps/desktop with pnpm (--frozen-lockfile) when available; falls back
      to npm ci (when package-lock.json exists) or npm install locally.
    - Builds release executables through scripts/build-windows-release.ps1 with
      -C target-feature=+crt-static and verifies neither exe imports
      VCRUNTIME*/MSVCP* DLLs.
    - Fetches the pinned mihomo core and the five pinned MetaCubeX/meta-rules-dat
      Geo databases via fetch-core.ps1 and fetch-geo.ps1. NEVER searches or copies
      files from other VPN clients' profile folders (%APPDATA%\...).
    - Updates LICENSE and THIRD-PARTY-NOTICES.md unconditionally.
    - NEVER deletes or overwrites user data in publish\data (profiles, prefs,
      traffic stats, aether-service.owner, runtime files, or other core versions).
#>
[CmdletBinding()]
param(
    [string]$DestDir = "",
    [string]$CacheDir = "",
    [string]$LocalCoreAssetPath = "",
    [string]$GeoSourceDir = "",
    [switch]$Offline
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$desktopDir = Join-Path $repoRoot 'apps\desktop'
if ([string]::IsNullOrWhiteSpace($DestDir)) { $DestDir = Join-Path $repoRoot 'publish' }
if ([string]::IsNullOrWhiteSpace($CacheDir)) { $CacheDir = Join-Path $repoRoot 'target\release-cache' }

$psExe = (Get-Process -Id $PID).Path
if ([string]::IsNullOrWhiteSpace($psExe) -or ([IO.Path]::GetFileNameWithoutExtension($psExe) -notmatch '^(powershell|pwsh)$')) {
    $psExe = 'powershell.exe'
}

function Invoke-ChildScript([string]$ScriptPath, [string[]]$Arguments, [string]$Label) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $psExe
    $argList = New-Object System.Collections.Generic.List[string]
    foreach ($a in (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $ScriptPath) + $Arguments)) {
        if ($null -eq $a) { $argList.Add('""'); continue }
        $sa = [string]$a
        if ($sa -match '[\s"]') {
            $esc = [regex]::Replace($sa, '(\\*)"', '$1$1\"')
            $esc = [regex]::Replace($esc, '(\\+)$', '$1$1')
            $argList.Add([string]::Concat([char]34, $esc, [char]34))
        } else {
            $argList.Add($sa)
        }
    }
    $psi.Arguments = ($argList -join ' ')
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    # Avoid leaking PowerShell 7 module paths into Windows PowerShell 5.1 children
    # (otherwise autoloading Microsoft.PowerShell.Security can bind to the PS7 assembly and fail).
    if ([IO.Path]::GetFileNameWithoutExtension($psi.FileName) -ieq 'powershell') {
        $cleanModPath = @($psi.EnvironmentVariables['PSModulePath'].Split(';') | Where-Object {
            -not [string]::IsNullOrWhiteSpace($_) -and $_ -notlike '*\PowerShell\*'
        })
        if ($cleanModPath.Count -gt 0) { $psi.EnvironmentVariables['PSModulePath'] = ($cleanModPath -join ';') }
    }
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $psi
    try {
        [void]$p.Start()
        $outTask = $p.StandardOutput.ReadToEndAsync()
        $errTask = $p.StandardError.ReadToEndAsync()
        if (-not $p.WaitForExit(1800000)) {
            try { $p.Kill() } catch {}
            throw "$Label timed out after 1800s"
        }
        $exitCode = $p.ExitCode
        $stdOut = $outTask.Result
        $stdErr = $errTask.Result
    } finally {
        $p.Dispose()
    }
    if (-not [string]::IsNullOrEmpty($stdOut)) { Write-Host $stdOut.TrimEnd() }
    if ($exitCode -ne 0) {
        if (-not [string]::IsNullOrEmpty($stdErr)) { [Console]::Error.WriteLine($stdErr.TrimEnd()) }
        throw "$Label failed with exit code $exitCode"
    }
    if (-not [string]::IsNullOrWhiteSpace($stdErr)) { Write-Host $stdErr.TrimEnd() }
}

function Invoke-NativeQuiet([string]$Exe, [string[]]$ArgsList) {
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $Exe @ArgsList 2>&1 | ForEach-Object { Write-Host $_.ToString() }
        $c = $LASTEXITCODE
        return $c
    } finally {
        $ErrorActionPreference = $prevEap
    }
}

function Build-Frontend {
    Write-Host '[1/5] Building frontend (apps/desktop/dist)...'
    Push-Location $desktopDir
    try {
        $pnpmCmd = Get-Command pnpm -ErrorAction SilentlyContinue
        $hasPnpmLock = Test-Path -LiteralPath (Join-Path $desktopDir 'pnpm-lock.yaml') -PathType Leaf
        if ($hasPnpmLock -and $pnpmCmd) {
            $codeInstall = Invoke-NativeQuiet pnpm @('install', '--frozen-lockfile')
            if ($codeInstall -ne 0) { throw "pnpm install --frozen-lockfile failed (exit $codeInstall)" }
            $codeBuild = Invoke-NativeQuiet pnpm @('run', 'build')
            if ($codeBuild -ne 0) { throw "pnpm run build failed (exit $codeBuild)" }
        } else {
            if ($hasPnpmLock) { Write-Warning 'pnpm not found on PATH; falling back to npm for local build.' }
            if (Test-Path -LiteralPath (Join-Path $desktopDir 'package-lock.json') -PathType Leaf) {
                $codeCi = Invoke-NativeQuiet npm @('ci', '--no-audit', '--no-fund')
                if ($codeCi -ne 0) { throw "npm ci failed (exit $codeCi)" }
            } else {
                $codeInst = Invoke-NativeQuiet npm @('install', '--no-audit', '--no-fund')
                if ($codeInst -ne 0) { throw "npm install failed (exit $codeInst)" }
            }
            $codeBuild = Invoke-NativeQuiet npm @('run', 'build')
            if ($codeBuild -ne 0) { throw "npm run build failed (exit $codeBuild)" }
        }
    } finally {
        Pop-Location
    }
}

function Assert-EmbeddedFrontendAssets([string]$ExePath) {
    $distIndex = Join-Path $desktopDir 'dist\index.html'
    if (-not (Test-Path -LiteralPath $distIndex -PathType Leaf)) {
        throw "Expected frontend dist output not found: $distIndex"
    }
    $html = Get-Content -LiteralPath $distIndex -Raw
    $assets = @([regex]::Matches($html, 'assets/[A-Za-z0-9._-]+\.(?:js|css)') | ForEach-Object { $_.Value } | Sort-Object -Unique)
    if ($assets.Count -eq 0) {
        throw "ABORT: No hashed assets/*.js or assets/*.css found in $distIndex"
    }
    $bytes = [System.IO.File]::ReadAllBytes($ExePath)
    $haystack = [System.Text.Encoding]::ASCII.GetString($bytes)
    foreach ($asset in $assets) {
        $fileName = Split-Path -Leaf $asset
        if ($haystack.IndexOf($fileName, [System.StringComparison]::Ordinal) -lt 0) {
            throw "ABORT: $ExePath is missing embedded frontend asset '$fileName' (custom-protocol not enabled?)"
        }
    }
    Write-Host "  Verified embedded assets: $($assets -join ', ')"
}

function Assert-ValidWindowsExe([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "Missing release executable: $Path" }
    if ((Get-Item -LiteralPath $Path).Length -lt 1024) { throw "Release executable is empty/truncated: $Path" }
    $fs = [IO.File]::OpenRead($Path)
    try { $b0 = $fs.ReadByte(); $b1 = $fs.ReadByte() } finally { $fs.Dispose() }
    if ($b0 -ne 0x4D -or $b1 -ne 0x5A) { throw "Release executable is not MZ: $Path" }
}

Build-Frontend

Write-Host '[2/5] Building Windows release binaries (+crt-static) ...'
Invoke-ChildScript (Join-Path $PSScriptRoot 'build-windows-release.ps1') @() 'build-windows-release.ps1'

$desktopExe = Join-Path $repoRoot 'target\release\aether-clash-desktop.exe'
$serviceExe = Join-Path $repoRoot 'target\release\aether-service.exe'

Write-Host '[3/5] Verifying embedded frontend assets and PE imports...'
Assert-EmbeddedFrontendAssets $desktopExe
. (Join-Path $PSScriptRoot 'release-pe-lib.ps1')
Assert-NoVcRuntimeImports $desktopExe
Assert-NoVcRuntimeImports $serviceExe

Write-Host '[4/5] Preparing pinned mihomo core and five Geo databases in isolated staging (trusted sources only)...'
$fetchStage = Join-Path ([IO.Path]::GetTempPath()) ('aether-bp-fetch-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $fetchStage | Out-Null
try {
    $coreArgs = @('-Platform', 'windows-x86_64', '-DestRoot', $fetchStage, '-RequireBinaryPin')
    if ($CacheDir -ne '') { $coreArgs += @('-CacheDir', (Join-Path $CacheDir 'core')) }
    if ($LocalCoreAssetPath -ne '') { $coreArgs += @('-LocalAssetPath', $LocalCoreAssetPath) }
    if ($Offline) { $coreArgs += '-Offline' }
    Invoke-ChildScript (Join-Path $PSScriptRoot 'fetch-core.ps1') $coreArgs 'fetch-core.ps1 (staging)'

    $geoArgs = @('-DestDir', $fetchStage)
    if ($CacheDir -ne '') { $geoArgs += @('-CacheDir', (Join-Path $CacheDir 'geo')) }
    if ($GeoSourceDir -ne '') { $geoArgs += @('-LocalSourceDir', $GeoSourceDir) }
    if ($Offline) { $geoArgs += '-Offline' }
    Invoke-ChildScript (Join-Path $PSScriptRoot 'fetch-geo.ps1') $geoArgs 'fetch-geo.ps1 (staging)'

    Write-Host "Updating $DestDir executables, legal notices, cores and Geo databases (user data preserved)..."
    New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
    foreach ($exePair in @(
        @($desktopExe, (Join-Path $DestDir 'AetherClash.exe')),
        @($serviceExe, (Join-Path $DestDir 'aether-service.exe'))
    )) {
        $tmpExe = $exePair[1] + '.install-' + [Guid]::NewGuid().ToString('N') + '.tmp'
        try {
            Copy-Item -LiteralPath $exePair[0] -Destination $tmpExe -Force
            Move-Item -LiteralPath $tmpExe -Destination $exePair[1] -Force
        } finally {
            if (Test-Path -LiteralPath $tmpExe -PathType Leaf) { Remove-Item -LiteralPath $tmpExe -Force -ErrorAction SilentlyContinue }
        }
    }
    foreach ($doc in @('LICENSE', 'THIRD-PARTY-NOTICES.md')) {
        $srcDoc = Join-Path $repoRoot $doc
        if (-not (Test-Path -LiteralPath $srcDoc -PathType Leaf)) { throw "Missing required legal document: $srcDoc" }
        Copy-Item -LiteralPath $srcDoc -Destination (Join-Path $DestDir $doc) -Force
    }

    $targetDataDirs = New-Object System.Collections.Generic.List[string]
    $targetDataDirs.Add((Join-Path $DestDir 'data'))
    $repoDataDir = Join-Path $repoRoot 'data'
    $defaultPublishDir = Join-Path $repoRoot 'publish'
    if ($targetDataDirs[0].TrimEnd('\') -ine $repoDataDir.TrimEnd('\') -and
        [IO.Path]::GetFullPath($DestDir).TrimEnd('\') -ieq [IO.Path]::GetFullPath($defaultPublishDir).TrimEnd('\')) {
        $targetDataDirs.Add($repoDataDir)
    }

    $geoLock = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'release-resources.lock.json')) | ConvertFrom-Json
    $coresLock = [IO.File]::ReadAllText((Join-Path $repoRoot 'cores.lock.json')) | ConvertFrom-Json
    $coreVer = [string]$coresLock.version
    $srcCoreDir = Join-Path (Join-Path $fetchStage 'cores') $coreVer

    foreach ($dataDir in $targetDataDirs) {
        New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
        foreach ($g in @($geoLock.geo.files)) {
            $gn = [string]$g.name
            $srcG = Join-Path $fetchStage $gn
            $tmpG = Join-Path $dataDir ('.geo-install-' + [Guid]::NewGuid().ToString('N') + '.tmp')
            try {
                Copy-Item -LiteralPath $srcG -Destination $tmpG -Force
                Move-Item -LiteralPath $tmpG -Destination (Join-Path $dataDir $gn) -Force
            } finally {
                if (Test-Path -LiteralPath $tmpG -PathType Leaf) { Remove-Item -LiteralPath $tmpG -Force -ErrorAction SilentlyContinue }
            }
        }
        # Install ONLY this pinned core version dir; never touch other versions or user files in data/.
        $dstCoresRoot = Join-Path $dataDir 'cores'
        New-Item -ItemType Directory -Force -Path $dstCoresRoot | Out-Null
        $dstCoreDir = Join-Path $dstCoresRoot $coreVer
        $tmpCoreDir = Join-Path $dstCoresRoot ('.install-' + [Guid]::NewGuid().ToString('N'))
        try {
            Copy-Item -LiteralPath $srcCoreDir -Destination $tmpCoreDir -Recurse -Force
            if (Test-Path -LiteralPath $dstCoreDir -PathType Container) {
                $bakCoreDir = Join-Path $dstCoresRoot ('.old-' + [Guid]::NewGuid().ToString('N'))
                Move-Item -LiteralPath $dstCoreDir -Destination $bakCoreDir -Force
                Move-Item -LiteralPath $tmpCoreDir -Destination $dstCoreDir -Force
                Remove-Item -LiteralPath $bakCoreDir -Recurse -Force -ErrorAction SilentlyContinue
            } else {
                Move-Item -LiteralPath $tmpCoreDir -Destination $dstCoreDir -Force
            }
        } finally {
            if (Test-Path -LiteralPath $tmpCoreDir -PathType Container) {
                Remove-Item -LiteralPath $tmpCoreDir -Recurse -Force -ErrorAction SilentlyContinue
            }
        }
    }
} finally {
    if (Test-Path -LiteralPath $fetchStage -PathType Container) {
        Remove-Item -LiteralPath $fetchStage -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Write-Host '[5/5] Verifying installed executables and hashes...'
Assert-ValidWindowsExe (Join-Path $DestDir 'AetherClash.exe')
Assert-ValidWindowsExe (Join-Path $DestDir 'aether-service.exe')
Assert-NoVcRuntimeImports (Join-Path $DestDir 'AetherClash.exe')
Assert-NoVcRuntimeImports (Join-Path $DestDir 'aether-service.exe')

Get-ChildItem (Join-Path $DestDir 'AetherClash.exe'), (Join-Path $DestDir 'aether-service.exe') |
    Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize

$hashRows = @(
    foreach ($exeName in @('AetherClash.exe', 'aether-service.exe')) {
        $ep = Join-Path $DestDir $exeName
        [pscustomobject]@{ Algorithm = 'SHA256'; Hash = (Get-FileSha256Hex $ep).ToUpperInvariant(); Path = $ep }
    }
)
$hashRows | Format-Table -AutoSize

# Best-effort Explorer icon cache refresh (non-fatal).
try {
    if (-not ('AetherShellNotify' -as [type])) {
        Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class AetherShellNotify {
    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    public static extern void SHChangeNotify(int wEventId, int uFlags, string dwItem1, IntPtr dwItem2);
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int wEventId, int uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
"@
    }
    [AetherShellNotify]::SHChangeNotify(0x00002000, 0x0005, (Join-Path $DestDir 'AetherClash.exe'), [IntPtr]::Zero)
    [AetherShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)
} catch {}
try {
    Start-Process -FilePath 'ie4uinit.exe' -ArgumentList '-show' -NoNewWindow -ErrorAction SilentlyContinue | Out-Null
} catch {}

exit 0
