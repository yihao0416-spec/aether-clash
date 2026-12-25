#Requires -Version 5.1
<#
.SYNOPSIS
    Build Windows MSVC release executables with static CRT and verify PE imports.

.DESCRIPTION
    A clean Windows machine does not ship VCRUNTIME140.dll / MSVCP140.dll. Plain
    'cargo build --release' on x86_64-pc-windows-msvc dynamically links the C++
    runtime, causing aether-service.exe to fail to start on machines without the
    VC++ Redistributable.

    This script compiles BOTH release executables with '-C target-feature=+crt-static'
    using separate 'cargo rustc' invocations (so aether-service is explicitly built
    as '--bin aether-service -- -C target-feature=+crt-static') and then parses the
    PE import + delay-load import tables of both executables to fail the build if
    any VCRUNTIME*, MSVCP*, MSVCR*, or CONCRT* DLL is still imported.

    It also prepares a working MSVC linker environment (locating VS/Build Tools via
    vswhere, MSVC toolset lib paths, Windows SDK um/ucrt libs, and rc.exe) without
    requiring the caller to run vcvars64.bat beforehand.

.PARAMETER TargetDir
    Optional Cargo target directory. Defaults to $env:CARGO_TARGET_DIR or <repo>\target.

.PARAMETER DesktopOnly
    Build only the desktop executable (still runs static-CRT + PE checks on it).

.PARAMETER ServiceOnly
    Build only aether-service.exe (still runs static-CRT + PE checks on it).
#>
[CmdletBinding()]
param(
    [string]$TargetDir = "",
    [string]$VisualStudioPath = "",
    [switch]$DesktopOnly,
    [switch]$ServiceOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($DesktopOnly -and $ServiceOnly) { throw 'Specify at most one of -DesktopOnly or -ServiceOnly.' }

$repoRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'release-pe-lib.ps1')

function Add-UniquePathEntries([string]$EnvVarName, [string[]]$Candidates, [switch]$Prepend) {
    $existing = [Environment]::GetEnvironmentVariable($EnvVarName, 'Process')
    $list = New-Object System.Collections.Generic.List[string]
    if (-not [string]::IsNullOrWhiteSpace($existing)) {
        foreach ($part in $existing.Split(';')) {
            if (-not [string]::IsNullOrWhiteSpace($part)) { $list.Add($part.Trim()) }
        }
    }
    $toAdd = New-Object System.Collections.Generic.List[string]
    foreach ($c in $Candidates) {
        if ([string]::IsNullOrWhiteSpace($c)) { continue }
        $full = $c.TrimEnd('\', '/')
        $found = $false
        foreach ($item in $list) {
            if ($item.TrimEnd('\', '/') -ieq $full) { $found = $true; break }
        }
        if (-not $found) { $toAdd.Add($full) }
    }
    if ($toAdd.Count -gt 0) {
        if ($Prepend) {
            [Environment]::SetEnvironmentVariable($EnvVarName, (($toAdd.ToArray() + $list.ToArray()) -join ';'), 'Process')
        } else {
            [Environment]::SetEnvironmentVariable($EnvVarName, (($list.ToArray() + $toAdd.ToArray()) -join ';'), 'Process')
        }
    }
}

function Test-LibAvailable([string]$LibName) {
    $libEnv = [Environment]::GetEnvironmentVariable('LIB', 'Process')
    if ([string]::IsNullOrWhiteSpace($libEnv)) { return $false }
    foreach ($dir in $libEnv.Split(';')) {
        if ([string]::IsNullOrWhiteSpace($dir)) { continue }
        $p1 = Join-Path $dir $LibName
        $p2 = Join-Path $dir ($LibName.ToLowerInvariant())
        if ((Test-Path -LiteralPath $p1 -PathType Leaf) -or (Test-Path -LiteralPath $p2 -PathType Leaf)) { return $true }
    }
    return $false
}

# 1. Locate cargo / rustc (prefer repository-local MSVC toolchain when present so cargo
#    and rustc come from the SAME toolchain and never mix rustup proxies).
$localRustBin = Join-Path $repoRoot 'target\local-build\rustup\toolchains\stable-x86_64-pc-windows-msvc\bin'
$localCargoExe = Join-Path $localRustBin 'cargo.exe'
$localRustcExe = Join-Path $localRustBin 'rustc.exe'
if (Test-Path -LiteralPath $localCargoExe -PathType Leaf) {
    if ([string]::IsNullOrWhiteSpace($env:CARGO_HOME) -and (Test-Path -LiteralPath (Join-Path $repoRoot 'target\local-build\cargo') -PathType Container)) {
        $env:CARGO_HOME = Join-Path $repoRoot 'target\local-build\cargo'
    }
    if ([string]::IsNullOrWhiteSpace($env:RUSTUP_HOME)) {
        $env:RUSTUP_HOME = Join-Path $repoRoot 'target\local-build\rustup'
    }
    Add-UniquePathEntries -EnvVarName 'PATH' -Candidates @($localRustBin, (Join-Path $repoRoot 'target\local-build\cargo\bin')) -Prepend
    $env:RUSTC = $localRustcExe
    $cargoCmd = $localCargoExe
} else {
    if ([string]::IsNullOrWhiteSpace($env:CARGO_HOME) -and (Test-Path -LiteralPath (Join-Path $repoRoot 'target\local-build\cargo') -PathType Container)) {
        $env:CARGO_HOME = Join-Path $repoRoot 'target\local-build\cargo'
    }
    if ([string]::IsNullOrWhiteSpace($env:RUSTUP_HOME) -and (Test-Path -LiteralPath (Join-Path $repoRoot 'target\local-build\rustup') -PathType Container)) {
        $env:RUSTUP_HOME = Join-Path $repoRoot 'target\local-build\rustup'
    }
    $cargoFound = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $cargoFound) {
        throw 'cargo not found on PATH and repository-local toolchain is missing. Install Rust MSVC toolchain (rustup default stable-msvc) or run rustup.'
    }
    $cargoCmd = $cargoFound.Source
}

# 2. Ensure a MSVC linker + Windows SDK libraries are resolvable.
$libCandidates = New-Object System.Collections.Generic.List[string]
$incCandidates = New-Object System.Collections.Generic.List[string]
$pathCandidates = New-Object System.Collections.Generic.List[string]

$vsInstall = $VisualStudioPath
if ([string]::IsNullOrWhiteSpace($vsInstall)) {
    $vswhereCandidates = @(
        'C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
    )
    if ($env:ProgramFiles) {
        $vswhereCandidates += (Join-Path $env:ProgramFiles 'Microsoft Visual Studio\Installer\vswhere.exe')
    }
    $pf86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    if ($pf86) { $vswhereCandidates += (Join-Path $pf86 'Microsoft Visual Studio\Installer\vswhere.exe') }
    $vswhereCandidates = $vswhereCandidates | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) }
    if ($vswhereCandidates.Count -gt 0) {
        $foundVs = & $vswhereCandidates[0] -latest -prerelease -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($null -ne $foundVs) { $vsInstall = ([string]$foundVs).Trim() }
    }
}

$msvcRoot = $null
if (-not [string]::IsNullOrWhiteSpace($env:VCToolsInstallDir)) {
    $candidate = $env:VCToolsInstallDir.TrimEnd('\')
    if (Test-Path -LiteralPath (Join-Path $candidate 'lib\x64\libcmt.lib') -PathType Leaf) { $msvcRoot = $candidate }
}
if ($null -eq $msvcRoot -and -not [string]::IsNullOrWhiteSpace($vsInstall)) {
    $msvcTools = Join-Path $vsInstall 'VC\Tools\MSVC'
    if (Test-Path -LiteralPath $msvcTools -PathType Container) {
        $verDir = Get-ChildItem -LiteralPath $msvcTools -Directory |
            Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'lib\x64\libcmt.lib') -PathType Leaf } |
            Sort-Object Name -Descending | Select-Object -First 1
        if ($null -ne $verDir) { $msvcRoot = $verDir.FullName }
    }
}

if ($null -ne $msvcRoot) {
    $libCandidates.Add((Join-Path $msvcRoot 'lib\x64'))
    $incCandidates.Add((Join-Path $msvcRoot 'include'))
    $msvcBin = Join-Path $msvcRoot 'bin\Hostx64\x64'
    if (Test-Path -LiteralPath (Join-Path $msvcBin 'link.exe') -PathType Leaf) {
        $pathCandidates.Add($msvcBin)
        if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER) -and
            -not (Get-Command link.exe -ErrorAction SilentlyContinue)) {
            $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = Join-Path $msvcBin 'link.exe'
        }
    }
}

# Windows SDK locations (standard Windows Kits first, then VS ScopeCppSDK and repo-local SDK).
$sdkRoots = New-Object System.Collections.Generic.List[string]
if (-not [string]::IsNullOrWhiteSpace($env:WindowsSdkDir)) { $sdkRoots.Add($env:WindowsSdkDir.TrimEnd('\')) }
$sdkRoots.Add('C:\Program Files (x86)\Windows Kits\10')
if (-not [string]::IsNullOrWhiteSpace($vsInstall)) {
    $sdkRoots.Add((Join-Path $vsInstall 'SDK\ScopeCppSDK\vc15\SDK'))
}
$repoSdkRoot = Join-Path $repoRoot 'target\local-build\sdk\c'
if (Test-Path -LiteralPath $repoSdkRoot -PathType Container) { $sdkRoots.Add($repoSdkRoot) }

foreach ($sdkRoot in $sdkRoots) {
    $libRoot = Join-Path $sdkRoot 'Lib'
    $incRoot = Join-Path $sdkRoot 'Include'
    if (Test-Path -LiteralPath $libRoot -PathType Container) {
        $verDirs = @(Get-ChildItem -LiteralPath $libRoot -Directory | Sort-Object Name -Descending)
        foreach ($vd in $verDirs) {
            $um = Join-Path $vd.FullName 'um\x64'
            $ucrt = Join-Path $vd.FullName 'ucrt\x64'
            if (Test-Path -LiteralPath (Join-Path $um 'kernel32.lib') -PathType Leaf) { $libCandidates.Add($um) }
            if (Test-Path -LiteralPath (Join-Path $ucrt 'ucrt.lib') -PathType Leaf) { $libCandidates.Add($ucrt) }
            $incVer = $vd.Name
            foreach ($sub in @('ucrt', 'shared', 'um', 'winrt')) {
                $incDir = Join-Path (Join-Path $incRoot $incVer) $sub
                if (Test-Path -LiteralPath $incDir -PathType Container) { $incCandidates.Add($incDir) }
            }
            $rcExe = Join-Path (Join-Path (Join-Path $sdkRoot 'bin') $incVer) 'x64\rc.exe'
            if (Test-Path -LiteralPath $rcExe -PathType Leaf) { $pathCandidates.Add((Split-Path -Parent $rcExe)) }
        }
    }
    # Flat ScopeCppSDK layout (lib\kernel32.lib, lib\ucrt.lib, include\ucrt, include\um).
    $flatLib = Join-Path $sdkRoot 'lib'
    if (Test-Path -LiteralPath (Join-Path $flatLib 'kernel32.lib') -PathType Leaf) { $libCandidates.Add($flatLib) }
    if (Test-Path -LiteralPath (Join-Path $flatLib 'ucrt.lib') -PathType Leaf) { $libCandidates.Add($flatLib) }
    foreach ($sub in @('ucrt', 'shared', 'um', 'winrt')) {
        $incDir = Join-Path (Join-Path $sdkRoot 'include') $sub
        if (Test-Path -LiteralPath $incDir -PathType Container) { $incCandidates.Add($incDir) }
    }
    $flatRc = Join-Path $sdkRoot 'bin\rc.exe'
    if (Test-Path -LiteralPath $flatRc -PathType Leaf) { $pathCandidates.Add((Split-Path -Parent $flatRc)) }
}

# Repo-local extracted SDK libs (used by local offline builds).
$repoSdkLibs = Join-Path $repoRoot 'target\local-build\sdk-libs\c'
foreach ($sub in @('um\x64', 'ucrt\x64')) {
    $p = Join-Path $repoSdkLibs $sub
    if (Test-Path -LiteralPath $p -PathType Container) { $libCandidates.Add($p) }
}

Add-UniquePathEntries -EnvVarName 'LIB' -Candidates $libCandidates.ToArray() -Prepend
Add-UniquePathEntries -EnvVarName 'INCLUDE' -Candidates $incCandidates.ToArray() -Prepend
Add-UniquePathEntries -EnvVarName 'LIBPATH' -Candidates $libCandidates.ToArray() -Prepend
Add-UniquePathEntries -EnvVarName 'PATH' -Candidates $pathCandidates.ToArray() -Prepend

foreach ($requiredLib in @('libcmt.lib', 'libvcruntime.lib', 'ucrt.lib', 'kernel32.lib', 'advapi32.lib')) {
    if (-not (Test-LibAvailable $requiredLib)) {
        throw "MSVC/SDK library '$requiredLib' could not be found in LIB paths. Install Visual Studio Build Tools (C++ workload + Windows 10/11 SDK). Current LIB=$env:LIB"
    }
}
if (-not (Get-Command link.exe -ErrorAction SilentlyContinue) -and
    [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER)) {
    throw 'MSVC link.exe not found. Install Visual Studio Build Tools with the C++ workload.'
}

if ([string]::IsNullOrWhiteSpace($TargetDir)) {
    $effectiveTargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repoRoot 'target' }
} else {
    $effectiveTargetDir = $TargetDir
    $env:CARGO_TARGET_DIR = $TargetDir
}

Push-Location $repoRoot
try {
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        if (-not $ServiceOnly) {
            Write-Host '[build-windows-release] Building desktop release with +crt-static ...'
            & $cargoCmd rustc --release --locked -p aether-clash-desktop --bin aether-clash-desktop -- -C target-feature=+crt-static 2>&1 | ForEach-Object { Write-Host $_.ToString() }
            $dc = $LASTEXITCODE
            if ($dc -ne 0) { throw "cargo rustc (desktop, +crt-static) failed with exit code $dc" }
        }
        if (-not $DesktopOnly) {
            Write-Host '[build-windows-release] Building aether-service release with +crt-static ...'
            & $cargoCmd rustc --release --locked -p aether-service --bin aether-service -- -C target-feature=+crt-static 2>&1 | ForEach-Object { Write-Host $_.ToString() }
            $sc = $LASTEXITCODE
            if ($sc -ne 0) { throw "cargo rustc (aether-service, +crt-static) failed with exit code $sc" }
        }
    } finally {
        $ErrorActionPreference = $prevEap
    }
} finally {
    Pop-Location
}

$desktopExe = Join-Path $effectiveTargetDir 'release\aether-clash-desktop.exe'
$serviceExe = Join-Path $effectiveTargetDir 'release\aether-service.exe'

if (-not $ServiceOnly) { Assert-NoVcRuntimeImports -Path $desktopExe }
if (-not $DesktopOnly) { Assert-NoVcRuntimeImports -Path $serviceExe }

Write-Host '[build-windows-release] Static CRT build and PE dependency verification succeeded.'
