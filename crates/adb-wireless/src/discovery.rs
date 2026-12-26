//! mDNS discovery for Android Wireless Debugging (`_adb-tls-pairing._tcp` & `_adb-tls-connect._tcp`)
//! plus optional external `adb` USB wired fallback detection (Desktop only, zero USB driver stack).

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::process::Command;
use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};

use crate::AdbError;

pub const MDNS_ADB_TLS_PAIRING: &str = "_adb-tls-pairing._tcp.local.";
pub const MDNS_ADB_TLS_CONNECT: &str = "_adb-tls-connect._tcp.local.";

/// Return `true` only for loopback or private/RFC1918/CGNAT/ULA LAN addresses.
/// Rejects unspecified, multicast, broadcast, link-local (including `169.254.169.254` metadata),
/// and public Internet IPs to prevent mDNS SSRF tricks.
pub fn is_safe_adb_target_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return allow_loopback;
            }
            if v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_link_local()
                || v4.is_documentation()
            {
                return false;
            }
            let octets = v4.octets();
            let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
            v4.is_private() || is_cgnat
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_safe_adb_target_ip(IpAddr::V4(mapped), allow_loopback);
            }
            if v6.is_loopback() {
                return allow_loopback;
            }
            if v6.is_unspecified() || v6.is_multicast() {
                return false;
            }
            let first = v6.segments()[0];
            // Allow Unique Local Addresses (`fc00::/7`); reject link-local (`fe80::/10`) and global unicast.
            (first & 0xfe00) == 0xfc00
        }
    }
}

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
    discover_adb_services_filtered(service_type, timeout, true)
}

fn merge_discovered_service(
    services: &mut BTreeMap<String, DiscoveredAdbService>,
    service_type: &str,
    instance_name: String,
    addrs: Vec<SocketAddr>,
) {
    if addrs.is_empty() {
        return;
    }
    let entry = services
        .entry(instance_name.clone())
        .or_insert_with(|| DiscoveredAdbService {
            service_type: service_type.to_owned(),
            instance_name,
            addrs: Vec::new(),
        });
    for addr in addrs {
        if !entry.addrs.contains(&addr) {
            entry.addrs.push(addr);
        }
    }
}

/// Snapshot-browse for Android Wireless Debugging mDNS services with explicit loopback filtering
/// (`allow_loopback = false` on Desktop prevents LAN mDNS responders from spoofing `127.0.0.1`).
pub fn discover_adb_services_filtered(
    service_type: &str,
    timeout: Duration,
    allow_loopback: bool,
) -> Result<Vec<DiscoveredAdbService>, AdbError> {
    let daemon = ServiceDaemon::new().map_err(|e| AdbError::Mdns(e.to_string()))?;
    let receiver = daemon
        .browse(service_type)
        .map_err(|e| AdbError::Mdns(e.to_string()))?;

    let deadline = std::time::Instant::now() + timeout;
    let mut found: BTreeMap<String, DiscoveredAdbService> = BTreeMap::new();
    while let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) {
        if rem.is_zero() {
            break;
        }
        match receiver.recv_timeout(rem.min(Duration::from_millis(100))) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let port = info.get_port();
                if port == 0 {
                    continue;
                }
                let addrs: Vec<SocketAddr> = info
                    .get_addresses()
                    .iter()
                    .copied()
                    .filter(|ip| is_safe_adb_target_ip(*ip, allow_loopback))
                    .map(|ip| SocketAddr::new(ip, port))
                    .collect();
                merge_discovered_service(
                    &mut found,
                    service_type,
                    info.get_fullname().to_owned(),
                    addrs,
                );
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    let _ = daemon.shutdown();
    Ok(found.into_values().collect())
}

/// Browse both `_adb-tls-pairing._tcp` and `_adb-tls-connect._tcp` simultaneously on a single
/// `ServiceDaemon`, halving discovery wall-clock time and deduplicating per instance name.
pub fn discover_adb_both_filtered(
    timeout: Duration,
    allow_loopback: bool,
) -> Result<(Vec<DiscoveredAdbService>, Vec<DiscoveredAdbService>), AdbError> {
    let daemon = ServiceDaemon::new().map_err(|e| AdbError::Mdns(e.to_string()))?;
    let pairing_rx = daemon
        .browse(MDNS_ADB_TLS_PAIRING)
        .map_err(|e| AdbError::Mdns(e.to_string()))?;
    let connect_rx = daemon
        .browse(MDNS_ADB_TLS_CONNECT)
        .map_err(|e| AdbError::Mdns(e.to_string()))?;

    let deadline = std::time::Instant::now() + timeout;
    let mut pairing: BTreeMap<String, DiscoveredAdbService> = BTreeMap::new();
    let mut connect: BTreeMap<String, DiscoveredAdbService> = BTreeMap::new();

    while let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) {
        if rem.is_zero() {
            break;
        }
        let slice = rem.min(Duration::from_millis(40));
        if let Ok(ServiceEvent::ServiceResolved(info)) = pairing_rx.recv_timeout(slice) {
            let port = info.get_port();
            if port != 0 {
                let addrs: Vec<SocketAddr> = info
                    .get_addresses()
                    .iter()
                    .copied()
                    .filter(|ip| is_safe_adb_target_ip(*ip, allow_loopback))
                    .map(|ip| SocketAddr::new(ip, port))
                    .collect();
                merge_discovered_service(
                    &mut pairing,
                    MDNS_ADB_TLS_PAIRING,
                    info.get_fullname().to_owned(),
                    addrs,
                );
            }
        }
        while let Ok(ev) = connect_rx.try_recv() {
            if let ServiceEvent::ServiceResolved(info) = ev {
                let port = info.get_port();
                if port != 0 {
                    let addrs: Vec<SocketAddr> = info
                        .get_addresses()
                        .iter()
                        .copied()
                        .filter(|ip| is_safe_adb_target_ip(*ip, allow_loopback))
                        .map(|ip| SocketAddr::new(ip, port))
                        .collect();
                    merge_discovered_service(
                        &mut connect,
                        MDNS_ADB_TLS_CONNECT,
                        info.get_fullname().to_owned(),
                        addrs,
                    );
                }
            }
        }
        while let Ok(ev) = pairing_rx.try_recv() {
            if let ServiceEvent::ServiceResolved(info) = ev {
                let port = info.get_port();
                if port != 0 {
                    let addrs: Vec<SocketAddr> = info
                        .get_addresses()
                        .iter()
                        .copied()
                        .filter(|ip| is_safe_adb_target_ip(*ip, allow_loopback))
                        .map(|ip| SocketAddr::new(ip, port))
                        .collect();
                    merge_discovered_service(
                        &mut pairing,
                        MDNS_ADB_TLS_PAIRING,
                        info.get_fullname().to_owned(),
                        addrs,
                    );
                }
            }
        }
    }
    let _ = daemon.shutdown();
    Ok((
        pairing.into_values().collect(),
        connect.into_values().collect(),
    ))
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
