use crate::ProtocolError;
use crate::proto::{Capabilities, VideoCodecCapability};

/// Intersect client and host capabilities during TLS 1.3 handshake to guarantee smooth
/// graceful downgrade across independently upgraded clients and hosts.
pub fn negotiate_capabilities(
    client: &Capabilities,
    host: &Capabilities,
) -> Result<(u32, Capabilities), ProtocolError> {
    let min_v = client.min_protocol_version.max(host.min_protocol_version);
    let max_v = client.max_protocol_version.min(host.max_protocol_version);
    if min_v > max_v || max_v == 0 {
        return Err(ProtocolError::IncompatibleVersionRange {
            client_min: client.min_protocol_version,
            client_max: client.max_protocol_version,
            host_min: host.min_protocol_version,
            host_max: host.max_protocol_version,
        });
    }

    let mut video_codecs = Vec::new();
    for c_cap in &client.video_codecs {
        if let Some(h_cap) = host.video_codecs.iter().find(|h| h.codec == c_cap.codec) {
            video_codecs.push(VideoCodecCapability {
                codec: c_cap.codec,
                max_width: c_cap.max_width.min(h_cap.max_width),
                max_height: c_cap.max_height.min(h_cap.max_height),
                max_fps: c_cap.max_fps.min(h_cap.max_fps),
                supports_yuv444: c_cap.supports_yuv444 && h_cap.supports_yuv444,
                supports_hdr10: c_cap.supports_hdr10 && h_cap.supports_hdr10,
                hardware_accelerated: c_cap.hardware_accelerated && h_cap.hardware_accelerated,
                supports_sw_yuv444: c_cap.supports_sw_yuv444 && h_cap.supports_sw_yuv444,
            });
        }
    }
    if video_codecs.is_empty() {
        return Err(ProtocolError::NoCommonVideoCodec);
    }

    let audio_layouts = client
        .audio_layouts
        .iter()
        .copied()
        .filter(|layout| host.audio_layouts.contains(layout))
        .collect();

    let effective = Capabilities {
        min_protocol_version: min_v,
        max_protocol_version: max_v,
        video_codecs,
        audio_layouts,
        supports_voice_uplink_opus: client.supports_voice_uplink_opus
            && host.supports_voice_uplink_opus,
        supports_aec3: client.supports_aec3 && host.supports_aec3,
        supports_asr_text_inject: client.supports_asr_text_inject && host.supports_asr_text_inject,
        supports_relative_mouse: client.supports_relative_mouse && host.supports_relative_mouse,
        max_gamepads: client.max_gamepads.min(host.max_gamepads),
        supports_gamepad_haptics: client.supports_gamepad_haptics && host.supports_gamepad_haptics,
        supports_gamepad_gyro: client.supports_gamepad_gyro && host.supports_gamepad_gyro,
        supports_clipboard_lazy_fetch: client.supports_clipboard_lazy_fetch
            && host.supports_clipboard_lazy_fetch,
        clipboard_max_chunk_bytes: client
            .clipboard_max_chunk_bytes
            .min(host.clipboard_max_chunk_bytes),
        supports_virtual_display: client.supports_virtual_display && host.supports_virtual_display,
        supports_webrtc_str0m: client.supports_webrtc_str0m && host.supports_webrtc_str0m,
        supports_virtual_camera: client.supports_virtual_camera && host.supports_virtual_camera,
        supports_file_transfer: client.supports_file_transfer && host.supports_file_transfer,
        max_file_transfer_mb: match (client.max_file_transfer_mb, host.max_file_transfer_mb) {
            (0, h) => h,
            (c, 0) => c,
            (c, h) => c.min(h),
        },
        supports_remote_power: client.supports_remote_power && host.supports_remote_power,
        supports_host_speaker_mute: client.supports_host_speaker_mute
            && host.supports_host_speaker_mute,
        supports_multi_stream: client.supports_multi_stream && host.supports_multi_stream,
        supports_file_browser: client.supports_file_browser && host.supports_file_browser,
        supports_privacy_mode: client.supports_privacy_mode && host.supports_privacy_mode,
        supports_unattended_password: client.supports_unattended_password
            && host.supports_unattended_password,
        supports_chat: client.supports_chat && host.supports_chat,
        supports_whiteboard: client.supports_whiteboard && host.supports_whiteboard,
        supports_session_resume: client.supports_session_resume && host.supports_session_resume,
        supports_relay_roaming: client.supports_relay_roaming && host.supports_relay_roaming,
        supports_high_res_scroll: client.supports_high_res_scroll && host.supports_high_res_scroll,
        supports_constant_fps: client.supports_constant_fps && host.supports_constant_fps,
        supports_graceful_disconnect: client.supports_graceful_disconnect
            && host.supports_graceful_disconnect,
        supports_control_handoff: client.supports_control_handoff && host.supports_control_handoff,
        supports_cursor_capture_state: client.supports_cursor_capture_state
            && host.supports_cursor_capture_state,
    };

    Ok((max_v, effective))
}
