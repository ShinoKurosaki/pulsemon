# PulseMon Windows 11 Self-Overhead Benchmark Suite
# Measures real CPU%, Working Set memory, Private Bytes, Handle stability, and binary footprint.
param(
    [int]$DurationSec = 10
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root "dist"
$logicalCpus = [Environment]::ProcessorCount

Write-Host "=== PulseMon Self-Overhead Benchmark (Win11, $logicalCpus logical cores, ${DurationSec}s window) ==="

# 1. Measure Daemon (pulsemon-svc.exe) actively polling all core modules at 1Hz
$pipe = "\\.\pipe\PulseMon.Bench"
$csv = Join-Path $env:TEMP "pulsemon_bench.csv"
Remove-Item $csv -ErrorAction SilentlyContinue

$svc = Start-Process -FilePath (Join-Path $dist "pulsemon-svc.exe") `
    -ArgumentList @("--pipe", $pipe, "--log-csv", $csv, "--log-interval", "1") `
    -PassThru -WindowStyle Hidden

Start-Sleep -Milliseconds 1200
$p0 = Get-Process -Id $svc.Id
$cpuStart = $p0.TotalProcessorTime.TotalSeconds
$wsStart = $p0.WorkingSet64 / 1MB
$pmStart = $p0.PrivateMemorySize64 / 1MB
$hStart = $p0.HandleCount

Start-Sleep -Seconds $DurationSec
$p1 = Get-Process -Id $svc.Id
$cpuEnd = $p1.TotalProcessorTime.TotalSeconds
$wsEnd = $p1.WorkingSet64 / 1MB
$pmEnd = $p1.PrivateMemorySize64 / 1MB
$hEnd = $p1.HandleCount

Stop-Process -Id $svc.Id -Force -ErrorAction SilentlyContinue
Remove-Item $csv -ErrorAction SilentlyContinue

$svcCpuPct = (($cpuEnd - $cpuStart) / ($DurationSec * $logicalCpus)) * 100.0
Write-Host ("[Daemon 1Hz Active] CPU: {0:N3}% | WorkingSet: {1:N2} -> {2:N2} MB | Private: {3:N2} -> {4:N2} MB | Handles: {5} -> {6}" -f $svcCpuPct, $wsStart, $wsEnd, $pmStart, $pmEnd, $hStart, $hEnd)

# 2. Measure Native GUI (pulsemon.exe) passive dashboard overhead (1Hz lazy repaint)
$gui = Start-Process -FilePath (Join-Path $dist "pulsemon.exe") -PassThru
Start-Sleep -Milliseconds 1800
$g0 = Get-Process -Id $gui.Id
$gCpuStart = $g0.TotalProcessorTime.TotalSeconds
$gWsStart = $g0.WorkingSet64 / 1MB
$gPmStart = $g0.PrivateMemorySize64 / 1MB
$gHStart = $g0.HandleCount

Start-Sleep -Seconds $DurationSec
$g1 = Get-Process -Id $gui.Id
$gCpuEnd = $g1.TotalProcessorTime.TotalSeconds
$gWsEnd = $g1.WorkingSet64 / 1MB
$gPmEnd = $g1.PrivateMemorySize64 / 1MB
$gHEnd = $g1.HandleCount

Stop-Process -Id $gui.Id -Force -ErrorAction SilentlyContinue

$guiCpuPct = (($gCpuEnd - $gCpuStart) / ($DurationSec * $logicalCpus)) * 100.0
Write-Host ("[GUI Dashboard 1Hz] CPU: {0:N3}% | WorkingSet: {1:N2} -> {2:N2} MB | Private: {3:N2} -> {4:N2} MB | Handles: {5} -> {6}" -f $guiCpuPct, $gWsStart, $gWsEnd, $gPmStart, $gPmEnd, $gHStart, $gHEnd)

# 3. Record + Replay roundtrip smoke test
$recFile = Join-Path $env:TEMP "pulsemon_bench.pmrec"
Remove-Item $recFile -ErrorAction SilentlyContinue
& (Join-Path $dist "pulsemon.com") --record $recFile --frames 3 --refresh 300
$replayOut = & (Join-Path $dist "pulsemon.com") --replay $recFile --json | ConvertFrom-Json
Write-Host ("[Record/Replay] Recorded & Replayed seq={0}, hostname={1}, cores={2}" -f $replayOut.sequence_id, $replayOut.hostname, $replayOut.cpu.logical_cores.Count)
Remove-Item $recFile -ErrorAction SilentlyContinue
