//! Viso's per-app secret (connect flow with `key=v1`, Viso `docs/dapp-integration.md`
//! §2): Viso derives a secret from the persona key and the app's contract id, the
//! same on every device, and returns it sealed to a one-time X25519 key the app
//! sent as the challenge's nonce, in the callback fragment `#esk=<viso epk>.<ct>`.
//!
//! - `shared = X25519(our secret, viso_epk)`
//! - `key = HKDF-SHA256(ikm = shared, salt = viso_epk ‖ our epk, info = "viso connect v1 app secret")`
//! - `secret = AES-256-GCM-open(key, nonce = 0¹², ct, aad = challenge)`
//!
//! Viso also makes the secret the app key: the challenge it signs and returns
//! is `wd1.<public key of the secret as an Ed25519 seed>.<our epk>`, not ours.
//! The vault key private collections are sealed with is derived from it
//! ([`vault_key`]), so every device the persona signs in on can read them.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use curve25519_dalek::montgomery::MontgomeryPoint;
use hkdf::Hkdf;
use sha2::Sha256;

/// Our one-time X25519 public key for `secret` (sent hex as the challenge nonce and `epk`).
pub fn epk(secret: &[u8; 32]) -> [u8; 32] {
    MontgomeryPoint::mul_base_clamped(*secret).to_bytes()
}

/// The AES key for a v1 reply (Viso's documented derivation).
pub fn reply_key(shared: &[u8; 32], viso_epk: &[u8; 32], our_epk: &[u8; 32]) -> [u8; 32] {
    let salt = [viso_epk.as_slice(), our_epk].concat();
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&salt), shared)
        .expand(b"viso connect v1 app secret", &mut key)
        .expect("32 bytes is a valid HKDF-SHA256 length");
    key
}

/// Opens the `esk` fragment value (`<viso_epk hex>.<ciphertext hex>`) of the
/// sign-in with `challenge` (`wd1.<app key>.<our epk hex>`), using our one-time `secret`.
pub fn open_app_secret(secret: &[u8; 32], esk: &str, challenge: &str) -> Result<[u8; 32], String> {
    let our_epk = epk(secret);
    if !challenge.ends_with(&format!(".{}", crate::hex(&our_epk))) {
        return Err("the sign-in's challenge does not carry our key".into());
    }
    let (v, ct) = esk.split_once('.').ok_or("Viso's app secret is malformed")?;
    let viso_epk: [u8; 32] =
        crate::unhex(v).and_then(|b| b.try_into().ok()).ok_or("Viso's key in the app secret is malformed")?;
    let ct = crate::unhex(ct).ok_or("Viso's app secret is malformed")?;
    let shared = MontgomeryPoint(viso_epk).mul_clamped(*secret).to_bytes();
    let key = reply_key(&shared, &viso_epk, &our_epk);
    Aes256Gcm::new((&key).into())
        .decrypt(Nonce::from_slice(&[0u8; 12]), Payload { msg: &ct, aad: challenge.as_bytes() })
        .map_err(|_| "Viso's app secret does not open".to_string())?
        .try_into()
        .map_err(|_| "Viso's app secret has the wrong length".into())
}

/// The vault key private collections are sealed with, from Viso's app secret.
pub fn vault_key(app_secret: &[u8; 32]) -> [u8; 32] {
    blake3::derive_key("clover-reader v1 vault key", app_secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_visos_test_vector() {
        let key = reply_key(&[1; 32], &[2; 32], &[3; 32]);
        assert_eq!(crate::hex(&key), "19d4be8a0f28c60650e355bd8db0549ca0db302e5330c0c7353725981de879d2");
    }

    /// Plays Viso: seals a secret to our epk the documented way, and we open it.
    #[test]
    fn opens_what_viso_seals() {
        let ours = [7u8; 32];
        let our_epk = epk(&ours);
        let challenge = format!("wd1.{}.{}", "ab".repeat(32), crate::hex(&our_epk));
        let viso_secret = [9u8; 32];
        let viso_epk = MontgomeryPoint::mul_base_clamped(viso_secret).to_bytes();
        let shared = MontgomeryPoint(our_epk).mul_clamped(viso_secret).to_bytes();
        let key = reply_key(&shared, &viso_epk, &our_epk);
        let app_secret = [42u8; 32];
        let ct = Aes256Gcm::new((&key).into())
            .encrypt(Nonce::from_slice(&[0; 12]), Payload { msg: &app_secret, aad: challenge.as_bytes() })
            .unwrap();
        let esk = format!("{}.{}", crate::hex(&viso_epk), crate::hex(&ct));
        assert_eq!(open_app_secret(&ours, &esk, &challenge).unwrap(), app_secret);
        // bound to this sign-in's challenge, and to our key
        let other = format!("wd1.{}.{}", "cd".repeat(32), crate::hex(&our_epk));
        assert!(open_app_secret(&ours, &esk, &other).is_err());
        assert!(open_app_secret(&[8; 32], &esk, &challenge).is_err());
        assert_ne!(vault_key(&app_secret), app_secret);
    }
}
