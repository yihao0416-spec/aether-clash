#Requires -Version 5.1
<#
.SYNOPSIS
    Build/stage a clean, verified Windows release package (zip + NSIS installer +
    SHA256SUMS.txt + latest.json) and optionally copy setup/zip into publish\.

.DESCRIPTION
    - Default tag comes from Cargo.toml [workspace.package] version ("v<version>").
      An explicit -Tag must be valid semver and match that version.
    - Release executables are ALWAYS taken from target\release (never publish\),
      verified to be non-empty MZ binaries with NO VCRUNTIME*/MSVCP* DLL imports
      (static CRT) and matching desktop ProductVersion.
    - Bundles the pinned mihomo core and 5 Geo databases (MetaCubeX/meta-rules-dat)
      under stage\data\{...5 Geo files...,cores\<ver>\{mihomo.exe,manifest.json}},
      matching scripts/installer.nsi and paths.rs portable data root.
    - Reads release notes from release-notes/<Tag>.md (same as CI) to populate
      latest.json highlights (purpose/features/fixes/improvements).
    - Enforces a strict 11-file whitelist before packaging (never user profiles,
      prefs, owner files, runtime caches, or extra core versions), runs offline
      mihomo config tests against the bundled Geo DBs, and verifies zip entries
      byte-for-byte against the staged files.
    - Only when building an installer (-not -SkipInstaller), runs
      scripts/prepare-webview.ps1 with NO arguments as a child process first
      (aborting on failure) and locates makensis in
      target\installer-tools\nsis\makensis.exe or on the system PATH.
    - When -OutDir is the default (<repo>\release-artifacts), also copies the
      installer and zip into <repo>\publish (or -PublishDir) for user testing
      without touching ANY user data files there. Custom -OutDir runs never touch
      <repo>\publish unless -PublishDir is explicitly passed.
      Use -SkipPublishCopy to disable the publish copy for default OutDir runs.
#>
[CmdletBinding()]
param(
    [string]$Tag = "",
    [string]$Repo = "yihao0416-spec/aether-clash",
    [switch]$SkipBuild,
    [switch]$FromTargetRelease,
    [switch]$SkipInstaller,
    [string]$OutDir = "",
    [string]$PublishDir = "",
    [switch]$SkipPublishCopy,
    [string]$ResourceCacheDir = "",
    [string]$LocalCoreAssetPath = "",
    [string]$GeoSourceDir = "",
    [switch]$Offline
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$tmpRoot = $null
$script:RunArtifactPaths = New-Object System.Collections.Generic.List[string]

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

function Assert-MzFile([string]$Path, [string]$Label) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "Missing ${Label}: $Path" }
    $item = Get-Item -LiteralPath $Path
    if ($item.Length -lt 1024) { throw "$Label is empty or truncated ($($item.Length) bytes): $Path" }
    $fs = [System.IO.File]::OpenRead($Path)
    try { $b0 = $fs.ReadByte(); $b1 = $fs.ReadByte() } finally { $fs.Dispose() }
    if ($b0 -ne 0x4D -or $b1 -ne 0x5A) { throw "$Label is not a PE executable (missing MZ): $Path" }
}

function Invoke-ChildScript([string]$ScriptPath, [string[]]$Arguments, [string]$Label) {
    if (-not (Test-Path -LiteralPath $ScriptPath -PathType Leaf)) {
        throw "$Label script not found: $ScriptPath"
    }
    # Use ProcessStartInfo instead of call operator so Windows PowerShell 5.1 never
    # turns a child's stderr lines into NativeCommandError (which $ErrorActionPreference
    # = 'Stop' would turn into a terminating error BEFORE $LASTEXITCODE is checked), and
    # always compute $LASTEXITCODE before formatting any string containing it.
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $script:PsExe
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

function Invoke-ProcessCapture([string]$ExePath, [string[]]$Arguments, [int]$TimeoutSec = 90, [string]$WorkingDir = '') {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $ExePath
    $argList = New-Object System.Collections.Generic.List[string]
    foreach ($a in $Arguments) {
        if ($a -match '[\s"]') {
            $escaped = [regex]::Replace($a, '(\\*)"', '$1$1\"')
            $escaped = [regex]::Replace($escaped, '(\\+)$', '$1$1')
            $argList.Add([string]::Concat([char]34, $escaped, [char]34))
        } else {
            $argList.Add($a)
        }
    }
    $psi.Arguments = ($argList -join ' ')
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    if ($WorkingDir -ne '') { $psi.WorkingDirectory = $WorkingDir }
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $psi
    try {
        [void]$p.Start()
        $outTask = $p.StandardOutput.ReadToEndAsync()
        $errTask = $p.StandardError.ReadToEndAsync()
        if (-not $p.WaitForExit($TimeoutSec * 1000)) {
            try { $p.Kill() } catch {}
            throw "Process timed out after ${TimeoutSec}s: $ExePath $($Arguments -join ' ')"
        }
        $stdout = $outTask.Result
        $stderr = $errTask.Result
        return [pscustomobject]@{ ExitCode = $p.ExitCode; StdOut = $stdout; StdErr = $stderr }
    } finally {
        $p.Dispose()
    }
}

function Get-WorkspaceVersion([string]$Root) {
    $cargoTomlPath = Join-Path $Root 'Cargo.toml'
    if (-not (Test-Path -LiteralPath $cargoTomlPath -PathType Leaf)) {
        throw "Missing Cargo.toml: $cargoTomlPath"
    }
    $cargoText = [IO.File]::ReadAllText($cargoTomlPath)
    $m = [regex]::Match($cargoText, '(?ms)^\[workspace\.package\](?:\r?\n(?!\[)[^\r\n]*)*')
    if (-not $m.Success) { throw 'Cargo.toml is missing [workspace.package] section' }
    $vm = [regex]::Match($m.Value, '(?m)^version\s*=\s*"([^"]+)"')
    if (-not $vm.Success) { throw 'Cargo.toml [workspace.package] has no version field' }
    $ver = $vm.Groups[1].Value.Trim()
    if ($ver -notmatch '^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$') {
        throw "Cargo.toml workspace version is not valid semver: '$ver'"
    }
    return $ver
}

function Assert-ManifestVersionsMatch([string]$Root, [string]$ExpectedVer) {
    $tauriPath = Join-Path $Root 'apps\desktop\src-tauri\tauri.conf.json'
    $pkgPath = Join-Path $Root 'apps\desktop\package.json'
    if (-not (Test-Path -LiteralPath $tauriPath -PathType Leaf)) { throw "Missing $tauriPath" }
    if (-not (Test-Path -LiteralPath $pkgPath -PathType Leaf)) { throw "Missing $pkgPath" }
    $tauriVer = [string](Get-Prop ([IO.File]::ReadAllText($tauriPath) | ConvertFrom-Json) 'version')
    $pkgVer = [string](Get-Prop ([IO.File]::ReadAllText($pkgPath) | ConvertFrom-Json) 'version')
    if ($tauriVer -ne $ExpectedVer -or $pkgVer -ne $ExpectedVer) {
        throw "Version mismatch across manifests: Cargo.toml=$ExpectedVer, tauri.conf.json=$tauriVer, package.json=$pkgVer"
    }
    $lockPath = Join-Path $Root 'Cargo.lock'
    if (Test-Path -LiteralPath $lockPath -PathType Leaf) {
        $lockText = [IO.File]::ReadAllText($lockPath)
        $pkgNames = @('aether-core', 'aether-sys', 'aether-service', 'aether-clash-desktop')
        foreach ($pn in $pkgNames) {
            $pm = [regex]::Match($lockText, '(?ms)\[\[package\]\]\s*name\s*=\s*"' + [regex]::Escape($pn) + '"\s*version\s*=\s*"([^"]+)"')
            if ($pm.Success -and $pm.Groups[1].Value -ne $ExpectedVer) {
                throw "Cargo.lock package $pn version $($pm.Groups[1].Value) does not match $ExpectedVer"
            }
        }
    }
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

function Build-FrontendDist([string]$DesktopDir) {
    Push-Location $DesktopDir
    try {
        $pnpmCmd = Get-Command pnpm -ErrorAction SilentlyContinue
        $hasPnpmLock = Test-Path -LiteralPath (Join-Path $DesktopDir 'pnpm-lock.yaml') -PathType Leaf
        if ($hasPnpmLock -and $pnpmCmd) {
            $ci = Invoke-NativeQuiet pnpm @('install', '--frozen-lockfile')
            if ($ci -ne 0) { throw "pnpm install --frozen-lockfile failed (exit $ci)" }
            $cb = Invoke-NativeQuiet pnpm @('run', 'build')
            if ($cb -ne 0) { throw "pnpm run build failed (exit $cb)" }
        } else {
            if ($hasPnpmLock) { Write-Warning 'pnpm not found on PATH; falling back to npm.' }
            if (Test-Path -LiteralPath (Join-Path $DesktopDir 'package-lock.json') -PathType Leaf) {
                $ci = Invoke-NativeQuiet npm @('ci', '--no-audit', '--no-fund')
                if ($ci -ne 0) { throw "npm ci failed (exit $ci)" }
            } else {
                $ci = Invoke-NativeQuiet npm @('install', '--no-audit', '--no-fund')
                if ($ci -ne 0) { throw "npm install failed (exit $ci)" }
            }
            $cb = Invoke-NativeQuiet npm @('run', 'build')
            if ($cb -ne 0) { throw "npm run build failed (exit $cb)" }
        }
    } finally {
        Pop-Location
    }
}

function Assert-EmbeddedAssets([string]$DistIndex, [string]$ExePath) {
    if (-not (Test-Path -LiteralPath $DistIndex -PathType Leaf)) {
        throw "Frontend dist index missing: $DistIndex"
    }
    $html = Get-Content -LiteralPath $DistIndex -Raw
    $assets = @([regex]::Matches($html, 'assets/[A-Za-z0-9._-]+\.(?:js|css)') | ForEach-Object { $_.Value } | Sort-Object -Unique)
    if ($assets.Count -eq 0) { throw "No hashed assets/*.js or assets/*.css found in $DistIndex" }
    $haystack = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($ExePath))
    foreach ($asset in $assets) {
        $fn = Split-Path -Leaf $asset
        if ($haystack.IndexOf($fn, [System.StringComparison]::Ordinal) -lt 0) {
            throw "Missing embedded frontend asset '$fn' in $ExePath (custom-protocol not enabled?)"
        }
    }
    Write-Host "  Verified embedded frontend assets: $($assets -join ', ')"
}

function Get-RelativePathSlash([string]$BaseDir, [string]$FullPath) {
    $baseUri = New-Object System.Uri(($BaseDir.TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar))
    $pathUri = New-Object System.Uri($FullPath)
    return [Uri]::UnescapeDataString($baseUri.MakeRelativeUri($pathUri).ToString()).Replace('\', '/')
}

function Get-StageSnapshot([string]$StageDir) {
    $snap = [ordered]@{}
    foreach ($f in @(Get-ChildItem -LiteralPath $StageDir -Recurse -Force -File | Sort-Object FullName)) {
        $rel = Get-RelativePathSlash $StageDir $f.FullName
        $snap[$rel] = Get-Sha256Lower $f.FullName
    }
    return $snap
}

function Assert-StageSnapshotUnchanged([string]$StageDir, $BeforeSnap, [string]$Context) {
    $after = Get-StageSnapshot $StageDir
    if ($BeforeSnap.Count -ne $after.Count) { throw "$Context modified staged file count ($($BeforeSnap.Count) -> $($after.Count))" }
    foreach ($k in $BeforeSnap.Keys) {
        if (-not $after.Contains($k) -or $after[$k] -ne $BeforeSnap[$k]) {
            throw "$Context modified staged file '$k'"
        }
    }
}

function Find-Makensis([string]$Root) {
    $candidates = New-Object System.Collections.Generic.List[string]
    $candidates.Add((Join-Path $Root 'target\installer-tools\nsis\makensis.exe'))
    $cmd = Get-Command makensis -ErrorAction SilentlyContinue
    if ($null -ne $cmd -and -not [string]::IsNullOrWhiteSpace($cmd.Source)) { $candidates.Add($cmd.Source) }
    $candidates.Add('C:\Program Files (x86)\NSIS\makensis.exe')
    $candidates.Add('C:\Program Files\NSIS\makensis.exe')
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $candidates.Add((Join-Path $env:LOCALAPPDATA 'Programs\NSIS\makensis.exe'))
    }
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c -PathType Leaf) { return $c }
    }
    return $null
}

try {
    $repoRoot = Split-Path -Parent $PSScriptRoot
    $script:PsExe = (Get-Process -Id $PID).Path
    if ([string]::IsNullOrWhiteSpace($script:PsExe) -or ([IO.Path]::GetFileNameWithoutExtension($script:PsExe) -notmatch '^(powershell|pwsh)$')) {
        $script:PsExe = 'powershell.exe'
    }
    . (Join-Path $PSScriptRoot 'release-pe-lib.ps1')

    # 1. Version, tag and repository validation (before touching builds or outputs).
    $manifestVer = Get-WorkspaceVersion $repoRoot
    Assert-ManifestVersionsMatch $repoRoot $manifestVer

    if ([string]::IsNullOrWhiteSpace($Tag)) {
        $Tag = "v$manifestVer"
        $ver = $manifestVer
    } else {
        $tm = [regex]::Match($Tag.Trim(), '^(?i:v)?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)$')
        if (-not $tm.Success) { throw "Invalid release tag '$Tag' (expected vX.Y.Z or X.Y.Z)" }
        $ver = $tm.Groups[1].Value
        $Tag = "v$ver"
    }
    if ($ver -ne $manifestVer) {
        throw "Tag version '$Tag' does not match repository version '$manifestVer' (Cargo.toml / tauri.conf.json / package.json)"
    }
    if ($Repo -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$' -or $Repo.Contains('..')) {
        throw "Invalid -Repo '$Repo' (expected owner/name)"
    }
    Write-Host "Release version: $ver (tag $Tag)"

    # Lock pins read up front so missing locks block before any staging happens.
    $coresLockPath = Join-Path $repoRoot 'cores.lock.json'
    $resLockPath = Join-Path $PSScriptRoot 'release-resources.lock.json'
    if (-not (Test-Path -LiteralPath $coresLockPath -PathType Leaf)) { throw 'Missing cores.lock.json' }
    if (-not (Test-Path -LiteralPath $resLockPath -PathType Leaf)) { throw 'Missing release-resources.lock.json' }
    $coresLock = [IO.File]::ReadAllText($coresLockPath) | ConvertFrom-Json
    $resLock = [IO.File]::ReadAllText($resLockPath) | ConvertFrom-Json
    $coreVer = [string](Get-Prop $coresLock 'version')
    if ($coreVer -notmatch '^v\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?$') { throw "Invalid core version in cores.lock.json: '$coreVer'" }
    $coreEntry = @(@(Get-Prop $coresLock 'assets') | Where-Object { [string](Get-Prop $_ 'platform') -ceq 'windows-x86_64' })
    if ($coreEntry.Count -ne 1) { throw 'cores.lock.json must define windows-x86_64 exactly once' }
    $coreArchiveSha = ([string](Get-Prop $coreEntry[0] 'sha256')).ToLowerInvariant()
    $coreAssetName = [string](Get-Prop $coreEntry[0] 'asset')
    if ($coreArchiveSha -notmatch '^[0-9a-f]{64}$' -or [string]::IsNullOrWhiteSpace($coreAssetName)) {
        throw 'cores.lock.json windows-x86_64 asset/sha256 is missing or unpinned'
    }
    $corePin = Get-Prop $resLock 'core'
    if (([string](Get-Prop $corePin 'asset')) -cne $coreAssetName -or
        ([string](Get-Prop $corePin 'archive_sha256')).ToLowerInvariant() -ne $coreArchiveSha) {
        throw 'release-resources.lock.json core asset/archive_sha256 does not match cores.lock.json'
    }
    $coreBinSha = ([string](Get-Prop $corePin 'binary_sha256')).ToLowerInvariant()
    $coreBinSize = 0L
    if ($coreBinSha -notmatch '^[0-9a-f]{64}$' -or
        -not [long]::TryParse([string](Get-Prop $corePin 'binary_size'), [ref]$coreBinSize)) {
        throw 'Invalid core binary pin in release-resources.lock.json'
    }

    $defaultOutDir = Join-Path $repoRoot 'release-artifacts'
    $useDefaultOut = [string]::IsNullOrWhiteSpace($OutDir)
    if ($useDefaultOut) { $OutDir = $defaultOutDir }
    $outDirFull = [IO.Path]::GetFullPath($OutDir)

    $defaultPublishFull = [IO.Path]::GetFullPath((Join-Path $repoRoot 'publish'))
    if ([string]::IsNullOrWhiteSpace($PublishDir)) {
        if ($useDefaultOut -and -not $SkipPublishCopy) {
            $PublishDir = $defaultPublishFull
        } else {
            $PublishDir = ''
        }
    } elseif (-not $SkipPublishCopy) {
        $PublishDir = [IO.Path]::GetFullPath($PublishDir)
    } else {
        $PublishDir = ''
    }

    # Guard against catastrophic -OutDir paths.
    $forbiddenOuts = @(
        [IO.Path]::GetPathRoot($outDirFull).TrimEnd('\'),
        $repoRoot.TrimEnd('\'),
        $defaultPublishFull.TrimEnd('\'),
        [IO.Path]::GetFullPath((Join-Path $repoRoot 'data')).TrimEnd('\'),
        [Environment]::GetFolderPath('UserProfile').TrimEnd('\')
    ) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
    if ($outDirFull.TrimEnd('\') -in $forbiddenOuts) {
        throw "Refusing unsafe -OutDir path: $outDirFull"
    }
    if ($PublishDir -ne '') {
        $pubFullNorm = [IO.Path]::GetFullPath($PublishDir).TrimEnd('\')
        if ($pubFullNorm -in @([IO.Path]::GetPathRoot($pubFullNorm).TrimEnd('\'), $repoRoot.TrimEnd('\'))) {
            throw "Refusing unsafe -PublishDir path: $PublishDir"
        }
    }

    $stageDir = Join-Path $outDirFull 'AetherClash-win-x64'
    if ((Split-Path -Parent $stageDir) -ne $outDirFull -or (Split-Path -Leaf $stageDir) -cne 'AetherClash-win-x64') {
        throw "Stage directory safety check failed: $stageDir"
    }

    $ResourceCacheDir = if ([string]::IsNullOrWhiteSpace($ResourceCacheDir)) { Join-Path $repoRoot 'target\release-cache' } else { [IO.Path]::GetFullPath($ResourceCacheDir) }
    $tmpRoot = Join-Path ([IO.Path]::GetTempPath()) ('aether-pkg-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmpRoot -Force | Out-Null
    if (Test-Path -LiteralPath $outDirFull -PathType Container) {
        foreach ($stale in @('latest.json', 'SHA256SUMS.txt')) {
            $sp = Join-Path $outDirFull $stale
            if (Test-Path -LiteralPath $sp -PathType Leaf) { Remove-Item -LiteralPath $sp -Force }
        }
        foreach ($pattern in @('AetherClash-*.zip', 'AetherClash-*-setup.exe')) {
            foreach ($f in @(Get-ChildItem -LiteralPath $outDirFull -Filter $pattern -File -ErrorAction SilentlyContinue)) {
                Remove-Item -LiteralPath $f.FullName -Force
            }
        }
        $zipNameOld = Join-Path $outDirFull 'AetherClash-win-x64.zip'
        if (Test-Path -LiteralPath $zipNameOld -PathType Leaf) { Remove-Item -LiteralPath $zipNameOld -Force }
    }

    # 2. Build (or reuse freshly verified) release executables.
    if (-not $SkipBuild) {
        if ($FromTargetRelease) {
            Write-Host '[1/6] Building frontend + release binaries (+crt-static, leaving publish/ untouched by build)...'
            Build-FrontendDist (Join-Path $repoRoot 'apps\desktop')
            Invoke-ChildScript (Join-Path $PSScriptRoot 'build-windows-release.ps1') @() 'build-windows-release.ps1'
        } else {
            Write-Host '[1/6] Running scripts/build-publish.ps1 ...'
            $bpArgs = @('-CacheDir', $ResourceCacheDir)
            if ($LocalCoreAssetPath -ne '') { $bpArgs += @('-LocalCoreAssetPath', $LocalCoreAssetPath) }
            if ($GeoSourceDir -ne '') { $bpArgs += @('-GeoSourceDir', $GeoSourceDir) }
            if ($Offline) { $bpArgs += '-Offline' }
            Invoke-ChildScript (Join-Path $PSScriptRoot 'build-publish.ps1') $bpArgs 'build-publish.ps1'
        }
    } else {
        Write-Host '[1/6] Skipping build (-SkipBuild); validating target/release binaries...'
    }

    $desktopExe = Join-Path $repoRoot 'target\release\aether-clash-desktop.exe'
    $serviceExe = Join-Path $repoRoot 'target\release\aether-service.exe'
    Assert-MzFile $desktopExe 'desktop release binary'
    Assert-MzFile $serviceExe 'service release binary'
    Assert-NoVcRuntimeImports $desktopExe
    Assert-NoVcRuntimeImports $serviceExe

    $pv = (Get-Item -LiteralPath $desktopExe).VersionInfo.ProductVersion
    if (-not [string]::IsNullOrWhiteSpace($pv)) {
        $pvNorm = $pv.Trim().TrimStart('v', 'V')
        if ($pvNorm -ne $ver) {
            throw "Desktop exe ProductVersion '$pv' does not match release version '$ver'"
        }
    }
    if (-not $SkipBuild) {
        Assert-EmbeddedAssets (Join-Path $repoRoot 'apps\desktop\dist\index.html') $desktopExe
    }

    # 3. Clean stage & stale manifests, copy executables + legal notices.
    Write-Host "[2/6] Staging clean release payload in $stageDir ..."
    if (Test-Path -LiteralPath $stageDir -PathType Container) {
        Remove-Item -LiteralPath $stageDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

    Copy-Item -LiteralPath $desktopExe -Destination (Join-Path $stageDir 'AetherClash.exe') -Force
    Copy-Item -LiteralPath $serviceExe -Destination (Join-Path $stageDir 'aether-service.exe') -Force
    foreach ($doc in @('LICENSE', 'THIRD-PARTY-NOTICES.md')) {
        $srcDoc = Join-Path $repoRoot $doc
        if (-not (Test-Path -LiteralPath $srcDoc -PathType Leaf)) { throw "Required document missing: $srcDoc" }
        Copy-Item -LiteralPath $srcDoc -Destination (Join-Path $stageDir $doc) -Force
    }

    $stageDataDir = Join-Path $stageDir 'data'
    New-Item -ItemType Directory -Force -Path $stageDataDir | Out-Null

    $coreArgs = @('-Platform', 'windows-x86_64', '-DestRoot', $stageDataDir, '-RequireBinaryPin', '-CacheDir', (Join-Path $ResourceCacheDir 'core'))
    if ($LocalCoreAssetPath -ne '') { $coreArgs += @('-LocalAssetPath', $LocalCoreAssetPath) }
    if ($Offline) { $coreArgs += '-Offline' }
    Invoke-ChildScript (Join-Path $PSScriptRoot 'fetch-core.ps1') $coreArgs 'fetch-core.ps1'

    $geoArgs = @('-DestDir', $stageDataDir, '-CacheDir', (Join-Path $ResourceCacheDir 'geo'))
    if ($GeoSourceDir -ne '') { $geoArgs += @('-LocalSourceDir', $GeoSourceDir) }
    if ($Offline) { $geoArgs += '-Offline' }
    Invoke-ChildScript (Join-Path $PSScriptRoot 'fetch-geo.ps1') $geoArgs 'fetch-geo.ps1'

    # 4. Strict whitelist + cryptographic + offline functional verification.
    Write-Host '[3/6] Verifying whitelist, pinned hashes and offline mihomo config load...'
    $geoEntries = @((Get-Prop (Get-Prop $resLock 'geo') 'files'))
    if ($geoEntries.Count -ne 5) { throw 'Expected exactly 5 geo files in release-resources.lock.json' }
    $expectedFiles = New-Object System.Collections.Generic.HashSet[string] ([StringComparer]::Ordinal)
    foreach ($f in @('AetherClash.exe', 'aether-service.exe', 'LICENSE', 'THIRD-PARTY-NOTICES.md',
                     "data/cores/$coreVer/mihomo.exe", "data/cores/$coreVer/manifest.json")) {
        [void]$expectedFiles.Add($f)
    }
    foreach ($g in $geoEntries) {
        [void]$expectedFiles.Add('data/' + [string](Get-Prop $g 'name'))
    }

    $allItems = @(Get-ChildItem -LiteralPath $stageDir -Recurse -Force)
    foreach ($it in $allItems) {
        if (($it.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "Reparse point / symlink found in stage: $($it.FullName)"
        }
    }
    $actualFiles = @(Get-ChildItem -LiteralPath $stageDir -Recurse -Force -File)
    $actualRel = @($actualFiles | ForEach-Object { Get-RelativePathSlash $stageDir $_.FullName })
    foreach ($rel in $actualRel) {
        if (-not $expectedFiles.Contains($rel)) {
            throw "Refusing to package unexpected file in stage: '$rel' (only whitelisted release files and pinned resources are allowed)"
        }
    }
    foreach ($exp in $expectedFiles) {
        if ($actualRel -cnotcontains $exp) {
            throw "Missing required release file in stage: '$exp'"
        }
    }
    if ($actualFiles.Count -ne 11 -or $expectedFiles.Count -ne 11) {
        throw "Stage file count mismatch (expected 11, got $($actualFiles.Count))"
    }
    $allowedDirs = @('data', 'data/cores', "data/cores/$coreVer")
    foreach ($d in @(Get-ChildItem -LiteralPath $stageDir -Recurse -Force -Directory)) {
        $dRel = Get-RelativePathSlash $stageDir $d.FullName
        if ($allowedDirs -cnotcontains $dRel) {
            throw "Unexpected directory in stage: '$dRel'"
        }
    }

    # Independent Geo hash/size re-verification.
    foreach ($g in $geoEntries) {
        $gName = [string](Get-Prop $g 'name')
        $gSize = 0L
        if (-not [long]::TryParse([string](Get-Prop $g 'size'), [ref]$gSize)) { throw "Bad size pin for $gName" }
        $gSha = ([string](Get-Prop $g 'sha256')).ToLowerInvariant()
        $gPath = Join-Path $stageDataDir $gName
        if ((Get-Item -LiteralPath $gPath).Length -ne $gSize -or (Get-Sha256Lower $gPath) -ne $gSha) {
            throw "Geo database pin verification failed in stage: $gName"
        }
    }

    $coreBinPath = Join-Path (Join-Path (Join-Path $stageDataDir 'cores') $coreVer) 'mihomo.exe'
    Assert-MzFile $coreBinPath 'bundled mihomo core'
    if ((Get-Item -LiteralPath $coreBinPath).Length -ne $coreBinSize -or (Get-Sha256Lower $coreBinPath) -ne $coreBinSha) {
        throw 'Bundled mihomo.exe does not match binary pin in release-resources.lock.json'
    }
    $coreManifestPath = Join-Path (Join-Path (Join-Path $stageDataDir 'cores') $coreVer) 'manifest.json'
    $coreManifest = [IO.File]::ReadAllText($coreManifestPath) | ConvertFrom-Json
    if ([string](Get-Prop $coreManifest 'version') -cne $coreVer -or
        ([string](Get-Prop $coreManifest 'sha256')).ToLowerInvariant() -ne $coreArchiveSha -or
        ([string](Get-Prop $coreManifest 'asset')) -cne $coreAssetName -or
        ([string](Get-Prop $coreManifest 'binarySha256')).ToLowerInvariant() -ne $coreBinSha) {
        throw 'Bundled core manifest.json does not match cores.lock.json / release-resources.lock.json'
    }

    $beforeSmokeSnap = Get-StageSnapshot $stageDir

    $probe = Invoke-ProcessCapture $coreBinPath @('-v') 20 $tmpRoot
    if ($probe.ExitCode -ne 0 -or ($probe.StdOut + $probe.StdErr) -notmatch [regex]::Escape($coreVer.TrimStart('v'))) {
        throw "Bundled mihomo.exe -v failed or wrong version: $($probe.StdOut) $($probe.StdErr)"
    }

    # Run mihomo -t on an isolated copy of the staged Geo DBs so nothing can be written into stage.
    foreach ($geodataMode in @('false', 'true')) {
        $runDir = Join-Path $tmpRoot ('smoke-' + $geodataMode)
        New-Item -ItemType Directory -Path $runDir -Force | Out-Null
        foreach ($g in $geoEntries) {
            $gName = [string](Get-Prop $g 'name')
            Copy-Item -LiteralPath (Join-Path $stageDataDir $gName) -Destination (Join-Path $runDir $gName) -Force
        }
        $cfgPath = Join-Path $tmpRoot ('smoke-config-' + $geodataMode + '.yaml')
        $cfgText = @"
mode: rule
log-level: info
geo-auto-update: false
geodata-mode: $geodataMode
geox-url:
  geoip: "https://127.0.0.1:1/geoip.dat"
  mmdb: "https://127.0.0.1:1/geoip.metadb"
  asn: "https://127.0.0.1:1/ASN.mmdb"
  geosite: "https://127.0.0.1:1/geosite.dat"
rules:
  - GEOSITE,cn,DIRECT
  - GEOIP,CN,DIRECT
  - IP-ASN,13335,DIRECT
  - MATCH,DIRECT
"@
        [IO.File]::WriteAllText($cfgPath, $cfgText, (New-Object Text.UTF8Encoding($false)))
        $testRun = Invoke-ProcessCapture $coreBinPath @('-t', '-d', $runDir, '-f', $cfgPath) 90 $tmpRoot
        if ($testRun.ExitCode -ne 0) {
            throw "Bundled mihomo failed offline config test (geodata-mode=$geodataMode, exit $($testRun.ExitCode)): $($testRun.StdOut) $($testRun.StdErr)"
        }
    }
    Assert-StageSnapshotUnchanged $stageDir $beforeSmokeSnap 'mihomo smoke test'

    # 5. Create and verify portable zip.
    Write-Host '[4/6] Creating and verifying AetherClash-win-x64.zip...'
    $assetName = 'AetherClash-win-x64.zip'
    $zipPath = Join-Path $outDirFull $assetName
    $script:RunArtifactPaths.Add($zipPath)
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    if (Test-Path -LiteralPath $zipPath -PathType Leaf) { Remove-Item -LiteralPath $zipPath -Force }
    $zipOut = [System.IO.Compression.ZipFile]::Open($zipPath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        $sortedRel = @($expectedFiles) | Sort-Object
        foreach ($rel in $sortedRel) {
            $srcFile = Join-Path $stageDir ($rel.Replace('/', [char]92))
            [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $zipOut, $srcFile, $rel, [System.IO.Compression.CompressionLevel]::Optimal)
        }
    } finally {
        $zipOut.Dispose()
    }

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        $seenZip = New-Object System.Collections.Generic.HashSet[string] ([StringComparer]::Ordinal)
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try {
            foreach ($entry in $zip.Entries) {
                $rawName = $entry.FullName.Replace('\', '/')
                if ($rawName.StartsWith('/') -or $rawName.Contains(':') -or $rawName.Split('/') -contains '..') {
                    throw "Unsafe zip entry path: '$rawName'"
                }
                if ($rawName.EndsWith('/')) { continue }
                if (-not $expectedFiles.Contains($rawName)) {
                    throw "Unexpected file in zip archive: '$rawName'"
                }
                if (-not $seenZip.Add($rawName)) { throw "Duplicate zip entry: '$rawName'" }
                $es = $entry.Open()
                try { $entryHash = ([BitConverter]::ToString($sha.ComputeHash($es))).Replace('-', '').ToLowerInvariant() }
                finally { $es.Dispose() }
                $diskHash = Get-Sha256Lower (Join-Path $stageDir ($rawName.Replace('/', '\')))
                if ($entryHash -ne $diskHash) { throw "Zip entry content differs from staged file: '$rawName'" }
            }
        } finally {
            $sha.Dispose()
        }
        if ($seenZip.Count -ne $expectedFiles.Count) {
            throw "Zip entry count mismatch (expected $($expectedFiles.Count), got $($seenZip.Count))"
        }
    } finally {
        $zip.Dispose()
    }

    $zipHash = Get-Sha256Lower $zipPath
    $zipSize = (Get-Item -LiteralPath $zipPath).Length

    # 6. Installer (only when requested): prepare-webview first, then makensis.
    $installerAssetName = $null
    $installerPath = $null
    $installerHash = $null
    $installerSize = $null

    if (-not $SkipInstaller) {
        Write-Host '[5/6] Preparing WebView2 offline runtime (no arguments) ...'
        $prepareWebview = Join-Path $PSScriptRoot 'prepare-webview.ps1'
        Invoke-ChildScript $prepareWebview @() 'prepare-webview.ps1'
        $webviewInstaller = Join-Path $repoRoot 'target\installer-tools\MicrosoftEdgeWebView2RuntimeInstallerX64.exe'
        if (-not (Test-Path -LiteralPath $webviewInstaller -PathType Leaf)) {
            throw "prepare-webview.ps1 succeeded but WebView2 installer is missing: $webviewInstaller"
        }
        if ((Get-Item -LiteralPath $webviewInstaller).Length -le 0) {
            throw "WebView2 installer is empty (0 bytes): $webviewInstaller"
        }

        Write-Host 'Building NSIS installer...'
        $makensis = Find-Makensis $repoRoot
        if (-not $makensis) {
            throw "makensis.exe not found (checked target\installer-tools\nsis\makensis.exe, PATH, Program Files). Pass -SkipInstaller to build zip only."
        }
        $viM = [regex]::Match($ver, '^(\d+)\.(\d+)\.(\d+)')
        if (-not $viM.Success) { throw "Cannot derive VI_VERSION from '$ver'" }
        $v1 = [int]$viM.Groups[1].Value; $v2 = [int]$viM.Groups[2].Value; $v3 = [int]$viM.Groups[3].Value
        if ($v1 -gt 65535 -or $v2 -gt 65535 -or $v3 -gt 65535) { throw "Version segments exceed 65535 for VI_VERSION: $ver" }
        $viVer = "{0}.{1}.{2}.0" -f $v1, $v2, $v3

        $nsiScript = Join-Path $PSScriptRoot 'installer.nsi'
        if (-not (Test-Path -LiteralPath $nsiScript -PathType Leaf)) { throw "Missing installer.nsi: $nsiScript" }
        $iconFile = Join-Path $repoRoot 'apps\desktop\src-tauri\icons\icon.ico'
        $installerAssetName = "AetherClash-$ver-setup.exe"
        $installerPath = Join-Path $outDirFull $installerAssetName
        $script:RunArtifactPaths.Add($installerPath)
        if (Test-Path -LiteralPath $installerPath) { Remove-Item -LiteralPath $installerPath -Force }

        $stageBeforeNsis = Get-StageSnapshot $stageDir
        & $makensis '/INPUTCHARSET' 'UTF8' ("/DAPP_VERSION=$ver") ("/DVI_VERSION=$viVer") ("/DSTAGE_DIR=$stageDir") ("/DICON_FILE=$iconFile") ("/DOUT_FILE=$installerPath") $nsiScript
        $nsisExit = $LASTEXITCODE
        Assert-StageSnapshotUnchanged $stageDir $stageBeforeNsis 'NSIS'
        if ($nsisExit -ne 0 -or -not (Test-Path -LiteralPath $installerPath -PathType Leaf) -or (Get-Item -LiteralPath $installerPath).Length -lt 1024) {
            if (Test-Path -LiteralPath $installerPath -PathType Leaf) {
                Remove-Item -LiteralPath $installerPath -Force -ErrorAction SilentlyContinue
            }
            throw "NSIS installer build failed (exit $nsisExit, or missing/empty output): $installerPath"
        }
        Assert-MzFile $installerPath 'NSIS installer'

        $installerHash = Get-Sha256Lower $installerPath
        $installerSize = (Get-Item -LiteralPath $installerPath).Length
    } else {
        Write-Host '[5/6] Skipping NSIS installer (-SkipInstaller); prepare-webview.ps1 not invoked.'
    }

    # Manifest + SHA256SUMS written last, then re-read and self-verified.
    Write-Host '[6/6] Generating and verifying latest.json and SHA256SUMS.txt...'
    $notesDir = Join-Path $repoRoot 'release-notes'
    $notesPath = Join-Path $notesDir ($Tag + '.md')
    $notes = if (Test-Path -LiteralPath $notesPath -PathType Leaf) {
        # Use .NET UTF8 explicitly (handles both BOM and BOM-less UTF-8 identically in PS5.1 and PS7).
        [System.IO.File]::ReadAllText($notesPath, [System.Text.Encoding]::UTF8)
    } else {
        "Aether Clash $Tag"
    }

    $purposeLines = New-Object System.Collections.Generic.List[string]
    $features = New-Object System.Collections.Generic.List[string]
    $fixes = New-Object System.Collections.Generic.List[string]
    $improvements = New-Object System.Collections.Generic.List[string]
    $section = ''
    $lf = [string][char]10
    $secPurpose = -join ([char[]](0x66F4,0x65B0,0x76EE,0x7684))
    $secFeatures = -join ([char[]](0x65B0,0x589E,0x529F,0x80FD))
    $secFixes = -join ([char[]](0x95EE,0x9898,0x4FEE,0x590D))
    $secImprovements = -join ([char[]](0x4F53,0x9A8C,0x4F18,0x5316))
    $bulletChars = @([char]0x002D, [char]0x002A, [char]0x2022)
        foreach ($rawLine in (($notes.Replace([char]13, $lf)) -split $lf)) {
        $line = $rawLine.Trim()
        if ($line.StartsWith('## ')) { $section = $line.Substring(3).Trim(); continue }
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        if ($section -eq $secPurpose) { $purposeLines.Add($line); continue }
        if ($line.Length -gt 2 -and ($bulletChars -contains $line[0]) -and $line[1] -eq ' ') {
            $item = $line.Substring(2).Trim()
            if ($section -eq $secFeatures) { $features.Add($item) }
            elseif ($section -eq $secFixes) { $fixes.Add($item) }
            elseif ($section -eq $secImprovements) { $improvements.Add($item) }
        }
    }

    $manifest = [ordered]@{
        version     = $ver
        tag         = $Tag
        publishedAt = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        notes       = $notes.Trim()
        releaseUrl  = "https://github.com/$Repo/releases/tag/$Tag"
        assetName   = $assetName
        downloadUrl = "https://github.com/$Repo/releases/download/$Tag/$assetName"
        sha256      = $zipHash
        size        = $zipSize
        highlights  = [ordered]@{
            purpose      = ($purposeLines -join $lf)
            features     = @($features)
            fixes        = @($fixes)
            improvements = @($improvements)
        }
    }
    if ($installerAssetName -and $installerHash) {
        $manifest['installerAssetName'] = $installerAssetName
        $manifest['installerDownloadUrl'] = "https://github.com/$Repo/releases/download/$Tag/$installerAssetName"
        $manifest['installerSha256'] = $installerHash
        $manifest['installerSize'] = $installerSize
    }

    $latestPath = Join-Path $outDirFull 'latest.json'
    $script:RunArtifactPaths.Add($latestPath)
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($latestPath, ($manifest | ConvertTo-Json -Depth 5), $utf8NoBom)
    $latestHash = Get-Sha256Lower $latestPath

    $sumLines = New-Object System.Collections.Generic.List[string]
    $sumLines.Add("$zipHash  $assetName")
    if ($installerAssetName -and $installerHash) { $sumLines.Add("$installerHash  $installerAssetName") }
    $sumLines.Add("$latestHash  latest.json")
    $sumsPath = Join-Path $outDirFull 'SHA256SUMS.txt'
    $script:RunArtifactPaths.Add($sumsPath)
    $crlf = [string][char]13 + [string][char]10
    [System.IO.File]::WriteAllText($sumsPath, (($sumLines -join $crlf) + $crlf), [System.Text.Encoding]::ASCII)

    # Self-verify manifests & sums.
    $reRead = [IO.File]::ReadAllText($latestPath, [System.Text.Encoding]::UTF8) | ConvertFrom-Json
    if ([string](Get-Prop $reRead 'version') -ne $ver -or [string](Get-Prop $reRead 'tag') -ne $Tag -or
        [string](Get-Prop $reRead 'sha256') -ne $zipHash -or [int64](Get-Prop $reRead 'size') -ne $zipSize) {
        throw 'latest.json self-verification failed'
    }
    $hl = Get-Prop $reRead 'highlights'
    if (Test-Path -LiteralPath $notesPath -PathType Leaf) {
        if ($null -eq $hl -or [string]::IsNullOrWhiteSpace([string](Get-Prop $hl 'purpose')) -or
            @((Get-Prop $hl 'features')).Count -eq 0) {
            throw "latest.json highlights parsing failed for $notesPath (expected non-empty purpose/features)"
        }
    }
    foreach ($line in @([IO.File]::ReadAllLines($sumsPath))) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        $m = [regex]::Match($line, '^([0-9a-f]{64})  ([A-Za-z0-9._-]+)$')
        if (-not $m.Success) { throw "Malformed SHA256SUMS.txt line: '$line'" }
        $namedPath = Join-Path $outDirFull $m.Groups[2].Value
        if (-not (Test-Path -LiteralPath $namedPath -PathType Leaf) -or (Get-Sha256Lower $namedPath) -ne $m.Groups[1].Value) {
            throw "SHA256SUMS.txt verification failed for $($m.Groups[2].Value)"
        }
    }

    # Copy setup + zip to publish (or explicit -PublishDir) for user testing WITHOUT touching user data.
    if ($PublishDir -ne '') {
        $pubFull = [IO.Path]::GetFullPath($PublishDir).TrimEnd('\')
        $outFullNorm = $outDirFull.TrimEnd('\')
        if ($pubFull -ieq $repoRoot.TrimEnd('\') -or $pubFull -ieq (Join-Path $repoRoot 'data').TrimEnd('\')) {
            throw "Refusing to copy release artifacts into protected directory: $pubFull"
        }
        if ($pubFull -ine $outFullNorm) {
            if (-not (Test-Path -LiteralPath $pubFull -PathType Container)) {
                New-Item -ItemType Directory -Force -Path $pubFull | Out-Null
            }
            $toCopy = @($zipPath)
            if ($installerPath -and (Test-Path -LiteralPath $installerPath -PathType Leaf)) { $toCopy += $installerPath }
            foreach ($src in $toCopy) {
                $dst = Join-Path $pubFull (Split-Path -Leaf $src)
                $tmpDst = Join-Path $pubFull ('.release-copy-' + [Guid]::NewGuid().ToString('N') + '.tmp')
                try {
                    Copy-Item -LiteralPath $src -Destination $tmpDst -Force
                    Move-Item -LiteralPath $tmpDst -Destination $dst -Force
                } finally {
                    if (Test-Path -LiteralPath $tmpDst -PathType Leaf) { Remove-Item -LiteralPath $tmpDst -Force -ErrorAction SilentlyContinue }
                }
                Write-Host "Copied release artifact for testing -> $dst"
            }
        }
    }

    Write-Host "Release artifacts ready in $outDirFull"
    $artifactPaths = @($zipPath, $latestPath, $sumsPath)
    if ($installerPath) { $artifactPaths = @($installerPath) + $artifactPaths }
    Get-Item -LiteralPath $artifactPaths |
        Select-Object Name, Length, LastWriteTime |
        Format-Table -AutoSize | Out-Host
    exit 0
} catch {
    foreach ($partial in @($script:RunArtifactPaths.ToArray())) {
        if (-not [string]::IsNullOrWhiteSpace($partial) -and (Test-Path -LiteralPath $partial -PathType Leaf)) {
            Remove-Item -LiteralPath $partial -Force -ErrorAction SilentlyContinue
        }
    }
    [Console]::Error.WriteLine("package-release.ps1 failed: $($_.Exception.Message)")
    exit 1
} finally {
    if ($null -ne $tmpRoot -and (Test-Path -LiteralPath $tmpRoot -PathType Container)) {
        Remove-Item -LiteralPath $tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
