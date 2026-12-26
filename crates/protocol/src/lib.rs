pub mod channel;
pub mod crypto;
pub mod discrete_input;
pub mod error;
pub mod fec;
pub mod identity;
pub mod link;
pub mod negotiation;
pub mod packet;
pub mod pair_uri;
pub mod pake;

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/prismlink.v2.rs"));
}

pub use channel::{
    ALPN_BULK_V2, ALPN_CONTROL_V2, CONTROL_FRAME_MAX_POST_AUTH, CONTROL_FRAME_MAX_PRE_AUTH,
    ChannelId, PLUGIN_BUS_FRAME_MAX_BYTES, TcpMuxFrame,
};
pub use crypto::{
    REKEY_PACKET_THRESHOLD, ReplayWindow, SessionRole, TLS_EKM_CONTEXT, TLS_EKM_LABEL, TLS_EKM_LEN,
    UdpCipherSession, UdpRxCipher, UdpSessionSecrets, UdpTxCipher,
};
pub use discrete_input::{
    DiscreteEventKind, DiscreteInputReceiver, DiscreteInputSender, SequencedDiscreteEvent,
};
pub use error::ProtocolError;
pub use fec::{
    MAX_DATA_SHARDS_PER_BLOCK, ReassembledVideoFrame, StatefulFecEncoder, VideoFecShard,
    VideoFrameFecDecoder, VideoFrameFecEncoder, compute_parity_shards,
};
pub use identity::{DeviceId, IdentityKeypair, NodeId, prefers_outbound_over_inbound};
pub use link::{LinkProfile, LinkProfileKind};
pub use negotiation::negotiate_capabilities;
pub use packet::{
    AEAD_TAG_LEN, AUDIO_INNER_HEADER_LEN, AudioInnerHeader, COMMON_UDP_OVERHEAD,
    DISCRETE_INPUT_INNER_HEADER_LEN, DiscreteInputInnerHeader, HAPTICS_INNER_HEADER_LEN,
    HIGH_FREQ_INPUT_INNER_HEADER_LEN, HapticsInnerHeader, HighFreqInputInnerHeader,
    OUTER_HEADER_LEN, OuterHeader, PROBE_DISCOVERY_MAX_REPLY_LEN, PROBE_DISCOVERY_REQUEST_LEN,
    PROTOCOL_VERSION, ProbeHostInfo, ProbePacket, UdpPacketType, VIDEO_INNER_HEADER_LEN,
    VIDEO_TOTAL_OVERHEAD, VideoInnerHeader, audio_flags, outer_flags, video_flags,
};
pub use pair_uri::{
    MAX_PAIR_URI_ADDRS, PairUriPayload, encode_node_id_b64url, parse_compact_or_full_node_id,
};
pub use pake::{
    PRISMLINK_PAKE_EKM_CONTEXT, PRISMLINK_PAKE_EKM_LABEL, PRISMLINK_PAKE_EKM_LEN, PakeRole,
    PakeServerChallenge, PrismPakeSession,
};

#[cfg(test)]
mod tests {
    use prost::Message;

    use super::*;
    use crate::proto::{AudioChannelLayout, Capabilities, VideoCodec, VideoCodecCapability};

    fn test_ekm() -> [u8; TLS_EKM_LEN] {
        let mut ekm = [0u8; TLS_EKM_LEN];
        for (i, b) in ekm.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37).wrapping_add(11);
        }
        ekm
    }

    #[test]
    fn link_profile_alignment_and_mtu_invariants() {
        let lan = LinkProfile::lan_direct();
        assert_eq!(lan.max_udp_payload_bytes, 1420);
        assert_eq!(lan.video_shard_bytes, 1344);
        assert_eq!(lan.video_shard_bytes % 64, 0);
        assert_eq!(lan.video_shard_bytes + VIDEO_TOTAL_OVERHEAD, 1404);
        assert!(lan.is_valid());

        let ts_p2p = LinkProfile::tailscale_p2p();
        assert_eq!(ts_p2p.max_udp_payload_bytes, 1180);
        assert_eq!(ts_p2p.video_shard_bytes, 1120);
        assert_eq!(ts_p2p.video_shard_bytes % 32, 0);
        assert_eq!(ts_p2p.video_shard_bytes + VIDEO_TOTAL_OVERHEAD, 1180);
        assert!(ts_p2p.is_valid());

        let derp = LinkProfile::tailscale_derp(Some("hkg".into()));
        assert_eq!(derp.max_udp_payload_bytes, 1150);
        assert_eq!(derp.video_shard_bytes, 1088);
        assert_eq!(derp.video_shard_bytes % 64, 0);
        assert_eq!(derp.video_shard_bytes + VIDEO_TOTAL_OVERHEAD, 1148);
        assert!(derp.is_valid());
    }

    #[test]
    fn outer_and_lightweight_inner_headers_roundtrip() {
        assert_eq!(COMMON_UDP_OVERHEAD, 36);
        assert_eq!(VIDEO_TOTAL_OVERHEAD, 60);

        let outer = OuterHeader::new(
            UdpPacketType::EncryptedData,
            outer_flags::IS_KEYFRAME | outer_flags::PATH_MIGRATION,
            0x0123_4567_89ab_cdef,
            42,
        );
        let enc = outer.encode();
        assert_eq!(enc.len(), 20);
        assert_eq!(OuterHeader::decode(&enc).unwrap(), outer);

        let audio = AudioInnerHeader {
            channel_id: ChannelId::AudioDown,
            flags: audio_flags::FEC_GROUP_END,
            seq: 1024,
            timestamp_48k: 960_000,
        };
        let audio_enc = audio.encode();
        assert_eq!(audio_enc.len(), 8);
        assert_eq!(AudioInnerHeader::decode(&audio_enc).unwrap(), audio);

        let hf = HighFreqInputInnerHeader {
            channel_id: ChannelId::HighFreqInput,
            record_count: 4,
            input_seq: 99,
            client_ts_us: 123_456_789,
        };
        let hf_enc = hf.encode();
        assert_eq!(hf_enc.len(), 8);
        assert_eq!(HighFreqInputInnerHeader::decode(&hf_enc).unwrap(), hf);

        let haptics = HapticsInnerHeader {
            channel_id: ChannelId::HapticsDown,
            slot: 1,
            seq: 77,
        };
        let hap_enc = haptics.encode();
        assert_eq!(hap_enc.len(), 4);
        assert_eq!(HapticsInnerHeader::decode(&hap_enc).unwrap(), haptics);
    }

    #[test]
    fn ekm_aes128gcm_aad_replay_and_mtu_ceiling() {
        let secrets = UdpSessionSecrets::from_ekm(&test_ekm()).unwrap();
        // Verify directional nonce domain separation
        assert_ne!(secrets.c2s_key, secrets.s2c_key);
        assert_eq!(secrets.c2s_nonce_salt[0] & 0x80, 0);
        assert_eq!(secrets.s2c_nonce_salt[0] & 0x80, 0x80);

        let ts_profile = LinkProfile::tailscale_p2p();
        let mut client = UdpCipherSession::new(SessionRole::Client, &secrets, &ts_profile);
        let mut host = UdpCipherSession::new(SessionRole::Host, &secrets, &ts_profile);

        // Enforce 1180B ceiling strictly: max inner plaintext = 1180 - 36 = 1144B
        let too_large = vec![0xAB; 1145];
        let err = client
            .seal_packet(UdpPacketType::EncryptedData, 0, &too_large)
            .unwrap_err();
        assert!(matches!(
            err,
            ProtocolError::MtuCeilingExceeded {
                actual: 1181,
                max: 1180
            }
        ));

        // Exact ceiling passes (1144 + 36 = 1180B)
        let exact = vec![0x5A; 1144];
        let (seq1, pkt1) = client
            .seal_packet(UdpPacketType::EncryptedData, 0, &exact)
            .unwrap();
        assert_eq!(pkt1.len(), 1180);
        let (_, pkt2) = client
            .seal_packet(
                UdpPacketType::EncryptedData,
                outer_flags::PATH_MIGRATION,
                b"hello-2",
            )
            .unwrap();
        let (_, pkt3) = client
            .seal_packet(UdpPacketType::EncryptedData, 0, b"hello-3")
            .unwrap();

        // Tampering with cleartext outer header (AAD) must fail decryption AND NOT advance replay window!
        let mut tampered = pkt3.to_vec();
        tampered[2] ^= 0x01; // flip flag bit in AAD
        assert!(matches!(
            host.open_packet(&tampered),
            Err(ProtocolError::CryptoFailed)
        ));

        // Out-of-order valid decryption succeeds (pkt3 then pkt1 then pkt2)
        let (h3, p3) = host.open_packet(&pkt3).unwrap();
        assert_eq!(h3.packet_seq, 3);
        assert_eq!(p3, b"hello-3");

        let (h1, p1) = host.open_packet(&pkt1).unwrap();
        assert_eq!(h1.packet_seq, seq1);
        assert_eq!(p1, exact);

        let (h2, p2) = host.open_packet(&pkt2).unwrap();
        assert_eq!(
            h2.flags & outer_flags::PATH_MIGRATION,
            outer_flags::PATH_MIGRATION
        );
        assert_eq!(p2, b"hello-2");

        // Replay detection must reject pkt1 & pkt3
        assert!(matches!(
            host.open_packet(&pkt1),
            Err(ProtocolError::ReplayDetected { seq: 1 })
        ));
        assert!(matches!(
            host.open_packet(&pkt3),
            Err(ProtocolError::ReplayDetected { seq: 3 })
        ));

        // Reverse direction (Host -> Client) uses independent s2c key & salt
        let (_, reply) = host
            .seal_packet(UdpPacketType::EncryptedData, 0, b"host-video-shard")
            .unwrap();
        let (_, dec_reply) = client.open_packet(&reply).unwrap();
        assert_eq!(dec_reply, b"host-video-shard");

        // Packet older than 1024-bit sliding window must be rejected
        for _ in 0..(ReplayWindow::WINDOW_SIZE + 10) {
            let (_, p) = client
                .seal_packet(UdpPacketType::EncryptedData, 0, b"advance")
                .unwrap();
            let _ = host.open_packet(&p).unwrap();
        }
        assert!(matches!(
            host.open_packet(&pkt2),
            Err(ProtocolError::PacketTooOld { .. })
        ));
    }

    #[test]
    fn replay_window_1024_no_slot_aliasing_across_block_16() {
        let mut win = ReplayWindow::new();
        // Commit seq 1..=63 (block 0)
        for seq in 1..=63u64 {
            win.check(seq).unwrap();
            win.commit(seq).unwrap();
        }
        // Advance directly to seq 1024 (block 16): diff from seq 1..63 is 961..1023 < 1024
        win.check(1024).unwrap();
        win.commit(1024).unwrap();

        // Every previously received packet in block 0 MUST still be rejected as ReplayDetected (R2-C1)
        for seq in 1..=63u64 {
            assert!(
                matches!(win.check(seq), Err(ProtocolError::ReplayDetected { seq: s }) if s == seq),
                "seq {seq} must remain marked received after committing 1024"
            );
        }
        // Unseen packet seq 64 (diff = 960 < 1024) must still be accepted cleanly
        win.check(64).unwrap();
        win.commit(64).unwrap();
        assert!(matches!(
            win.check(64),
            Err(ProtocolError::ReplayDetected { seq: 64 })
        ));
        // Future unseen packet seq 1088 (block 17) must not collide with block 1 (seq 64)
        win.check(1088).unwrap();
        win.commit(1088).unwrap();
        assert!(matches!(
            win.check(64),
            Err(ProtocolError::PacketTooOld {
                seq: 64,
                highest: 1088
            })
        ));
    }

    #[test]
    fn all_three_profiles_enforce_shard_and_mtu_oversize_rejection() {
        let secrets = UdpSessionSecrets::from_ekm(&test_ekm()).unwrap();
        let cases = [
            (LinkProfile::lan_direct(), 1344usize, 1420usize),
            (LinkProfile::tailscale_p2p(), 1120usize, 1180usize),
            (
                LinkProfile::tailscale_derp(Some("hkg".into())),
                1088usize,
                1150usize,
            ),
        ];

        for (profile, expected_shard, expected_max_udp) in cases {
            assert_eq!(profile.video_shard_bytes, expected_shard);
            assert_eq!(profile.max_udp_payload_bytes, expected_max_udp);

            let mut cipher = UdpCipherSession::new(SessionRole::Host, &secrets, &profile);

            // 1. Valid video shard (24B VideoInnerHeader + expected_shard) must fit within max_udp_payload_bytes
            let valid_video_inner = vec![0xAA; VIDEO_INNER_HEADER_LEN + expected_shard];
            let (_, wire) = cipher
                .seal_packet(UdpPacketType::EncryptedData, 0, &valid_video_inner)
                .unwrap();
            assert_eq!(wire.len(), VIDEO_TOTAL_OVERHEAD + expected_shard);
            assert!(wire.len() <= expected_max_udp);

            // 2. Oversized inner payload exceeding max_udp_payload_bytes - COMMON_UDP_OVERHEAD (36B) MUST fail
            let max_inner = expected_max_udp - COMMON_UDP_OVERHEAD;
            let oversized = vec![0xBB; max_inner + 1];
            let err = cipher
                .seal_packet(UdpPacketType::EncryptedData, 0, &oversized)
                .unwrap_err();
            assert!(matches!(
                err,
                ProtocolError::MtuCeilingExceeded { actual, max }
                    if actual == expected_max_udp + 1 && max == expected_max_udp
            ));

            // 3. Cross-profile oversize video shard (e.g., 1344B LAN shard into P2P/DERP) MUST fail
            if expected_shard < LinkProfile::LAN_VIDEO_SHARD_BYTES {
                let lan_video_inner =
                    vec![0xCC; VIDEO_INNER_HEADER_LEN + LinkProfile::LAN_VIDEO_SHARD_BYTES];
                assert!(matches!(
                    cipher.seal_packet(UdpPacketType::EncryptedData, 0, &lan_video_inner),
                    Err(ProtocolError::MtuCeilingExceeded { .. })
                ));
            }

            // 4. Corrupted profile whose shard exceeds ceiling is rejected by VideoFrameFecEncoder
            let mut bad_profile = profile.clone();
            bad_profile.video_shard_bytes = expected_max_udp;
            assert!(
                VideoFrameFecEncoder::encode_frame(
                    1,
                    1000,
                    0,
                    true,
                    false,
                    b"bad-profile",
                    &bad_profile,
                    50,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn fec_then_encrypt_4k_idr_multi_block_loss_recovery() {
        let secrets = UdpSessionSecrets::from_ekm(&test_ekm()).unwrap();
        let profile = LinkProfile::tailscale_p2p(); // 1180B ceiling, 1120B aligned shards
        let mut host_cipher = UdpCipherSession::new(SessionRole::Host, &secrets, &profile);
        let mut client_cipher = UdpCipherSession::new(SessionRole::Client, &secrets, &profile);

        // Simulate a 220 KB 4K IDR frame (spans 5 FEC sub-blocks on 1120B shards)
        let original_frame: Vec<u8> = (0..220_317)
            .map(|i| ((i * 131 + 17) & 0xFF) as u8)
            .collect();

        // Step 1: Plaintext RS-FEC sharding (15% parity)
        let shards = VideoFrameFecEncoder::encode_frame(
            100,
            1_234_567,
            0,
            true,
            true,
            &original_frame,
            &profile,
            150,
        )
        .unwrap();
        assert!(shards.len() > 200);

        // Step 2: Independent per-shard AES-128-GCM encryption (strictly <= 1180B)
        let mut encrypted_datagrams = Vec::with_capacity(shards.len());
        for shard in &shards {
            let inner = shard.encode_inner_plaintext();
            let mut flags = outer_flags::IS_KEYFRAME;
            if (shard.header.media_flags & video_flags::IS_PARITY) != 0 {
                flags |= outer_flags::IS_FEC_PARITY;
            }
            let (_, wire) = host_cipher
                .seal_packet(UdpPacketType::EncryptedData, flags, &inner)
                .unwrap();
            assert!(wire.len() <= LinkProfile::TAILSCALE_P2P_MAX_UDP_PAYLOAD);
            assert_eq!(wire.len(), 1180);
            encrypted_datagrams.push((
                shard.header.fec_block_idx,
                shard.header.shard_idx,
                shard.header.data_shards,
                wire,
            ));
        }

        // Step 3: Reorder packets out-of-order in 8-packet bursts (within 64-bit replay window),
        // drop first/middle/last data shard per sub-block, AND inject forged ciphertext & AAD tampering!
        for chunk in encrypted_datagrams.chunks_mut(8) {
            chunk.reverse();
        }

        let mut decoder = VideoFrameFecDecoder::new(4);
        let mut completed = None;

        for (block_idx, shard_idx, k, wire) in encrypted_datagrams {
            // Drop 3 data shards per sub-block (first shard 0, middle shard 5, AND last data shard k-1)
            if shard_idx == 0 || shard_idx == 5 || shard_idx == k - 1 {
                continue;
            }
            // Inject forged ciphertext & tampered 20B outer header AAD before processing block 0 shard 1
            if block_idx == 0 && shard_idx == 1 {
                let mut forged = wire.to_vec();
                forged[30] ^= 0xFF;
                assert!(matches!(
                    client_cipher.open_packet(&forged),
                    Err(ProtocolError::CryptoFailed)
                ));
                let mut aad_tampered = wire.to_vec();
                aad_tampered[18] ^= 0x01; // spoof higher packet_seq (+256) in AAD: must fail GCM AND NOT advance replay window!
                assert!(matches!(
                    client_cipher.open_packet(&aad_tampered),
                    Err(ProtocolError::CryptoFailed)
                ));
            }

            let (_outer, plaintext) = client_cipher.open_packet(&wire).unwrap();
            let verified_shard = VideoFecShard::decode_inner_plaintext(&plaintext).unwrap();
            if let Some(frame) = decoder.ingest_verified_shard(verified_shard).unwrap() {
                completed = Some(frame);
                break;
            }
        }

        let frame = completed.expect("4K IDR frame must fully recover out-of-order via RS-FEC");
        assert_eq!(frame.frame_id, 100);
        assert!(frame.is_idr);
        assert!(frame.has_codec_config);
        assert!(frame.fec_recovered_shards > 0);
        assert_eq!(frame.payload, original_frame);
    }

    #[test]
    fn discrete_input_0rtt_piggyback_and_sack_recovery() {
        let mut sender = DiscreteInputSender::new();
        let mut receiver = DiscreteInputReceiver::new();

        // Send 3 events: drop packet 1, deliver packet 2 (must heal event 1 in 0-RTT via piggyback!)
        let _dropped_p1 = sender.push_and_build_packet(
            DiscreteEventKind::Key {
                hid_usage: 0x04,
                pressed: true,
            },
            0,
            0,
        );
        let p2 = sender.push_and_build_packet(
            DiscreteEventKind::Key {
                hid_usage: 0x1A,
                pressed: true,
            },
            0,
            0,
        );

        let (delivered, _) = receiver.receive_packet(&p2).unwrap();
        assert_eq!(delivered.len(), 2);
        assert_eq!(delivered[0].seq, 1);
        assert_eq!(delivered[1].seq, 2);
        assert_eq!(receiver.ack_state(), (2, 0));

        // Duplicate delivery of p2 must emit 0 events
        let (dup, _) = receiver.receive_packet(&p2).unwrap();
        assert!(dup.is_empty());

        // Apply ACK on sender -> unacked empties
        assert!(sender.on_peer_ack(2, 0, 0, 0).is_none());
        assert_eq!(sender.unacked_len(), 0);

        // Burst drop of 5 packets: drop packets 3..=6, deliver packet 7 (only piggybacks 4,5,6,7 -> seq 3 missing!)
        let _d3 = sender.push_and_build_packet(
            DiscreteEventKind::MouseButton {
                button: 1,
                pressed: true,
            },
            0,
            0,
        );
        let _d4 = sender.push_and_build_packet(
            DiscreteEventKind::MouseButton {
                button: 1,
                pressed: false,
            },
            0,
            0,
        );
        let _d5 = sender.push_and_build_packet(
            DiscreteEventKind::Key {
                hid_usage: 0x2C,
                pressed: true,
            },
            0,
            0,
        );
        let _d6 = sender.push_and_build_packet(
            DiscreteEventKind::Key {
                hid_usage: 0x2C,
                pressed: false,
            },
            0,
            0,
        );
        let p7 = sender.push_and_build_packet(
            DiscreteEventKind::Key {
                hid_usage: 0x29,
                pressed: true,
            },
            0,
            0,
        );

        let (del_burst, _) = receiver.receive_packet(&p7).unwrap();
        assert_eq!(
            del_burst.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![4, 5, 6, 7]
        );
        let (ack_seq, ack_bitmap) = receiver.ack_state();
        assert_eq!(ack_seq, 2); // seq 3 still missing!
        assert_ne!(ack_bitmap, 0);

        // Sender processes SACK -> retires 4..=7, retransmits ONLY seq 3!
        let retransmit = sender
            .on_peer_ack(ack_seq, ack_bitmap, 0, 0)
            .expect("must retransmit missing seq 3");
        assert_eq!(sender.unacked_len(), 1);
        let (healed, _) = receiver.receive_packet(&retransmit).unwrap();
        assert_eq!(healed.len(), 1);
        assert_eq!(healed[0].seq, 3);
        assert_eq!(receiver.ack_state(), (7, 0));
    }

    #[test]
    fn protobuf_roundtrip_and_capability_negotiation() {
        let client_caps = Capabilities {
            min_protocol_version: 1,
            max_protocol_version: 2,
            video_codecs: vec![
                VideoCodecCapability {
                    codec: VideoCodec::Av1 as i32,
                    max_width: 3840,
                    max_height: 2160,
                    max_fps: 120,
                    supports_yuv444: true,
                    supports_hdr10: true,
                    hardware_accelerated: true,
                    supports_sw_yuv444: false,
                },
                VideoCodecCapability {
                    codec: VideoCodec::Hevc as i32,
                    max_width: 3840,
                    max_height: 2160,
                    max_fps: 144,
                    supports_yuv444: true,
                    supports_hdr10: true,
                    hardware_accelerated: true,
                    supports_sw_yuv444: true,
                },
            ],
            audio_layouts: vec![
                AudioChannelLayout::Stereo20 as i32,
                AudioChannelLayout::Surround51 as i32,
            ],
            supports_voice_uplink_opus: true,
            supports_aec3: true,
            supports_asr_text_inject: true,
            supports_relative_mouse: true,
            max_gamepads: 4,
            supports_gamepad_haptics: true,
            supports_gamepad_gyro: true,
            supports_clipboard_lazy_fetch: true,
            clipboard_max_chunk_bytes: 65_536,
            supports_virtual_display: true,
            supports_webrtc_str0m: false,
            supports_virtual_camera: true,
            supports_file_transfer: true,
            max_file_transfer_mb: 2048,
            supports_remote_power: true,
            supports_host_speaker_mute: true,
            supports_multi_stream: true,
            supports_file_browser: true,
            supports_privacy_mode: true,
            supports_unattended_password: true,
            supports_chat: true,
            supports_whiteboard: true,
            supports_session_resume: true,
            supports_relay_roaming: true,
            supports_high_res_scroll: true,
            supports_constant_fps: true,
            supports_graceful_disconnect: true,
            supports_control_handoff: true,
            supports_cursor_capture_state: true,
        };

        // Older/macOS host: no AV1, no gamepad, smaller clipboard chunk, legacy scroll/VFR
        let host_caps = Capabilities {
            min_protocol_version: 1,
            max_protocol_version: 1,
            video_codecs: vec![VideoCodecCapability {
                codec: VideoCodec::Hevc as i32,
                max_width: 2560,
                max_height: 1440,
                max_fps: 120,
                supports_yuv444: false,
                supports_hdr10: true,
                hardware_accelerated: true,
                supports_sw_yuv444: true,
            }],
            audio_layouts: vec![AudioChannelLayout::Stereo20 as i32],
            supports_voice_uplink_opus: true,
            supports_aec3: true,
            supports_asr_text_inject: true,
            supports_relative_mouse: true,
            max_gamepads: 0,
            supports_gamepad_haptics: false,
            supports_gamepad_gyro: false,
            supports_clipboard_lazy_fetch: true,
            clipboard_max_chunk_bytes: 32_768,
            supports_virtual_display: false,
            supports_webrtc_str0m: true,
            supports_virtual_camera: true,
            supports_file_transfer: true,
            max_file_transfer_mb: 1024,
            supports_remote_power: true,
            supports_host_speaker_mute: false,
            supports_multi_stream: true,
            supports_file_browser: true,
            supports_privacy_mode: false,
            supports_unattended_password: true,
            supports_chat: true,
            supports_whiteboard: false,
            supports_session_resume: true,
            supports_relay_roaming: false,
            supports_high_res_scroll: false,
            supports_constant_fps: true,
            supports_graceful_disconnect: false,
            supports_control_handoff: false,
            supports_cursor_capture_state: false,
        };

        // Protobuf encode/decode round-trip
        let raw = client_caps.encode_to_vec();
        let decoded = Capabilities::decode(raw.as_slice()).unwrap();
        assert_eq!(decoded, client_caps);

        let (version, eff) = negotiate_capabilities(&client_caps, &host_caps).unwrap();
        assert_eq!(version, 1);
        assert_eq!(eff.video_codecs.len(), 1);
        assert_eq!(eff.video_codecs[0].codec, VideoCodec::Hevc as i32);
        assert_eq!(eff.video_codecs[0].max_width, 2560);
        assert!(!eff.video_codecs[0].supports_yuv444);
        assert!(eff.video_codecs[0].supports_sw_yuv444);
        assert!(eff.video_codecs[0].supports_hdr10);
        assert_eq!(eff.max_gamepads, 0);
        assert_eq!(eff.clipboard_max_chunk_bytes, 32_768);
        assert!(eff.supports_virtual_camera);
        assert!(eff.supports_file_transfer);
        assert_eq!(eff.max_file_transfer_mb, 1024);
        assert!(eff.supports_remote_power);
        assert!(!eff.supports_host_speaker_mute);
        assert_eq!(ChannelId::FileTransfer.tcp_priority(), 3);
        assert!(ChannelId::FileTransfer.is_reliable_tcp());
        assert!(!ChannelId::CameraUplink.is_reliable_tcp());
    }

    #[test]
    fn identity_node_id_and_pkcs8_der() {
        let kp = IdentityKeypair::generate();
        let id = kp.node_id();
        let parsed: NodeId = id.to_string().parse().unwrap();
        assert_eq!(parsed, id);

        let der = kp.to_pkcs8_der();
        assert_eq!(der.len(), 48);
        assert_eq!(&der[16..], &kp.seed_bytes());
    }

    #[test]
    fn key_epoch_rekey_rotates_seamlessly_with_reordered_packets_and_1024_replay_window() {
        let secrets = UdpSessionSecrets::from_ekm(&test_ekm()).unwrap();
        let profile = LinkProfile::lan_direct();
        // Low threshold (8 packets) to exercise multi-epoch transitions & grace-window reordering.
        let (mut c_tx, _c_rx) =
            UdpCipherSession::new_with_rekey_threshold(SessionRole::Client, &secrets, &profile, 8)
                .split();
        let (_h_tx, mut h_rx) =
            UdpCipherSession::new_with_rekey_threshold(SessionRole::Host, &secrets, &profile, 8)
                .split();

        let mut packets = Vec::new();
        for i in 0..25u32 {
            let payload = format!("pkt-{i}");
            let (seq, wire) = c_tx
                .seal_packet(UdpPacketType::EncryptedData, 0, payload.as_bytes())
                .unwrap();
            packets.push((seq, wire, payload));
        }
        assert_eq!(c_tx.epoch_index(), 3);

        // Deliver epoch 0 packets 0..7 except hold pkt 6 for cross-epoch reorder test.
        for &(seq, ref wire, ref expected) in &packets[..6] {
            let (h, pt) = h_rx.open_packet(wire).unwrap();
            assert_eq!(h.packet_seq, seq);
            assert_eq!(pt, expected.as_bytes());
        }
        // Hold packets[6] (epoch 0) and packets[7] (epoch 0); deliver packets[8] (epoch 1) FIRST!
        let (h8, pt8) = h_rx.open_packet(&packets[8].1).unwrap();
        assert_eq!(h8.flags & outer_flags::KEY_EPOCH, outer_flags::KEY_EPOCH);
        assert_eq!(pt8, b"pkt-8");
        assert_eq!(h_rx.epoch_index(), 1);

        // Now deliver delayed epoch-0 packets[6] and [7] inside grace window — must succeed!
        let (h6, pt6) = h_rx.open_packet(&packets[6].1).unwrap();
        assert_eq!(h6.packet_seq, packets[6].0);
        assert_eq!(pt6, b"pkt-6");
        let (h7, pt7) = h_rx.open_packet(&packets[7].1).unwrap();
        assert_eq!(h7.packet_seq, packets[7].0);
        assert_eq!(pt7, b"pkt-7");

        // Spoofed flipped KEY_EPOCH bit must fail AEAD auth and NOT rotate epoch.
        let mut spoofed = packets[9].1.to_vec();
        spoofed[3] ^= outer_flags::KEY_EPOCH as u8;
        assert!(matches!(
            h_rx.open_packet(&spoofed),
            Err(ProtocolError::CryptoFailed)
        ));
        assert_eq!(h_rx.epoch_index(), 1);

        // Deliver remaining packets across epoch 1 -> 2 -> 3.
        for &(seq, ref wire, ref expected) in &packets[9..] {
            let (h, pt) = h_rx.open_packet(wire).unwrap();
            assert_eq!(h.packet_seq, seq);
            assert_eq!(pt, expected.as_bytes());
        }
        assert_eq!(h_rx.epoch_index(), 3);

        // Verify 1024-packet replay window accepts 500-packet reorder cleanly.
        let (mut tx2, _) = UdpCipherSession::new(SessionRole::Client, &secrets, &profile).split();
        let (_, mut rx2) = UdpCipherSession::new(SessionRole::Host, &secrets, &profile).split();
        let mut burst = Vec::new();
        for i in 0..600u32 {
            let (_, wire) = tx2
                .seal_packet(UdpPacketType::EncryptedData, 0, &i.to_be_bytes())
                .unwrap();
            burst.push(wire);
        }
        let _ = rx2.open_packet(&burst[599]).unwrap();
        let (_, late) = rx2.open_packet(&burst[99]).unwrap(); // 500 packets behind highest
        assert_eq!(late, 99u32.to_be_bytes());
    }

    #[test]
    fn fec_corrupted_length_prefix_and_stateful_reuse() {
        let profile = LinkProfile::lan_direct();
        let mut enc = StatefulFecEncoder::new();
        let mut dec = VideoFrameFecDecoder::new(4);

        // Encode two frames reusing StatefulFecEncoder workspace and decode with loss recovery.
        for frame_id in 1..=2u32 {
            let payload = vec![(frame_id as u8).wrapping_mul(31); 48_000];
            let shards = enc
                .encode_frame_vec(
                    frame_id,
                    u64::from(frame_id) * 8333,
                    0,
                    true,
                    false,
                    &payload,
                    &profile,
                    150,
                )
                .unwrap();
            let mut completed = None;
            for (idx, shard) in shards.into_iter().enumerate() {
                if idx == 1 {
                    continue; // simulate loss
                }
                if let Some(frame) = dec.ingest_verified_shard(shard).unwrap() {
                    completed = Some(frame);
                }
            }
            let frame = completed.expect("frame should recover via RS-FEC");
            assert_eq!(frame.payload, payload);
            assert!(frame.fec_recovered_shards >= 1);
        }

        // Crafted u32::MAX length prefix must return clean FecError (never overflow/panic, M-5).
        let mut bad_payload = vec![0u8; profile.video_shard_bytes];
        bad_payload[0..4].copy_from_slice(&u32::MAX.to_be_bytes());
        let bad_shard = VideoFecShard {
            header: VideoInnerHeader {
                channel_id: ChannelId::VideoDown,
                media_flags: video_flags::IS_IDR | video_flags::FRAME_END,
                stream_id: 0,
                fec_block_idx: 0,
                frame_id: 99,
                timestamp_us: 99_000,
                fec_block_count: 1,
                shard_idx: 0,
                data_shards: 1,
                parity_shards: 0,
                payload_len: profile.video_shard_bytes as u16,
                reserved: 0,
            },
            payload: bad_payload,
        };
        assert!(matches!(
            dec.ingest_verified_shard(bad_shard),
            Err(ProtocolError::FecError(_))
        ));
    }

    #[test]
    fn path_challenge_and_response_packet_types_roundtrip() {
        for ty in [UdpPacketType::PathChallenge, UdpPacketType::PathResponse] {
            let hdr = OuterHeader::new(ty, outer_flags::PATH_MIGRATION, 0xCAFE_BABE, 7);
            assert_eq!(OuterHeader::decode(&hdr.encode()).unwrap(), hdr);
        }
    }

    #[test]
    fn probe_discovery_host_info_roundtrip_and_anti_amplification() {
        let ping = ProbePacket::encode_discovery_ping(0x1234_5678, 999);
        assert_eq!(ping.len(), PROBE_DISCOVERY_REQUEST_LEN);
        assert!(ProbePacket::requests_host_info(&ping));
        let decoded_ping = ProbePacket::decode(&ping).unwrap();
        assert_eq!(decoded_ping.pkt_type, UdpPacketType::ProbePing);
        assert_eq!(decoded_ping.probe_nonce, 0x1234_5678);

        // Short pings MUST NOT trigger host-info replies (anti-amplification <= 1.0x).
        let short_ping = ProbePacket {
            pkt_type: UdpPacketType::ProbePing,
            probe_nonce: 1,
            sent_at_us: 2,
            target_payload_bytes: ProbePacket::MIN_LEN as u16,
        }
        .encode_padded();
        assert!(!ProbePacket::requests_host_info(&short_ping));

        let host_id = IdentityKeypair::from_seed([0xAB; 32]).node_id();
        let long_name = "PrismLink-中文主机名称-".repeat(6);
        let info = ProbeHostInfo {
            host_id,
            tcp_port: 48989,
            platform_os: "linux".into(),
            display_name: long_name,
        };
        let pong = info.encode_pong(0x1234_5678, 999);
        assert!(
            pong.len() <= PROBE_DISCOVERY_MAX_REPLY_LEN,
            "pong {}B must not exceed {}B request ceiling",
            pong.len(),
            PROBE_DISCOVERY_MAX_REPLY_LEN
        );
        // Legacy ProbePacket::decode still works transparently on the first 38 bytes.
        let base_pong = ProbePacket::decode(&pong).unwrap();
        assert_eq!(base_pong.pkt_type, UdpPacketType::ProbePong);
        assert_eq!(base_pong.probe_nonce, 0x1234_5678);

        let parsed = ProbeHostInfo::decode_from_pong(&pong).expect("host info trailer");
        assert_eq!(parsed.host_id, host_id);
        assert_eq!(parsed.tcp_port, 48989);
        assert_eq!(parsed.platform_os, "linux");
        assert!(parsed.display_name.len() <= 64);
        assert!(!parsed.display_name.is_empty());

        // Standard 38B legacy ProbePong cleanly yields None without error.
        let legacy_pong = ProbePacket {
            pkt_type: UdpPacketType::ProbePong,
            probe_nonce: 1,
            sent_at_us: 2,
            target_payload_bytes: ProbePacket::MIN_LEN as u16,
        }
        .encode_padded();
        assert!(ProbeHostInfo::decode_from_pong(&legacy_pong).is_none());
    }

    #[test]
    fn v2_protocol_alpn_plugin_bus_and_collision_tiebreaker() {
        assert_eq!(PROTOCOL_VERSION, 2);
        assert_eq!(ALPN_CONTROL_V2, b"prismlink-ctrl/2");
        assert_eq!(ALPN_BULK_V2, b"prismlink-bulk/2");
        assert_eq!(ChannelId::from_u8(0x0C).unwrap(), ChannelId::PluginBus);
        assert!(ChannelId::PluginBus.is_reliable_tcp());
        assert_eq!(ChannelId::PluginBus.tcp_priority(), 1);

        let a = NodeId::from_bytes([0x10; 16]);
        let b = NodeId::from_bytes([0x20; 16]);
        assert!(prefers_outbound_over_inbound(b, a));
        assert!(!prefers_outbound_over_inbound(a, b));
        assert!(!prefers_outbound_over_inbound(a, a));

        let env = proto::PluginEnvelope {
            plugin_id: "core.telemetry".into(),
            msg_type: 1,
            msg_seq: 42,
            reply_to_seq: 0,
            payload: bytes::Bytes::from_static(b"hello-v2"),
        };
        let encoded = env.encode_to_vec();
        let decoded = proto::PluginEnvelope::decode(encoded.as_slice()).unwrap();
        assert_eq!(decoded, env);
    }
}
