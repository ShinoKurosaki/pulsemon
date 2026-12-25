use std::ffi::c_void;
use std::mem::size_of;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

/// RAII Windows SECURITY_ATTRIBUTES granting access strictly to:
///   - SYSTEM (SY)
///   - Builtin Administrators (BA)
///   - Owner / current user who started the daemon (OW)
/// Blocks unauthorized local users from reading process lists or sending control commands.
pub struct PipeSecurityAttributes {
    sd_ptr: *mut c_void,
    pub attrs: SECURITY_ATTRIBUTES,
}

impl PipeSecurityAttributes {
    pub fn owner_and_admin_only() -> Option<Self> {
        let sddl: Vec<u16> = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)\0"
            .encode_utf16()
            .collect();
        let mut sd_ptr: *mut c_void = std::ptr::null_mut();

        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd_ptr,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || sd_ptr.is_null() {
            return None;
        }

        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd_ptr,
            bInheritHandle: 0,
        };

        Some(Self { sd_ptr, attrs })
    }
}

impl Drop for PipeSecurityAttributes {
    fn drop(&mut self) {
        if !self.sd_ptr.is_null() {
            unsafe {
                LocalFree(self.sd_ptr);
            }
        }
    }
}
