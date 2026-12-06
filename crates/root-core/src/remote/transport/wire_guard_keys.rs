//! A WireGuard key pair, in the text form `wg` and the config files use (base64 of the 32 raw bytes).

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;

const KEY_BYTES: usize = 32;
const KEY_TEXT_LEN: usize = 44;

#[derive(Clone, PartialEq, Eq)]
pub struct WireGuardKeyPair {
    pub private_key: String,
    pub public_key: String,
}

impl std::fmt::Debug for WireGuardKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WireGuardKeyPair {{ public_key: {:?}, private_key: <hidden> }}", self.public_key)
    }
}

impl WireGuardKeyPair {
    pub fn generate() -> Self {
        let mut raw = [0u8; KEY_BYTES];
        OsRng.fill_bytes(&mut raw);
        let pair = Self::make(&raw);
        raw.zeroize();
        pair
    }

    pub fn make(raw_private: &[u8; KEY_BYTES]) -> Self {
        let secret = StaticSecret::from(*raw_private);
        Self {
            private_key: STANDARD.encode(raw_private),
            public_key: STANDARD.encode(PublicKey::from(&secret).as_bytes()),
        }
    }

    /// The public key for a private key in text form, or None when the text is not a valid key.
    pub fn public_key_for_private(text: &str) -> Option<String> {
        let mut data = STANDARD.decode(text).ok()?;
        let raw: Result<[u8; KEY_BYTES], _> = data.as_slice().try_into();
        data.zeroize();
        let mut raw = raw.ok()?;
        let public = PublicKey::from(&StaticSecret::from(raw));
        raw.zeroize();
        Some(STANDARD.encode(public.as_bytes()))
    }

    pub fn is_valid_public_key(text: &str) -> bool {
        let Ok(data) = STANDARD.decode(text) else { return false };
        data.len() == KEY_BYTES && text.chars().count() == KEY_TEXT_LEN
    }
}
