//! UniFFI bridge for Android Host Tier 1 (Wireless ADB / Shizuku) & Tier 2 (Root) operations:
//! - Built-in pure-Rust Wireless ADB discovery, SPAKE25519+TLS pairing, and `app_process` activation.
//! - Zero-copy `AMediaCodec` Annex-B packet ingress & non-blocking `socketpair` 48 kHz PCM audio bridge.
//! - Deterministic input routing (`display_id > 0` ALWAYS Binder `InputManager(displayId)`).

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use prismlink_adb_wireless::{
    AdbRsaKeypair, MDNS_ADB_TLS_CONNECT, MDNS_ADB_TLS_PAIRING, build_privileged_daemon_launch_cmd,
    discover_adb_services, pair_wireless_adb, run_wireless_adb_shell,
};
use prismlink_host_android::{
    AndroidEncodedVideoIngress, AndroidPrivilegeTier, AndroidSurfaceVideoPipeline,
    AudioFrameDuration, InputRouteTarget, NoopAndroidEncoderControl, SocketpairAudioReceiver,
    select_android_input_route,
};
use prismlink_media_common::{
    ChromaSubsampling, ColorSpace, DisplayInfo, StreamVideoConfig, VideoCodec,
};

use crate::PrismLinkFfiError;

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidAdbServiceRecord {
    pub service_type: String,
    pub instance_name: String,
    pub addrs: Vec<String>,
    pub is_pairing: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidAdbPairingOutcome {
    pub peer_device_guid: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidHostAudioStats {
    pub received_frames: u64,
    pub dropped_old_frames: u64,
    pub degraded: bool,
    pub degraded_reason: Option<String>,
}

fn adb_key_path(storage_dir: &str) -> PathBuf {
    PathBuf::from(storage_dir).join("adb_identity_rsa.pem")
}

fn parse_host_port(host: &str, port: u16) -> Result<SocketAddr, PrismLinkFfiError> {
    if port == 0 {
        return Err(PrismLinkFfiError::InvalidAddress {
            reason: "ADB port must be between 1 and 65535".into(),
        });
    }
    let trimmed = host.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let ip: IpAddr = unbracketed
        .parse()
        .map_err(|e| PrismLinkFfiError::InvalidAddress {
            reason: format!("invalid ADB host '{host}': {e}"),
        })?;
    if !prismlink_adb_wireless::is_safe_adb_target_ip(ip, true) {
        return Err(PrismLinkFfiError::InvalidAddress {
            reason: format!("refused unsafe ADB target IP '{ip}'"),
        });
    }
    Ok(SocketAddr::new(ip, port))
}

/// Discover local/LAN Android Wireless Debugging services (`_adb-tls-pairing._tcp` & `_adb-tls-connect._tcp`).
#[uniffi::export]
pub fn adb_discover_wireless_services(
    timeout_ms: u64,
) -> Result<Vec<AndroidAdbServiceRecord>, PrismLinkFfiError> {
    let dur = Duration::from_millis(timeout_ms.clamp(250, 10_000));
    let mut records = Vec::new();
    for (svc_type, is_pairing) in [(MDNS_ADB_TLS_PAIRING, true), (MDNS_ADB_TLS_CONNECT, false)] {
        let found = discover_adb_services(svc_type, dur).map_err(|e| {
            PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            }
        })?;
        for svc in found {
            records.push(AndroidAdbServiceRecord {
                service_type: svc.service_type,
                instance_name: svc.instance_name,
                addrs: svc.addrs.into_iter().map(|a| a.to_string()).collect(),
                is_pairing,
            });
        }
    }
    Ok(records)
}

/// Pair with Android Wireless Debugging using pure-Rust TLS 1.3 EKM (`"adb-label\0"`) +
/// BoringSSL-compatible `spake25519` + persistent RSA-2048 identity.
#[uniffi::export]
pub fn adb_pair_wireless_device(
    storage_dir: String,
    host: String,
    port: u16,
    pairing_code: String,
    key_label: String,
) -> Result<AndroidAdbPairingOutcome, PrismLinkFfiError> {
    let addr = parse_host_port(&host, port)?;
    let kp = AdbRsaKeypair::load_or_create(&adb_key_path(&storage_dir)).map_err(|e| {
        PrismLinkFfiError::ConnectionFailed {
            reason: e.to_string(),
        }
    })?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| PrismLinkFfiError::ConnectionFailed {
            reason: e.to_string(),
        })?;
    let label = if key_label.trim().is_empty() {
        "prismlink@android"
    } else {
        key_label.trim()
    };
    let outcome = rt
        .block_on(pair_wireless_adb(addr, pairing_code.trim(), &kp, label))
        .map_err(|e| PrismLinkFfiError::ConnectionFailed {
            reason: e.to_string(),
        })?;
    Ok(AndroidAdbPairingOutcome {
        peer_device_guid: outcome.peer_device_guid,
    })
}

/// Connect to `_adb-tls-connect._tcp` and launch the thin `privileged-daemon` via `app_process`
/// using strictly validated, shell-injection-safe arguments.
#[uniffi::export]
pub fn adb_activate_privileged_daemon(
    storage_dir: String,
    host: String,
    port: u16,
    apk_path: String,
    package_name: String,
    binder_token: String,
) -> Result<String, PrismLinkFfiError> {
    let addr = parse_host_port(&host, port)?;
    let cmd = build_privileged_daemon_launch_cmd(&apk_path, &package_name, &binder_token).map_err(
        |e| PrismLinkFfiError::InvalidAddress {
            reason: e.to_string(),
        },
    )?;
    let kp = AdbRsaKeypair::load_or_create(&adb_key_path(&storage_dir)).map_err(|e| {
        PrismLinkFfiError::ConnectionFailed {
            reason: e.to_string(),
        }
    })?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| PrismLinkFfiError::ConnectionFailed {
            reason: e.to_string(),
        })?;
    rt.block_on(run_wireless_adb_shell(addr, &kp, &cmd))
        .map_err(|e| PrismLinkFfiError::ConnectionFailed {
            reason: e.to_string(),
        })
}

/// Determine deterministic input injection route for an Android Host session:
/// - `display_id > 0` (independent VirtualDisplay) ALWAYS returns `"binder_input_manager"`.
/// - `display_id == 0` with `tier == "tier2_root"` and `root_uinput_available == true`
///   returns `"root_uinput_physical"`.
#[uniffi::export]
pub fn android_host_resolve_input_route(
    tier: String,
    display_id: u32,
    root_uinput_available: bool,
) -> String {
    let parsed = match tier.as_str() {
        "tier2_root" => AndroidPrivilegeTier::Tier2Root,
        "tier1_shizuku" => AndroidPrivilegeTier::Tier1Shizuku,
        _ => AndroidPrivilegeTier::Tier1ShellAdb,
    };
    match select_android_input_route(parsed, display_id, root_uinput_available) {
        InputRouteTarget::RootUinputPhysical => "root_uinput_physical".to_owned(),
        InputRouteTarget::BinderInputManager { .. } => "binder_input_manager".to_owned(),
    }
}

/// Android Host zero-copy `AMediaCodec` video ingress + non-blocking `socketpair` PCM audio bridge.
#[derive(uniffi::Object)]
pub struct AndroidHostMediaBridge {
    ingress: AndroidEncodedVideoIngress,
    _pipeline: Mutex<Option<AndroidSurfaceVideoPipeline>>,
    audio_rx: Arc<SocketpairAudioReceiver>,
}

#[uniffi::export]
impl AndroidHostMediaBridge {
    #[uniffi::constructor]
    pub fn new(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        audio_frame_ms: u16,
    ) -> Arc<Self> {
        let cfg = StreamVideoConfig {
            display_id: 0,
            width: width.max(320),
            height: height.max(240),
            fps: fps.clamp(15, 120),
            codec: VideoCodec::H264,
            chroma: ChromaSubsampling::Yuv420,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: bitrate_kbps.clamp(1_000, 150_000),
            intra_refresh: false,
            static_frame_downclock: true,
            constant_fps: false,
        };
        let disp = DisplayInfo {
            display_id: 0,
            name: "Android Host Display".into(),
            width: cfg.width,
            height: cfg.height,
            refresh_mhz: cfg.fps * 1_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        };
        let (pipeline, ingress) = AndroidSurfaceVideoPipeline::new_pair(
            cfg,
            vec![disp],
            Arc::new(NoopAndroidEncoderControl),
        );
        let duration = if audio_frame_ms >= 20 {
            AudioFrameDuration::Ms20
        } else {
            AudioFrameDuration::Ms10
        };
        Arc::new(Self {
            ingress,
            _pipeline: Mutex::new(Some(pipeline)),
            audio_rx: Arc::new(SocketpairAudioReceiver::new(duration)),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_encoded_annex_b_frame(
        &self,
        stream_id: u8,
        frame_id: u32,
        capture_ts_us: u64,
        is_idr: bool,
        has_codec_config: bool,
        codec: String,
        payload: Vec<u8>,
    ) -> bool {
        let vc = match codec.to_ascii_lowercase().as_str() {
            "hevc" | "h265" | "video/hevc" => VideoCodec::Hevc,
            "av1" | "video/av01" => VideoCodec::Av1,
            _ => VideoCodec::H264,
        };
        self.ingress.push_annex_b_packet(
            stream_id,
            frame_id,
            capture_ts_us,
            is_idr,
            has_codec_config,
            vc,
            payload,
        )
    }

    pub fn take_idr_requested(&self) -> bool {
        self.ingress.take_idr_requested()
    }

    pub fn target_bitrate_kbps(&self) -> u32 {
        self.ingress.target_bitrate_kbps()
    }

    pub fn push_pcm_f32_le_frame(
        &self,
        raw_le_bytes: Vec<u8>,
        timestamp_48k: u32,
    ) -> Result<(), PrismLinkFfiError> {
        self.audio_rx
            .push_pcm_f32_le(&raw_le_bytes, timestamp_48k)
            .map_err(|reason| PrismLinkFfiError::ConnectionFailed { reason })
    }

    pub fn mark_audio_degraded(&self, reason: String) {
        self.audio_rx.mark_degraded(reason);
    }

    pub fn audio_stats(&self) -> AndroidHostAudioStats {
        AndroidHostAudioStats {
            received_frames: self.audio_rx.received_frames(),
            dropped_old_frames: self.audio_rx.dropped_old_frames(),
            degraded: self.audio_rx.is_degraded(),
            degraded_reason: self.audio_rx.degraded_reason(),
        }
    }

    pub fn stop(&self) {
        self.audio_rx.stop();
        let _ = self._pipeline.lock().unwrap().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_android_host_bridge_and_route_selection() {
        assert_eq!(
            android_host_resolve_input_route("tier2_root".into(), 0, true),
            "root_uinput_physical"
        );
        // Independent VirtualDisplay ALWAYS uses Binder InputManager even under Root!
        assert_eq!(
            android_host_resolve_input_route("tier2_root".into(), 7, true),
            "binder_input_manager"
        );
        assert_eq!(
            android_host_resolve_input_route("tier1_shizuku".into(), 0, false),
            "binder_input_manager"
        );

        let bridge = AndroidHostMediaBridge::new(1080, 2400, 60, 12_000, 10);
        assert!(bridge.push_encoded_annex_b_frame(
            0,
            1,
            1_000,
            true,
            true,
            "h264".into(),
            vec![0, 0, 0, 1, 0x65],
        ));
        let pcm = vec![0u8; 480 * 2 * 4];
        bridge.push_pcm_f32_le_frame(pcm, 0).unwrap();
        bridge.mark_audio_degraded("simulated AudioRecord error".into());
        let stats = bridge.audio_stats();
        assert_eq!(stats.received_frames, 1);
        assert!(stats.degraded);
        bridge.stop();
    }
}
