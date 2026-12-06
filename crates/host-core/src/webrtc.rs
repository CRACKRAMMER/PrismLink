use prismlink_media_common::EncodedPacket;

/// Built-in sans-I/O `str0m` WebRTC gateway hook.
///
/// The WebRTC gateway subscribes to the exact same hardware-encoded `EncodedPacket` stream
/// emitted by the platform `VideoPipeline`, avoiding duplicate GPU capture or encoding when a
/// native client is streaming, while also supporting standalone on-demand capture when only
/// browser clients are connected.
pub trait WebRtcGatewayHook: Send + Sync {
    fn is_enabled(&self) -> bool;
    fn publish_encoded_video(&self, packet: &EncodedPacket);
    fn publish_encoded_audio(&self, _opus_payload: &[u8], _timestamp_48k: u32) {}
    fn set_native_stream_active(&self, _active: bool) {}
    fn take_idr_request(&self) -> bool {
        false
    }
    fn broadcast_chat_json(&self, _json: &str) {}
    fn broadcast_annotation_json(&self, _json: &str) {}
}

#[derive(Debug, Default)]
pub struct DisabledWebRtcGateway;

impl WebRtcGatewayHook for DisabledWebRtcGateway {
    fn is_enabled(&self) -> bool {
        false
    }

    fn publish_encoded_video(&self, _packet: &EncodedPacket) {}
}
