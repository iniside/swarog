//! AES-256-GCM sealing of stored secrets under a 32-byte key-encryption key (KEK) read from an
//! env variable. A sealed value is `(nonce, ciphertext)` with a fresh random nonce per seal, and
//! the caller's AAD binds it to its row: it opens only under the same KEK, AAD and nonce.

use std::ffi::OsString;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};

/// A KEK: 32 bytes, never printed (`Debug` shows `Kek(..)`).
#[derive(Clone)]
pub struct Kek([u8; 32]);

impl std::fmt::Debug for Kek {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Kek(..)")
    }
}

impl PartialEq for Kek {
    fn eq(&self, other: &Kek) -> bool {
        self.0.iter().zip(other.0.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    }
}

impl Eq for Kek {}

/// Why an env value is not a KEK. Every message names the variable and never holds the value.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum KekError {
    #[error("{env} is required: standard base64 of 32 random bytes (openssl rand -base64 32)")]
    Missing { env: String },
    #[error("invalid {env}: not UTF-8")]
    NotUtf8 { env: String },
    #[error("invalid {env}: blank; set standard base64 of 32 random bytes (openssl rand -base64 32)")]
    Blank { env: String },
    #[error("invalid {env}: not standard base64 of exactly 32 bytes (openssl rand -base64 32)")]
    Malformed { env: String },
}

impl Kek {
    /// Standard base64 of exactly 32 bytes with canonical padding, read from the env variable
    /// `env`, which the error names.
    pub fn parse(env: &str, raw: &str) -> Result<Kek, KekError> {
        if raw.trim().is_empty() {
            return Err(KekError::Blank { env: env.to_string() });
        }
        STANDARD
            .decode(raw)
            .ok()
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .map(Kek)
            .ok_or_else(|| KekError::Malformed { env: env.to_string() })
    }

    /// The KEK the value of `env` names: unset is `None`; blank, malformed or non-UTF-8 is an error.
    pub fn from_env_value(env: &str, raw: Option<OsString>) -> Result<Option<Kek>, KekError> {
        let Some(raw) = raw else { return Ok(None) };
        let raw = raw
            .into_string()
            .map_err(|_| KekError::NotUtf8 { env: env.to_string() })?;
        Kek::parse(env, &raw).map(Some)
    }

    /// [`Kek::from_env_value`] where an unset variable is an error too.
    pub fn required(env: &str, raw: Option<OsString>) -> Result<Kek, KekError> {
        Kek::from_env_value(env, raw)?.ok_or_else(|| KekError::Missing { env: env.to_string() })
    }

    fn aead(&self) -> LessSafeKey {
        let key = UnboundKey::new(&AES_256_GCM, &self.0).expect("AES-256 takes a 32-byte key");
        LessSafeKey::new(key)
    }
}

/// A seal that could not be made: the system random source or the cipher failed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SealError {
    #[error("sealing: draw a nonce from the system random source")]
    Nonce,
    #[error("sealing: seal the plaintext")]
    Seal,
}

/// Seals `plaintext` under `kek` with a fresh random nonce and `aad` as the associated data:
/// `(nonce, ciphertext)`.
pub fn seal(kek: &Kek, aad: &[u8], plaintext: &[u8]) -> Result<(Vec<u8>, Vec<u8>), SealError> {
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).map_err(|_| SealError::Nonce)?;
    let mut sealed = plaintext.to_vec();
    kek.aead()
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut sealed)
        .map_err(|_| SealError::Seal)?;
    Ok((nonce.to_vec(), sealed))
}

/// Opens a sealed value; `None` when the KEK, the AAD, the nonce or the ciphertext differ from the
/// ones it was sealed with.
pub fn open(kek: &Kek, aad: &[u8], nonce: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut buf = sealed.to_vec();
    let plain = kek.aead().open_in_place(nonce, Aad::from(aad), &mut buf).ok()?;
    Some(plain.to_vec())
}

#[cfg(test)]
mod tests;
