<#
.SYNOPSIS
    Starts a concurrent local interactive HTTP verification server on http://localhost:3000/
    (serving /, /page2, /spa, and non-blocking 8s /slow) and launches the Release build of ove.exe
    with telemetry capture enabled.
#>
param(
    [string]$RepoPath = (Get-Location).Path,
    [string]$ExePath = "",
    [int]$Port = 3000,
    [switch]$AutoOpenUrl,
    [switch]$ServerOnly
)

$ErrorActionPreference = "Stop"

if (-not $ServerOnly) {
    if (-not $ExePath) {
        $candidates = @(
            (Join-Path (Get-Location) "dist\ove-windows-x86_64\ove.exe"),
            $(if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR "release\ove.exe" } else { Join-Path (Get-Location) "target\release\ove.exe" })
        )
        $ExePath = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    }
    if (-not $ExePath -or -not (Test-Path $ExePath)) {
        throw "Release binary not found. Place CI artifact at .\dist\ove-windows-x86_64\ove.exe, pass -ExePath, or run .\scripts\build-release.ps1 first."
    }
}

$serverSource = @'
using System;
using System.Collections.Generic;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Threading;

public sealed class OveVerifyHttpServer : IDisposable
{
    private readonly int _port;
    private readonly List<TcpListener> _listeners = new List<TcpListener>();
    private readonly List<Thread> _acceptThreads = new List<Thread>();
    private volatile bool _running;
    private int _requestSeq;

    public OveVerifyHttpServer(int port)
    {
        _port = port;
    }

    public void Start()
    {
        _running = true;

        TcpListener v4 = new TcpListener(IPAddress.Loopback, _port);
        v4.Start();
        _listeners.Add(v4);
        StartAcceptLoop(v4);

        try
        {
            TcpListener v6 = new TcpListener(IPAddress.IPv6Loopback, _port);
            v6.Start();
            _listeners.Add(v6);
            StartAcceptLoop(v6);
        }
        catch (SocketException)
        {
            // IPv6 loopback unavailable; IPv4 127.0.0.1 listener is active.
        }
    }

    private void StartAcceptLoop(TcpListener listener)
    {
        Thread thread = new Thread(delegate()
        {
            while (_running)
            {
                try
                {
                    TcpClient client = listener.AcceptTcpClient();
                    ThreadPool.QueueUserWorkItem(HandleClient, client);
                }
                catch (SocketException)
                {
                    if (!_running) break;
                }
                catch (ObjectDisposedException)
                {
                    break;
                }
                catch (InvalidOperationException)
                {
                    break;
                }
            }
        });
        thread.IsBackground = true;
        thread.Start();
        _acceptThreads.Add(thread);
    }

    private void HandleClient(object state)
    {
        TcpClient client = (TcpClient)state;
        try
        {
            client.NoDelay = true;
            client.ReceiveTimeout = 5000;
            client.SendTimeout = 5000;

            NetworkStream stream = client.GetStream();
            string requestLine = ReadRequestHeaders(stream);
            if (string.IsNullOrEmpty(requestLine))
            {
                return;
            }

            string[] parts = requestLine.Split(' ');
            string rawTarget = parts.Length >= 2 ? parts[1] : "/";
            string path = rawTarget;
            string query = "";
            int qIndex = rawTarget.IndexOf('?');
            if (qIndex >= 0)
            {
                path = rawTarget.Substring(0, qIndex);
                query = rawTarget.Substring(qIndex + 1);
            }

            int seq = Interlocked.Increment(ref _requestSeq);
            string startedAt = DateTime.Now.ToString("HH:mm:ss.fff");

            if (path == "/favicon.ico")
            {
                WriteResponse(stream, "204 No Content", "text/plain; charset=utf-8", "");
                return;
            }

            if (path == "/health")
            {
                WriteResponse(stream, "200 OK", "text/plain; charset=utf-8", "ok");
                return;
            }

            if (path == "/slow")
            {
                int delayMs = ParseDelayMs(query, 8000);
                int elapsed = 0;
                while (_running && elapsed < delayMs)
                {
                    if (IsPeerDisconnected(client))
                    {
                        return;
                    }
                    int step = Math.Min(100, delayMs - elapsed);
                    Thread.Sleep(step);
                    elapsed += step;
                }
                if (!_running)
                {
                    return;
                }
                string finishedAt = DateTime.Now.ToString("HH:mm:ss.fff");
                string slowHtml = BuildSlowPage(seq, delayMs, startedAt, finishedAt);
                WriteResponse(stream, "200 OK", "text/html; charset=utf-8", slowHtml);
                return;
            }

            if (path == "/" || path == "/index.html")
            {
                WriteResponse(stream, "200 OK", "text/html; charset=utf-8", BuildHomePage(seq, startedAt));
                return;
            }

            if (path == "/page2")
            {
                WriteResponse(stream, "200 OK", "text/html; charset=utf-8", BuildPage2(seq, startedAt));
                return;
            }

            if (path == "/spa" || path.StartsWith("/spa/"))
            {
                WriteResponse(stream, "200 OK", "text/html; charset=utf-8", BuildSpaPage(seq, startedAt, path));
                return;
            }

            WriteResponse(stream, "404 Not Found", "text/html; charset=utf-8", BuildNotFoundPage(path));
        }
        catch (IOException)
        {
            // Peer closed connection mid-request (expected when closing a /slow tab).
        }
        catch (SocketException)
        {
        }
        catch (ObjectDisposedException)
        {
        }
        finally
        {
            try { client.Close(); } catch { }
        }
    }

    private static bool IsPeerDisconnected(TcpClient client)
    {
        try
        {
            Socket sock = client.Client;
            return sock == null || (sock.Poll(0, SelectMode.SelectRead) && sock.Available == 0);
        }
        catch
        {
            return true;
        }
    }

    private static int ParseDelayMs(string query, int defaultMs)
    {
        if (string.IsNullOrEmpty(query)) return defaultMs;
        string[] pairs = query.Split('&');
        for (int i = 0; i < pairs.Length; i++)
        {
            if (pairs[i].StartsWith("ms="))
            {
                int parsed;
                if (int.TryParse(pairs[i].Substring(3), out parsed))
                {
                    if (parsed < 100) return 100;
                    if (parsed > 30000) return 30000;
                    return parsed;
                }
            }
        }
        return defaultMs;
    }

    private static string ReadRequestHeaders(NetworkStream stream)
    {
        StringBuilder sb = new StringBuilder();
        byte[] buf = new byte[1024];
        int totalRead = 0;
        while (totalRead < 16384)
        {
            int n = stream.Read(buf, 0, buf.Length);
            if (n <= 0) break;
            sb.Append(Encoding.ASCII.GetString(buf, 0, n));
            totalRead += n;
            string current = sb.ToString();
            if (current.IndexOf("\r\n\r\n", StringComparison.Ordinal) >= 0 ||
                current.IndexOf("\n\n", StringComparison.Ordinal) >= 0)
            {
                break;
            }
        }
        string full = sb.ToString();
        int lineEnd = full.IndexOf('\n');
        if (lineEnd < 0) return full.Trim();
        return full.Substring(0, lineEnd).Trim();
    }

    private static void WriteResponse(NetworkStream stream, string status, string contentType, string body)
    {
        byte[] bodyBytes = Encoding.UTF8.GetBytes(body);
        string header =
            "HTTP/1.1 " + status + "\r\n" +
            "Content-Type: " + contentType + "\r\n" +
            "Content-Length: " + bodyBytes.Length + "\r\n" +
            "Cache-Control: no-store, no-cache, must-revalidate\r\n" +
            "Connection: close\r\n\r\n";
        byte[] headerBytes = Encoding.ASCII.GetBytes(header);
        stream.Write(headerBytes, 0, headerBytes.Length);
        if (bodyBytes.Length > 0)
        {
            stream.Write(bodyBytes, 0, bodyBytes.Length);
        }
        stream.Flush();
    }

    private string BuildHomePage(int seq, string loadedAt)
    {
        StringBuilder markers = new StringBuilder();
        for (int i = 1; i <= 24; i++)
        {
            markers.AppendFormat(
                "<div class=\"marker\"><strong>Scroll Marker #{0:D2}</strong> &mdash; Scroll midway down, switch to a Code tab and type, then switch back to verify this exact scroll offset and input value remain intact.</div>\n",
                i);
        }

        return
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>ove local preview</title>" +
            "<style>" +
            "body{font-family:'Segoe UI',sans-serif;background:#FFFEFB;color:#2D2A24;padding:42px 32px 120px;max-width:680px;margin:auto;line-height:1.6}" +
            ".pill{display:inline-block;padding:3px 10px;border-radius:999px;background:#FBF0EA;border:1px solid #F1DDD2;color:#B4583A;font-size:12px}" +
            ".hud{position:fixed;right:18px;bottom:18px;background:#F5F3EE;border:1px solid #E5DFD3;border-radius:8px;padding:6px 12px;font-size:12px;color:#5E574C;box-shadow:0 2px 8px rgba(45,42,36,0.06)}" +
            "input{padding:8px 11px;border:1px solid #D9D3C6;border-radius:6px;background:#FAF9F5;width:300px;color:#2D2A24}" +
            "button{padding:8px 14px;border-radius:6px;border:0;background:#D97757;color:#fff;cursor:pointer;margin-left:8px}" +
            "nav{display:flex;flex-wrap:wrap;gap:12px;margin:20px 0 28px}" +
            "nav a{color:#C2603F;text-decoration:none;padding:6px 12px;border:1px solid #E9DDD2;border-radius:6px;background:#FBF6F1}" +
            "nav a:hover{background:#F6EBE2}" +
            ".marker{margin:14px 0;padding:24px 18px;border:1px solid #EAE5DA;border-radius:8px;background:#FAF8F3;min-height:48px}" +
            "</style></head><body>" +
            "<div class=\"hud\">Request #" + seq + " &middot; Scroll Y: <strong id=\"sy\">0</strong>px</div>" +
            "<span class=\"pill\">localhost:" + _port + " &middot; loaded " + loadedAt + " &middot; req #" + seq + "</span>" +
            "<h1 style=\"font-family:Georgia,serif;font-weight:400;font-size:38px;margin:14px 0 10px\">One window for code, web, and shell.</h1>" +
            "<p style=\"color:#6F685B\">Type below, increment clicks, and scroll down. Switch to a Code tab (typing should work immediately without clicking the editor), then switch back here to confirm state and scroll offset survive without reload.</p>" +
            "<p><input id=\"probe\" placeholder=\"Focus & keyboard input check...\" />" +
            "<button onclick=\"var el=document.getElementById('cnt');el.textContent=(+el.textContent)+1\">Clicks: <span id=\"cnt\">0</span></button></p>" +
            "<nav>" +
            "<a href=\"/page2\">Page 2 (Full Reload &rarr;)</a>" +
            "<a href=\"/spa\">SPA Route Lab (pushState / #hash &rarr;)</a>" +
            "<a href=\"/slow\">Slow Page (8s Concurrent Delay &rarr;)</a>" +
            "</nav>" +
            markers.ToString() +
            "<script>" +
            "function updateScroll(){document.getElementById('sy').textContent=Math.round(window.scrollY);}" +
            "window.addEventListener('scroll',updateScroll,{passive:true});updateScroll();" +
            "</script></body></html>";
    }

    private string BuildPage2(int seq, string loadedAt)
    {
        return
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>ove verify — Page 2</title>" +
            "<style>body{font-family:'Segoe UI',sans-serif;background:#FFFEFB;color:#2D2A24;padding:42px;max-width:640px;margin:auto;line-height:1.6}" +
            ".pill{display:inline-block;padding:3px 10px;border-radius:999px;background:#FBF0EA;border:1px solid #F1DDD2;color:#B4583A;font-size:12px}" +
            "a{color:#C2603F;margin-right:16px}</style></head><body>" +
            "<span class=\"pill\">/page2 &middot; loaded " + loadedAt + " &middot; req #" + seq + "</span>" +
            "<h2 style=\"font-family:Georgia,serif;font-weight:400;font-size:32px\">Navigation History Test (Page 2)</h2>" +
            "<p>Use the address bar's <b>&larr; Back</b>, <b>&rarr; Forward</b>, and <b>&#8635; Reload</b> controls to verify WebView2 native navigation events and history state.</p>" +
            "<p><a href=\"/\">&larr; Return to Home (/)</a><a href=\"/spa\">Open SPA Route Lab &rarr;</a></p>" +
            "</body></html>";
    }

    private string BuildSpaPage(int seq, string loadedAt, string initialPath)
    {
        return
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>ove SPA — Lab</title>" +
            "<style>" +
            "body{font-family:'Segoe UI',sans-serif;background:#FFFEFB;color:#2D2A24;padding:42px;max-width:680px;margin:auto;line-height:1.6}" +
            ".pill{display:inline-block;padding:3px 10px;border-radius:999px;background:#FBF0EA;border:1px solid #F1DDD2;color:#B4583A;font-size:12px}" +
            ".panel{background:#FAF8F3;border:1px solid #E5DFD3;border-radius:8px;padding:16px 18px;margin:18px 0}" +
            ".btns{display:flex;flex-wrap:wrap;gap:10px;margin:16px 0}" +
            "button{padding:8px 14px;border-radius:6px;border:1px solid #D9C4B4;background:#FBF0EA;color:#9F492C;cursor:pointer}" +
            "button:hover{background:#F5E2D7}" +
            "code{background:#F2EFE8;padding:2px 6px;border-radius:4px}" +
            "a{color:#C2603F}" +
            "</style></head><body>" +
            "<span class=\"pill\">SPA initial load " + loadedAt + " &middot; req #" + seq + " (entry: " + initialPath + ")</span>" +
            "<h2 style=\"font-family:Georgia,serif;font-weight:400;font-size:32px;margin:14px 0 8px\">SPA Client-Side Navigation Lab</h2>" +
            "<p style=\"color:#6F685B\">Each button below updates URL and <code>document.title</code> without reloading the document. Confirm the ove address bar, tab title, and Back/Forward buttons update immediately via WebView2 <code>SourceChanged</code> / <code>HistoryChanged</code> / <code>DocumentTitleChanged</code>.</p>" +
            "<div class=\"btns\">" +
            "<button onclick=\"goPush('/spa/view-a','ove SPA — View A')\">pushState &rarr; /spa/view-a</button>" +
            "<button onclick=\"goPush('/spa/view-b','ove SPA — View B')\">pushState &rarr; /spa/view-b</button>" +
            "<button onclick=\"goReplace('/spa/replaced','ove SPA — Replaced')\">replaceState &rarr; /spa/replaced</button>" +
            "<button onclick=\"goHash('#section-3','ove SPA — Section 3')\">Hash &rarr; #section-3</button>" +
            "</div>" +
            "<div class=\"panel\">" +
            "<div>Document loaded at: <strong>" + loadedAt + "</strong> (stays unchanged across SPA transitions)</div>" +
            "<div>Current location: <code id=\"loc\"></code></div>" +
            "<div>Current document.title: <code id=\"ttl\"></code></div>" +
            "<div>popstate / hashchange count: <strong id=\"pops\">0</strong></div>" +
            "</div>" +
            "<p><a href=\"/\">&larr; Full navigation back to Home (/)</a></p>" +
            "<script>" +
            "var popCount=0;" +
            "function renderState(){" +
            "  document.getElementById('loc').textContent=location.pathname+location.search+location.hash;" +
            "  document.getElementById('ttl').textContent=document.title;" +
            "  document.getElementById('pops').textContent=String(popCount);" +
            "}" +
            "function goPush(path,title){history.pushState({path:path,title:title},'',path);document.title=title;renderState();}" +
            "function goReplace(path,title){history.replaceState({path:path,title:title},'',path);document.title=title;renderState();}" +
            "function goHash(hash,title){location.hash=hash;document.title=title;renderState();}" +
            "window.addEventListener('popstate',function(e){popCount++;if(e.state&&e.state.title){document.title=e.state.title;}else{document.title='ove SPA — '+location.pathname+location.hash;}renderState();});" +
            "window.addEventListener('hashchange',function(){popCount++;renderState();});" +
            "renderState();" +
            "</script></body></html>";
    }

    private string BuildSlowPage(int seq, int delayMs, string startedAt, string finishedAt)
    {
        return
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>ove verify — Slow (" + delayMs + "ms)</title>" +
            "<style>body{font-family:'Segoe UI',sans-serif;background:#FFFEFB;color:#2D2A24;padding:42px;max-width:640px;margin:auto;line-height:1.6}" +
            ".pill{display:inline-block;padding:3px 10px;border-radius:999px;background:#FBF0EA;border:1px solid #F1DDD2;color:#B4583A;font-size:12px}" +
            "a{color:#C2603F}</style></head><body>" +
            "<span class=\"pill\">/slow &middot; req #" + seq + " &middot; delayed " + delayMs + "ms</span>" +
            "<h2 style=\"font-family:Georgia,serif;font-weight:400;font-size:32px\">Slow Response Completed</h2>" +
            "<p>Request arrived at <b>" + startedAt + "</b> and completed at <b>" + finishedAt + "</b> on a dedicated worker thread without blocking concurrent requests to <code>/</code>.</p>" +
            "<p><a href=\"/\">&larr; Return to Home (/)</a></p>" +
            "</body></html>";
    }

    private static string BuildNotFoundPage(string path)
    {
        return
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>404 — ove verify</title></head>" +
            "<body style=\"font-family:'Segoe UI',sans-serif;background:#FFFEFB;color:#2D2A24;padding:42px\">" +
            "<h2>404 Not Found</h2><p>Unknown route: <code>" + WebUtility.HtmlEncode(path) + "</code></p>" +
            "<p><a href=\"/\">Return to /</a></p></body></html>";
    }

    public void Dispose()
    {
        _running = false;
        for (int i = 0; i < _listeners.Count; i++)
        {
            try { _listeners[i].Stop(); } catch { }
        }
        _listeners.Clear();
    }
}
'@

if (-not ("OveVerifyHttpServer" -as [type])) {
    Add-Type -TypeDefinition $serverSource -Language CSharp
}

$server = [OveVerifyHttpServer]::new($Port)
$server.Start()

Write-Host "Concurrent local test server listening at http://localhost:$Port/" -ForegroundColor Green
Write-Host "  /      - form input, click counter, 2400px scroll markers" -ForegroundColor DarkGray
Write-Host "  /page2 - full reload navigation target (Back / Forward / Reload)" -ForegroundColor DarkGray
Write-Host "  /spa   - SPA pushState / replaceState / #hash without reload" -ForegroundColor DarkGray
Write-Host "  /slow  - 8s non-blocking delayed response (concurrent with /)" -ForegroundColor DarkGray

if ($ServerOnly) {
    Write-Host "Running in -ServerOnly mode. Press Ctrl+C to stop." -ForegroundColor Cyan
    try {
        while ($true) {
            Start-Sleep -Milliseconds 250
        }
    } finally {
        $server.Dispose()
    }
    return
}

$benchDir = Join-Path (Get-Location) "bench-results"
New-Item -ItemType Directory -Force -Path $benchDir | Out-Null
$telemetryPath = Join-Path $benchDir "ove-telemetry.json"

Write-Host "Launching: $ExePath `"$RepoPath`" --dump-telemetry `"$telemetryPath`"" -ForegroundColor Cyan

try {
    $oveArgs = @($RepoPath, "--dump-telemetry", $telemetryPath)
    if ($AutoOpenUrl) {
        $oveArgs += @("--open-url", "http://localhost:$Port/")
    }
    $proc = Start-Process -FilePath $ExePath -ArgumentList $oveArgs -PassThru
    $proc.WaitForExit()
} finally {
    $server.Dispose()
}

if (Test-Path $telemetryPath) {
    Write-Host "`n=== Captured Release Telemetry ($telemetryPath) ===" -ForegroundColor Green
    Get-Content $telemetryPath
}
