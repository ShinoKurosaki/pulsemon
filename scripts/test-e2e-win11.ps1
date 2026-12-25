# PulseMon Comprehensive End-to-End Functional Test Suite (Windows 11)
# Covers Phases 1-4: Distribution integrity, CLI/TUI, Win11 PAL telemetry,
# Dual-Mode Sensors, Isolated Plugins (Job Object), Named Pipe Daemon + CSV,
# Custom Config + Sustained Alerts, .pmrec Record/Replay, GUI Dashboard/HUD/Replay/Dual-Shell.
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root "dist"
$cli  = Join-Path $dist "pulsemon.com"
$gui  = Join-Path $dist "pulsemon.exe"
$svc  = Join-Path $dist "pulsemon-svc.exe"

$script:results = New-Object System.Collections.Generic.List[object]

function Run-TestCase {
    param(
        [string]$Id,
        [string]$Name,
        [scriptblock]$Body
    )
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $detail = & $Body
        $sw.Stop()
        $script:results.Add([pscustomobject]@{
            Id = $Id; Status = "PASS"; Ms = $sw.ElapsedMilliseconds; Name = $Name; Detail = "$detail"
        })
        Write-Host ("[PASS] {0} - {1} ({2} ms) | {3}" -f $Id, $Name, $sw.ElapsedMilliseconds, $detail) -ForegroundColor Green
    } catch {
        $sw.Stop()
        $errMsg = $_.Exception.Message
        $script:results.Add([pscustomobject]@{
            Id = $Id; Status = "FAIL"; Ms = $sw.ElapsedMilliseconds; Name = $Name; Detail = $errMsg
        })
        Write-Host ("[FAIL] {0} - {1} ({2} ms) | {3}" -f $Id, $Name, $sw.ElapsedMilliseconds, $errMsg) -ForegroundColor Red
    }
}

function Assert-True {
    param([bool]$Cond, [string]$Msg)
    if (-not $Cond) { throw "Assertion failed: $Msg" }
}

# Pre-clean any stale processes
Stop-Process -Name "pulsemon","pulsemon-svc","pulsemon-plugin-uptime" -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 200

# T01: Distribution files, ZIP size, and SHA-256 verification
Run-TestCase "T01" "Distribution Bundle & SHA-256 Integrity" {
    foreach ($f in @("pulsemon.exe","pulsemon.com","pulsemon-svc.exe","config.example.toml","SHA256SUMS.txt","plugins\system-uptime\plugin.toml","plugins\system-uptime\pulsemon-plugin-uptime.exe")) {
        Assert-True (Test-Path (Join-Path $dist $f)) "Missing file: $f"
    }
    $zip = Get-ChildItem $dist -Filter "PulseMon-*-portable.zip" | Select-Object -First 1
    Assert-True ($null -ne $zip) "Missing portable ZIP archive"
    $zipMb = [math]::Round($zip.Length / 1MB, 2)
    Assert-True ($zipMb -lt 4.5) "Portable ZIP exceeds budget: $zipMb MB"

    $lines = Get-Content (Join-Path $dist "SHA256SUMS.txt") | Where-Object { $_.Trim() -ne "" }
    Assert-True ($lines.Count -ge 6) "SHA256SUMS.txt too short"
    foreach ($line in $lines) {
        $parts = $line -split "\s+", 2
        $expected = $parts[0].ToLowerInvariant()
        $rel = $parts[1].Trim()
        $actual = (Get-FileHash (Join-Path $dist $rel) -Algorithm SHA256).Hash.ToLowerInvariant()
        Assert-True ($actual -eq $expected) "SHA-256 mismatch for $rel"
    }
    "All $($lines.Count) SHA-256 hashes matched; ZIP = $zipMb MB"
}

# T02: CLI --help and invalid argument handling
Run-TestCase "T02" "CLI --help & Invalid Flag Rejection" {
    $helpOut = & $cli --help | Out-String
    Assert-True ($LASTEXITCODE -eq 0) "--help returned non-zero"
    Assert-True ($helpOut -match "--gui" -and $helpOut -match "--daemon" -and $helpOut -match "--replay") "--help missing key options"

    $bad = Start-Process -FilePath $cli -ArgumentList @("--non-existent-flag") -Wait -PassThru -NoNewWindow -RedirectStandardError (Join-Path $env:TEMP "pm_t02_err.txt")
    Remove-Item (Join-Path $env:TEMP "pm_t02_err.txt") -ErrorAction SilentlyContinue
    Assert-True ($bad.ExitCode -ne 0) "Invalid flag should return non-zero"
    "Help verified & invalid flag rejected with exit code $($bad.ExitCode)"
}

# T03: Live --dump covers all 8 telemetry blocks
Run-TestCase "T03" "Live --dump Telemetry (CPU/Mem/GPU/Disk/Net/Proc/Sensor/Plugin)" {
    $dump = & $cli --dump 2>&1 | Out-String
    Assert-True ($LASTEXITCODE -eq 0) "--dump failed"
    foreach ($tag in @("[CPU]","[MEM]","[GPU]","[DSK]","[NET]","[PRC]","[SNS]","[PLG]")) {
        Assert-True ($dump.Contains($tag)) "Missing $tag block in --dump output"
    }
    Assert-True ($dump -match "Windows 11") "Expected Windows 11 OS detection"
    "All 8 telemetry sections present on Windows 11"
}

# T04: Live --json schema validation
Run-TestCase "T04" "Live --json Schema & Data Fidelity" {
    $jsonText = & $cli --json 2>&1 | Out-String
    Assert-True ($LASTEXITCODE -eq 0) "--json failed"
    $snap = $jsonText | ConvertFrom-Json
    Assert-True ($snap.sequence_id -ge 2) "Expected sequence_id >= 2"
    Assert-True ($snap.cpu.logical_cores.Count -eq [Environment]::ProcessorCount) "Logical core count mismatch"
    Assert-True ($snap.memory.total_phys_bytes -gt 0) "Total RAM must be > 0"
    Assert-True ($snap.processes.total_processes -gt 10) "Expected >10 running processes"
    Assert-True ($null -ne $snap.custom_metrics.system_uptime) "Missing plugin custom_metrics.system_uptime"
    Assert-True ($null -ne $snap.collector_health."plugin:system_uptime") "Missing plugin:system_uptime health key"

    $gpuSummary = if ($snap.gpus.Count -gt 0) { "$($snap.gpus.Count) GPUs (GPU0=$($snap.gpus[0].name))" } else { "0 GPUs" }
    "seq=$($snap.sequence_id), cores=$($snap.cpu.logical_cores.Count), procs=$($snap.processes.total_processes), $gpuSummary"
}

# T05: Dual-mode hardware sensor switching (user / auto / bridge offline fallback)
Run-TestCase "T05" "Dual-Mode Sensor Switching (user / auto / bridge)" {
    foreach ($mode in @("user","auto","bridge")) {
        $j = (& $cli --sensor-mode $mode --bridge-url "http://127.0.0.1:59999/data.json" --json) | ConvertFrom-Json
        Assert-True ($LASTEXITCODE -eq 0) "--sensor-mode $mode failed"
        Assert-True ($j.sensors.metrics.Count -ge 1) "--sensor-mode $mode returned 0 sensor metrics"
        if ($mode -eq "user") {
            Assert-True ($j.sensors.active_mode -match "user_mode") "Expected user_mode label"
        } else {
            Assert-True (-not $j.sensors.bridge_connected) "Unreachable test port should report bridge_connected=false"
        }
    }
    "user / auto / bridge modes switched cleanly with graceful offline fallback"
}

# T06: External plugin isolation & zero zombie processes
Run-TestCase "T06" "External Plugin Job Object Cleanup (Standalone)" {
    $j = (& $cli --json) | ConvertFrom-Json
    Assert-True ($LASTEXITCODE -eq 0) "Standalone run failed"
    Assert-True ($j.custom_metrics.system_uptime.Count -ge 2) "Expected >=2 metrics from system_uptime plugin"
    Start-Sleep -Milliseconds 200
    $orphans = (Get-Process -Name "pulsemon-plugin-uptime" -ErrorAction SilentlyContinue | Measure-Object).Count
    Assert-True ($orphans -eq 0) "Found $orphans orphan plugin processes!"
    "Plugin returned $($j.custom_metrics.system_uptime.Count) metrics; 0 orphan processes"
}

# T07: Named Pipe Daemon + Client + CSV Logger + Hard-Kill Job Object Check
Run-TestCase "T07" "Named Pipe Daemon + Multi-Query Client + CSV + Job Object Kill" {
    $pipe = "\\.\pipe\PulseMon.TestSuite.$(Get-Random)"
    $csv  = Join-Path $env:TEMP "pulsemon_suite_$(Get-Random).csv"
    $proc = $null
    try {
        $proc = Start-Process -FilePath $svc -ArgumentList @("--pipe", $pipe, "--log-csv", $csv, "--log-interval", "1") -PassThru -WindowStyle Hidden
        Start-Sleep -Milliseconds 1200

        $j = (& $cli --daemon --pipe $pipe --json) | ConvertFrom-Json
        Assert-True ($LASTEXITCODE -eq 0) "Daemon client --json failed"
        Assert-True ($j.cpu.logical_cores.Count -eq [Environment]::ProcessorCount) "Daemon CPU snapshot invalid"
        Assert-True ($null -ne $j.custom_metrics.system_uptime) "Daemon plugin metrics missing over Named Pipe"

        Start-Sleep -Milliseconds 1200
        Assert-True (Test-Path $csv) "CSV log file not created"
        $csvLines = Get-Content $csv
        Assert-True ($csvLines.Count -ge 2) "Expected header + >=1 CSV data row, got $($csvLines.Count)"
        Assert-True ($csvLines[0] -match "timestamp_ms,cpu_pct,mem_pct") "Unexpected CSV header"
    } finally {
        if ($proc -and -not $proc.HasExited) {
            Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        }
        Remove-Item $csv -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 300
    $orphans = (Get-Process -Name "pulsemon-plugin-uptime" -ErrorAction SilentlyContinue | Measure-Object).Count
    Assert-True ($orphans -eq 0) "Job Object failed: $orphans orphan plugin processes survived daemon kill"
    "Daemon IPC + Plugin + CSV ($($csvLines.Count) lines) OK; 0 orphans after hard kill"
}

# T08: Custom config.toml & Live Sustained Alert Triggering
Run-TestCase "T08" "Custom config.toml & Alert Engine Live Trigger" {
    $cfgPath = Join-Path $env:TEMP "pulsemon_alert_test_$(Get-Random).toml"
    @"
[general]
refresh_ms = 500
theme = "dark"

[alerts]
enabled = true
cpu_high_percent = 0.01
cpu_duration_sec = 0
mem_high_percent = 1.0
mem_duration_sec = 0
"@ | Set-Content -Encoding UTF8 $cfgPath
    try {
        $j = (& $cli --config $cfgPath --json) | ConvertFrom-Json
        Assert-True ($LASTEXITCODE -eq 0) "--config run failed"
        $ruleIds = @($j.active_alerts | ForEach-Object { $_.rule_id })
        Assert-True ($ruleIds -contains "mem_high") "Expected mem_high alert to trigger with threshold 1.0%"
        "Triggered alerts via custom config: $($ruleIds -join ', ')"
    } finally {
        Remove-Item $cfgPath -ErrorAction SilentlyContinue
    }
}

# T09: .pmrec Session Recording & Offline CLI Replay
$sharedRec = Join-Path $env:TEMP "pulsemon_suite_shared_$(Get-Random).pmrec"
Run-TestCase "T09" "Session Recording (--record) & Offline CLI Replay (--replay)" {
    $recOut = & $cli --record $sharedRec --frames 3 --refresh 250 2>&1 | Out-String
    Assert-True ($LASTEXITCODE -eq 0) "--record failed: $recOut"
    Assert-True (Test-Path $sharedRec) ".pmrec file not created"
    $lines = Get-Content $sharedRec | Where-Object { $_.Trim() -ne "" }
    Assert-True ($lines.Count -eq 3) "Expected 3 NDJSON frames, got $($lines.Count)"

    $j = (& $cli --replay $sharedRec --json) | ConvertFrom-Json
    Assert-True ($LASTEXITCODE -eq 0) "--replay --json failed"
    Assert-True ($j.cpu.logical_cores.Count -eq [Environment]::ProcessorCount) "Replayed core count mismatch"
    "Recorded 3 NDJSON frames & verified offline CLI replay"
}

# T10: GUI Normal Dashboard Startup, Low CPU Overhead & Stability
Run-TestCase "T10" "GUI Dashboard Launch & Passive CPU Efficiency" {
    $p = Start-Process -FilePath $gui -PassThru
    try {
        Start-Sleep -Milliseconds 1800
        Assert-True (-not $p.HasExited) "GUI exited prematurely"
        $c0 = (Get-Process -Id $p.Id).TotalProcessorTime.TotalSeconds
        Start-Sleep -Seconds 3
        $c1 = (Get-Process -Id $p.Id).TotalProcessorTime.TotalSeconds
        $cpuPct = (($c1 - $c0) / (3.0 * [Environment]::ProcessorCount)) * 100.0
        Assert-True ($cpuPct -lt 2.0) "GUI passive CPU too high: $cpuPct%"
        "GUI stable; passive CPU = $([math]::Round($cpuPct, 3))%"
    } finally {
        if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    }
}

# T11: GUI Mini HUD Mode Launch (--hud)
Run-TestCase "T11" "GUI Mini HUD Mode (--hud) Launch" {
    $p = Start-Process -FilePath $gui -ArgumentList @("--hud") -PassThru
    try {
        Start-Sleep -Milliseconds 1400
        Assert-True (-not $p.HasExited) "Mini HUD exited prematurely"
        "Mini HUD launched cleanly (PID=$($p.Id))"
    } finally {
        if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    }
}

# T12: GUI Offline Replay Mode (No Plugins, 0% Idle After Finish, Clean Window Close)
Run-TestCase "T12" "GUI Offline Replay (Zero Plugins, Zero Idle Spin, Clean Close)" {
    $p = Start-Process -FilePath $gui -ArgumentList @("--replay", $sharedRec, "--refresh", "250") -PassThru
    try {
        Start-Sleep -Milliseconds 2000
        Assert-True (-not $p.HasExited) "Replay GUI exited prematurely"
        $childPlugins = (Get-Process -Name "pulsemon-plugin-uptime" -ErrorAction SilentlyContinue | Measure-Object).Count
        Assert-True ($childPlugins -eq 0) "Replay mode must NOT spawn live plugin processes"

        $c0 = (Get-Process -Id $p.Id).TotalProcessorTime.TotalSeconds
        Start-Sleep -Seconds 2
        $c1 = (Get-Process -Id $p.Id).TotalProcessorTime.TotalSeconds
        $idleMs = ($c1 - $c0) * 1000.0
        Assert-True ($idleMs -lt 50.0) "Replay should be idle after finishing; used ${idleMs}ms CPU"

        $null = $p.CloseMainWindow()
        $closed = $p.WaitForExit(2500)
        Assert-True $closed "Replay window failed to exit on CloseMainWindow (must not hide to tray)"
        "0 plugins spawned; idle CPU = $([math]::Round($idleMs, 1)) ms; closed cleanly without tray linger"
    } finally {
        if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    }
}

# T13: Dual-Shell Launcher (pulsemon.com --gui detaches terminal immediately)
Run-TestCase "T13" "Dual-Shell Launcher (pulsemon.com --gui --replay)" {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    & $cli --gui --replay $sharedRec --refresh 250
    $sw.Stop()
    Assert-True ($LASTEXITCODE -eq 0) "pulsemon.com --gui returned non-zero"
    Assert-True ($sw.ElapsedMilliseconds -lt 1500) "Terminal launcher blocked too long: $($sw.ElapsedMilliseconds)ms"

    Start-Sleep -Milliseconds 1200
    $spawned = Get-Process -Name "pulsemon" -ErrorAction SilentlyContinue | Select-Object -First 1
    Assert-True ($null -ne $spawned) "Expected pulsemon.exe to be spawned by pulsemon.com --gui"
    $null = $spawned.CloseMainWindow()
    $exited = $spawned.WaitForExit(2500)
    if (-not $exited) { Stop-Process -Id $spawned.Id -Force -ErrorAction SilentlyContinue }
    Assert-True $exited "Spawned replay GUI did not exit cleanly on close"
    "Detached terminal in $($sw.ElapsedMilliseconds) ms & spawned GUI cleanly"
}

# Cleanup shared recording
Remove-Item $sharedRec -ErrorAction SilentlyContinue

# T14: Final clean slate check (zero leftover processes)
Run-TestCase "T14" "Zero Leftover Processes Post-Suite" {
    Start-Sleep -Milliseconds 300
    $rem = @(Get-Process -Name "pulsemon","pulsemon-svc","pulsemon-plugin-uptime" -ErrorAction SilentlyContinue)
    Assert-True ($rem.Count -eq 0) "Found leftover processes: $(($rem | ForEach-Object Name) -join ', ')"
    "Zero leftover pulsemon / daemon / plugin processes"
}

Write-Host "`n================ TEST SUMMARY ================"
$passed = @($script:results | Where-Object { $_.Status -eq "PASS" }).Count
$failed = @($script:results | Where-Object { $_.Status -eq "FAIL" }).Count
$script:results | Format-Table Id, Status, Ms, Name -AutoSize
Write-Host ("TOTAL: {0} | PASS: {1} | FAIL: {2}" -f $script:results.Count, $passed, $failed)
if ($failed -gt 0) { exit 1 }
