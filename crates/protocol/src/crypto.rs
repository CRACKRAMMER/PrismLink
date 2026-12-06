use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce, Tag};
use bytes::Bytes;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::packet::{AEAD_TAG_LEN, OUTER_HEADER_LEN, OuterHeader, UdpPacketType, outer_flags};
use crate::{LinkProfile, ProtocolError};

/// RFC 5705 / RFC 8446 §7.5 TLS 1.3 exporter label for PrismLink UDP data plane.
pub const TLS_EKM_LABEL: &[u8] = b"EXPORTER-prismlink-udp-v1";
/// RFC 5705 exporter context binding cipher suite and version.
pub const TLS_EKM_CONTEXT: &[u8] = b"prismlink-udp-aes128gcm-v1";
/// Exact exported keying material length:
/// `c2s_key (16) + s2c_key (16) + c2s_salt (4) + s2c_salt (4) + session_id (8) = 48 bytes`.
pub const TLS_EKM_LEN: usize = 48;

/// RFC 9001 recommends updating AES-128-GCM keys well before `2^23` encrypted packets (~8.38M).
/// Rotate automatically every `2^22` (~4.19M) packets per direction with zero handshake RTT.
pub const REKEY_PACKET_THRESHOLD: u64 = 1 << 22;

const DIR_TAG_C2S: u8 = 0x01;
const DIR_TAG_S2C: u8 = 0x02;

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

    fn dir_tags_for_role(role: SessionRole) -> (u8, u8) {
        match role {
            SessionRole::Client => (DIR_TAG_C2S, DIR_TAG_S2C),
            SessionRole::Host => (DIR_TAG_S2C, DIR_TAG_C2S),
        }
    }
}

/// Deterministic one-way key ratchet for periodic AES-128-GCM `KEY_EPOCH` updates.
fn derive_next_epoch_material(
    dir_tag: u8,
    prev_key: &[u8; 16],
    prev_salt: &[u8; 4],
    next_epoch: u64,
) -> (Zeroizing<[u8; 16]>, Zeroizing<[u8; 4]>) {
    let mut hasher = Sha256::new();
    hasher.update(b"prismlink-udp-rekey-v1");
    hasher.update([dir_tag]);
    hasher.update(prev_key);
    hasher.update(prev_salt);
    hasher.update(next_epoch.to_be_bytes());
    let digest_arr: [u8; 32] = hasher.finalize().into();
    let digest = Zeroizing::new(digest_arr);

    let mut key = Zeroizing::new([0u8; 16]);
    let mut salt = Zeroizing::new([0u8; 4]);
    key.copy_from_slice(&digest[0..16]);
    salt.copy_from_slice(&digest[16..20]);
    if dir_tag == DIR_TAG_C2S {
        salt[0] &= 0x7F;
    } else {
        salt[0] |= 0x80;
    }
    (key, salt)
}

#[inline]
fn build_nonce(salt: &[u8; 4], packet_seq: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0..4].copy_from_slice(salt);
    nonce[4..12].copy_from_slice(&packet_seq.to_be_bytes());
    nonce
}

/// RFC 6479 style 1024-bit sliding anti-replay window with two-phase check/commit semantics.
///
/// Sized to 1024 packets (~75 ms tolerance at 150 Mbps / 13.5 pkt/ms) so Wi-Fi/Tailscale/ECMP
/// reordering never triggers false `PacketTooOld` drops or PLI storms.
///
/// Phase 1 (`check`): call *before* AEAD decryption to drop duplicates/stale packets at near-zero cost.
/// Phase 2 (`commit`): call *only after* AEAD tag verification succeeds, preventing spoofed high-seq
/// packets from advancing the window.
#[derive(Debug, Clone)]
pub struct ReplayWindow {
    initialized: bool,
    highest_seq: u64,
    /// Multi-word ring bitmap where word index is `(seq >> 6) & (WORDS - 1)` and bit is `seq & 63`.
    bitmap: [u64; Self::WORDS],
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayWindow {
    /// 32 words (2048 ring slots) for a 1024-packet window so the newest block `N` and the
    /// oldest live block `N - 16` NEVER alias to the same ring slot (R2-C1).
    const WORDS: usize = 32;
    const WORD_MASK: usize = Self::WORDS - 1;
    pub const WINDOW_SIZE: u64 = 1024;

    pub fn new() -> Self {
        Self {
            initialized: false,
            highest_seq: 0,
            bitmap: [0u64; Self::WORDS],
        }
    }

    pub fn highest_seq(&self) -> Option<u64> {
        self.initialized.then_some(self.highest_seq)
    }

    /// Pre-decrypt check (does NOT mutate window state).
    #[inline]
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
        let word_idx = ((seq >> 6) as usize) & Self::WORD_MASK;
        let bit_mask = 1u64 << (seq & 63);
        if (self.bitmap[word_idx] & bit_mask) != 0 {
            return Err(ProtocolError::ReplayDetected { seq });
        }
        Ok(())
    }

    /// Post-AEAD-authentication commit.
    #[inline]
    pub fn commit(&mut self, seq: u64) -> Result<(), ProtocolError> {
        if !self.initialized {
            self.initialized = true;
            self.highest_seq = seq;
            self.bitmap = [0u64; Self::WORDS];
            let word_idx = ((seq >> 6) as usize) & Self::WORD_MASK;
            self.bitmap[word_idx] = 1u64 << (seq & 63);
            return Ok(());
        }
        if seq > self.highest_seq {
            let old_block = self.highest_seq >> 6;
            let new_block = seq >> 6;
            let block_diff = new_block - old_block;
            if block_diff >= Self::WORDS as u64 {
                self.bitmap = [0u64; Self::WORDS];
            } else {
                for step in 1..=block_diff {
                    let clear_idx = ((old_block + step) as usize) & Self::WORD_MASK;
                    self.bitmap[clear_idx] = 0;
                }
            }
            let word_idx = (new_block as usize) & Self::WORD_MASK;
            self.bitmap[word_idx] |= 1u64 << (seq & 63);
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
        let word_idx = ((seq >> 6) as usize) & Self::WORD_MASK;
        let bit_mask = 1u64 << (seq & 63);
        if (self.bitmap[word_idx] & bit_mask) != 0 {
            return Err(ProtocolError::ReplayDetected { seq });
        }
        self.bitmap[word_idx] |= bit_mask;
        Ok(())
    }
}

/// Independent TX-side AES-128-GCM data-plane cipher with automatic `KEY_EPOCH` ratcheting.
pub struct UdpTxCipher {
    role: SessionRole,
    session_id: u64,
    dir_tag: u8,
    cipher: Aes128Gcm,
    key: Zeroizing<[u8; 16]>,
    salt: Zeroizing<[u8; 4]>,
    epoch_index: u64,
    packets_in_epoch: u64,
    rekey_threshold: u64,
    next_tx_seq: u64,
    max_udp_payload_bytes: usize,
}

impl UdpTxCipher {
    fn new(
        role: SessionRole,
        session_id: u64,
        dir_tag: u8,
        key: [u8; 16],
        salt: [u8; 4],
        max_udp_payload_bytes: usize,
        rekey_threshold: u64,
    ) -> Self {
        let key = Zeroizing::new(key);
        let salt = Zeroizing::new(salt);
        let cipher = Aes128Gcm::new_from_slice(key.as_slice()).expect("16-byte AES-128 key");
        Self {
            role,
            session_id,
            dir_tag,
            cipher,
            key,
            salt,
            epoch_index: 0,
            packets_in_epoch: 0,
            rekey_threshold: rekey_threshold.max(1),
            next_tx_seq: 1,
            max_udp_payload_bytes,
        }
    }

    pub fn role(&self) -> SessionRole {
        self.role
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn epoch_index(&self) -> u64 {
        self.epoch_index
    }

    pub fn max_udp_payload_bytes(&self) -> usize {
        self.max_udp_payload_bytes
    }

    pub fn update_link_profile(&mut self, profile: &LinkProfile) {
        self.max_udp_payload_bytes = profile.max_udp_payload_bytes;
    }

    #[inline]
    fn maybe_rotate_epoch(&mut self) {
        if self.packets_in_epoch >= self.rekey_threshold {
            let next_epoch = self.epoch_index.wrapping_add(1);
            let (next_key, next_salt) =
                derive_next_epoch_material(self.dir_tag, &self.key, &self.salt, next_epoch);
            self.cipher =
                Aes128Gcm::new_from_slice(next_key.as_slice()).expect("16-byte AES-128 key");
            self.key = next_key;
            self.salt = next_salt;
            self.epoch_index = next_epoch;
            self.packets_in_epoch = 0;
        }
    }

    /// Zero-allocation seal writing `[20B OuterHeader (AAD) | Ciphertext | 16B GCM Tag]` directly into `out`.
    pub fn seal_packet_into(
        &mut self,
        pkt_type: UdpPacketType,
        flags: u16,
        plaintext_inner: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u64, ProtocolError> {
        let total_len = OUTER_HEADER_LEN + plaintext_inner.len() + AEAD_TAG_LEN;
        if total_len > self.max_udp_payload_bytes {
            return Err(ProtocolError::MtuCeilingExceeded {
                actual: total_len,
                max: self.max_udp_payload_bytes,
            });
        }

        self.maybe_rotate_epoch();

        let seq = self.next_tx_seq;
        self.next_tx_seq = self
            .next_tx_seq
            .checked_add(1)
            .ok_or(ProtocolError::CryptoFailed)?;
        self.packets_in_epoch += 1;

        let mut effective_flags = flags & !outer_flags::KEY_EPOCH;
        if (self.epoch_index & 1) == 1 {
            effective_flags |= outer_flags::KEY_EPOCH;
        }

        let header = OuterHeader::new(pkt_type, effective_flags, self.session_id, seq);
        let aad = header.encode();
        let nonce_bytes = build_nonce(&self.salt, seq);
        let nonce = Nonce::from_slice(&nonce_bytes);

        out.clear();
        out.reserve(total_len);
        out.extend_from_slice(&aad);
        out.extend_from_slice(plaintext_inner);

        let tag = self
            .cipher
            .encrypt_in_place_detached(nonce, &aad, &mut out[OUTER_HEADER_LEN..])
            .map_err(|_| ProtocolError::CryptoFailed)?;
        out.extend_from_slice(tag.as_slice());

        debug_assert_eq!(out.len(), total_len);
        Ok(seq)
    }

    /// Zero-allocation seal taking a two-part inner plaintext (`header_part || payload_part`),
    /// avoiding intermediate `Vec` concatenation on the video FEC hot path.
    pub fn seal_parts_into(
        &mut self,
        pkt_type: UdpPacketType,
        flags: u16,
        inner_part_a: &[u8],
        inner_part_b: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u64, ProtocolError> {
        let total_len = OUTER_HEADER_LEN + inner_part_a.len() + inner_part_b.len() + AEAD_TAG_LEN;
        if total_len > self.max_udp_payload_bytes {
            return Err(ProtocolError::MtuCeilingExceeded {
                actual: total_len,
                max: self.max_udp_payload_bytes,
            });
        }

        self.maybe_rotate_epoch();

        let seq = self.next_tx_seq;
        self.next_tx_seq = self
            .next_tx_seq
            .checked_add(1)
            .ok_or(ProtocolError::CryptoFailed)?;
        self.packets_in_epoch += 1;

        let mut effective_flags = flags & !outer_flags::KEY_EPOCH;
        if (self.epoch_index & 1) == 1 {
            effective_flags |= outer_flags::KEY_EPOCH;
        }

        let header = OuterHeader::new(pkt_type, effective_flags, self.session_id, seq);
        let aad = header.encode();
        let nonce_bytes = build_nonce(&self.salt, seq);
        let nonce = Nonce::from_slice(&nonce_bytes);

        out.clear();
        out.reserve(total_len);
        out.extend_from_slice(&aad);
        out.extend_from_slice(inner_part_a);
        out.extend_from_slice(inner_part_b);

        let tag = self
            .cipher
            .encrypt_in_place_detached(nonce, &aad, &mut out[OUTER_HEADER_LEN..])
            .map_err(|_| ProtocolError::CryptoFailed)?;
        out.extend_from_slice(tag.as_slice());

        debug_assert_eq!(out.len(), total_len);
        Ok(seq)
    }

    /// Convenience allocating seal returning `(seq, Bytes)`.
    pub fn seal_packet(
        &mut self,
        pkt_type: UdpPacketType,
        flags: u16,
        plaintext_inner: &[u8],
    ) -> Result<(u64, Bytes), ProtocolError> {
        let mut buf = Vec::with_capacity(OUTER_HEADER_LEN + plaintext_inner.len() + AEAD_TAG_LEN);
        let seq = self.seal_packet_into(pkt_type, flags, plaintext_inner, &mut buf)?;
        Ok((seq, Bytes::from(buf)))
    }
}

/// Independent RX-side AES-128-GCM data-plane cipher with 1024-bit anti-replay and seamless
/// `KEY_EPOCH` rotation + previous-epoch grace window for reordered packets.
pub struct UdpRxCipher {
    role: SessionRole,
    session_id: u64,
    dir_tag: u8,
    epoch_index: u64,
    epoch_switch_seq: u64,
    cur_cipher: Aes128Gcm,
    cur_key: Zeroizing<[u8; 16]>,
    cur_salt: Zeroizing<[u8; 4]>,
    next_cipher: Aes128Gcm,
    next_key: Zeroizing<[u8; 16]>,
    next_salt: Zeroizing<[u8; 4]>,
    prev_grace: Option<(Aes128Gcm, Zeroizing<[u8; 4]>)>,
    rx_replay: ReplayWindow,
}

impl UdpRxCipher {
    fn new(role: SessionRole, session_id: u64, dir_tag: u8, key: [u8; 16], salt: [u8; 4]) -> Self {
        let cur_key = Zeroizing::new(key);
        let cur_salt = Zeroizing::new(salt);
        let cur_cipher =
            Aes128Gcm::new_from_slice(cur_key.as_slice()).expect("16-byte AES-128 key");
        let (next_key, next_salt) = derive_next_epoch_material(dir_tag, &cur_key, &cur_salt, 1);
        let next_cipher =
            Aes128Gcm::new_from_slice(next_key.as_slice()).expect("16-byte AES-128 key");

        Self {
            role,
            session_id,
            dir_tag,
            epoch_index: 0,
            epoch_switch_seq: 0,
            cur_cipher,
            cur_key,
            cur_salt,
            next_cipher,
            next_key,
            next_salt,
            prev_grace: None,
            rx_replay: ReplayWindow::new(),
        }
    }

    pub fn role(&self) -> SessionRole {
        self.role
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn epoch_index(&self) -> u64 {
        self.epoch_index
    }

    /// Zero-allocation verify & decrypt writing inner plaintext into `out_plaintext`.
    pub fn open_packet_into(
        &mut self,
        datagram: &[u8],
        out_plaintext: &mut Vec<u8>,
    ) -> Result<OuterHeader, ProtocolError> {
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

        // Phase 1: pre-decrypt replay rejection (never mutates state)
        self.rx_replay.check(header.packet_seq)?;

        let ciphertext_end = datagram.len() - AEAD_TAG_LEN;
        out_plaintext.clear();
        out_plaintext.extend_from_slice(&datagram[OUTER_HEADER_LEN..ciphertext_end]);
        let tag = Tag::from_slice(&datagram[ciphertext_end..]);

        let pkt_epoch_bit = (header.flags & outer_flags::KEY_EPOCH) != 0;
        let cur_epoch_bit = (self.epoch_index & 1) != 0;

        if pkt_epoch_bit == cur_epoch_bit {
            let nonce_bytes = build_nonce(&self.cur_salt, header.packet_seq);
            self.cur_cipher
                .decrypt_in_place_detached(Nonce::from_slice(&nonce_bytes), aad, out_plaintext, tag)
                .map_err(|_| ProtocolError::CryptoFailed)?;
        } else if self.epoch_index > 0 && header.packet_seq < self.epoch_switch_seq {
            // Reordered packet from the just-retired epoch inside the replay grace window.
            let Some((prev_cipher, prev_salt)) = &self.prev_grace else {
                return Err(ProtocolError::CryptoFailed);
            };
            let nonce_bytes = build_nonce(prev_salt, header.packet_seq);
            prev_cipher
                .decrypt_in_place_detached(Nonce::from_slice(&nonce_bytes), aad, out_plaintext, tag)
                .map_err(|_| ProtocolError::CryptoFailed)?;
        } else {
            // Candidate next epoch: authenticate FIRST; only rotate keys on AEAD tag verification success!
            let nonce_bytes = build_nonce(&self.next_salt, header.packet_seq);
            self.next_cipher
                .decrypt_in_place_detached(Nonce::from_slice(&nonce_bytes), aad, out_plaintext, tag)
                .map_err(|_| ProtocolError::CryptoFailed)?;

            let new_epoch = self.epoch_index.wrapping_add(1);
            let (future_key, future_salt) = derive_next_epoch_material(
                self.dir_tag,
                &self.next_key,
                &self.next_salt,
                new_epoch.wrapping_add(1),
            );
            let future_cipher =
                Aes128Gcm::new_from_slice(future_key.as_slice()).expect("16-byte AES-128 key");

            let old_cipher = std::mem::replace(&mut self.cur_cipher, self.next_cipher.clone());
            let old_salt = std::mem::replace(&mut self.cur_salt, self.next_salt.clone());
            self.cur_key = self.next_key.clone();
            self.prev_grace = Some((old_cipher, old_salt));

            self.next_cipher = future_cipher;
            self.next_key = future_key;
            self.next_salt = future_salt;
            self.epoch_index = new_epoch;
            self.epoch_switch_seq = header.packet_seq;
        }

        // Phase 2: commit sequence ONLY after GCM auth succeeded
        self.rx_replay.commit(header.packet_seq)?;

        // Expire & zeroize previous epoch grace cipher once the replay window has moved completely past it.
        if self.prev_grace.is_some()
            && self.rx_replay.highest_seq().is_some_and(|hi| {
                hi >= self
                    .epoch_switch_seq
                    .saturating_add(ReplayWindow::WINDOW_SIZE)
            })
        {
            self.prev_grace = None;
        }

        Ok(header)
    }

    /// Convenience allocating open returning `(OuterHeader, Vec<u8>)`.
    pub fn open_packet(
        &mut self,
        datagram: &[u8],
    ) -> Result<(OuterHeader, Vec<u8>), ProtocolError> {
        let mut out = Vec::with_capacity(
            datagram
                .len()
                .saturating_sub(OUTER_HEADER_LEN + AEAD_TAG_LEN),
        );
        let header = self.open_packet_into(datagram, &mut out)?;
        Ok((header, out))
    }
}

/// Authenticated bidirectional UDP AES-128-GCM data-plane cipher bound to a 64-bit `SessionID`.
///
/// Can be split via [`Self::split`] into independent lock-free `UdpTxCipher` and `UdpRxCipher`
/// halves to eliminate TX/RX mutex contention on high-bitrate hot paths.
pub struct UdpCipherSession {
    tx: UdpTxCipher,
    rx: UdpRxCipher,
}

impl UdpCipherSession {
    pub fn new(role: SessionRole, secrets: &UdpSessionSecrets, profile: &LinkProfile) -> Self {
        Self::new_with_rekey_threshold(role, secrets, profile, REKEY_PACKET_THRESHOLD)
    }

    pub fn new_with_rekey_threshold(
        role: SessionRole,
        secrets: &UdpSessionSecrets,
        profile: &LinkProfile,
        rekey_threshold: u64,
    ) -> Self {
        let (tx_key, tx_salt, rx_key, rx_salt) = secrets.tx_rx_for_role(role);
        let (tx_dir, rx_dir) = UdpSessionSecrets::dir_tags_for_role(role);
        Self {
            tx: UdpTxCipher::new(
                role,
                secrets.session_id,
                tx_dir,
                tx_key,
                tx_salt,
                profile.max_udp_payload_bytes,
                rekey_threshold,
            ),
            rx: UdpRxCipher::new(role, secrets.session_id, rx_dir, rx_key, rx_salt),
        }
    }

    pub fn split(self) -> (UdpTxCipher, UdpRxCipher) {
        (self.tx, self.rx)
    }

    pub fn role(&self) -> SessionRole {
        self.tx.role()
    }

    pub fn session_id(&self) -> u64 {
        self.tx.session_id()
    }

    pub fn max_udp_payload_bytes(&self) -> usize {
        self.tx.max_udp_payload_bytes()
    }

    pub fn tx_epoch_index(&self) -> u64 {
        self.tx.epoch_index()
    }

    pub fn rx_epoch_index(&self) -> u64 {
        self.rx.epoch_index()
    }

    pub fn update_link_profile(&mut self, profile: &LinkProfile) {
        self.tx.update_link_profile(profile);
    }

    pub fn seal_packet(
        &mut self,
        pkt_type: UdpPacketType,
        flags: u16,
        plaintext_inner: &[u8],
    ) -> Result<(u64, Bytes), ProtocolError> {
        self.tx.seal_packet(pkt_type, flags, plaintext_inner)
    }

    pub fn seal_packet_into(
        &mut self,
        pkt_type: UdpPacketType,
        flags: u16,
        plaintext_inner: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u64, ProtocolError> {
        self.tx
            .seal_packet_into(pkt_type, flags, plaintext_inner, out)
    }

    pub fn open_packet(
        &mut self,
        datagram: &[u8],
    ) -> Result<(OuterHeader, Vec<u8>), ProtocolError> {
        self.rx.open_packet(datagram)
    }

    pub fn open_packet_into(
        &mut self,
        datagram: &[u8],
        out_plaintext: &mut Vec<u8>,
    ) -> Result<OuterHeader, ProtocolError> {
        self.rx.open_packet_into(datagram, out_plaintext)
    }
}
