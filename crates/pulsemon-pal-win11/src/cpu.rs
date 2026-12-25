use std::ffi::c_void;
use std::mem::size_of;

use pulsemon_core::{CollectorError, CoreKind};
use windows_sys::Win32::System::Power::{CallNtPowerInformation, ProcessorInformation};
use windows_sys::Win32::System::SystemInformation::{
    GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
};
use windows_sys::Win32::System::Threading::{
    GetActiveProcessorCount, GetActiveProcessorGroupCount, GetCurrentProcess, ALL_PROCESSOR_GROUPS,
};

const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RawProcPerfTime {
    pub idle_time: i64,
    pub kernel_time: i64,
    pub user_time: i64,
    pub dpc_time: i64,
    pub interrupt_time: i64,
    pub interrupt_count: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorPowerInformation {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(
        system_information_class: u32,
        system_information: *mut c_void,
        system_information_length: u32,
        return_length: *mut u32,
    ) -> i32;

    fn NtQuerySystemInformationEx(
        system_information_class: u32,
        input_buffer: *mut c_void,
        input_buffer_length: u32,
        system_information: *mut c_void,
        system_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

#[derive(Clone, Debug)]
pub struct CpuCoreTopology {
    pub index: u32,
    pub group: u16,
    pub logical_in_group: u8,
    pub core_index: u8,
    pub efficiency_class: u8,
    pub kind: CoreKind,
}

#[derive(Clone, Debug)]
pub struct CpuTopology {
    pub is_hybrid: bool,
    pub cores: Vec<CpuCoreTopology>,
}

/// Discover Windows 11 logical processor topology including P-Core / E-Core EfficiencyClass.
pub fn query_cpu_topology() -> CpuTopology {
    let mut required = 0u32;
    unsafe {
        GetSystemCpuSetInformation(
            std::ptr::null_mut(),
            0,
            &mut required,
            GetCurrentProcess(),
            0,
        );
    }

    if required == 0 {
        return fallback_topology();
    }

    let mut raw_buf = vec![0u8; required as usize];
    let ok = unsafe {
        GetSystemCpuSetInformation(
            raw_buf.as_mut_ptr() as *mut SYSTEM_CPU_SET_INFORMATION,
            required,
            &mut required,
            GetCurrentProcess(),
            0,
        )
    };
    if ok == 0 {
        return fallback_topology();
    }

    let mut parsed = Vec::new();
    let mut offset = 0usize;
    let total_bytes = required as usize;

    while offset + size_of::<u32>() * 2 <= total_bytes {
        let info = unsafe { &*(raw_buf.as_ptr().add(offset) as *const SYSTEM_CPU_SET_INFORMATION) };
        if info.Size == 0 || offset + (info.Size as usize) > total_bytes {
            break;
        }
        // Type == 0 is CpuSetInformation
        if info.Type == 0 {
            let cs = unsafe { &info.Anonymous.CpuSet };
            parsed.push(CpuCoreTopology {
                index: parsed.len() as u32,
                group: cs.Group,
                logical_in_group: cs.LogicalProcessorIndex,
                core_index: cs.CoreIndex,
                efficiency_class: cs.EfficiencyClass,
                kind: CoreKind::Standard,
            });
        }
        offset += info.Size as usize;
    }

    if parsed.is_empty() {
        return fallback_topology();
    }

    // Sort by (group, logical_in_group) to align with NtQuerySystemInformationEx ordering.
    parsed.sort_by_key(|c| (c.group, c.logical_in_group));
    for (idx, c) in parsed.iter_mut().enumerate() {
        c.index = idx as u32;
    }

    let min_eff = parsed.iter().map(|c| c.efficiency_class).min().unwrap_or(0);
    let max_eff = parsed.iter().map(|c| c.efficiency_class).max().unwrap_or(0);
    let is_hybrid = max_eff > min_eff;

    if is_hybrid {
        for c in &mut parsed {
            c.kind = if c.efficiency_class == max_eff {
                CoreKind::Performance
            } else {
                CoreKind::Efficiency
            };
        }
    }

    CpuTopology {
        is_hybrid,
        cores: parsed,
    }
}

fn fallback_topology() -> CpuTopology {
    let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);
    let cores = (0..count)
        .map(|i| CpuCoreTopology {
            index: i,
            group: 0,
            logical_in_group: (i & 0xFF) as u8,
            core_index: (i & 0xFF) as u8,
            efficiency_class: 0,
            kind: CoreKind::Standard,
        })
        .collect();
    CpuTopology {
        is_hybrid: false,
        cores,
    }
}

/// Query per-logical-processor kernel/user/idle times across ALL Windows Processor Groups (>64 cores safe).
pub fn query_processor_perf_times() -> Result<Vec<RawProcPerfTime>, CollectorError> {
    let group_count = unsafe { GetActiveProcessorGroupCount() }.max(1);

    if group_count == 1 {
        let proc_count = unsafe { GetActiveProcessorCount(0) }.max(1) as usize;
        let mut buf = vec![RawProcPerfTime::default(); proc_count];
        let mut ret_len = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS,
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * size_of::<RawProcPerfTime>()) as u32,
                &mut ret_len,
            )
        };
        if status < 0 {
            return Err(CollectorError::ApiError(format!(
                "NtQuerySystemInformation(ProcessorPerformance) failed: 0x{:08X}",
                status as u32
            )));
        }
        let actual = (ret_len as usize) / size_of::<RawProcPerfTime>();
        buf.truncate(actual);
        return Ok(buf);
    }

    let mut all = Vec::new();
    for group in 0..group_count {
        let proc_count = unsafe { GetActiveProcessorCount(group) } as usize;
        if proc_count == 0 {
            continue;
        }
        let mut buf = vec![RawProcPerfTime::default(); proc_count];
        let mut group_input: u16 = group;
        let mut ret_len = 0u32;
        let status = unsafe {
            NtQuerySystemInformationEx(
                SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS,
                &mut group_input as *mut u16 as *mut c_void,
                size_of::<u16>() as u32,
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * size_of::<RawProcPerfTime>()) as u32,
                &mut ret_len,
            )
        };
        if status < 0 {
            return Err(CollectorError::ApiError(format!(
                "NtQuerySystemInformationEx(group={}) failed: 0x{:08X}",
                group, status as u32
            )));
        }
        let actual = (ret_len as usize) / size_of::<RawProcPerfTime>();
        all.extend_from_slice(&buf[..actual]);
    }

    Ok(all)
}

/// Query current and maximum frequency (MHz) for each logical processor via powrprof.dll.
pub fn query_processor_frequencies(logical_count: usize) -> Vec<(u32, u32)> {
    if logical_count == 0 {
        return Vec::new();
    }
    let mut buf = vec![ProcessorPowerInformation::default(); logical_count];
    let status = unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            std::ptr::null(),
            0,
            buf.as_mut_ptr() as *mut c_void,
            (buf.len() * size_of::<ProcessorPowerInformation>()) as u32,
        )
    };
    if status != 0 {
        return vec![(0, 0); logical_count];
    }
    buf.into_iter()
        .map(|p| (p.current_mhz, p.max_mhz))
        .collect()
}
