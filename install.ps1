# KryptonDB Windows installer — downloads from GitHub Releases (no self-hosted files).
# Usage: irm https://raw.githubusercontent.com/nhrbuilds/kryptondb/main/install.ps1 | iex
# Prefer install.mjs if you have node/bun/yarn (cross-platform, no PowerShell dependency).
$ErrorActionPreference = "Stop"

$Repo = "nhrbuilds/kryptondb"
$Version = $env:VERSION
if (-not $Version) { $Version = "latest" }

$Arch = "x86_64"
if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { $Arch = "aarch64" }

$Target = "windows-$Arch"
$Tag = $Version
if ($Version -eq "latest") {
    $r = Invoke-RestMethod "https://api.github.com/repos/$Repo/releases/latest"
    $Tag = $r.tag_name
}

$Asset = "kryptondb-$($Tag.TrimStart('v'))-$Target.zip"
$Url = "https://github.com/$Repo/releases/download/$Tag/$Asset"

$InstallBin = $env:INSTALL_BIN
if (-not $InstallBin) {
    $InstallBin = "$env:LOCALAPPDATA\kryptondb"
}
$existingPath = [Environment]::GetEnvironmentVariable("Path", "User")
$pathParts = $existingPath -split ";" | Where-Object { $_.Trim() -ne "" }
if ($pathParts -notcontains $InstallBin) {
    [Environment]::SetEnvironmentVariable("Path", ($pathParts + $InstallBin) -join ";", "User")
}

Write-Host "Installing KryptonDB $Tag ($Target) -> $InstallBin\kryptondb.exe"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$Tmp = Join-Path ([IO.Path]::GetTempPath()) "kryptondb-install"
New-Item -ItemType Directory -Force -Path $Tmp | Out-Null
try {
    Invoke-WebRequest -Uri $Url -OutFile (Join-Path $Tmp $Asset) -UseBasicParsing

    # Verify the release checksum before executing anything from the archive.
    try {
        $SumContent = (Invoke-WebRequest -Uri "$Url.sha256" -UseBasicParsing).Content
    } catch {
        throw "checksum unavailable for $Asset; refusing to install an unverified binary"
    }
    $Expected = ($SumContent.Trim() -split '\s+')[0].ToLower()
    if ($Expected -notmatch '^[0-9a-f]{64}$') { throw "malformed checksum file for $Asset" }
    $Actual = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $Tmp $Asset)).Hash.ToLower()
    if ($Actual -ne $Expected) {
        throw "checksum mismatch for ${Asset}: expected $Expected, got $Actual"
    }
    Write-Host "checksum ok ($Expected)"

    Expand-Archive -Path (Join-Path $Tmp $Asset) -DestinationPath $Tmp -Force
    $Bin = Get-ChildItem -Path $Tmp -Filter kryptondb.exe -Recurse | Select-Object -First 1
    if (-not $Bin) { throw "kryptondb.exe not found in archive" }
    New-Item -ItemType Directory -Force -Path $InstallBin | Out-Null
    Copy-Item $Bin.FullName (Join-Path $InstallBin "kryptondb.exe") -Force
} finally {
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}

& (Join-Path $InstallBin "kryptondb.exe") --version
Write-Host "Run: kryptondb run --port 27017 --socket \\.\pipe\kryptondb"
