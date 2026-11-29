//! OpenPGP signature checks against a key pinned in the repository.
//!
//! Only the pinned key (or one of its subkeys) is ever trusted: the key file
//! must carry exactly the fingerprint the catalog names, and a signature by any
//! other key fails. Key expiry and revocation are not evaluated; replacing a
//! pinned key is a reviewed change to this repository.

use pgp::composed::{CleartextSignedMessage, Deserializable, DetachedSignature, SignedPublicKey};
use pgp::types::KeyDetails;

#[derive(Debug, thiserror::Error)]
pub enum SignatureError {
    #[error("the pinned key file cannot be read: {0}")]
    BadKey(String),
    #[error("the pinned key has fingerprint {actual}, the catalog pins {expected}")]
    FingerprintMismatch { expected: String, actual: String },
    #[error("the signature cannot be read: {0}")]
    Malformed(String),
    #[error("the signature does not match the pinned key and the checksum file")]
    Mismatch,
}

/// Upper-case hex without spaces: how fingerprints are compared.
pub fn normalize_fingerprint(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

pub struct PinnedKey {
    key: SignedPublicKey,
}

impl PinnedKey {
    /// Parses an armored key and checks its primary fingerprint.
    pub fn parse(armored: &str, fingerprint: &str) -> Result<Self, SignatureError> {
        let (key, _) = SignedPublicKey::from_string(armored)
            .map_err(|e| SignatureError::BadKey(e.to_string()))?;
        let actual = hex::encode_upper(key.fingerprint().as_bytes());
        let expected = normalize_fingerprint(fingerprint);
        if actual != expected {
            return Err(SignatureError::FingerprintMismatch { expected, actual });
        }
        Ok(Self { key })
    }

    /// Verifies a detached signature (armored or binary) over `data`.
    pub fn verify_detached(&self, data: &[u8], signature: &[u8]) -> Result<(), SignatureError> {
        let sig = if signature.starts_with(b"-----BEGIN") {
            let text = std::str::from_utf8(signature)
                .map_err(|e| SignatureError::Malformed(e.to_string()))?;
            DetachedSignature::from_string(text).map(|(s, _)| s)
        } else {
            DetachedSignature::from_bytes(signature)
        }
        .map_err(|e| SignatureError::Malformed(e.to_string()))?;

        if sig.verify(&self.key, data).is_ok()
            || self
                .key
                .public_subkeys
                .iter()
                .any(|subkey| sig.verify(subkey, data).is_ok())
        {
            Ok(())
        } else {
            Err(SignatureError::Mismatch)
        }
    }

    /// Verifies an inline-signed (cleartext) file and returns the signed text.
    pub fn verify_inline(&self, signed: &str) -> Result<String, SignatureError> {
        let (message, _) = CleartextSignedMessage::from_string(signed)
            .map_err(|e| SignatureError::Malformed(e.to_string()))?;
        if message.verify(&self.key).is_err()
            && !self
                .key
                .public_subkeys
                .iter()
                .any(|subkey| message.verify(subkey).is_ok())
        {
            return Err(SignatureError::Mismatch);
        }
        Ok(message.signed_text().replace("\r\n", "\n"))
    }
}
