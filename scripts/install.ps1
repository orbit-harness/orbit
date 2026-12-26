# One-command Orbit CLI installer for Windows (PowerShell) with fail-closed SHA256SUMS verification.
# Usage:
#   irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
#   .\scripts\install.ps1 [-Version v0.3.2] [-Prefix "$env:LOCALAPPDATA\orbit\bin"] [-SourceDir DIR] [-DryRun] [-NoSetup] [-Yes] [-Force]

[CmdletBinding()]
param(
    [string]$Version = "latest",
    [string]$Prefix = $(Join-Path $env:LOCALAPPDATA "orbit\bin"),
    [string]$SourceDir = "",
    [string]$Repo = "orbit-harness/orbit",
    [switch]$DryRun,
    [switch]$NoSetup,
    [switch]$Yes,
    [switch]$Force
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
        $Version = $Asset.Substring("orbit-".Length, $Asset.Length - "orbit-".Length - "-$Target.zip".Length)
    } else {
        $Asset = "orbit-$Version-$Target.zip"
        $ArchivePath = Join-Path $SourceDir $Asset
    }
    $SumsPath = Join-Path $SourceDir "SHA256SUMS"
    $ArchiveRef = $ArchivePath
    $SumsRef = $SumsPath
} else {
    if ($Version -eq "latest") {
        try {
            $Resp = Invoke-WebRequest -Uri "https://github.com/$Repo/releases/latest" -MaximumRedirection 0 -ErrorAction SilentlyContinue
            if ($Resp.Headers.Location -and $Resp.Headers.Location -match '/releases/tag/([^/?#]+)') {
                $Version = $Matches[1]
            }
        } catch {
            if ($_.Exception.Response -and $_.Exception.Response.Headers.Location) {
                $Loc = $_.Exception.Response.Headers.Location.ToString()
                if ($Loc -match '/releases/tag/([^/?#]+)') { $Version = $Matches[1] }
            }
        }
        if ($Version -eq "latest" -or -not $Version) {
            $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
            $Version = $Release.tag_name
        }
        if (-not $Version -or $Version -eq "latest") {
            throw "Could not resolve latest release tag for $Repo; pass -Version <tag>"
        }
    }
    $Asset = "orbit-$Version-$Target.zip"
    $BaseUrl = "https://github.com/$Repo/releases/download/$Version"
    $ArchiveRef = "$BaseUrl/$Asset"
    $SumsRef = "$BaseUrl/SHA256SUMS"
}

$DestBin = Join-Path $Prefix "orbit.exe"
$ConfigDir = if ($env:ORBIT_CONFIG_DIR) { $env:ORBIT_CONFIG_DIR } else { Join-Path $env:USERPROFILE ".config\orbit" }
$SettingsFile = Join-Path $ConfigDir "settings.json"
$HasConfig = Test-Path $SettingsFile
$TargetVerNoV = $Version.TrimStart("v")
$InstalledVer = ""
if (Test-Path $DestBin) {
    try {
        $VerOut = (& $DestBin --version 2>$null | Select-Object -First 1)
        if ($VerOut -match '^orbit\s+(\S+)') { $InstalledVer = $Matches[1] }
    } catch {}
}

if ($DryRun) {
    Write-Output "Orbit installer (dry-run)"
    Write-Output "  target:   $Target"
    Write-Output "  archive:  $ArchiveRef"
    Write-Output "  sums:     $SumsRef"
    Write-Output "  dest:     $DestBin"
    exit 0
}

if (-not $Force -and $InstalledVer -ne "" -and $InstalledVer -eq $TargetVerNoV) {
    Write-Host " UP TO DATE " -BackgroundColor Green -ForegroundColor Black -NoNewline
    Write-Host " Orbit v$InstalledVer is already installed -> $DestBin" -ForegroundColor Green
    if (-not $NoSetup) {
        if ($HasConfig) {
            Write-Output "Global setup already exists ($SettingsFile). Run 'orbit install --global' to reconfigure, 'orbit update' to upgrade, or pass -Force to reinstall."
        } elseif ($Yes) {
            & $DestBin install --global --yes --format text
        } elseif ([Environment]::UserInteractive -and -not [Console]::IsOutputRedirected) {
            & $DestBin install --global --format text
        }
    }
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
        Write-Host "[1/3] Reading local archive $Asset..." -ForegroundColor Cyan
        Copy-Item -Path $ArchivePath -Destination $ArchiveLocal -Force
        Copy-Item -Path $SumsPath -Destination $SumsLocal -Force
    } else {
        Write-Host "[1/3] Downloading $Asset..." -ForegroundColor Cyan
        Invoke-WebRequest -Uri $ArchiveRef -OutFile $ArchiveLocal
        Invoke-WebRequest -Uri $SumsRef -OutFile $SumsLocal
    }

    Write-Host "[2/3] Verifying SHA256SUMS..." -ForegroundColor Cyan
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

    Write-Host "[3/3] Installing binary to $DestBin..." -ForegroundColor Cyan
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
            & $DestBin install --global --yes --format text
        } elseif ($HasConfig -and -not $Force) {
            & $DestBin install --global --refresh --format text
        } elseif ([Environment]::UserInteractive -and -not [Console]::IsOutputRedirected) {
            & $DestBin install --global --format text
        } else {
            Write-Output "Next step: run '$DestBin install --global' to choose language, harnesses, skills, and TUI options."
        }
    }
} finally {
    Remove-Item -Path $TmpWork -Recurse -Force -ErrorAction SilentlyContinue
}
