//! AES-256-GCM encryption at rest, persistent master key management,
//! SHA-256 helpers, and UI/API secret redaction.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rand::RngCore;
use sha2::{Digest, Sha256};
use ur_core::{UrError, UrResult};

/// Versioned prefix identifying values encrypted with AES-256-GCM (v1).
pub const ENC_V1_PREFIX: &str = "enc:v1:";

/// Filename used to persist the 256-bit master key inside the data directory.
pub const MASTER_KEY_FILENAME: &str = ".master.key";

/// Length in bytes of an AES-256 key.
const KEY_LEN: usize = 32;

/// Length in bytes of an AES-GCM standard 96-bit nonce.
const NONCE_LEN: usize = 12;

/// Length in bytes of an AES-GCM authentication tag.
const TAG_LEN: usize = 16;

/// AES-256-GCM cipher for encrypting sensitive credentials (API keys, OAuth tokens,
/// session cookies) at rest in SQLite.
#[derive(Clone)]
pub struct SecretCipher {
    key: Arc<[u8; KEY_LEN]>,
}

impl fmt::Debug for SecretCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretCipher")
            .field("key", &"[REDACTED]")
            .finish()
    }
}

impl SecretCipher {
    /// Construct a cipher from an explicit 256-bit key.
    pub fn from_key_bytes(key: [u8; KEY_LEN]) -> Self {
        Self { key: Arc::new(key) }
    }

    /// Construct a cipher with a cryptographically random ephemeral key (ideal for in-memory tests).
    pub fn ephemeral() -> Self {
        let mut key = [0u8; KEY_LEN];
        rand::rng().fill_bytes(&mut key);
        Self::from_key_bytes(key)
    }

    /// Load an existing 256-bit master key from `<data_dir>/.master.key`, or generate and
    /// persist a new one atomically with `0600` permissions on Unix.
    pub fn load_or_create(data_dir: &Path) -> UrResult<Self> {
        fs::create_dir_all(data_dir).map_err(|e| {
            UrError::storage(format!(
                "failed to create data directory '{}': {e}",
                data_dir.display()
            ))
        })?;

        let key_path = master_key_path(data_dir);
        if key_path.exists() {
            let key = read_master_key_file(&key_path)?;
            enforce_owner_only_permissions(&key_path)?;
            return Ok(Self::from_key_bytes(key));
        }

        let mut new_key = [0u8; KEY_LEN];
        rand::rng().fill_bytes(&mut new_key);
        let encoded = hex::encode(new_key);

        match write_new_master_key_file(&key_path, encoded.as_bytes()) {
            Ok(()) => {
                enforce_owner_only_permissions(&key_path)?;
                Ok(Self::from_key_bytes(new_key))
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                // Another thread or process won the creation race; read the persisted key.
                let key = read_master_key_file(&key_path)?;
                enforce_owner_only_permissions(&key_path)?;
                Ok(Self::from_key_bytes(key))
            }
            Err(e) => Err(UrError::storage(format!(
                "failed to write master key '{}': {e}",
                key_path.display()
            ))),
        }
    }

    /// Load or create the persistent master key in the directory containing `db_path`.
    pub fn load_for_db_path(db_path: &Path) -> UrResult<Self> {
        let dir = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Self::load_or_create(dir)
    }

    /// Returns `true` if `value` is formatted with the `enc:v1:` ciphertext envelope.
    pub fn is_encrypted(value: &str) -> bool {
        value.starts_with(ENC_V1_PREFIX)
    }

    /// Encrypt `plaintext` with AES-256-GCM and a fresh random 96-bit nonce.
    ///
    /// Output format: `enc:v1:<base64(nonce || ciphertext)>`.
    pub fn encrypt(&self, plaintext: &str) -> UrResult<String> {
        let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*self.key));

        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from(nonce_bytes);

        let ciphertext = cipher
            .encrypt(&nonce, plaintext.as_bytes())
            .map_err(|e| UrError::storage(format!("AES-256-GCM encryption failed: {e}")))?;

        let mut payload = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        payload.extend_from_slice(&nonce_bytes);
        payload.extend_from_slice(&ciphertext);

        Ok(format!(
            "{ENC_V1_PREFIX}{}",
            BASE64_STANDARD.encode(payload)
        ))
    }

    /// Decrypt an `enc:v1:` payload back to UTF-8 plaintext.
    ///
    /// Legacy plaintext values that do not start with `enc:v1:` are passed through unchanged.
    pub fn decrypt(&self, value: &str) -> UrResult<String> {
        let Some(encoded) = value.strip_prefix(ENC_V1_PREFIX) else {
            return Ok(value.to_string());
        };

        let raw = BASE64_STANDARD.decode(encoded).map_err(|e| {
            UrError::storage(format!("invalid base64 in encrypted secret payload: {e}"))
        })?;

        if raw.len() < NONCE_LEN + TAG_LEN {
            return Err(UrError::storage(
                "encrypted secret payload is truncated (shorter than nonce + GCM tag)",
            ));
        }

        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(&raw[..NONCE_LEN]);
        let nonce = Nonce::from(nonce_bytes);
        let ciphertext = &raw[NONCE_LEN..];

        let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*self.key));
        let plaintext = cipher.decrypt(&nonce, ciphertext).map_err(|_| {
            UrError::storage("AES-256-GCM decryption failed (wrong key or tampered ciphertext)")
        })?;

        String::from_utf8(plaintext)
            .map_err(|e| UrError::storage(format!("decrypted secret is not valid UTF-8: {e}")))
    }

    /// Encrypt an optional plaintext secret, preserving `None`.
    pub fn encrypt_opt(&self, value: Option<&str>) -> UrResult<Option<String>> {
        value.map(|v| self.encrypt(v)).transpose()
    }

    /// Decrypt an optional encrypted (or legacy plaintext) secret, preserving `None`.
    pub fn decrypt_opt(&self, value: Option<&str>) -> UrResult<Option<String>> {
        value.map(|v| self.decrypt(v)).transpose()
    }
}

/// Path to the master key file inside `data_dir`.
pub fn master_key_path(data_dir: &Path) -> PathBuf {
    data_dir.join(MASTER_KEY_FILENAME)
}

/// Compute lowercase SHA-256 hex digest for arbitrary bytes.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// Redact a secret string for safe display in UI and API responses (e.g. `sk-ant-...9a3f`).
pub fn redact_secret(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }

    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();

    if len <= 8 {
        return "****".to_string();
    }

    if len <= 12 {
        let prefix: String = chars[..2].iter().collect();
        let suffix: String = chars[len - 2..].iter().collect();
        return format!("{prefix}...{suffix}");
    }

    let suffix_len = 4;
    let max_prefix = 8.min(len.saturating_sub(suffix_len + 2));

    // Prefer keeping a recognizable provider prefix ending in `-` or `_` (e.g. `sk-ant-`, `sk-proj-`, `ur_live_`).
    let mut delimiter_prefix = None;
    for (idx, &ch) in chars.iter().enumerate().take(max_prefix).skip(2) {
        if ch == '-' || ch == '_' {
            delimiter_prefix = Some(idx + 1);
        }
    }

    let prefix_len = delimiter_prefix.unwrap_or_else(|| 6.min(max_prefix));
    let prefix: String = chars[..prefix_len].iter().collect();
    let suffix: String = chars[len - suffix_len..].iter().collect();

    format!("{prefix}...{suffix}")
}

fn read_master_key_file(path: &Path) -> UrResult<[u8; KEY_LEN]> {
    let bytes = fs::read(path).map_err(|e| {
        UrError::storage(format!(
            "failed to read master key '{}': {e}",
            path.display()
        ))
    })?;

    if bytes.len() == KEY_LEN {
        let mut key = [0u8; KEY_LEN];
        key.copy_from_slice(&bytes);
        return Ok(key);
    }

    if let Ok(text) = std::str::from_utf8(&bytes) {
        let trimmed = text.trim();
        if let Ok(decoded) = hex::decode(trimmed)
            && decoded.len() == KEY_LEN
        {
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(&decoded);
            return Ok(key);
        }
        if let Ok(decoded) = BASE64_STANDARD.decode(trimmed)
            && decoded.len() == KEY_LEN
        {
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(&decoded);
            return Ok(key);
        }
    }

    Err(UrError::storage(format!(
        "invalid master key format in '{}' (expected 32 raw bytes, 64-char hex, or 32-byte base64)",
        path.display()
    )))
}

fn write_new_master_key_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts.open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

fn enforce_owner_only_permissions(path: &Path) -> UrResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o600);
        fs::set_permissions(path, perms).map_err(|e| {
            UrError::storage(format!(
                "failed to set 0600 permissions on master key '{}': {e}",
                path.display()
            ))
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_256_gcm_roundtrip_and_random_nonces() {
        let cipher = SecretCipher::ephemeral();
        let secret = "sk-ant-api03-super-secret-key-9a3f";

        let enc1 = cipher.encrypt(secret).expect("encrypt 1");
        let enc2 = cipher.encrypt(secret).expect("encrypt 2");

        assert!(enc1.starts_with(ENC_V1_PREFIX));
        assert!(enc2.starts_with(ENC_V1_PREFIX));
        assert_ne!(
            enc1, enc2,
            "each encryption must use a fresh random 96-bit nonce"
        );
        assert!(!enc1.contains("super-secret"));

        assert_eq!(cipher.decrypt(&enc1).expect("decrypt 1"), secret);
        assert_eq!(cipher.decrypt(&enc2).expect("decrypt 2"), secret);

        // Empty string roundtrip
        let enc_empty = cipher.encrypt("").expect("encrypt empty");
        assert!(SecretCipher::is_encrypted(&enc_empty));
        assert_eq!(cipher.decrypt(&enc_empty).expect("decrypt empty"), "");
    }

    #[test]
    fn legacy_plaintext_passthrough_and_tamper_detection() {
        let cipher = SecretCipher::ephemeral();
        let legacy = "sk-legacy-plaintext-key-1234";
        assert!(!SecretCipher::is_encrypted(legacy));
        assert_eq!(cipher.decrypt(legacy).expect("passthrough"), legacy);

        // Wrong key must fail decryption
        let other_cipher = SecretCipher::ephemeral();
        let encrypted = cipher.encrypt("top-secret").expect("encrypt");
        assert!(other_cipher.decrypt(&encrypted).is_err());

        // Tampered ciphertext must fail authentication tag check
        let mut tampered_bytes = BASE64_STANDARD
            .decode(encrypted.strip_prefix(ENC_V1_PREFIX).unwrap())
            .unwrap();
        let last_idx = tampered_bytes.len() - 1;
        tampered_bytes[last_idx] ^= 0xFF;
        let tampered = format!("{ENC_V1_PREFIX}{}", BASE64_STANDARD.encode(tampered_bytes));
        assert!(cipher.decrypt(&tampered).is_err());

        // Truncated payload must fail
        let truncated = format!("{ENC_V1_PREFIX}{}", BASE64_STANDARD.encode([1u8; 10]));
        assert!(cipher.decrypt(&truncated).is_err());
    }

    #[test]
    fn persistent_master_key_file_and_permissions() {
        let dir = std::env::temp_dir().join(format!("ur_storage_crypto_{}", uuid::Uuid::new_v4()));
        let cipher1 = SecretCipher::load_or_create(&dir).expect("create master key");
        let key_file = master_key_path(&dir);
        assert!(key_file.exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&key_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "master key file must be chmod 0600");
        }

        let encrypted = cipher1.encrypt("persisted-secret").expect("encrypt");
        let cipher2 = SecretCipher::load_or_create(&dir).expect("reload master key");
        assert_eq!(
            cipher2
                .decrypt(&encrypted)
                .expect("decrypt with reloaded key"),
            "persisted-secret"
        );

        // Debug output must never leak key bytes
        let debug_str = format!("{cipher1:?}");
        assert!(debug_str.contains("REDACTED"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redact_secret_formats_cleanly() {
        assert_eq!(redact_secret(""), "");
        assert_eq!(redact_secret("short"), "****");
        assert_eq!(redact_secret("12345678"), "****");
        assert_eq!(redact_secret("1234567890"), "12...90");
        assert_eq!(
            redact_secret("sk-ant-api03-abcdefghijklmnop9a3f"),
            "sk-ant-...9a3f"
        );
        assert_eq!(
            redact_secret("sk-proj-abcdefghijklmnop9a3f"),
            "sk-proj-...9a3f"
        );
        assert_eq!(redact_secret("AIzaSyB1234567890abcdef"), "AIzaSy...cdef");
    }
}
