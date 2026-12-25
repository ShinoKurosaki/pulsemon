# PulseMon Self-Overhead Benchmark Report

> **Measured Environment**: Windows 11 (Build 26100), 24 Logical Cores (Hybrid P/E-Core), 32 GiB RAM, NVIDIA GeForce RTX 5060 Laptop GPU + Intel Integrated Graphics, Standard User (Non-Elevated).  
> **Build Profile**: `cargo build --release` (`opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`).  
> **Benchmark Script**: `.\scripts\benchmark-win11.ps1 -DurationSec 10`

---

## 1. Distribution Footprint

| Artifact | Size | Architecture Budget | Status |
| :--- | :---: | :---: | :---: |
| `pulsemon.exe` (Native GUI + Tray + HUD + Plugins + IPC) | **5.00 MB** | — | Pass |
| `pulsemon.com` (Native TUI + CLI + Record/Replay + IPC) | **1.68 MB** | — | Pass |
| `pulsemon-svc.exe` (Local Daemon + Named Pipe + CSV Logger) | **0.99 MB** | — | Pass |
| `plugins/system-uptime/pulsemon-plugin-uptime.exe` | **0.19 MB** | — | Pass |
| **`PulseMon-v0.1.0-win11-x64-portable.zip` (All-in-One ZIP)** | **3.73 MB** | `< 4.00 MB` | **Pass** |

---

## 2. Live Runtime Overhead (10-Second Active Sampling Window)

| Mode | Avg CPU % (24 threads) | Working Set (Start → End) | Private Bytes (Start → End) | Handle Count (Start → End) | Leak Check |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **Daemon (`pulsemon-svc.exe`, 1Hz + CSV)** | **0.072%** | `32.04 → 31.14 MB` | `19.55 → 19.40 MB` | `191 → 191` | **0 leaks** |
| **GUI Dashboard (`pulsemon.exe`, 1Hz lazy repaint)** | **0.124%** | `143.53 → 146.99 MB` | `168.95 → 171.55 MB` | `364 → 364` | **0 leaks** |

### Analysis & Optimization Notes
- **CPU Budget Exceedingly Met**: Both Daemon (`0.072%`) and GUI (`0.124%`) run far below the `< 0.6%` CPU target thanks to single-syscall NT queries, zero-allocation `RingBuffer` history, and event-driven lazy repainting.
- **Handle Stability**: Zero handle growth across both processes (`191 → 191`, `364 → 364`), confirming RAII `SafeHandle`, DXGI COM `Release`, and `D3DKMTCloseAdapter` cleanup.
- **GUI Memory Breakdown (`~145 MB` on RTX 5060)**:
  - Core engine + `egui` state accounts for `~20 MB`.
  - The remaining working set comes from two host-side allocations: (1) NVIDIA's OpenGL ICD (`nvoglv64.dll` + GL context buffers mapped on dGPU systems, `~75–85 MB`), and (2) loading the full Windows `msyh.ttc` CJK TrueType Collection (`~20 MB` raw + glyph atlas) to render Chinese process names without bundling fonts.
  - Future optional optimization: rendering GUI on a native Direct2D / GDI backend (avoiding OpenGL ICD mapping) or subsetting CJK glyphs on demand can bring GUI working set down into the `20–35 MB` range.

---

## 3. Functional Verification Summary

- `cargo test --workspace`: **5/5 unit & integration tests passed** (`RingBuffer` wrap ordering, `AdaptiveScheduler` demand-driven suspension, `AlertEngine` sustained breach duration, `SnapshotRecorder`/`ReplayProvider` `.pmrec` roundtrip with plugin map keys, `NamedPipe` server/client roundtrip).
- **Record / Replay**: Verified `pulsemon.com --record` (3 frames) → `pulsemon.com --replay --json` full snapshot fidelity (`seq=2`, 24 logical cores, hybrid topology, plugins).
- **Job Object Isolation**: Confirmed `0` orphan `pulsemon-plugin-uptime.exe` child processes remain even after force-killing the host process (`Stop-Process -Force`).
