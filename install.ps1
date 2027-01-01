<#
.SYNOPSIS
    crag installer — fetches the released binary for this machine.

.DESCRIPTION
    irm https://raw.githubusercontent.com/WhitehatD/crag/master/install.ps1 | iex

    For Windows on x64 and on ARM64. On any other architecture it says so
    plainly rather than resolving to an asset URL that 404s.

.PARAMETER Version
    Pin a release tag. Defaults to the latest release. crag stays on a pinned one
    until `crag update on`; else it keeps itself up to date.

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
# Windows PowerShell draws a progress bar for every few bytes, which takes
# longer than the download.
$ProgressPreference = 'SilentlyContinue'
# `irm ... | iex` cannot pass parameters; CRAG_VERSION pins a tag the same
# way it does for install.sh, and CRAG_RELEASES names a mirror laid out as
# GitHub lays its releases out.
if (-not $Version -and $env:CRAG_VERSION) { $Version = $env:CRAG_VERSION }
$Pinned   = $Version
$Repo     = 'WhitehatD/crag'
$Releases = if ($env:CRAG_RELEASES) { $env:CRAG_RELEASES } else { "https://github.com/$Repo/releases" }
$BinDir   = "$CragHome\bin"

function Say($msg)  { Write-Host "  $msg" }
function Die($msg)  { Write-Error "error: $msg"; exit 1 }
function Get-File($url, $to) { Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $to }

# What the machine is, not this shell: a 32-bit one says x86 here and the
# machine's own architecture in the second.
$arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
$target = switch ($arch) {
    'AMD64' { 'x86_64-pc-windows-msvc' }
    'ARM64' { 'aarch64-pc-windows-msvc' }
    default { Die "unsupported architecture: $arch`n       build from source with:`n       cargo install --git https://github.com/$Repo crag" }
}

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ([System.IO.Path]::GetRandomFileName())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    # ── Which version ─────────────────────────────────────────────────────
    # The release's checksums.txt has one sha256sum line per asset, and so
    # names both the version and what it was built for. The latest release is
    # found by it too: GitHub's API answers an address only so many times an
    # hour, and many machines share one.
    $sums = if ($Version) { "$Releases/download/$Version/checksums.txt" } else { "$Releases/latest/download/checksums.txt" }
    $sumsPath = Join-Path $tmp 'checksums.txt'
    try { Get-File $sums $sumsPath } catch { Die "could not download $sums" }
    $asset = $null
    foreach ($line in Get-Content $sumsPath) {
        if ($line -match "^([0-9a-f]{64}) [ *](crag-(.+)-$target\.zip)$") {
            $expected, $asset, $Version = $Matches[1], $Matches[2], $Matches[3]
        }
    }
    if (-not $asset) {
        $which = if ($Version) { $Version } else { 'the latest release' }
        Die "$which was not built for $target`n       build from source with:`n       cargo install --git https://github.com/$Repo crag"
    }

    Write-Host "`ncrag $Version ($target)`n"

    $zipPath = Join-Path $tmp $asset
    $from = "$Releases/download/$Version/$asset"
    Say "downloading $asset"
    try { Get-File $from $zipPath } catch { Die "download failed: $from" }

    # ── Verify before trusting ────────────────────────────────────────────
    # A download that cannot be checked is refused, not installed on trust.
    $actual = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLower()
    if ($expected -ne $actual) {
        Die "checksum mismatch for $asset`n       expected $expected`n       actual   $actual"
    }
    Say "checksum ok"

    # ── Install ───────────────────────────────────────────────────────────
    Expand-Archive -Path $zipPath -DestinationPath $tmp -Force
    $extracted = Join-Path $tmp "crag-$Version-$target\crag.exe"
    if (-not (Test-Path $extracted)) { Die "archive did not contain the expected binary" }

    New-Item -ItemType Directory -Path $BinDir -Force | Out-Null
    $dest = "$BinDir\crag.exe"
    # Rename-over, never write-in-place: a running MCP bridge holds the old
    # file open, and Windows permits renaming a running executable but not
    # overwriting its bytes in place.
    if (Test-Path $dest) {
        $old = "$BinDir\crag.exe.old-$([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())"
        Rename-Item -Path $dest -NewName (Split-Path $old -Leaf) -ErrorAction SilentlyContinue
    }
    Copy-Item -Path $extracted -Destination $dest -Force

    $says = & $dest --version
    if ($LASTEXITCODE -ne 0) { Die "$dest does not run on this machine" }
    Say "installed $dest"
    Write-Host "`n$says`n"
    # It keeps what this script was told, a version or a mirror, for `crag update`. One from
    # before there were updates does not know the word, and that is no failure.
    $before = $env:CRAG_VERSION
    try {
        $env:CRAG_VERSION = $Pinned
        & $dest update --installed *> $null
    } catch { } finally { $env:CRAG_VERSION = $before }

    # On PATH for every new terminal (user scope, no administrator needed).
    $userPath = [Environment]::GetEnvironmentVariable('PATH', 'User')
    if (($userPath -split ';') -notcontains $BinDir) {
        [Environment]::SetEnvironmentVariable('PATH', "$userPath;$BinDir", 'User')
        $env:PATH = "$env:PATH;$BinDir"
        Say "added $BinDir to PATH (new terminals)"
    }

    # Set everything up: the memory, and every agent found.
    # $env:CRAG_NO_INIT installs the binary and stops there.
    if (-not $env:CRAG_NO_INIT) {
        Write-Host ""
        & $dest init
    }
} finally {
    Remove-Item -Path $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
