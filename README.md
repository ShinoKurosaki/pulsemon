# PulseMon — Lightweight Modular Windows 11 Performance Monitor

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

一款面向 Windows 11 的**极轻量化、模块化、原生 GUI + TUI 双模式**系统性能监视工具（Phase 1–4 全部实现）。

## 全量能力总览
- **微内核 (`pulsemon-core`)**：定长环形缓冲 `RingBuffer`、无锁 `ArcSwap<SystemSnapshot>` 快照总线、按需订阅调度、指数退避熔断、持续阈值告警引擎 (`AlertEngine`)、`.pmrec` 快照录制与离线回放 (`ReplayProvider`)。
- **Windows 11 平台层 (`pulsemon-pal-win11`)**：
  - 混合架构大小核（P-Core / E-Core）与多 Processor Groups（>64 核）；
  - `DXGI` + `D3DKMT` 通用多引擎 GPU（3D / Copy / VDec / VEnc + 系统级 VRAM）+ 动态 `nvml.dll` / `nvapi64.dll`（温度/功耗/真实核心频率 + 笔记本 D3cold 防唤醒守卫）；
  - 单系统调用进程表 + Win11 `EcoQoS` 效率模式 + 压缩内存；
  - 双模式硬件传感器（默认纯用户态 HVCI 安全，支持运行期切换接入外部桥接服务）。
- **原生双模式表现层**：
  - `pulsemon.exe`（WINDOWS 子系统，零黑框）：主仪表盘窗口、置顶无边框 Mini HUD 悬浮条、Win32 `HWND` 同步唤醒系统托盘、自动跟随 Win11 深浅色主题、`PerMonitorV2` DPI 清单、顶部告警横幅。
  - `pulsemon.com`（CONSOLE 子系统）：`ratatui` 交互式 TUI、CLI `--dump` / `--json`、`--record` / `--replay` 以及 `--gui` 终端无阻塞启动。
- **扩展与服务化**：
  - `pulsemon-plugin-host`：Windows Job Object (`KILL_ON_JOB_CLOSE`) 隔离外置进程插件（NDJSON over Stdio），详见 [docs/plugin-protocol.md](docs/plugin-protocol.md)。
  - `pulsemon-svc.exe` + `pulsemon-ipc`：基于 Windows Named Pipe + SDDL DACL 安全访问控制的本地守护服务，支持多客户端共享与 `--log-csv` 后台日志。
- **验证与分发**：
  - 自耗性能压测套件 [scripts/benchmark-win11.ps1](scripts/benchmark-win11.ps1) 与实测报告 [docs/benchmarks.md](docs/benchmarks.md)；
  - 一键绿色包 + Portable ZIP + SHA-256 校验脚本 [scripts/package-win11.ps1](scripts/package-win11.ps1) 与 Winget 清单模板 [packaging/winget/](packaging/winget/)。

## 常用命令

```powershell
# 编译 Release、组装 dist\ 绿色包、生成 ZIP 与 SHA256SUMS.txt
.\scripts\package-win11.ps1

# 启动 GUI / Mini HUD / TUI
.\dist\pulsemon.exe
.\dist\pulsemon.exe --hud
.\dist\pulsemon.com

# 录制与离线回放（支持 GUI 与 TUI）
.\dist\pulsemon.com --record session.pmrec --frames 30 --refresh 1000
.\dist\pulsemon.com --replay session.pmrec
.\dist\pulsemon.exe --replay session.pmrec

# 守护服务 + CSV 后台记录 + 客户端挂载
Start-Process .\dist\pulsemon-svc.exe -ArgumentList "--log-csv metrics.csv" -WindowStyle Hidden
.\dist\pulsemon.com --daemon
.\dist\pulsemon.exe --daemon

# 运行本机 Windows 11 自耗性能压测基准
.\scripts\benchmark-win11.ps1 -DurationSec 10
```

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
