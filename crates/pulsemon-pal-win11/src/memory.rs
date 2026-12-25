use std::mem::size_of;

use pulsemon_core::{CollectorError, MemoryFrame};
use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

/// Query physical RAM, commit charge, kernel pools, and system counts.
pub fn query_memory() -> Result<MemoryFrame, CollectorError> {
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };

    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) };
    if ok == 0 {
        return Err(CollectorError::ApiError(
            "GlobalMemoryStatusEx failed".to_string(),
        ));
    }

    let mut perf = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        CommitTotal: 0,
        CommitLimit: 0,
        CommitPeak: 0,
        PhysicalTotal: 0,
        PhysicalAvailable: 0,
        SystemCache: 0,
        KernelTotal: 0,
        KernelPaged: 0,
        KernelNonpaged: 0,
        PageSize: 4096,
        HandleCount: 0,
        ProcessCount: 0,
        ThreadCount: 0,
    };

    let perf_ok = unsafe { GetPerformanceInfo(&mut perf, perf.cb) } != 0;
    let page_size = if perf_ok && perf.PageSize > 0 {
        perf.PageSize as u64
    } else {
        4096
    };

    let used_phys = mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys);
    let used_percent = if mem.ullTotalPhys > 0 {
        (used_phys as f64 / mem.ullTotalPhys as f64 * 100.0) as f32
    } else {
        mem.dwMemoryLoad as f32
    };

    Ok(MemoryFrame {
        total_phys_bytes: mem.ullTotalPhys,
        avail_phys_bytes: mem.ullAvailPhys,
        used_phys_bytes: used_phys,
        used_percent,
        commit_total_bytes: if perf_ok {
            (perf.CommitTotal as u64).saturating_mul(page_size)
        } else {
            mem.ullTotalPageFile.saturating_sub(mem.ullAvailPageFile)
        },
        commit_limit_bytes: if perf_ok {
            (perf.CommitLimit as u64).saturating_mul(page_size)
        } else {
            mem.ullTotalPageFile
        },
        kernel_paged_bytes: if perf_ok {
            (perf.KernelPaged as u64).saturating_mul(page_size)
        } else {
            0
        },
        kernel_nonpaged_bytes: if perf_ok {
            (perf.KernelNonpaged as u64).saturating_mul(page_size)
        } else {
            0
        },
        system_cache_bytes: if perf_ok {
            (perf.SystemCache as u64).saturating_mul(page_size)
        } else {
            0
        },
        compressed_bytes: None,
        process_count: if perf_ok { perf.ProcessCount } else { 0 },
        thread_count: if perf_ok { perf.ThreadCount } else { 0 },
        handle_count: if perf_ok { perf.HandleCount } else { 0 },
    })
}
