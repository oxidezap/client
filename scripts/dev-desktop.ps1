param(
    [int]$DebounceMs = 300,
    [string]$WorkspaceDir = ""
)

$ErrorActionPreference = "Stop"

$repoRoot = if ($WorkspaceDir) { (Resolve-Path $WorkspaceDir).Path } else { (Resolve-Path (Join-Path $PSScriptRoot "..")).Path }
Set-Location $repoRoot

$env:Path = [System.Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + [System.Environment]::GetEnvironmentVariable("Path", "User")

$guiProc = $null

function Stop-Gui {
    if ($script:guiProc -and -not $script:guiProc.HasExited) {
        try {
            Stop-Process -Id $script:guiProc.Id -Force -ErrorAction SilentlyContinue
            $script:guiProc.WaitForExit(2000) | Out-Null
        } catch {}
    }
    $script:guiProc = $null
}

function Rebuild-And-Launch {
    Write-Host "[$(Get-Date -Format 'HH:mm:ss')] Building oxidezap (fast incremental dev, debug=0)..." -ForegroundColor Cyan
    Stop-Gui
    $env:CARGO_PROFILE_DEV_DEBUG = "0"
    & cargo build --bin oxidezap
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[$(Get-Date -Format 'HH:mm:ss')] Build failed — waiting for next edit..." -ForegroundColor Red
        return
    }
    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repoRoot "target" }
    $exe = Join-Path $targetDir "debug\oxidezap.exe"
    $env:RUST_LOG = "oxidezap=debug,oxidezap_daemon=debug,oxidezap_session=debug,oxidezap_ipc=debug"
    Write-Host "[$(Get-Date -Format 'HH:mm:ss')] Launching $exe (with live debug console logs)" -ForegroundColor Green
    $script:guiProc = Start-Process -FilePath $exe -PassThru
}

function Get-WatchFingerprint {
    $entries = [System.Collections.Generic.List[string]]::new()
    foreach ($rel in @("crates\gui\src", "crates\gui\assets", "crates\gui\Cargo.toml")) {
        $full = Join-Path $repoRoot $rel
        if (-not (Test-Path $full)) { continue }
        $item = Get-Item $full
        if ($item.PSIsContainer) {
            foreach ($f in Get-ChildItem -Path $full -Recurse -File -ErrorAction SilentlyContinue) {
                $entries.Add("$($f.FullName)|$($f.LastWriteTimeUtc.Ticks)|$($f.Length)")
            }
        } else {
            $entries.Add("$($item.FullName)|$($item.LastWriteTimeUtc.Ticks)|$($item.Length)")
        }
    }
    $entries.Sort()
    return ($entries -join "`n")
}

try {
    $lastSeen = Get-WatchFingerprint
    Rebuild-And-Launch
    Write-Host "Watching crates/gui/src & crates/gui/assets (Ctrl+C to stop)..." -ForegroundColor DarkGray
    while ($true) {
        Start-Sleep -Milliseconds $DebounceMs
        $nowSeen = Get-WatchFingerprint
        if ($nowSeen -ne $lastSeen) {
            $lastSeen = $nowSeen
            Rebuild-And-Launch
        }
    }
} finally {
    Stop-Gui
}
