#Requires -Version 5.1
<#
.SYNOPSIS
    Regression tests for release packaging, resource fetching and static CRT checks.
.DESCRIPTION
    Isolated regression suite. Every fixture lives under target\release-tests\run-<guid>
    and is cleaned up afterwards. NEVER touches real release-artifacts/, publish/, data/,
    or target/release/. Run from repository root with PS5.1 or PS7.
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$testRoot = Join-Path $repoRoot ('target\release-tests\run-' + [Guid]::NewGuid().ToString('N'))

$psExe = (Get-Process -Id $PID).Path
if ([string]::IsNullOrWhiteSpace($psExe)) { $psExe = 'powershell.exe' }
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:Passed = 0
$script:Failed = 0
$script:Failures = New-Object System.Collections.Generic.List[string]

function Remove-SafeTree([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path) -or -not (Test-Path -LiteralPath $Path)) { return }
    $full = [IO.Path]::GetFullPath($Path).TrimEnd('\')
    $rootFull = [IO.Path]::GetFullPath($testRoot).TrimEnd('\')
    if ($full -ne $rootFull -and -not $full.StartsWith($rootFull + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to delete outside test root: $full"
    }
    $all = @($full) + @(Get-ChildItem -LiteralPath $full -Recurse -Force -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
    foreach ($p in $all) {
        try {
            $attr = [IO.File]::GetAttributes($p)
            if (($attr -band [IO.FileAttributes]::ReadOnly) -ne 0) {
                [IO.File]::SetAttributes($p, ($attr -band (-bnot [IO.FileAttributes]::ReadOnly)))
            }
        } catch {}
    }
    Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction SilentlyContinue
}

function Invoke-ScriptProcess([string]$ScriptPath, [string[]]$Arguments, [int]$TimeoutSec = 300, [hashtable]$EnvVars = @{}, [string]$ExePath = '') {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = if ($ExePath -ne '') { $ExePath } else { $psExe }
    $argList = New-Object System.Collections.Generic.List[string]
    foreach ($a in (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $ScriptPath) + $Arguments)) {
        if ($null -eq $a) { $argList.Add('""'); continue }
        if ($a -match '[\s"]') {
            $esc = $a
            $esc = [regex]::Replace($esc, '(\\*)"', '$1$1\"')
            $esc = [regex]::Replace($esc, '(\\+)$', '$1$1')
            $argList.Add([string]::Concat([char]34, $esc, [char]34))
        } else {
            $argList.Add($a)
        }
    }
    $psi.Arguments = ($argList -join ' ')
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    if ([IO.Path]::GetFileNameWithoutExtension($psi.FileName) -ieq 'powershell') {
        $cleanModPath = @($psi.EnvironmentVariables['PSModulePath'].Split(';') | Where-Object {
            -not [string]::IsNullOrWhiteSpace($_) -and $_ -notlike '*\PowerShell\*'
        })
        if ($cleanModPath.Count -gt 0) { $psi.EnvironmentVariables['PSModulePath'] = ($cleanModPath -join ';') }
    }
    foreach ($k in $EnvVars.Keys) { $psi.EnvironmentVariables[$k] = [string]$EnvVars[$k] }
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $psi
    try {
        [void]$p.Start()
        $outT = $p.StandardOutput.ReadToEndAsync()
        $errT = $p.StandardError.ReadToEndAsync()
        if (-not $p.WaitForExit($TimeoutSec * 1000)) {
            try { $p.Kill() } catch {}
            return [pscustomobject]@{ ExitCode = -999; StdOut = ''; StdErr = "TIMEOUT after ${TimeoutSec}s" }
        }
        return [pscustomobject]@{ ExitCode = $p.ExitCode; StdOut = $outT.Result; StdErr = $errT.Result }
    } finally {
        $p.Dispose()
    }
}

function Assert-True([bool]$Cond, [string]$Message) {
    if (-not $Cond) { throw $Message }
}

function Invoke-Test([string]$Name, [scriptblock]$Body) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    try {
        & $Body
        $script:Passed++
        Write-Host ("[PASS] {0} ({1:N1}s)" -f $Name, $sw.Elapsed.TotalSeconds) -ForegroundColor Green
    } catch {
        $script:Failed++
        $msg = "{0}: {1}" -f $Name, $_.Exception.Message
        $script:Failures.Add($msg)
        Write-Host ("[FAIL] {0}`n       {1}" -f $Name, $_.Exception.Message) -ForegroundColor Red
    }
}

function Get-WorkspaceVersion([string]$Root) {
    $cargoTomlPath = Join-Path $Root 'Cargo.toml'
    if (-not (Test-Path -LiteralPath $cargoTomlPath -PathType Leaf)) {
        throw "Missing $cargoTomlPath"
    }
    $cargoText = [IO.File]::ReadAllText($cargoTomlPath, [Text.Encoding]::UTF8)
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

function Get-ExpectedHighlights([string]$NotesPath) {
    Assert-True (Test-Path -LiteralPath $NotesPath -PathType Leaf) "Missing expected release notes: $NotesPath"
    $notes = [IO.File]::ReadAllText($NotesPath, [Text.Encoding]::UTF8)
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
    return [pscustomobject]@{
        purpose      = ($purposeLines -join $lf)
        features     = @($features.ToArray())
        fixes        = @($fixes.ToArray())
        improvements = @($improvements.ToArray())
    }
}

$expectedVersion = Get-WorkspaceVersion $repoRoot
$expectedTag = "v$expectedVersion"

$resources = [IO.File]::ReadAllText((Join-Path $repoRoot 'scripts\release-resources.lock.json')) | ConvertFrom-Json
$cache = Join-Path $repoRoot 'target\release-cache'
$legacy = @(Get-ChildItem -LiteralPath (Join-Path $repoRoot 'target') -Directory -Filter 'resource-verify-*')
$coreCandidates = @((Join-Path $cache "core\$($resources.core.asset)"))
$coreCandidates += @($legacy | ForEach-Object { Join-Path $_.FullName 'mihomo.zip' })
$realMihomoZip = $coreCandidates | Where-Object {
    (Test-Path -LiteralPath $_ -PathType Leaf) -and
    (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash -eq $resources.core.archive_sha256
} | Select-Object -First 1
if (-not $realMihomoZip) { throw "Missing pinned offline core archive: $($resources.core.asset)" }

$realDesktopExe = Join-Path $repoRoot 'target\release\aether-clash-desktop.exe'
. (Join-Path $repoRoot 'scripts\release-pe-lib.ps1')

$dynamicServiceSrc = $null
$staticServiceSrc = Join-Path $repoRoot 'target\release\aether-service.exe'
Assert-True (Test-Path $staticServiceSrc) 'target\release\aether-service.exe must exist and be static CRT for tests'
Assert-NoVcRuntimeImports $staticServiceSrc | Out-Null

# Compiler versions change file sizes and build directory hashes. Identify the
# fixture using the same import table that the release check consumes.
$dynCandidates = Get-ChildItem -Path @(
    (Join-Path $repoRoot 'target\local-build\smoke\aether-service.exe'),
    (Join-Path $repoRoot 'target\debug\aether-service.exe'),
    (Join-Path $repoRoot 'target\release\build\aether-service*\*\out\aether_service*.exe'),
    (Join-Path $repoRoot 'target\release\build\aether-service*\out\aether_service*.exe')
) -File -ErrorAction SilentlyContinue
foreach ($file in $dynCandidates) {
    if ((Get-PeImportedDlls $file.FullName) -contains 'VCRUNTIME140.dll') {
        $dynamicServiceSrc = $file.FullName
        break
    }
}
if (-not $dynamicServiceSrc) { throw 'Could not find a dynamic-CRT (VCRUNTIME140) PE fixture under target.' }

$sharedDir = Join-Path $testRoot 'shared'
$sharedGeoSrc = Join-Path $sharedDir 'geo-src'
New-Item -ItemType Directory -Force -Path $sharedGeoSrc | Out-Null
$geoDirs = @((Join-Path $cache 'geo'), (Join-Path $repoRoot 'data'), (Join-Path $repoRoot 'publish\data'))
$geoDirs += @($legacy | ForEach-Object { Join-Path $_.FullName 'geo' })
foreach ($gf in @($resources.geo.files)) {
    $found = $null
    foreach ($dir in $geoDirs) {
        foreach ($n in @($gf.source, $gf.name)) {
            $cand = Join-Path $dir $n
            if (Test-Path -LiteralPath $cand -PathType Leaf) {
                if ((Get-FileHash $cand -Algorithm SHA256).Hash.ToLowerInvariant() -eq $gf.sha256) { $found = $cand; break }
            }
        }
        if ($found) { break }
    }
    Assert-True ($null -ne $found) "Could not locate pinned Geo file $($gf.name) in local sources"
    Copy-Item -LiteralPath $found -Destination (Join-Path $sharedGeoSrc $gf.name) -Force
}

function New-FixtureRepo([string]$Name, [switch]$StubMakensis) {
    $fx = Join-Path $testRoot $Name
    foreach ($d in @('scripts', 'apps\desktop\src-tauri\icons', 'apps\desktop\dist', 'release-notes', 'target\release')) {
        New-Item -ItemType Directory -Force -Path (Join-Path $fx $d) | Out-Null
    }
    foreach ($f in @('build-publish.ps1', 'build-windows-release.ps1', 'fetch-core.ps1', 'fetch-geo.ps1', 'package-release.ps1', 'release-pe-lib.ps1', 'release-resources.lock.json')) {
        Copy-Item -LiteralPath (Join-Path $repoRoot ("scripts\$f")) -Destination (Join-Path $fx 'scripts') -Force
    }
    foreach ($f in @('Cargo.toml', 'Cargo.lock', 'cores.lock.json', 'LICENSE', 'THIRD-PARTY-NOTICES.md')) {
        Copy-Item -LiteralPath (Join-Path $repoRoot $f) -Destination (Join-Path $fx $f) -Force
    }
    Copy-Item -LiteralPath (Join-Path $repoRoot 'apps\desktop\package.json') -Destination (Join-Path $fx 'apps\desktop\package.json') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'apps\desktop\src-tauri\tauri.conf.json') -Destination (Join-Path $fx 'apps\desktop\src-tauri\tauri.conf.json') -Force
    $iconSrc = Join-Path $repoRoot 'apps\desktop\src-tauri\icons\icon.ico'
    if (Test-Path $iconSrc) { Copy-Item $iconSrc (Join-Path $fx 'apps\desktop\src-tauri\icons\icon.ico') -Force }
    else { [IO.File]::WriteAllBytes((Join-Path $fx 'apps\desktop\src-tauri\icons\icon.ico'), [byte[]](0,0,1,0)) }
    Copy-Item -Path (Join-Path $repoRoot 'apps\desktop\dist\*') -Destination (Join-Path $fx 'apps\desktop\dist') -Recurse -Force
    foreach ($nf in Get-ChildItem (Join-Path $repoRoot 'release-notes') -Filter '*.md') {
        Copy-Item -LiteralPath $nf.FullName -Destination (Join-Path $fx 'release-notes') -Force
    }
    Copy-Item -LiteralPath $realDesktopExe -Destination (Join-Path $fx 'target\release\aether-clash-desktop.exe') -Force
    Copy-Item -LiteralPath $staticServiceSrc -Destination (Join-Path $fx 'target\release\aether-service.exe') -Force

    if ($StubMakensis) {
        [IO.File]::WriteAllText((Join-Path $fx 'scripts\installer.nsi'), 'OutFile "${OUT_FILE}"', $utf8NoBom)
        $nsisDir = Join-Path $fx 'target\installer-tools\nsis'
        New-Item -ItemType Directory -Force -Path $nsisDir | Out-Null
        $csPath = Join-Path $nsisDir 'makensis_stub.cs'
        $csCode = @'
using System;
using System.IO;
public class MakensisStub {
    public static int Main(string[] args) {
        string dir = AppDomain.CurrentDomain.BaseDirectory;
        File.WriteAllLines(Path.Combine(dir, "makensis-args.txt"), args);
        string outFile = null;
        foreach (var a in args) if (a.StartsWith("/DOUT_FILE=")) outFile = a.Substring(11).Trim('"');
        if (outFile == null) { Console.Error.WriteLine("NO_OUT_FILE"); return 9; }
        var b = new byte[4096]; b[0] = (byte)'M'; b[1] = (byte)'Z';
        File.WriteAllBytes(outFile, b);
        return 0;
    }
}
'@
        [IO.File]::WriteAllText($csPath, $csCode, [Text.Encoding]::ASCII)
        $csc = 'C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe'
        if (-not (Test-Path $csc)) { $csc = 'C:\Windows\Microsoft.NET\Framework\v4.0.30319\csc.exe' }
        & $csc /nologo /target:exe /platform:anycpu ("/out:" + (Join-Path $nsisDir 'makensis.exe')) $csPath | Out-Null
        Assert-True (Test-Path (Join-Path $nsisDir 'makensis.exe')) 'Failed to compile makensis stub exe'
    }
    return $fx
}

function Get-PkgArgs([string]$Fx, [string[]]$Extra = @()) {
    $base = @(
        '-SkipBuild', '-SkipInstaller',
        '-ResourceCacheDir', (Join-Path $Fx 'cache'),
        '-LocalCoreAssetPath', $realMihomoZip, '-GeoSourceDir', $sharedGeoSrc, '-Offline'
    )
    return $base + $Extra
}

function Write-StubPrepareWebview([string]$Fx) {
    $prepLog = Join-Path $Fx 'prepare-calls.txt'
    $tmpl = @'
param()
[IO.File]::AppendAllText('__LOG__', "ARGS=$($args.Count)`r`n")
if ($env:STUB_WV_FAIL -eq '1') { exit 7 }
if ($env:STUB_WV_MISSING -eq '1') { exit 0 }
$wv = Join-Path '__ROOT__\target\installer-tools' 'MicrosoftEdgeWebView2RuntimeInstallerX64.exe'
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $wv) | Out-Null
$b = New-Object byte[] 4096; $b[0] = 0x4D; $b[1] = 0x5A
[IO.File]::WriteAllBytes($wv, $b)
exit 0
'@
    $txt = $tmpl.Replace('__LOG__', $prepLog).Replace('__ROOT__', $Fx)
    [IO.File]::WriteAllText((Join-Path $Fx 'scripts\prepare-webview.ps1'), $txt, $utf8NoBom)
    return $prepLog
}

Invoke-Test 'Parser.ParseFile passes for all scripts/*.ps1 (current host and PS5.1)' {
    foreach ($f in Get-ChildItem (Join-Path $repoRoot 'scripts') -Filter '*.ps1') {
        $errs = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile($f.FullName, [ref]$null, [ref]$errs)
        Assert-True ($errs.Count -eq 0) ("ParseFile errors in {0}: {1}" -f $f.Name, (($errs | ForEach-Object { $_.Message }) -join '; '))
    }
    $checkPs = Join-Path $testRoot 'parse-all.ps1'
    [IO.File]::WriteAllText($checkPs, 'param([string]$Dir) $bad = 0; foreach ($f in Get-ChildItem $Dir -Filter *.ps1) { $e = $null; [void][System.Management.Automation.Language.Parser]::ParseFile($f.FullName, [ref]$null, [ref]$e); if ($e.Count -gt 0) { $bad++; Write-Host $f.Name }; }; exit $bad', $utf8NoBom)
    $r = Invoke-ScriptProcess $checkPs @('-Dir', (Join-Path $repoRoot 'scripts')) 60
    Assert-True ($r.ExitCode -eq 0) "PS5.1 ParseFile reported failures: $($r.StdOut) $($r.StdErr)"
}

Invoke-Test 'fetch-core fail-closed: bad sha256 / non-official URL (exit 2), wrong archive sha (exit 3), multi/nested exe (exit 4), offline miss (exit 5)' {
    $fx = New-FixtureRepo 'fc-cases'
    $clp = Join-Path $fx 'cores.lock.json'
    $origCl = [IO.File]::ReadAllText($clp)

    $cl = $origCl | ConvertFrom-Json
    ($cl.assets | Where-Object { $_.platform -eq 'windows-x86_64' }).sha256 = 'not-a-hex'
    [IO.File]::WriteAllText($clp, ($cl | ConvertTo-Json -Depth 10), $utf8NoBom)
    $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-core.ps1') @('-DestRoot', (Join-Path $fx 'o1'), '-LocalAssetPath', $realMihomoZip, '-Offline') 120
    Assert-True ($r.ExitCode -eq 2) "Expected exit 2 for bad sha, got $($r.ExitCode): $($r.StdErr)"
    Assert-True (-not (Test-Path (Join-Path $fx 'o1\cores'))) 'o1 cores must not exist'

    [IO.File]::WriteAllText($clp, $origCl, $utf8NoBom)
    $cl = $origCl | ConvertFrom-Json
    $cl.release_base_url = 'https://evil.example.com/mihomo/releases/download'
    [IO.File]::WriteAllText($clp, ($cl | ConvertTo-Json -Depth 10), $utf8NoBom)
    $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-core.ps1') @('-DestRoot', (Join-Path $fx 'o2'), '-LocalAssetPath', $realMihomoZip) 120
    Assert-True ($r.ExitCode -eq 2) "Expected exit 2 for evil URL, got $($r.ExitCode)"

    [IO.File]::WriteAllText($clp, $origCl, $utf8NoBom)
    $badZip = Join-Path $fx 'bad.zip'
    [IO.File]::WriteAllText($badZip, 'garbage content', $utf8NoBom)
    $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-core.ps1') @('-DestRoot', (Join-Path $fx 'o3'), '-LocalAssetPath', $badZip, '-Offline') 120
    Assert-True ($r.ExitCode -eq 3) "Expected exit 3 for wrong sha, got $($r.ExitCode)"

    $zipSrc = Join-Path $fx 'zsrc'
    New-Item -ItemType Directory -Force -Path $zipSrc | Out-Null
    $mzBytes = New-Object byte[] 2048; $mzBytes[0] = 0x4D; $mzBytes[1] = 0x5A
    [IO.File]::WriteAllBytes((Join-Path $zipSrc 'mihomo.exe'), $mzBytes)
    [IO.File]::WriteAllBytes((Join-Path $zipSrc 'extra.exe'), $mzBytes)
    $twoZip = Join-Path $fx 'two.zip'
    Compress-Archive -Path (Join-Path $zipSrc '*') -DestinationPath $twoZip -Force
    $clp = Join-Path $fx 'cores.lock.json'
    $cl = $origCl | ConvertFrom-Json
    ($cl.assets | Where-Object { $_.platform -eq 'windows-x86_64' }).sha256 = (Get-FileHash $twoZip -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText($clp, ($cl | ConvertTo-Json -Depth 10), $utf8NoBom)
    $rlPath = Join-Path $fx 'scripts\release-resources.lock.json'
    $origRl = [IO.File]::ReadAllText($rlPath)
    $rl = $origRl | ConvertFrom-Json
    $rl.core.archive_sha256 = (Get-FileHash $twoZip -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText($rlPath, ($rl | ConvertTo-Json -Depth 10), $utf8NoBom)
    $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-core.ps1') @('-DestRoot', (Join-Path $fx 'o4'), '-LocalAssetPath', $twoZip, '-Offline') 120
    Assert-True ($r.ExitCode -eq 4) "Expected exit 4 for multi-exe zip, got $($r.ExitCode): $($r.StdErr)"

    Remove-Item (Join-Path $zipSrc 'mihomo.exe') -Force
    New-Item -ItemType Directory -Force -Path (Join-Path $zipSrc 'sub') | Out-Null
    [IO.File]::WriteAllBytes((Join-Path $zipSrc 'sub\mihomo.exe'), $mzBytes)
    $nestZip = Join-Path $fx 'nested.zip'
    Compress-Archive -Path (Join-Path $zipSrc '*') -DestinationPath $nestZip -Force
    $nh = (Get-FileHash $nestZip -Algorithm SHA256).Hash.ToLowerInvariant()
    ($cl.assets | Where-Object { $_.platform -eq 'windows-x86_64' }).sha256 = $nh
    [IO.File]::WriteAllText($clp, ($cl | ConvertTo-Json -Depth 10), $utf8NoBom)
    $rl = $origRl | ConvertFrom-Json; $rl.core.archive_sha256 = $nh
    [IO.File]::WriteAllText($rlPath, ($rl | ConvertTo-Json -Depth 10), $utf8NoBom)
    $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-core.ps1') @('-DestRoot', (Join-Path $fx 'o5'), '-LocalAssetPath', $nestZip, '-Offline') 120
    Assert-True ($r.ExitCode -eq 4) "Expected exit 4 for nested exe zip, got $($r.ExitCode): $($r.StdErr)"

    [IO.File]::WriteAllText($clp, $origCl, $utf8NoBom)
    [IO.File]::WriteAllText($rlPath, $origRl, $utf8NoBom)
    $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-core.ps1') @('-DestRoot', (Join-Path $fx 'o6'), '-CacheDir', (Join-Path $fx 'empty-cache'), '-Offline') 60
    Assert-True ($r.ExitCode -eq 5) "Expected exit 5 for offline miss, got $($r.ExitCode)"

    # Zip-slip traversal entry alongside a root mihomo.exe -> must be rejected with exit 4
    $slipZip = Join-Path $fx 'slip.zip'
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zo = [System.IO.Compression.ZipFile]::Open($slipZip, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($name in @('../evil.exe', 'mihomo.exe')) {
            $e = $zo.CreateEntry($name)
            $s = $e.Open(); try { $s.Write($mzBytes, 0, $mzBytes.Length) } finally { $s.Dispose() }
        }
    } finally { $zo.Dispose() }
    $sh = (Get-FileHash $slipZip -Algorithm SHA256).Hash.ToLowerInvariant()
    $cl = $origCl | ConvertFrom-Json
    ($cl.assets | Where-Object { $_.platform -eq 'windows-x86_64' }).sha256 = $sh
    [IO.File]::WriteAllText($clp, ($cl | ConvertTo-Json -Depth 10), $utf8NoBom)
    $rl = $origRl | ConvertFrom-Json; $rl.core.archive_sha256 = $sh
    [IO.File]::WriteAllText($rlPath, ($rl | ConvertTo-Json -Depth 10), $utf8NoBom)
    $rSlip = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-core.ps1') @('-DestRoot', (Join-Path $fx 'o-slip'), '-LocalAssetPath', $slipZip, '-Offline') 120
    Assert-True ($rSlip.ExitCode -eq 4) "Expected exit 4 for zip-slip archive, got $($rSlip.ExitCode)"
    Assert-True (-not (Test-Path (Join-Path $fx 'evil.exe'))) 'Zip-slip entry must never be extracted outside temp dir'
}

Invoke-Test 'fetch-geo fail-closed: corrupt LocalSourceDir (exit 3, zero partial writes), offline miss (exit 5), non-HTTPS (exit 2), PS5.1 clean' {
    $fx = New-FixtureRepo 'fg-cases'
    $badSrc = Join-Path $fx 'bad-geo'
    New-Item -ItemType Directory -Force -Path $badSrc | Out-Null
    foreach ($g in Get-ChildItem $sharedGeoSrc -File) { Copy-Item $g.FullName $badSrc -Force }
    $gs = Join-Path $badSrc 'geosite.dat'
    $b = [IO.File]::ReadAllBytes($gs); $b[10] = $b[10] -bxor 0xFF; [IO.File]::WriteAllBytes($gs, $b)
    $dest = Join-Path $fx 'dest'
    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    [IO.File]::WriteAllText((Join-Path $dest 'sentinel.txt'), 'keep')
    $rBad = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-geo.ps1') @('-DestDir', $dest, '-LocalSourceDir', $badSrc, '-Offline') 120 @{} 'powershell.exe'
    Assert-True ($rBad.ExitCode -eq 3) "Expected exit 3 under PS5.1, got $($rBad.ExitCode) : $($rBad.StdErr)"
    $files = @(Get-ChildItem $dest -File)
    Assert-True ($files.Count -eq 1 -and $files[0].Name -eq 'sentinel.txt') 'Corrupt LocalSourceDir must not partially populate DestDir'

    $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-geo.ps1') @('-DestDir', (Join-Path $fx 'empty-dest'), '-CacheDir', (Join-Path $fx 'empty-cache'), '-Offline', '-Retries', '1') 60
    Assert-True ($r.ExitCode -eq 5) "Expected exit 5 on offline miss, got $($r.ExitCode)"

    $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-geo.ps1') @('-DestDir', (Join-Path $fx 'http-dest'), '-BaseUrl', 'http://example.com/geo', '-Retries', '1') 60
    Assert-True ($r.ExitCode -eq 2) "Expected exit 2 for non-HTTPS BaseUrl, got $($r.ExitCode)"

    $goodDest = Join-Path $fx 'good-dest'
    $rGood = Invoke-ScriptProcess (Join-Path $fx 'scripts\fetch-geo.ps1') @('-DestDir', $goodDest, '-LocalSourceDir', $sharedGeoSrc, '-Offline') 120 @{} 'powershell.exe'
    Assert-True ($rGood.ExitCode -eq 0) "fetch-geo happy path failed under PS5.1: $($rGood.ExitCode) $($rGood.StdErr)"
    Assert-True (@(Get-ChildItem $goodDest -File).Count -eq 5) 'fetch-geo must produce 5 files'
}

Invoke-Test 'release-pe-lib rejects VCRUNTIME140.dll and accepts static CRT exe' {
    $threw = $false
    try { Assert-NoVcRuntimeImports $dynamicServiceSrc } catch { $threw = $true }
    Assert-True $threw 'Must reject dynamic VCRUNTIME140 binary'
    Assert-NoVcRuntimeImports $staticServiceSrc | Out-Null
    Assert-NoVcRuntimeImports $realDesktopExe | Out-Null
}

Invoke-Test 'package-release rejects bad tags (v0.1.0, ../evil) before touching OutDir sentinel' {
    $fx = New-FixtureRepo 'pkg-bad-tag'
    $i = 0
    foreach ($badTag in @('v0.1.0', '../evil', 'v1.2.3.4', 'release')) {
        $i++
        $outDir = Join-Path $fx "out$i"
        New-Item -ItemType Directory -Force -Path $outDir | Out-Null
        [IO.File]::WriteAllText((Join-Path $outDir 'SENTINEL.txt'), 'keep')
        $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') (Get-PkgArgs $fx @('-Tag', $badTag, '-OutDir', $outDir)) 120
        Assert-True ($r.ExitCode -ne 0) "Tag '$badTag' must be rejected"
        Assert-True (Test-Path (Join-Path $outDir 'SENTINEL.txt')) "OutDir was cleaned before rejecting Tag '$badTag'"
        Assert-True (-not (Test-Path (Join-Path $outDir 'AetherClash-win-x64.zip'))) "Zip created for bad Tag '$badTag'"
    }
}

Invoke-Test 'package-release rejects dynamic CRT service (VCRUNTIME) and package.json version mismatch' {
    $fx = New-FixtureRepo 'pkg-dyn-crt'
    Copy-Item -LiteralPath $dynamicServiceSrc -Destination (Join-Path $fx 'target\release\aether-service.exe') -Force
    $outDir = Join-Path $fx 'out'
    $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') (Get-PkgArgs $fx @('-OutDir', $outDir)) 120
    Assert-True ($r.ExitCode -ne 0) 'Dynamic CRT service must cause package-release to fail'
    Assert-True (($r.StdOut + $r.StdErr) -match 'VCRUNTIME|Visual C') "Expected VCRUNTIME error, got: $($r.StdOut) $($r.StdErr)"
    Assert-True (-not (Test-Path (Join-Path $outDir 'AetherClash-win-x64.zip'))) 'Failed run left a zip'
    Assert-True (-not (Test-Path (Join-Path $outDir 'latest.json'))) 'Failed run left latest.json'

    Copy-Item -LiteralPath $staticServiceSrc -Destination (Join-Path $fx 'target\release\aether-service.exe') -Force
    $pjPath = Join-Path $fx 'apps\desktop\package.json'
    $pj = [IO.File]::ReadAllText($pjPath, [Text.Encoding]::UTF8) | ConvertFrom-Json
    $pj.version = '9.9.9'
    [IO.File]::WriteAllText($pjPath, ($pj | ConvertTo-Json -Depth 10), $utf8NoBom)
    $r2 = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') (Get-PkgArgs $fx @('-OutDir', $outDir)) 120
    Assert-True ($r2.ExitCode -ne 0) 'package.json version mismatch must fail'
    Assert-True (-not (Test-Path (Join-Path $outDir 'AetherClash-win-x64.zip'))) 'No zip on version mismatch'
}

Invoke-Test 'package-release rejects missing/corrupt resources and stale zip/latest.json are not left behind' {
    $fx = New-FixtureRepo 'pkg-missing-res'
    $outDir = Join-Path $fx 'out'
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    [IO.File]::WriteAllText((Join-Path $outDir 'AetherClash-win-x64.zip'), 'STALE')
    [IO.File]::WriteAllText((Join-Path $outDir 'latest.json'), '{"stale":true}')
    [IO.File]::WriteAllText((Join-Path $outDir 'SHA256SUMS.txt'), 'stale')

    $emptyGeo = Join-Path $fx 'empty-geo'
    New-Item -ItemType Directory -Force -Path $emptyGeo | Out-Null
    $gArgs1 = @('-SkipBuild', '-SkipInstaller', '-Offline', '-OutDir', $outDir, '-LocalCoreAssetPath', $realMihomoZip, '-GeoSourceDir', $emptyGeo, '-ResourceCacheDir', (Join-Path $fx 'cache1'))
    $r1 = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') $gArgs1 120
    Assert-True ($r1.ExitCode -ne 0) 'Missing Geo must block packaging'
    Assert-True (-not (Test-Path (Join-Path $outDir 'AetherClash-win-x64.zip'))) 'Stale zip still present after missing Geo failure'
    Assert-True (-not (Test-Path (Join-Path $outDir 'latest.json'))) 'Stale latest.json still present'

    $badCore = Join-Path $fx 'corrupt-mihomo.zip'
    [IO.File]::WriteAllText($badCore, 'PK bad', $utf8NoBom)
    $gArgs2 = @('-SkipBuild', '-SkipInstaller', '-Offline', '-OutDir', $outDir, '-LocalCoreAssetPath', $badCore, '-GeoSourceDir', $sharedGeoSrc, '-ResourceCacheDir', (Join-Path $fx 'cache2'))
    $r2 = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') $gArgs2 120
    Assert-True ($r2.ExitCode -ne 0) 'Corrupt core must block packaging'
    Assert-True (-not (Test-Path (Join-Path $outDir 'AetherClash-win-x64.zip'))) 'No zip on corrupt core'
    Assert-True (-not (Test-Path (Join-Path $outDir 'SHA256SUMS.txt'))) 'No SHA256SUMS.txt on failure'
}

Invoke-Test "package-release default tag $expectedTag stages exact 11 files, highlights non-empty (LF and CRLF notes), clean zip" {
    foreach ($crlfMode in @($false, $true)) {
        $fx = New-FixtureRepo ("pkg-happy-" + $crlfMode)
        $np = Join-Path $fx ("release-notes\" + $expectedTag + ".md")
        Assert-True (Test-Path -LiteralPath $np -PathType Leaf) "Fixture release notes for current version are missing: $np"
        if ($crlfMode) {
            $t = [IO.File]::ReadAllText($np, [Text.Encoding]::UTF8) -replace "`r`n", "`n"
            $t = $t.Replace("`n", "`r`n")
            [IO.File]::WriteAllText($np, $t, $utf8NoBom)
        }
        $expectedHighlights = Get-ExpectedHighlights $np
        $outDir = Join-Path $fx 'out-custom'
        New-Item -ItemType Directory -Force -Path $outDir | Out-Null
        [IO.File]::WriteAllText((Join-Path $outDir 'KEEP-ME.txt'), 'unrelated')
        $pubCustom = Join-Path $fx 'custom-pub'
        $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') (Get-PkgArgs $fx @('-OutDir', $outDir, '-PublishDir', $pubCustom)) 300
        Assert-True ($r.ExitCode -eq 0) "Happy packaging failed: $($r.StdErr)`n$($r.StdOut)"

        $stage = Join-Path $outDir 'AetherClash-win-x64'
        $stageFiles = @(Get-ChildItem $stage -Recurse -File | ForEach-Object { $_.FullName.Substring($stage.Length + 1).Replace('\', '/') } | Sort-Object)
        $expected = @('AetherClash.exe', 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'aether-service.exe',
            'data/ASN.mmdb', 'data/Country.mmdb', 'data/cores/v1.19.35/manifest.json', 'data/cores/v1.19.35/mihomo.exe',
            'data/geoip.dat', 'data/geoip.metadb', 'data/geosite.dat') | Sort-Object
        Assert-True ($stageFiles.Count -eq 11) "Expected 11 staged files, got $($stageFiles.Count): $($stageFiles -join ', ')"
        Assert-True (($stageFiles -join '|') -ceq ($expected -join '|')) 'Staged file set mismatch against 11-file whitelist'
        Assert-True (Test-Path (Join-Path $outDir 'KEEP-ME.txt')) 'Unrelated file in OutDir was deleted'
        Assert-True (Test-Path (Join-Path $pubCustom 'AetherClash-win-x64.zip')) '-PublishDir must receive zip copy'
        Assert-True (-not (Test-Path (Join-Path $fx 'publish\AetherClash-win-x64.zip'))) 'Fixture publish/ must not receive custom-OutDir copy'

        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $zipPath = Join-Path $outDir 'AetherClash-win-x64.zip'
        $za = [IO.Compression.ZipFile]::OpenRead($zipPath)
        try {
            $zfiles = @($za.Entries | Where-Object { $_.Length -gt 0 -and -not $_.FullName.EndsWith('/') } | ForEach-Object { $_.FullName.Replace('\', '/') })
            Assert-True ($zfiles.Count -eq 11) "Expected 11 zip entries, got $($zfiles.Count)"
            foreach ($z in $zfiles) { Assert-True ($expected -ccontains $z) "Unexpected zip entry: $z" }
        } finally { $za.Dispose() }

        $latestBytes = [IO.File]::ReadAllBytes((Join-Path $outDir 'latest.json'))
        Assert-True (-not ($latestBytes[0] -eq 0xEF -and $latestBytes[1] -eq 0xBB -and $latestBytes[2] -eq 0xBF)) 'latest.json must be UTF-8 without BOM'
        $latest = [IO.File]::ReadAllText((Join-Path $outDir 'latest.json')) | ConvertFrom-Json
        Assert-True ($latest.tag -ceq $expectedTag -and $latest.version -ceq $expectedVersion) "Default tag/version wrong: $($latest.tag)/$($latest.version), expected $expectedTag/$expectedVersion"
        Assert-True (-not [string]::IsNullOrWhiteSpace($latest.highlights.purpose)) 'highlights.purpose must NOT be empty'
        Assert-True ([string]$latest.highlights.purpose -ceq [string]$expectedHighlights.purpose) 'highlights.purpose must match UTF-8 Chinese release notes exactly (no mojibake)'
        Assert-True (@($latest.highlights.features).Count -eq @($expectedHighlights.features).Count) 'highlights.features count must match release notes'
        Assert-True (@($latest.highlights.fixes).Count -eq @($expectedHighlights.fixes).Count) 'highlights.fixes count must match release notes'
        Assert-True (@($latest.highlights.improvements).Count -eq @($expectedHighlights.improvements).Count) 'highlights.improvements count must match release notes'

        $zipHash = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
        Assert-True ($latest.sha256 -eq $zipHash) 'latest.json sha256 mismatch'
        Assert-True ([int64]$latest.size -eq (Get-Item $zipPath).Length) 'latest.json size mismatch'
        $sumsText = [IO.File]::ReadAllText((Join-Path $outDir 'SHA256SUMS.txt'))
        Assert-True ($sumsText.Contains("$zipHash  AetherClash-win-x64.zip")) 'SHA256SUMS.txt missing zip hash'
    }
}

Invoke-Test 'package-release installer stub: makensis /D & charset args exact, prepare-webview no-arg, failure aborts before makensis, publish user files untouched' {
    $fx = New-FixtureRepo 'pkg-inst-stub' -StubMakensis
    $pubDir = Join-Path $fx 'publish'
    New-Item -ItemType Directory -Force -Path (Join-Path $pubDir 'data\profiles') | Out-Null
    [IO.File]::WriteAllText((Join-Path $pubDir 'data\app_prefs.json'), '{"user":"sentinel"}')
    [IO.File]::WriteAllText((Join-Path $pubDir 'aether-service.owner'), 'USER-OWNER-MARKER')
    [IO.File]::WriteAllText((Join-Path $pubDir 'data\profiles\keep.yaml'), 'proxies: [user-secret-node]')
    $prepLog = Write-StubPrepareWebview $fx

    $rSkip = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') (Get-PkgArgs $fx @('-OutDir', (Join-Path $fx 'out-skip'))) 300
    Assert-True ($rSkip.ExitCode -eq 0) "SkipInstaller failed: $($rSkip.StdErr)"
    Assert-True (-not (Test-Path $prepLog)) 'prepare-webview was called despite -SkipInstaller'

    $argsDefault = @('-SkipBuild', '-ResourceCacheDir', (Join-Path $fx 'cache'), '-LocalCoreAssetPath', $realMihomoZip, '-GeoSourceDir', $sharedGeoSrc, '-Offline')
    $rInst = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') $argsDefault 300
    Assert-True ($rInst.ExitCode -eq 0) "Installer run failed: $($rInst.StdErr)`n$($rInst.StdOut)"
    $prepLines = @(Get-Content $prepLog | Where-Object { $_ })
    Assert-True ($prepLines.Count -eq 1 -and $prepLines[0] -eq 'ARGS=0') "prepare-webview must be called ONCE with 0 args, got: $($prepLines -join ',')"

    $makArgs = @(Get-Content (Join-Path $fx 'target\installer-tools\nsis\makensis-args.txt'))
    Assert-True ($makArgs[0] -eq '/INPUTCHARSET' -and $makArgs[1] -eq 'UTF8') "Expected separate /INPUTCHARSET UTF8, got: $($makArgs -join ' | ')"
    Assert-True ($makArgs -ccontains "/DAPP_VERSION=$expectedVersion") "Expected exact /DAPP_VERSION=$expectedVersion without embedded quotes, got: $($makArgs -join ' | ')"
    Assert-True (-not (($makArgs -join '|') -match '"')) 'makensis must NOT receive embedded quote characters in args'

    $outFiles = @(Get-ChildItem (Join-Path $fx 'release-artifacts') -Filter '*.exe')
    Assert-True ($outFiles.Count -eq 1) "Expected 1 setup exe in release-artifacts, got $($outFiles.Count)"
    $setupPath = $outFiles[0].FullName
    $latest = [IO.File]::ReadAllText((Join-Path $fx 'release-artifacts\latest.json'), [Text.Encoding]::UTF8) | ConvertFrom-Json
    Assert-True ($latest.installerSha256 -eq (Get-FileHash $setupPath -Algorithm SHA256).Hash.ToLowerInvariant()) 'installerSha256 mismatch'

    Assert-True (Test-Path (Join-Path $pubDir 'AetherClash-win-x64.zip')) 'Default OutDir must copy zip to publish'
    Assert-True (Test-Path (Join-Path $pubDir $outFiles[0].Name)) 'Default OutDir must copy setup to publish'
    Assert-True ([IO.File]::ReadAllText((Join-Path $pubDir 'data\app_prefs.json')) -eq '{"user":"sentinel"}') 'User prefs modified!'
    Assert-True ([IO.File]::ReadAllText((Join-Path $pubDir 'aether-service.owner')) -eq 'USER-OWNER-MARKER') 'Owner file modified!'
    Assert-True ([IO.File]::ReadAllText((Join-Path $pubDir 'data\profiles\keep.yaml')) -eq 'proxies: [user-secret-node]') 'User profile modified!'

    Remove-Item (Join-Path $fx 'target\installer-tools\nsis\makensis-args.txt') -Force -ErrorAction SilentlyContinue
    Remove-Item (Join-Path $pubDir $outFiles[0].Name) -Force -ErrorAction SilentlyContinue
    $rFail = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') $argsDefault 300 @{ STUB_WV_FAIL = '1' }
    Assert-True ($rFail.ExitCode -ne 0) 'prepare-webview failure (exit 7) must abort package-release'
    Assert-True (-not (Test-Path (Join-Path $fx 'target\installer-tools\nsis\makensis-args.txt'))) 'makensis must NOT run when prepare-webview fails'
    Assert-True (-not (Test-Path (Join-Path $pubDir $outFiles[0].Name))) 'Failed installer run copied setup to publish'

    $wvFile = Join-Path $fx 'target\installer-tools\MicrosoftEdgeWebView2RuntimeInstallerX64.exe'
    Remove-Item $wvFile -Force -ErrorAction SilentlyContinue
    $rMiss = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') $argsDefault 300 @{ STUB_WV_MISSING = '1' }
    Assert-True ($rMiss.ExitCode -ne 0) 'Missing WebView2 installer after prepare-webview must abort'
    Assert-True (-not (Test-Path (Join-Path $fx 'target\installer-tools\nsis\makensis-args.txt'))) 'makensis must NOT run when WebView2 file is missing'
}

$makensis = Find-Makensis $repoRoot
if (-not $makensis) {
    Write-Host '[SKIP] No makensis available for installer integration'
} else {
    Invoke-Test 'End-to-end REAL makensis + REAL installer.nsi in isolated fixture (interface contract)' {
        $realNsisDir = Join-Path $repoRoot 'target\installer-tools\nsis'
        $realNsi = Join-Path $repoRoot 'scripts\installer.nsi'
        $fx = New-FixtureRepo 'pkg-inst-real'
        Copy-Item -LiteralPath $realNsi -Destination (Join-Path $fx 'scripts\installer.nsi') -Force
        if (Test-Path -LiteralPath (Join-Path $realNsisDir 'makensis.exe')) {
            Copy-Item -LiteralPath $realNsisDir -Destination (Join-Path $fx 'target\installer-tools\nsis') -Recurse -Force
        }
        [void](Write-StubPrepareWebview $fx)
        $argsDefault = @('-SkipBuild', '-ResourceCacheDir', (Join-Path $fx 'cache'), '-LocalCoreAssetPath', $realMihomoZip, '-GeoSourceDir', $sharedGeoSrc, '-Offline')
        $r = Invoke-ScriptProcess (Join-Path $fx 'scripts\package-release.ps1') $argsDefault 300
        Assert-True ($r.ExitCode -eq 0) "Real makensis + installer.nsi run failed: $($r.StdErr)`n$($r.StdOut)"
        $setups = @(Get-ChildItem (Join-Path $fx 'release-artifacts') -Filter '*.exe')
        Assert-True ($setups.Count -eq 1) 'Real installer exe missing in fixture release-artifacts'
        $setupBytes = [IO.File]::ReadAllBytes($setups[0].FullName)
        Assert-True ($setupBytes[0] -eq 0x4D -and $setupBytes[1] -eq 0x5A) 'Real setup is not MZ'
        Assert-True ($setupBytes.Length -gt (20 * 1024 * 1024)) "Real setup looks too small to contain payload (stub WebView2 is 4KB): $($setupBytes.Length) bytes"
        $sumsTxt = [IO.File]::ReadAllText((Join-Path $fx "release-artifacts\SHA256SUMS.txt"))
        Assert-True ($sumsTxt.Contains($setups[0].Name)) "SHA256SUMS.txt missing installer entry"
        $latest = [IO.File]::ReadAllText((Join-Path $fx 'release-artifacts\latest.json'), [Text.Encoding]::UTF8) | ConvertFrom-Json
        Assert-True ($latest.installerSha256 -eq (Get-FileHash $setups[0].FullName -Algorithm SHA256).Hash.ToLowerInvariant()) 'Real installer sha mismatch in latest.json'
        Assert-True (Test-Path (Join-Path $fx ('publish\' + $setups[0].Name))) 'Real installer not copied to fixture publish'
    }
}

Remove-SafeTree $testRoot
Write-Host ""
Write-Host ("Test summary: {0} passed, {1} failed" -f $script:Passed, $script:Failed)
if ($script:Failed -gt 0) {
    foreach ($f in $script:Failures) { Write-Host "  - $f" -ForegroundColor Red }
    exit 1
}
exit 0
