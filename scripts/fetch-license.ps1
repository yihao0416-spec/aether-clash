<#
.SYNOPSIS
    Install the verbatim GNU GPL v3 text into ./LICENSE after SHA-256 verification.

.DESCRIPTION
    Milestone M1.1 was produced offline, so LICENSE currently carries the GPLv3
    notice + a placeholder instead of the verbatim text. Run this script (with
    network access) before publishing or distributing binaries.

    Source: the GPLv3 text shipped in the pinned mihomo tag (same license file
    that our kernel dependency is distributed under):
        https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.35/LICENSE
    Expected size: 35149 bytes.

    The expected SHA-256 is read from scripts/license.sha256 (pinned value,
    verified by code review):
        3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986

    If the download does not match the pinned hash the script refuses to touch
    LICENSE (exit 3). "UNPINNED" in scripts/license.sha256 is still handled as
    fail-closed (requires -Force).

.PARAMETER Url
    Override the download URL.

.PARAMETER Force
    Allow overwriting LICENSE when the pinned hash is the literal "UNPINNED".
#>
[CmdletBinding()]
param(
    [string]$Url = "https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.35/LICENSE",
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$licensePath = Join-Path $repoRoot "LICENSE"
$pinPath = Join-Path $PSScriptRoot "license.sha256"

$expectedSize = 35149

$pinned = "UNPINNED"
if (Test-Path -LiteralPath $pinPath) {
    $pinned = (Get-Content -LiteralPath $pinPath -Raw).Trim()
}

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("aether-license-" + [Guid]::NewGuid().ToString("N") + ".txt")

try {
    Write-Host "downloading $Url"
    Invoke-WebRequest -Uri $Url -OutFile $tmp -UseBasicParsing

    $actual = (Get-FileHash -LiteralPath $tmp -Algorithm SHA256).Hash.ToLowerInvariant()
    $size = (Get-Item -LiteralPath $tmp).Length
    Write-Host ("downloaded sha256: {0} ({1} bytes)" -f $actual, $size)

    if ($pinned -eq "UNPINNED") {
        if (-not $Force) {
            Write-Error "scripts/license.sha256 is still UNPINNED; verify the hash against a trusted source, pin it, then re-run."
            exit 3
        }
        Write-Warning "-Force given with UNPINNED pin: accepting the downloaded text and pinning $actual"
        Set-Content -LiteralPath $pinPath -Value $actual -Encoding ASCII
    }
    elseif ($actual -ne $pinned) {
        Write-Error ("sha256 mismatch: pinned {0}, got {1}. LICENSE not modified." -f $pinned, $actual)
        exit 3
    }

    if ($size -ne $expectedSize) {
        Write-Warning ("unexpected size {0} (expected {1}); hash matched the pin, continuing." -f $size, $expectedSize)
    }

    $header = @(
        "Aether Clash — project license",
        "Copyright (C) Aether Clash contributors",
        "SPDX-License-Identifier: GPL-3.0-only",
        "",
        "All files in this repository are licensed under the GNU General Public License,",
        "version 3. The verbatim license text follows.",
        "",
        "----------------------------------------------------------------------",
        ""
    ) -join "`n"

    $body = Get-Content -LiteralPath $tmp -Raw
    [System.IO.File]::WriteAllText($licensePath, ($header + $body), [System.Text.UTF8Encoding]::new($false))
    Write-Host "LICENSE replaced with the verbatim GPLv3 text (+ project header)."
    exit 0
}
finally {
    if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }
}
