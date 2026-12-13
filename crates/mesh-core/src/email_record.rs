//! Email-to-key records: how a person's mailbox key is found by email while
//! no coordinator is essential.
//!
//! A coordinator that has checked a person's sign-in signs a record linking
//! their email to their mailbox key ([`EmailKeyRecord`]). The record is not
//! kept at the coordinator alone but filed in the mesh as a signed pointer
//! ([`crate::pointer`]), whose place any device finds from the email:
//!
//! ```text
//! place = blinded key of the coordinator's public key and the email
//! ```
//!
//! ([`record_owner`], [`crate::blinded_key`]). Every coordinator on the list
//! has a place of its own for an email, so a reader looks at one place per
//! coordinator and takes the newest record that is still valid. Only the
//! coordinator can write at its place, so no one who knows an email can
//! overwrite a record with a higher version and keep the real one out, which
//! nodes could not tell apart, since they keep only the highest version.
//! Whoever signed a record is thereby known from where it was found, and the
//! pointer's signature is the coordinator's signature.
//!
//! The pointer's target is the record sealed under a key anyone who knows the
//! email can derive ([`sealing_key`]), so nodes, which do not know the email,
//! cannot read which mailbox key belongs to a place and so cannot link a
//! person's mailboxes over time.
//!
//! A record is valid for [`RECORD_LIFETIME_SECONDS`] from the moment it was
//! signed, whether or not its coordinator is still on the coordinator list,
//! so that a coordinator leaving does not make anyone unfindable at once.
//! The person's devices keep the record on nodes by storing it again, which
//! needs no key, and have it signed anew once [`RENEW_WITHIN_SECONDS`] or
//! less is left, or its coordinator has left the list.

use serde::{Deserialize, Serialize};

use crate::blinded_key::{NotAKey, blind_public_key};
use crate::node_list::CoordinatorKey;
use crate::pointer::{Pointer, PointerError, SigningKey};
use crate::sign_in::normalize_email;

/// How long a record is valid, from when it was signed: half a year, which
/// keeps a person who signs in rarely from dropping out of reach, and bounds
/// how long a coordinator that left the list for a bad reason can be
/// believed.
pub const RECORD_LIFETIME_SECONDS: u64 = 180 * 24 * 60 * 60;

/// Devices have a record signed anew once this much or less of its lifetime
/// is left, which gives a person two months to sign in.
pub const RENEW_WITHIN_SECONDS: u64 = 60 * 24 * 60 * 60;

/// How far ahead of a reader's clock a record may have been signed, for
/// clocks that differ a little.
pub const MAX_CLOCK_SKEW_SECONDS: u64 = 24 * 60 * 60;

const PLACE_CONTEXT: &[u8] = b"neoworks-mesh email record place v1";
const SEALING_CONTEXT: &str = "neoworks-mesh email record sealing key v1";

/// What a coordinator vouches for: the mailbox key of the email whose place
/// the record is found at. The email is not part of it, since the place says
/// which it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailKeyRecord {
    /// When the coordinator signed it, in Unix seconds. It is also the
    /// pointer's version, so a newer record replaces an older one at the same
    /// place.
    pub issued_at: u64,
    /// When the record stops being valid, in Unix seconds.
    pub expires_at: u64,
    /// The X25519 public key messages to this person are sealed to.
    #[serde(with = "hex")]
    pub public_key: [u8; 32],
}

/// A record that is not to be believed.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    #[error("no coordinator that is trusted could have signed a record at this place")]
    UnknownSigner,
    #[error("the pointer is not genuine: {0}")]
    BadPointer(#[from] PointerError),
    #[error("the record does not open under the key for this email")]
    Unreadable,
    #[error("the pointer's version is not the time the record says it was signed")]
    VersionMismatch,
    #[error("the record expired at {expires_at}")]
    Expired { expires_at: u64 },
    #[error("the record was signed at {issued_at}, ahead of this device's clock")]
    FromTheFuture { issued_at: u64 },
    #[error("the record is valid for longer than any record may be")]
    TooLong,
}

impl EmailKeyRecord {
    /// A record for `public_key` signed at `now`.
    pub fn issued(public_key: [u8; 32], now: u64) -> Self {
        EmailKeyRecord {
            issued_at: now,
            expires_at: now + RECORD_LIFETIME_SECONDS,
            public_key,
        }
    }

    /// Checks that the record may be believed at `now`, given the `version`
    /// of the pointer it was in.
    pub fn check(&self, version: u64, now: u64) -> Result<(), RecordError> {
        if version != self.issued_at {
            return Err(RecordError::VersionMismatch);
        }
        // A coordinator that left the list for being compromised could
        // otherwise sign records that stay valid for as long as it likes.
        if self.expires_at.saturating_sub(self.issued_at) > RECORD_LIFETIME_SECONDS {
            return Err(RecordError::TooLong);
        }
        if self.issued_at > now + MAX_CLOCK_SKEW_SECONDS {
            return Err(RecordError::FromTheFuture {
                issued_at: self.issued_at,
            });
        }
        if now >= self.expires_at {
            return Err(RecordError::Expired {
                expires_at: self.expires_at,
            });
        }
        Ok(())
    }

    /// Whether a device should have the record signed anew at `now`.
    pub fn is_due_for_renewal(&self, now: u64) -> bool {
        self.expires_at.saturating_sub(now) <= RENEW_WITHIN_SECONDS
    }
}

/// The key under which `coordinator`'s record for `email` is filed.
pub fn record_owner(coordinator: &CoordinatorKey, email: &str) -> Result<[u8; 32], NotAKey> {
    blind_public_key(&coordinator.0, &place_label(email))
}

/// The key `email`'s record, signed by `coordinator`, is sealed under. Anyone
/// who knows the email can derive it; nodes, which see only the place, cannot.
pub fn sealing_key(coordinator: &CoordinatorKey, email: &str) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key(SEALING_CONTEXT);
    hasher.update(&coordinator.0);
    hasher.update(normalize_email(email).as_bytes());
    *hasher.finalize().as_bytes()
}

/// The pointer a coordinator files for `email` with `record` sealed as
/// `sealed`, signed with the coordinator's `key`.
pub fn sign_record(
    key: &SigningKey,
    email: &str,
    record: &EmailKeyRecord,
    sealed: Vec<u8>,
) -> Result<Pointer, PointerError> {
    Pointer::sign_blinded(key, &place_label(email), record.issued_at, sealed)
}

/// What the blinding of the coordinator's key is for: the email, normalized
/// so that `Ana@Example.org ` and `ana@example.org` share a place.
fn place_label(email: &str) -> Vec<u8> {
    let mut label = PLACE_CONTEXT.to_vec();
    label.extend_from_slice(normalize_email(email).as_bytes());
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coordinator(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn listed(seed: u8) -> CoordinatorKey {
        CoordinatorKey(coordinator(seed).verifying_key().to_bytes())
    }

    #[test]
    fn a_place_belongs_to_one_coordinator_and_one_email_in_any_case() {
        let place = record_owner(&listed(1), "Ana@Example.org ").unwrap();

        assert_eq!(place, record_owner(&listed(1), "ana@example.org").unwrap());
        assert_ne!(place, record_owner(&listed(2), "ana@example.org").unwrap());
        assert_ne!(place, record_owner(&listed(1), "bob@example.org").unwrap());
    }

    #[test]
    fn only_the_coordinator_writes_at_its_place() {
        let record = EmailKeyRecord::issued([7; 32], 1_000);
        let place = record_owner(&listed(1), "ana@example.org").unwrap();

        let by_coordinator = sign_record(
            &coordinator(1),
            "ana@example.org",
            &record,
            b"sealed".to_vec(),
        )
        .unwrap();
        let by_stranger = sign_record(
            &coordinator(2),
            "ana@example.org",
            &record,
            b"sealed".to_vec(),
        )
        .unwrap();

        assert_eq!(by_coordinator.owner, place);
        assert_eq!(by_coordinator.verify(), Ok(()));
        assert_ne!(by_stranger.owner, place);
    }

    #[test]
    fn the_sealing_key_is_the_same_for_anyone_who_knows_the_email() {
        let key = sealing_key(&listed(1), "ana@example.org");

        assert_eq!(key, sealing_key(&listed(1), " Ana@Example.org"));
        assert_ne!(key, sealing_key(&listed(2), "ana@example.org"));
        assert_ne!(key, sealing_key(&listed(1), "bob@example.org"));
    }

    #[test]
    fn a_record_is_valid_from_signing_until_it_expires() {
        let record = EmailKeyRecord::issued([7; 32], 1_000);

        assert_eq!(record.check(1_000, 1_000), Ok(()));
        assert_eq!(
            record.check(1_000, 1_000 + RECORD_LIFETIME_SECONDS - 1),
            Ok(())
        );
        assert_eq!(
            record.check(1_000, 1_000 + RECORD_LIFETIME_SECONDS),
            Err(RecordError::Expired {
                expires_at: 1_000 + RECORD_LIFETIME_SECONDS
            })
        );
    }

    #[test]
    fn a_record_signed_far_ahead_of_the_clock_is_refused() {
        let record = EmailKeyRecord::issued([7; 32], 1_000_000);

        assert_eq!(
            record.check(1_000_000, 1_000_000 - MAX_CLOCK_SKEW_SECONDS),
            Ok(())
        );
        assert_eq!(
            record.check(1_000_000, 1_000_000 - MAX_CLOCK_SKEW_SECONDS - 1),
            Err(RecordError::FromTheFuture {
                issued_at: 1_000_000
            })
        );
    }

    #[test]
    fn a_record_that_outlasts_the_lifetime_or_misstates_its_version_is_refused() {
        let mut long = EmailKeyRecord::issued([7; 32], 1_000);
        long.expires_at += 1;

        assert_eq!(long.check(1_000, 1_000), Err(RecordError::TooLong));
        assert_eq!(
            EmailKeyRecord::issued([7; 32], 1_000).check(999, 1_000),
            Err(RecordError::VersionMismatch)
        );
    }

    #[test]
    fn a_record_is_due_for_renewal_in_its_last_two_months() {
        let record = EmailKeyRecord::issued([7; 32], 0);
        let due_at = RECORD_LIFETIME_SECONDS - RENEW_WITHIN_SECONDS;

        assert!(!record.is_due_for_renewal(due_at - 1));
        assert!(record.is_due_for_renewal(due_at));
        assert!(record.is_due_for_renewal(RECORD_LIFETIME_SECONDS + 5));
    }
}
