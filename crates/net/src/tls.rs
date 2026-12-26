use std::net::IpAddr;
use std::sync::Arc;

use prismlink_protocol::{
    ALPN_BULK_V2, ALPN_CONTROL_V2, IdentityKeypair, NodeId, TLS_EKM_CONTEXT, TLS_EKM_LABEL,
    TLS_EKM_LEN, UdpSessionSecrets,
};
use rcgen::{
    CertificateParams, DistinguishedName, DnType, Ia5String, KeyPair, PKCS_ECDSA_P256_SHA256,
    PKCS_ED25519, SanType,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::ring::default_provider;
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, ConnectionCommon, DigitallySignedStruct, DistinguishedName as RustlsDn,
    Error as RustlsError, ServerConfig, SignatureScheme, version::TLS13,
};
use x509_parser::oid_registry::OID_SIG_ED25519;
use x509_parser::prelude::FromDer;
use zeroize::Zeroizing;

use crate::NetError;

/// Peer Ed25519 certificate pinning / TOFU policy for TLS 1.3 mutual authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerTrustPolicy {
    /// Require the peer certificate's Ed25519 public key to hash to this exact `NodeId`.
    Pinned(NodeId),
    /// Allow any valid self-signed Ed25519 leaf certificate during initial TOFU pairing or
    /// Tailscale `WhoIs` authorization (the upper handshake still verifies PIN/WhoIs + Ed25519 key).
    TofuOrAppAuth,
}

/// Generate a self-signed Ed25519 X.509 certificate + private key DER directly from `IdentityKeypair`.
pub fn generate_ed25519_tls_identity(
    identity: &IdentityKeypair,
) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), NetError> {
    let pkcs8_der = identity.to_pkcs8_der();
    let pkcs8_key_der = PrivatePkcs8KeyDer::from(pkcs8_der.as_slice().to_vec());
    let key_pair = KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8_key_der, &PKCS_ED25519)
        .map_err(|e| NetError::Tls(format!("rcgen Ed25519 keypair import failed: {e}")))?;

    let mut params = CertificateParams::new(vec![
        format!("{}.prismlink.internal", identity.node_id()),
        "localhost".to_owned(),
    ])
    .map_err(|e| NetError::Tls(format!("rcgen certificate params failed: {e}")))?;

    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, identity.node_id().to_string());
    params.distinguished_name = dn;

    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| NetError::Tls(format!("rcgen self-signed cert generation failed: {e}")))?;

    Ok((
        cert.der().clone().into_owned(),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8_der.as_slice().to_vec())),
    ))
}

fn encode_pem_block(label: &str, der: &[u8]) -> String {
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::with_capacity(der.len().div_ceil(3) * 4);
    for chunk in der.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        b64.push(B64[((n >> 18) & 0x3F) as usize] as char);
        b64.push(B64[((n >> 12) & 0x3F) as usize] as char);
        b64.push(if chunk.len() > 1 {
            B64[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        b64.push(if chunk.len() > 2 {
            B64[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    let mut pem = String::with_capacity(b64.len() + 96);
    pem.push_str("-----BEGIN ");
    pem.push_str(label);
    pem.push_str("-----\n");
    for line in b64.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(line).unwrap_or(""));
        pem.push('\n');
    }
    pem.push_str("-----END ");
    pem.push_str(label);
    pem.push_str("-----\n");
    pem
}

/// Generate a self-signed ECDSA P-256 certificate + PKCS#8 key PEM pair for the built-in WebRTC
/// HTTPS portal (`str0m` Web portal), binding DNS names and LAN/Tailscale IP SANs (`M-1`).
pub fn generate_self_signed_web_tls_pem(
    san_names: &[String],
    san_ips: &[IpAddr],
) -> Result<(String, String), NetError> {
    let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|e| NetError::Tls(format!("rcgen ECDSA P-256 keygen failed: {e}")))?;
    let mut params = CertificateParams::new(Vec::<String>::new())
        .map_err(|e| NetError::Tls(format!("rcgen certificate params failed: {e}")))?;
    for name in san_names {
        let trimmed = name.trim();
        if !trimmed.is_empty()
            && let Ok(ia5) = Ia5String::try_from(trimmed.to_owned())
        {
            let san = SanType::DnsName(ia5);
            if !params.subject_alt_names.contains(&san) {
                params.subject_alt_names.push(san);
            }
        }
    }
    for &ip in san_ips {
        let san = SanType::IpAddress(ip);
        if !params.subject_alt_names.contains(&san) {
            params.subject_alt_names.push(san);
        }
    }
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "PrismLink Web Portal");
    params.distinguished_name = dn;
    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| NetError::Tls(format!("rcgen Web TLS self-sign failed: {e}")))?;
    let cert_pem = encode_pem_block("CERTIFICATE", cert.der().as_ref());
    let key_pem = encode_pem_block("PRIVATE KEY", &key_pair.serialize_der());
    Ok((cert_pem, key_pem))
}

/// Extract the raw 32-byte Ed25519 public key and `NodeId` from a peer's X.509 DER certificate.
pub fn extract_peer_ed25519_identity(
    cert_der: &CertificateDer<'_>,
) -> Result<([u8; 32], NodeId), NetError> {
    let (rem, cert) = x509_parser::certificate::X509Certificate::from_der(cert_der.as_ref())
        .map_err(|e| NetError::Certificate(format!("invalid X.509 DER: {e}")))?;
    if !rem.is_empty() {
        return Err(NetError::Certificate(format!(
            "X.509 DER contains {} trailing bytes",
            rem.len()
        )));
    }
    let spki = cert.public_key();
    if spki.algorithm.algorithm != OID_SIG_ED25519 {
        return Err(NetError::Certificate(format!(
            "expected Ed25519 SPKI OID, got {}",
            spki.algorithm.algorithm
        )));
    }
    if spki.subject_public_key.unused_bits != 0 {
        return Err(NetError::Certificate(
            "Ed25519 SPKI BIT STRING must have 0 unused bits".into(),
        ));
    }
    let raw_key = spki.subject_public_key.data.as_ref();
    if raw_key.len() != 32 {
        return Err(NetError::Certificate(format!(
            "Ed25519 SPKI key must be 32 bytes, got {}",
            raw_key.len()
        )));
    }
    let mut pubkey = [0u8; 32];
    pubkey.copy_from_slice(raw_key);
    let node_id = NodeId::from_ed25519_pubkey(&pubkey);
    Ok((pubkey, node_id))
}

/// Export bidirectional UDP `AES-128-GCM` session keys (`c2s_key`, `s2c_key`, directional salts)
/// and 64-bit `SessionID` from an established TLS 1.3 connection via RFC 5705 `export_keying_material`.
pub fn export_udp_session_secrets<T>(
    conn: &ConnectionCommon<T>,
) -> Result<UdpSessionSecrets, NetError> {
    let mut ekm = Zeroizing::new([0u8; TLS_EKM_LEN]);
    conn.export_keying_material(ekm.as_mut_slice(), TLS_EKM_LABEL, Some(TLS_EKM_CONTEXT))
        .map_err(|e| NetError::Tls(format!("RFC 5705 export_keying_material failed: {e}")))?;
    let secrets = UdpSessionSecrets::from_ekm(ekm.as_slice())?;
    Ok(secrets)
}

/// Export the 32-byte RFC 5705 TLS 1.3 channel binding used by SPAKE25519 PIN PAKE pairing.
pub fn export_pake_channel_binding<T>(
    conn: &ConnectionCommon<T>,
) -> Result<Zeroizing<[u8; prismlink_protocol::PRISMLINK_PAKE_EKM_LEN]>, NetError> {
    let mut ekm = Zeroizing::new([0u8; prismlink_protocol::PRISMLINK_PAKE_EKM_LEN]);
    conn.export_keying_material(
        ekm.as_mut_slice(),
        prismlink_protocol::PRISMLINK_PAKE_EKM_LABEL,
        Some(prismlink_protocol::PRISMLINK_PAKE_EKM_CONTEXT),
    )
    .map_err(|e| NetError::Tls(format!("RFC 5705 PAKE export_keying_material failed: {e}")))?;
    Ok(ekm)
}

#[derive(Debug)]
struct Ed25519CertVerifier {
    policy: PeerTrustPolicy,
    provider: Arc<CryptoProvider>,
}

impl Ed25519CertVerifier {
    fn new(policy: PeerTrustPolicy, provider: Arc<CryptoProvider>) -> Self {
        Self { policy, provider }
    }

    fn verify_ed25519_leaf(&self, end_entity: &CertificateDer<'_>) -> Result<(), RustlsError> {
        let (_pubkey, node_id) = extract_peer_ed25519_identity(end_entity)
            .map_err(|e| RustlsError::General(e.to_string()))?;
        if let PeerTrustPolicy::Pinned(expected) = &self.policy
            && &node_id != expected
        {
            return Err(RustlsError::General(format!(
                "[ERR_IDENTITY_MISMATCH] peer NodeId mismatch: expected {expected}, got {node_id}"
            )));
        }
        Ok(())
    }
}

impl ServerCertVerifier for Ed25519CertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        self.verify_ed25519_leaf(end_entity)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::General(
            "TLS 1.2 is disabled in PrismLink".into(),
        ))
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
        vec![SignatureScheme::ED25519]
    }
}

impl ClientCertVerifier for Ed25519CertVerifier {
    fn root_hint_subjects(&self) -> &[RustlsDn] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, RustlsError> {
        self.verify_ed25519_leaf(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::General(
            "TLS 1.2 is disabled in PrismLink".into(),
        ))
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
        vec![SignatureScheme::ED25519]
    }
}

/// Negotiated TLS 1.3 ALPN route on PrismLink's unified TCP listener port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlpnRoute {
    /// Persistent Control Plane + PluginBus (`ALPN: "prismlink-ctrl/2"`).
    ControlV2,
    /// On-demand parallel high-speed bulk transfer stream (`ALPN: "prismlink-bulk/2"`).
    BulkV2,
    /// No ALPN negotiated (legacy / raw media session fallback).
    LegacyOrNone,
}

/// Classify the negotiated TLS 1.3 ALPN byte slice into a PrismLink route.
pub fn negotiated_alpn_route(alpn: Option<&[u8]>) -> AlpnRoute {
    match alpn {
        Some(proto) if proto == ALPN_CONTROL_V2 => AlpnRoute::ControlV2,
        Some(proto) if proto == ALPN_BULK_V2 => AlpnRoute::BulkV2,
        _ => AlpnRoute::LegacyOrNone,
    }
}

/// Build a strict TLS 1.3 `ServerConfig` enforcing mutual Ed25519 client certificate auth.
pub fn build_tls13_server_config(
    host_identity: &IdentityKeypair,
    client_policy: PeerTrustPolicy,
) -> Result<Arc<ServerConfig>, NetError> {
    build_tls13_server_config_with_alpn(host_identity, client_policy, &[])
}

/// Build a strict TLS 1.3 `ServerConfig` with explicit ALPN protocol advertisement.
pub fn build_tls13_server_config_with_alpn(
    host_identity: &IdentityKeypair,
    client_policy: PeerTrustPolicy,
    alpn_protocols: &[&[u8]],
) -> Result<Arc<ServerConfig>, NetError> {
    let provider = Arc::new(default_provider());
    let (cert, key) = generate_ed25519_tls_identity(host_identity)?;
    let verifier = Arc::new(Ed25519CertVerifier::new(client_policy, provider.clone()));

    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![cert], key)
        .map_err(|e| NetError::Tls(e.to_string()))?;
    config.alpn_protocols = alpn_protocols.iter().map(|p| p.to_vec()).collect();

    Ok(Arc::new(config))
}

/// Build the unified PrismLink 2.0 single-port TLS 1.3 `ServerConfig` advertising both
/// `prismlink-ctrl/2` and `prismlink-bulk/2` ALPN routes.
pub fn build_v2_server_config(
    device_identity: &IdentityKeypair,
    peer_policy: PeerTrustPolicy,
) -> Result<Arc<ServerConfig>, NetError> {
    build_tls13_server_config_with_alpn(
        device_identity,
        peer_policy,
        &[ALPN_CONTROL_V2, ALPN_BULK_V2],
    )
}

/// Build a strict TLS 1.3 `ClientConfig` presenting the Client's Ed25519 certificate and
/// verifying the Host's Ed25519 identity (`Pinned(host_id)` or `TofuOrAppAuth`).
pub fn build_tls13_client_config(
    client_identity: &IdentityKeypair,
    host_policy: PeerTrustPolicy,
) -> Result<Arc<ClientConfig>, NetError> {
    build_tls13_client_config_with_alpn(client_identity, host_policy, &[])
}

/// Build a strict TLS 1.3 `ClientConfig` with explicit ALPN protocol selection.
pub fn build_tls13_client_config_with_alpn(
    client_identity: &IdentityKeypair,
    host_policy: PeerTrustPolicy,
    alpn_protocols: &[&[u8]],
) -> Result<Arc<ClientConfig>, NetError> {
    let provider = Arc::new(default_provider());
    let (cert, key) = generate_ed25519_tls_identity(client_identity)?;
    let verifier = Arc::new(Ed25519CertVerifier::new(host_policy, provider.clone()));

    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert], key)
        .map_err(|e| NetError::Tls(e.to_string()))?;
    config.alpn_protocols = alpn_protocols.iter().map(|p| p.to_vec()).collect();

    Ok(Arc::new(config))
}

/// Build a PrismLink 2.0 Control Plane TLS 1.3 `ClientConfig` (`ALPN: "prismlink-ctrl/2"`).
pub fn build_v2_control_client_config(
    device_identity: &IdentityKeypair,
    peer_policy: PeerTrustPolicy,
) -> Result<Arc<ClientConfig>, NetError> {
    build_tls13_client_config_with_alpn(device_identity, peer_policy, &[ALPN_CONTROL_V2])
}

/// Build a PrismLink 2.0 Parallel Bulk Stream TLS 1.3 `ClientConfig` (`ALPN: "prismlink-bulk/2"`).
pub fn build_v2_bulk_client_config(
    device_identity: &IdentityKeypair,
    peer_policy: PeerTrustPolicy,
) -> Result<Arc<ClientConfig>, NetError> {
    build_tls13_client_config_with_alpn(device_identity, peer_policy, &[ALPN_BULK_V2])
}
