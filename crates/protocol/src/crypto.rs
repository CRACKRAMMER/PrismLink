use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce, Tag};
use bytes::{Bytes, BytesMut};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::packet::{AEAD_TAG_LEN, OUTER_HEADER_LEN, OuterHeader, UdpPacketType};
use crate::{LinkProfile, ProtocolError};

/// RFC 5705 / RFC 8446 §7.5 TLS 1.3 exporter label for PrismLink UDP data plane.
pub const TLS_EKM_LABEL: &[u8] = b"EXPORTER-prismlink-udp-v1";
/// RFC 5705 exporter context binding cipher suite and version.
pub const TLS_EKM_CONTEXT: &[u8] = b"prismlink-udp-aes128gcm-v1";
/// Exact exported keying material length:
/// `c2s_key (16) + s2c_key (16) + c2s_salt (4) + s2c_salt (4) + session_id (8) = 48 bytes`.
pub const TLS_EKM_LEN: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRole {
    Client,
    Host,
}

/// Bidirectional UDP session key material derived from TLS 1.3 `export_keying_material` (RFC 5705).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct UdpSessionSecrets {
    pub c2s_key: [u8; 16],
    pub s2c_key: [u8; 16],
    pub c2s_nonce_salt: [u8; 4],
    pub s2c_nonce_salt: [u8; 4],
    pub session_id: u64,
}

impl UdpSessionSecrets {
    /// Parse 48 bytes exported by TLS 1.3 `export_keying_material`.
    pub fn from_ekm(ekm: &[u8]) -> Result<Self, ProtocolError> {
        if ekm.len() != TLS_EKM_LEN {
            return Err(ProtocolError::InvalidEkmLength {
                expected: TLS_EKM_LEN,
                actual: ekm.len(),
            });
        }
        let mut c2s_key = [0u8; 16];
        let mut s2c_key = [0u8; 16];
        let mut c2s_nonce_salt = [0u8; 4];
        let mut s2c_nonce_salt = [0u8; 4];
        c2s_key.copy_from_slice(&ekm[0..16]);
        s2c_key.copy_from_slice(&ekm[16..32]);
        c2s_nonce_salt.copy_from_slice(&ekm[32..36]);
        s2c_nonce_salt.copy_from_slice(&ekm[36..40]);
        let session_id = u64::from_be_bytes(ekm[40..48].try_into().unwrap());

        // Enforce strict directional domain separation bit in the MSB of salt[0]
        // so C2S and S2C 96-bit nonces are guaranteed disjoint even under pathological inputs.
        c2s_nonce_salt[0] &= 0x7F;
        s2c_nonce_salt[0] |= 0x80;

        Ok(Self {
            c2s_key,
            s2c_key,
            c2s_nonce_salt,
            s2c_nonce_salt,
            session_id,
        })
    }

    pub fn tx_rx_for_role(&self, role: SessionRole) -> ([u8; 16], [u8; 4], [u8; 16], [u8; 4]) {
        match role {
            SessionRole::Client => (
                self.c2s_key,
                self.c2s_nonce_salt,
                self.s2c_key,
                self.s2c_nonce_salt,
            ),
            SessionRole::Host => (
                self.s2c_key,
                self.s2c_nonce_salt,
                self.c2s_key,
                self.c2s_nonce_salt,
            ),
        }
    }
}

/// RFC 6479 style 64-bit sliding anti-replay window with two-phase check/commit semantics.
///
/// Phase 1 (`check`): call *before* AEAD decryption to drop duplicates/stale packets at near-zero cost.
/// Phase 2 (`commit`): call *only after* AEAD tag verification succeeds, preventing spoofed high-seq
/// packets from advancing the window.
#[derive(Debug, Clone, Default)]
pub struct ReplayWindow {
    initialized: bool,
    highest_seq: u64,
    /// Bit `i` (0..64) represents whether `highest_seq - i` has been accepted.
    /// Bit 0 is always 1 once initialized (representing `highest_seq`).
    bitmap: u64,
}

impl ReplayWindow {
    pub const WINDOW_SIZE: u64 = 64;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn highest_seq(&self) -> Option<u64> {
        self.initialized.then_some(self.highest_seq)
    }

    /// Pre-decrypt check (does NOT mutate window state).
    pub fn check(&self, seq: u64) -> Result<(), ProtocolError> {
        if !self.initialized {
            return Ok(());
        }
        if seq > self.highest_seq {
            return Ok(());
        }
        let diff = self.highest_seq - seq;
        if diff >= Self::WINDOW_SIZE {
            return Err(ProtocolError::PacketTooOld {
                seq,
                highest: self.highest_seq,
            });
        }
        if (self.bitmap & (1u64 << diff)) != 0 {
            return Err(ProtocolError::ReplayDetected { seq });
        }
        Ok(())
    }

    /// Post-AEAD-authentication commit.
    pub fn commit(&mut self, seq: u64) -> Result<(), ProtocolError> {
        if !self.initialized {
            self.initialized = true;
            self.highest_seq = seq;
            self.bitmap = 1;
            return Ok(());
        }
        if seq > self.highest_seq {
            let shift = seq - self.highest_seq;
            if shift >= Self::WINDOW_SIZE {
                self.bitmap = 1;
            } else {
                self.bitmap = (self.bitmap << shift) | 1;
            }
            self.highest_seq = seq;
            return Ok(());
        }
        let diff = self.highest_seq - seq;
        if diff >= Self::WINDOW_SIZE {
            return Err(ProtocolError::PacketTooOld {
                seq,
                highest: self.highest_seq,
            });
        }
        let mask = 1u64 << diff;
        if (self.bitmap & mask) != 0 {
            return Err(ProtocolError::ReplayDetected { seq });
        }
        self.bitmap |= mask;
        Ok(())
    }
}

/// Authenticated bidirectional UDP AES-128-GCM data-plane cipher bound to a 64-bit `SessionID`.
pub struct UdpCipherSession {
    role: SessionRole,
    session_id: u64,
    tx_cipher: Aes128Gcm,
    rx_cipher: Aes128Gcm,
    tx_salt: [u8; 4],
    rx_salt: [u8; 4],
    next_tx_seq: u64,
    rx_replay: ReplayWindow,
    max_udp_payload_bytes: usize,
}

impl UdpCipherSession {
    pub fn new(role: SessionRole, secrets: &UdpSessionSecrets, profile: &LinkProfile) -> Self {
        let (tx_key, tx_salt, rx_key, rx_salt) = secrets.tx_rx_for_role(role);
        Self {
            role,
            session_id: secrets.session_id,
            tx_cipher: Aes128Gcm::new_from_slice(&tx_key).expect("16-byte AES-128 key"),
            rx_cipher: Aes128Gcm::new_from_slice(&rx_key).expect("16-byte AES-128 key"),
            tx_salt,
            rx_salt,
            next_tx_seq: 1,
            rx_replay: ReplayWindow::new(),
            max_udp_payload_bytes: profile.max_udp_payload_bytes,
        }
    }

    pub fn role(&self) -> SessionRole {
        self.role
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn max_udp_payload_bytes(&self) -> usize {
        self.max_udp_payload_bytes
    }

    pub fn update_link_profile(&mut self, profile: &LinkProfile) {
        self.max_udp_payload_bytes = profile.max_udp_payload_bytes;
    }

    #[inline]
    fn build_nonce(salt: &[u8; 4], packet_seq: u64) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        nonce[0..4].copy_from_slice(salt);
        nonce[4..12].copy_from_slice(&packet_seq.to_be_bytes());
        nonce
    }

    /// Seal a plaintext inner payload into a wire UDP datagram:
    /// `[20B OuterHeader (AAD) | Ciphertext | 16B GCM Tag]`, strictly enforcing `LinkProfile` MTU ceiling.
    pub fn seal_packet(
        &mut self,
        pkt_type: UdpPacketType,
        flags: u16,
        plaintext_inner: &[u8],
    ) -> Result<(u64, Bytes), ProtocolError> {
        let total_len = OUTER_HEADER_LEN + plaintext_inner.len() + AEAD_TAG_LEN;
        if total_len > self.max_udp_payload_bytes {
            return Err(ProtocolError::MtuCeilingExceeded {
                actual: total_len,
                max: self.max_udp_payload_bytes,
            });
        }

        let seq = self.next_tx_seq;
        self.next_tx_seq = self
            .next_tx_seq
            .checked_add(1)
            .ok_or(ProtocolError::CryptoFailed)?;

        let header = OuterHeader::new(pkt_type, flags, self.session_id, seq);
        let aad = header.encode();
        let nonce_bytes = Self::build_nonce(&self.tx_salt, seq);
        let nonce = Nonce::from_slice(&nonce_bytes);

        let mut buf = BytesMut::with_capacity(total_len);
        buf.extend_from_slice(&aad);
        buf.extend_from_slice(plaintext_inner);

        let tag = self
            .tx_cipher
            .encrypt_in_place_detached(nonce, &aad, &mut buf[OUTER_HEADER_LEN..])
            .map_err(|_| ProtocolError::CryptoFailed)?;
        buf.extend_from_slice(tag.as_slice());

        debug_assert_eq!(buf.len(), total_len);
        Ok((seq, buf.freeze()))
    }

    /// Verify `SessionID`, check RFC 6479 64-bit replay window, authenticate + decrypt `AES-128-GCM`
    /// with the 20B outer header as AAD, and commit sequence to replay window ONLY upon auth success.
    pub fn open_packet(
        &mut self,
        datagram: &[u8],
    ) -> Result<(OuterHeader, Vec<u8>), ProtocolError> {
        if datagram.len() < OUTER_HEADER_LEN + AEAD_TAG_LEN {
            return Err(ProtocolError::Truncated {
                expected: OUTER_HEADER_LEN + AEAD_TAG_LEN,
                actual: datagram.len(),
            });
        }

        let aad = &datagram[..OUTER_HEADER_LEN];
        let header = OuterHeader::decode(aad)?;

        if header.session_id != self.session_id {
            return Err(ProtocolError::SessionIdMismatch {
                expected: self.session_id,
                actual: header.session_id,
            });
        }

        // Phase 1: pre-decrypt replay rejection
        self.rx_replay.check(header.packet_seq)?;

        let ciphertext_end = datagram.len() - AEAD_TAG_LEN;
        let mut plaintext = datagram[OUTER_HEADER_LEN..ciphertext_end].to_vec();
        let tag = Tag::from_slice(&datagram[ciphertext_end..]);
        let nonce_bytes = Self::build_nonce(&self.rx_salt, header.packet_seq);
        let nonce = Nonce::from_slice(&nonce_bytes);

        self.rx_cipher
            .decrypt_in_place_detached(nonce, aad, &mut plaintext, tag)
            .map_err(|_| ProtocolError::CryptoFailed)?;

        // Phase 2: commit sequence ONLY after GCM auth succeeded
        self.rx_replay.commit(header.packet_seq)?;

        Ok((header, plaintext))
    }
}
