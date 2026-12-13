//! Finding a person's mailbox key by email, in the mesh, and keeping the
//! record that says so alive (`mesh_core::email_record` describes the
//! records and where they are filed).
//!
//! A coordinator signs a record and hands it out as a signed pointer
//! ([`issue_record`]); the person's device stores it on nodes. Anyone then
//! reads the pointers of the coordinators they trust ([`find_record`]) and
//! takes the newest record that is genuine and has not expired, with no
//! coordinator involved. A coordinator answering a lookup does the same, and
//! hands the pointer on; the asker checks it again ([`open_record`]).
//!
//! The device renews the record in two ways ([`keep_record`]). Storing the
//! pointer again extends its lease on the nodes and needs no key. Once the
//! record is nearly out of time, or its coordinator has left the list, the
//! device has a coordinator on the list sign a new one, which means signing
//! in there, so it needs the password.

use std::time::Duration;

use futures::future::join_all;
use mesh_core::email_record::{
    EmailKeyRecord, RecordError, record_owner, sealing_key, sign_record,
};
use mesh_core::node_list::{CoordinatorKey, CoordinatorList};
use mesh_core::pointer::{Pointer, PointerError, SigningKey};

use crate::encryption::{MessageKey, open_message, seal_message};
use crate::mailboxes::{MailboxKeyError, publish_key};
use crate::node_client::NodeClient;
use crate::node_list::NodeList;
use crate::pointers::{WritePointerError, read_pointer, write_pointer};
use crate::sign_in::auth_key;

/// A record that is genuine, with the pointer it came in.
#[derive(Clone, Debug)]
pub struct FoundRecord {
    pub pointer: Pointer,
    /// The coordinator that signed it.
    pub signer: CoordinatorKey,
    pub record: EmailKeyRecord,
}

/// What [`keep_record`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Kept {
    /// The record was stored again, which extended its lease, and has time
    /// left.
    LeaseExtended,
    /// The record was stored again, but is due to be signed anew, which
    /// needs the password, and none was given.
    DueForSigning,
    /// A coordinator signed a new record, which is now stored.
    SignedAnew { by: CoordinatorKey },
}

/// A record that could not be kept.
#[derive(Debug, thiserror::Error)]
pub enum KeepError {
    #[error("no valid record is stored, and signing one needs the password")]
    NeedsSignIn,
    #[error("wrong email or password")]
    WrongPassword,
    #[error("no coordinator on the list signed a record")]
    NoCoordinatorSigned,
    #[error("storing the record: {0}")]
    Write(#[from] WritePointerError),
}

/// What [`keep_record`] keeps.
pub struct RecordToKeep<'a> {
    pub email: &'a str,
    /// The mailbox key the record has to name.
    pub mailbox_key: [u8; 32],
    /// What a coordinator needs to sign a record, or `None` when the password
    /// is not at hand, as in a job that runs by itself: the record is then
    /// only stored again.
    pub password: Option<&'a str>,
}

/// The coordinators on `list`.
pub fn listed_keys(list: &CoordinatorList) -> Vec<CoordinatorKey> {
    list.coordinators
        .iter()
        .map(|coordinator| coordinator.key)
        .collect()
}

/// The pointer holding a record that links `email` to `mailbox_key`, signed
/// at `now` with the coordinator's `key` and valid until `expires_at`, which
/// is `RECORD_LIFETIME_SECONDS` (`mesh_core::email_record`) after `now` for a record about to be
/// stored for the first time. This is what a coordinator hands out; nobody
/// else can make one that [`open_record`] accepts for it.
///
/// A coordinator that vouches for a record another one signed gives it the
/// same `expires_at`, so passing a record on does not lengthen its life.
pub fn issue_record(
    key: &SigningKey,
    email: &str,
    mailbox_key: [u8; 32],
    now: u64,
    expires_at: u64,
) -> Result<Pointer, PointerError> {
    let record = EmailKeyRecord {
        issued_at: now,
        expires_at,
        public_key: mailbox_key,
    };
    let signer = CoordinatorKey(key.verifying_key().to_bytes());
    let sealing_key = MessageKey::from_bytes(sealing_key(&signer, email));
    // A record is plain integers and bytes, which always serialize.
    let json = serde_json::to_vec(&record).expect("a record serializes");
    sign_record(key, email, &record, seal_message(&sealing_key, &json))
}

/// The record `pointer` holds for `email`, once it is found to be signed by a
/// coordinator in `trusted` and to be valid at `now`.
///
/// The signer is told by the place: a pointer is filed under a key only one
/// coordinator can sign for, so a pointer under any other key is refused,
/// whatever it says inside. `trusted` is the coordinators on the device's
/// list, and those that left it since and whose records are still believed.
pub fn open_record(
    pointer: &Pointer,
    trusted: &[CoordinatorKey],
    email: &str,
    now: u64,
) -> Result<FoundRecord, RecordError> {
    let signer = signer_of(pointer, trusted, email).ok_or(RecordError::UnknownSigner)?;
    pointer.verify()?;
    let sealing_key = MessageKey::from_bytes(sealing_key(&signer, email));
    let json = open_message(&sealing_key, &pointer.target).map_err(|_| RecordError::Unreadable)?;
    let record: EmailKeyRecord =
        serde_json::from_slice(&json).map_err(|_| RecordError::Unreadable)?;
    record.check(pointer.version, now)?;
    Ok(FoundRecord {
        pointer: pointer.clone(),
        signer,
        record,
    })
}

/// The coordinator in `trusted` whose place for `email` `pointer` is under.
fn signer_of(pointer: &Pointer, trusted: &[CoordinatorKey], email: &str) -> Option<CoordinatorKey> {
    for coordinator in trusted {
        let Ok(owner) = record_owner(coordinator, email) else {
            continue;
        };
        if owner == pointer.owner {
            return Some(*coordinator);
        }
    }
    None
}

/// The newest valid record of `email` that a coordinator in `trusted` signed,
/// read from the nodes `list` names, or `None` when there is none.
///
/// Each coordinator has a place of its own, so this asks the ten nodes of
/// each. A node that withholds a record cannot make a reader accept a worse
/// one, only miss the newest of the places it holds.
pub async fn find_record(
    client: &NodeClient,
    list: &NodeList,
    trusted: &[CoordinatorKey],
    email: &str,
    now: u64,
) -> Option<FoundRecord> {
    let reads = trusted.iter().map(|coordinator| async move {
        let owner = record_owner(coordinator, email).ok()?;
        let read = read_pointer(client, list, &owner, None).await.ok()?;
        open_record(&read.pointer, &[*coordinator], email, now).ok()
    });
    join_all(reads)
        .await
        .into_iter()
        .flatten()
        .max_by_key(|found| found.record.issued_at)
}

/// Keeps the record of `wanted.email` stored and valid, for `lease`.
///
/// A record from a coordinator on `coordinators` that is not near its end is
/// stored again, which extends its lease. Otherwise, such as when its
/// coordinator has left the list, a coordinator on the list signs a new one,
/// which needs `wanted.password`; the first that does is taken, and the
/// others are left alone.
pub async fn keep_record(
    client: &NodeClient,
    list: &NodeList,
    coordinators: &CoordinatorList,
    wanted: &RecordToKeep<'_>,
    lease: Duration,
    now: u64,
) -> Result<Kept, KeepError> {
    let trusted = listed_keys(coordinators);
    let found = find_record(client, list, &trusted, wanted.email, now).await;
    // A record of another key is the person's old one, which signing a new
    // record replaces.
    let current = found.filter(|found| found.record.public_key == wanted.mailbox_key);
    if let Some(current) = &current {
        write_pointer(client, list, &current.pointer, lease).await?;
        if !current.record.is_due_for_renewal(now) {
            return Ok(Kept::LeaseExtended);
        }
    }
    let Some(password) = wanted.password else {
        return match current {
            Some(_) => Ok(Kept::DueForSigning),
            None => Err(KeepError::NeedsSignIn),
        };
    };
    let signed = sign_anew(client, coordinators, wanted, password, now).await?;
    write_pointer(client, list, &signed.pointer, lease).await?;
    Ok(Kept::SignedAnew { by: signed.signer })
}

/// A record signed anew by the first coordinator of `coordinators` that signs
/// one for `wanted`.
async fn sign_anew(
    client: &NodeClient,
    coordinators: &CoordinatorList,
    wanted: &RecordToKeep<'_>,
    password: &str,
    now: u64,
) -> Result<FoundRecord, KeepError> {
    let mut password_refused = false;
    for coordinator in &coordinators.coordinators {
        let pointer = match publish_at(client, &coordinator.url, wanted, password).await {
            Ok(pointer) => pointer,
            // A coordinator without an account of this email answers the
            // same, so another may still know it.
            Err(MailboxKeyError::WrongPassword) => {
                password_refused = true;
                continue;
            }
            Err(error) => {
                eprintln!("{}: {error}", coordinator.url);
                continue;
            }
        };
        // A coordinator could answer with a record of another key, or one
        // that it did not sign itself; only the one asked, for the key
        // wanted, counts.
        let signed = open_record(&pointer, &[coordinator.key], wanted.email, now);
        match signed {
            Ok(signed) if signed.record.public_key == wanted.mailbox_key => return Ok(signed),
            _ => continue,
        }
    }
    if password_refused {
        return Err(KeepError::WrongPassword);
    }
    Err(KeepError::NoCoordinatorSigned)
}

/// Signs in at `coordinator` with `password` and has it sign a record for
/// `wanted`.
async fn publish_at(
    client: &NodeClient,
    coordinator: &str,
    wanted: &RecordToKeep<'_>,
    password: &str,
) -> Result<Pointer, MailboxKeyError> {
    let auth_key = auth_key(client, coordinator, wanted.email, password).await?;
    publish_key(
        client,
        coordinator,
        wanted.email,
        auth_key,
        wanted.mailbox_key,
    )
    .await
}

#[cfg(test)]
mod tests {
    use mesh_core::email_record::RECORD_LIFETIME_SECONDS;

    use super::*;

    fn coordinator(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn listed(seed: u8) -> CoordinatorKey {
        CoordinatorKey(coordinator(seed).verifying_key().to_bytes())
    }

    /// The record of `ana@example.org` for the mailbox key `[7; 32]`, signed
    /// at 1,000 by coordinator `seed`.
    fn signed_by(seed: u8) -> Pointer {
        let expires_at = 1_000 + RECORD_LIFETIME_SECONDS;
        issue_record(
            &coordinator(seed),
            "ana@example.org",
            [7; 32],
            1_000,
            expires_at,
        )
        .unwrap()
    }

    #[test]
    fn a_trusted_coordinators_record_opens_for_its_email_in_any_case() {
        let pointer = signed_by(1);

        let found = open_record(&pointer, &[listed(1), listed(2)], "Ana@Example.org ", 2_000);

        let found = found.unwrap();
        assert_eq!(found.record.public_key, [7; 32]);
        assert_eq!(found.signer, listed(1));
    }

    #[test]
    fn a_record_signed_by_a_key_not_on_the_list_is_refused() {
        let pointer = signed_by(9);

        let found = open_record(&pointer, &[listed(1), listed(2)], "ana@example.org", 2_000);

        assert_eq!(found.unwrap_err(), RecordError::UnknownSigner);
    }

    #[test]
    fn a_record_is_refused_for_any_other_email() {
        let pointer = signed_by(1);

        let found = open_record(&pointer, &[listed(1)], "bob@example.org", 2_000);

        assert_eq!(found.unwrap_err(), RecordError::UnknownSigner);
    }

    #[test]
    fn an_expired_record_is_refused() {
        let pointer = signed_by(1);
        let expires_at = 1_000 + RECORD_LIFETIME_SECONDS;

        let found = open_record(&pointer, &[listed(1)], "ana@example.org", expires_at);

        assert_eq!(found.unwrap_err(), RecordError::Expired { expires_at });
    }

    #[test]
    fn a_changed_record_is_refused() {
        let mut pointer = signed_by(1);
        pointer.target[0] ^= 1;

        let found = open_record(&pointer, &[listed(1)], "ana@example.org", 2_000);

        assert_eq!(
            found.unwrap_err(),
            RecordError::BadPointer(PointerError::BadSignature)
        );
    }

    #[test]
    fn a_record_of_a_coordinator_that_left_is_valid_while_its_key_is_still_trusted() {
        let pointer = signed_by(1);
        let after_it_left = [listed(2)];
        let still_trusted = [listed(2), listed(1)];

        let refused = open_record(&pointer, &after_it_left, "ana@example.org", 2_000);
        let believed = open_record(&pointer, &still_trusted, "ana@example.org", 2_000);

        assert_eq!(refused.unwrap_err(), RecordError::UnknownSigner);
        assert_eq!(believed.unwrap().record.public_key, [7; 32]);
    }
}
