//! Full end-to-end Android Host `HostServer` UniFFI bridge (`PrismLinkAndroidHostServer`).
//!
//! Wires `prismlink_host_core::HostServer` (mDNS discovery, TLS 1.3 control plane, encrypted UDP
//! low-latency video/audio streaming, 6-digit PIN pairing, operator approvals) directly to:
//! - `AndroidHostVideoFactory` (on-demand `AMediaCodec` + Binder `Surface` zero-copy capture)
//! - `SocketpairAudioBackend` (non-blocking 48 kHz `CAPTURE_AUDIO_OUTPUT` with graceful degradation)
//! - `AndroidInputRouter` (Tier 1 Binder `InputManager(displayId)` / Tier 2 Root `/dev/uinput`
//!   for physical display, strictly preserving `displayId` isolation on independent VirtualDisplay).

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use prismlink_host_android::{
    AndroidEncoderControl, AndroidHostVideoFactory, AndroidInputRouter, AndroidPrivilegeTier,
    AndroidPrivilegedInputSink, AudioFrameDuration, SocketpairAudioBackend,
    SocketpairAudioReceiver,
};
use prismlink_host_core::{
    AdminSettingsPatch, ApprovalDecision, HostAdminHandle, HostConfig, HostServer,
    PersistedHostSettings, RunningHostServer, SessionPermissions, atomic_write_secret,
};
use prismlink_media_common::{DisplayInfo, MouseButton, StreamVideoConfig, VideoCodec};
use prismlink_protocol::proto;

use crate::PrismLinkFfiError;

/// Callback implemented by Android Kotlin (`PrismLinkPeerService`) to start/reconfigure/stop
/// hardware `MediaCodec` + privileged Binder `VirtualDisplay` + `socketpair` audio on demand.
#[uniffi::export(callback_interface)]
pub trait AndroidHostControlCallback: Send + Sync {
    fn on_start_capture(&self, width: u32, height: u32, fps: u32, bitrate_kbps: u32, codec: String);
    fn on_reconfigure_capture(
        &self,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        codec: String,
    );
    fn on_request_sync_frame(&self);
    fn on_set_bitrate(&self, bitrate_kbps: u32);
    fn on_stop_capture(&self);
}

/// Callback implemented by Android Kotlin (`PrismLinkPeerService`) to dispatch remote keyboard,
/// pointer, scroll, and UTF-8 Chinese paste events to `IPrismLinkPrivileged` strictly targeting `display_id`.
#[uniffi::export(callback_interface)]
pub trait AndroidHostInputCallback: Send + Sync {
    fn on_key_event(&self, hid_usage: u16, pressed: bool, display_id: u32);
    fn on_pointer_move(&self, norm_x: f32, norm_y: f32, display_id: u32);
    fn on_pointer_button(&self, button: String, pressed: bool, display_id: u32);
    fn on_scroll(&self, dx: f32, dy: f32, display_id: u32);
    fn on_text_paste(&self, utf8_text: String, display_id: u32);
    fn on_release_all_inputs(&self, display_id: u32);
    fn on_special_action(&self, action: String, display_id: u32);
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidHostServerStatus {
    pub running: bool,
    pub host_id: String,
    pub short_fingerprint: String,
    pub host_name: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub active_session_count: u32,
    pub active_display_id: u32,
    pub audio_degraded: bool,
    pub audio_degraded_reason: Option<String>,
    pub active_pin_valid: bool,
    pub active_pin_consumed: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidHostPinInfo {
    pub pin: String,
    pub expires_unix_secs: u64,
    pub pairing_uri: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidPairingAttempt {
    pub client_id: String,
    pub client_name: String,
    pub peer_addr: String,
    pub requested_at_unix: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidHostPendingApproval {
    pub request_id: String,
    pub client_id: String,
    pub client_name: String,
    pub peer_addr: String,
    pub via: String,
    pub remaining_secs: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidHostAuthorizedClient {
    pub client_id: String,
    pub display_name: String,
    pub skip_approval: bool,
    pub allow_auto_unlock: bool,
}

struct FfiEncoderControlBridge {
    cb: Arc<dyn AndroidHostControlCallback>,
    audio_rx: Arc<SocketpairAudioReceiver>,
    capturing: Arc<AtomicBool>,
}

fn codec_to_wire_str(codec: VideoCodec) -> String {
    match codec {
        VideoCodec::Hevc => "hevc".into(),
        VideoCodec::Av1 => "av1".into(),
        VideoCodec::H264 => "h264".into(),
    }
}

impl AndroidEncoderControl for FfiEncoderControlBridge {
    fn start_encoder(&self, config: &StreamVideoConfig) {
        self.audio_rx.reset_for_new_session();
        self.capturing.store(true, Ordering::Release);
        self.cb.on_start_capture(
            config.width,
            config.height,
            config.fps,
            config.target_bitrate_kbps,
            codec_to_wire_str(config.codec),
        );
    }

    fn request_sync_frame(&self) {
        self.cb.on_request_sync_frame();
    }

    fn set_bitrate_kbps(&self, bitrate_kbps: u32) {
        self.cb.on_set_bitrate(bitrate_kbps);
    }

    fn reconfigure_encoder(&self, config: &StreamVideoConfig) {
        self.cb.on_reconfigure_capture(
            config.width,
            config.height,
            config.fps,
            config.target_bitrate_kbps,
            codec_to_wire_str(config.codec),
        );
    }

    fn stop_encoder(&self) {
        self.capturing.store(false, Ordering::Release);
        self.audio_rx.stop();
        self.cb.on_stop_capture();
    }
}

struct FfiPrivilegedInputSink {
    cb: Arc<dyn AndroidHostInputCallback>,
}

impl AndroidPrivilegedInputSink for FfiPrivilegedInputSink {
    fn inject_key(&self, hid_usage: u16, pressed: bool, display_id: u32) -> Result<(), String> {
        self.cb.on_key_event(hid_usage, pressed, display_id);
        Ok(())
    }

    fn inject_pointer_move(&self, nx: f32, ny: f32, display_id: u32) -> Result<(), String> {
        self.cb.on_pointer_move(nx, ny, display_id);
        Ok(())
    }

    fn inject_pointer_button(
        &self,
        button: MouseButton,
        pressed: bool,
        display_id: u32,
    ) -> Result<(), String> {
        let label = match button {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
            MouseButton::SideBack => "back",
            MouseButton::SideForward => "forward",
        };
        self.cb
            .on_pointer_button(label.to_owned(), pressed, display_id);
        Ok(())
    }

    fn inject_scroll(&self, dx: f32, dy: f32, display_id: u32) -> Result<(), String> {
        self.cb.on_scroll(dx, dy, display_id);
        Ok(())
    }

    fn set_clipboard_and_paste(&self, utf8_text: &str, display_id: u32) -> Result<(), String> {
        self.cb.on_text_paste(utf8_text.to_owned(), display_id);
        Ok(())
    }

    fn release_all_inputs(&self, display_id: u32) -> Result<(), String> {
        self.cb.on_release_all_inputs(display_id);
        Ok(())
    }

    fn inject_special_action(&self, action: &str, display_id: u32) -> Result<bool, String> {
        self.cb.on_special_action(action.to_owned(), display_id);
        Ok(true)
    }
}

/// Complete on-device Android Host server discoverable on LAN (`_prismlink._tcp`) and
/// directly connectable from Desktop / Web / Android PrismLink clients.
#[derive(uniffi::Object)]
pub struct PrismLinkAndroidHostServer {
    rt: tokio::runtime::Runtime,
    running_server: Mutex<Option<RunningHostServer>>,
    admin_handle: HostAdminHandle,
    host_id_str: String,
    short_fingerprint: String,
    host_name: String,
    tcp_port: u16,
    udp_port: u16,
    video_factory: Arc<AndroidHostVideoFactory>,
    audio_rx: Arc<SocketpairAudioReceiver>,
    input_router: Arc<AndroidInputRouter>,
    active_display_id: Arc<AtomicU32>,
    capturing: Arc<AtomicBool>,
    stopped: AtomicBool,
}

#[uniffi::export]
impl PrismLinkAndroidHostServer {
    #[allow(clippy::too_many_arguments)]
    #[uniffi::constructor]
    pub fn start(
        storage_dir: String,
        host_name: String,
        tcp_port: u16,
        udp_port: u16,
        display_width: u32,
        display_height: u32,
        display_fps: u32,
        privilege_tier: String,
        control_cb: Box<dyn AndroidHostControlCallback>,
        input_cb: Box<dyn AndroidHostInputCallback>,
    ) -> Result<Arc<Self>, PrismLinkFfiError> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                reason: format!("failed to build Android host tokio runtime: {e}"),
            })?;

        let safe_w = display_width.clamp(360, 3840) & !1;
        let safe_h = display_height.clamp(360, 3840) & !1;
        let safe_fps = display_fps.clamp(24, 120);
        let clean_name: String = if host_name.trim().is_empty() {
            "PrismLink Android".into()
        } else {
            host_name.trim().chars().take(64).collect()
        };

        let data_dir = PathBuf::from(&storage_dir);
        let _ = std::fs::create_dir_all(&data_dir);
        // Unify Ed25519 identity with `PrismLinkPeerDaemon` (`device_identity.key`) whenever
        // `host_identity.key` does not exist yet so HostServer & PeerDaemon share one NodeId.
        let device_key_path = data_dir.join("device_identity.key");
        let host_key_path = data_dir.join("host_identity.key");
        if device_key_path.is_file()
            && !host_key_path.exists()
            && let Ok(mut seed) = std::fs::read(&device_key_path)
        {
            if seed.len() == 32 {
                let _ = atomic_write_secret(&host_key_path, seed.as_slice());
            }
            for byte in &mut seed {
                unsafe { std::ptr::write_volatile(byte, 0) };
            }
        }

        let settings_path = data_dir.join("host.toml");
        let config = HostConfig {
            host_name: clean_name.clone(),
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            tcp_port,
            udp_port,
            require_pin_always: true,
            data_dir: data_dir.clone(),
            enable_mdns: true,
            enable_webrtc_gateway: false,
            enable_admin_http: false,
            enable_tray: false,
            settings_path: Some(settings_path.clone()),
            admin_session_path: None,
            issue_pin_on_start: false,
            ..HostConfig::default()
        };

        // Enforce Android-safe defaults on `host.toml`:
        // - `require_session_approval = true` (strictly Ask-by-default; never silent unattended)
        // - `skip_approval_for_paired = false` unless explicitly opted in via `set_allow_paired_unattended`
        // - `max_video_streams = 1` (single Android hardware MediaCodec/VirtualDisplay slot)
        // - `file_browser_enabled = false` & app-private `file_save_dir`
        let existing_settings = PersistedHostSettings::load_or_default(&settings_path)
            .ok()
            .flatten();
        let mut android_settings = existing_settings
            .clone()
            .unwrap_or_else(|| PersistedHostSettings::from_host_config(&config));
        android_settings.require_session_approval = true;
        if existing_settings.is_none() {
            android_settings.skip_approval_for_paired = false;
        }
        android_settings.require_pin_always = true;
        android_settings.max_video_streams = 1;
        android_settings.file_browser_enabled = false;
        android_settings.file_save_dir = data_dir.join("received").to_string_lossy().into_owned();
        let _ = android_settings.save_atomic(&settings_path);

        let audio_rx = Arc::new(SocketpairAudioReceiver::new(AudioFrameDuration::Ms10));
        let capturing = Arc::new(AtomicBool::new(false));
        let control_bridge: Arc<dyn AndroidEncoderControl> = Arc::new(FfiEncoderControlBridge {
            cb: Arc::from(control_cb),
            audio_rx: Arc::clone(&audio_rx),
            capturing: Arc::clone(&capturing),
        });

        let displays = vec![DisplayInfo {
            display_id: 0,
            name: format!("{clean_name} Display"),
            width: safe_w,
            height: safe_h,
            refresh_mhz: safe_fps * 1_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        }];
        let video_factory = Arc::new(AndroidHostVideoFactory::new(displays, control_bridge));
        let audio_backend = Arc::new(SocketpairAudioBackend::new(Arc::clone(&audio_rx)));

        let parsed_tier = match privilege_tier.as_str() {
            "tier2_root" | "root" => AndroidPrivilegeTier::Tier2Root,
            "tier1_shizuku" | "shizuku" => AndroidPrivilegeTier::Tier1Shizuku,
            _ => AndroidPrivilegeTier::Tier1ShellAdb,
        };
        let binder_sink: Arc<dyn AndroidPrivilegedInputSink> = Arc::new(FfiPrivilegedInputSink {
            cb: Arc::from(input_cb),
        });
        let input_router = Arc::new(AndroidInputRouter::new(parsed_tier, 0, binder_sink, None));
        input_router.set_display_dimensions(safe_w, safe_h);

        let host_server = HostServer::new_managed(
            config,
            proto::PlatformOs::Android,
            Arc::clone(&video_factory) as Arc<dyn prismlink_host_core::VideoPipelineFactory>,
            Arc::clone(&input_router) as Arc<dyn prismlink_host_core::InputInjector>,
        )
        .map_err(|e| PrismLinkFfiError::ConnectionFailed {
            reason: format!("HostServer init failed: {e}"),
        })?
        .with_audio(audio_backend);

        let running =
            rt.block_on(host_server.start())
                .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                    reason: format!("HostServer start failed: {e}"),
                })?;

        let host_id_str = running.host_id.to_string();
        let short_fingerprint = running.host_id.short_fingerprint();
        let actual_tcp = running.tcp_addr.port();
        let actual_udp = running.udp_addr.port();
        let admin_handle = running.admin_handle();

        Ok(Arc::new(Self {
            rt,
            running_server: Mutex::new(Some(running)),
            admin_handle,
            host_id_str,
            short_fingerprint,
            host_name: clean_name,
            tcp_port: actual_tcp,
            udp_port: actual_udp,
            video_factory,
            audio_rx,
            input_router,
            active_display_id: Arc::new(AtomicU32::new(0)),
            capturing,
            stopped: AtomicBool::new(false),
        }))
    }

    pub fn status(&self) -> AndroidHostServerStatus {
        let running =
            !self.stopped.load(Ordering::Acquire) && self.running_server.lock().unwrap().is_some();
        let active_session_count = self.admin_handle.active_sessions().len() as u32;
        let pin_snap = self.rt.block_on(self.admin_handle.pin_status());
        AndroidHostServerStatus {
            running,
            host_id: self.host_id_str.clone(),
            short_fingerprint: self.short_fingerprint.clone(),
            host_name: self.host_name.clone(),
            tcp_port: self.tcp_port,
            udp_port: self.udp_port,
            active_session_count,
            active_display_id: self.active_display_id.load(Ordering::Acquire),
            audio_degraded: self.audio_rx.is_degraded(),
            audio_degraded_reason: self.audio_rx.degraded_reason(),
            active_pin_valid: pin_snap.active,
            active_pin_consumed: pin_snap.consumed,
        }
    }

    pub fn is_capturing(&self) -> bool {
        self.capturing.load(Ordering::Acquire)
    }

    pub fn issue_pairing_pin(&self) -> Result<AndroidHostPinInfo, PrismLinkFfiError> {
        if self.stopped.load(Ordering::Acquire) || self.running_server.lock().unwrap().is_none() {
            return Err(PrismLinkFfiError::ConnectionFailed {
                reason: "Android HostServer is stopped".into(),
            });
        }
        // Uses `HostAdminHandle::issue_pin()`, which populates real host_name, LAN IPv4 addrs,
        // and actual bound TCP/UDP ports in `prismlink://pair?...`.
        let snap = self.rt.block_on(self.admin_handle.issue_pin());
        Ok(AndroidHostPinInfo {
            pin: snap.pin.unwrap_or_default(),
            expires_unix_secs: snap.expires_unix_secs.unwrap_or(0),
            pairing_uri: snap.qr_payload.unwrap_or_default(),
        })
    }

    /// Update whether already-paired trusted devices may connect without an interactive
    /// approval prompt on the phone (`false` by default = strict `Ask` policy).
    pub fn set_allow_paired_unattended(&self, allow: bool) -> Result<(), PrismLinkFfiError> {
        let patch = AdminSettingsPatch {
            require_session_approval: Some(true),
            skip_approval_for_paired: Some(allow),
            ..AdminSettingsPatch::default()
        };
        self.rt
            .block_on(self.admin_handle.update_settings(patch))
            .map(|_| ())
            .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                reason: format!("failed to update approval policy: {e}"),
            })
    }

    /// Update advertised Android display geometry & input scaling after rotation or display switch.
    pub fn update_display_metrics(&self, width: u32, height: u32, fps: u32) {
        let safe_w = width.clamp(360, 3840) & !1;
        let safe_h = height.clamp(360, 3840) & !1;
        let safe_fps = fps.clamp(24, 120);
        self.input_router.set_display_dimensions(safe_w, safe_h);
        self.video_factory.update_displays(vec![DisplayInfo {
            display_id: 0,
            name: format!("{} Display", self.host_name),
            width: safe_w,
            height: safe_h,
            refresh_mhz: safe_fps * 1_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        }]);
    }

    /// Notify Rust `VideoPipeline` that Android `MediaCodec` or `VirtualDisplay` failed so
    /// `host-core` immediately reports the error instead of spinning in `Idle` (black screen).
    pub fn notify_capture_failed(&self, reason: String) {
        self.capturing.store(false, Ordering::Release);
        self.audio_rx.stop();
        self.video_factory.fail_active_capture(reason);
    }

    pub fn list_pairing_attempts(&self) -> Vec<AndroidPairingAttempt> {
        self.admin_handle
            .pairing_attempts()
            .into_iter()
            .map(|a| AndroidPairingAttempt {
                client_id: a.client_id,
                client_name: a.client_name,
                peer_addr: a.peer_addr,
                requested_at_unix: a.requested_at_unix,
            })
            .collect()
    }

    pub fn list_pending_approvals(&self) -> Vec<AndroidHostPendingApproval> {
        self.admin_handle
            .list_pending_approvals()
            .into_iter()
            .map(|p| AndroidHostPendingApproval {
                request_id: p.request_id,
                client_id: p.client_id,
                client_name: p.client_name,
                peer_addr: p.peer_addr,
                via: p.via,
                remaining_secs: p.remaining_secs,
            })
            .collect()
    }

    pub fn decide_pending_approval_view_only(&self, request_id: String) -> bool {
        self.admin_handle.decide_pending_approval(
            &request_id,
            ApprovalDecision::Accept(SessionPermissions::view_only_preset()),
        )
    }

    pub fn decide_pending_approval(&self, request_id: String, approve: bool) -> bool {
        let decision = if approve {
            ApprovalDecision::Accept(SessionPermissions::default())
        } else {
            ApprovalDecision::Reject("Rejected by Android host operator".into())
        };
        self.admin_handle
            .decide_pending_approval(&request_id, decision)
    }

    pub fn list_authorized_clients(&self) -> Vec<AndroidHostAuthorizedClient> {
        self.admin_handle
            .list_devices()
            .into_iter()
            .map(|c| AndroidHostAuthorizedClient {
                client_id: c.client_id.to_string(),
                display_name: c.client_name,
                skip_approval: c.skip_approval,
                allow_auto_unlock: c.allow_auto_unlock,
            })
            .collect()
    }

    pub fn revoke_authorized_client(&self, client_id: String) -> bool {
        self.admin_handle.revoke_device(&client_id).unwrap_or(false)
    }

    pub fn disconnect_all_sessions(&self) -> u32 {
        self.admin_handle.disconnect_all_sessions() as u32
    }

    pub fn set_active_display_id(&self, display_id: u32) {
        self.active_display_id.store(display_id, Ordering::Release);
        self.input_router.set_active_display_id(display_id);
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
        let Some(ingress) = self.video_factory.latest_ingress() else {
            return false;
        };
        let vc = match codec.to_ascii_lowercase().as_str() {
            "hevc" | "h265" | "video/hevc" => VideoCodec::Hevc,
            "av1" | "video/av01" => VideoCodec::Av1,
            _ => VideoCodec::H264,
        };
        ingress.push_annex_b_packet(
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
        self.video_factory
            .latest_ingress()
            .is_some_and(|ing| ing.take_idr_requested())
    }

    pub fn target_bitrate_kbps(&self) -> u32 {
        self.video_factory
            .latest_ingress()
            .map_or(12_000, |ing| ing.target_bitrate_kbps())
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

    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.audio_rx.stop();
        let maybe_srv = self.running_server.lock().unwrap().take();
        if let Some(srv) = maybe_srv {
            self.rt.block_on(srv.shutdown());
        }
    }
}

impl Drop for PrismLinkAndroidHostServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    struct CountingControlCb {
        starts: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
    }

    impl AndroidHostControlCallback for CountingControlCb {
        fn on_start_capture(&self, _w: u32, _h: u32, _fps: u32, _br: u32, _codec: String) {
            self.starts.fetch_add(1, Ordering::AcqRel);
        }
        fn on_reconfigure_capture(&self, _w: u32, _h: u32, _fps: u32, _br: u32, _codec: String) {}
        fn on_request_sync_frame(&self) {}
        fn on_set_bitrate(&self, _br: u32) {}
        fn on_stop_capture(&self) {
            self.stops.fetch_add(1, Ordering::AcqRel);
        }
    }

    struct CountingInputCb {
        keys: Arc<AtomicUsize>,
    }

    impl AndroidHostInputCallback for CountingInputCb {
        fn on_key_event(&self, _hid: u16, _pressed: bool, _did: u32) {
            self.keys.fetch_add(1, Ordering::AcqRel);
        }
        fn on_pointer_move(&self, _nx: f32, _ny: f32, _did: u32) {}
        fn on_pointer_button(&self, _btn: String, _pressed: bool, _did: u32) {}
        fn on_scroll(&self, _dx: f32, _dy: f32, _did: u32) {}
        fn on_text_paste(&self, _text: String, _did: u32) {}
        fn on_release_all_inputs(&self, _did: u32) {}
        fn on_special_action(&self, _action: String, _did: u32) {}
    }

    #[test]
    fn android_host_server_starts_issues_pin_and_shuts_down_cleanly() {
        let dir =
            std::env::temp_dir().join(format!("prismlink-android-host-srv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let keys = Arc::new(AtomicUsize::new(0));

        let srv = PrismLinkAndroidHostServer::start(
            dir.to_string_lossy().into_owned(),
            "Pixel-Test".into(),
            0,
            0,
            1080,
            2400,
            60,
            "tier1_shell_adb".into(),
            Box::new(CountingControlCb {
                starts: Arc::clone(&starts),
                stops: Arc::clone(&stops),
            }),
            Box::new(CountingInputCb {
                keys: Arc::clone(&keys),
            }),
        )
        .unwrap();

        let st = srv.status();
        assert!(st.running);
        assert!(st.tcp_port > 0);
        assert!(st.udp_port > 0);
        assert_eq!(st.active_session_count, 0);
        // No auto-issued PIN on startup (strictly operator-initiated)
        assert!(!st.active_pin_valid);
        // Strictly idle at zero MediaCodec/capture cost before any client connects
        assert_eq!(starts.load(Ordering::Acquire), 0);
        assert!(!srv.is_capturing());

        // Verify persisted Android-safe defaults in host.toml
        let persisted = PersistedHostSettings::load_or_default(&dir.join("host.toml"))
            .unwrap()
            .unwrap();
        assert!(persisted.require_session_approval);
        assert!(!persisted.skip_approval_for_paired);
        assert!(persisted.require_pin_always);
        assert_eq!(persisted.max_video_streams, 1);
        assert!(!persisted.file_browser_enabled);

        let pin = srv.issue_pairing_pin().unwrap();
        assert_eq!(pin.pin.len(), 6);
        assert!(pin.pairing_uri.starts_with("prismlink://pair?"));
        assert!(pin.pairing_uri.contains("Pixel-Test"));
        assert!(pin.pairing_uri.contains(&format!("udp={}", st.udp_port)));
        assert!(srv.status().active_pin_valid);

        srv.set_active_display_id(4);
        assert_eq!(srv.status().active_display_id, 4);

        srv.stop();
        assert!(!srv.status().running);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
