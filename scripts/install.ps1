# One-command Orbit CLI installer for Windows (PowerShell 5.1+ & PowerShell 7+) with fail-closed SHA256SUMS verification.
# Usage:
#   irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
#   $env:ORBIT_VERSION="v0.3.7-rc.5"; irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
#   .\scripts\install.ps1 [-Version latest] [-Prefix "$env:LOCALAPPDATA\orbit\bin"] [-SourceDir DIR] [-DryRun] [-NoSetup] [-Yes] [-Force]

[CmdletBinding()]
param(
    [string]$Version = $(if ($env:ORBIT_VERSION) { $env:ORBIT_VERSION } else { "latest" }),
    [string]$Prefix = $(if ($env:ORBIT_PREFIX) { $env:ORBIT_PREFIX } else { Join-Path $env:LOCALAPPDATA "orbit\bin" }),
    [string]$SourceDir = $(if ($env:ORBIT_SOURCE_DIR) { $env:ORBIT_SOURCE_DIR } else { "" }),
    [string]$Repo = $(if ($env:ORBIT_RELEASE_REPO) { $env:ORBIT_RELEASE_REPO } else { "orbit-harness/orbit" }),
    [switch]$DryRun,
    [switch]$NoSetup,
    [switch]$Yes,
    [switch]$Force,
    [switch]$Pre
)

$ErrorActionPreference = "Stop"
if (-not $NoSetup -and $env:ORBIT_NO_SETUP -eq "1") { $NoSetup = $true }
if (-not $Pre -and ($env:ORBIT_PRE -eq "1" -or $env:ORBIT_PRE -eq "true")) { $Pre = $true }
$Target = "x86_64-pc-windows-msvc"
# Detect `irm ... | iex` execution so early exits use `return` and never close the user's PowerShell window.
$IsIex = [string]::IsNullOrEmpty($MyInvocation.MyCommand.Path)
# Ensure TLS 1.2 on Windows PowerShell 5.1 / Windows Server 2022 before calling GitHub.
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {}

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
        if ($Pre) {
            $Releases = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases?per_page=10"
            $Newest = $Releases | Where-Object { -not $_.draft -and $_.tag_name } | Select-Object -First 1
            if ($Newest -and $Newest.tag_name) {
                $Version = "$($Newest.tag_name)".Trim()
            }
            if (-not $Version -or $Version -eq "latest") {
                throw "Could not resolve latest pre-release tag for $Repo; set ORBIT_VERSION or pass -Version <tag>"
            }
        } else {
            try {
                $Resp = Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/$Repo/releases/latest" -MaximumRedirection 0 -ErrorAction SilentlyContinue
                $Loc = $null
                if ($Resp -and $Resp.Headers) {
                    $Loc = if ($Resp.Headers["Location"]) { $Resp.Headers["Location"] } else { $Resp.Headers.Location }
                }
                if ($Loc -and "$Loc" -match '/releases/tag/([^/?#]+)') {
                    $Version = $Matches[1]
                }
            } catch {
                if ($_.Exception.Response -and $_.Exception.Response.Headers) {
                    $Hdrs = $_.Exception.Response.Headers
                    $Loc = if ($Hdrs["Location"]) { $Hdrs["Location"] } else { $Hdrs.Location }
                    if ($Loc -and "$Loc" -match '/releases/tag/([^/?#]+)') { $Version = $Matches[1] }
                }
            }
            if ($Version -eq "latest" -or -not $Version) {
                $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
                $Version = $Release.tag_name
            }
            if (-not $Version -or $Version -eq "latest") {
                throw "Could not resolve latest release tag for $Repo; set ORBIT_VERSION or pass -Version <tag>"
            }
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
    return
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
    return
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
        Invoke-WebRequest -UseBasicParsing -Uri $ArchiveRef -OutFile $ArchiveLocal
        Invoke-WebRequest -UseBasicParsing -Uri $SumsRef -OutFile $SumsLocal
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
        if ($IsIex) { return } else { exit 3 }
    }

    $ActualHash = (Get-FileHash -Path $ArchiveLocal -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualHash -ne $ExpectedHash) {
        Write-Error "Checksum mismatch for ${Asset}: expected $ExpectedHash, got $ActualHash"
        if ($IsIex) { return } else { exit 3 }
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

    # Idempotently add $Prefix to User PATH so `orbit` works in new PowerShell/cmd windows.
    try {
        $NormPrefix = $Prefix.TrimEnd('\', '/')
        $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
        $Entries = @()
        if ($UserPath) {
            $Entries = $UserPath -split ';' | Where-Object { $_ -and $_.Trim() -ne "" }
        }
        $AlreadyInUserPath = $false
        foreach ($Entry in $Entries) {
            if ($Entry.Trim().TrimEnd('\', '/').Equals($NormPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
                $AlreadyInUserPath = $true
                break
            }
        }
        if (-not $AlreadyInUserPath) {
            $NewUserPath = if ($UserPath -and $UserPath.Trim() -ne "") {
                "$($UserPath.TrimEnd(';'));$NormPrefix"
            } else {
                $NormPrefix
            }
            [Environment]::SetEnvironmentVariable("Path", $NewUserPath, "User")
            Write-Output "Added $NormPrefix to your User PATH (open a new terminal if 'orbit' is not yet recognized)."
        }
        if (-not ($env:Path -split ';' | Where-Object { $_.Trim().TrimEnd('\', '/').Equals($NormPrefix, [System.StringComparison]::OrdinalIgnoreCase) })) {
            $env:Path = "$NormPrefix;$env:Path"
        }
    } catch {
        Write-Output "Note: could not update User PATH automatically. Add $Prefix manually with:"
        Write-Output "  [Environment]::SetEnvironmentVariable('Path', `"$Prefix;`$([Environment]::GetEnvironmentVariable('Path','User'))`", 'User')"
    }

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
