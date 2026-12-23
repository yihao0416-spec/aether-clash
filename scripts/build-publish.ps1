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

Get-ChildItem (Join-Path $publishDir "AetherClash.exe"), (Join-Path $publishDir "aether-service.exe") |
    Select-Object Name, Length, LastWriteTime |
    Format-Table -AutoSize

Get-FileHash (Join-Path $publishDir "AetherClash.exe"), (Join-Path $publishDir "aether-service.exe") -Algorithm SHA256 |
    Select-Object Algorithm, Hash, Path |
    Format-Table -AutoSize
