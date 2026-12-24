# One-command Orbit CLI installer for Windows (PowerShell) with fail-closed SHA256SUMS verification.
# Usage:
#   irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
#   .\scripts\install.ps1 [-Version v0.3.0] [-Prefix "$env:LOCALAPPDATA\orbit\bin"] [-SourceDir DIR] [-DryRun] [-NoSetup]

[CmdletBinding()]
param(
    [string]$Version = "latest",
    [string]$Prefix = $(Join-Path $env:LOCALAPPDATA "orbit\bin"),
    [string]$SourceDir = "",
    [string]$Repo = "orbit-harness/orbit",
    [switch]$DryRun,
    [switch]$NoSetup,
    [switch]$Yes
)

$ErrorActionPreference = "Stop"
$Target = "x86_64-pc-windows-msvc"

if ($SourceDir -ne "") {
    if ($Version -eq "latest") {
        $Candidate = Get-ChildItem -Path $SourceDir -Filter "orbit-*-$Target.zip" | Sort-Object Name | Select-Object -Last 1
        if (-not $Candidate) {
            throw "No archive matching orbit-*-$Target.zip found in $SourceDir"
        }
        $Asset = $Candidate.Name
        $ArchivePath = $Candidate.FullName
    } else {
        $Asset = "orbit-$Version-$Target.zip"
        $ArchivePath = Join-Path $SourceDir $Asset
    }
    $SumsPath = Join-Path $SourceDir "SHA256SUMS"
    $ArchiveRef = $ArchivePath
    $SumsRef = $SumsPath
} else {
    if ($Version -eq "latest") {
        $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
        $Version = $Release.tag_name
        if (-not $Version) {
            throw "Could not resolve latest release tag for $Repo; pass -Version <tag>"
        }
    }
    $Asset = "orbit-$Version-$Target.zip"
    $BaseUrl = "https://github.com/$Repo/releases/download/$Version"
    $ArchiveRef = "$BaseUrl/$Asset"
    $SumsRef = "$BaseUrl/SHA256SUMS"
}

$DestBin = Join-Path $Prefix "orbit.exe"

if ($DryRun) {
    Write-Output "Orbit installer (dry-run)"
    Write-Output "  target:   $Target"
    Write-Output "  archive:  $ArchiveRef"
    Write-Output "  sums:     $SumsRef"
    Write-Output "  dest:     $DestBin"
    exit 0
}

$TmpWork = Join-Path ([System.IO.Path]::GetTempPath()) ("orbit-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpWork | Out-Null

try {
    $ArchiveLocal = Join-Path $TmpWork $Asset
    $SumsLocal = Join-Path $TmpWork "SHA256SUMS"

    if ($SourceDir -ne "") {
        if (-not (Test-Path $ArchivePath)) { throw "Missing archive: $ArchivePath" }
        if (-not (Test-Path $SumsPath)) { throw "Missing SHA256SUMS: $SumsPath" }
        Copy-Item -Path $ArchivePath -Destination $ArchiveLocal -Force
        Copy-Item -Path $SumsPath -Destination $SumsLocal -Force
    } else {
        Invoke-WebRequest -Uri $ArchiveRef -OutFile $ArchiveLocal
        Invoke-WebRequest -Uri $SumsRef -OutFile $SumsLocal
    }

    $ExpectedHash = $null
    foreach ($Line in Get-Content -Path $SumsLocal) {
        if ($Line -match '^\s*([0-9a-fA-F]{64})\s+\*?(.+?)\s*$') {
            if ($Matches[2] -eq $Asset) {
                $ExpectedHash = $Matches[1].ToLowerInvariant()
                break
            }
        }
    }
    if (-not $ExpectedHash) {
        Write-Error "Missing checksum entry for $Asset in SHA256SUMS"
        exit 3
    }

    $ActualHash = (Get-FileHash -Path $ArchiveLocal -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualHash -ne $ExpectedHash) {
        Write-Error "Checksum mismatch for ${Asset}: expected $ExpectedHash, got $ActualHash"
        exit 3
    }

    $ExtractDir = Join-Path $TmpWork "extract"
    Expand-Archive -Path $ArchiveLocal -DestinationPath $ExtractDir -Force
    $ExtractedBin = Join-Path $ExtractDir "orbit.exe"
    if (-not (Test-Path $ExtractedBin)) {
        throw "Archive $Asset missing orbit.exe"
    }

    New-Item -ItemType Directory -Force -Path $Prefix | Out-Null
    Copy-Item -Path $ExtractedBin -Destination $DestBin -Force
    Write-Output "Installed orbit ($Target, sha256=$ActualHash) -> $DestBin"

    if (-not $NoSetup) {
        if ($Yes) {
            & $DestBin install --global --yes
        } else {
            Write-Output "Next step: run '$DestBin install --global' to choose harnesses, skills, and TUI options."
        }
    }
} finally {
    Remove-Item -Path $TmpWork -Recurse -Force -ErrorAction SilentlyContinue
}
