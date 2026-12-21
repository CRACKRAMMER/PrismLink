use std::fmt;
use std::str::FromStr;

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::Zeroizing;

use crate::ProtocolError;

/// Global IP-independent identity derived as `BLAKE3(ed25519_pubkey)[0..16]`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId([u8; 16]);

/// Unified PrismLink 2.0 device identity (identical wire representation to `NodeId`).
pub type DeviceId = NodeId;

/// Deterministic tie-breaker for simultaneous bidirectional persistent control-plane connections:
/// when two devices dial each other at the same time, the connection whose initiator has the
/// lexicographically greater `DeviceId` is kept, and the reverse connection closes gracefully
/// with `PEER_WELCOME_STATUS_DUPLICATE_KEEP_REVERSE`.
pub fn prefers_outbound_over_inbound(local: DeviceId, remote: DeviceId) -> bool {
    local.as_bytes() > remote.as_bytes()
}

impl NodeId {
    pub const LEN: usize = 16;

    pub fn from_ed25519_pubkey(pubkey: &[u8; 32]) -> Self {
        let hash = blake3::hash(pubkey);
        let mut id = [0u8; 16];
        id.copy_from_slice(&hash.as_bytes()[..16]);
        Self(id)
    }

    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn try_from_slice(slice: &[u8]) -> Result<Self, ProtocolError> {
        if slice.len() != Self::LEN {
            return Err(ProtocolError::InvalidIdentity(format!(
                "NodeId must be {} bytes, got {}",
                Self::LEN,
                slice.len()
            )));
        }
        let mut id = [0u8; 16];
        id.copy_from_slice(slice);
        Ok(Self(id))
    }

    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Short human-readable pairing fingerprint (`XXXX-XXXX`).
    pub fn short_fingerprint(&self) -> String {
        format!(
            "{:02X}{:02X}-{:02X}{:02X}",
            self.0[0], self.0[1], self.0[2], self.0[3]
        )
    }

    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(32);
        for b in &self.0 {
            use fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pl-{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}",
            self.0[0],
            self.0[1],
            self.0[2],
            self.0[3],
            self.0[4],
            self.0[5],
            self.0[6],
            self.0[7],
            self.0[8],
            self.0[9],
            self.0[10],
            self.0[11],
            self.0[12],
            self.0[13],
            self.0[14],
            self.0[15],
        )
    }
}

impl fmt::Debug for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NodeId({self})")
    }
}

impl FromStr for NodeId {
    type Err = ProtocolError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let stripped = s.strip_prefix("pl-").unwrap_or(s).replace('-', "");
        if stripped.len() != 32 {
            return Err(ProtocolError::InvalidIdentity(format!(
                "invalid NodeId string '{s}'"
            )));
        }
        let mut out = [0u8; 16];
        for (i, chunk) in stripped.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let hex_str = std::str::from_utf8(chunk)
                .map_err(|e| ProtocolError::InvalidIdentity(e.to_string()))?;
            out[i] = u8::from_str_radix(hex_str, 16)
                .map_err(|e| ProtocolError::InvalidIdentity(e.to_string()))?;
        }
        Ok(Self(out))
    }
}

impl Serialize for NodeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for NodeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        NodeId::from_str(&s).map_err(serde::de::Error::custom)
    }
}

/// Persistent Ed25519 node identity keypair used for both NodeId and TLS 1.3 mutual auth.
#[derive(Clone)]
pub struct IdentityKeypair {
    signing_key: SigningKey,
}

impl IdentityKeypair {
    pub fn generate() -> Self {
        let signing_key = SigningKey::generate(&mut OsRng);
        Self { signing_key }
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            signing_key: SigningKey::from_bytes(&seed),
        }
    }

    pub fn seed_bytes(&self) -> [u8; 32] {
        self.signing_key.to_bytes()
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }

    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.signing_key.verifying_key().to_bytes()
    }

    pub fn node_id(&self) -> NodeId {
        NodeId::from_ed25519_pubkey(&self.public_key_bytes())
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.signing_key.sign(message).to_bytes()
    }

    pub fn verify(
        pubkey: &[u8; 32],
        message: &[u8],
        signature: &[u8; 64],
    ) -> Result<(), ProtocolError> {
        let vk = VerifyingKey::from_bytes(pubkey)
            .map_err(|e| ProtocolError::InvalidIdentity(e.to_string()))?;
        let sig = Signature::from_bytes(signature);
        vk.verify(message, &sig)
            .map_err(|_| ProtocolError::CryptoFailed)
    }

    /// Encode this Ed25519 private key as RFC 8410 v1 PKCS#8 DER (48 bytes) for `rcgen` / `rustls`.
    pub fn to_pkcs8_der(&self) -> Zeroizing<Vec<u8>> {
        // RFC 8410 Ed25519 PrivateKeyInfo prefix (16 bytes) + 32-byte raw seed = 48 bytes.
        const PKCS8_V1_ED25519_PREFIX: [u8; 16] = [
            0x30, 0x2e, // SEQUENCE (46 bytes)
            0x02, 0x01, 0x00, // INTEGER 0 (v1)
            0x30, 0x05, // SEQUENCE (5 bytes) AlgorithmIdentifier
            0x06, 0x03, 0x2b, 0x65, 0x70, // OID 1.3.101.112 (id-Ed25519)
            0x04, 0x22, // OCTET STRING (34 bytes)
            0x04, 0x20, // OCTET STRING (32 bytes) raw Ed25519 seed
        ];
        let seed = Zeroizing::new(self.seed_bytes());
        let mut der = Zeroizing::new(Vec::with_capacity(48));
        der.extend_from_slice(&PKCS8_V1_ED25519_PREFIX);
        der.extend_from_slice(&*seed);
        der
    }
}

impl fmt::Debug for IdentityKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityKeypair")
            .field("node_id", &self.node_id())
            .finish_non_exhaustive()
    }
}
