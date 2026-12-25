# Assemble the Windows 11 Phase 4 Production Portable Distribution:
#   dist/pulsemon.exe                             -> WINDOWS subsystem (GUI Dashboard / Mini HUD / System Tray)
#   dist/pulsemon.com                             -> CONSOLE subsystem (TUI + CLI + --gui / --daemon / --record / --replay)
#   dist/pulsemon-svc.exe                         -> Local Collector Daemon (Named Pipe IPC + optional CSV logger)
#   dist/plugins/system-uptime/                   -> Reference isolated NDJSON external plugin
#   dist/config.example.toml                      -> Shared GUI/TUI configuration template
#   dist/PulseMon-v0.1.0-win11-x64-portable.zip   -> Single-archive portable bundle
#   dist/SHA256SUMS.txt                           -> Verification hashes
param(
    [string]$OutDir = "dist",
    [string]$Version = "0.1.0"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

cargo build --release -j 2
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$targetDir = Join-Path $root $OutDir
$pluginDir = Join-Path $targetDir "plugins\system-uptime"
New-Item -ItemType Directory -Force -Path $pluginDir | Out-Null

# Clean old zips / sums before repacking
Get-ChildItem $targetDir -Filter "*.zip" -ErrorAction SilentlyContinue | Remove-Item -Force
Remove-Item (Join-Path $targetDir "SHA256SUMS.txt") -ErrorAction SilentlyContinue

Copy-Item ".\target\release\pulsemon.exe" (Join-Path $targetDir "pulsemon.exe") -Force
Copy-Item ".\target\release\pulsemon-tui.exe" (Join-Path $targetDir "pulsemon.com") -Force
Copy-Item ".\target\release\pulsemon-svc.exe" (Join-Path $targetDir "pulsemon-svc.exe") -Force
Copy-Item ".\target\release\pulsemon-plugin-uptime.exe" (Join-Path $pluginDir "pulsemon-plugin-uptime.exe") -Force

@"
id = "system_uptime"
name = "System Uptime Plugin"
description = "Reference isolated NDJSON plugin reporting Windows 11 uptime"
executable = "pulsemon-plugin-uptime.exe"
args = []
interval_ms = 2000
timeout_ms = 500
enabled = true
"@ | Set-Content -Encoding UTF8 (Join-Path $pluginDir "plugin.toml")

@"
# PulseMon Unified Configuration (shared by GUI & TUI)
# Default location: %APPDATA%\PulseMon\config.toml

[general]
refresh_ms = 1000
theme = "auto"           # auto (Windows 11) | dark | light
ascii_mode = false
daemon_mode = false

[modules]
enabled = ["cpu", "memory", "gpu", "disk", "network", "process", "sensor"]
cpu_group_by_efficiency_class = true
gpu_d3cold_anti_wake = true
process_detect_eco_qos = true
process_max_rows = 150

[sensors]
mode = "user_mode"       # user_mode (HVCI-safe) | auto | external_bridge
bridge_url = "http://127.0.0.1:8085/data.json"
timeout_ms = 350

[alerts]
enabled = true
cpu_high_percent = 90.0
cpu_duration_sec = 10
mem_high_percent = 92.0
mem_duration_sec = 5
gpu_high_percent = 95.0
gpu_temp_high_c = 85
gpu_duration_sec = 10
"@ | Set-Content -Encoding UTF8 (Join-Path $targetDir "config.example.toml")

$zipName = "PulseMon-v$Version-win11-x64-portable.zip"
$zipPath = Join-Path $targetDir $zipName
$itemsToZip = @(
    (Join-Path $targetDir "pulsemon.exe"),
    (Join-Path $targetDir "pulsemon.com"),
    (Join-Path $targetDir "pulsemon-svc.exe"),
    (Join-Path $targetDir "config.example.toml"),
    (Join-Path $targetDir "plugins")
)
Compress-Archive -Path $itemsToZip -DestinationPath $zipPath -Force

# Compute SHA-256 checksums
$hashLines = Get-ChildItem $targetDir -Recurse -File |
    Where-Object { $_.Name -ne "SHA256SUMS.txt" } |
    Sort-Object FullName |
    ForEach-Object {
        $h = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        $rel = $_.FullName.Substring($targetDir.Length + 1).Replace('\', '/')
        "$h  $rel"
    }
$hashLines | Set-Content -Encoding UTF8 (Join-Path $targetDir "SHA256SUMS.txt")

Write-Host "Packaged Phase 4 distribution in $targetDir`:"
Get-ChildItem $targetDir -Recurse -File |
    Select-Object @{Name="RelativePath"; Expression={$_.FullName.Substring($targetDir.Length + 1)}}, @{Name="SizeMB"; Expression={[math]::Round($_.Length / 1MB, 2)}} |
    Format-Table -AutoSize
