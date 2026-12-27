param(
    [switch]$NoDaemon
)

$ErrorActionPreference = "Stop"

# Refresh PATH with Machine + User entries and wire the Zig clang shim if installed.
$env:Path = [System.Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + [System.Environment]::GetEnvironmentVariable("Path", "User")
$shimDir = Join-Path $env:LOCALAPPDATA "zig\wasm-clang-shim"
$zigDir = Join-Path $env:LOCALAPPDATA "zig\zig-windows-x86_64-0.14.0"
if (Test-Path (Join-Path $shimDir "clang.exe")) {
    $env:Path = "$shimDir;$zigDir;$env:Path"
    $env:CC_wasm32_unknown_unknown = Join-Path $shimDir "clang.exe"
    $env:AR_wasm32_unknown_unknown = Join-Path $shimDir "llvm-ar.exe"
}

function Test-WebBridgeListening {
    param([int]$Port = 9527)
    try {
        $tcp = [System.Net.Sockets.TcpClient]::new()
        $async = $tcp.BeginConnect("127.0.0.1", $Port, $null, $null)
        $connected = $async.AsyncWaitHandle.WaitOne(200) -and $tcp.Connected
        $tcp.Close()
        return $connected
    } catch {
        return $false
    }
}

$daemonProc = $null
if (-not $NoDaemon) {
    if (Test-WebBridgeListening -Port 9527) {
        Write-Host "oxidezapd web bridge is already listening on 127.0.0.1:9527." -ForegroundColor DarkGray
    } else {
        $existing = Get-Process -Name "oxidezapd" -ErrorAction SilentlyContinue
        if ($existing) {
            Write-Warning "oxidezapd (PID $($existing[0].Id)) is running without --web (127.0.0.1:9527 is closed). Stop it or restart it with --web so the browser page can connect."
        } else {
            Write-Host "Starting oxidezapd --web in background..." -ForegroundColor Cyan
            $daemonProc = Start-Process -FilePath "cargo" -ArgumentList "run", "--bin", "oxidezapd", "--", "--web" -PassThru -NoNewWindow
        }
    }
}

try {
    $env:WEB_PROFILE = "fast"
    $env:TRUNK_ACTION = "serve"
    Write-Host "Starting fast live-reload web server at http://127.0.0.1:8080/ (skips LTO & wasm-opt)..." -ForegroundColor Green
    Write-Host "Edit any file under crates/gui/ or web/ and the browser will auto-reload." -ForegroundColor DarkGray
    cargo xtask web build
} finally {
    if ($daemonProc -and -not $daemonProc.HasExited) {
        Stop-Process -Id $daemonProc.Id -Force -ErrorAction SilentlyContinue
    }
}
