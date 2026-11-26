<#
.SYNOPSIS
    Builds the native Windows Release executable for ove (`target\release\ove.exe`).
#>
param(
    [string]$TargetDir = $env:CARGO_TARGET_DIR
)

$ErrorActionPreference = "Stop"

Write-Host "=== ove Windows Release Build ===" -ForegroundColor Cyan

if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
    throw "cargo.exe not found in PATH. Run .\scripts\setup-windows.ps1 or install Rust (x86_64-pc-windows-msvc)."
}

$vswhere = "C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vswhere) {
    $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $vsPath) {
        Write-Warning "MSVC C++ Build Tools were not detected via vswhere. Linker errors may occur."
    } else {
        Write-Host "MSVC Build Tools: $vsPath"
    }
}

$wv2 = (Get-ItemProperty "HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" -ErrorAction SilentlyContinue).pv
Write-Host "WebView2 Runtime: $(if ($wv2) { $wv2 } else { 'NOT FOUND - install Microsoft Edge WebView2 Runtime' })"
Write-Host "Rustc: $(rustc --version)"

$sw = [System.Diagnostics.Stopwatch]::StartNew()
cargo build --locked --release --bin ove
$sw.Stop()

$exeDir = if ($TargetDir) { Join-Path $TargetDir "release" } else { Join-Path (Get-Location) "target\release" }
$exePath = Join-Path $exeDir "ove.exe"
if (-not (Test-Path $exePath)) {
    throw "Expected Release executable not found at $exePath"
}

$requiredNotices = @("LICENSE", "THIRD_PARTY_NOTICES.md", "licenses\EB-Garamond-OFL-1.1.txt", "licenses\LICENSE-LUCIDE.txt", "licenses\LICENSE-APACHE-2.0.txt", "licenses\LICENSE-MPL-2.0.txt")
$missingNotices = $requiredNotices | Where-Object { -not (Test-Path $_) }
if ($missingNotices.Count -gt 0) {
    throw "Missing required release license/notice files: $($missingNotices -join ', ')"
}

$sizeMB = [math]::Round((Get-Item $exePath).Length / 1MB, 2)
Write-Host "`nBuild succeeded in $([math]::Round($sw.Elapsed.TotalSeconds, 1))s" -ForegroundColor Green
Write-Host "Release binary: $exePath ($sizeMB MB)" -ForegroundColor Green
Write-Host "Redistribution notices verified: LICENSE, THIRD_PARTY_NOTICES.md, licenses\" -ForegroundColor Green
Write-Host "Next step: .\scripts\verify-prototype.ps1" -ForegroundColor Cyan
