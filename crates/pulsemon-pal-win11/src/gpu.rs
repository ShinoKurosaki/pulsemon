use std::ffi::{c_char, c_void};
use std::mem::size_of;

use pulsemon_core::CollectorError;
use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::wide_slice_to_string;

const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;
const DXGI_MEMORY_SEGMENT_GROUP_LOCAL: u32 = 0;
const DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL: u32 = 1;

const D3DKMT_QUERYSTATISTICS_ADAPTER: u32 = 0;
const D3DKMT_QUERYSTATISTICS_SEGMENT: u32 = 4;
const D3DKMT_QUERYSTATISTICS_NODE: u32 = 5;
const KMTQAITYPE_NODEMETADATA: u32 = 25;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// {770aae78-f26f-4dba-a829-253c83d1b387}
const IID_IDXGI_FACTORY1: Guid = Guid {
    data1: 0x770aae78,
    data2: 0xf26f,
    data3: 0x4dba,
    data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
};

// {645967A4-1392-4310-A798-8053CE3E93FD}
const IID_IDXGI_ADAPTER3: Guid = Guid {
    data1: 0x645967A4,
    data2: 0x1392,
    data3: 0x4310,
    data4: [0xA7, 0x98, 0x80, 0x53, 0xCE, 0x3E, 0x93, 0xFD],
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct WinLuid {
    pub low_part: u32,
    pub high_part: i32,
}

#[repr(C)]
struct DxgiAdapterDesc1 {
    description: [u16; 128],
    vendor_id: u32,
    device_id: u32,
    sub_sys_id: u32,
    revision: u32,
    dedicated_video_memory: usize,
    dedicated_system_memory: usize,
    shared_system_memory: usize,
    adapter_luid: WinLuid,
    flags: u32,
}

#[repr(C)]
#[derive(Default)]
struct DxgiQueryVideoMemoryInfo {
    budget: u64,
    current_usage: u64,
    available_for_reservation: u64,
    current_reservation: u64,
}

#[repr(C)]
struct D3dkmtQueryStatistics {
    query_type: u32,
    adapter_luid: WinLuid,
    _pad: u32,
    h_process: *mut c_void,
    query_result: [u8; 776],
    query_input: [u8; 16],
}

#[repr(C)]
struct D3dkmtOpenAdapterFromLuid {
    adapter_luid: WinLuid,
    h_adapter: u32,
}

#[repr(C)]
struct D3dkmtCloseAdapter {
    h_adapter: u32,
}

#[repr(C)]
struct D3dkmtQueryAdapterInfo {
    h_adapter: u32,
    query_type: u32,
    private_driver_data: *mut c_void,
    private_driver_data_size: u32,
}

#[repr(C, packed)]
struct D3dkmtNodeMetadata {
    node_ordinal_and_adapter_index: u32,
    engine_type: u32,
    friendly_name: [u16; 32],
    flags: u32,
    gpu_mmu_supported: u8,
    io_mmu_supported: u8,
}

#[link(name = "dxgi")]
extern "system" {
    fn CreateDXGIFactory1(riid: *const Guid, factory: *mut *mut c_void) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn D3DKMTQueryStatistics(stats: *mut D3dkmtQueryStatistics) -> i32;
    fn D3DKMTOpenAdapterFromLuid(open: *mut D3dkmtOpenAdapterFromLuid) -> i32;
    fn D3DKMTCloseAdapter(close: *const D3dkmtCloseAdapter) -> i32;
    fn D3DKMTQueryAdapterInfo(info: *const D3dkmtQueryAdapterInfo) -> i32;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuEngineKind {
    ThreeD,
    Copy,
    VideoDecode,
    VideoEncode,
    Other,
}

#[derive(Clone, Debug)]
pub struct RawGpuNodeSample {
    pub node_id: u32,
    pub engine_kind: GpuEngineKind,
    pub running_time_100ns: u64,
}

#[derive(Clone, Debug)]
pub struct RawGpuAdapterSample {
    pub index: u32,
    pub name: String,
    pub vendor_id: u32,
    pub vendor_name: String,
    pub luid: WinLuid,
    pub vram_used_bytes: u64,
    pub vram_total_bytes: u64,
    pub vram_budget_bytes: u64,
    pub shared_used_bytes: u64,
    pub shared_total_bytes: u64,
    pub nodes: Vec<RawGpuNodeSample>,
}

/// Safe COM pointer release helper using IUnknown vtable index 2.
unsafe fn com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        let vtbl = *(ptr as *const *const usize);
        let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
        release(ptr);
    }
}

unsafe fn com_query_interface(ptr: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    let vtbl = *(ptr as *const *const usize);
    let qi: extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
        std::mem::transmute(*vtbl.add(0));
    qi(ptr, iid, out)
}

/// Enumerate all hardware GPUs via DXGI + D3DKMT (works for Intel, AMD, NVIDIA without vendor lock-in).
pub fn query_gpus() -> Result<Vec<RawGpuAdapterSample>, CollectorError> {
    let mut factory: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { CreateDXGIFactory1(&IID_IDXGI_FACTORY1, &mut factory) };
    if hr < 0 || factory.is_null() {
        return Err(CollectorError::ApiError(format!(
            "CreateDXGIFactory1 failed: 0x{:08X}",
            hr as u32
        )));
    }

    let mut adapters = Vec::new();
    let mut idx = 0u32;

    unsafe {
        let factory_vtbl = *(factory as *const *const usize);
        // IDXGIFactory1::EnumAdapters1 is at vtable index 12
        let enum_adapters1: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*factory_vtbl.add(12));

        loop {
            let mut adapter1: *mut c_void = std::ptr::null_mut();
            let hr_enum = enum_adapters1(factory, idx, &mut adapter1);
            if hr_enum < 0 || adapter1.is_null() {
                break;
            }

            let adapter_vtbl = *(adapter1 as *const *const usize);
            // IDXGIAdapter1::GetDesc1 is at vtable index 10
            let get_desc1: extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> i32 =
                std::mem::transmute(*adapter_vtbl.add(10));

            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            if get_desc1(adapter1, &mut desc) >= 0 && (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) == 0
            {
                let name = wide_slice_to_string(&desc.description);
                let vendor_name = vendor_id_to_name(desc.vendor_id).to_string();

                let (_proc_vram, vram_budget, _proc_shared) = query_adapter3_vram(adapter1);
                let (sys_vram_used, sys_shared_used, nodes) =
                    query_d3dkmt_adapter_stats(desc.adapter_luid);

                adapters.push(RawGpuAdapterSample {
                    index: adapters.len() as u32,
                    name,
                    vendor_id: desc.vendor_id,
                    vendor_name,
                    luid: desc.adapter_luid,
                    vram_used_bytes: sys_vram_used,
                    vram_total_bytes: desc.dedicated_video_memory as u64,
                    vram_budget_bytes: vram_budget.max(desc.dedicated_video_memory as u64),
                    shared_used_bytes: sys_shared_used,
                    shared_total_bytes: desc.shared_system_memory as u64,
                    nodes,
                });
            }

            com_release(adapter1);
            idx += 1;
            if idx > 16 {
                break;
            }
        }

        com_release(factory);
    }

    Ok(adapters)
}

unsafe fn query_adapter3_vram(adapter1: *mut c_void) -> (u64, u64, u64) {
    let mut adapter3: *mut c_void = std::ptr::null_mut();
    if com_query_interface(adapter1, &IID_IDXGI_ADAPTER3, &mut adapter3) < 0 || adapter3.is_null() {
        return (0, 0, 0);
    }

    let vtbl = *(adapter3 as *const *const usize);
    // IDXGIAdapter3::QueryVideoMemoryInfo is at vtable index 14
    let query_mem: extern "system" fn(*mut c_void, u32, u32, *mut DxgiQueryVideoMemoryInfo) -> i32 =
        std::mem::transmute(*vtbl.add(14));

    let mut local_info = DxgiQueryVideoMemoryInfo::default();
    let _ = query_mem(adapter3, 0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local_info);

    let mut non_local_info = DxgiQueryVideoMemoryInfo::default();
    let _ = query_mem(
        adapter3,
        0,
        DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
        &mut non_local_info,
    );

    com_release(adapter3);
    (
        local_info.current_usage,
        local_info.budget,
        non_local_info.current_usage,
    )
}

fn query_d3dkmt_adapter_stats(luid: WinLuid) -> (u64, u64, Vec<RawGpuNodeSample>) {
    let mut stats: D3dkmtQueryStatistics = unsafe { std::mem::zeroed() };
    stats.query_type = D3DKMT_QUERYSTATISTICS_ADAPTER;
    stats.adapter_luid = luid;

    let status = unsafe { D3DKMTQueryStatistics(&mut stats) };
    if status != 0 {
        return (0, 0, Vec::new());
    }

    let nb_segments = u32::from_ne_bytes([
        stats.query_result[0],
        stats.query_result[1],
        stats.query_result[2],
        stats.query_result[3],
    ])
    .min(64);
    let node_count = u32::from_ne_bytes([
        stats.query_result[4],
        stats.query_result[5],
        stats.query_result[6],
        stats.query_result[7],
    ])
    .min(64);

    // Query system-wide Dedicated VRAM and Shared GPU memory across all WDDM segments.
    // D3DKMT_QUERYSTATISTICS_SEGMENT_INFORMATION layout (64-bit):
    //   0x00: CommitLimit (u64)
    //   0x08: BytesCommitted (u64)
    //   0x10: BytesResident (u64)
    //   0x18: Memory (5 x u64 = 40 bytes -> ends at 0x40)
    //   0x40: Aperture (u32: 1 = shared system RAM aperture, 0 = local dedicated VRAM)
    let mut vram_used_bytes = 0u64;
    let mut shared_used_bytes = 0u64;
    for seg_id in 0..nb_segments {
        let mut seg_stats: D3dkmtQueryStatistics = unsafe { std::mem::zeroed() };
        seg_stats.query_type = D3DKMT_QUERYSTATISTICS_SEGMENT;
        seg_stats.adapter_luid = luid;
        seg_stats.query_input[0..4].copy_from_slice(&seg_id.to_ne_bytes());

        if unsafe { D3DKMTQueryStatistics(&mut seg_stats) } == 0 {
            let bytes_committed = u64::from_ne_bytes([
                seg_stats.query_result[8],
                seg_stats.query_result[9],
                seg_stats.query_result[10],
                seg_stats.query_result[11],
                seg_stats.query_result[12],
                seg_stats.query_result[13],
                seg_stats.query_result[14],
                seg_stats.query_result[15],
            ]);
            let aperture = u32::from_ne_bytes([
                seg_stats.query_result[0x40],
                seg_stats.query_result[0x41],
                seg_stats.query_result[0x42],
                seg_stats.query_result[0x43],
            ]);
            if aperture != 0 {
                shared_used_bytes = shared_used_bytes.saturating_add(bytes_committed);
            } else {
                vram_used_bytes = vram_used_bytes.saturating_add(bytes_committed);
            }
        }
    }

    if node_count == 0 {
        return (vram_used_bytes, shared_used_bytes, Vec::new());
    }

    // Open adapter briefly to classify engine types (3D / Copy / VideoDecode / VideoEncode)
    let mut open = D3dkmtOpenAdapterFromLuid {
        adapter_luid: luid,
        h_adapter: 0,
    };
    let h_adapter = if unsafe { D3DKMTOpenAdapterFromLuid(&mut open) } == 0 {
        Some(open.h_adapter)
    } else {
        None
    };

    let mut out = Vec::with_capacity(node_count as usize);
    for node_id in 0..node_count {
        let mut node_stats: D3dkmtQueryStatistics = unsafe { std::mem::zeroed() };
        node_stats.query_type = D3DKMT_QUERYSTATISTICS_NODE;
        node_stats.adapter_luid = luid;
        node_stats.query_input[0..4].copy_from_slice(&node_id.to_ne_bytes());

        if unsafe { D3DKMTQueryStatistics(&mut node_stats) } == 0 {
            let running_i64 = i64::from_ne_bytes([
                node_stats.query_result[0],
                node_stats.query_result[1],
                node_stats.query_result[2],
                node_stats.query_result[3],
                node_stats.query_result[4],
                node_stats.query_result[5],
                node_stats.query_result[6],
                node_stats.query_result[7],
            ]);

            let engine_kind = h_adapter
                .map(|h| query_node_engine_kind(h, node_id))
                .unwrap_or(GpuEngineKind::Other);

            out.push(RawGpuNodeSample {
                node_id,
                engine_kind,
                running_time_100ns: running_i64.max(0) as u64,
            });
        }
    }

    if let Some(h) = h_adapter {
        let close = D3dkmtCloseAdapter { h_adapter: h };
        unsafe {
            D3DKMTCloseAdapter(&close);
        }
    }

    (vram_used_bytes, shared_used_bytes, out)
}

fn query_node_engine_kind(h_adapter: u32, node_id: u32) -> GpuEngineKind {
    let mut meta: D3dkmtNodeMetadata = unsafe { std::mem::zeroed() };
    meta.node_ordinal_and_adapter_index = node_id & 0xFFFF;

    let info = D3dkmtQueryAdapterInfo {
        h_adapter,
        query_type: KMTQAITYPE_NODEMETADATA,
        private_driver_data: &mut meta as *mut _ as *mut c_void,
        private_driver_data_size: size_of::<D3dkmtNodeMetadata>() as u32,
    };

    if unsafe { D3DKMTQueryAdapterInfo(&info) } != 0 {
        return GpuEngineKind::Other;
    }

    let engine = meta.engine_type;
    match engine {
        1 => GpuEngineKind::ThreeD,
        2 => GpuEngineKind::VideoDecode,
        3 => GpuEngineKind::VideoEncode,
        6 => GpuEngineKind::Copy,
        _ => GpuEngineKind::Other,
    }
}

fn vendor_id_to_name(vendor_id: u32) -> &'static str {
    match vendor_id {
        0x10DE => "NVIDIA",
        0x1002 | 0x1022 => "AMD",
        0x8086 => "Intel",
        0x5143 | 0x4D4F => "Qualcomm",
        _ => "GPU",
    }
}

// ============================================================================
// Optional pure user-mode NVIDIA NVML enhancement (dynamically loaded nvml.dll)
// ============================================================================

#[derive(Clone, Debug)]
pub struct NvmlTelemetry {
    pub name: String,
    pub temperature_celsius: Option<i32>,
    pub power_watts: Option<f32>,
    pub fan_percent: Option<u32>,
    pub core_clock_mhz: Option<u32>,
}

type NvmlInitFn = unsafe extern "C" fn() -> i32;
type NvmlShutdownFn = unsafe extern "C" fn() -> i32;
type NvmlGetCountFn = unsafe extern "C" fn(*mut u32) -> i32;
type NvmlGetHandleFn = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type NvmlGetNameFn = unsafe extern "C" fn(*mut c_void, *mut c_char, u32) -> i32;
type NvmlGetTempFn = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type NvmlGetPowerFn = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type NvmlGetFanFn = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type NvmlGetClockFn = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;

// NVAPI companion for real-time P-state Graphics Clock (matches GPU-Z without HW 1/8x idle clock-gating distortion)
type NvApiQueryInterfaceFn = unsafe extern "C" fn(u32) -> *const c_void;
type NvApiInitFn = unsafe extern "C" fn() -> i32;
type NvApiUnloadFn = unsafe extern "C" fn() -> i32;
type NvApiEnumPhysicalGpusFn = unsafe extern "C" fn(*mut *mut c_void, *mut u32) -> i32;
type NvApiGetAllClockFreqsFn = unsafe extern "C" fn(*mut c_void, *mut NvGpuClockFrequenciesV2) -> i32;

const NVAPI_ID_INITIALIZE: u32 = 0x0150E828;
const NVAPI_ID_UNLOAD: u32 = 0xD22BDD7E;
const NVAPI_ID_ENUM_PHYSICAL_GPUS: u32 = 0xE5AC921F;
const NVAPI_ID_GET_ALL_CLOCK_FREQS: u32 = 0xDCB616C3;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvClockDomain {
    is_present: u32,
    frequency_khz: u32,
}

#[repr(C)]
struct NvGpuClockFrequenciesV2 {
    version: u32,
    clock_type: u32, // 0 = NV_GPU_CLOCK_FREQUENCIES_CURRENT_FREQ
    domains: [NvClockDomain; 32],
}

struct NvApiClockReader {
    module: *mut c_void,
    unload: Option<NvApiUnloadFn>,
    enum_gpus: NvApiEnumPhysicalGpusFn,
    get_clocks: NvApiGetAllClockFreqsFn,
}

unsafe impl Send for NvApiClockReader {}

impl NvApiClockReader {
    fn try_load() -> Option<Self> {
        let dll: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
        let module = unsafe { LoadLibraryW(dll.as_ptr()) };
        if module.is_null() {
            return None;
        }
        unsafe {
            let qi_ptr = GetProcAddress(module, b"nvapi_QueryInterface\0".as_ptr())?;
            let qi: NvApiQueryInterfaceFn = std::mem::transmute(qi_ptr);

            let init_ptr = qi(NVAPI_ID_INITIALIZE);
            let enum_ptr = qi(NVAPI_ID_ENUM_PHYSICAL_GPUS);
            let clk_ptr = qi(NVAPI_ID_GET_ALL_CLOCK_FREQS);
            if init_ptr.is_null() || enum_ptr.is_null() || clk_ptr.is_null() {
                FreeLibrary(module);
                return None;
            }

            let init: NvApiInitFn = std::mem::transmute(init_ptr);
            if init() != 0 {
                FreeLibrary(module);
                return None;
            }

            let unload_ptr = qi(NVAPI_ID_UNLOAD);
            let unload = if unload_ptr.is_null() {
                None
            } else {
                Some(std::mem::transmute(unload_ptr))
            };

            Some(Self {
                module,
                unload,
                enum_gpus: std::mem::transmute(enum_ptr),
                get_clocks: std::mem::transmute(clk_ptr),
            })
        }
    }

    fn query_graphics_clocks_mhz(&self) -> Vec<Option<u32>> {
        let mut handles: [*mut c_void; 64] = [std::ptr::null_mut(); 64];
        let mut count = 0u32;
        if unsafe { (self.enum_gpus)(handles.as_mut_ptr(), &mut count) } != 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count as usize);
        for &h in handles.iter().take((count as usize).min(8)) {
            if h.is_null() {
                out.push(None);
                continue;
            }
            let mut freqs = NvGpuClockFrequenciesV2 {
                version: (size_of::<NvGpuClockFrequenciesV2>() as u32) | (2 << 16),
                clock_type: 0, // CURRENT_FREQ
                domains: [NvClockDomain::default(); 32],
            };
            let mhz = if unsafe { (self.get_clocks)(h, &mut freqs) } == 0
                && freqs.domains[0].is_present != 0
                && freqs.domains[0].frequency_khz > 0
            {
                Some((freqs.domains[0].frequency_khz + 500) / 1000)
            } else {
                None
            };
            out.push(mhz);
        }
        out
    }
}

impl Drop for NvApiClockReader {
    fn drop(&mut self) {
        unsafe {
            if let Some(u) = self.unload {
                u();
            }
            FreeLibrary(self.module);
        }
    }
}

pub struct NvmlSession {
    module: *mut c_void,
    shutdown: NvmlShutdownFn,
    get_count: NvmlGetCountFn,
    get_handle: NvmlGetHandleFn,
    get_name: NvmlGetNameFn,
    get_temp: Option<NvmlGetTempFn>,
    get_power: Option<NvmlGetPowerFn>,
    get_fan: Option<NvmlGetFanFn>,
    get_clock: Option<NvmlGetClockFn>,
    nvapi_clocks: Option<NvApiClockReader>,
}

unsafe impl Send for NvmlSession {}

impl NvmlSession {
    pub fn try_load() -> Option<Self> {
        let dll: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
        let module = unsafe { LoadLibraryW(dll.as_ptr()) };
        if module.is_null() {
            return None;
        }

        unsafe {
            let init_ptr = GetProcAddress(module, b"nvmlInit_v2\0".as_ptr())?;
            let shutdown_ptr = GetProcAddress(module, b"nvmlShutdown\0".as_ptr())?;
            let count_ptr = GetProcAddress(module, b"nvmlDeviceGetCount_v2\0".as_ptr())?;
            let handle_ptr = GetProcAddress(module, b"nvmlDeviceGetHandleByIndex_v2\0".as_ptr())?;
            let name_ptr = GetProcAddress(module, b"nvmlDeviceGetName\0".as_ptr())?;

            let init: NvmlInitFn = std::mem::transmute(init_ptr);
            if init() != 0 {
                FreeLibrary(module);
                return None;
            }

            let temp_fn = GetProcAddress(module, b"nvmlDeviceGetTemperature\0".as_ptr())
                .map(|p| std::mem::transmute(p));
            let power_fn = GetProcAddress(module, b"nvmlDeviceGetPowerUsage\0".as_ptr())
                .map(|p| std::mem::transmute(p));
            let fan_fn = GetProcAddress(module, b"nvmlDeviceGetFanSpeed\0".as_ptr())
                .map(|p| std::mem::transmute(p));
            let clock_fn = GetProcAddress(module, b"nvmlDeviceGetClockInfo\0".as_ptr())
                .map(|p| std::mem::transmute(p));

            let nvapi_clocks = NvApiClockReader::try_load();

            Some(Self {
                module,
                shutdown: std::mem::transmute(shutdown_ptr),
                get_count: std::mem::transmute(count_ptr),
                get_handle: std::mem::transmute(handle_ptr),
                get_name: std::mem::transmute(name_ptr),
                get_temp: temp_fn,
                get_power: power_fn,
                get_fan: fan_fn,
                get_clock: clock_fn,
                nvapi_clocks,
            })
        }
    }

    pub fn query_all(&self) -> Vec<NvmlTelemetry> {
        let mut count = 0u32;
        if unsafe { (self.get_count)(&mut count) } != 0 {
            return Vec::new();
        }
        let nvapi_mhz = self
            .nvapi_clocks
            .as_ref()
            .map(|r| r.query_graphics_clocks_mhz())
            .unwrap_or_default();
        let mut list = Vec::with_capacity(count as usize);

        for i in 0..count.min(8) {
            let mut dev: *mut c_void = std::ptr::null_mut();
            if unsafe { (self.get_handle)(i, &mut dev) } != 0 || dev.is_null() {
                continue;
            }

            let mut name_buf = [0u8; 96];
            let name = if unsafe {
                (self.get_name)(dev, name_buf.as_mut_ptr() as *mut c_char, name_buf.len() as u32)
            } == 0
            {
                let end = name_buf
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(name_buf.len());
                String::from_utf8_lossy(&name_buf[..end]).trim().to_string()
            } else {
                format!("NVIDIA GPU {}", i)
            };

            let temperature_celsius = self.get_temp.and_then(|f| {
                let mut t = 0u32;
                if unsafe { f(dev, 0, &mut t) } == 0 {
                    Some(t as i32)
                } else {
                    None
                }
            });

            let power_watts = self.get_power.and_then(|f| {
                let mut mw = 0u32;
                if unsafe { f(dev, &mut mw) } == 0 {
                    Some(mw as f32 / 1000.0)
                } else {
                    None
                }
            });

            let fan_percent = self.get_fan.and_then(|f| {
                let mut pct = 0u32;
                if unsafe { f(dev, &mut pct) } == 0 {
                    Some(pct)
                } else {
                    None
                }
            });

            // Prefer NVAPI Current Graphics Clock (matches GPU-Z / avoids 1/8x HW idle clock-gating drop),
            // falling back to NVML if NVAPI is unavailable.
            let core_clock_mhz = nvapi_mhz
                .get(i as usize)
                .copied()
                .flatten()
                .or_else(|| {
                    self.get_clock.and_then(|f| {
                        let mut mhz = 0u32;
                        if unsafe { f(dev, 0, &mut mhz) } == 0 {
                            Some(mhz)
                        } else {
                            None
                        }
                    })
                });

            list.push(NvmlTelemetry {
                name,
                temperature_celsius,
                power_watts,
                fan_percent,
                core_clock_mhz,
            });
        }

        list
    }
}

impl Drop for NvmlSession {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            FreeLibrary(self.module);
        }
    }
}
