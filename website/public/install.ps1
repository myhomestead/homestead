# Homestead installer for Windows (x86_64)
# Usage:
#   irm https://myhomestead.dev/install.ps1 | iex
#   $env:HOMESTEAD_VERSION="v0.1.0"; irm https://myhomestead.dev/install.ps1 | iex

$ErrorActionPreference = "Stop"

$Repo = "myhomestead/homestead"
$Target = "x86_64-pc-windows-msvc"
$InstallDir = if ($env:HOMESTEAD_INSTALL_DIR) {
    $env:HOMESTEAD_INSTALL_DIR
} else {
    Join-Path $env:LOCALAPPDATA "Programs\Homestead\bin"
}

if ($env:HOMESTEAD_VERSION) {
    $Version = if ($env:HOMESTEAD_VERSION.StartsWith("v")) { $env:HOMESTEAD_VERSION } else { "v$($env:HOMESTEAD_VERSION)" }
} else {
    $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ "User-Agent" = "homestead-installer" }
    $Version = $Release.tag_name
    if (-not $Version) {
        throw "Could not determine latest Homestead release; set `$env:HOMESTEAD_VERSION (e.g. v0.1.0)."
    }
}

$Archive = "homestead-$Version-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Version"
$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("homestead-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TempDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $TempDir $Archive
    $SumsPath = Join-Path $TempDir "SHA256SUMS.txt"

    Write-Host "Downloading Homestead $Version ($Target)..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    $Expected = $null
    foreach ($Line in Get-Content $SumsPath) {
        if ($Line -match '^([0-9a-fA-F]{64})\s+\*?(.+)$') {
            if ($Matches[2].Trim() -eq $Archive) {
                $Expected = $Matches[1].ToLowerInvariant()
                break
            }
        }
    }
    if (-not $Expected) {
        throw "Could not find checksum for $Archive in SHA256SUMS.txt"
    }

    $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected) {
        throw "Checksum mismatch for $Archive (expected $Expected, got $Actual)"
    }

    $ExtractDir = Join-Path $TempDir "extracted"
    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force

    $BinSrc = Join-Path $ExtractDir "homestead-$Version-$Target\homestead.exe"
    if (-not (Test-Path $BinSrc)) {
        throw "Expected homestead.exe not found in archive"
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Copy-Item -Path $BinSrc -Destination (Join-Path $InstallDir "homestead.exe") -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $PathEntries = if ($UserPath) { $UserPath -split ";" } else { @() }
    if ($PathEntries -notcontains $InstallDir) {
        $NewPath = if ($UserPath) { "$UserPath;$InstallDir" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        $env:Path = "$env:Path;$InstallDir"
        Write-Host "Added $InstallDir to your User PATH (restart open terminals if needed)."
    }

    Write-Host ""
    Write-Host "Installed Homestead $Version to $(Join-Path $InstallDir 'homestead.exe')"
    Write-Host ""
    Write-Host "Get started:"
    Write-Host "  homestead serve --open"
} finally {
    Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
}
