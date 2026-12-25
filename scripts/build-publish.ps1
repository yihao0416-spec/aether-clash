<#
.SYNOPSIS
    Build the frontend + release Rust binaries (with embedded dist assets) and
    update publish\AetherClash.exe and publish\aether-service.exe.
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$desktopDir = Join-Path $repoRoot "apps\desktop"
$publishDir = Join-Path $repoRoot "publish"

Write-Host "[1/4] Building frontend (apps/desktop/dist)..."
Push-Location $desktopDir
try {
    npm run build
    if ($LASTEXITCODE -ne 0) { throw "Frontend build failed (exit $LASTEXITCODE)" }
} finally {
    Pop-Location
}

$distIndex = Join-Path $desktopDir "dist\index.html"
if (-not (Test-Path -LiteralPath $distIndex)) {
    throw "Expected frontend dist output not found: $distIndex"
}

Write-Host "[2/4] Building release binaries with custom-protocol embedded..."
Push-Location $repoRoot
try {
    cargo build --release --locked -p aether-clash-desktop -p aether-service
    if ($LASTEXITCODE -ne 0) { throw "Cargo release build failed (exit $LASTEXITCODE)" }
} finally {
    Pop-Location
}

$desktopExe = Join-Path $repoRoot "target\release\aether-clash-desktop.exe"
$serviceExe = Join-Path $repoRoot "target\release\aether-service.exe"

Write-Host "[3/4] Verifying embedded frontend assets from dist/index.html..."
$indexHtml = Get-Content -LiteralPath $distIndex -Raw
$assetMatches = [regex]::Matches($indexHtml, 'assets/[A-Za-z0-9._-]+\.(?:js|css)') | ForEach-Object { $_.Value } | Sort-Object -Unique
if (-not $assetMatches) {
    throw "ABORT: No hashed assets/*.js or assets/*.css found in $distIndex"
}
foreach ($asset in $assetMatches) {
    $fileName = Split-Path -Leaf $asset
    if (-not (Select-String -Path $desktopExe -Pattern $fileName -SimpleMatch -Quiet)) {
        throw "ABORT: $desktopExe is missing embedded frontend asset '$fileName' (custom-protocol not enabled?)"
    }
}
Write-Host "  Verified embedded assets: $($assetMatches -join ', ')"

Write-Host "[4/4] Updating publish/ directory..."
New-Item -ItemType Directory -Force -Path $publishDir | Out-Null
Copy-Item -Force -LiteralPath $desktopExe -Destination (Join-Path $publishDir "AetherClash.exe")
Copy-Item -Force -LiteralPath $serviceExe -Destination (Join-Path $publishDir "aether-service.exe")

# Copy legal notices when missing (never overwrite user data / owner file).
foreach ($doc in @("LICENSE", "THIRD-PARTY-NOTICES.md")) {
    $srcDoc = Join-Path $repoRoot $doc
    $dstDoc = Join-Path $publishDir $doc
    if ((Test-Path -LiteralPath $srcDoc) -and -not (Test-Path -LiteralPath $dstDoc)) {
        Copy-Item -LiteralPath $srcDoc -Destination $dstDoc
    }
}

# Ensure publish\data\cores contains mihomo.exe so a wiped publish\ stays self-contained.
$repoDataDir = Join-Path $repoRoot "data"
$publishDataDir = Join-Path $publishDir "data"
$publishCoresDir = Join-Path $publishDataDir "cores"
$repoCoresDir = Join-Path $repoDataDir "cores"
New-Item -ItemType Directory -Force -Path $publishDataDir | Out-Null
$hasPublishCore = (Test-Path -LiteralPath $publishCoresDir) -and (Get-ChildItem -LiteralPath $publishCoresDir -Recurse -Filter "mihomo.exe" -File -ErrorAction SilentlyContinue | Select-Object -First 1)
if (-not $hasPublishCore -and (Test-Path -LiteralPath $repoCoresDir)) {
    Write-Host "  Seeding kernel binaries into publish\data\cores\..."
    New-Item -ItemType Directory -Force -Path $publishCoresDir | Out-Null
    Copy-Item -Recurse -Force -Path (Join-Path $repoCoresDir "*") -Destination $publishCoresDir
}

# Seed GeoIP / GeoSite databases (case-insensitive) into publish\data\ and repo data\ if missing.
$geoNames = @("geoip.metadb", "geosite.dat", "Country.mmdb", "geoip.dat", "ASN.mmdb")
$geoSearchDirs = @(
    $repoDataDir,
    (Join-Path $env:APPDATA "com.follow\clash"),
    (Join-Path $env:APPDATA "io.github.clash-verge-rev.clash-verge-rev"),
    (Join-Path $env:APPDATA "FlClash"),
    (Join-Path $env:APPDATA "mihomo-party"),
    (Join-Path $env:APPDATA "clash-nyanpasu"),
    (Join-Path $env:USERPROFILE ".config\mihomo")
) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }

$geoTargets = @($publishDataDir)
if (Test-Path -LiteralPath $repoDataDir) { $geoTargets += $repoDataDir }

foreach ($targetDir in $geoTargets) {
    $seeded = @()
    $present = @()
    $missing = @()
    foreach ($name in $geoNames) {
        $dst = Join-Path $targetDir $name
        if ((Test-Path -LiteralPath $dst) -and ((Get-Item -LiteralPath $dst).Length -ge 1024)) {
            $present += $name
            continue
        }
        $found = $null
        foreach ($srcDir in $geoSearchDirs) {
            if ($srcDir.TrimEnd('\').ToLowerInvariant() -eq $targetDir.TrimEnd('\').ToLowerInvariant()) { continue }
            $match = Get-ChildItem -LiteralPath $srcDir -File -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -ieq $name -and $_.Length -ge 1024 } |
                Select-Object -First 1
            if ($match) {
                $found = $match.FullName
                break
            }
        }
        if ($found) {
            Copy-Item -Force -LiteralPath $found -Destination $dst
            $seeded += $name
        } else {
            $missing += $name
        }
    }
    Write-Host "  GeoDB [$targetDir]: seeded=[$($seeded -join ', ')] present=[$($present -join ', ')] missing=[$($missing -join ', ')]"
}

Get-ChildItem (Join-Path $publishDir "AetherClash.exe"), (Join-Path $publishDir "aether-service.exe") |
    Select-Object Name, Length, LastWriteTime |
    Format-Table -AutoSize

Get-FileHash (Join-Path $publishDir "AetherClash.exe"), (Join-Path $publishDir "aether-service.exe") -Algorithm SHA256 |
    Select-Object Algorithm, Hash, Path |
    Format-Table -AutoSize

# Best-effort: notify Windows Explorer to refresh the cached EXE icon.
try {
    if (-not ("AetherShellNotify" -as [type])) {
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
    [AetherShellNotify]::SHChangeNotify(0x00002000, 0x0005, (Join-Path $publishDir "AetherClash.exe"), [IntPtr]::Zero)
    [AetherShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)
} catch {
    # Non-fatal: Explorer refreshes on its own after cache invalidation.
}
try {
    Start-Process -FilePath "ie4uinit.exe" -ArgumentList "-show" -NoNewWindow -ErrorAction SilentlyContinue | Out-Null
} catch {
    # Non-fatal
}
