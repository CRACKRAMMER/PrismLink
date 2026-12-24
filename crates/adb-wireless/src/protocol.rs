//! Android Wireless Debugging TLS 1.3 pairing (`_adb-tls-pairing._tcp`) and
//! ADB-over-TLS shell execution (`_adb-tls-connect._tcp`) client.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::ring::default_provider;
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, SignatureScheme, version::TLS13,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use crate::AdbError;
use crate::rsa_key::AdbRsaKeypair;
use crate::spake25519::{ADB_TLS_EKM_LABEL, ADB_TLS_EKM_LEN, AdbPairingCipher, BoringSslSpake2};

pub const PAIRING_PACKET_HEADER_LEN: usize = 6;
pub const PAIRING_HEADER_VERSION: u8 = 1;
pub const PAIRING_TYPE_SPAKE2_MSG: u8 = 0;
pub const PAIRING_TYPE_PEER_INFO: u8 = 1;
pub const PEER_INFO_SIZE: usize = 8192;
pub const PEER_INFO_TYPE_ADB_RSA_PUB_KEY: u8 = 0;
pub const PEER_INFO_TYPE_ADB_DEVICE_GUID: u8 = 1;

// Standard ADB wire commands (little-endian ASCII)
pub const A_CNXN: u32 = u32::from_le_bytes(*b"CNXN");
pub const A_OPEN: u32 = 0x4e45_504f;
pub const A_OKAY: u32 = 0x5941_4b4f;
pub const A_CLSE: u32 = 0x4553_4c43;
pub const A_WRTE: u32 = 0x4554_5257;
pub const A_STLS: u32 = 0x534c_5453;
pub const ADB_PROTOCOL_VERSION: u32 = 0x0100_0001;
pub const ADB_MAX_DATA: u32 = 1024 * 1024;
pub const ADB_IO_TIMEOUT: Duration = Duration::from_secs(15);
pub const ADB_SHELL_MAX_STDOUT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingPacketHeader {
    pub version: u8,
    pub msg_type: u8,
    pub payload_size: u32,
}

impl PairingPacketHeader {
    pub fn encode(&self) -> [u8; PAIRING_PACKET_HEADER_LEN] {
        let mut out = [0u8; PAIRING_PACKET_HEADER_LEN];
        out[0] = self.version;
        out[1] = self.msg_type;
        out[2..6].copy_from_slice(&self.payload_size.to_be_bytes());
        out
    }

    pub fn decode(raw: &[u8; PAIRING_PACKET_HEADER_LEN]) -> Result<Self, AdbError> {
        let version = raw[0];
        if version != PAIRING_HEADER_VERSION {
            return Err(AdbError::Protocol(format!(
                "unsupported ADB pairing header version {version}"
            )));
        }
        Ok(Self {
            version,
            msg_type: raw[1],
            payload_size: u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]),
        })
    }
}

/// Result returned when `_adb-tls-pairing._tcp` completes successfully.
#[derive(Debug, Clone)]
pub struct AdbPairingResult {
    pub peer_device_guid: String,
}

/// Custom TLS 1.3 verifier for Android `adbd` self-signed certificates.
/// Security for pairing is bound via TLS 1.3 EKM (`"adb-label\0"`) fed into SPAKE25519;
/// security for connect is enforced by `adbd` verifying our paired RSA-2048 client certificate.
#[derive(Debug)]
struct AdbdSelfSignedVerifier {
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for AdbdSelfSignedVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::General("ADB wireless requires TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub fn build_adb_tls13_client_config(
    keypair: &AdbRsaKeypair,
) -> Result<Arc<ClientConfig>, AdbError> {
    let provider = Arc::new(default_provider());
    let (cert, key) = keypair.to_tls_identity()?;
    let verifier = Arc::new(AdbdSelfSignedVerifier {
        provider: Arc::clone(&provider),
    });
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|e| AdbError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert], key)
        .map_err(|e| AdbError::Tls(e.to_string()))?;
    Ok(Arc::new(cfg))
}

/// Pair with Android's Wireless Debugging pairing port (`_adb-tls-pairing._tcp`) using
/// TLS 1.3 EKM (`"adb-label\0"`), BoringSSL `spake25519`, and AES-128-GCM `PeerInfo` exchange.
pub async fn pair_wireless_adb(
    addr: SocketAddr,
    pairing_code: &str,
    keypair: &AdbRsaKeypair,
    client_label: &str,
) -> Result<AdbPairingResult, AdbError> {
    if addr.port() == 0 || !crate::discovery::is_safe_adb_target_ip(addr.ip(), true) {
        return Err(AdbError::Protocol(format!(
            "refused unsafe wireless ADB pairing target '{addr}'"
        )));
    }
    let pin = pairing_code.trim();
    if pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AdbError::Protocol(
            "wireless ADB pairing code must be 6 ASCII digits".into(),
        ));
    }

    let cfg = build_adb_tls13_client_config(keypair)?;
    tokio::time::timeout(ADB_IO_TIMEOUT, async {
        let tcp = TcpStream::connect(addr).await?;
        let _ = tcp.set_nodelay(true);
        let server_name =
            ServerName::try_from("localhost").map_err(|e| AdbError::Tls(e.to_string()))?;
        let mut tls = TlsConnector::from(cfg)
            .connect(server_name, tcp)
            .await
            .map_err(|e| AdbError::Tls(format!("ADB pairing TLS 1.3 handshake failed: {e}")))?;

        // Export 64-byte keying material with exact AOSP label `"adb-label\0"`
        let mut ekm = Zeroizing::new([0u8; ADB_TLS_EKM_LEN]);
        tls.get_ref()
            .1
            .export_keying_material(ekm.as_mut_slice(), ADB_TLS_EKM_LABEL, None)
            .map_err(|e| AdbError::Tls(format!("ADB TLS EKM export failed: {e}")))?;

        // Combine pairing PIN + EKM as BoringSSL SPAKE2 password material
        let mut password_material = Zeroizing::new(Vec::with_capacity(pin.len() + ADB_TLS_EKM_LEN));
        password_material.extend_from_slice(pin.as_bytes());
        password_material.extend_from_slice(ekm.as_slice());

        let mut spake = BoringSslSpake2::new_adb_client();
        let my_spake_msg = spake.generate_msg(&password_material)?;

        // Step 1: Send SPAKE2_MSG
        write_pairing_packet(&mut tls, PAIRING_TYPE_SPAKE2_MSG, &my_spake_msg).await?;
        let (hdr, peer_spake_msg) = read_pairing_packet(&mut tls, 64).await?;
        if hdr.msg_type != PAIRING_TYPE_SPAKE2_MSG {
            return Err(AdbError::Protocol(format!(
                "expected SPAKE2_MSG (0), got {}",
                hdr.msg_type
            )));
        }

        let shared_key = spake.process_msg(&peer_spake_msg)?;
        let mut cipher = AdbPairingCipher::from_spake2_key(shared_key.as_slice());

        // Step 2: Encrypt & exchange 8192-byte PeerInfo (carrying our ADB RSA-2048 public key)
        let adb_pubkey = keypair.encode_android_adb_pubkey(client_label)?;
        let mut peer_info = vec![0u8; PEER_INFO_SIZE];
        peer_info[0] = PEER_INFO_TYPE_ADB_RSA_PUB_KEY;
        let copy_len = adb_pubkey.len().min(PEER_INFO_SIZE - 1);
        peer_info[1..1 + copy_len].copy_from_slice(&adb_pubkey[..copy_len]);
        let enc_peer_info = cipher.encrypt(&peer_info)?;
        write_pairing_packet(&mut tls, PAIRING_TYPE_PEER_INFO, &enc_peer_info).await?;

        let (peer_hdr, enc_remote_info) =
            read_pairing_packet(&mut tls, PEER_INFO_SIZE + 64).await?;
        if peer_hdr.msg_type != PAIRING_TYPE_PEER_INFO {
            return Err(AdbError::Protocol(format!(
                "expected PEER_INFO (1), got {}",
                peer_hdr.msg_type
            )));
        }
        let dec_remote_info = cipher.decrypt(&enc_remote_info)?;
        if dec_remote_info.is_empty() {
            return Err(AdbError::Protocol("empty decrypted PeerInfo".into()));
        }
        let guid_slice = &dec_remote_info[1..];
        let nul_pos = guid_slice
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(guid_slice.len());
        let peer_device_guid = String::from_utf8_lossy(&guid_slice[..nul_pos]).into_owned();

        Ok(AdbPairingResult { peer_device_guid })
    })
    .await
    .map_err(|_| AdbError::Protocol("wireless ADB pairing timed out".into()))?
}

pub async fn write_pairing_packet<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg_type: u8,
    payload: &[u8],
) -> Result<(), AdbError> {
    let hdr = PairingPacketHeader {
        version: PAIRING_HEADER_VERSION,
        msg_type,
        payload_size: payload.len() as u32,
    };
    writer.write_all(&hdr.encode()).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_pairing_packet<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_payload: usize,
) -> Result<(PairingPacketHeader, Vec<u8>), AdbError> {
    let mut raw = [0u8; PAIRING_PACKET_HEADER_LEN];
    reader.read_exact(&mut raw).await?;
    let hdr = PairingPacketHeader::decode(&raw)?;
    if hdr.payload_size as usize > max_payload {
        return Err(AdbError::Protocol(format!(
            "ADB pairing payload {} exceeds max {max_payload}",
            hdr.payload_size
        )));
    }
    let mut payload = vec![0u8; hdr.payload_size as usize];
    reader.read_exact(&mut payload).await?;
    Ok((hdr, payload))
}

// ---- ADB Wire Packet & Shell Execution over `_adb-tls-connect._tcp` ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbWirePacket {
    pub command: u32,
    pub arg0: u32,
    pub arg1: u32,
    pub data: Vec<u8>,
}

impl AdbWirePacket {
    pub const HEADER_LEN: usize = 24;

    pub fn new(command: u32, arg0: u32, arg1: u32, data: Vec<u8>) -> Self {
        Self {
            command,
            arg0,
            arg1,
            data,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let checksum: u32 = self
            .data
            .iter()
            .fold(0u32, |acc, &b| acc.wrapping_add(u32::from(b)));
        let magic = self.command ^ 0xffff_ffff;
        let mut out = Vec::with_capacity(Self::HEADER_LEN + self.data.len());
        out.extend_from_slice(&self.command.to_le_bytes());
        out.extend_from_slice(&self.arg0.to_le_bytes());
        out.extend_from_slice(&self.arg1.to_le_bytes());
        out.extend_from_slice(&(self.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&checksum.to_le_bytes());
        out.extend_from_slice(&magic.to_le_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    pub async fn read_from<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Self, AdbError> {
        let mut hdr = [0u8; Self::HEADER_LEN];
        reader.read_exact(&mut hdr).await?;
        let command = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let arg0 = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let arg1 = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
        let data_len = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
        let magic = u32::from_le_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
        if magic != (command ^ 0xffff_ffff) {
            return Err(AdbError::Protocol("invalid ADB packet magic".into()));
        }
        if data_len > ADB_MAX_DATA as usize {
            return Err(AdbError::Protocol(format!(
                "ADB packet payload {data_len} exceeds max {ADB_MAX_DATA}"
            )));
        }
        let mut data = vec![0u8; data_len];
        reader.read_exact(&mut data).await?;
        Ok(Self {
            command,
            arg0,
            arg1,
            data,
        })
    }
}

// Unlike the pairing socket, the connect socket starts with an ADB transport
// negotiation. Only the host banner and the two STLS frames precede TLS.
const A_STLS_VERSION: u32 = 0x0100_0000;

async fn negotiate_stls<S: AsyncRead + AsyncWrite + Unpin>(io: &mut S) -> Result<(), AdbError> {
    let banner = AdbWirePacket::new(
        A_CNXN,
        ADB_PROTOCOL_VERSION,
        ADB_MAX_DATA,
        b"host::features=shell_v2,cmd\0".to_vec(),
    );
    io.write_all(&banner.encode()).await?;
    io.flush().await?;

    let request = AdbWirePacket::read_from(io).await.map_err(|e| {
        AdbError::Protocol(format!(
            "ADB STLS negotiation failed; check the wireless debugging connection port: {e}"
        ))
    })?;
    if request.command != A_STLS
        || request.arg0 != A_STLS_VERSION
        || request.arg1 != 0
        || !request.data.is_empty()
    {
        return Err(AdbError::Protocol(
            "expected ADB STLS v1 on the wireless debugging connection port".into(),
        ));
    }
    io.write_all(&AdbWirePacket::new(A_STLS, A_STLS_VERSION, 0, Vec::new()).encode())
        .await?;
    io.flush().await?;
    Ok(())
}

/// Connect to an already-paired Android device's `_adb-tls-connect._tcp` TLS port and execute a
/// shell command (used to launch `app_process` for PrismLink's Tier 1 privileged daemon).
pub async fn run_wireless_adb_shell(
    addr: SocketAddr,
    keypair: &AdbRsaKeypair,
    shell_cmd: &str,
) -> Result<String, AdbError> {
    if addr.port() == 0 || !crate::discovery::is_safe_adb_target_ip(addr.ip(), true) {
        return Err(AdbError::Protocol(format!(
            "refused unsafe wireless ADB target '{addr}'"
        )));
    }
    let cfg = build_adb_tls13_client_config(keypair)?;
    tokio::time::timeout(ADB_IO_TIMEOUT, async {
        let mut tcp = TcpStream::connect(addr).await?;
        let _ = tcp.set_nodelay(true);
        negotiate_stls(&mut tcp).await?;
        let server_name =
            ServerName::try_from("localhost").map_err(|e| AdbError::Tls(e.to_string()))?;
        let mut tls = TlsConnector::from(cfg)
            .connect(server_name, tcp)
            .await
            .map_err(|e| AdbError::Tls(format!("ADB connect TLS 1.3 handshake failed: {e}")))?;

        // adbd sends the authenticated CNXN after TLS. Never retry in cleartext.
        let resp = AdbWirePacket::read_from(&mut tls).await.map_err(|e| {
            AdbError::Protocol(format!(
                "ADB post-TLS CNXN failed; check device pairing: {e}"
            ))
        })?;
        if resp.command != A_CNXN {
            return Err(AdbError::Protocol(format!(
                "expected ADB CNXN response, got 0x{:08x}",
                resp.command
            )));
        }

        // Open shell:<cmd>\0
        let local_id = 1u32;
        let mut dest = format!("shell:{shell_cmd}").into_bytes();
        dest.push(0);
        let open = AdbWirePacket::new(A_OPEN, local_id, 0, dest);
        tls.write_all(&open.encode()).await?;
        tls.flush().await?;

        let mut remote_id = 0u32;
        let mut opened_ok = false;
        let mut stdout = Vec::new();
        loop {
            let pkt = AdbWirePacket::read_from(&mut tls).await?;
            match pkt.command {
                A_OKAY if pkt.arg1 == local_id => {
                    remote_id = pkt.arg0;
                    opened_ok = true;
                }
                A_WRTE if pkt.arg1 == local_id => {
                    remote_id = pkt.arg0;
                    opened_ok = true;
                    let remain = ADB_SHELL_MAX_STDOUT_BYTES.saturating_sub(stdout.len());
                    if remain > 0 {
                        let take = pkt.data.len().min(remain);
                        stdout.extend_from_slice(&pkt.data[..take]);
                    }
                    let okay = AdbWirePacket::new(A_OKAY, local_id, remote_id, Vec::new());
                    tls.write_all(&okay.encode()).await?;
                    tls.flush().await?;
                }
                A_CLSE if pkt.arg1 == local_id => {
                    let clse = AdbWirePacket::new(A_CLSE, local_id, remote_id, Vec::new());
                    let _ = tls.write_all(&clse.encode()).await;
                    let _ = tls.flush().await;
                    if !opened_ok {
                        return Err(AdbError::Protocol(
                            "adbd rejected shell stream (CLSE before OKAY)".into(),
                        ));
                    }
                    break;
                }
                _ => {}
            }
        }

        Ok(String::from_utf8_lossy(&stdout).into_owned())
    })
    .await
    .map_err(|_| AdbError::Protocol("wireless ADB shell command timed out".into()))?
}

/// Build the exact `app_process` command launching PrismLink's thin Tier 1 privileged daemon
/// inside the Android APK DEX (validating `binder_token` to strictly prevent shell injection).
pub fn build_privileged_daemon_launch_cmd(
    apk_path: &str,
    package_name: &str,
    binder_token: &str,
) -> Result<String, AdbError> {
    let valid_token = !binder_token.is_empty()
        && binder_token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid_token {
        return Err(AdbError::Protocol(
            "binder_token must be non-empty alphanumeric/dash/underscore".into(),
        ));
    }
    let valid_pkg = package_name == "com.crackrammer.prismlink";
    if !valid_pkg {
        return Err(AdbError::Protocol(
            "invalid Android package_name (must be com.crackrammer.prismlink)".into(),
        ));
    }
    // Android 11–16 randomized APK paths look like `/data/app/~~abc==/com.crackrammer.prismlink-xyz==/base.apk`.
    // Restrict strictly to PrismLink's own installed `/data/app/.../com.crackrammer.prismlink.../base.apk`
    // (forbidding arbitrary 3rd-party APKs, `/data/local/tmp/...`, `..`, and `:`).
    let belongs_to_pkg = apk_path.split('/').any(|seg| {
        seg == package_name
            || seg
                .strip_prefix(package_name)
                .is_some_and(|rest| rest.starts_with('-'))
    });
    let valid_apk = apk_path.starts_with("/data/app/")
        && apk_path.ends_with(".apk")
        && belongs_to_pkg
        && !apk_path.contains("..")
        && apk_path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | '=' | '~'));
    if !valid_apk {
        return Err(AdbError::Protocol(
            "invalid APK path for app_process launch (must belong to com.crackrammer.prismlink under /data/app/)"
                .into(),
        ));
    }
    // ADB closes the PTY as soon as the parent shell exits. Ignore SIGHUP
    // before forking so the child survives even if nohup has not run yet.
    Ok(format!(
        "trap '' HUP; nohup sh -c 'CLASSPATH={apk_path} app_process /system/bin com.crackrammer.prismlink.daemon.PrivilegedMain --package {package_name} --token {binder_token}' </dev/null >/dev/null 2>&1 &"
    ))
}

/// Parse `pm path com.crackrammer.prismlink` stdout and extract the validated base APK path.
pub fn parse_pm_path_for_prismlink(stdout: &str) -> Result<String, AdbError> {
    for line in stdout.lines() {
        let Some(raw) = line.trim().strip_prefix("package:") else {
            continue;
        };
        let path = raw.trim();
        if path.ends_with("/base.apk")
            && build_privileged_daemon_launch_cmd(path, "com.crackrammer.prismlink", "probe")
                .is_ok()
        {
            return Ok(path.to_owned());
        }
    }
    for line in stdout.lines() {
        let Some(raw) = line.trim().strip_prefix("package:") else {
            continue;
        };
        let path = raw.trim();
        if build_privileged_daemon_launch_cmd(path, "com.crackrammer.prismlink", "probe").is_ok() {
            return Ok(path.to_owned());
        }
    }
    Err(AdbError::Protocol(
        "could not resolve installed com.crackrammer.prismlink APK path on Android device".into(),
    ))
}

/// Resolve PrismLink's installed APK path directly on the target Android device over Wireless ADB.
pub async fn resolve_prismlink_apk_path_over_adb(
    addr: SocketAddr,
    keypair: &AdbRsaKeypair,
) -> Result<String, AdbError> {
    let stdout = run_wireless_adb_shell(addr, keypair, "pm path com.crackrammer.prismlink").await?;
    parse_pm_path_for_prismlink(&stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connect_rejects_downgrade_and_malformed_upgrade_without_sending_more_data() {
        for response in [
            AdbWirePacket::new(
                A_CNXN,
                ADB_PROTOCOL_VERSION,
                ADB_MAX_DATA,
                b"device::\0".to_vec(),
            ),
            AdbWirePacket::new(A_STLS, 0, 0, vec![]),
            AdbWirePacket::new(A_STLS, A_STLS_VERSION, 1, vec![]),
            AdbWirePacket::new(A_STLS, A_STLS_VERSION, 0, vec![0]),
        ] {
            let (mut host, mut daemon) = tokio::io::duplex(256);
            daemon.write_all(&response.encode()).await.unwrap();
            assert!(matches!(
                negotiate_stls(&mut host).await,
                Err(AdbError::Protocol(_))
            ));
            drop(host);
            assert_eq!(
                AdbWirePacket::read_from(&mut daemon).await.unwrap().command,
                A_CNXN
            );
            let mut extra = Vec::new();
            assert_eq!(daemon.read_to_end(&mut extra).await.unwrap(), 0);
        }
    }
}
