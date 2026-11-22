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

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/prismlink.v1.rs"));
}

pub use channel::{ChannelId, TcpMuxFrame};
pub use crypto::{
    ReplayWindow, SessionRole, TLS_EKM_CONTEXT, TLS_EKM_LABEL, TLS_EKM_LEN, UdpCipherSession,
    UdpSessionSecrets,
};
pub use discrete_input::{
    DiscreteEventKind, DiscreteInputReceiver, DiscreteInputSender, SequencedDiscreteEvent,
};
pub use error::ProtocolError;
pub use fec::{
    MAX_DATA_SHARDS_PER_BLOCK, ReassembledVideoFrame, VideoFecShard, VideoFrameFecDecoder,
    VideoFrameFecEncoder, compute_parity_shards,
};
pub use identity::{IdentityKeypair, NodeId};
pub use link::{LinkProfile, LinkProfileKind};
pub use negotiation::negotiate_capabilities;
pub use packet::{
    AEAD_TAG_LEN, AUDIO_INNER_HEADER_LEN, AudioInnerHeader, COMMON_UDP_OVERHEAD,
    DISCRETE_INPUT_INNER_HEADER_LEN, DiscreteInputInnerHeader, HAPTICS_INNER_HEADER_LEN,
    HIGH_FREQ_INPUT_INNER_HEADER_LEN, HapticsInnerHeader, HighFreqInputInnerHeader,
    OUTER_HEADER_LEN, OuterHeader, PROTOCOL_VERSION, ProbePacket, UdpPacketType,
    VIDEO_INNER_HEADER_LEN, VIDEO_TOTAL_OVERHEAD, VideoInnerHeader, audio_flags, outer_flags,
    video_flags,
};
pub use pair_uri::{
    MAX_PAIR_URI_ADDRS, PairUriPayload, encode_node_id_b64url, parse_compact_or_full_node_id,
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

        // Packet older than 64-bit sliding window must be rejected
        for _ in 0..70 {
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
        };

        // Older/macOS host: no AV1, no gamepad, smaller clipboard chunk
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
}
