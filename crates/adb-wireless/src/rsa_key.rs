//! Persistent RSA-2048 ADB identity keypair, Android `RSAPublicKey` 524-byte Montgomery wire encoding,
//! and self-signed TLS 1.3 X.509 client certificate generation.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rand::RngCore;
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_RSA_SHA256};
use rsa::traits::PublicKeyParts;
use rsa::{BigUint, RsaPrivateKey, RsaPublicKey};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use zeroize::Zeroizing;

use crate::AdbError;

/// Android `RSAPublicKey` wire size: `len(4) + n0inv(4) + n(256) + rr(256) + exponent(4) = 524 bytes`.
pub const ADB_RSA_PUBKEY_STRUCT_LEN: usize = 524;
const ANDROID_PUBKEY_MODULUS_SIZE_WORDS: u32 = 64; // 2048 / 32

#[derive(Clone)]
pub struct AdbRsaKeypair {
    private_key: RsaPrivateKey,
}

impl AdbRsaKeypair {
    pub fn generate() -> Result<Self, AdbError> {
        let private_key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048)
            .map_err(|e| AdbError::Rsa(format!("RSA-2048 keygen failed: {e}")))?;
        Ok(Self { private_key })
    }

    pub fn load_or_create(path: &Path) -> Result<Self, AdbError> {
        if path.exists() {
            let pem = Zeroizing::new(fs::read_to_string(path)?);
            let private_key = RsaPrivateKey::from_pkcs8_pem(&pem)
                .map_err(|e| AdbError::Rsa(format!("invalid ADB RSA PKCS#8 PEM: {e}")))?;
            return Ok(Self { private_key });
        }
        let kp = Self::generate()?;
        kp.save_to_path(path)?;
        Ok(kp)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), AdbError> {
        let pem = self
            .private_key
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|e| AdbError::Rsa(format!("PKCS#8 PEM encode failed: {e}")))?;
        atomic_write_0600(path, pem.as_bytes())?;
        Ok(())
    }

    pub fn public_key(&self) -> RsaPublicKey {
        RsaPublicKey::from(&self.private_key)
    }

    /// Encode the RSA-2048 public key in Android's exact `adbkey.pub` wire format:
    /// `base64(AndroidRSAPublicKey_524B) + " prismlink@android\0"`.
    pub fn encode_android_adb_pubkey(&self, label: &str) -> Result<Vec<u8>, AdbError> {
        let safe_label: String = label
            .chars()
            .filter(|c| c.is_ascii_graphic() && !matches!(c, '\r' | '\n' | '\0'))
            .take(64)
            .collect();
        let effective_label = if safe_label.is_empty() {
            "prismlink@android"
        } else {
            safe_label.as_str()
        };
        let raw_struct = encode_android_rsa_pubkey_struct(&self.public_key())?;
        let mut out = B64.encode(raw_struct).into_bytes();
        out.push(b' ');
        out.extend_from_slice(effective_label.as_bytes());
        out.push(0);
        Ok(out)
    }

    /// Build a self-signed X.509 certificate + PKCS#8 key DER for ADB-over-TLS (`rustls`).
    pub fn to_tls_identity(
        &self,
    ) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), AdbError> {
        let pkcs8_der = self
            .private_key
            .to_pkcs8_der()
            .map_err(|e| AdbError::Rsa(format!("PKCS#8 DER encode failed: {e}")))?;
        let pkcs8_key = PrivatePkcs8KeyDer::from(pkcs8_der.as_bytes().to_vec());
        let rcgen_kp = KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8_key, &PKCS_RSA_SHA256)
            .map_err(|e| AdbError::Tls(format!("rcgen RSA key import failed: {e}")))?;

        let mut params = CertificateParams::new(vec!["localhost".to_owned()])
            .map_err(|e| AdbError::Tls(e.to_string()))?;
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "PrismLink ADB Client");
        params.distinguished_name = dn;
        let cert = params
            .self_signed(&rcgen_kp)
            .map_err(|e| AdbError::Tls(format!("self-signed ADB TLS cert failed: {e}")))?;
        Ok((
            cert.der().clone().into_owned(),
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8_der.as_bytes().to_vec())),
        ))
    }
}

/// Encode `RSAPublicKey` into Android's exact 524-byte little-endian Montgomery representation:
/// `u32 len(64) || u32 n0inv || u32[64] n || u32[64] rr || u32 exponent`.
pub fn encode_android_rsa_pubkey_struct(
    pub_key: &RsaPublicKey,
) -> Result<[u8; ADB_RSA_PUBKEY_STRUCT_LEN], AdbError> {
    let n_be = pub_key.n().to_bytes_be();
    if n_be.len() > 256 {
        return Err(AdbError::Rsa(format!(
            "expected 2048-bit RSA modulus (<=256B), got {}B",
            n_be.len()
        )));
    }
    let mut n_le_bytes = [0u8; 256];
    for (i, &b) in n_be.iter().rev().enumerate() {
        n_le_bytes[i] = b;
    }

    // Compute n0inv = -(n^-1) mod 2^32 using Newton's method modulo 2^32.
    let n0 = u32::from_le_bytes([n_le_bytes[0], n_le_bytes[1], n_le_bytes[2], n_le_bytes[3]]);
    let mut inv = 1u32;
    for _ in 0..5 {
        inv = inv.wrapping_mul(2u32.wrapping_sub(n0.wrapping_mul(inv)));
    }
    let n0inv = 0u32.wrapping_sub(inv);

    // Compute rr = (2^2048)^2 mod n = 2^4096 mod n
    let n_big = BigUint::from_bytes_be(&n_be);
    let r = BigUint::from(1u32) << 2048usize;
    let rr_big = (&r * &r) % &n_big;
    let rr_be = rr_big.to_bytes_be();
    let mut rr_le_bytes = [0u8; 256];
    for (i, &b) in rr_be.iter().rev().enumerate() {
        if i < 256 {
            rr_le_bytes[i] = b;
        }
    }

    let exp_bytes = pub_key.e().to_bytes_le();
    let mut exp = 0u32;
    for (i, &b) in exp_bytes.iter().take(4).enumerate() {
        exp |= u32::from(b) << (i * 8);
    }

    let mut out = [0u8; ADB_RSA_PUBKEY_STRUCT_LEN];
    out[0..4].copy_from_slice(&ANDROID_PUBKEY_MODULUS_SIZE_WORDS.to_le_bytes());
    out[4..8].copy_from_slice(&n0inv.to_le_bytes());
    out[8..264].copy_from_slice(&n_le_bytes);
    out[264..520].copy_from_slice(&rr_le_bytes);
    out[520..524].copy_from_slice(&exp.to_le_bytes());
    Ok(out)
}

fn atomic_write_0600(path: &Path, content: &[u8]) -> Result<(), AdbError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let mut rnd = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut rnd);
    let tmp = path.with_extension(format!("{:016x}.tmp", u64::from_be_bytes(rnd)));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let res = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(content)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res.map_err(AdbError::Io)
}
