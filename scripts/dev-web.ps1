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

$daemonProc = $null
if (-not $NoDaemon) {
    $existing = Get-Process -Name "oxidezapd" -ErrorAction SilentlyContinue
    if (-not $existing) {
        Write-Host "Starting oxidezapd --web in background..." -ForegroundColor Cyan
        $daemonProc = Start-Process -FilePath "cargo" -ArgumentList "run", "--bin", "oxidezapd", "--", "--web" -PassThru -NoNewWindow
    } else {
        Write-Host "oxidezapd is already running (PID $($existing[0].Id))." -ForegroundColor DarkGray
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
