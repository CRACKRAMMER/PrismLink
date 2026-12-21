//! mDNS discovery for Android Wireless Debugging (`_adb-tls-pairing._tcp` & `_adb-tls-connect._tcp`)
//! plus optional external `adb` USB wired fallback detection (Desktop only, zero USB driver stack).

use std::net::SocketAddr;
use std::process::Command;
use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};

use crate::AdbError;

pub const MDNS_ADB_TLS_PAIRING: &str = "_adb-tls-pairing._tcp.local.";
pub const MDNS_ADB_TLS_CONNECT: &str = "_adb-tls-connect._tcp.local.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredAdbService {
    pub service_type: String,
    pub instance_name: String,
    pub addrs: Vec<SocketAddr>,
}

/// Snapshot-browse LAN/loopback for Android Wireless Debugging mDNS services within `timeout`.
pub fn discover_adb_services(
    service_type: &str,
    timeout: Duration,
) -> Result<Vec<DiscoveredAdbService>, AdbError> {
    let daemon = ServiceDaemon::new().map_err(|e| AdbError::Mdns(e.to_string()))?;
    let receiver = daemon
        .browse(service_type)
        .map_err(|e| AdbError::Mdns(e.to_string()))?;

    let deadline = std::time::Instant::now() + timeout;
    let mut found = Vec::new();
    while let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) {
        if rem.is_zero() {
            break;
        }
        match receiver.recv_timeout(rem.min(Duration::from_millis(100))) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let port = info.get_port();
                let addrs: Vec<SocketAddr> = info
                    .get_addresses()
                    .iter()
                    .map(|ip| SocketAddr::new(*ip, port))
                    .collect();
                if !addrs.is_empty() {
                    found.push(DiscoveredAdbService {
                        service_type: service_type.to_owned(),
                        instance_name: info.get_fullname().to_owned(),
                        addrs,
                    });
                }
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    let _ = daemon.shutdown();
    Ok(found)
}

/// Optional Desktop USB wired activation fallback using system-installed `adb` binary if present.
/// Returns connected USB device serials; returns empty Vec cleanly if `adb` is not installed.
pub fn detect_external_adb_usb_devices() -> Vec<String> {
    let Ok(output) = Command::new("adb").arg("devices").output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?;
            let state = parts.next()?;
            if state == "device" && !serial.contains(':') {
                Some(serial.to_owned())
            } else {
                None
            }
        })
        .collect()
}
