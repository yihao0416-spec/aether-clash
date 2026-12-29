# Shared PE dependency inspection helpers (Windows PowerShell 5.1 and PowerShell 7+).
# Dot-source this file; it only defines functions and never exits the caller.

function Get-PeImportedDlls {
    [CmdletBinding()]
    param([Parameter(Mandatory = $true)][string]$Path)

    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Not a valid MZ executable: $Path"
    }
    $peOffset = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($peOffset -le 0 -or ($peOffset + 24) -gt $bytes.Length) {
        throw "Invalid PE header offset in $Path"
    }
    if ($bytes[$peOffset] -ne 0x50 -or $bytes[$peOffset + 1] -ne 0x45) {
        throw "Invalid PE signature in $Path"
    }

    $numSections = [int][BitConverter]::ToUInt16($bytes, $peOffset + 6)
    $optSize = [int][BitConverter]::ToUInt16($bytes, $peOffset + 20)
    $opt = $peOffset + 24
    if (($opt + $optSize) -gt $bytes.Length) { throw "Truncated PE optional header in $Path" }
    $magic = [BitConverter]::ToUInt16($bytes, $opt)
    if ($magic -eq 0x20B) {
        $ddOffset = $opt + 112
        $imageBase = [uint64][BitConverter]::ToUInt64($bytes, $opt + 24)
    } elseif ($magic -eq 0x10B) {
        $ddOffset = $opt + 96
        $imageBase = [uint64][BitConverter]::ToUInt32($bytes, $opt + 28)
    } else {
        throw "Unsupported PE optional header magic 0x$($magic.ToString('X')) in $Path"
    }

    $sections = New-Object System.Collections.Generic.List[hashtable]
    $secOff = $opt + $optSize
    for ($i = 0; $i -lt $numSections; $i++) {
        $s = $secOff + $i * 40
        if (($s + 40) -gt $bytes.Length) { throw "Truncated section table in $Path" }
        $sections.Add(@{
            Va     = [uint64][BitConverter]::ToUInt32($bytes, $s + 12)
            Vsize  = [uint64][BitConverter]::ToUInt32($bytes, $s + 8)
            RawPtr = [uint64][BitConverter]::ToUInt32($bytes, $s + 20)
            RawLen = [uint64][BitConverter]::ToUInt32($bytes, $s + 16)
        })
    }

    $rvaToOff = {
        param([uint64]$Rva)
        foreach ($sec in $sections) {
            $span = [Math]::Max([uint64]$sec['Vsize'], [uint64]$sec['RawLen'])
            if ($Rva -ge $sec['Va'] -and $Rva -lt ($sec['Va'] + $span)) {
                $off = [uint64]$sec['RawPtr'] + ($Rva - $sec['Va'])
                if ($off -lt [uint64]$bytes.Length) { return $off }
            }
        }
        return $null
    }

    $readAsciiZ = {
        param([uint64]$Offset)
        if ($Offset -ge [uint64]$bytes.Length) { return $null }
        $sb = New-Object System.Text.StringBuilder
        $pos = $Offset
        while ($pos -lt [uint64]$bytes.Length) {
            $b = $bytes[$pos]
            if ($b -eq 0) { return $sb.ToString() }
            if ($b -lt 32 -or $b -gt 126) { return $null }
            [void]$sb.Append([char]$b)
            $pos++
        }
        return $null
    }

    $result = New-Object System.Collections.Generic.List[string]

    # Import directory (index 1)
    $impRva = [uint64][BitConverter]::ToUInt32($bytes, $ddOffset + 8)
    $impSize = [uint64][BitConverter]::ToUInt32($bytes, $ddOffset + 12)
    if ($impRva -gt 0 -and $impSize -gt 0) {
        $p = & $rvaToOff $impRva
        if ($null -eq $p) { throw "Cannot map import directory RVA in $Path" }
        $pos = [uint64]$p
        $end = $pos + $impSize
        while (($pos + 20) -le $end -and ($pos + 20) -le [uint64]$bytes.Length) {
            $nameRva = [uint64][BitConverter]::ToUInt32($bytes, [int]($pos + 12))
            if ($nameRva -eq 0) { break }
            $nOff = & $rvaToOff $nameRva
            if ($null -ne $nOff) {
                $dllName = & $readAsciiZ $nOff
                if (-not [string]::IsNullOrWhiteSpace($dllName)) { $result.Add($dllName) }
            }
            $pos += 20
        }
    }

    # Delay-load import directory (index 13)
    $delayRva = [uint64][BitConverter]::ToUInt32($bytes, $ddOffset + 13 * 8)
    $delaySize = [uint64][BitConverter]::ToUInt32($bytes, $ddOffset + 13 * 8 + 4)
    if ($delayRva -gt 0 -and $delaySize -ge 32) {
        try {
            $dp = & $rvaToOff $delayRva
            if ($null -ne $dp) {
                $pos = [uint64]$dp
                $end = $pos + $delaySize
                while (($pos + 32) -le $end -and ($pos + 32) -le [uint64]$bytes.Length) {
                    $attrs = [uint64][BitConverter]::ToUInt32($bytes, [int]$pos)
                    $nameField = [uint64][BitConverter]::ToUInt32($bytes, [int]($pos + 4))
                    if ($nameField -eq 0) { break }
                    $nameRva = if (($attrs -band 1) -ne 0) { $nameField } else { $nameField - $imageBase }
                    if ($nameRva -gt 0) {
                        $nOff = & $rvaToOff $nameRva
                        if ($null -ne $nOff) {
                            $dllName = & $readAsciiZ $nOff
                            if (-not [string]::IsNullOrWhiteSpace($dllName)) { $result.Add($dllName) }
                        }
                    }
                    $pos += 32
                }
            }
        } catch {
            # Regular import table is authoritative; ignore unreadable optional delay table.
        }
    }

    return @($result.ToArray() | Sort-Object -Unique)
}

function Assert-NoVcRuntimeImports {
    [CmdletBinding()]
    param([Parameter(Mandatory = $true)][string]$Path)

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Executable to verify is missing: $Path"
    }
    $item = Get-Item -LiteralPath $Path
    if ($item.Length -lt 1024) { throw "Executable is implausibly small: $Path ($($item.Length) bytes)" }

    $imports = @(Get-PeImportedDlls -Path $Path)
    $bad = @($imports | Where-Object {
        $_ -match '^(?i)(vcruntime\d*(_app)?|msvcp\d*(_app)?|msvcr\d+|concrt\d*)\.dll$' -or
        $_.ToLowerInvariant().Contains('vcruntime') -or
        $_.ToLowerInvariant().Contains('msvcp')
    })
    if ($bad.Count -gt 0) {
        throw ("{0} still depends on Visual C++ runtime DLL(s) ({1}) and would fail on a clean Windows install without VC++ Redistributable. " +
            "Rebuild with -C target-feature=+crt-static via scripts/build-windows-release.ps1. All imports: {2}") -f
            $Path, ($bad -join ', '), ($imports -join ', ')
    }
    Write-Host "PE import check OK ($($imports.Count) DLLs, no VCRUNTIME/MSVCP): $Path"
}

function Get-FileSha256Hex([string]$Path) {
    $fs = [System.IO.File]::OpenRead($Path)
    try {
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try { return ([BitConverter]::ToString($sha.ComputeHash($fs))).Replace('-', '').ToLowerInvariant() }
        finally { $sha.Dispose() }
    } finally {
        $fs.Dispose()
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
