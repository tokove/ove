<#
.SYNOPSIS
    Optional Windows toolchain installer for building ove Release natively.
    Installs VS 2022 Build Tools (C++ + Windows 11 SDK) and Rustup (x86_64-pc-windows-msvc).
#>
param(
    [ValidateSet("C", "D")]
    [string]$CacheDrive = "D"
)

$ErrorActionPreference = "Stop"

Write-Host "=== ove Windows Toolchain Setup ===" -ForegroundColor Cyan
Write-Host "Target cache drive: ${CacheDrive}:\"

if ($CacheDrive -eq "D") {
    $cargoHome = "D:\rust\cargo"
    $rustupHome = "D:\rust\rustup"
    $targetDir = "D:\rust\ove-target"
    New-Item -ItemType Directory -Force -Path $cargoHome, $rustupHome, $targetDir | Out-Null

    [Environment]::SetEnvironmentVariable("CARGO_HOME", $cargoHome, "User")
    [Environment]::SetEnvironmentVariable("RUSTUP_HOME", $rustupHome, "User")
    [Environment]::SetEnvironmentVariable("CARGO_TARGET_DIR", $targetDir, "User")
    $env:CARGO_HOME = $cargoHome
    $env:RUSTUP_HOME = $rustupHome
    $env:CARGO_TARGET_DIR = $targetDir

    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($userPath -notlike "*$cargoHome\bin*") {
        [Environment]::SetEnvironmentVariable("Path", "$cargoHome\bin;$userPath", "User")
        $env:Path = "$cargoHome\bin;$env:Path"
    }
}

Write-Host "`n[1/2] Installing Visual Studio 2022 Build Tools (C++ workload + Windows 11 SDK)..." -ForegroundColor Yellow
winget install --id Microsoft.VisualStudio.2022.BuildTools --exact --silent `
    --override "--quiet --wait --norestart --nocache --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"

Write-Host "`n[2/2] Installing Rustup (x86_64-pc-windows-msvc)..." -ForegroundColor Yellow
winget install --id Rustlang.Rustup --exact --silent

Write-Host "`nSetup finished. Open a fresh PowerShell window and run: .\scripts\build-release.ps1" -ForegroundColor Green
