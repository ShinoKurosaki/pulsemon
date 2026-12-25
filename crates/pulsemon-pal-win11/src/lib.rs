pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod handle;
pub mod memory;
pub mod network;
pub mod process;
pub mod sensor;
pub mod theme;

use std::ffi::c_void;
use std::mem::size_of;

use pulsemon_core::PlatformEnv;
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{
    GetActiveProcessorCount, GetCurrentProcess, OpenProcessToken, ALL_PROCESSOR_GROUPS,
};

use crate::handle::SafeHandle;

#[repr(C)]
struct RtlOsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

#[link(name = "ntdll")]
extern "system" {
    fn RtlGetVersion(lp_version_information: *mut RtlOsVersionInfoW) -> i32;
}

/// Detect true Windows 11 version, build number, elevation state, and logical processor count.
pub fn detect_platform_env() -> PlatformEnv {
    let (major, minor, build) = query_rtl_version();
    let is_win11 = major > 10 || (major == 10 && build >= 22000);
    let os_label = if is_win11 {
        format!("Windows 11 (Build {})", build)
    } else {
        format!("Windows {}.{} (Build {})", major, minor, build)
    };

    let hostname = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "WINDOWS-HOST".to_string());
    let is_elevated = is_process_elevated();
    let logical_processor_count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);

    PlatformEnv {
        os_label,
        hostname,
        build_number: build,
        is_win11,
        is_elevated,
        logical_processor_count,
    }
}

fn query_rtl_version() -> (u32, u32, u32) {
    unsafe {
        let mut info = RtlOsVersionInfoW {
            dw_os_version_info_size: size_of::<RtlOsVersionInfoW>() as u32,
            dw_major_version: 0,
            dw_minor_version: 0,
            dw_build_number: 0,
            dw_platform_id: 0,
            sz_csd_version: [0; 128],
        };
        if RtlGetVersion(&mut info) == 0 {
            (info.dw_major_version, info.dw_minor_version, info.dw_build_number)
        } else {
            (10, 0, 0)
        }
    }
}

fn is_process_elevated() -> bool {
    unsafe {
        let mut token_raw = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_raw) == 0 {
            return false;
        }
        let Some(token) = SafeHandle::from_raw(token_raw) else {
            return false;
        };
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token.raw(),
            TokenElevation,
            &mut elevation as *mut _ as *mut c_void,
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

pub(crate) fn wide_slice_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win11_pal_core_queries_succeed_without_elevation() {
        let env = detect_platform_env();
        assert!(env.build_number > 0);
        assert!(env.logical_processor_count >= 1);
        assert!(!env.hostname.is_empty());

        let topo = cpu::query_cpu_topology();
        assert!(!topo.cores.is_empty());
        let times = cpu::query_processor_perf_times().expect("CPU perf times should succeed");
        assert!(!times.is_empty());
        let freqs = cpu::query_processor_frequencies(times.len());
        assert_eq!(freqs.len(), times.len());

        let mem = memory::query_memory().expect("Memory query should succeed");
        assert!(mem.total_phys_bytes > 0);
        assert!((0.0..=100.0).contains(&mem.used_percent));

        let gpus = gpu::query_gpus().expect("DXGI GPU query should succeed");
        for g in &gpus {
            assert!(!g.name.is_empty());
        }

        let vols = disk::query_volumes();
        assert!(!vols.is_empty(), "expected at least one fixed volume");

        let nets = network::query_network_interfaces().expect("Network query should succeed");
        let _ = nets.len();

        let mut scratch = Vec::new();
        let procs = process::query_processes(&mut scratch).expect("Process query should succeed");
        let my_pid = std::process::id();
        assert!(
            procs.iter().any(|p| p.pid == my_pid),
            "current test PID should appear in SystemProcessInformation"
        );

        let _sensors = sensor::query_user_mode_sensors();
        let _dark = theme::is_system_dark_mode();
    }
}
