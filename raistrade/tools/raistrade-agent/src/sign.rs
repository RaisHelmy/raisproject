//! ed25519 signatures with public keys pinned in the binary. Strategy bundles (signed by RaisTrade)
//! and agent releases (signed on the build host) are refused unless they verify against these keys.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};

/// Release signing key (private half stays on the build host: ~/.config/raistrade/release_ed25519.pem).
pub const RELEASE_KEY: &str = "79e525502e602618dd09c803efb554fedade0d83c932c06b2a25fbe11775c1f7";
/// Bundle signing key (private half is the RaisTrade Worker secret BUNDLE_SIGNING_KEY).
pub const BUNDLE_KEY: &str = "efa6d337c8dfc23dea7947197519c60432d1be0941ddde1b81da611263344179";

fn key(hex: &str) -> Result<VerifyingKey, String> {
    let mut b = [0u8; 32];
    if hex.len() != 64 { return Err("bad pinned key".into()); }
    for (i, out) in b.iter_mut().enumerate() { *out = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| "bad pinned key")?; }
    VerifyingKey::from_bytes(&b).map_err(|e| e.to_string())
}

pub fn b64(s: &str) -> Result<Vec<u8>, String> { B64.decode(s.trim()).map_err(|e| format!("bad base64: {e}")) }

/// Verifies `sig_b64` over `msg` with the pinned key `pinned`.
pub fn verify(pinned: &str, msg: &[u8], sig_b64: &str) -> Result<(), String> {
    let sig = Signature::from_slice(&b64(sig_b64)?).map_err(|_| "malformed signature".to_string())?;
    key(pinned)?.verify(msg, &sig).map_err(|_| "signature does not verify against the pinned key".to_string())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    /// Test-only key pair; `verify_with` lets tests use it in place of the pinned keys.
    pub fn test_key() -> SigningKey { SigningKey::from_bytes(&[7u8; 32]) }
    pub fn test_pub_hex() -> String { test_key().verifying_key().to_bytes().iter().map(|b| format!("{b:02x}")).collect() }
    pub fn sign(msg: &[u8]) -> String { B64.encode(test_key().sign(msg).to_bytes()) }

    #[test]
    fn pinned_keys_parse() { assert!(key(RELEASE_KEY).is_ok() && key(BUNDLE_KEY).is_ok() && RELEASE_KEY != BUNDLE_KEY); }

    #[test]
    fn verifies_and_rejects() {
        let pk = test_pub_hex();
        let s = sign(b"hello");
        assert!(verify(&pk, b"hello", &s).is_ok());
        assert!(verify(&pk, b"hellO", &s).is_err());
        assert!(verify(BUNDLE_KEY, b"hello", &s).is_err(), "a different key must not verify");
        assert!(verify(&pk, b"hello", "!!").is_err());
    }
}
