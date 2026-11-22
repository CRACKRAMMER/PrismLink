use std::sync::Arc;

use prismlink_protocol::{
    IdentityKeypair, NodeId, TLS_EKM_CONTEXT, TLS_EKM_LABEL, TLS_EKM_LEN, UdpSessionSecrets,
};
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_ED25519};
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
    let pkcs8_key_der = PrivatePkcs8KeyDer::from(pkcs8_der.clone());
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
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8_der)),
    ))
}

/// Extract the raw 32-byte Ed25519 public key and `NodeId` from a peer's X.509 DER certificate.
pub fn extract_peer_ed25519_identity(
    cert_der: &CertificateDer<'_>,
) -> Result<([u8; 32], NodeId), NetError> {
    let (_, cert) = x509_parser::certificate::X509Certificate::from_der(cert_der.as_ref())
        .map_err(|e| NetError::Certificate(format!("invalid X.509 DER: {e}")))?;
    let spki = cert.public_key();
    if spki.algorithm.algorithm != OID_SIG_ED25519 {
        return Err(NetError::Certificate(format!(
            "expected Ed25519 SPKI OID, got {}",
            spki.algorithm.algorithm
        )));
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
    let mut ekm = [0u8; TLS_EKM_LEN];
    conn.export_keying_material(&mut ekm, TLS_EKM_LABEL, Some(TLS_EKM_CONTEXT))
        .map_err(|e| NetError::Tls(format!("RFC 5705 export_keying_material failed: {e}")))?;
    let secrets = UdpSessionSecrets::from_ekm(&ekm)?;
    Ok(secrets)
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
                "peer NodeId mismatch: expected {expected}, got {node_id}"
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

/// Build a strict TLS 1.3 `ServerConfig` enforcing mutual Ed25519 client certificate auth.
pub fn build_tls13_server_config(
    host_identity: &IdentityKeypair,
    client_policy: PeerTrustPolicy,
) -> Result<Arc<ServerConfig>, NetError> {
    let provider = Arc::new(default_provider());
    let (cert, key) = generate_ed25519_tls_identity(host_identity)?;
    let verifier = Arc::new(Ed25519CertVerifier::new(client_policy, provider.clone()));

    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![cert], key)
        .map_err(|e| NetError::Tls(e.to_string()))?;

    Ok(Arc::new(config))
}

/// Build a strict TLS 1.3 `ClientConfig` presenting the Client's Ed25519 certificate and
/// verifying the Host's Ed25519 identity (`Pinned(host_id)` or `TofuOrAppAuth`).
pub fn build_tls13_client_config(
    client_identity: &IdentityKeypair,
    host_policy: PeerTrustPolicy,
) -> Result<Arc<ClientConfig>, NetError> {
    let provider = Arc::new(default_provider());
    let (cert, key) = generate_ed25519_tls_identity(client_identity)?;
    let verifier = Arc::new(Ed25519CertVerifier::new(host_policy, provider.clone()));

    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert], key)
        .map_err(|e| NetError::Tls(e.to_string()))?;

    Ok(Arc::new(config))
}
