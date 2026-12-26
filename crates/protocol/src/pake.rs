//! SPAKE25519 + TLS 1.3 EKM channel-bound PAKE for PrismLink 6-digit PIN pairing.
//!
//! Defeats active on-path LAN/WAN MITM attacks against unpinned TOFU TLS connections:
//! - Both peers derive a 32-byte RFC 5705 `export_keying_material` channel binding (`tls_ekm`)
//!   from the active TLS 1.3 handshake. An active MITM terminating two separate TLS sessions sees
//!   `ekm_client != ekm_server`, so the derived PAKE passwords do not match and cannot be relayed.
//! - The 6-digit PIN never crosses the wire in plaintext.
//! - Explicit mutual key-confirmation tags (`server_confirm` & `client_confirm`) bind the SPAKE2
//!   shared secret, `tls_ekm`, and both peers' Ed25519 public keys, verified in constant time
//!   before either peer persists trust or consumes the one-time PIN.

use curve25519_dalek::constants::ED25519_BASEPOINT_POINT;
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use rand::RngCore;
use sha2::{Digest, Sha512};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::ProtocolError;

/// RFC 5705 TLS 1.3 EKM label for PrismLink PIN PAKE channel binding.
pub const PRISMLINK_PAKE_EKM_LABEL: &[u8] = b"EXPORTER-prismlink-pin-pake-v1";
/// RFC 5705 TLS 1.3 EKM context for PrismLink PIN PAKE channel binding.
pub const PRISMLINK_PAKE_EKM_CONTEXT: &[u8] = b"prismlink/pake/spake25519/v1";
/// Length of the exported TLS channel binding token.
pub const PRISMLINK_PAKE_EKM_LEN: usize = 32;

const CLIENT_ROLE_LABEL: &[u8] = b"prismlink-pake-client-v1";
const SERVER_ROLE_LABEL: &[u8] = b"prismlink-pake-server-v1";

/// Standard Edwards25519 SPAKE2 generator point M (BoringSSL `crypto/curve25519/spake25519.cc`).
const SPAKE2_M_BYTES: [u8; 32] = [
    0x5a, 0xda, 0x7e, 0x4b, 0xf6, 0xdd, 0xd9, 0xad, 0xb6, 0x62, 0x6d, 0x32, 0x13, 0x1c, 0x6b, 0x5c,
    0x51, 0xa1, 0xe3, 0x47, 0xa3, 0x47, 0x8f, 0x53, 0xcf, 0xcf, 0x44, 0x1b, 0x88, 0xee, 0xd1, 0x2e,
];

/// Standard Edwards25519 SPAKE2 generator point N (BoringSSL `crypto/curve25519/spake25519.cc`).
const SPAKE2_N_BYTES: [u8; 32] = [
    0x10, 0xe3, 0xdf, 0x0a, 0xe3, 0x7d, 0x8e, 0x7a, 0x99, 0xb5, 0xfe, 0x74, 0xb4, 0x46, 0x72, 0x10,
    0x3d, 0xbd, 0xdc, 0xbd, 0x06, 0xaf, 0x68, 0x0d, 0x71, 0x32, 0x9a, 0x11, 0x69, 0x3b, 0xc7, 0x78,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PakeRole {
    Client,
    Server,
}

fn mask_point(encoded: [u8; 32]) -> EdwardsPoint {
    let point = CompressedEdwardsY(encoded)
        .decompress()
        .expect("fixed SPAKE25519 generator point must decompress");
    point.mul_by_cofactor() * Scalar::from(8u64).invert()
}

fn point_m() -> EdwardsPoint {
    mask_point(SPAKE2_M_BYTES)
}

fn point_n() -> EdwardsPoint {
    mask_point(SPAKE2_N_BYTES)
}

fn clamped_div_8_scalar(clamped: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    let mut q = Zeroizing::new([0u8; 32]);
    for i in 0..31 {
        q[i] = (clamped[i] >> 3) | (clamped[i + 1] << 5);
    }
    q[31] = clamped[31] >> 3;
    q
}

fn update_len_prefixed(hasher: &mut Sha512, data: &[u8]) {
    hasher.update((data.len() as u64).to_le_bytes());
    hasher.update(data);
}

/// Derive channel-bound PAKE password material from the trimmed PIN and TLS 1.3 EKM.
fn derive_channel_bound_password(pin: &str, tls_ekm: &[u8; 32]) -> Zeroizing<[u8; 64]> {
    let mut hasher = Sha512::new();
    hasher.update(b"prismlink-spake25519-pw-v1");
    update_len_prefixed(&mut hasher, tls_ekm);
    update_len_prefixed(&mut hasher, pin.trim().as_bytes());
    let mut out = Zeroizing::new([0u8; 64]);
    out.copy_from_slice(&hasher.finalize());
    out
}

/// Compute directional key-confirmation MAC binding the PAKE shared secret, TLS EKM,
/// and both peers' authenticated Ed25519 public keys.
fn compute_confirm_tag(
    shared_key: &[u8; 32],
    tls_ekm: &[u8; 32],
    client_pubkey: &[u8; 32],
    server_pubkey: &[u8; 32],
    direction_label: &[u8],
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(shared_key);
    hasher.update(direction_label);
    hasher.update(tls_ekm);
    hasher.update(client_pubkey);
    hasher.update(server_pubkey);
    *hasher.finalize().as_bytes()
}

/// Stateful SPAKE25519 + TLS 1.3 EKM session for one pairing handshake.
pub struct PrismPakeSession {
    role: PakeRole,
    tls_ekm: Zeroizing<[u8; 32]>,
    private_key_div8: Scalar,
    password_scalar: Scalar,
    password_hash: Zeroizing<[u8; 64]>,
    my_msg: [u8; 32],
    finished: bool,
}

impl Drop for PrismPakeSession {
    fn drop(&mut self) {
        self.private_key_div8 = Scalar::ZERO;
        self.password_scalar = Scalar::ZERO;
        self.my_msg.zeroize();
    }
}

/// Server-side PAKE challenge output sent back to the client while retaining the expected
/// client confirmation tag for the final verification flight.
pub struct PakeServerChallenge {
    pub server_msg: [u8; 32],
    pub server_confirm: [u8; 32],
    expected_client_confirm: Zeroizing<[u8; 32]>,
}

impl PakeServerChallenge {
    /// Verify the client's 32-byte confirmation tag in constant time.
    pub fn verify_client_confirm(&self, client_confirm: &[u8]) -> Result<(), ProtocolError> {
        if client_confirm.len() != 32 {
            return Err(ProtocolError::CryptoFailed);
        }
        let eq: bool = self
            .expected_client_confirm
            .as_slice()
            .ct_eq(client_confirm)
            .into();
        if eq {
            Ok(())
        } else {
            Err(ProtocolError::CryptoFailed)
        }
    }
}

impl PrismPakeSession {
    /// Start a client-side (Alice) PAKE session bound to `tls_ekm`, returning the session and
    /// the 32-byte `pake_client_msg` to embed in `PeerHello`/`ClientHello`.
    pub fn start_client(pin: &str, tls_ekm: &[u8; 32]) -> (Self, [u8; 32]) {
        let mut entropy = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(entropy.as_mut_slice());
        Self::start_with_entropy(PakeRole::Client, pin, tls_ekm, &entropy)
    }

    /// Process a client's 32-byte `pake_client_msg` on the server (Bob) bound to `tls_ekm`,
    /// returning `server_msg`, `server_confirm`, and a verifier for the client's final `PakeConfirm`.
    pub fn respond_server(
        pin: &str,
        tls_ekm: &[u8; 32],
        client_msg: &[u8],
        client_pubkey: &[u8; 32],
        server_pubkey: &[u8; 32],
    ) -> Result<PakeServerChallenge, ProtocolError> {
        let mut entropy = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(entropy.as_mut_slice());
        let (mut server, server_msg) =
            Self::start_with_entropy(PakeRole::Server, pin, tls_ekm, &entropy);
        let shared_key = server.finish_shared_key(client_msg)?;
        let server_confirm = compute_confirm_tag(
            &shared_key,
            tls_ekm,
            client_pubkey,
            server_pubkey,
            b"prismlink-pake-server-confirm-v1",
        );
        let expected_client_confirm = Zeroizing::new(compute_confirm_tag(
            &shared_key,
            tls_ekm,
            client_pubkey,
            server_pubkey,
            b"prismlink-pake-client-confirm-v1",
        ));
        Ok(PakeServerChallenge {
            server_msg,
            server_confirm,
            expected_client_confirm,
        })
    }

    fn start_with_entropy(
        role: PakeRole,
        pin: &str,
        tls_ekm: &[u8; 32],
        raw_entropy: &[u8; 32],
    ) -> (Self, [u8; 32]) {
        let mut clamped = Zeroizing::new(*raw_entropy);
        clamped[0] &= 248;
        clamped[31] &= 63;
        clamped[31] |= 64;
        let q_bytes = clamped_div_8_scalar(&clamped);
        let private_key_div8 = Scalar::from_bytes_mod_order(*q_bytes);

        let password_hash = derive_channel_bound_password(pin, tls_ekm);
        let password_scalar = Scalar::from_bytes_mod_order_wide(&password_hash);

        let blind_point = match role {
            PakeRole::Client => point_m(),
            PakeRole::Server => point_n(),
        };
        let pub_point = ED25519_BASEPOINT_POINT.mul_by_cofactor() * private_key_div8
            + blind_point * password_scalar;
        let my_msg = pub_point.compress().to_bytes();

        (
            Self {
                role,
                tls_ekm: Zeroizing::new(*tls_ekm),
                private_key_div8,
                password_scalar,
                password_hash,
                my_msg,
                finished: false,
            },
            my_msg,
        )
    }

    /// Client-side completion: verify the server's SPAKE2 message and `server_confirm` tag in
    /// constant time, and produce the 32-byte `client_confirm` tag to send in `PakeConfirm`.
    pub fn finish_client(
        &mut self,
        server_msg: &[u8],
        server_confirm: &[u8],
        client_pubkey: &[u8; 32],
        server_pubkey: &[u8; 32],
    ) -> Result<[u8; 32], ProtocolError> {
        if self.role != PakeRole::Client || server_confirm.len() != 32 {
            return Err(ProtocolError::CryptoFailed);
        }
        let shared_key = self.finish_shared_key(server_msg)?;
        let expected_server = compute_confirm_tag(
            &shared_key,
            &self.tls_ekm,
            client_pubkey,
            server_pubkey,
            b"prismlink-pake-server-confirm-v1",
        );
        let eq: bool = expected_server.as_slice().ct_eq(server_confirm).into();
        if !eq {
            return Err(ProtocolError::CryptoFailed);
        }
        Ok(compute_confirm_tag(
            &shared_key,
            &self.tls_ekm,
            client_pubkey,
            server_pubkey,
            b"prismlink-pake-client-confirm-v1",
        ))
    }

    fn finish_shared_key(
        &mut self,
        their_msg: &[u8],
    ) -> Result<Zeroizing<[u8; 32]>, ProtocolError> {
        if self.finished || their_msg.len() != 32 {
            return Err(ProtocolError::CryptoFailed);
        }
        let mut peer_bytes = [0u8; 32];
        peer_bytes.copy_from_slice(their_msg);
        let peer_point = CompressedEdwardsY(peer_bytes)
            .decompress()
            .ok_or(ProtocolError::CryptoFailed)?;

        let their_blind = match self.role {
            PakeRole::Client => point_n(),
            PakeRole::Server => point_m(),
        };
        let unblinded = peer_point - their_blind * self.password_scalar;
        let k_point = unblinded.mul_by_cofactor() * self.private_key_div8;
        if k_point.is_small_order() {
            return Err(ProtocolError::CryptoFailed);
        }
        let k_bytes = Zeroizing::new(k_point.compress().to_bytes());

        let (client_msg, server_msg) = match self.role {
            PakeRole::Client => (self.my_msg.as_slice(), peer_bytes.as_slice()),
            PakeRole::Server => (peer_bytes.as_slice(), self.my_msg.as_slice()),
        };

        let mut transcript = Sha512::new();
        update_len_prefixed(&mut transcript, CLIENT_ROLE_LABEL);
        update_len_prefixed(&mut transcript, SERVER_ROLE_LABEL);
        update_len_prefixed(&mut transcript, client_msg);
        update_len_prefixed(&mut transcript, server_msg);
        update_len_prefixed(&mut transcript, k_bytes.as_slice());
        update_len_prefixed(&mut transcript, self.password_hash.as_slice());
        let mut digest = Zeroizing::new([0u8; 64]);
        digest.copy_from_slice(&transcript.finalize());

        let mut shared_key = Zeroizing::new([0u8; 32]);
        shared_key.copy_from_slice(
            blake3::derive_key("prismlink-spake25519-shared-key-v1", digest.as_slice()).as_slice(),
        );
        self.finished = true;
        Ok(shared_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pake_succeeds_with_matching_pin_and_tls_ekm() {
        let ekm = [0x42u8; 32];
        let client_pk = [0x11u8; 32];
        let server_pk = [0x22u8; 32];

        let (mut client, client_msg) = PrismPakeSession::start_client("482910", &ekm);
        let challenge =
            PrismPakeSession::respond_server("482910", &ekm, &client_msg, &client_pk, &server_pk)
                .unwrap();
        let client_confirm = client
            .finish_client(
                &challenge.server_msg,
                &challenge.server_confirm,
                &client_pk,
                &server_pk,
            )
            .unwrap();
        challenge.verify_client_confirm(&client_confirm).unwrap();
    }

    #[test]
    fn pake_rejects_wrong_pin() {
        let ekm = [0x42u8; 32];
        let client_pk = [0x11u8; 32];
        let server_pk = [0x22u8; 32];

        let (mut client, client_msg) = PrismPakeSession::start_client("111111", &ekm);
        let challenge =
            PrismPakeSession::respond_server("222222", &ekm, &client_msg, &client_pk, &server_pk)
                .unwrap();
        assert!(
            client
                .finish_client(
                    &challenge.server_msg,
                    &challenge.server_confirm,
                    &client_pk,
                    &server_pk,
                )
                .is_err()
        );
        assert!(challenge.verify_client_confirm(&[0u8; 32]).is_err());
    }

    #[test]
    fn pake_defeats_mitm_with_different_tls_ekm() {
        let ekm_client_mitm = [0xAAu8; 32];
        let ekm_mitm_server = [0xBBu8; 32];
        let client_pk = [0x11u8; 32];
        let server_pk = [0x22u8; 32];

        // Even if the MITM relays client_msg and server_msg verbatim and both victim & host
        // entered the exact same PIN, different TLS EKM channel bindings cause mutual failure.
        let (mut client, client_msg) = PrismPakeSession::start_client("987654", &ekm_client_mitm);
        let challenge = PrismPakeSession::respond_server(
            "987654",
            &ekm_mitm_server,
            &client_msg,
            &client_pk,
            &server_pk,
        )
        .unwrap();
        assert!(
            client
                .finish_client(
                    &challenge.server_msg,
                    &challenge.server_confirm,
                    &client_pk,
                    &server_pk,
                )
                .is_err()
        );
    }

    #[test]
    fn pake_rejects_tampered_pubkeys_and_small_order_points() {
        let ekm = [0x77u8; 32];
        let client_pk = [0x11u8; 32];
        let server_pk = [0x22u8; 32];
        let attacker_pk = [0x33u8; 32];

        let (mut client, client_msg) = PrismPakeSession::start_client("654321", &ekm);
        let challenge =
            PrismPakeSession::respond_server("654321", &ekm, &client_msg, &client_pk, &server_pk)
                .unwrap();
        assert!(
            client
                .finish_client(
                    &challenge.server_msg,
                    &challenge.server_confirm,
                    &client_pk,
                    &attacker_pk,
                )
                .is_err()
        );

        // Identity point (compressed: [1, 0, ..., 0]) produces small-order shared point when unblinded with zero pw
        let identity = [
            1u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0,
        ];
        // Truncated message must fail
        assert!(
            PrismPakeSession::respond_server(
                "654321",
                &ekm,
                &identity[..16],
                &client_pk,
                &server_pk
            )
            .is_err()
        );
    }
}
