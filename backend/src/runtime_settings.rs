//! Encrypted runtime settings.
//!
//! Administrators can store provider credentials in `app_settings` instead of
//! the process environment. Values are sealed with AES-256-GCM under a key
//! derived from `APP_SETTINGS_ENCRYPTION_KEY` (falling back to
//! `BACKEND_AUTH_SECRET`, then `BETTER_AUTH_SECRET`).
//!
//! The wire format matches the Python service so existing rows stay readable:
//! `v1:<nonce>:<tag>:<ciphertext>`, each part base64url without padding.

use std::env;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use sha2::{Digest, Sha256};

/// Provider credentials that can be overridden from the database.
pub const RUNTIME_SETTING_KEYS: [&str; 12] = [
    "ASSEMBLY_AI_API_KEY",
    "SONIOX_API_KEY",
    "LLM",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "GOOGLE_API_KEY",
    "ANTHROPIC_API_KEY",
    "OLLAMA_BASE_URL",
    "OLLAMA_API_KEY",
    "YOUTUBE_DATA_API_KEY",
    "APIFY_API_TOKEN",
    "PEXELS_API_KEY",
];

/// Settings that are mirrored into the process environment after resolution.
pub const PROCESS_ENV_SETTING_KEYS: [&str; 6] = [
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "GOOGLE_API_KEY",
    "ANTHROPIC_API_KEY",
    "OLLAMA_BASE_URL",
    "OLLAMA_API_KEY",
];

const FORMAT_VERSION: &str = "v1";
const NONCE_LEN: usize = 12;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RuntimeSettingsError {
    #[error(
        "APP_SETTINGS_ENCRYPTION_KEY must be set to save encrypted admin settings \
         (or provide a strong BACKEND_AUTH_SECRET fallback)."
    )]
    MissingSecret,
    #[error("Unsupported encrypted setting format")]
    UnsupportedFormat,
    #[error("Encrypted setting is not valid base64")]
    InvalidBase64,
    #[error("Encrypted setting failed authentication")]
    DecryptionFailed,
}

/// Derive the 32-byte AES key from the configured secret.
pub fn derive_key(secret: &str) -> Result<[u8; 32], RuntimeSettingsError> {
    let secret = secret.trim();
    if secret.len() < 16 {
        return Err(RuntimeSettingsError::MissingSecret);
    }
    Ok(Sha256::digest(secret.as_bytes()).into())
}

fn env_secret() -> Result<String, RuntimeSettingsError> {
    let secret = [
        "APP_SETTINGS_ENCRYPTION_KEY",
        "BACKEND_AUTH_SECRET",
        "BETTER_AUTH_SECRET",
    ]
    .iter()
    .find_map(|name| env::var(name).ok())
    .unwrap_or_default();
    if secret.trim().len() < 16 {
        return Err(RuntimeSettingsError::MissingSecret);
    }
    Ok(secret)
}

fn cipher(secret: &str) -> Result<Aes256Gcm, RuntimeSettingsError> {
    let key = derive_key(secret)?;
    Ok(Aes256Gcm::new_from_slice(&key).expect("32-byte key"))
}

/// Encrypt a setting using the process secret.
pub fn encrypt_setting_value(value: &str) -> Result<String, RuntimeSettingsError> {
    encrypt_with_secret(&env_secret()?, value)
}

/// Decrypt a setting using the process secret.
pub fn decrypt_setting_value(value: &str) -> Result<String, RuntimeSettingsError> {
    decrypt_with_secret(&env_secret()?, value)
}

/// Encrypt with an explicit secret (used by tests and migrations).
pub fn encrypt_with_secret(secret: &str, value: &str) -> Result<String, RuntimeSettingsError> {
    let cipher = cipher(secret)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let sealed = cipher
        .encrypt(nonce, value.as_bytes())
        .map_err(|_| RuntimeSettingsError::DecryptionFailed)?;

    // aes-gcm appends the 16-byte tag to the ciphertext.
    let (ciphertext, tag) = sealed.split_at(sealed.len() - 16);
    Ok(format!(
        "{FORMAT_VERSION}:{}:{}:{}",
        URL_SAFE_NO_PAD.encode(nonce_bytes),
        URL_SAFE_NO_PAD.encode(tag),
        URL_SAFE_NO_PAD.encode(ciphertext)
    ))
}

/// Decrypt with an explicit secret.
pub fn decrypt_with_secret(secret: &str, value: &str) -> Result<String, RuntimeSettingsError> {
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() != 4 || parts[0] != FORMAT_VERSION {
        return Err(RuntimeSettingsError::UnsupportedFormat);
    }

    let nonce = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|_| RuntimeSettingsError::InvalidBase64)?;
    let tag = URL_SAFE_NO_PAD
        .decode(parts[2])
        .map_err(|_| RuntimeSettingsError::InvalidBase64)?;
    let ciphertext = URL_SAFE_NO_PAD
        .decode(parts[3])
        .map_err(|_| RuntimeSettingsError::InvalidBase64)?;
    if nonce.len() != NONCE_LEN || tag.len() != 16 {
        return Err(RuntimeSettingsError::UnsupportedFormat);
    }

    let mut sealed = ciphertext;
    sealed.extend_from_slice(&tag);
    let cipher = cipher(secret)?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce), sealed.as_ref())
        .map_err(|_| RuntimeSettingsError::DecryptionFailed)?;

    String::from_utf8(plaintext).map_err(|_| RuntimeSettingsError::DecryptionFailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "a-test-secret-that-is-long-enough";

    #[test]
    fn round_trips_a_value() {
        let sealed = encrypt_with_secret(SECRET, "sk-live-value").unwrap();
        assert!(sealed.starts_with("v1:"));
        assert_eq!(
            decrypt_with_secret(SECRET, &sealed).unwrap(),
            "sk-live-value"
        );
    }

    #[test]
    fn uses_a_fresh_nonce_every_time() {
        let first = encrypt_with_secret(SECRET, "same").unwrap();
        let second = encrypt_with_secret(SECRET, "same").unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn rejects_tampered_ciphertext() {
        let sealed = encrypt_with_secret(SECRET, "secret").unwrap();
        let mut parts: Vec<String> = sealed.split(':').map(ToOwned::to_owned).collect();
        let mut ciphertext = URL_SAFE_NO_PAD.decode(&parts[3]).unwrap();
        ciphertext[0] ^= 0xff;
        parts[3] = URL_SAFE_NO_PAD.encode(ciphertext);
        assert_eq!(
            decrypt_with_secret(SECRET, &parts.join(":")).unwrap_err(),
            RuntimeSettingsError::DecryptionFailed
        );
    }

    #[test]
    fn rejects_a_different_secret() {
        let sealed = encrypt_with_secret(SECRET, "secret").unwrap();
        assert_eq!(
            decrypt_with_secret("another-secret-that-is-long", &sealed).unwrap_err(),
            RuntimeSettingsError::DecryptionFailed
        );
    }

    #[test]
    fn rejects_unknown_format() {
        assert_eq!(
            decrypt_with_secret(SECRET, "v2:a:b:c").unwrap_err(),
            RuntimeSettingsError::UnsupportedFormat
        );
        assert_eq!(
            decrypt_with_secret(SECRET, "nonsense").unwrap_err(),
            RuntimeSettingsError::UnsupportedFormat
        );
    }

    #[test]
    fn short_secrets_are_rejected() {
        assert_eq!(
            derive_key("short").unwrap_err(),
            RuntimeSettingsError::MissingSecret
        );
        assert_eq!(
            derive_key("   ").unwrap_err(),
            RuntimeSettingsError::MissingSecret
        );
    }
}
