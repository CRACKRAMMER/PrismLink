pub mod abr;
pub mod aec3;
pub mod asr;
pub mod audio;
pub mod clipboard;
pub mod clipboard_v2;
pub mod file_transfer;
pub mod input;
pub mod opus;
pub mod video;

pub use abr::{AbrController, AbrDecision, NetworkTelemetry};
pub use aec3::{
    AEC_FRAME_SAMPLES_48K, AdaptiveVoiceAec, AudioDspConfig, FallbackNlmsAecProcessor,
    NoiseSuppressionLevel, VoiceActivityDetector, apply_soft_clip_gain, compute_rms_dbfs,
    downmix_interleaved_to_mono, soft_limit_sample,
};
pub use asr::{
    LocalAsrEngine, SubprocessLocalAsrEngine, VoiceSegmenter, parse_safe_argv_template,
    resample_48k_to_16k_mono,
};
pub use audio::{
    AudioCaptureConfig, AudioChannelLayout, AudioPcmFrame, EncodedAudioPacket, VirtualMicConfig,
    remix_interleaved_f32,
};
pub use clipboard::{
    ClipboardFormatMeta, ClipboardOfferMeta, ClipboardSyncEngine, LocalClipboardDecision,
    sha256_bytes,
};
pub use clipboard_v2::{
    CLIPBOARD_DEFAULT_LRU_MAX_BYTES, CLIPBOARD_HISTORY_MAX_ITEMS, CLIPBOARD_INLINE_TEXT_MAX_BYTES,
    CLIPBOARD_THUMBNAIL_MAX_BYTES, CLIPBOARD_THUMBNAIL_MAX_EDGE, ClipboardHistoryItem,
    ClipboardImageLruCache, ClipboardItemKind, ClipboardOsMetadata, ClipboardV2History,
    LocalClipboardV2Ingest, NormalizedClipboardImage, RemoteClipboardApplyAction,
    blake3_hash_bytes, decide_remote_clipboard_action, is_sensitive_clipboard_metadata,
    is_sensitive_prismlink_payload, normalize_clipboard_image, serde_bytes_b64, validate_blob_id,
    validate_clipboard_png_bytes, validate_clipboard_thumbnail,
};
pub use file_transfer::{
    FILE_TRANSFER_CHUNK_BYTES, FileRatePacer, IncomingFileReceiver, allocate_non_clobbering_path,
    sanitize_relative_dir, sanitize_transfer_filename, sha256_file,
};
pub use input::{
    GamepadHapticsEvent, GamepadKind, GamepadState, HighFreqInputRecord, MouseButton,
    decode_high_freq_batch, encode_high_freq_batch, encode_high_freq_batch_into,
};
pub use opus::{
    AudioJitterDecoder, OpusAudioDecoder, OpusAudioEncoder, decode_audio_datagram,
    decode_haptics_datagram, encode_audio_datagram, encode_haptics_datagram,
};
pub use video::{
    CAMERA_UPLINK_HDR_LEN, CAMERA_UPLINK_MAX_CHUNK_PAYLOAD, CAMERA_WIRE_CODEC_H264,
    CAMERA_WIRE_CODEC_RAW_I420, CameraFrameI420, CameraUplinkReassembler, ChromaSubsampling,
    ColorSpace, DisplayInfo, EncodedPacket, EncoderCapability, ForcedEncoder,
    ReassembledCameraFrame, ScenePreset, StreamVideoConfig, SwEncoderPreset, SwEncoderTuning,
    SwRateControl, VideoCodec, encode_camera_uplink_chunks, generate_synthetic_camera_i420,
};

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use prismlink_protocol::LinkProfile;

    use super::*;

    #[test]
    fn clipboard_anti_loop_and_lazy_fetch_roundtrip() {
        let mut host_clip = ClipboardSyncEngine::new();
        let mut client_clip = ClipboardSyncEngine::new();
        let t0 = Instant::now();

        let payload = vec![0x42u8; 100_000]; // 100 KB image
        let digest = sha256_bytes(&payload);
        let formats = vec![ClipboardFormatMeta {
            mime_type: "image/png".into(),
            byte_len: payload.len() as u64,
        }];

        // Step 1: User copies on Host -> emits lightweight offer (zero payload transferred!)
        let offer = match host_clip.on_local_change(t0, digest, formats.clone()) {
            LocalClipboardDecision::BroadcastOffer(o) => o,
            other => panic!("expected BroadcastOffer, got {other:?}"),
        };
        // Duplicate OS notification with identical hash is suppressed
        assert_eq!(
            host_clip.on_local_change(t0 + Duration::from_millis(50), digest, formats.clone()),
            LocalClipboardDecision::SuppressedAntiLoop
        );

        // Step 2: Client receives remote offer -> arms SHA-256 + 500ms lock
        assert!(client_clip.on_remote_offer(t0 + Duration::from_millis(10), offer.clone()));

        // Client OS clipboard listener fires immediately after registering remote offer -> MUST suppress!
        assert_eq!(
            client_clip.on_local_change(t0 + Duration::from_millis(20), digest, formats.clone()),
            LocalClipboardDecision::SuppressedAntiLoop
        );
        // Even after 600ms, same unmodified remote content hash still suppressed (prevents Wayland re-offer loops)
        assert_eq!(
            client_clip.on_local_change(t0 + Duration::from_millis(600), digest, formats),
            LocalClipboardDecision::SuppressedAntiLoop
        );

        // Step 3: User actually pastes on Client -> explicitly register fetch request (R2-H6)
        // First prove unsolicited chunks for the active remote offer are rejected before requesting!
        assert!(
            client_clip
                .ingest_lazy_chunk(
                    offer.offer_id,
                    "image/png",
                    0,
                    payload.len() as u64,
                    &payload[..1024],
                    false,
                )
                .is_err(),
            "unsolicited chunks must be rejected even when offer_id matches active_remote_offer"
        );
        client_clip.register_fetch_request(offer.offer_id, "image/png");
        // Empty non-final chunks must also be rejected so TTL cannot be refreshed forever
        assert!(
            client_clip
                .ingest_lazy_chunk(
                    offer.offer_id,
                    "image/png",
                    0,
                    payload.len() as u64,
                    &[],
                    false
                )
                .is_err()
        );
        let chunks = host_clip.slice_for_lazy_send(&payload);
        assert_eq!(chunks.len(), 4); // 32K + 32K + 32K + 4K
        let mut assembled = None;
        for (offset, chunk_bytes, is_last) in chunks {
            assembled = client_clip
                .ingest_lazy_chunk(
                    offer.offer_id,
                    "image/png",
                    offset,
                    payload.len() as u64,
                    &chunk_bytes,
                    is_last,
                )
                .unwrap();
        }
        assert_eq!(assembled.unwrap().as_ref(), payload.as_slice());

        // Step 4: User copies brand-new text on Client -> breaks remote hash lock and broadcasts!
        let new_text = b"hello from client";
        let new_hash = sha256_bytes(new_text);
        let client_offer = client_clip.on_local_change(
            t0 + Duration::from_millis(700),
            new_hash,
            vec![ClipboardFormatMeta {
                mime_type: "text/plain;charset=utf-8".into(),
                byte_len: new_text.len() as u64,
            }],
        );
        assert!(matches!(
            client_offer,
            LocalClipboardDecision::BroadcastOffer(_)
        ));
    }

    #[test]
    fn high_freq_input_compact_batch_roundtrip() {
        let records = vec![
            HighFreqInputRecord::RelativeMouse { dx: -14, dy: 9 },
            HighFreqInputRecord::MouseScroll { dx: 0, dy: -120 },
            HighFreqInputRecord::GamepadAnalog {
                slot: 0,
                lx: 12000,
                ly: -8000,
                rx: 0,
                ry: 32000,
                lt: 100,
                rt: 65535,
            },
            HighFreqInputRecord::GamepadImu {
                slot: 0,
                gyro: [10, -20, 30],
                accel: [0, 0, 1000],
            },
        ];
        let encoded = encode_high_freq_batch(42, 999_123, &records).unwrap();
        // 8B inner header + 5 + 5 + 14 + 14 = 46 bytes total!
        assert_eq!(encoded.len(), 46);
        let (hdr, decoded) = decode_high_freq_batch(&encoded).unwrap();
        assert_eq!(hdr.input_seq, 42);
        assert_eq!(hdr.client_ts_us, 999_123);
        assert_eq!(decoded, records);
    }

    #[test]
    fn abr_respects_link_profile_bounds() {
        let derp = LinkProfile::tailscale_derp(Some("tok".into()));
        let mut abr = AbrController::new(derp.clone());

        let decision = abr.on_telemetry(NetworkTelemetry {
            rtt_us: 65_000,
            jitter_us: 12_000,
            packet_loss_permille: 60,
            unrecovered_frames: 1,
        });
        assert!(decision.request_idr);
        assert!(decision.target_bitrate_kbps >= derp.min_bitrate_kbps);
        assert!(decision.target_bitrate_kbps <= derp.max_bitrate_kbps);
        assert!(decision.fec_ratio_permille >= derp.base_fec_ratio_permille);
        assert!(decision.fec_ratio_permille <= derp.max_fec_ratio_permille);

        // Verify initial bitrate seed & RTT-gradient congestion backoff without packet loss.
        let lan = LinkProfile::lan_direct();
        let mut abr_rtt = AbrController::new_with_initial_bitrate(lan, 40_000);
        assert_eq!(abr_rtt.current_bitrate_kbps(), 40_000);
        let d0 = abr_rtt.on_telemetry(NetworkTelemetry {
            rtt_us: 2_000,
            jitter_us: 200,
            packet_loss_permille: 0,
            unrecovered_frames: 0,
        });
        assert_eq!(d0.target_bitrate_kbps, 40_000);
        // Two consecutive RTT spikes (+25 ms above baseline) must trigger 10% delay-based backoff.
        let _ = abr_rtt.on_telemetry(NetworkTelemetry {
            rtt_us: 28_000,
            jitter_us: 1_000,
            packet_loss_permille: 0,
            unrecovered_frames: 0,
        });
        let d2 = abr_rtt.on_telemetry(NetworkTelemetry {
            rtt_us: 30_000,
            jitter_us: 1_000,
            packet_loss_permille: 0,
            unrecovered_frames: 0,
        });
        assert_eq!(d2.target_bitrate_kbps, 36_000);
    }

    #[test]
    fn clipboard_rejects_unsolicited_offer_and_enforces_max_bytes() {
        let mut clip = ClipboardSyncEngine::new();
        clip.set_max_item_bytes(64 * 1024);

        // Unsolicited offer_id must be rejected immediately (M-3).
        assert!(
            clip.ingest_lazy_chunk(999, "text/plain", 0, 100, &[0u8; 100], true)
                .is_err()
        );

        // Registered offer exceeding max_item_bytes must be rejected.
        clip.register_fetch_request(7, "image/png");
        assert!(
            clip.ingest_lazy_chunk(7, "image/png", 0, 128 * 1024, &[0u8; 1024], false)
                .is_err()
        );

        // Concurrent multi-MIME lazy fetches for the same offer_id must NOT collide!
        clip.register_fetch_request(8, "text/html");
        clip.register_fetch_request(8, "text/plain");
        assert!(
            clip.ingest_lazy_chunk(8, "text/html", 0, 10, b"<b>hi", false)
                .unwrap()
                .is_none()
        );
        let plain = clip
            .ingest_lazy_chunk(8, "text/plain", 0, 2, b"hi", true)
            .unwrap()
            .expect("text/plain must complete independently");
        assert_eq!(plain.as_ref(), b"hi");
        let html = clip
            .ingest_lazy_chunk(8, "text/html", 5, 10, b"</b>!", true)
            .unwrap()
            .expect("text/html must complete independently after text/plain finishes");
        assert_eq!(html.as_ref(), b"<b>hi</b>!");
    }

    #[test]
    fn opus_multistream_2_0_5_1_7_1_and_inband_fec_jitter_recovery() {
        for (layout, kbps, frame_ms) in [
            (AudioChannelLayout::Stereo20, 192, 5u16),
            (AudioChannelLayout::Surround51, 384, 10u16),
            (AudioChannelLayout::Surround71, 512, 10u16),
        ] {
            let ch = usize::from(layout.channels());
            let spc = 48 * usize::from(frame_ms);
            let mut enc = OpusAudioEncoder::for_layout(layout, kbps, 10).unwrap();
            let mut jitter = AudioJitterDecoder::new(layout, frame_ms).unwrap();

            // Generate 6 frames of 440Hz sine across all channels
            let mut packets = Vec::new();
            for i in 0u16..6 {
                let mut pcm = vec![0.0f32; spc * ch];
                for s in 0..spc {
                    let t = (usize::from(i) * spc + s) as f32 / 48_000.0;
                    let val = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.4;
                    for c in 0..ch {
                        pcm[s * ch + c] = val;
                    }
                }
                let opus_payload = enc.encode_f32(&pcm).unwrap();
                assert!(!opus_payload.is_empty());
                let pkt = EncodedAudioPacket {
                    seq: i + 1,
                    timestamp_48k: u32::from(i) * spc as u32,
                    dtx_silence: false,
                    opus_payload,
                };
                let wire = encode_audio_datagram(prismlink_protocol::ChannelId::AudioDown, &pkt);
                let (chan, decoded_pkt) = decode_audio_datagram(&wire).unwrap();
                assert_eq!(chan, prismlink_protocol::ChannelId::AudioDown);
                assert_eq!(decoded_pkt, pkt);
                packets.push(decoded_pkt);
            }

            // Deliver seq 1, 2, DROP seq 3, deliver seq 4, 5, 6 -> triggers Opus In-Band FEC recovery!
            let mut total_frames = 0;
            for pkt in packets {
                if pkt.seq == 3 {
                    continue;
                }
                let frames = jitter.push_and_decode(pkt);
                for f in &frames {
                    assert_eq!(f.channels, layout.channels());
                    assert_eq!(f.samples.len(), spc * ch);
                }
                total_frames += frames.len();
            }
            assert_eq!(total_frames, 6);
            assert_eq!(jitter.packets_fec_recovered, 1);
            assert_eq!(jitter.packets_decoded, 5);
        }

        // Haptics 12B compact datagram roundtrip
        let hap = GamepadHapticsEvent {
            slot: 2,
            low_freq_motor: 40_000,
            high_freq_motor: 12_345,
            left_trigger_motor: 8_000,
            right_trigger_motor: 65_535,
        };
        let wire = encode_haptics_datagram(99, &hap);
        assert_eq!(wire.len(), 12);
        let (seq, dec) = decode_haptics_datagram(&wire).unwrap();
        assert_eq!(seq, 99);
        assert_eq!(dec, hap);
    }
}
