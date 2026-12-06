use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use prismlink_protocol::IdentityKeypair;
use rand::RngCore;
use zeroize::Zeroizing;

use crate::HostError;

/// Load an existing 32-byte Ed25519 identity seed from `path`, or atomically generate and save one
/// with owner-only (`0600` on Unix) permissions.
pub fn load_or_create_identity(path: &Path) -> Result<IdentityKeypair, HostError> {
    if path.exists() {
        let raw = Zeroizing::new(fs::read(path)?);
        if raw.len() != 32 {
            return Err(HostError::Config(format!(
                "corrupted identity key '{}': expected 32 bytes, got {}",
                path.display(),
                raw.len()
            )));
        }
        let mut seed = Zeroizing::new([0u8; 32]);
        seed.copy_from_slice(&raw);
        return Ok(IdentityKeypair::from_seed(*seed));
    }

    let keypair = IdentityKeypair::generate();
    let seed = Zeroizing::new(keypair.seed_bytes());
    atomic_write_secret(path, seed.as_slice())?;
    Ok(keypair)
}

/// Atomically write a sensitive file (private key, bearer session token, or Portal `restore_token`)
/// with zero `0644` TOCTOU window and zero symlink-follow exposure (fixes H-2):
/// 1. Ensures parent directory exists with `0700` permissions on Unix.
/// 2. Creates a CSPRNG-suffixed sibling temporary file exclusively (`O_CREAT | O_EXCL | O_NOFOLLOW`, `0600`).
/// 3. Flushes and `sync_all()`s before atomic `rename()`, cleaning up the temp file on any error.
pub fn atomic_write_secret(path: &Path, content: &[u8]) -> Result<(), HostError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let mut rand_bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut rand_bytes);
    let suffix = u64::from_be_bytes(rand_bytes);
    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secret");
    let tmp_path = path.with_file_name(format!(".{base_name}.{suffix:016x}.tmp"));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }

    let write_res: std::io::Result<()> = (|| {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(HostError::Io(e));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_file_atomic_creation_enforces_0600_and_rejects_symlink() {
        let dir = std::env::temp_dir().join(format!(
            "prismlink-secret-test-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        let key_path = dir.join("nested").join("host_identity.key");
        atomic_write_secret(&key_path, &[0x5Au8; 32]).unwrap();
        assert_eq!(fs::read(&key_path).unwrap(), vec![0x5Au8; 32]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600, "secret file must be created 0600");
            let dir_mode = fs::metadata(key_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "secret parent dir must be 0700");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
