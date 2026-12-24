//! Strict BoringSSL `spake25519` (`crypto/curve25519/spake25519.cc`) + AOSP `pairing_auth`
//! HKDF-SHA256 + AES-128-GCM implementation.
//!
//! Wire-compatible with Android 11–16 `adbd` Wireless Debugging (`_adb-tls-pairing._tcp`).
//! Do NOT replace with RFC 9382 / RustCrypto `spake2`, which uses incompatible transcript & constants.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use curve25519_dalek::constants::ED25519_BASEPOINT_POINT;
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use rand::RngCore;
use sha2::{Digest, Sha256, Sha512};
use zeroize::{Zeroize, Zeroizing};

use crate::AdbError;

/// Exact BoringSSL `spake25519` M generator point derived from
/// `"edwards25519 point generation seed (M)"` (`crypto/curve25519/spake25519.cc`).
pub const BORINGSSL_SPAKE2_M_BYTES: [u8; 32] = [
    0x5a, 0xda, 0x7e, 0x4b, 0xf6, 0xdd, 0xd9, 0xad, 0xb6, 0x62, 0x6d, 0x32, 0x13, 0x1c, 0x6b, 0x5c,
    0x51, 0xa1, 0xe3, 0x47, 0xa3, 0x47, 0x8f, 0x53, 0xcf, 0xcf, 0x44, 0x1b, 0x88, 0xee, 0xd1, 0x2e,
];

/// Exact BoringSSL `spake25519` N generator point derived from
/// `"edwards25519 point generation seed (N)"` (`crypto/curve25519/spake25519.cc`).
pub const BORINGSSL_SPAKE2_N_BYTES: [u8; 32] = [
    0x10, 0xe3, 0xdf, 0x0a, 0xe3, 0x7d, 0x8e, 0x7a, 0x99, 0xb5, 0xfe, 0x74, 0xb4, 0x46, 0x72, 0x10,
    0x3d, 0xbd, 0xdc, 0xbd, 0x06, 0xaf, 0x68, 0x0d, 0x71, 0x32, 0x9a, 0x11, 0x69, 0x3b, 0xc7, 0x78,
];

/// AOSP `adb/pairing_auth/pairing_auth.cpp` uses sizeof on both C arrays, including the final NUL.
pub const ADB_CLIENT_NAME: &[u8] = b"adb pair client\0";
pub const ADB_SERVER_NAME: &[u8] = b"adb pair server\0";

/// AOSP `adb/pairing_auth/aes_128_gcm.cpp` HKDF-SHA256 info string.
pub const ADB_HKDF_INFO: &[u8] = b"adb pairing_auth aes-128-gcm key";

/// AOSP `adb/pairing_connection/pairing_connection.cpp` TLS 1.3 EKM label (10 bytes including NUL).
pub const ADB_TLS_EKM_LABEL: &[u8] = b"adb-label\0";
pub const ADB_TLS_EKM_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spake2Role {
    Alice,
    Bob,
}

/// Shift a clamped 255-bit little-endian scalar (`clamped[0] & 7 == 0`, `clamped[31] & 192 == 64`)
/// right by 3 bits, producing `q = clamped / 8` where `2^251 <= q < 2^252 < L`.
/// Multiplying any Edwards25519 point `P` as `P.mul_by_cofactor() * Scalar::from_bytes_mod_order(q)`
/// is mathematically identical to BoringSSL's `x25519_ge_scalarmult(K, clamped, P)`, annihilating
/// any order-8 torsion component before multiplying by `q`.
fn clamped_div_8_scalar(clamped: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    let mut q = Zeroizing::new([0u8; 32]);
    for i in 0..31 {
        q[i] = (clamped[i] >> 3) | (clamped[i + 1] << 5);
    }
    q[31] = clamped[31] >> 3;
    q
}

/// BoringSSL-compatible SPAKE2 over Edwards25519 (`SPAKE2_CTX`).
pub struct BoringSslSpake2 {
    role: Spake2Role,
    my_name: Vec<u8>,
    their_name: Vec<u8>,
    /// `q = clamped_private_key / 8` so `P.mul_by_cofactor() * private_key_div8 == clamped * P`.
    private_key_div8: Scalar,
    password_scalar: Scalar,
    password_hash: Zeroizing<[u8; 64]>,
    my_msg: [u8; 32],
    state_generated: bool,
    state_done: bool,
}

impl Drop for BoringSslSpake2 {
    fn drop(&mut self) {
        self.private_key_div8 = Scalar::ZERO;
        self.password_scalar = Scalar::ZERO;
        self.my_msg.zeroize();
    }
}

impl BoringSslSpake2 {
    pub fn new(role: Spake2Role, my_name: &[u8], their_name: &[u8]) -> Self {
        Self {
            role,
            my_name: my_name.to_vec(),
            their_name: their_name.to_vec(),
            private_key_div8: Scalar::ZERO,
            password_scalar: Scalar::ZERO,
            password_hash: Zeroizing::new([0u8; 64]),
            my_msg: [0u8; 32],
            state_generated: false,
            state_done: false,
        }
    }

    pub fn new_adb_client() -> Self {
        Self::new(Spake2Role::Alice, ADB_CLIENT_NAME, ADB_SERVER_NAME)
    }

    pub fn new_adb_server() -> Self {
        Self::new(Spake2Role::Bob, ADB_SERVER_NAME, ADB_CLIENT_NAME)
    }

    // Use BoringSSL's published M/N encodings. BoringSSL uses a multiple
    // of eight congruent to the password scalar modulo L. Dalek reduces
    // scalars modulo L, so apply that convention to the two fixed public
    // points first. Both masks remain in the prime-order subgroup.
    fn mask_point(encoded: [u8; 32]) -> EdwardsPoint {
        let point = CompressedEdwardsY(encoded)
            .decompress()
            .expect("fixed SPAKE2 point");
        point.mul_by_cofactor() * Scalar::from(8u64).invert()
    }

    fn point_m() -> EdwardsPoint {
        Self::mask_point(BORINGSSL_SPAKE2_M_BYTES)
    }

    fn point_n() -> EdwardsPoint {
        Self::mask_point(BORINGSSL_SPAKE2_N_BYTES)
    }

    /// Generate the 32-byte SPAKE2 public message (`SPAKE2_generate_msg`) using OS CSPRNG.
    pub fn generate_msg(&mut self, password: &[u8]) -> Result<[u8; 32], AdbError> {
        let mut raw_priv = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(raw_priv.as_mut_slice());
        self.generate_msg_with_raw_private(password, &raw_priv)
    }

    /// Deterministic variant of `SPAKE2_generate_msg` taking raw 32-byte ephemeral entropy
    /// (clamped identically to BoringSSL `private_key[0] &= 248; [31] &= 63; [31] |= 64`).
    pub fn generate_msg_with_raw_private(
        &mut self,
        password: &[u8],
        raw_entropy: &[u8; 32],
    ) -> Result<[u8; 32], AdbError> {
        if self.state_generated {
            return Err(AdbError::Spake2("SPAKE2_generate_msg called twice".into()));
        }

        // BoringSSL clamps the ephemeral scalar so it is an exact multiple of cofactor 8:
        // clamped = 8 * q, where 2^251 <= q < 2^252 < L.
        let mut clamped = Zeroizing::new(*raw_entropy);
        clamped[0] &= 248;
        clamped[31] &= 63;
        clamped[31] |= 64;
        let q_bytes = clamped_div_8_scalar(&clamped);
        self.private_key_div8 = Scalar::from_bytes_mod_order(*q_bytes);

        // password_hash = SHA512(password); password_scalar = x25519_sc_reduce(password_hash)
        let digest = Sha512::digest(password);
        self.password_hash.copy_from_slice(&digest);
        self.password_scalar = Scalar::from_bytes_mod_order_wide(&self.password_hash);

        let blind_point = match self.role {
            Spake2Role::Alice => Self::point_m(),
            Spake2Role::Bob => Self::point_n(),
        };
        let pub_point = ED25519_BASEPOINT_POINT.mul_by_cofactor() * self.private_key_div8
            + blind_point * self.password_scalar;
        self.my_msg = pub_point.compress().to_bytes();
        self.state_generated = true;
        Ok(self.my_msg)
    }

    /// Process the peer's 32-byte SPAKE2 message (`SPAKE2_process_msg`) and output the 64-byte shared key.
    pub fn process_msg(&mut self, their_msg: &[u8]) -> Result<Zeroizing<[u8; 64]>, AdbError> {
        if !self.state_generated || self.state_done {
            return Err(AdbError::Spake2(
                "SPAKE2_process_msg called in invalid state".into(),
            ));
        }
        if their_msg.len() != 32 {
            return Err(AdbError::Spake2(format!(
                "peer SPAKE2 message must be 32 bytes, got {}",
                their_msg.len()
            )));
        }
        let mut peer_bytes = [0u8; 32];
        peer_bytes.copy_from_slice(their_msg);
        let peer_point = CompressedEdwardsY(peer_bytes)
            .decompress()
            .ok_or_else(|| AdbError::Spake2("peer SPAKE2 point is not on Edwards25519".into()))?;

        // Unblind: Q = their_msg - password_scalar * (N for Alice, M for Bob)
        let their_blind_point = match self.role {
            Spake2Role::Alice => Self::point_n(),
            Spake2Role::Bob => Self::point_m(),
        };
        let unblinded = peer_point - their_blind_point * self.password_scalar;

        // K = clamped * unblinded = (8 * unblinded) * q (strictly clears order-8 cofactor, matching BoringSSL).
        let k_point = unblinded.mul_by_cofactor() * self.private_key_div8;
        if k_point.is_small_order() {
            return Err(AdbError::Spake2(
                "derived SPAKE2 shared point has small order (invalid/forged peer point)".into(),
            ));
        }
        let k_bytes = Zeroizing::new(k_point.compress().to_bytes());

        // BoringSSL transcript:
        // SHA512(len64_le(alice_name) || alice_name ||
        //        len64_le(bob_name)   || bob_name   ||
        //        len64_le(alice_msg)  || alice_msg  ||
        //        len64_le(bob_msg)    || bob_msg    ||
        //        len64_le(K)          || K          ||
        //        len64_le(pw_hash)    || pw_hash)
        let (alice_name, bob_name, alice_msg, bob_msg) = match self.role {
            Spake2Role::Alice => (
                self.my_name.as_slice(),
                self.their_name.as_slice(),
                self.my_msg.as_slice(),
                peer_bytes.as_slice(),
            ),
            Spake2Role::Bob => (
                self.their_name.as_slice(),
                self.my_name.as_slice(),
                peer_bytes.as_slice(),
                self.my_msg.as_slice(),
            ),
        };

        let mut hasher = Sha512::new();
        update_with_le64_len(&mut hasher, alice_name);
        update_with_le64_len(&mut hasher, bob_name);
        update_with_le64_len(&mut hasher, alice_msg);
        update_with_le64_len(&mut hasher, bob_msg);
        update_with_le64_len(&mut hasher, k_bytes.as_slice());
        update_with_le64_len(&mut hasher, self.password_hash.as_slice());

        let mut key_out = Zeroizing::new([0u8; 64]);
        key_out.copy_from_slice(&hasher.finalize());
        self.state_done = true;
        Ok(key_out)
    }
}

fn update_with_le64_len(hasher: &mut Sha512, data: &[u8]) {
    hasher.update((data.len() as u64).to_le_bytes());
    hasher.update(data);
}

/// RFC 5869 HKDF-SHA256 (empty salt) matching AOSP `adb/pairing_auth/aes_128_gcm.cpp`.
pub fn derive_adb_pairing_aes128_key(spake2_key: &[u8]) -> Zeroizing<[u8; 16]> {
    // HKDF-Extract(salt = 32 zero bytes, ikm = spake2_key)
    let prk = hmac_sha256(&[0u8; 32], spake2_key);
    // HKDF-Expand(prk, info = ADB_HKDF_INFO, L = 16) -> T(1) = HMAC(prk, info || 0x01)
    let mut info_counter = Vec::with_capacity(ADB_HKDF_INFO.len() + 1);
    info_counter.extend_from_slice(ADB_HKDF_INFO);
    info_counter.push(0x01);
    let okm = hmac_sha256(prk.as_slice(), &info_counter);
    let mut key = Zeroizing::new([0u8; 16]);
    key.copy_from_slice(&okm[..16]);
    key
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut k_block = Zeroizing::new([0u8; 64]);
    if key.len() > 64 {
        let h = Sha256::digest(key);
        k_block[..32].copy_from_slice(&h);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = Zeroizing::new([0x36u8; 64]);
    let mut opad = Zeroizing::new([0x5cu8; 64]);
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad.as_slice());
    inner.update(data);
    let inner_hash: Zeroizing<[u8; 32]> = Zeroizing::new(inner.finalize().into());

    let mut outer = Sha256::new();
    outer.update(opad.as_slice());
    outer.update(inner_hash.as_slice());
    Zeroizing::new(outer.finalize().into())
}

/// AOSP `Aes128Gcm` pairing cipher matching `packages/modules/adb/pairing_auth/aes_128_gcm.cpp`:
/// 12-byte nonce = `seq_u64_le || [0u8; 4]` (zero AAD).
pub struct AdbPairingCipher {
    cipher: Aes128Gcm,
    enc_seq: u64,
    dec_seq: u64,
}

impl AdbPairingCipher {
    pub fn from_spake2_key(spake2_key: &[u8]) -> Self {
        let key = derive_adb_pairing_aes128_key(spake2_key);
        let cipher = Aes128Gcm::new_from_slice(key.as_slice()).expect("16-byte AES-128 key");
        Self {
            cipher,
            enc_seq: 0,
            dec_seq: 0,
        }
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, AdbError> {
        let next_seq = self.enc_seq.checked_add(1).ok_or_else(|| {
            AdbError::Spake2("ADB pairing encrypt nonce sequence exhausted".into())
        })?;
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[0..8].copy_from_slice(&self.enc_seq.to_le_bytes());
        self.enc_seq = next_seq;
        self.cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
            .map_err(|_| AdbError::Spake2("ADB pairing AES-128-GCM encrypt failed".into()))
    }

    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, AdbError> {
        let next_seq = self.dec_seq.checked_add(1).ok_or_else(|| {
            AdbError::Spake2("ADB pairing decrypt nonce sequence exhausted".into())
        })?;
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[0..8].copy_from_slice(&self.dec_seq.to_le_bytes());
        self.dec_seq = next_seq;
        self.cipher
            .decrypt(Nonce::from_slice(&nonce_bytes), ciphertext)
            .map_err(|_| AdbError::Spake2("ADB pairing AES-128-GCM decrypt failed".into()))
    }
}

/// Verify BoringSSL's iterative SHA-256 hash-to-curve derivation of M & N from seed strings:
/// use the first decodable digest, as in BoringSSL genpoint. Mask normalization happens separately.
pub fn derive_boringssl_spake2_point(seed: &[u8]) -> [u8; 32] {
    let mut hash: [u8; 32] = Sha256::digest(seed).into();
    loop {
        if let Some(pt) = CompressedEdwardsY(hash).decompress()
            && !pt.is_small_order()
        {
            return pt.compress().to_bytes();
        }
        hash = Sha256::digest(hash).into();
    }
}
