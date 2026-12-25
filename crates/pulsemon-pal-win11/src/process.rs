use std::ffi::c_void;
use std::mem::size_of;

use pulsemon_core::CollectorError;
use windows_sys::Win32::System::Threading::{
    GetProcessInformation, OpenProcess, ProcessPowerThrottling, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::handle::SafeHandle;

const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = -1073741820; // 0xC0000004
const PROCESS_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
const PROCESS_POWER_THROTTLING_EXECUTION_SPEED: u32 = 0x1;

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[repr(C)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(
        system_information_class: u32,
        system_information: *mut c_void,
        system_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

#[derive(Clone, Debug)]
pub struct RawProcessSample {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub cpu_time_100ns: u64,
    pub working_set_bytes: u64,
    pub private_commit_bytes: u64,
    pub read_transfer_bytes: u64,
    pub write_transfer_bytes: u64,
    pub thread_count: u32,
    pub handle_count: u32,
}

/// Snapshot all running processes in a single NT syscall, reusing the caller's scratch buffer.
pub fn query_processes(scratch: &mut Vec<u8>) -> Result<Vec<RawProcessSample>, CollectorError> {
    if scratch.len() < 256 * 1024 {
        scratch.resize(256 * 1024, 0);
    }

    let mut return_len = 0u32;
    let mut attempts = 0;

    loop {
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION_CLASS,
                scratch.as_mut_ptr() as *mut c_void,
                scratch.len() as u32,
                &mut return_len,
            )
        };

        if status == 0 {
            break;
        }
        if status == STATUS_INFO_LENGTH_MISMATCH && attempts < 6 {
            let new_size = ((return_len as usize) + 64 * 1024).max(scratch.len() * 2);
            scratch.resize(new_size, 0);
            attempts += 1;
            continue;
        }
        return Err(CollectorError::ApiError(format!(
            "NtQuerySystemInformation(SystemProcessInformation) failed: 0x{:08X}",
            status as u32
        )));
    }

    let mut result = Vec::with_capacity(256);
    let mut offset = 0usize;
    let limit = (return_len as usize).min(scratch.len());

    while offset + size_of::<SystemProcessInformation>() <= limit {
        let entry = unsafe { &*(scratch.as_ptr().add(offset) as *const SystemProcessInformation) };
        let pid = entry.unique_process_id as u32;
        let parent_pid = entry.inherited_from_unique_process_id as u32;

        let name = if pid == 0 {
            "System Idle Process".to_string()
        } else if !entry.image_name.buffer.is_null() && entry.image_name.length > 0 {
            let char_len = (entry.image_name.length / 2) as usize;
            let slice = unsafe { std::slice::from_raw_parts(entry.image_name.buffer, char_len) };
            String::from_utf16_lossy(slice)
        } else {
            format!("PID {}", pid)
        };

        let cpu_time_100ns = (entry.user_time.max(0) as u64)
            .saturating_add(entry.kernel_time.max(0) as u64);

        result.push(RawProcessSample {
            pid,
            parent_pid,
            name,
            cpu_time_100ns,
            working_set_bytes: entry.working_set_size as u64,
            private_commit_bytes: entry.pagefile_usage as u64,
            read_transfer_bytes: entry.read_transfer_count.max(0) as u64,
            write_transfer_bytes: entry.write_transfer_count.max(0) as u64,
            thread_count: entry.number_of_threads,
            handle_count: entry.handle_count,
        });

        if entry.next_entry_offset == 0 {
            break;
        }
        offset = offset.saturating_add(entry.next_entry_offset as usize);
    }

    Ok(result)
}

/// Detect whether a process is running under Windows 11 Efficiency Mode (EcoQoS).
/// Uses PROCESS_QUERY_LIMITED_INFORMATION so standard (non-admin) users can query normal processes.
pub fn is_process_eco_qos(pid: u32) -> bool {
    if pid <= 4 {
        return false;
    }
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let Some(handle) = SafeHandle::from_raw(raw) else {
        return false;
    };

    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: 0,
        StateMask: 0,
    };

    let ok = unsafe {
        GetProcessInformation(
            handle.raw(),
            ProcessPowerThrottling,
            &mut state as *mut _ as *mut c_void,
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };

    ok != 0
        && (state.ControlMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
        && (state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
}
