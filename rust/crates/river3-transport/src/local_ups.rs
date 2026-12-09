use river3_core::grid::{Datum, Metrics};
use river3_protocol::RawMetrics;

use crate::TransportError;

pub fn project_power_status(
    ac_line: u8,
    battery_flag: u8,
    battery_percent: u8,
    battery_life_time_secs: u32,
    at_ms: u64,
) -> (Metrics, RawMetrics) {
    if battery_flag == u8::MAX || battery_flag & 0x80 != 0 || ac_line > 1 {
        return (Metrics::default(), RawMetrics::new());
    }

    let mut raw = RawMetrics::from([("local_ac_line".into(), f64::from(ac_line))]);
    let mut metrics = Metrics {
        ac_line: Some(Datum {
            value: ac_line == 1,
            at_ms,
        }),
        ..Metrics::default()
    };

    if battery_percent <= 100 {
        let value = f64::from(battery_percent);
        raw.insert("local_battery_percent".into(), value);
        metrics.soc = Some(Datum { value, at_ms });
    }

    let minutes = battery_life_time_secs / 60;
    if battery_life_time_secs != u32::MAX && (1..1440).contains(&minutes) {
        let value = f64::from(minutes);
        raw.insert("local_battery_minutes".into(), value);
        metrics.remain_min = Some(Datum { value, at_ms });
    }

    (metrics, raw)
}

#[cfg(windows)]
pub fn read_local_ups(at_ms: u64) -> Result<(Metrics, RawMetrics), TransportError> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS {
        ACLineStatus: 0,
        BatteryFlag: 0,
        BatteryLifePercent: 0,
        SystemStatusFlag: 0,
        BatteryLifeTime: 0,
        BatteryFullLifeTime: 0,
    };
    // SAFETY: status is writable, initialized storage for the ABI's exact output type.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return Err(crate::io_error(
            "GetSystemPowerStatus",
            std::io::Error::last_os_error(),
        ));
    }

    Ok(project_power_status(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
        status.BatteryLifeTime,
        at_ms,
    ))
}

#[cfg(not(windows))]
pub fn read_local_ups(_at_ms: u64) -> Result<(Metrics, RawMetrics), TransportError> {
    Err(TransportError::Unsupported("Windows local UPS only"))
}
