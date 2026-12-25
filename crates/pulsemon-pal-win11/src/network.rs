use pulsemon_core::CollectorError;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;

use crate::wide_slice_to_string;

const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;

#[derive(Clone, Debug)]
pub struct RawNetIfSample {
    pub luid: u64,
    pub alias: String,
    pub description: String,
    pub is_up: bool,
    pub link_speed_bps: u64,
    pub in_octets: u64,
    pub out_octets: u64,
    pub errors: u64,
}

/// Query active network interfaces via IP Helper API (GetIfTable2), filtering out NDIS filter clutter.
pub fn query_network_interfaces() -> Result<Vec<RawNetIfSample>, CollectorError> {
    let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    let err = unsafe { GetIfTable2(&mut table_ptr) };
    if err != 0 || table_ptr.is_null() {
        return Err(CollectorError::ApiError(format!(
            "GetIfTable2 failed with code {}",
            err
        )));
    }

    let mut out = Vec::new();
    unsafe {
        let count = (*table_ptr).NumEntries as usize;
        let first_ptr = (*table_ptr).Table.as_ptr();
        let rows: &[MIB_IF_ROW2] = std::slice::from_raw_parts(first_ptr, count);

        for row in rows {
            if row.Type == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            let is_hardware = (flags & 0x01) != 0;
            let is_filter = (flags & 0x02) != 0;
            if is_filter {
                continue;
            }

            let is_up = row.OperStatus == IfOperStatusUp;
            let has_traffic = row.InOctets > 0 || row.OutOctets > 0;
            if !is_hardware && !(is_up && has_traffic) {
                continue;
            }

            let alias = wide_slice_to_string(&row.Alias);
            let description = wide_slice_to_string(&row.Description);
            let link_speed_bps = row.TransmitLinkSpeed.max(row.ReceiveLinkSpeed);

            out.push(RawNetIfSample {
                luid: row.InterfaceLuid.Value,
                alias,
                description,
                is_up,
                link_speed_bps,
                in_octets: row.InOctets,
                out_octets: row.OutOctets,
                errors: row.InErrors.saturating_add(row.OutErrors),
            });
        }

        FreeMibTable(table_ptr as *const _);
    }

    Ok(out)
}
