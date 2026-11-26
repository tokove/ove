<#
.SYNOPSIS
    Starts a local interactive HTTP verification server on http://127.0.0.1:3000/
    and launches the Release build of ove.exe with telemetry capture enabled.
#>
param(
    [string]$RepoPath = (Get-Location).Path,
    [string]$ExePath = "",
    [int]$Port = 3000,
    [switch]$AutoOpenUrl
)

$ErrorActionPreference = "Stop"

if (-not $ExePath) {
    $candidates = @(
        (Join-Path (Get-Location) "dist\ove-windows-x86_64\ove.exe"),
        $(if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR "release\ove.exe" } else { Join-Path (Get-Location) "target\release\ove.exe" })
    )
    $ExePath = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
$exePath = $ExePath
if (-not $exePath -or -not (Test-Path $exePath)) {
    throw "Release binary not found. Place CI artifact at .\dist\ove-windows-x86_64\ove.exe, pass -ExePath, or run .\scripts\build-release.ps1 first."
}

$benchDir = Join-Path (Get-Location) "bench-results"
New-Item -ItemType Directory -Force -Path $benchDir | Out-Null
$telemetryPath = Join-Path $benchDir "ove-telemetry.json"

# Lightweight background PowerShell HTTP listener for localhost:3000 WebView2 validation
$serverJob = Start-Job -ScriptBlock {
    param($listenPort)
    $listener = [System.Net.HttpListener]::new()
    $listener.Prefixes.Add("http://127.0.0.1:$listenPort/")
    $listener.Prefixes.Add("http://localhost:$listenPort/")
    $listener.Start()
    try {
        while ($listener.IsListening) {
            $ctx = $listener.GetContext()
            $path = $ctx.Request.Url.AbsolutePath
            $now = (Get-Date).ToString("HH:mm:ss.fff")
            $html = if ($path -eq "/page2") {
                @"
<!doctype html><html><head><meta charset="utf-8"><title>ove verify — Page 2</title>
<style>body{font-family:'Segoe UI',sans-serif;background:#FFFEFB;color:#2D2A24;padding:40px;max-width:620px;margin:auto}
a{color:#C2603F}</style></head><body>
<h2>Navigation History Test (Page 2)</h2>
<p>Loaded at <b>$now</b>. Use the browser toolbar <b>← Back</b> and <b>→ Forward</b> buttons to verify WebView2 history.</p>
<p><a href="/">← Return to Page 1</a></p>
</body></html>
"@
            } else {
                @"
<!doctype html><html><head><meta charset="utf-8"><title>ove local preview</title>
<style>body{font-family:'Segoe UI',sans-serif;background:#FFFEFB;color:#2D2A24;padding:42px;max-width:640px;margin:auto}
.pill{display:inline-block;padding:3px 10px;border-radius:999px;background:#FBF0EA;border:1px solid #F1DDD2;color:#B4583A;font-size:12px}
input{padding:7px 10px;border:1px solid #D9D3C6;border-radius:6px;background:#FAF9F5;width:280px}
button{padding:7px 14px;border-radius:6px;border:0;background:#D97757;color:#fff;cursor:pointer;margin-left:8px}
a{color:#C2603F}</style></head><body>
<span class="pill">localhost:$listenPort · loaded $now</span>
<h1 style="font-family:Georgia,serif;font-weight:400;font-size:38px;margin:14px 0 10px">One window for code, web, and shell.</h1>
<p style="color:#6F685B">Type below to verify WebView2 keyboard focus, then switch back to a Code tab or Terminal pane.</p>
<p><input id="probe" placeholder="Focus & keyboard input check..." /><button onclick="document.getElementById('cnt').textContent = (+document.getElementById('cnt').textContent)+1">Clicks: <span id="cnt">0</span></button></p>
<p><a href="/page2">Go to Page 2 (test Back / Forward / Reload) →</a></p>
</body></html>
"@
            }
            $buf = [System.Text.Encoding]::UTF8.GetBytes($html)
            $ctx.Response.ContentType = "text/html; charset=utf-8"
            $ctx.Response.ContentLength64 = $buf.Length
            $ctx.Response.OutputStream.Write($buf, 0, $buf.Length)
            $ctx.Response.OutputStream.Close()
        }
    } finally {
        $listener.Stop()
    }
} -ArgumentList $Port

Write-Host "Local test server listening at http://localhost:$Port/" -ForegroundColor Green
Write-Host "Launching: $exePath `"$RepoPath`" --dump-telemetry `"$telemetryPath`"" -ForegroundColor Cyan

try {
    $oveArgs = @($RepoPath, "--dump-telemetry", $telemetryPath)
    if ($AutoOpenUrl) {
        $oveArgs += @("--open-url", "http://localhost:$Port/")
    }
    $proc = Start-Process -FilePath $exePath -ArgumentList $oveArgs -PassThru
    $proc.WaitForExit()
} finally {
    Stop-Job $serverJob -ErrorAction SilentlyContinue | Out-Null
    Remove-Job $serverJob -Force -ErrorAction SilentlyContinue | Out-Null
}

if (Test-Path $telemetryPath) {
    Write-Host "`n=== Captured Release Telemetry ($telemetryPath) ===" -ForegroundColor Green
    Get-Content $telemetryPath
}
