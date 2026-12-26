pub mod bulk;
pub mod discovery;
pub mod error;
pub mod prober;
pub mod relay_client;
pub mod socket;
pub mod tailscale;
pub mod tls;
pub mod transport;
pub mod update_check;
pub mod zerotier;

pub use bulk::{
    AsyncBulkStream, BULK_HEADER_MAX_BYTES, BULK_TOKEN_TTL, BoxedBulkStream, BulkConnectTarget,
    BulkStreamTransport, BulkTokenGrant, BulkTokenRegistry, MAX_PARALLEL_BULK_DIRECT,
    MAX_PARALLEL_BULK_RELAY, PeerCollisionDecision, TlsBulkStreamTransport, read_bulk_proto_msg,
    resolve_inbound_collision, write_bulk_proto_msg,
};
pub use discovery::{
    CandidateEndpoint, DEFAULT_TCP_PORT, DEFAULT_UDP_PORT, DiscoveredHost, DiscoveredPeerRecord,
    DiscoveredRecord, DiscoveryAggregator, DiscoveryProvider, EndpointSource,
    MdnsAdvertisementGuard, MdnsDiscoveryProvider, PRISMLINK_MDNS_SERVICE_TYPE,
    PRISMLINK_PEER_MDNS_SERVICE_TYPE, StaticHostProvider, TailscaleDiscoveryProvider,
    detect_primary_lan_mac, format_mac, is_unscoped_ipv6_link_local, is_usable_mdns_ip,
    is_virtual_or_tunnel_interface, mdns_ip_sort_key, parse_mac,
};
pub use error::NetError;
pub use prober::{
    LinkWarning, PathProbeResult, PathProber, SelectedPath, handle_probe_datagram,
    handle_probe_datagram_with_info, probe_tcp_tls_host_id, probe_udp_host_info,
    resolve_link_profile, select_best_path,
};
pub use relay_client::{
    LineReader, RelayDiscoveryProvider, RelayHostLookup, RelayUdpTicket, compute_relay_hmac_hex,
    constant_time_eq, coordinate_udp_hole_punch, decode_hex, decode_relay_challenge,
    decode_relay_response, encode_hex, encode_relay_challenge, encode_relay_response,
    lookup_host_via_relay, open_client_relay_tunnel, prime_relay_udp_binding, read_line_unbuffered,
    register_host_udp_keepalive, relay_accept_tunnel_signing_bytes,
    relay_register_canonical_digest, relay_udp_register_signing_bytes, resolve_relay_addr,
    send_host_udp_keepalive, stun_probe_public_udp, unwrap_relay_udp_packet, verify_relay_hmac,
    wrap_relay_udp_packet, wrap_relay_udp_packet_into,
};
pub use socket::{
    MIN_UDP_BUF_BYTES, RECOMMENDED_UDP_BUF_BYTES, SocketBufReport, bind_tuned_udp_socket,
    build_wol_magic_packet, clone_std_udp_socket, send_udp_batch_std, send_wol_magic_packet,
    set_udp_dont_fragment,
};
pub use tailscale::{
    TailscaleLocalApi, TailscalePeer, TailscaleStatus, TailscaleWhoIs, parse_status_json,
    parse_whois_json,
};
pub use tls::{
    AlpnRoute, PeerTrustPolicy, build_tls13_client_config, build_tls13_client_config_with_alpn,
    build_tls13_server_config, build_tls13_server_config_with_alpn, build_v2_bulk_client_config,
    build_v2_control_client_config, build_v2_server_config, export_pake_channel_binding,
    export_udp_session_secrets, extract_peer_ed25519_identity, generate_ed25519_tls_identity,
    generate_self_signed_web_tls_pem, negotiated_alpn_route,
};
pub use transport::{
    NativeTransport, TcpMuxReader, Transport, TransportEvent, read_tcp_mux_frame,
    read_tcp_mux_frame_limited, write_tcp_mux_frame,
};
pub use update_check::{
    AppUpdateAsset, AppUpdateCheckResult, DEFAULT_GITHUB_REPOSITORY, check_github_app_update,
    compare_semver, is_arch_linux_host, parse_sha256_sums, pick_recommended_asset,
};
pub use zerotier::{
    ZeroTierDiscoveryProvider, ZeroTierLocalNetwork, collect_local_zerotier_ips,
    compute_ipv4_broadcast, detect_local_zerotier_networks, ipv4_in_cidr,
    parse_linux_proc_arp_for_zerotier, parse_zerotier_networks_json,
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use bytes::Bytes;
    use prismlink_protocol::{
        ChannelId, IdentityKeypair, LinkProfile, LinkProfileKind, SessionRole, UdpCipherSession,
        UdpPacketType,
    };
    use rustls::pki_types::ServerName;
    use tokio::net::{TcpListener, TcpStream, UdpSocket};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    use super::*;

    #[test]
    fn happy_eyeballs_prefers_lan_over_tailscale_and_flags_derp() {
        let lan_ep = CandidateEndpoint {
            source: EndpointSource::LanMdns,
            tcp_addr: "192.168.1.50:47989".parse().unwrap(),
            udp_addr: "192.168.1.50:47990".parse().unwrap(),
            tailscale_derp_region: None,
        };
        let ts_p2p_ep = CandidateEndpoint {
            source: EndpointSource::Tailscale,
            tcp_addr: "100.88.10.5:47989".parse().unwrap(),
            udp_addr: "100.88.10.5:47990".parse().unwrap(),
            tailscale_derp_region: None,
        };
        let ts_derp_ep = CandidateEndpoint {
            source: EndpointSource::Tailscale,
            tcp_addr: "100.88.10.5:47989".parse().unwrap(),
            udp_addr: "100.88.10.5:47990".parse().unwrap(),
            tailscale_derp_region: Some("hkg".into()),
        };

        // Case 1: LAN + Tailscale P2P both reachable -> physical LAN MUST win (bypassing TUN copy)
        let (lan_prof, lan_warn) = resolve_link_profile(&lan_ep, 1420);
        let (ts_prof, ts_warn) = resolve_link_profile(&ts_p2p_ep, 1180);
        assert_eq!(lan_prof.kind, LinkProfileKind::LanDirect);
        assert_eq!(lan_prof.max_udp_payload_bytes, 1420);
        assert_eq!(ts_prof.kind, LinkProfileKind::TailscaleP2p);
        assert_eq!(ts_prof.max_udp_payload_bytes, 1180);

        let selected = select_best_path(vec![
            PathProbeResult {
                endpoint: ts_p2p_ep.clone(),
                rtt_min: Duration::from_micros(500),
                rtt_avg: Duration::from_micros(600),
                path_mtu_payload: 1180,
                resolved_profile: ts_prof.clone(),
                warning: ts_warn,
            },
            PathProbeResult {
                endpoint: lan_ep.clone(),
                rtt_min: Duration::from_millis(1),
                rtt_avg: Duration::from_millis(2),
                path_mtu_payload: 1420,
                resolved_profile: lan_prof,
                warning: lan_warn,
            },
        ])
        .unwrap();
        assert_eq!(selected.winner.endpoint, lan_ep);
        assert_eq!(
            selected.winner.resolved_profile.kind,
            LinkProfileKind::LanDirect
        );

        // Case 2: Only Tailscale DERP reachable -> triggers 1150B downgrade + explicit DerpRelayActive warning
        let (derp_prof, derp_warn) = resolve_link_profile(&ts_derp_ep, 1150);
        assert_eq!(derp_prof.kind, LinkProfileKind::TailscaleDerp);
        assert_eq!(derp_prof.max_udp_payload_bytes, 1150);
        assert_eq!(
            derp_warn,
            Some(LinkWarning::DerpRelayActive {
                region: Some("hkg".into())
            })
        );
    }

    #[test]
    fn tailscale_status_and_whois_json_parsing() {
        let status_json = r#"{
            "BackendState": "Running",
            "Self": {
                "HostName": "my-laptop",
                "DNSName": "my-laptop.tailnet.ts.net.",
                "UserID": 1001,
                "TailscaleIPs": ["100.64.0.1"]
            },
            "Peer": {
                "nodekey:aaa": {
                    "HostName": "workstation-direct",
                    "DNSName": "workstation.tailnet.ts.net.",
                    "OS": "linux",
                    "UserID": 1001,
                    "TailscaleIPs": ["100.64.0.2"],
                    "CurAddr": "198.51.100.2:41641",
                    "Relay": "hkg",
                    "Online": true,
                    "Active": true
                },
                "nodekey:bbb": {
                    "HostName": "macbook-relayed",
                    "DNSName": "macbook.tailnet.ts.net.",
                    "OS": "macos",
                    "UserID": 1001,
                    "TailscaleIPs": ["100.64.0.3"],
                    "CurAddr": "",
                    "Relay": "tok",
                    "Online": true,
                    "Active": true
                },
                "nodekey:ccc": {
                    "HostName": "pixel-phone",
                    "DNSName": "pixel.tailnet.ts.net.",
                    "OS": "android",
                    "UserID": 1001,
                    "TailscaleIPs": ["100.64.0.4"],
                    "CurAddr": "",
                    "Relay": "tok",
                    "Online": true,
                    "Active": false
                }
            }
        }"#;
        let status = parse_status_json(status_json).unwrap();
        assert_eq!(status.self_user_id, 1001);
        let direct = status
            .peers
            .iter()
            .find(|p| p.host_name == "workstation-direct")
            .unwrap();
        assert!(direct.is_direct_p2p());
        assert!(direct.supports_host_daemon());
        assert_eq!(direct.active_derp_region(), None);

        let relayed = status
            .peers
            .iter()
            .find(|p| p.host_name == "macbook-relayed")
            .unwrap();
        assert!(!relayed.is_direct_p2p());
        assert!(relayed.supports_host_daemon());
        assert_eq!(relayed.active_derp_region().as_deref(), Some("tok"));

        let android_peer = status
            .peers
            .iter()
            .find(|p| p.host_name == "pixel-phone")
            .unwrap();
        assert_eq!(android_peer.os, "android");
        assert!(!android_peer.supports_host_daemon());

        let whois_json = r#"{
            "Node": { "Name": "my-laptop.tailnet.ts.net.", "ShareeNode": false },
            "UserProfile": { "ID": 1001, "LoginName": "alice@example.com", "DisplayName": "Alice" }
        }"#;
        let whois = parse_whois_json(whois_json).unwrap();
        assert_eq!(whois.user_id, 1001);
        assert_eq!(whois.login_name, "alice@example.com");
        assert!(!whois.is_shared_in);
    }

    #[test]
    fn discovery_aggregator_merges_by_host_id() {
        let host_id = IdentityKeypair::generate().node_id();
        let mut map = BTreeMap::new();
        DiscoveryAggregator::merge_records(
            &mut map,
            vec![
                DiscoveredRecord {
                    host_id,
                    display_name: "Arch-Desktop".into(),
                    platform_os: "linux".into(),
                    wol_mac: Some([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]),
                    endpoints: vec![CandidateEndpoint {
                        source: EndpointSource::LanMdns,
                        tcp_addr: "192.168.1.10:47989".parse().unwrap(),
                        udp_addr: "192.168.1.10:47990".parse().unwrap(),
                        tailscale_derp_region: None,
                    }],
                },
                DiscoveredRecord {
                    host_id,
                    display_name: "arch-desktop".into(),
                    platform_os: String::new(),
                    wol_mac: None,
                    endpoints: vec![CandidateEndpoint {
                        source: EndpointSource::Tailscale,
                        tcp_addr: "100.64.0.10:47989".parse().unwrap(),
                        udp_addr: "100.64.0.10:47990".parse().unwrap(),
                        tailscale_derp_region: None,
                    }],
                },
            ],
        );

        assert_eq!(map.len(), 1);
        let merged = map.get(&host_id).unwrap();
        assert_eq!(merged.endpoints.len(), 2);
        assert_eq!(merged.wol_mac, Some([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]));
    }

    #[tokio::test]
    async fn live_tls13_mutual_ed25519_ekm_to_encrypted_udp_and_path_migration() {
        tokio::time::timeout(Duration::from_secs(10), exercise_path_migration())
            .await
            .expect("loopback path migration did not complete within 10 seconds");
    }

    async fn exercise_path_migration() {
        let host_id_kp = IdentityKeypair::generate();
        let client_id_kp = IdentityKeypair::generate();
        let host_node_id = host_id_kp.node_id();
        let client_node_id = client_id_kp.node_id();

        let server_cfg =
            build_tls13_server_config(&host_id_kp, PeerTrustPolicy::Pinned(client_node_id))
                .unwrap();
        let client_cfg =
            build_tls13_client_config(&client_id_kp, PeerTrustPolicy::Pinned(host_node_id))
                .unwrap();

        let tcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp_addr = tcp_listener.local_addr().unwrap();

        let (host_udp, _report) =
            bind_tuned_udp_socket("127.0.0.1:0".parse().unwrap(), RECOMMENDED_UDP_BUF_BYTES)
                .unwrap();
        let host_udp = Arc::new(host_udp);
        let host_udp_addr = host_udp.local_addr().unwrap();

        let (client_udp_1, _) =
            bind_tuned_udp_socket("127.0.0.1:0".parse().unwrap(), RECOMMENDED_UDP_BUF_BYTES)
                .unwrap();
        let client_udp_1 = Arc::new(client_udp_1);
        let client_udp_1_addr = client_udp_1.local_addr().unwrap();
        assert_ne!(host_udp_addr, client_udp_1_addr);

        let acceptor = TlsAcceptor::from(server_cfg);
        let host_udp_clone = host_udp.clone();

        let host_task = tokio::spawn(async move {
            let (tcp, _) = tcp_listener.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            let (_io, server_conn) = tls.get_ref();
            let peer_cert = server_conn.peer_certificates().unwrap()[0].clone();
            let (_, verified_client_id) = extract_peer_ed25519_identity(&peer_cert).unwrap();
            assert_eq!(verified_client_id, client_node_id);

            let secrets = export_udp_session_secrets(server_conn).unwrap();
            let profile = LinkProfile::lan_direct();
            let cipher = UdpCipherSession::new(SessionRole::Host, &secrets, &profile);

            let (transport, mut tcp_rx) =
                NativeTransport::split_new(tls, host_udp_clone, client_udp_1_addr, cipher, profile);

            // Receive reliable frame over TLS 1.3 TCP
            let frame = read_tcp_mux_frame(&mut tcp_rx).await.unwrap();
            assert_eq!(frame.channel, ChannelId::ControlSignaling);
            assert_eq!(frame.payload.as_ref(), b"start-stream");

            // Receive first UDP datagram from client_udp_1
            let (_outer1, data1, migrated1) = transport.recv_udp_datagram().await.unwrap();
            assert_eq!(data1.as_ref(), b"fps-mouse-before-roam");
            assert!(migrated1.is_none());

            // Receive second UDP datagram from a brand-new migrated UDP socket:
            // Must trigger PathChallenge and NOT migrate until PathResponse arrives (R2-M6)!
            let (_outer2, data2, migrated2) = transport.recv_udp_datagram().await.unwrap();
            assert_eq!(data2.as_ref(), b"fps-mouse-after-roam");
            assert!(migrated2.is_none());
            assert_eq!(transport.current_peer_udp_addr(), client_udp_1_addr);

            // Receive validated PathResponse from client_udp_2 -> NOW migration commits!
            let (outer3, _data3, migrated3) = transport.recv_udp_datagram().await.unwrap();
            assert_eq!(outer3.pkt_type, UdpPacketType::PathResponse);
            assert_eq!(migrated3, Some(client_udp_1_addr));

            // Reply back to the NEW validated migrated socket address automatically!
            transport
                .send_datagram(UdpPacketType::EncryptedData, 0, b"video-shard-to-new-addr")
                .await
                .unwrap();

            secrets
        });

        let connector = TlsConnector::from(client_cfg);
        let tcp = TcpStream::connect(tcp_addr).await.unwrap();
        let server_name = ServerName::try_from("localhost").unwrap();
        let tls = connector.connect(server_name, tcp).await.unwrap();
        let (_io, client_conn) = tls.get_ref();
        let peer_cert = client_conn.peer_certificates().unwrap()[0].clone();
        let (_, verified_host_id) = extract_peer_ed25519_identity(&peer_cert).unwrap();
        assert_eq!(verified_host_id, host_node_id);

        let secrets = export_udp_session_secrets(client_conn).unwrap();
        assert_ne!(secrets.c2s_key, [0u8; 16]);
        assert_ne!(secrets.s2c_key, [0u8; 16]);
        assert_ne!(secrets.c2s_key, secrets.s2c_key);
        assert_ne!(secrets.c2s_nonce_salt, secrets.s2c_nonce_salt);
        let profile = LinkProfile::lan_direct();
        let mut client_cipher = UdpCipherSession::new(SessionRole::Client, &secrets, &profile);

        // Send reliable control frame over TLS 1.3 TCP
        let (transport, _tcp_rx) = NativeTransport::split_new(
            tls,
            client_udp_1.clone(),
            host_udp_addr,
            UdpCipherSession::new(SessionRole::Client, &secrets, &profile),
            profile.clone(),
        );
        transport
            .send_reliable(
                ChannelId::ControlSignaling,
                Bytes::from_static(b"start-stream"),
            )
            .await
            .unwrap();

        // Send packet 1 from client_udp_1 using our client_cipher
        let (_, pkt1) = client_cipher
            .seal_packet(UdpPacketType::EncryptedData, 0, b"fps-mouse-before-roam")
            .unwrap();
        client_udp_1.send_to(&pkt1, host_udp_addr).await.unwrap();

        // Simulate NAT/network roaming: bind a brand-new local UDP port and keep sending with same SessionID!
        let client_udp_2 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (_, pkt2) = client_cipher
            .seal_packet(UdpPacketType::EncryptedData, 0, b"fps-mouse-after-roam")
            .unwrap();
        client_udp_2.send_to(&pkt2, host_udp_addr).await.unwrap();

        // Host must issue PathChallenge to client_udp_2; echo token in PathResponse (R2-M6)
        let mut buf = [0u8; 512];
        let (cn, _) = client_udp_2.recv_from(&mut buf).await.unwrap();
        let (ch_outer, ch_tok) = client_cipher.open_packet(&buf[..cn]).unwrap();
        assert_eq!(ch_outer.pkt_type, UdpPacketType::PathChallenge);
        assert_eq!(ch_tok.len(), 8);
        let (_, resp_pkt) = client_cipher
            .seal_packet(UdpPacketType::PathResponse, 0, &ch_tok)
            .unwrap();
        client_udp_2
            .send_to(&resp_pkt, host_udp_addr)
            .await
            .unwrap();

        // Verify Host seamlessly migrated its reply target to client_udp_2!
        let (n, _) = client_udp_2.recv_from(&mut buf).await.unwrap();
        let (_outer, reply) = client_cipher.open_packet(&buf[..n]).unwrap();
        assert_eq!(reply, b"video-shard-to-new-addr");

        let host_secrets = host_task.await.unwrap();
        assert_eq!(host_secrets.session_id, secrets.session_id);
        assert_eq!(host_secrets.c2s_key, secrets.c2s_key);
        assert_eq!(host_secrets.s2c_key, secrets.s2c_key);
        assert_eq!(host_secrets.c2s_nonce_salt, secrets.c2s_nonce_salt);
        assert_eq!(host_secrets.s2c_nonce_salt, secrets.s2c_nonce_salt);
    }

    #[tokio::test]
    async fn live_happy_eyeballs_udp_probe_roundtrip() {
        let host_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let host_addr = host_sock.local_addr().unwrap();

        let responder_sock = host_sock.clone();
        let responder = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            for _ in 0..4 {
                if let Ok(Ok((n, from))) =
                    tokio::time::timeout(Duration::from_secs(2), responder_sock.recv_from(&mut buf))
                        .await
                {
                    let _ = handle_probe_datagram(&responder_sock, &buf[..n], from).await;
                }
            }
        });

        let prober = PathProber::new(Duration::from_millis(300));
        let selected = prober
            .probe_and_select(&[CandidateEndpoint {
                source: EndpointSource::LanMdns,
                tcp_addr: host_addr,
                udp_addr: host_addr,
                tailscale_derp_region: None,
            }])
            .await
            .unwrap();

        assert_eq!(selected.winner.path_mtu_payload, 1420);
        assert_eq!(
            selected.winner.resolved_profile.kind,
            LinkProfileKind::LanDirect
        );
        responder.abort();
    }

    #[test]
    fn ipv4_mapped_ipv6_addresses_classify_tailscale_and_lan_accurately() {
        let mapped_ts: std::net::IpAddr = "::ffff:100.64.12.34".parse().unwrap();
        let mapped_lan: std::net::IpAddr = "::ffff:192.168.1.50".parse().unwrap();
        assert!(prober::is_tailscale_cgnat_ip(mapped_ts));
        assert!(!prober::is_rfc1918_lan_ip(mapped_ts));
        assert!(prober::is_rfc1918_lan_ip(mapped_lan));
        assert!(!prober::is_tailscale_cgnat_ip(mapped_lan));
    }

    #[tokio::test]
    async fn single_port_alpn_routes_control_and_parallel_bulk_without_hol_blocking() {
        use prismlink_protocol::proto::{BulkStreamAck, BulkStreamHeader, BulkStreamKindProto};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let server_kp = IdentityKeypair::generate();
        let client_kp = IdentityKeypair::generate();
        let server_id = server_kp.node_id();
        let client_id = client_kp.node_id();

        let tokens = Arc::new(BulkTokenRegistry::new());
        let token = tokens
            .issue_token(
                client_id,
                "core.fileshare",
                BulkStreamKindProto::BulkStreamKindFileUpload,
                "item-1",
                1024 * 1024,
                0,
            )
            .unwrap();

        let server_cfg =
            build_v2_server_config(&server_kp, PeerTrustPolicy::Pinned(client_id)).unwrap();
        let acceptor = TlsAcceptor::from(server_cfg);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let tokens_srv = tokens.clone();
        let server_task = tokio::spawn(async move {
            let mut handles = Vec::new();
            for _ in 0..2 {
                let (tcp, _) = listener.accept().await.unwrap();
                let acc = acceptor.clone();
                let tok_reg = tokens_srv.clone();
                handles.push(tokio::spawn(async move {
                    let mut tls = acc.accept(tcp).await.unwrap();
                    let route = negotiated_alpn_route(tls.get_ref().1.alpn_protocol());
                    match route {
                        AlpnRoute::ControlV2 => {
                            let frame = read_tcp_mux_frame(&mut tls).await.unwrap();
                            assert_eq!(frame.channel, ChannelId::PluginBus);
                            write_tcp_mux_frame(
                                &mut tls,
                                &prismlink_protocol::TcpMuxFrame::new(
                                    ChannelId::PluginBus,
                                    Bytes::from_static(b"pong-fast"),
                                ),
                            )
                            .await
                            .unwrap();
                        }
                        AlpnRoute::BulkV2 => {
                            let hdr: BulkStreamHeader =
                                read_bulk_proto_msg(&mut tls).await.unwrap();
                            let grant = tok_reg
                                .consume_token(
                                    &hdr.transfer_token,
                                    client_id,
                                    &hdr.plugin_id,
                                    BulkStreamKindProto::BulkStreamKindFileUpload,
                                    &hdr.item_id,
                                )
                                .unwrap();
                            assert_eq!(grant.plugin_id, "core.fileshare");
                            write_bulk_proto_msg(
                                &mut tls,
                                &BulkStreamAck {
                                    accepted: true,
                                    resume_offset: 0,
                                    total_bytes: hdr.total_bytes,
                                    rate_limit_mbps: 0,
                                    reason: String::new(),
                                },
                            )
                            .await
                            .unwrap();
                            let mut payload = vec![0u8; hdr.total_bytes as usize];
                            tls.read_exact(&mut payload).await.unwrap();
                            assert_eq!(payload.len(), 256 * 1024);
                        }
                        AlpnRoute::LegacyOrNone => panic!("unexpected legacy ALPN route"),
                    }
                }));
            }
            for h in handles {
                h.await.unwrap();
            }
        });

        // 1. Open persistent control connection on ALPN "prismlink-ctrl/2"
        let ctrl_cfg =
            build_v2_control_client_config(&client_kp, PeerTrustPolicy::Pinned(server_id)).unwrap();
        let ctrl_tcp = TcpStream::connect(addr).await.unwrap();
        let mut ctrl_tls = TlsConnector::from(ctrl_cfg)
            .connect(ServerName::try_from("localhost").unwrap(), ctrl_tcp)
            .await
            .unwrap();
        assert_eq!(
            negotiated_alpn_route(ctrl_tls.get_ref().1.alpn_protocol()),
            AlpnRoute::ControlV2
        );

        // 2. Open parallel bulk stream on the SAME server port via ALPN "prismlink-bulk/2"
        let bulk_transport = TlsBulkStreamTransport::new(client_kp.clone());
        assert_eq!(bulk_transport.max_parallel_streams(false), 4);
        assert_eq!(bulk_transport.max_parallel_streams(true), 1);

        let (mut bulk_stream, ack) = bulk_transport
            .open_bulk_stream(
                &BulkConnectTarget {
                    peer_id: server_id,
                    tcp_addr: addr,
                    via_relay: false,
                },
                BulkStreamHeader {
                    transfer_token: Bytes::copy_from_slice(&token),
                    plugin_id: "core.fileshare".into(),
                    kind: BulkStreamKindProto::BulkStreamKindFileUpload as i32,
                    item_id: "item-1".into(),
                    offset: 0,
                    total_bytes: 256 * 1024,
                    content_hash: Bytes::new(),
                },
            )
            .await
            .unwrap();
        assert!(ack.accepted);

        // 3. Concurrently blast 256 KiB on bulk stream while pinging control plane
        let bulk_payload = vec![0x7Au8; 256 * 1024];
        let bulk_writer = tokio::spawn(async move {
            bulk_stream.write_all(&bulk_payload).await.unwrap();
            bulk_stream.flush().await.unwrap();
        });

        write_tcp_mux_frame(
            &mut ctrl_tls,
            &prismlink_protocol::TcpMuxFrame::new(
                ChannelId::PluginBus,
                Bytes::from_static(b"ping-fast"),
            ),
        )
        .await
        .unwrap();
        let pong = read_tcp_mux_frame(&mut ctrl_tls).await.unwrap();
        assert_eq!(pong.payload.as_ref(), b"pong-fast");

        bulk_writer.await.unwrap();
        server_task.await.unwrap();

        // Single-use token MUST reject replay
        assert!(
            tokens
                .consume_token(
                    &token,
                    client_id,
                    "core.fileshare",
                    BulkStreamKindProto::BulkStreamKindFileUpload,
                    "item-1",
                )
                .is_err()
        );
        // Empty item_id MUST be refused
        assert!(
            tokens
                .issue_token(
                    client_id,
                    "core.fileshare",
                    BulkStreamKindProto::BulkStreamKindFileUpload,
                    "   ",
                    1024,
                    0,
                )
                .is_none()
        );
        // Cross-kind token replay MUST be rejected
        let kind_tok = tokens
            .issue_token(
                client_id,
                "ext.remotefs",
                BulkStreamKindProto::BulkStreamKindRemoteFsRead,
                "notes.txt",
                4096,
                0,
            )
            .unwrap();
        assert!(
            tokens
                .consume_token(
                    &kind_tok,
                    client_id,
                    "ext.remotefs",
                    BulkStreamKindProto::BulkStreamKindRemoteFsWrite,
                    "notes.txt",
                )
                .is_err()
        );
    }

    #[test]
    fn collision_resolution_and_relay_bulk_quota() {
        let low = prismlink_protocol::NodeId::from_bytes([0x01; 16]);
        let high = prismlink_protocol::NodeId::from_bytes([0xFF; 16]);

        // Simultaneous dial: high -> low wins; low -> high is rejected as duplicate.
        assert_eq!(
            resolve_inbound_collision(high, low, true),
            PeerCollisionDecision::RejectDuplicateKeepReverse
        );
        assert_eq!(
            resolve_inbound_collision(low, high, true),
            PeerCollisionDecision::KeepNew
        );
        // No pending outbound dial -> always keep inbound.
        assert_eq!(
            resolve_inbound_collision(high, low, false),
            PeerCollisionDecision::KeepNew
        );
    }
}
