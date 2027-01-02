//! Seals a value to a gateway key: HPKE in base mode (RFC 9180) with DHKEM(X25519, HKDF-SHA256),
//! HKDF-SHA256 and ChaCha20-Poly1305, as sluice opens it.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hpke::aead::ChaCha20Poly1305;
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256;
use hpke::{Deserializable as _, Kem, OpModeS, Serializable as _, single_shot_seal};

/// The longest a value may be, in bytes: it goes in a header.
const MAX_VALUE: usize = 8 << 10;

/// Why a value was not sealed. It says nothing of the value but what is wrong with its form.
#[derive(Debug, thiserror::Error)]
pub enum SealError {
    /// There is no value.
    #[error("the value is empty")]
    Empty,
    /// It is longer than sluice takes.
    #[error("the value is above {MAX_VALUE} bytes")]
    Long,
    /// It is not text.
    #[error("the value is not UTF-8")]
    NotText,
    /// It would break out of its header.
    #[error("the value holds a control character other than a tab")]
    Control,
    /// The key or the seal failed.
    #[error("it cannot be sealed: {0}")]
    Hpke(#[from] hpke::HpkeError),
    /// The fields could not be written.
    #[error("its fields cannot be written: {0}")]
    Fields(#[from] serde_json::Error),
}

/// Refuses a value that sluice could not put into a header. Sluice takes a table with one that it
/// cannot use, and only the box would find out.
///
/// # Errors
///
/// What is wrong with it.
pub fn check_value(value: &[u8]) -> Result<(), SealError> {
    if value.is_empty() {
        return Err(SealError::Empty);
    }
    if value.len() > MAX_VALUE {
        return Err(SealError::Long);
    }
    let text = std::str::from_utf8(value).map_err(|_| SealError::NotText)?;
    if text
        .chars()
        .any(|c| c != '\t' && (c < ' ' || c == '\u{7f}'))
    {
        return Err(SealError::Control);
    }
    Ok(())
}

/// Seals `value` to the X25519 public key `key` under `info`: the encapsulated key followed by the
/// ciphertext, in standard base64.
///
/// # Errors
///
/// When the key is not one, or the seal fails.
pub fn seal(key: &[u8], info: &[u8], value: &[u8]) -> Result<String, SealError> {
    let key = <X25519HkdfSha256 as Kem>::PublicKey::from_bytes(key)?;
    let (encapped, ciphertext) = single_shot_seal::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
        &OpModeS::Base,
        &key,
        info,
        value,
        &[],
    )?;
    let mut sealed = encapped.to_bytes().to_vec();
    sealed.extend_from_slice(&ciphertext);
    Ok(STANDARD.encode(sealed))
}
