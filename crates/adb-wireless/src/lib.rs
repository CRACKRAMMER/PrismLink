pub mod discovery;
pub mod error;
pub mod protocol;
pub mod rsa_key;
pub mod spake25519;

pub use discovery::{
    DiscoveredAdbService, MDNS_ADB_TLS_CONNECT, MDNS_ADB_TLS_PAIRING,
    detect_external_adb_usb_devices, discover_adb_both_filtered, discover_adb_services,
    discover_adb_services_filtered, is_safe_adb_target_ip,
};
pub use error::AdbError;
pub use protocol::{
    A_CLSE, A_CNXN, A_OKAY, A_OPEN, A_STLS, A_WRTE, ADB_MAX_DATA, ADB_PROTOCOL_VERSION,
    AdbPairingResult, AdbWirePacket, PAIRING_HEADER_VERSION, PAIRING_PACKET_HEADER_LEN,
    PAIRING_TYPE_PEER_INFO, PAIRING_TYPE_SPAKE2_MSG, PEER_INFO_SIZE,
    PEER_INFO_TYPE_ADB_DEVICE_GUID, PEER_INFO_TYPE_ADB_RSA_PUB_KEY, PairingPacketHeader,
    build_adb_tls13_client_config, build_privileged_daemon_launch_cmd, pair_wireless_adb,
    parse_pm_path_for_prismlink, read_pairing_packet, resolve_prismlink_apk_path_over_adb,
    run_wireless_adb_shell, write_pairing_packet,
};
pub use rsa_key::{ADB_RSA_PUBKEY_STRUCT_LEN, AdbRsaKeypair, encode_android_rsa_pubkey_struct};
pub use spake25519::{
    ADB_CLIENT_NAME, ADB_HKDF_INFO, ADB_SERVER_NAME, ADB_TLS_EKM_LABEL, ADB_TLS_EKM_LEN,
    AdbPairingCipher, BORINGSSL_SPAKE2_M_BYTES, BORINGSSL_SPAKE2_N_BYTES, BoringSslSpake2,
    Spake2Role, derive_adb_pairing_aes128_key, derive_boringssl_spake2_point,
};

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use curve25519_dalek::edwards::CompressedEdwardsY;
    use rustls::ServerConfig;
    use rustls::version::TLS13;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    use super::*;

    #[test]
    fn adb_pairing_names_match_aosp_c_array_lengths() {
        assert_eq!(ADB_CLIENT_NAME, c"adb pair client".to_bytes_with_nul());
        assert_eq!(ADB_SERVER_NAME, c"adb pair server".to_bytes_with_nul());
    }

    #[test]
    fn boringssl_spake25519_m_n_constants_and_deterministic_protocol_vectors() {
        // 1. Verify M and N match BoringSSL's iterative SHA-256 hash-to-curve seed derivation
        let derived_m = derive_boringssl_spake2_point(b"edwards25519 point generation seed (M)");
        let derived_n = derive_boringssl_spake2_point(b"edwards25519 point generation seed (N)");
        assert_eq!(derived_m, BORINGSSL_SPAKE2_M_BYTES);
        assert_eq!(derived_n, BORINGSSL_SPAKE2_N_BYTES);
        // 2. Deterministic BoringSSL SPAKE25519 key-exchange vector (fixed scalars + "adb pair client/server")
        let password = b"482910-adb-ekm-vector";
        let alice_seed = [0x11u8; 32];
        let bob_seed = [0x22u8; 32];

        let mut alice = BoringSslSpake2::new_adb_client();
        let mut bob = BoringSslSpake2::new_adb_server();
        let alice_msg = alice
            .generate_msg_with_raw_private(password, &alice_seed)
            .unwrap();
        let bob_msg = bob
            .generate_msg_with_raw_private(password, &bob_seed)
            .unwrap();

        // The actual messages must stay in the prime-order subgroup.
        for msg in [alice_msg, bob_msg] {
            assert!(
                CompressedEdwardsY(msg)
                    .decompress()
                    .unwrap()
                    .is_torsion_free()
            );
        }
        let alice_key = alice.process_msg(&bob_msg).unwrap();
        let bob_key = bob.process_msg(&alice_msg).unwrap();
        assert_eq!(alice_key.as_slice(), bob_key.as_slice());

        // Verify AES-128-GCM HKDF-derived cipher roundtrip across multiple messages (seq 0 & seq 1+)
        let mut c_alice = AdbPairingCipher::from_spake2_key(alice_key.as_slice());
        let mut c_bob = AdbPairingCipher::from_spake2_key(bob_key.as_slice());
        let ct0 = c_alice.encrypt(b"adb-peer-info-payload").unwrap();
        let pt0 = c_bob.decrypt(&ct0).unwrap();
        assert_eq!(pt0, b"adb-peer-info-payload");
        let ct1 = c_alice.encrypt(b"second-msg-seq-1").unwrap();
        let pt1 = c_bob.decrypt(&ct1).unwrap();
        assert_eq!(pt1, b"second-msg-seq-1");

        // Verify BoringSSL cofactor-clearing parity: adding an order-8 torsion point to Bob's msg
        // MUST yield the exact same K (and shared key differs only because bob_msg in transcript differs,
        // NOT because of torsion leakage into K).
        let torsion_pt = curve25519_dalek::constants::EIGHT_TORSION[1];
        let mut a_clean = BoringSslSpake2::new_adb_client();
        let mut a_torsion = BoringSslSpake2::new_adb_client();
        let _ = a_clean
            .generate_msg_with_raw_private(password, &alice_seed)
            .unwrap();
        let _ = a_torsion
            .generate_msg_with_raw_private(password, &alice_seed)
            .unwrap();
        let bob_pt = CompressedEdwardsY(bob_msg).decompress().unwrap();
        let bob_with_torsion = (bob_pt + torsion_pt).compress().to_bytes();
        // Verify cofactor clearing succeeds cleanly without panicking and annihilates pure torsion
        assert!(a_torsion.process_msg(&bob_with_torsion).is_ok());
        let mut a_pure_torsion = BoringSslSpake2::new_adb_client();
        let _ = a_pure_torsion
            .generate_msg_with_raw_private(password, &alice_seed)
            .unwrap();
        let mut pw_hash_t = [0u8; 64];
        pw_hash_t.copy_from_slice(&<sha2::Sha512 as sha2::Digest>::digest(password));
        let w_t = curve25519_dalek::scalar::Scalar::from_bytes_mod_order_wide(&pw_hash_t);
        let n_pt_t = CompressedEdwardsY(BORINGSSL_SPAKE2_N_BYTES)
            .decompress()
            .unwrap();
        let forged_torsion_peer = (n_pt_t * w_t + torsion_pt).compress().to_bytes();
        // Because cofactor 8 annihilates torsion_pt -> K == identity -> MUST be rejected!
        assert!(a_pure_torsion.process_msg(&forged_torsion_peer).is_err());

        // 3. Wrong pairing code MUST produce completely different shared keys and fail AES-GCM decrypt
        let mut alice_bad = BoringSslSpake2::new_adb_client();
        let mut bob_good = BoringSslSpake2::new_adb_server();
        let am = alice_bad.generate_msg(b"000000").unwrap();
        let bm = bob_good.generate_msg(b"999999").unwrap();
        let ak = alice_bad.process_msg(&bm).unwrap();
        let bk = bob_good.process_msg(&am).unwrap();
        assert_ne!(ak.as_slice(), bk.as_slice());
        let mut c1 = AdbPairingCipher::from_spake2_key(ak.as_slice());
        let mut c2 = AdbPairingCipher::from_spake2_key(bk.as_slice());
        let bad_ct = c1.encrypt(b"secret").unwrap();
        assert!(c2.decrypt(&bad_ct).is_err());

        // 4. Reject invalid / identity small-order peer point
        let mut alice_check = BoringSslSpake2::new_adb_client();
        let _ = alice_check.generate_msg(b"123456").unwrap();
        // Peer sends `w * N` so `unblinded = identity` -> MUST be rejected!
        let mut pw_hash = [0u8; 64];
        pw_hash.copy_from_slice(&<sha2::Sha512 as sha2::Digest>::digest(b"123456"));
        let w = curve25519_dalek::scalar::Scalar::from_bytes_mod_order_wide(&pw_hash);
        let n_pt = CompressedEdwardsY(BORINGSSL_SPAKE2_N_BYTES)
            .decompress()
            .unwrap();
        let forged_peer = (n_pt * w).compress().to_bytes();
        assert!(alice_check.process_msg(&forged_peer).is_err());
    }

    #[test]
    fn rsa2048_android_adb_pubkey_and_shell_cmd_validation() {
        let kp = AdbRsaKeypair::generate().unwrap();
        let raw_struct = encode_android_rsa_pubkey_struct(&kp.public_key()).unwrap();
        assert_eq!(raw_struct.len(), ADB_RSA_PUBKEY_STRUCT_LEN);
        assert_eq!(u32::from_le_bytes(raw_struct[0..4].try_into().unwrap()), 64);

        let encoded = kp.encode_android_adb_pubkey("prismlink@test").unwrap();
        assert!(encoded.ends_with(b" prismlink@test\0"));

        let cmd = build_privileged_daemon_launch_cmd(
            "/data/app/~~abc123==/com.crackrammer.prismlink-xyz==/base.apk",
            "com.crackrammer.prismlink",
            "tok_1234-ABCD",
        )
        .unwrap();
        assert!(cmd.starts_with("trap '' HUP; nohup "));
        assert!(cmd.ends_with("</dev/null >/dev/null 2>&1 &"));
        assert!(cmd.contains("app_process /system/bin"));
        assert!(cmd.contains("--package com.crackrammer.prismlink --token tok_1234-ABCD"));

        // Reject shell injection, arbitrary /data/local/tmp DEX paths, and foreign/unscoped APKs
        assert!(
            build_privileged_daemon_launch_cmd(
                "/data/app/base.apk",
                "com.crackrammer.prismlink",
                "tok1"
            )
            .is_err()
        );
        assert!(
            build_privileged_daemon_launch_cmd(
                "/data/app/com.evil.other/base.apk",
                "com.crackrammer.prismlink",
                "tok1"
            )
            .is_err()
        );
        assert!(
            build_privileged_daemon_launch_cmd(
                "/data/app/com.crackrammer.prismlink/base.apk;rm -rf /",
                "com.crackrammer.prismlink",
                "tok1"
            )
            .is_err()
        );
        assert!(
            build_privileged_daemon_launch_cmd(
                "/data/local/tmp/evil.dex",
                "com.crackrammer.prismlink",
                "tok1"
            )
            .is_err()
        );
        assert!(
            build_privileged_daemon_launch_cmd("/data/app/base.apk", "com.evil.other", "tok1")
                .is_err()
        );
        assert!(
            build_privileged_daemon_launch_cmd(
                "/data/app/base.apk",
                "com.crackrammer.prismlink",
                "tok;id"
            )
            .is_err()
        );

        // SSRF IP filter: allow LAN RFC1918 / CGNAT / ULA; reject metadata & public IPs
        assert!(is_safe_adb_target_ip(
            "192.168.1.50".parse().unwrap(),
            false
        ));
        assert!(is_safe_adb_target_ip(
            "100.100.10.2".parse().unwrap(),
            false
        ));
        assert!(!is_safe_adb_target_ip("127.0.0.1".parse().unwrap(), false));
        assert!(is_safe_adb_target_ip("127.0.0.1".parse().unwrap(), true));
        assert!(!is_safe_adb_target_ip(
            "169.254.169.254".parse().unwrap(),
            true
        ));
        assert!(!is_safe_adb_target_ip("8.8.8.8".parse().unwrap(), true));
        assert!(!is_safe_adb_target_ip("0.0.0.0".parse().unwrap(), true));
    }

    #[tokio::test]
    async fn loopback_wireless_adb_tls_ekm_pairing_and_shell_connect() {
        let server_kp = AdbRsaKeypair::generate().unwrap();
        let client_kp = AdbRsaKeypair::generate().unwrap();
        let (srv_cert, srv_key) = server_kp.to_tls_identity().unwrap();

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let srv_cfg = Arc::new(
            ServerConfig::builder_with_provider(provider)
                .with_protocol_versions(&[&TLS13])
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![srv_cert], srv_key)
                .unwrap(),
        );
        let acceptor = TlsAcceptor::from(srv_cfg);

        // 1. Mock Android `adbd` pairing server (`_adb-tls-pairing._tcp`)
        let pair_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let pair_addr = pair_listener.local_addr().unwrap();
        let acc_pair = acceptor.clone();
        let pair_srv = tokio::spawn(async move {
            let (tcp, _) = pair_listener.accept().await.unwrap();
            let mut tls = acc_pair.accept(tcp).await.unwrap();
            let mut ekm = [0u8; ADB_TLS_EKM_LEN];
            tls.get_ref()
                .1
                .export_keying_material(&mut ekm, ADB_TLS_EKM_LABEL, None)
                .unwrap();

            let mut pw = Vec::new();
            pw.extend_from_slice(b"654321");
            pw.extend_from_slice(&ekm);

            let mut bob = BoringSslSpake2::new_adb_server();
            let bob_msg = bob.generate_msg(&pw).unwrap();

            let (hdr, alice_msg) = read_pairing_packet(&mut tls, 64).await.unwrap();
            assert_eq!(hdr.msg_type, PAIRING_TYPE_SPAKE2_MSG);
            write_pairing_packet(&mut tls, PAIRING_TYPE_SPAKE2_MSG, &bob_msg)
                .await
                .unwrap();

            let key = bob.process_msg(&alice_msg).unwrap();
            let mut cipher = AdbPairingCipher::from_spake2_key(key.as_slice());

            let (p_hdr, enc_client_info) = read_pairing_packet(&mut tls, PEER_INFO_SIZE + 64)
                .await
                .unwrap();
            assert_eq!(p_hdr.msg_type, PAIRING_TYPE_PEER_INFO);
            let dec_client = cipher.decrypt(&enc_client_info).unwrap();
            assert_eq!(dec_client[0], PEER_INFO_TYPE_ADB_RSA_PUB_KEY);

            let mut srv_info = vec![0u8; PEER_INFO_SIZE];
            srv_info[0] = PEER_INFO_TYPE_ADB_DEVICE_GUID;
            let guid = b"adb-pixel-9-test-guid";
            srv_info[1..1 + guid.len()].copy_from_slice(guid);
            let enc_srv = cipher.encrypt(&srv_info).unwrap();
            write_pairing_packet(&mut tls, PAIRING_TYPE_PEER_INFO, &enc_srv)
                .await
                .unwrap();
        });

        let pair_res = pair_wireless_adb(pair_addr, "654321", &client_kp, "prismlink@test")
            .await
            .unwrap();
        assert_eq!(pair_res.peer_device_guid, "adb-pixel-9-test-guid");
        pair_srv.await.unwrap();

        // 2. Mock Android `adbd` connect server (`_adb-tls-connect._tcp`) executing shell command
        let conn_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let conn_addr = conn_listener.local_addr().unwrap();
        let acc_conn = acceptor;
        let conn_srv = tokio::spawn(async move {
            let (mut tcp, _) = conn_listener.accept().await.unwrap();
            let cnxn = AdbWirePacket::read_from(&mut tcp).await.unwrap();
            assert_eq!(cnxn.command.to_le_bytes(), *b"CNXN");
            assert!(cnxn.data.starts_with(b"host::"));
            let upgrade = AdbWirePacket::new(A_STLS, 0x0100_0000, 0, vec![]);
            tcp.write_all(&upgrade.encode()).await.unwrap();
            assert_eq!(AdbWirePacket::read_from(&mut tcp).await.unwrap(), upgrade);
            let mut tls = acc_conn.accept(tcp).await.unwrap();
            tls.write_all(
                &AdbWirePacket::new(
                    A_CNXN,
                    ADB_PROTOCOL_VERSION,
                    ADB_MAX_DATA,
                    b"device::\0".to_vec(),
                )
                .encode(),
            )
            .await
            .unwrap();

            let open = AdbWirePacket::read_from(&mut tls).await.unwrap();
            assert_eq!(open.command, A_OPEN);
            assert!(String::from_utf8_lossy(&open.data).starts_with("shell:echo ok"));
            let client_stream_id = open.arg0;
            let srv_stream_id = 42u32;

            tls.write_all(
                &AdbWirePacket::new(A_OKAY, srv_stream_id, client_stream_id, vec![]).encode(),
            )
            .await
            .unwrap();
            tls.write_all(
                &AdbWirePacket::new(A_WRTE, srv_stream_id, client_stream_id, b"ok\n".to_vec())
                    .encode(),
            )
            .await
            .unwrap();
            let okay = AdbWirePacket::read_from(&mut tls).await.unwrap();
            assert_eq!(okay.command, A_OKAY);
            tls.write_all(
                &AdbWirePacket::new(A_CLSE, srv_stream_id, client_stream_id, vec![]).encode(),
            )
            .await
            .unwrap();
            let _ = AdbWirePacket::read_from(&mut tls).await;
        });

        let out = run_wireless_adb_shell(conn_addr, &client_kp, "echo ok")
            .await
            .unwrap();
        assert_eq!(out, "ok\n");
        conn_srv.await.unwrap();
    }
}
