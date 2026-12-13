//! Blinded keys: a public key that anyone can derive from a signer's public
//! key and a label, but that only the signer can sign with.
//!
//! A signed pointer is filed under its owner's public key, and nodes keep
//! only the highest version they were given. If the owner key were derived
//! from a name alone, such as an email, anyone who knows the name could
//! write a record with a high version there and keep the real one out.
//! A blinded key closes that: the place is derived from the signer's public
//! key and the name, so a reader finds it, but the signature has to come from
//! the signer.
//!
//! With the signer's secret scalar `a` and public key `A = a·B`, the label
//! gives a scalar `h`, and the blinded public key is `h·A`. The signer signs
//! with `h·a`, which is the secret scalar of `h·A`, and a second prefix for
//! the nonce so that signatures under different labels never reuse a nonce.
//! The result is an ordinary Ed25519 signature, so nodes and clients check it
//! as any other. This is the construction Tor uses to hide onion service
//! keys, with BLAKE3 in place of SHA3 to derive `h`.
//!
//! The blinded key cannot be linked back to the signer's key or to the label
//! without knowing both, which is what keeps nodes from reading names off
//! their disks.

use curve25519_dalek::scalar::Scalar;
use ed25519_dalek::hazmat::{ExpandedSecretKey, raw_sign};
use ed25519_dalek::{Sha512, SigningKey, VerifyingKey};

const FACTOR_CONTEXT: &str = "neoworks-mesh blinding factor v1";
const NONCE_PREFIX_CONTEXT: &str = "neoworks-mesh blinded nonce prefix v1";

/// A public key that cannot be blinded.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the key is not a valid Ed25519 public key")]
pub struct NotAKey;

/// The public key `signer` has for `label`: the key a record about `label`
/// is filed under, and signed with by [`sign`].
pub fn blind_public_key(signer: &[u8; 32], label: &[u8]) -> Result<[u8; 32], NotAKey> {
    let signer_key = VerifyingKey::from_bytes(signer).map_err(|_| NotAKey)?;
    let blinded = signer_key.to_edwards() * factor(signer, label);
    Ok(blinded.compress().to_bytes())
}

/// Signs `message` with the key that goes with [`blind_public_key`] of
/// `key`'s public key and `label`.
pub fn sign(key: &SigningKey, label: &[u8], message: &[u8]) -> Result<[u8; 64], NotAKey> {
    let signer = key.verifying_key().to_bytes();
    let blinded_public_key = blind_public_key(&signer, label)?;
    let original = ExpandedSecretKey::from(&key.to_bytes());
    let blinded = ExpandedSecretKey {
        scalar: original.scalar * factor(&signer, label),
        // A fresh prefix per label: with the same one, two messages signed
        // under different labels would share a nonce component, and anyone
        // holding both signatures could solve for the secret scalar.
        hash_prefix: nonce_prefix(&original.hash_prefix, label),
    };
    let blinded_key = VerifyingKey::from_bytes(&blinded_public_key).map_err(|_| NotAKey)?;
    Ok(raw_sign::<Sha512>(&blinded, message, &blinded_key).to_bytes())
}

/// The scalar `h` that blinds `signer`'s key for `label`.
fn factor(signer: &[u8; 32], label: &[u8]) -> Scalar {
    let mut hasher = blake3::Hasher::new_derive_key(FACTOR_CONTEXT);
    hasher.update(signer);
    hasher.update(label);
    // 64 bytes reduced modulo the group order, so the factor is uniform.
    let mut wide = [0u8; 64];
    hasher.finalize_xof().fill(&mut wide);
    Scalar::from_bytes_mod_order_wide(&wide)
}

fn nonce_prefix(original: &[u8; 32], label: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key(NONCE_PREFIX_CONTEXT);
    hasher.update(original);
    hasher.update(label);
    *hasher.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::Signature;

    use super::*;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn public(seed: u8) -> [u8; 32] {
        key(seed).verifying_key().to_bytes()
    }

    #[test]
    fn the_signer_signs_for_the_blinded_key_and_anyone_can_check_it() {
        let blinded = blind_public_key(&public(1), b"ana@example.org").unwrap();

        let signature = sign(&key(1), b"ana@example.org", b"a record").unwrap();

        let verifying_key = VerifyingKey::from_bytes(&blinded).unwrap();
        let checked = verifying_key.verify_strict(b"a record", &Signature::from_bytes(&signature));
        assert!(checked.is_ok());
    }

    #[test]
    fn the_blinded_key_is_neither_the_signers_nor_another_labels() {
        let ana = blind_public_key(&public(1), b"ana@example.org").unwrap();
        let bob = blind_public_key(&public(1), b"bob@example.org").unwrap();
        let other_signer = blind_public_key(&public(2), b"ana@example.org").unwrap();

        assert_ne!(ana, public(1));
        assert_ne!(ana, bob);
        assert_ne!(ana, other_signer);
        assert_eq!(
            ana,
            blind_public_key(&public(1), b"ana@example.org").unwrap()
        );
    }

    #[test]
    fn nobody_else_signs_for_a_blinded_key() {
        let blinded = blind_public_key(&public(1), b"ana@example.org").unwrap();
        let verifying_key = VerifyingKey::from_bytes(&blinded).unwrap();

        // A stranger who knows the label and the signer's public key, and
        // the signer's own key signing for another label.
        let by_stranger = sign(&key(2), b"ana@example.org", b"a record").unwrap();
        let for_other_label = sign(&key(1), b"bob@example.org", b"a record").unwrap();
        let by_plain_key = {
            use ed25519_dalek::Signer;
            key(1).sign(b"a record").to_bytes()
        };

        for signature in [by_stranger, for_other_label, by_plain_key] {
            let checked =
                verifying_key.verify_strict(b"a record", &Signature::from_bytes(&signature));
            assert!(checked.is_err());
        }
    }

    #[test]
    fn a_key_that_is_no_point_cannot_be_blinded() {
        let mut not_a_point = [0u8; 32];
        // The y coordinate 2 has no point on the curve.
        not_a_point[0] = 2;

        assert_eq!(blind_public_key(&not_a_point, b"label"), Err(NotAKey));
    }
}
