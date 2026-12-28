use std::{io, mem, ptr::null_mut};
use winapi::{
    shared::{devguid::GUID_DEVCLASS_MONITOR, winerror::ERROR_NO_MORE_ITEMS},
    um::{
        handleapi::INVALID_HANDLE_VALUE,
        setupapi::{
            SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
            DIGCF_PRESENT, SP_DEVINFO_DATA,
        },
        wingdi::{
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
            DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_SYSTEM, QDC_ONLY_ACTIVE_PATHS,
        },
    },
};

#[link(name = "user32")]
extern "system" {
    fn GetDisplayConfigBufferSizes(flags: u32, paths: *mut u32, modes: *mut u32) -> i32;
    fn QueryDisplayConfig(
        flags: u32,
        path_count: *mut u32,
        paths: *mut DISPLAYCONFIG_PATH_INFO,
        mode_count: *mut u32,
        modes: *mut DISPLAYCONFIG_MODE_INFO,
        topology: *mut u32,
    ) -> i32;
}

fn only_forced_outputs_without_monitor(target_flags: &[u32], monitor_present: bool) -> bool {
    !monitor_present
        && !target_flags.is_empty()
        && target_flags
            .iter()
            .all(|flags| flags & DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_SYSTEM != 0)
}

/// A powered-off output can remain a full-size Windows desktop but stop producing DXGI frames.
pub(crate) fn needs_virtual_display() -> io::Result<bool> {
    let mut path_count = 0;
    let mut mode_count = 0;
    let status = unsafe {
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> =
        (0..path_count).map(|_| unsafe { mem::zeroed() }).collect();
    let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> =
        (0..mode_count).map(|_| unsafe { mem::zeroed() }).collect();
    let status = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            null_mut(),
        )
    };
    if status != 0 {
        // The next enumeration retries naturally if the topology changed between the two calls.
        return Err(io::Error::from_raw_os_error(status));
    }
    let flags: Vec<_> = paths
        .iter()
        .take(path_count as usize)
        .map(|path| path.targetInfo.statusFlags)
        .collect();
    if !only_forced_outputs_without_monitor(&flags, false) {
        return Ok(false);
    }
    let devices = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVCLASS_MONITOR,
            null_mut(),
            null_mut(),
            DIGCF_PRESENT,
        )
    };
    if devices == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut device: SP_DEVINFO_DATA = unsafe { mem::zeroed() };
    device.cbSize = mem::size_of::<SP_DEVINFO_DATA>() as u32;
    let present = unsafe { SetupDiEnumDeviceInfo(devices, 0, &mut device) } != 0;
    let enumeration_error = io::Error::last_os_error();
    let destroyed = unsafe { SetupDiDestroyDeviceInfoList(devices) } != 0;
    if !destroyed {
        return Err(io::Error::last_os_error());
    }
    if !present && enumeration_error.raw_os_error() != Some(ERROR_NO_MORE_ITEMS as i32) {
        return Err(enumeration_error);
    }
    Ok(only_forced_outputs_without_monitor(&flags, present))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_size_forced_desktop_without_a_monitor_needs_a_virtual_output() {
        assert!(only_forced_outputs_without_monitor(&[0x11], false));
    }

    #[test]
    fn connected_or_virtual_outputs_are_not_replaced() {
        for (flags, monitor) in [
            (vec![0x11], true),
            (vec![1], false),
            (vec![0x11, 1], false),
            (vec![], false),
        ] {
            assert!(!only_forced_outputs_without_monitor(&flags, monitor));
        }
    }
}
