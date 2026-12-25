<#
.SYNOPSIS
    Build/stage a clean Windows release package (zip + SHA256SUMS.txt + latest.json).

.DESCRIPTION
    Packages AetherClash.exe, aether-service.exe, and bundled mihomo core binaries
    (NEVER user profiles, app_prefs.json, traffic_stats.json, runtime cache, or
    aether-service.owner) into release-artifacts\.
#>
[CmdletBinding()]
param(
    [string]$Tag = "v0.1.0",
    [string]$Repo = "yihao0416-spec/aether-clash",
    [switch]$SkipBuild,
    [switch]$FromTargetRelease,
    [switch]$SkipInstaller
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$publishDir = Join-Path $repoRoot "publish"
$outDir = Join-Path $repoRoot "release-artifacts"
$stageDir = Join-Path $outDir "AetherClash-win-x64"

if (-not $Tag.StartsWith('v')) { $Tag = "v$Tag" }
$ver = $Tag.TrimStart('v', 'V')

if (-not $SkipBuild) {
    if ($FromTargetRelease) {
        Write-Host "[1/4] Building frontend + release binaries (leaving publish/ untouched)..."
        Push-Location (Join-Path $repoRoot "apps\desktop")
        try {
            npm run build
            if ($LASTEXITCODE -ne 0) { throw "Frontend build failed" }
        } finally { Pop-Location }
        Push-Location $repoRoot
        try {
            cargo build --release --locked -p aether-clash-desktop -p aether-service
            if ($LASTEXITCODE -ne 0) { throw "Cargo release build failed" }
        } finally { Pop-Location }
    } else {
        Write-Host "[1/4] Running scripts/build-publish.ps1..."
        & (Join-Path $PSScriptRoot "build-publish.ps1")
        if ($LASTEXITCODE -ne 0) { throw "build-publish.ps1 failed" }
    }
}

$desktopExe = if ($FromTargetRelease) {
    Join-Path $repoRoot "target\release\aether-clash-desktop.exe"
} else {
    Join-Path $publishDir "AetherClash.exe"
}
$serviceExe = if ($FromTargetRelease) {
    Join-Path $repoRoot "target\release\aether-service.exe"
} else {
    Join-Path $publishDir "aether-service.exe"
}

if (-not (Test-Path -LiteralPath $desktopExe)) { throw "Missing desktop exe: $desktopExe" }
if (-not (Test-Path -LiteralPath $serviceExe)) { throw "Missing service exe: $serviceExe" }

Write-Host "[2/4] Staging clean release payload..."
if (Test-Path -LiteralPath $stageDir) { Remove-Item -LiteralPath $stageDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

Copy-Item -Force -LiteralPath $desktopExe -Destination (Join-Path $stageDir "AetherClash.exe")
Copy-Item -Force -LiteralPath $serviceExe -Destination (Join-Path $stageDir "aether-service.exe")

foreach ($doc in @("LICENSE", "THIRD-PARTY-NOTICES.md")) {
    $srcDoc = Join-Path $repoRoot $doc
    if (Test-Path -LiteralPath $srcDoc) {
        Copy-Item -Force -LiteralPath $srcDoc -Destination (Join-Path $stageDir $doc)
    }
}

$coreCandidates = @(
    (Join-Path $repoRoot "data\cores"),
    (Join-Path $publishDir "data\cores")
) | Where-Object { Test-Path -LiteralPath $_ }

if ($coreCandidates) {
    $coresRoot = $coreCandidates | Select-Object -First 1
    $dstCores = Join-Path $stageDir "data\cores"
    New-Item -ItemType Directory -Force -Path $dstCores | Out-Null
    Get-ChildItem -LiteralPath $coresRoot -Directory | ForEach-Object {
        $mihomo = Join-Path $_.FullName "mihomo.exe"
        if (Test-Path -LiteralPath $mihomo) {
            $dstVer = Join-Path $dstCores $_.Name
            New-Item -ItemType Directory -Force -Path $dstVer | Out-Null
            Copy-Item -Force -LiteralPath $mihomo -Destination (Join-Path $dstVer "mihomo.exe")
            $mf = Join-Path $_.FullName "manifest.json"
            if (Test-Path -LiteralPath $mf) {
                Copy-Item -Force -LiteralPath $mf -Destination (Join-Path $dstVer "manifest.json")
            }
            Write-Host "  Bundled core: $($_.Name)/mihomo.exe"
        }
    }
} else {
    Write-Warning "No data/cores directory found; release zip will not bundle mihomo.exe"
}

Write-Host "[3/5] Creating AetherClash-win-x64.zip..."
$assetName = "AetherClash-win-x64.zip"
$zipPath = Join-Path $outDir $assetName
if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $zipPath -Force

$zipHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
$zipSize = (Get-Item -LiteralPath $zipPath).Length

$sumLines = New-Object System.Collections.Generic.List[string]
$sumLines.Add("$zipHash  $assetName")

$installerAssetName = $null
$installerPath = $null
$installerHash = $null
$installerSize = $null

if (-not $SkipInstaller) {
    Write-Host "[4/5] Building NSIS installer..."
    $makensis = @(
        (Get-Command makensis -ErrorAction SilentlyContinue | ForEach-Object { $_.Source }),
        "C:\Program Files (x86)\NSIS\makensis.exe",
        "C:\Program Files\NSIS\makensis.exe",
        (Join-Path $env:LOCALAPPDATA "Programs\NSIS\makensis.exe")
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1

    if (-not $makensis) {
        throw "makensis.exe not found. Install NSIS (e.g. winget install NSIS.NSIS) or pass -SkipInstaller."
    }

    $coreVer = ($ver -split '[-+]')[0]
    $verParts = @($coreVer -split '\.' | Where-Object { $_ -match '^\d+$' })
    while ($verParts.Count -lt 4) { $verParts += "0" }
    $viVer = ($verParts | Select-Object -First 4) -join '.'

    $nsiScript = Join-Path $PSScriptRoot "installer.nsi"
    $iconFile = Join-Path $repoRoot "apps\desktop\src-tauri\icons\icon.ico"
    $installerAssetName = "AetherClash-$ver-setup.exe"
    $installerPath = Join-Path $outDir $installerAssetName
    if (Test-Path -LiteralPath $installerPath) { Remove-Item -LiteralPath $installerPath -Force }

    & $makensis `
        /INPUTCHARSET UTF8 `
        /DAPP_VERSION="$ver" `
        /DVI_VERSION="$viVer" `
        /DSTAGE_DIR="$stageDir" `
        /DICON_FILE="$iconFile" `
        /DOUT_FILE="$installerPath" `
        $nsiScript
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $installerPath)) {
        throw "NSIS installer build failed (exit $LASTEXITCODE)"
    }

    $installerHash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $installerSize = (Get-Item -LiteralPath $installerPath).Length
    $sumLines.Add("$installerHash  $installerAssetName")
}

($sumLines -join "`r`n") | Out-File -LiteralPath (Join-Path $outDir "SHA256SUMS.txt") -Encoding ascii

Write-Host "[5/5] Generating latest.json..."
$notesPath = Join-Path $repoRoot "release-notes\$Tag.md"
$notes = if (Test-Path -LiteralPath $notesPath) {
    Get-Content -LiteralPath $notesPath -Raw -Encoding UTF8
} else {
    "Aether Clash $Tag"
}

$purposeLines = New-Object System.Collections.Generic.List[string]
$features = New-Object System.Collections.Generic.List[string]
$fixes = New-Object System.Collections.Generic.List[string]
$improvements = New-Object System.Collections.Generic.List[string]
$section = ""
foreach ($rawLine in ($notes -replace "\r\n", "`n" -split "`n")) {
    $line = $rawLine.Trim()
    if ($line.StartsWith("## ")) {
        $section = $line.Substring(3).Trim()
        continue
    }
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    if ($section -eq "更新目的") {
        $purposeLines.Add($line)
        continue
    }
    if ($line.StartsWith("- ") -or $line.StartsWith("* ") -or $line.StartsWith("• ")) {
        $item = $line.Substring(2).Trim()
        if ($section -eq "新增功能") { $features.Add($item) }
        elseif ($section -eq "问题修复") { $fixes.Add($item) }
        elseif ($section -eq "体验优化") { $improvements.Add($item) }
    }
}

$manifest = [ordered]@{
    version = $ver
    tag = $Tag
    publishedAt = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    notes = $notes.Trim()
    releaseUrl = "https://github.com/$Repo/releases/tag/$Tag"
    assetName = $assetName
    downloadUrl = "https://github.com/$Repo/releases/download/$Tag/$assetName"
    sha256 = $zipHash
    size = $zipSize
    highlights = [ordered]@{
        purpose = ($purposeLines -join "`n")
        features = @($features)
        fixes = @($fixes)
        improvements = @($improvements)
    }
}

if ($installerAssetName -and $installerHash) {
    $manifest["installerAssetName"] = $installerAssetName
    $manifest["installerDownloadUrl"] = "https://github.com/$Repo/releases/download/$Tag/$installerAssetName"
    $manifest["installerSha256"] = $installerHash
    $manifest["installerSize"] = $installerSize
}

$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllText(
    (Join-Path $outDir "latest.json"),
    ($manifest | ConvertTo-Json -Depth 5),
    $utf8NoBom
)

Write-Host "Release artifacts ready in $outDir"
$artifactPaths = @($zipPath, (Join-Path $outDir "latest.json"), (Join-Path $outDir "SHA256SUMS.txt"))
if ($installerPath -and (Test-Path -LiteralPath $installerPath)) {
    $artifactPaths = @($installerPath) + $artifactPaths
}
Get-ChildItem -LiteralPath $artifactPaths |
    Select-Object Name, Length, LastWriteTime |
    Format-Table -AutoSize
