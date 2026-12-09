//! Platform API boundary: one audited FFI call, outside the unsafe-free core.
use river3_monitor::grid::Metrics;
use std::io;

#[cfg(windows)]
pub fn read(at_ms: u64) -> io::Result<Metrics> {
    #[repr(C)]
    struct PowerStatus {
        ac_line: u8, battery_flag: u8, battery_percent: u8, system_status: u8,
        battery_life_time: u32, battery_full_life_time: u32,
    }
    #[link(name = "kernel32")]
    extern "system" { fn GetSystemPowerStatus(status: *mut PowerStatus) -> i32; }
    let mut status = PowerStatus { ac_line: 255, battery_flag: 255, battery_percent: 255, system_status: 0,
        battery_life_time: u32::MAX, battery_full_life_time: u32::MAX };
    // SAFETY: the pointer is valid, aligned, writable and points to a repr(C)
    // SYSTEM_POWER_STATUS layout for the duration of the synchronous Win32 call.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 { return Err(io::Error::last_os_error()); }
    Ok(river3_monitor::source::local_metrics(status.ac_line, status.battery_flag, status.battery_percent, at_ms))
}
#[cfg(not(windows))]
pub fn read(_: u64) -> io::Result<Metrics> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "local UPS source requires Windows"))
}
