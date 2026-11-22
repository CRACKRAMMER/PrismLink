use std::fs;
use std::path::Path;

use prismlink_protocol::IdentityKeypair;

use crate::HostError;

/// Load an existing 32-byte Ed25519 identity seed from `path`, or atomically generate and save one
/// with owner-only (`0600` on Unix) permissions.
pub fn load_or_create_identity(path: &Path) -> Result<IdentityKeypair, HostError> {
    if path.exists() {
        let raw = fs::read(path)?;
        if raw.len() != 32 {
            return Err(HostError::Config(format!(
                "corrupted identity key '{}': expected 32 bytes, got {}",
                path.display(),
                raw.len()
            )));
        }
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&raw);
        return Ok(IdentityKeypair::from_seed(seed));
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let keypair = IdentityKeypair::generate();
    atomic_write_secret(path, &keypair.seed_bytes())?;
    Ok(keypair)
}

/// Atomically write a sensitive file (private key or Portal `restore_token`) using a temporary sibling
/// file with `0600` permissions on Unix followed by `rename`.
pub fn atomic_write_secret(path: &Path, content: &[u8]) -> Result<(), HostError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = path.with_extension("tmp");
    fs::write(&tmp_path, content)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
    }

    fs::rename(&tmp_path, path)?;
    Ok(())
}
