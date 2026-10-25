<#
.SYNOPSIS
    crag installer — fetches the released binary for this machine.

.DESCRIPTION
    irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex

    Only the x86_64-pc-windows-msvc target exists (the release workflow does
    not build ARM64 Windows yet); this script targets that one build and
    says so plainly on any other architecture rather than resolving to an
    asset URL that 404s.

.PARAMETER Version
    Pin a release tag. Defaults to the latest release.

.PARAMETER CragHome
    Install root. Defaults to $env:USERPROFILE\.crag; binary lands in
    <CragHome>\bin\crag.exe.
#>
[CmdletBinding()]
param(
    [string]$Version,
    [string]$CragHome = "$env:USERPROFILE\.crag"
)

$ErrorActionPreference = 'Stop'
$Repo   = 'WhitehatD/crag'
$BinDir = "$CragHome\bin"

function Say($msg)  { Write-Host "  $msg" }
function Die($msg)  { Write-Error "error: $msg"; exit 1 }

if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    Die "unsupported architecture: $env:PROCESSOR_ARCHITECTURE`n       only x86_64-pc-windows-msvc is built today. Build from source with:`n       cargo install --git https://github.com/$Repo crag"
}
$target = 'x86_64-pc-windows-msvc'

if (-not $Version) {
    Say "resolving latest release..."
    try {
        $release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
        $Version = $release.tag_name
    } catch {
        Die "could not resolve the latest release tag -- pass -Version to pin one explicitly"
    }
}

$asset = "crag-$Version-$target.zip"
$base  = "https://github.com/$Repo/releases/download/$Version"

Write-Host "`ncrag $Version ($target)`n"

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ([System.IO.Path]::GetRandomFileName())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $zipPath = Join-Path $tmp $asset
    Say "downloading $asset"
    try {
        Invoke-WebRequest -Uri "$base/$asset" -OutFile $zipPath
    } catch {
        Die "download failed: $base/$asset"
    }

    # ── Verify before trusting ────────────────────────────────────────────
    $shaPath = Join-Path $tmp "$asset.sha256"
    try {
        Invoke-WebRequest -Uri "$base/$asset.sha256" -OutFile $shaPath -ErrorAction Stop
        # Release checksums are `sha256sum` format: "<hash>  <filename>".
        $expected = (Get-Content $shaPath).Split(' ')[0].Trim()
        $actual   = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLower()
        if ($expected -ne $actual) {
            Die "checksum mismatch`n       expected $expected`n       actual   $actual"
        }
        Say "checksum ok"
    } catch {
        Say "no published checksum for this asset -- skipping verification"
    }

    # ── Install ───────────────────────────────────────────────────────────
    Expand-Archive -Path $zipPath -DestinationPath $tmp -Force
    $extracted = Join-Path $tmp "crag-$Version-$target\crag.exe"
    if (-not (Test-Path $extracted)) { Die "archive did not contain the expected binary" }

    New-Item -ItemType Directory -Path $BinDir -Force | Out-Null
    $dest = "$BinDir\crag.exe"
    # Rename-over, never write-in-place: a running daemon or MCP bridge holds
    # the old file open, and Windows permits renaming a running executable
    # but not overwriting its bytes in place.
    if (Test-Path $dest) {
        $old = "$BinDir\crag.exe.old-$([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())"
        Rename-Item -Path $dest -NewName (Split-Path $old -Leaf) -ErrorAction SilentlyContinue
    }
    Copy-Item -Path $extracted -Destination $dest -Force

    Say "installed $dest"
    Write-Host ""
    & $dest --help 2>&1 | Select-Object -First 1 | ForEach-Object { Write-Host "  $_" }
    Write-Host ""

    # On PATH for every new terminal (user scope, no administrator needed).
    $userPath = [Environment]::GetEnvironmentVariable('PATH', 'User')
    if (($userPath -split ';') -notcontains $BinDir) {
        [Environment]::SetEnvironmentVariable('PATH', "$userPath;$BinDir", 'User')
        $env:PATH = "$env:PATH;$BinDir"
        Say "added $BinDir to PATH (new terminals)"
    }

    # Set everything up: the memory, the background service, every agent
    # found. $env:CRAG_NO_INIT installs the binary and stops there.
    if (-not $env:CRAG_NO_INIT) {
        Write-Host ""
        & $dest init
    }
} finally {
    Remove-Item -Path $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
