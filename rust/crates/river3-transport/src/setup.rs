//! Local checks for the personal installer and first-run UI. Never authenticate,
//! open transports, write to the identity cache, or imply a device is reachable.
use std::path::Path;

use river3_core::monitor::Source;
use river3_protocol::app_auth::valid_identifier;
use river3_storage::Config;

use crate::supervisor::resolve_source;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetupIssue {
    Selection,
    BindBleDevice,
    BleSerial,
    BleIdentity,
    BleIdentityFormat,
    AppAccount,
    OpenApiKeys,
    OpenApiHost,
    OpenApiSerial,
    HeartbeatSender,
}

/// This returns only a presence flag. Do not put identity contents in a report.
pub fn has_cached_identity(base_dir: &Path) -> bool {
    crate::ble::cached_user_id(&base_dir.join("state/ble_user_id.txt")).is_ok_and(|id| id.is_some())
}

/// The guided personal flow always binds a specific BLE device. The general
/// transport also supports discovery by prefix for manually maintained configs.
pub fn check_source(cfg: &Config, cached_identity: bool) -> Result<Source, SetupIssue> {
    let source = resolve_source(cfg).map_err(|_| SetupIssue::Selection)?;
    let eco = &cfg.ecoflow;
    let serial = eco.device_sn.trim();
    let has_app = !eco.app_email.trim().is_empty() && !eco.app_password.is_empty();
    match source {
        Source::Ble => {
            if cfg.ble.address.trim().is_empty() {
                return Err(SetupIssue::BindBleDevice);
            }
            if !valid_identifier(serial) {
                return Err(SetupIssue::BleSerial);
            }
            let id = cfg.ble.user_id.trim();
            if id.is_empty() || id.eq_ignore_ascii_case("auto") {
                if !has_app && !cached_identity {
                    return Err(SetupIssue::BleIdentity);
                }
            } else if !valid_identifier(id) {
                return Err(SetupIssue::BleIdentityFormat);
            }
        }
        Source::App => {
            if !has_app || !valid_identifier(serial) {
                return Err(SetupIssue::AppAccount);
            }
        }
        Source::Public => {
            if eco.access_key.trim().is_empty() || eco.secret_key.trim().is_empty() {
                return Err(SetupIssue::OpenApiKeys);
            }
            if !crate::openapi::valid_host(eco.host.trim()) {
                return Err(SetupIssue::OpenApiHost);
            }
            if !serial.is_empty() && !valid_identifier(serial) {
                return Err(SetupIssue::OpenApiSerial);
            }
        }
        Source::Heartbeat | Source::Local => {}
    }
    if (source == Source::Heartbeat || cfg.heartbeat.enabled)
        && cfg
            .heartbeat
            .allowed_senders
            .iter()
            .map(|s| s.trim())
            .any(|s| !s.is_empty() && s.parse::<std::net::IpAddr>().is_err())
    {
        return Err(SetupIssue::HeartbeatSender);
    }
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_sources_do_not_bypass_first_run_validation() {
        let mut c = Config::default();
        assert_eq!(check_source(&c, false), Err(SetupIssue::Selection));
        c.ecoflow.source = "ble".into();
        assert_eq!(check_source(&c, false), Err(SetupIssue::BindBleDevice));
        c.ble.address = "fixture".into();
        assert_eq!(check_source(&c, true), Err(SetupIssue::BleSerial));
        c.ecoflow.device_sn = "fixture-01".into();
        c.ble.user_id = "auto".into();
        assert_eq!(check_source(&c, false), Err(SetupIssue::BleIdentity));
        assert_eq!(check_source(&c, true), Ok(Source::Ble));
        c.ble.user_id = "has a space".into();
        assert_eq!(check_source(&c, true), Err(SetupIssue::BleIdentityFormat));
        c.ecoflow.source = "app".into();
        assert_eq!(check_source(&c, true), Err(SetupIssue::AppAccount));
        c.ecoflow.source = "public".into();
        assert_eq!(check_source(&c, true), Err(SetupIssue::OpenApiKeys));
        c.ecoflow.source = "local".into();
        assert_eq!(check_source(&c, false), Ok(Source::Local));
        c.ecoflow.source = "heartbeat".into();
        c.heartbeat.allowed_senders = vec!["invalid-ip".to_owned()];
        assert_eq!(check_source(&c, false), Err(SetupIssue::HeartbeatSender));
    }

    #[test]
    fn fallback_selection_does_not_bypass_input_checks() {
        let mut c = Config::default();
        c.ble.enabled = true;
        c.ble.address = "fixture".into();
        c.ecoflow.app_email = "fixture@example.invalid".into();
        c.ecoflow.app_password = "dummy".into();
        assert_eq!(check_source(&c, false), Err(SetupIssue::BleSerial));
        c.ecoflow.device_sn = "unit42".into();
        assert_eq!(check_source(&c, false), Ok(Source::Ble));
        c.ble.enabled = false;
        assert_eq!(check_source(&c, false), Ok(Source::App));
        c.ecoflow.source = "public".into();
        c.ecoflow.access_key = "dummy".into();
        c.ecoflow.secret_key = "dummy".into();
        c.ecoflow.host = "bad host".into();
        assert_eq!(check_source(&c, false), Err(SetupIssue::OpenApiHost));
        c.ecoflow.host = "example.invalid".into();
        c.ecoflow.device_sn = "bad sn".into();
        assert_eq!(check_source(&c, false), Err(SetupIssue::OpenApiSerial));
        c.ecoflow.device_sn.clear();
        assert_eq!(check_source(&c, false), Ok(Source::Public));
    }
}
