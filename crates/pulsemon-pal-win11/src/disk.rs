use std::ffi::c_void;
use std::mem::size_of;

use pulsemon_core::VolumeUsage;
use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Ioctl::{
    DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE, IOCTL_STORAGE_QUERY_PROPERTY,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::handle::SafeHandle;

const DRIVE_FIXED: u32 = 3;
const STORAGE_DEVICE_PROPERTY_ID: u32 = 0;
const STORAGE_DEVICE_TEMPERATURE_PROPERTY_ID: u32 = 50;
const PROPERTY_STANDARD_QUERY: u32 = 0;

#[repr(C)]
struct StoragePropertyQuery {
    property_id: u32,
    query_type: u32,
    additional_parameters: [u8; 1],
}

#[repr(C)]
struct StorageDeviceDescriptorHeader {
    version: u32,
    size: u32,
    device_type: u8,
    device_type_modifier: u8,
    removable_media: u8,
    command_queueing: u8,
    vendor_id_offset: u32,
    product_id_offset: u32,
    product_revision_offset: u32,
    serial_number_offset: u32,
    bus_type: u32,
    raw_properties_length: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StorageTemperatureInfo {
    index: u16,
    temperature: i16,
    over_threshold: i16,
    under_threshold: i16,
    over_threshold_changeable: u8,
    under_threshold_changeable: u8,
    event_generated: u8,
    reserved0: u8,
    reserved1: u32,
}

#[repr(C)]
struct StorageTemperatureDataDescriptor {
    version: u32,
    size: u32,
    critical_temperature: i16,
    warning_temperature: i16,
    info_count: u16,
    reserved0: [u8; 2],
    reserved1: [u32; 2],
    temperature_info: [StorageTemperatureInfo; 4],
}

#[derive(Clone, Debug)]
pub struct RawPhysicalDiskSample {
    pub index: u32,
    pub name: String,
    pub bytes_read: u64,
    pub bytes_written: u64,
    pub read_count: u32,
    pub write_count: u32,
    pub queue_depth: u32,
    pub temperature_celsius: Option<i16>,
    pub perf_available: bool,
}

/// Enumerate fixed logical volumes (e.g., C:\, D:\) and query free/total capacities.
pub fn query_volumes() -> Vec<VolumeUsage> {
    let mask = unsafe { GetLogicalDrives() };
    let mut volumes = Vec::new();

    for bit in 0..26u32 {
        if (mask & (1 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let mount = format!("{}:\\", letter);
        let wide: Vec<u16> = mount.encode_utf16().chain(std::iter::once(0)).collect();

        let drive_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if drive_type != DRIVE_FIXED {
            continue;
        }

        let mut avail = 0u64;
        let mut total = 0u64;
        let mut free = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free)
        };
        if ok != 0 && total > 0 {
            let used = total.saturating_sub(free);
            let pct = (used as f64 / total as f64 * 100.0) as f32;
            volumes.push(VolumeUsage {
                mount_point: mount,
                total_bytes: total,
                free_bytes: free,
                used_bytes: used,
                used_percent: pct,
            });
        }
    }

    volumes
}

/// Enumerate physical drives (PhysicalDrive0..15) using pure user-mode metadata handles (access = 0).
pub fn query_physical_disks() -> Vec<RawPhysicalDiskSample> {
    let mut disks = Vec::new();

    for idx in 0..16u32 {
        let path = format!("\\\\.\\PhysicalDrive{}", idx);
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        // Prefer GENERIC_READ when elevated (enables NVMe temperature IOCTL),
        // gracefully fall back to access = 0 (metadata-only) for standard users.
        let handle = SafeHandle::from_raw(unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        })
        .or_else(|| {
            SafeHandle::from_raw(unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            })
        });
        let Some(handle) = handle else {
            continue;
        };

        let name = query_device_model(&handle).unwrap_or_else(|| format!("PhysicalDrive{}", idx));
        let temperature_celsius = query_storage_temperature(&handle);

        let mut perf: DISK_PERFORMANCE = unsafe { std::mem::zeroed() };
        let mut returned = 0u32;
        let perf_ok = unsafe {
            DeviceIoControl(
                handle.raw(),
                IOCTL_DISK_PERFORMANCE,
                std::ptr::null(),
                0,
                &mut perf as *mut _ as *mut c_void,
                size_of::<DISK_PERFORMANCE>() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        } != 0;

        disks.push(RawPhysicalDiskSample {
            index: idx,
            name,
            bytes_read: if perf_ok { perf.BytesRead.max(0) as u64 } else { 0 },
            bytes_written: if perf_ok {
                perf.BytesWritten.max(0) as u64
            } else {
                0
            },
            read_count: if perf_ok { perf.ReadCount } else { 0 },
            write_count: if perf_ok { perf.WriteCount } else { 0 },
            queue_depth: if perf_ok { perf.QueueDepth } else { 0 },
            temperature_celsius,
            perf_available: perf_ok,
        });
    }

    disks
}

fn query_device_model(handle: &SafeHandle) -> Option<String> {
    let query = StoragePropertyQuery {
        property_id: STORAGE_DEVICE_PROPERTY_ID,
        query_type: PROPERTY_STANDARD_QUERY,
        additional_parameters: [0],
    };
    let mut out = [0u8; 512];
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle.raw(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            &query as *const _ as *const c_void,
            size_of::<StoragePropertyQuery>() as u32,
            out.as_mut_ptr() as *mut c_void,
            out.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || (returned as usize) < size_of::<StorageDeviceDescriptorHeader>() {
        return None;
    }

    let hdr = unsafe { &*(out.as_ptr() as *const StorageDeviceDescriptorHeader) };
    let vendor = read_c_string_at(&out, hdr.vendor_id_offset as usize);
    let product = read_c_string_at(&out, hdr.product_id_offset as usize);
    let combined = format!("{} {}", vendor, product).trim().to_string();
    if combined.is_empty() {
        None
    } else {
        Some(combined)
    }
}

fn read_c_string_at(buf: &[u8], offset: usize) -> String {
    if offset == 0 || offset >= buf.len() {
        return String::new();
    }
    let slice = &buf[offset..];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}

/// Pure user-mode NVMe / storage temperature query supported natively on Windows 11.
pub fn query_storage_temperature(handle: &SafeHandle) -> Option<i16> {
    let query = StoragePropertyQuery {
        property_id: STORAGE_DEVICE_TEMPERATURE_PROPERTY_ID,
        query_type: PROPERTY_STANDARD_QUERY,
        additional_parameters: [0],
    };
    let mut desc: StorageTemperatureDataDescriptor = unsafe { std::mem::zeroed() };
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle.raw(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            &query as *const _ as *const c_void,
            size_of::<StoragePropertyQuery>() as u32,
            &mut desc as *mut _ as *mut c_void,
            size_of::<StorageTemperatureDataDescriptor>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || desc.info_count == 0 {
        return None;
    }
    let temp = desc.temperature_info[0].temperature;
    // Sanity check realistic SSD temperature range (-20..120 C)
    if (-20..=120).contains(&temp) {
        Some(temp)
    } else {
        None
    }
}
