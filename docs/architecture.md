# 轻量级模块化 Windows 11 双模性能监视软件架构设计书

> **项目暂定代号**：`PulseMon`  
> **目标平台**：Windows 11 (22H2 / 23H2 / 24H2+，支持 x86_64 与 ARM64)  
> **运行形态**：原生 GUI 模式（主仪表盘窗口为主，兼顾桌面 Mini HUD 与系统托盘）+ 原生 TUI 模式（可选本地守护服务 / CLI 导出）  
> **核心技术栈**：Rust + `windows-sys` / `windows-rs` + `ratatui` (TUI) + `egui` / DirectX (GUI)  
> **传感器策略**：支持双模式运行时切换——默认纯用户态（HVCI 安全），可选启用底层硬件传感器提供者（外置签名桥接 / 扩展源）  
> **当前实施阶段**：**Phase 1（微内核 + Win11 核心采集 + TUI MVP）**

---

## 1. 概述与架构驱动因素

### 1.1 设计愿景
打造一款**极低自身资源占用、功能高度可插拔、深度适配 Windows 11 现代硬件与安全机制、且能在桌面图形界面（GUI）与终端界面（TUI）间共享同一内核与配置**的系统性能监视工具。

### 1.2 核心非功能性需求（NFRs）与性能预算

为防止功能膨胀导致“监控工具本身成为性能瓶颈”，确立以下硬性资源预算（基准环境：Windows 11 x64，1Hz 默认刷新率，开启 CPU/内存/GPU/磁盘/网络/进程核心模块）：

| 维度 | TUI 模式预算 | GUI 主窗口预算 | GUI 最小化托盘预算 | 衡量口径 |
| :--- | :--- | :--- | :--- | :--- |
| **CPU 占用** | `< 0.3%` | `< 0.6%` | `< 0.15%` | 现代 8 核处理器平均逻辑核占比 |
| **内存占用 (Private Working Set)** | `< 10 MB` | `< 35 MB` | `< 18 MB` | 任务管理器专用工作集 |
| **GPU 占用** | `0%` | 闲置 `< 0.2%` / 交互 `< 2%` | `0%` | 仅事件驱动重绘，无空转帧循环 |
| **冷启动耗时** | `< 80 ms` | `< 250 ms` | `< 150 ms` | 进程创建至首帧有效数据渲染 |
| **分发包体积** | 合计单目录 `< 8 MB` (压缩后 `< 4 MB`) | — | — | 无运行时依赖、无 WebView/Electron |

### 1.3 关键架构决策记录（ADR 摘要）

| 编号 | 决策主题 | 最终选型 | 备选方案及放弃原因 |
| :--- | :--- | :--- | :--- |
| **ADR-01** | 实现语言 | **Rust** (C++20 为次选) | 放弃 C#/.NET（运行时常驻内存偏高、AOT 生态对 Win32 GUI/TUI 兼顾弱）、Go（GC 停顿与 CGo 调用 Win32 开销大）、Electron（百兆级内存违背轻量化）。Rust 具备零开销抽象、内存安全、`windows-rs` 官方支持与极佳的 Cargo 模块化能力。 |
| **ADR-02** | GUI 渲染框架 | **轻量原生 GPU 即时模式 (`egui` + DX12/WGPU)** 或 **Direct2D/Slint** | 放弃 WebView2/Tauri（尽管共享系统 Edge 内核，但每个实例仍额外消耗 60–150 MB 内存与多进程开销，不满足 35 MB 预算）。 |
| **ADR-03** | 内核驱动策略 | **默认 100% 纯用户态（User-Mode）** | 放弃内置 `WinRing0.sys` 等驱动。Windows 11 默认启用 HVCI（内存完整性）与易受攻击驱动黑名单，内置未签名或老旧驱动会导致加载失败、杀软报毒及游戏反作弊冲突。主板底层传感器通过可选外部签名桥接服务隔离接入。 |
| **ADR-04** | 双模式可执行文件形态 | **双薄壳模式：`pulsemon.exe` (GUI) + `pulsemon.com` (TUI)** | 放弃单二进制 `AttachConsole` Hack。Windows PE 文件头强制区分 `WINDOWS` 与 `CONSOLE` 子系统；双薄壳复用同一静态核心库，既避免桌面双击闪黑框，又保证终端执行 TUI 无提示符抢占问题。 |
| **ADR-05** | 采集调度模型 | **按需订阅驱动（Demand-Driven）+ 无锁快照总线** | 放弃全量定时轮询。未显示的面板（如进程树、TCP 连接表）自动暂停采集，确保低自身消耗；读写分离避免采集阻塞 UI 交互。 |

---

## 2. 系统总体架构

### 2.1 分层架构图

系统严格遵循**六边形架构（端口与适配器）**与**依赖倒置原则**：核心微内核不依赖任何具体 UI 框架，也不直接暴露 Win32 `unsafe` 指针。

```mermaid
flowchart TB
    subgraph UI["表现层 Presentation Layer"]
        GUI["GUI 前端 app-gui (egui / DirectX / 托盘 / HUD)"]
        TUI["TUI 前端 app-tui (ratatui / crossterm)"]
        CLI["CLI 一次性导出 / 诊断命令"]
    end

    subgraph VM["统一视图与通信抽象层"]
        ViewModel["Unified ViewModel & Layout Engine"]
        Provider["DataProvider Trait (InProcess / NamedPipe)"]
    end

    subgraph CORE["核心微内核 Core Engine"]
        Registry["Module Registry (模块注册与能力探测)"]
        Scheduler["Adaptive Scheduler (按需订阅 / 分级频率 / 熔断)"]
        Store["RingBuffer Store (定长历史时序缓存)"]
        Bus["Snapshot Bus (ArcSwap 无锁不可变快照)"]
        Alert["Alert & Rule Engine (阈值告警与事件派发)"]
        Config["Config Manager (共享 config.toml 热重载)"]
    end

    subgraph MODS["模块化采集层 Collector Layer"]
        C_CPU["CPU Collector"]
        C_MEM["Memory Collector"]
        C_GPU["GPU Collector"]
        C_DISK["Disk & NVMe Collector"]
        C_NET["Network Collector"]
        C_PROC["Process & EcoQoS Collector"]
        C_PLUG["External Plugin Host (IPC 外置插件)"]
    end

    subgraph PAL["Windows 11 平台抽象层 PAL-Win11"]
        NT["NtQuerySystemInfo / CpuSet"]
        D3D["DXGI / D3DKMT / 可选 NVML-ADLX-IGCL"]
        IO["Storage IOCTL / IPHelper / Toolhelp"]
        UX["DWM Mica / DPI V2 / Theme Registry / ConPTY"]
    end

    GUI --> ViewModel
    TUI --> ViewModel
    CLI --> Provider
    ViewModel --> Provider
    Provider --> Bus
    Provider --> Scheduler

    Scheduler --> Registry
    Scheduler --> C_CPU
    Scheduler --> C_MEM
    Scheduler --> C_GPU
    Scheduler --> C_DISK
    Scheduler --> C_NET
    Scheduler --> C_PROC
    Scheduler --> C_PLUG

    C_CPU --> Store
    C_MEM --> Store
    C_GPU --> Store
    C_DISK --> Store
    C_NET --> Store
    C_PROC --> Store
    C_PLUG --> Store

    Store --> Bus
    Store --> Alert
    Config --> Scheduler
    Config --> ViewModel

    C_CPU --> NT
    C_MEM --> NT
    C_GPU --> D3D
    C_DISK --> IO
    C_NET --> IO
    C_PROC --> NT
    GUI --> UX
    TUI --> UX
```

### 2.2 模块边界与依赖约束

- **`core` 零平台污染**：`core` crate 不得直接引入 `windows` crate，所有操作系统结构体在 `pal-win11` 内转化为强类型、跨线程安全（`Send + Sync`）的领域对象。
- **单向数据流**：`PAL -> Collector -> RingBuffer/Store -> Immutable Snapshot -> ViewModel -> GUI/TUI`。前端仅通过“控制命令通道（Command Channel）”向调度器发送订阅变更、刷新率修改、进程结束/优先级调整等指令。
- **运行拓扑支持两种形态**：
  1. **直连模式（默认）**：`InProcessProvider`，Core 与前端在同一进程内运行，零序列化开销。
  2. **服务模式（可选）**：`NamedPipeProvider`，Core 运行在后台守护进程（或 Windows Service）中，前端作为轻量客户端附着连接。

---

## 3. 核心微内核设计（Core Engine）

### 3.1 统一数据模型与指标体系

为了使 GUI 卡片、TUI 面板、告警引擎与外部插件能够以一致的方式处理数据，指标模型采用**“强类型核心视图 + 泛型扩展指标槽”**的混合设计：

- **核心高频指标**（CPU/内存/GPU/网络/磁盘/进程）使用强类型结构体，避免热路径中的字符串哈希查找与装箱分配。
- **扩展/插件指标**使用标准化的 `DynamicMetric` 描述，允许 UI 根据元数据自动渲染为仪表盘、数字卡片或折线图。

```rust
/// 唯一指标标识符（静态核心采用枚举，扩展插件采用字符串）
#[derive(Clone, Debug, Hash, Eq, PartialEq)]
pub enum CollectorId {
    Cpu,
    Memory,
    Gpu,
    Disk,
    Network,
    Process,
    Battery,
    Plugin(String),
}

/// 单次完整采样后对外发布的只读全局快照
#[derive(Clone, Debug)]
pub struct SystemSnapshot {
    pub timestamp_ms: u64,
    pub sequence_id: u64,
    pub cpu: Option<Arc<CpuFrame>>,
    pub memory: Option<Arc<MemoryFrame>>,
    pub gpus: Option<Arc<Vec<GpuFrame>>>,
    pub disks: Option<Arc<Vec<DiskFrame>>>,
    pub networks: Option<Arc<Vec<NetIfFrame>>>,
    pub processes: Option<Arc<ProcessTableFrame>>,
    /// 外置插件或非标模块产生的自描述指标
    pub custom_metrics: Arc<BTreeMap<String, Vec<DynamicMetric>>>,
    /// 各采集器当前健康状态（正常 / 降级 / 熔断 / 未授权）
    pub collector_health: Arc<BTreeMap<CollectorId, CollectorStatus>>,
}

/// 自描述动态指标（用于外置插件与泛型渲染）
#[derive(Clone, Debug)]
pub struct DynamicMetric {
    pub key: String,             // 如 "fan.chassis_1"
    pub label: String,           // 如 "机箱风扇 1"
    pub value: MetricValue,      // Float(f64) | Int(i64) | Bool(bool) | Text(String)
    pub unit: MetricUnit,        // Percent | Bytes | BytesPerSec | Celsius | Rpm | Watts | Custom(String)
    pub chart_hint: ChartHint,   // Line | Sparkline | Bar | Gauge | TextOnly
    pub range: Option<(f64, f64)>,
}
```

### 3.2 零分配热路径与时序存储（RingBuffer Store）

1. **定长环形缓冲区**：
   - 每个数值型时序曲线在初始化时分配固定容量数组 `RingBuffer<f32, 300>`（1Hz 下保留 5 分钟历史，单条曲线仅占 `1.2 KB`）。
   - 即使同时追踪 32 个 CPU 逻辑核 + 8 项内存/GPU/磁盘/网络曲线，总历史时序内存占用也**不足 100 KB**。
2. **多时间尺度降采样（可选）**：
   - **细粒度环**：1Hz × 300 点（最近 5 分钟，实时绘图）。
   - **粗粒度环**：10s 均值/最大值聚合 × 360 点（最近 1 小时趋势，支持缩放查看）。
3. **缓冲区复用池（Scratch Buffer Pool）**：
   - 针对 Windows 进程列表与系统信息查询（返回变长字节数组），`SampleContext` 提供可复用的 `Vec<u8>` 缓冲池，稳定运行后热路径接近**零堆内存分配**。

### 3.3 并发模型与数据流时序

- **采集调度线程（1 个核心线程 + 独立慢速 I/O 线程池）**：
  - 高频轻量采集（CPU/Mem/Net，耗时 `< 1ms`）在主调度线程顺序串行执行，避免线程切换和锁竞争。
  - 可能阻塞的采集器（如磁盘 SMART IOCTL、外置插件 IPC、WMI 兜底查询）派发到带超时的异步任务池，绝不拖慢主采样时钟。
- **无锁快照分发**：
  - 调度器构造新的 `Arc<SystemSnapshot>`（未更新的模块直接复用上一帧 `Arc` 指针，零拷贝），通过 `arc_swap::ArcSwap` 原子发布，随后通过轻量唤醒信号（GUI：`egui::Context::request_repaint()`；TUI：通道事件）通知前端重绘。

```mermaid
sequenceDiagram
    participant UI as GUI / TUI 主线程
    participant Sched as Adaptive Scheduler
    participant Mod as Collector Modules
    participant Bus as ArcSwap Snapshot Bus

    UI->>Sched: UpdateSubscriptions([Cpu, Memory, Gpu])
    Note over Sched: 未订阅模块(Process/Disk)自动进入 Suspended 状态

    loop 分级时钟 Tick (例: 500ms / 1000ms)
        Sched->>Mod: sample(ctx) [仅触发到期且被订阅的模块]
        Mod-->>Sched: Ok(MetricFrame) / Err(TransientError)
        Sched->>Bus: store(Arc::new(NewSnapshot)) [未变模块复用旧Arc]
        Sched-->>UI: Notify(FrameUpdated)
    end

    UI->>Bus: load() [无锁读取只读快照]
    Bus-->>UI: Arc<SystemSnapshot>
    UI->>UI: 执行单次差量渲染 / GPU 绘制
```

### 3.4 自适应调度与熔断状态机

每个采集器独立维护生命周期与健康度状态机，防止某硬件驱动异常（如显卡休眠唤醒失败、外置硬盘拔出）导致程序崩溃或日志刷屏：

```mermaid
stateDiagram-v2
    [*] --> Probing: 启动加载
    Probing --> Unsupported: 硬件或OS不支持
    Probing --> Suspended: 探测通过但无订阅者
    Probing --> Active: 探测通过且存在订阅者

    Suspended --> Active: 前端切换到相关面板
    Active --> Suspended: 所有订阅者取消或窗口最小化

    Active --> Degraded: 权限不足(自动降级部分字段)
    Active --> Backoff: 连续采样失败或超时(>=3次)
    Degraded --> Backoff: 采样异常

    Backoff --> Active: 指数退避到期重试成功(2s->4s->8s->60s)
    Backoff --> Faulted: 超过最大恢复次数(需用户手动重试)
    Faulted --> Probing: 用户点击刷新模块
```

---

## 4. 模块化与插件扩展架构

### 4.1 静态编译期模块（Core Collectors）

所有内置采集器实现统一 `Collector` Trait，并在 Cargo 中通过 Feature Flags 控制，支持裁剪出极小体积的定制版本（如“纯 CPU+内存极简版”）：

```rust
bitflags! {
    pub struct CapabilityFlags: u32 {
        const REQUIRES_ADMIN     = 0b0001; // 完整功能需管理员权限
        const SUPPORTS_DEGRADED  = 0b0010; // 无管理员时支持降级运行
        const MAY_BLOCK_IO       = 0b0100; // 可能阻塞，需在独立 I/O 池执行
        const WIN11_ENHANCED     = 0b1000; // 利用 Win11 专属特性(如 EcoQoS/大小核)
    }
}

pub trait Collector: Send {
    fn id(&self) -> CollectorId;
    fn metadata(&self) -> CollectorMeta;

    /// 启动时硬件与权限探测；返回 Ok(Degraded) 表示部分指标可用
    fn probe(&mut self, env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError>;

    /// 执行一次采集，将结果写入帧缓冲
    fn sample(&mut self, ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError>;

    /// 可选：当被暂停（无订阅者）时释放临时资源（如关闭高频 ETW 会话）
    fn on_suspend(&mut self) {}
    fn on_resume(&mut self) {}
}
```

### 4.2 运行期动态插件体系（External Plugins）

为避免 Rust ABI 不稳定及第三方 C/C++ DLL 内存越界导致主进程闪退，外部插件采用 **进程隔离 + 轻量流式 IPC（NDJSON over Stdio 或 Named Pipe）**：

1. **插件发现**：启动时扫描 `%APPDATA%\PulseMon\plugins\*\plugin.toml`。
2. **清单声明 (`plugin.toml`)**：声明插件名称、可执行路径、支持的能力、默认采样周期及超时时间。
3. **生命周期协议**：
   - `Host -> Plugin`：`{"op":"handshake","protocol":1,"lang":"zh-CN"}`
   - `Plugin -> Host`：`{"op":"manifest","id":"custom.fan","metrics":[...]}`
   - `Host -> Plugin`：`{"op":"poll","seq":42}`（仅在模块被订阅且时钟到期时发送）
   - `Plugin -> Host`：`{"op":"sample","seq":42,"values":[...]}`
   - `Host -> Plugin`：`{"op":"shutdown"}`
4. **安全与隔离**：
   - 宿主通过 Windows **Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)** 绑定插件子进程，确保主程序退出或崩溃时自动清理所有子进程，绝不留僵尸进程。
   - 单次 `poll` 超时（默认 500ms）即计入熔断计数；插件异常退出可按策略自动重启或标记为 `Faulted`。

---

## 5. Windows 11 平台抽象层（PAL-Win11）深度设计

### 5.1 安全封装原则
- 所有 Win32 / NTAPI `unsafe` 调用严格限制在 `pal-win11` crate 内。
- 所有原生句柄（`HANDLE`, `HKEY`, `HQUERY`, `D3DKMT_HANDLE`）必须包装为实现 `Drop` 的 RAII 结构体，杜绝句柄泄漏。
- 优先使用 **原生低开销 API（NTAPI / IOCTL / D3DKMT / IPHelper）**，避免大面积依赖高开销的 WMI（COM/WBEM 查询延迟高且容易内存飙升）。

### 5.2 分域 API 选型与 Windows 11 特性适配矩阵

| 监控域 | 首选 Windows 11 API | 关键 Win11 特性与工程细节 | 权限需求 |
| :--- | :--- | :--- | :--- |
| **CPU 负载与拓扑** | `GetSystemCpuSetInformation` + `NtQuerySystemInformation(SystemProcessorPerformanceInformationEx)` | 1. 解析 `EfficiencyClass` 识别 Intel/ARM **P-Core（性能核）与 E-Core（能效核）**并分组渲染。<br>2. 原生支持 **Processor Groups**，突破 64 逻辑核心上限。 | 普通用户 |
| **CPU 频率与功耗** | `CallNtPowerInformation(ProcessorInformation)` + PDH `% Processor Performance` | 获取当前动态睿频估算值与基础频率；避免直接读 MSR 寄存器（需要内核驱动）。 | 普通用户 |
| **内存与压缩内存** | `GlobalMemoryStatusEx` + `GetPerformanceInfo` | 精确区分物理总量/可用量、提交量（Commit Charge）、内核分页/非分页池；结合 `Memory Compression` 特殊系统进程展示 Win11 **压缩内存**体量。 | 普通用户 |
| **GPU 通用层** | `DXGI` (`IDXGIAdapter3::QueryVideoMemoryInfo`) + `D3DKMTQueryStatistics` | 无需安装厂商 SDK，与 Win11 任务管理器数据源一致：精准获取多 GPU（核显+独显）的 **3D / Copy / Video Decode / Video Encode** 引擎利用率及专用/共享显存。 | 普通用户 |
| **GPU 厂商增强层** | 运行时动态加载 (`LoadLibraryExW`) `nvml.dll` / `amdadlx64.dll` / `ControlLib.dll` (IGCL) | 延迟按需加载，缺失则静默跳过；补充读取 GPU 温度、热点温度、实时功耗 (W)、风扇转速 (RPM)、核心/显存频率。 | 普通用户 |
| **磁盘与 NVMe 健康** | `DeviceIoControl(IOCTL_DISK_PERFORMANCE)` + `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageDeviceTemperatureProperty`) | 1. 获取实时读写吞吐、IOPS、平均队列深度与响应时间。<br>2. **Win10/11 原生 NVMe 驱动支持纯用户态读取 NVMe SSD 温度与健康度**，无需内核驱动。 | 吞吐：普通用户<br>部分 SMART：管理员 |
| **网络接口与连接** | `GetIfTable2` + `GetExtendedTcpTable` / `GetExtendedUdpTable` | 获取物理/虚拟网卡（过滤冗余 NDIS 过滤驱动）、上下行速率、丢包与错误计数；按需开启连接表归属进程映射。 | 普通用户 |
| **进程与 Win11 EcoQoS** | `NtQuerySystemInformation(SystemProcessInformation)` + `GetProcessInformation(ProcessPowerThrottling)` | 1. 一次系统调用获取全量进程 CPU/内存/句柄/线程数，远快于逐个进程 OpenProcess。<br>2. 检测 `PROCESS_POWER_THROTTLING_EXECUTION_SPEED`，标识 Win11 **效率模式（EcoQoS）**进程。<br>3. 通过 `GetPackageFullName` 友好展示 UWP / MSIX 应用名称。 | 普通用户（受保护系统进程 PPL 优雅隐藏路径与详情） |
| **进程级实时磁盘/网络 I/O** | **ETW (Event Tracing for Windows)** 内核会话 (`DiskIo` / `TcpIp`) | 仅作为“高级模式”按需启用；普通用户下退化为基于 `GetProcessIoCounters` 的累计字节差分（仅显示进程总 I/O）。 | 管理员（支持降级） |

### 5.3 硬件传感器与 Win11 HVCI / 驱动黑名单合规架构

> [!IMPORTANT]
> Windows 11 默认启用 **基于虚拟化的安全性（VBS）与内存完整性（HVCI）**，且微软不断扩充易受攻击驱动黑名单（如 `WinRing0.sys`）。核心监控软件若捆绑此类驱动，会导致蓝屏拦截、安全中心告警或游戏反作弊封禁风险。

因此架构采取 **三级传感器降级策略**：
1. **Level 1（默认内置，100% 纯用户态安全）**：通过 NVML / ADLX / IGCL 读取独显温度风扇功耗；通过 `IOCTL_STORAGE_QUERY_PROPERTY` 读取 NVMe 温度；通过 `GetSystemPowerStatus` 与电池 IOCTL 读取笔记本电池充放电功率（mW）与损耗率。
2. **Level 2（可选外置桥接插件）**：若用户明确需要主板 SuperIO 风扇转速、CPU 封装核心温度与各路电压，提供标准外置插件适配器（如对接用户自行安装的已签名 `PawnIO` 或 `LibreHardwareMonitor` 本地服务），彻底将驱动信任边界与主软件解耦。
3. **Level 3（优雅隐藏）**：若硬件无可用数据源（如虚拟机/受限企业终端），UI 自动隐藏温度/风扇卡片，绝不显示错误的 `0°C` 或无效占位符。

---

## 6. GUI 与 TUI 双模式表现层架构

### 6.1 Windows PE 子系统双壳启动机制

为彻底解决 Windows 下“单文件同时支持终端与桌面”的 PE 子系统矛盾，采用与 Visual Studio (`devenv.com`/`devenv.exe`) 相同的经典**双壳路由架构**：

- **`pulsemon.exe`**（链接为 `WINDOWS` 子系统）：包含主 GUI 界面与内核。桌面快捷方式/开始菜单/双击直接启动，**零黑框闪现**。
- **`pulsemon.com`**（极薄 `CONSOLE` 子系统壳，实为 PE32+ 格式并命名为 `.com`，体积仅约 1–2 MB，内嵌 TUI 与 CLI，或共享核心 DLL）：利用 Windows 命令行 `PATHEXT` 默认优先匹配 `.com` 的规则：

```mermaid
flowchart LR
    A["用户在终端输入: pulsemon"] --> B["Windows PATHEXT 优先匹配 pulsemon.com"]
    B --> C{"解析命令行参数"}
    C -->|"无参数 / --tui"| D["当前终端原生运行 TUI (ratatui)"]
    C -->|"--dump / --json"| E["执行一次性 CLI 采样输出至 stdout"]
    C -->|"--gui"| F["派生 pulsemon.exe 并立即释放终端提示符"]

    G["用户双击图标 / 开始菜单"] --> H["直接启动 pulsemon.exe (WINDOWS 子系统)"]
    H --> I["原生启动 GUI 窗口或静默进入系统托盘"]
```

### 6.2 统一配置与声明式仪表盘布局

GUI 与 TUI 共享位于 `%APPDATA%\PulseMon\config.toml` 的配置文件，做到“一处配置，双端同步”：

```toml
[general]
refresh_ms = 1000
theme = "auto"                # auto(跟随Win11) | dark | light | custom
daemon_mode = false           # true 时通过 Named Pipe 连接后台服务

[modules]
enabled = ["cpu", "memory", "gpu", "disk", "network", "process"]

[modules.cpu]
refresh_ms = 500
group_by_efficiency_class = true   # Win11 P-Core / E-Core 分组显示

[modules.process]
refresh_ms = 2000
show_eco_qos_badge = true

[alerts]
cpu_high_percent = { threshold = 90.0, duration_sec = 10, action = "toast" }
mem_high_percent = { threshold = 92.0, duration_sec = 5, action = "highlight" }

[layout]
# 声明式面板编排：GUI 渲染为自适应网格卡片，TUI 渲染为终端分栏
presets.default = [
  { row = 0, widgets = ["cpu_overview", "memory_overview"] },
  { row = 1, widgets = ["gpu_overview", "disk_io", "net_io"] },
  { row = 2, widgets = ["process_table"] }
]
```

### 6.3 TUI 前端设计（`app-tui`）
- **终端兼容**：基于 `ratatui` + `crossterm`，优先适配 Windows 11 默认的 **Windows Terminal (ConPTY + 24-bit TrueColor + Unicode Braille 字符绘图)**；检测到 `TERM=dumb`、传统 `conhost.exe` 或指定 `--ascii` 时自动降级为 16 色 + 纯 ASCII 边框。
- **高效交互**：
  - 支持 Vim 风格快捷键（`j/k` 滚动、`1-6` 切换单模块详情、`Tab` 切焦、`/` 实时过滤进程、`s` 排序字段、`p` 暂停采集、`q` 退出）。
  - 完整支持鼠标点击标签页、滚轮滚动进程列表。
  - **严格按需订阅**：切换标签页时立即调用 `UpdateSubscriptions`，例如进入全屏 CPU 核心视图时自动挂起进程与网络采集器。

### 6.4 GUI 前端设计（`app-gui`）
- **三档事件驱动渲染管线（极低能耗核心）**：
  1. **Active（用户交互中，如拖拽/悬停曲线查看 Tooltip）**：最高 60 FPS，交互结束后 200ms 自动回落。
  2. **Passive（窗口可见但无交互）**：严格锁死在数据更新频率（如 1 FPS），两次快照之间 GPU 渲染线程完全休眠。
  3. **Tray / Minimized（最小化至系统托盘）**：销毁/挂起交换链渲染循环，仅在存在告警规则或启用迷你桌面悬浮窗时维持最小化核心采集。
- **Windows 11 原生体验集成**：
  - 嵌入应用程序清单（`app.manifest`）声明 `PerMonitorV2` DPI 感知，确保 125%/150%/200% 多显示器无缝锐利缩放。
  - 监听 `WM_SETTINGCHANGE` 与注册表 `HKCU\...\Themes\Personalize\AppsUseLightTheme`，实时跟随 Win11 深浅色切换。
  - 可选通过 `DwmSetWindowAttribute(DWMWA_SYSTEMBACKDROP_TYPE)` 开启 Windows 11 原生 **Mica（云母）** 窗口背景与圆角特性。
  - **三种视图形态**：完整仪表盘主窗口、极简置顶悬浮条（Mini HUD，常驻屏幕边缘/任务栏上方显示 CPU/MEM/GPU/网速）、系统托盘动态图标。

---

## 7. 可选 C/S 本地守护服务与 IPC 架构

当用户需要**后台长时记录性能日志、高权限采集 ETW + 普通权限渲染 UI、或通过 OpenSSH 登录 Windows 11 使用 TUI 查看本机状态**时，可启用服务模式：

- **传输通道**：Windows 原生 **Named Pipe**（`\\.\pipe\PulseMon.v1.<SessionOrGlobal>`），采用二进制长度前缀 + `MessagePack` / `bincode` 编解码，单次快照传输耗时 `< 0.2ms`。
- **安全边界（DACL 权限控制）**：
  - 创建 Named Pipe 时显式指定安全描述符（SDDL），仅允许 `SYSTEM`、`Administrators` 以及启动服务的**当前用户 SID** 读写，防止同机低权限恶意进程窃取进程列表或注入控制指令。
  - 若后台运行在高权限 Windows Service 中，只读指标订阅对本机授权用户开放；写操作（如结束进程、调整优先级）默认关闭或需二次权限校验。

---

## 8. 工程目录结构与构建分发

### 8.1 Cargo Workspace 目录布局

```text
pulsemon/
├── Cargo.toml                      # Workspace 根配置 + LTO/Strip 发布优化策略
├── crates/
│   ├── pulsemon-core/              # 无 OS 依赖微内核：DataModel、RingBuffer、Scheduler、Config、Alert
│   ├── pulsemon-pal-win11/         # Win11 平台抽象层：NtApi、DXGI/D3DKMT、IOCTL、IPHelper、DWM/DPI
│   ├── pulsemon-collectors/        # 内置静态采集模块（按 Cargo Feature 独立开关）
│   │   ├── src/cpu.rs
│   │   ├── src/memory.rs
│   │   ├── src/gpu/                # mod.rs(D3DKMT通用) + nvml.rs + adlx.rs + igcl.rs
│   │   ├── src/disk.rs
│   │   ├── src/network.rs
│   │   └── src/process.rs
│   ├── pulsemon-plugin-host/       # 外置进程插件管理（Job Object + NDJSON IPC）
│   ├── pulsemon-ipc/               # 可选 Named Pipe 服务端/客户端实现
│   ├── pulsemon-tui/               # TUI 视图组件与事件循环 (ratatui)
│   └── pulsemon-gui/               # GUI 视图组件、图表绘制、托盘与 HUD (egui / DirectX)
├── bins/
│   ├── pulsemon-gui-bin/           # 产出 pulsemon.exe (WINDOWS 子系统 + Manifest + 图标)
│   ├── pulsemon-cli-bin/           # 产出 pulsemon.com (CONSOLE 子系统，承载 TUI + CLI + --gui 转发)
│   └── pulsemon-daemon-bin/        # 可选：产出 pulsemon-svc.exe (Windows Service / 后台采集器)
├── assets/
│   ├── app.manifest                # Win11 PerMonitorV2 DPI + 兼容性 GUID
│   └── icons/
└── docs/
    ├── plugin-protocol.md          # 第三方插件开发规范
    └── benchmarks.md               # 自耗性能基线报告
```

### 8.2 编译体积与性能配置

在根 `Cargo.toml` 的 `[profile.release]` 中采用如下配置，平衡运行效率与二进制体积：
- `lto = "thin"`（或分发版 `"fat"`）+ `codegen-units = 1`：跨 crate 内联消除抽象开销，同时减小体积。
- `strip = "symbols"` + `panic = "abort"`：移除调试符号与栈展开表，二进制体积可缩减 30%–45%。
- **分发形态**：
  - **Portable 绿色免安装版**：单目录 ZIP（仅 `pulsemon.exe` + `pulsemon.com` + 可选默认配置），解压即用。
  - **Winget / MSIX 安装包**：支持自动加入 `PATH` 环境变量与 Windows 11 开始菜单集成。

---

## 9. 质量保障与验证体系

### 9.1 自动化测试分层
1. **内核单元测试（无硬件依赖）**：通过 `MockCollector` 与 `MockClock` 测试按需订阅、分级调度、熔断退避与环形缓冲区边界条件，可在 Linux/Windows CI 上毫秒级运行。
2. **快照录制与回放测试（Replay Testing）**：支持将真实 Win11 机器（如 24 核大小核 + 双显卡 + 300 进程）采集的快照序列导出为 `.pmrec` 文件，在 CI 中离线回放验证 GUI/TUI 渲染逻辑与告警规则。
3. **自耗基准测试（Self-Overhead Benchmark）**：使用 Windows Performance Recorder (WPR/ETW) 对 Release 构建进行 10 分钟稳定性压测，强制校验：
   - 内存 Working Set 无持续上升（零句柄/内存泄漏）；
   - GUI 静默状态下 GPU 唤醒频率 ≤ 采集频率；
   - CPU 消耗符合第 1.2 节预算红线。

### 9.2 Windows 11 兼容性测试矩阵
- **系统版本**：Windows 11 22H2 / 23H2 / 24H2+（开启 HVCI 内存完整性状态）。
- **处理器架构**：Intel 混合大小核（12–15代 / Core Ultra）、AMD 多 CCD 桌面/移动处理器、ARM64（Snapdragon X 系列，验证模拟与原生 ARM64 构建）。
- **显卡拓扑**：纯核显、台式机独显、笔记本双显切换（NVIDIA Optimus / AMD SmartAccess Graphics，重点验证查询独显时**不意外唤醒处于 D3cold 休眠状态的独显导致笔记本续航骤降**）。

> [!TIP]
> **笔记本独显防唤醒细节**：在双显卡笔记本上，高频调用 NVML/ADLX 可能会把休眠中的独显从 D3cold 唤醒，导致整机功耗暴增 10–20W。PAL 层应先通过 DXGI/D3DKMT 检查适配器活动状态或设备电源状态，仅当独显处于活动状态时才执行厂商增强查询，或在配置中提供“省电防唤醒模式”。

---

## 10. 分阶段实施路线图

| 阶段 | 里程碑目标 | 核心交付物 | 验收标准 |
| :--- | :--- | :--- | :--- |
| **Phase 1: 微内核与 TUI MVP** | 验证轻量内核、Win11 基础采集与终端体验 | `core`、`pal-win11`(基础)、CPU(大小核)/Mem/Disk/Net/Process 采集器、`pulsemon.com` (TUI) | TUI 内存 `< 10MB`，CPU `< 0.3%`，正确区分 P/E-Core 与 EcoQoS，Windows Terminal 运行流畅 |
| **Phase 2: 原生 GUI 与 Win11 深度集成** | 打通双模式协同与桌面级交互体验 | `pulsemon.exe` (GUI)、事件驱动懒渲染、系统托盘 + Mini HUD、D3DKMT 通用 GPU + 厂商增强、Win11 DPI/Theme/Mica | GUI 内存 `< 35MB`，最小化 GPU 占用 `0%`，双端共享同一 `config.toml` 且无闪黑框 |
| **Phase 3: 插件化与守护服务** | 开放扩展生态与高级监控能力 | `plugin-host` (Job Object + IPC 协议)、示例第三方插件（如硬件传感器桥接）、可选 `pulsemon-svc` (Named Pipe + ETW 进程 I/O) | 插件崩溃不影响主进程，支持 SSH 登录 Win11 用 TUI 挂载查看本地服务 |
| **Phase 4: 持久化与分发打磨** | 生产级稳定性与生态发布 | 轻量 CSV/SQLite 历史回溯、性能基准 CI 门禁、ARM64 构建、Winget/MSIX 打包 | 连续 24 小时压测零泄漏，完整覆盖双显笔记本防唤醒等边缘场景 |
