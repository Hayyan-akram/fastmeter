<#
.SYNOPSIS
  Build, test, and package FastMeter for sharing with friends (Installer + Portable Zip + OTA version.json).
.EXAMPLE
  .\scripts\release.ps1
  .\scripts\release.ps1 -Version 0.1.1 -UpdateUrl "https://github.com/<user>/fastmeter/releases/latest/download/version.json" -DownloadBaseUrl "https://github.com/<user>/fastmeter/releases/download/v0.1.1"
#>
param(
    [string]$Version = "",
    [string]$UpdateUrl = "https://github.com/fahadsy0d/fastmeter/releases/latest/download/version.json",
    [string]$DownloadBaseUrl = "",
    [string]$Notes = "Bug fixes and improvements",
    [string]$ShareDir = "C:\Dev\fastmeter-share"
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot

try {
    # 1. Resolve / bump version in Cargo.toml and installer\fastmeter.iss
    $cargoPath = Join-Path $RepoRoot "Cargo.toml"
    $cargoRaw = Get-Content $cargoPath -Raw
    if ([string]::IsNullOrWhiteSpace($Version)) {
        if ($cargoRaw -match '(?m)^version\s*=\s*"([^"]+)"') {
            $Version = $Matches[1]
        } else {
            throw "Could not read version from Cargo.toml"
        }
    } else {
        $cargoRaw = [regex]::Replace($cargoRaw, '(?m)^version\s*=\s*"[^"]+"', "version = `"$Version`"", 1)
        Set-Content -Path $cargoPath -Value $cargoRaw -NoNewline
        $issPath = Join-Path $RepoRoot "installer\fastmeter.iss"
        $issRaw = Get-Content $issPath -Raw
        $issRaw = [regex]::Replace($issRaw, '(?m)^#define AppVersion\s+"[^"]+"', "#define AppVersion `"$Version`"", 1)
        Set-Content -Path $issPath -Value $issRaw -NoNewline
    }

    Write-Host "==> Running tests for FastMeter v$Version..." -ForegroundColor Cyan
    cargo test
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

    if (-not [string]::IsNullOrWhiteSpace($UpdateUrl)) {
        $env:FASTMETER_UPDATE_URL = $UpdateUrl
    }

    # 2. Build release binary (use temp target dir if target\release\fastmeter.exe is locked by a running instance)
    $exeOut = Join-Path $RepoRoot "target\release\fastmeter.exe"
    $isLocked = $false
    if (Test-Path $exeOut) {
        try {
            $fs = [System.IO.File]::Open($exeOut, 'Open', 'ReadWrite', 'None')
            $fs.Close()
        } catch {
            $isLocked = $true
        }
    }

    if ($isLocked) {
        Write-Host "==> target\release\fastmeter.exe is running; building installer payload in target_pkg..." -ForegroundColor Yellow
        cargo build --release --target-dir (Join-Path $RepoRoot "target_pkg")
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
        $exeOut = Join-Path $RepoRoot "target_pkg\release\fastmeter.exe"
    } else {
        Write-Host "==> Building target\release\fastmeter.exe..." -ForegroundColor Cyan
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
    }

    # 3. Prepare clean share folder (never includes personal .mp4 videos)
    New-Item -ItemType Directory -Force -Path $ShareDir | Out-Null
    $stage = Join-Path $ShareDir "FastMeter"
    if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $stage | Out-Null

    Copy-Item $exeOut (Join-Path $stage "fastmeter.exe") -Force
    Copy-Item (Join-Path $RepoRoot "assets\skins") (Join-Path $stage "skins") -Recurse -Force
    Copy-Item (Join-Path $RepoRoot "assets\wallpapers") (Join-Path $stage "wallpapers") -Recurse -Force
    Copy-Item (Join-Path $RepoRoot "README.md") (Join-Path $stage "README.md") -Force
    New-Item -ItemType Directory -Force -Path (Join-Path $RepoRoot "installer\Output") | Out-Null
    $stagedIni = Join-Path $RepoRoot "installer\Output\update.ini"
    if (Test-Path $stagedIni) { Remove-Item $stagedIni -Force }
    if (-not [string]::IsNullOrWhiteSpace($UpdateUrl)) {
        Set-Content -Path (Join-Path $stage "update.ini") -Value "UpdateUrl=$UpdateUrl`r`n"
    }

    $zipPath = Join-Path $ShareDir "FastMeter-v$Version-portable.zip"
    if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
    Compress-Archive -Path "$stage\*" -DestinationPath $zipPath -CompressionLevel Optimal
    Write-Host "==> Created portable zip: $zipPath" -ForegroundColor Green

    # 4. Build Inno Setup installer
    $iscc = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1

    if ($iscc) {
        $issFile = Join-Path $RepoRoot "installer\fastmeter.iss"
        & $iscc "/DExePath=$exeOut" $issFile
        if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }

        $builtSetup = Join-Path $RepoRoot "installer\Output\FastMeter-Setup-$Version.exe"
        $shareSetup = Join-Path $ShareDir "FastMeter-Setup-$Version.exe"
        Copy-Item $builtSetup $shareSetup -Force
        $sha = (Get-FileHash -Path $shareSetup -Algorithm SHA256).Hash.ToLower()

        if ([string]::IsNullOrWhiteSpace($DownloadBaseUrl)) {
            $DownloadBaseUrl = "https://github.com/fahadsy0d/fastmeter/releases/download/v$Version"
        }
        $dlUrl = "$($DownloadBaseUrl.TrimEnd('/'))/FastMeter-Setup-$Version.exe"

        $manifestObj = [ordered]@{
            version = $Version
            url     = $dlUrl
            sha256  = $sha
            notes   = $Notes
        }
        $manifestJson = $manifestObj | ConvertTo-Json -Depth 3
        $manifestPath = Join-Path $ShareDir "version.json"
        Set-Content -Path $manifestPath -Value $manifestJson -Encoding UTF8

        Write-Host "==> Created installer: $shareSetup ($sha)" -ForegroundColor Green
        Write-Host "==> Created OTA manifest: $manifestPath" -ForegroundColor Green
    } else {
        Write-Warning "Inno Setup 6 (ISCC.exe) not found; skipped .exe installer build."
    }
} finally {
    Pop-Location
}
