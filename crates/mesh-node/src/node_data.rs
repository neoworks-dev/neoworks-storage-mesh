//! Everything a node keeps in its data directory, opened together.
//!
//! ```text
//! <data>/node.key                 the node's own key; its id is the hash
//! <data>/pieces/<64 hex digits>   one file per piece, unless they are kept
//!                                 in a bucket
//! <data>/leases.sqlite3           when each piece's lease ends
//! <data>/activity.sqlite3         what the node stored, renewed and answered
//! <data>/pointers.sqlite3         signed pointers and their leases
//! <data>/tabs.sqlite3             paid tabs and what they hold
//! <data>/mailboxes.sqlite3        mailbox messages and their leases
//! <data>/dashboard_setup_code     the dashboard's one-time setup code, until used
//! <data>/dashboard_password.json  the hash of the dashboard's password
//! <data>/offered_capacity.json    the space the operator offers
//! <data>/onboarding.json          the newest speed test and whether the space was chosen
//! <data>/operator_email           the email of the account earnings go to
//! <data>/operator_account.key     that account's secret, readable by the node's user only
//! ```
//!
//! The dashboard's files are written only by a node that serves a
//! dashboard, and are not opened with the rest.

use std::path::Path;

use mesh_core::NodeId;
use mesh_core::pointer::SigningKey;
use mesh_core::protocol::NodeIdentity;

use crate::bucket::Bucket;
use crate::mailbox_store::MailboxStore;
use crate::node_key::{self, NodeKeyError};
use crate::piece_store::{PieceStore, StoreError};
use crate::pointer_store::PointerStore;
use crate::tab_book::TabBook;

/// A node's pieces, pointers, tabs, mailboxes and key.
pub struct NodeData {
    pub pieces: PieceStore,
    pub pointers: PointerStore,
    pub tabs: TabBook,
    pub mailboxes: MailboxStore,
    pub key: SigningKey,
}

/// A data directory that could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("pieces: {0}")]
    Pieces(#[from] StoreError),
    #[error("pointers, tabs or mailboxes: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("{0}")]
    Key(#[from] NodeKeyError),
}

impl NodeData {
    /// Opens the data in `directory`, creating whatever is missing, including
    /// the node's key on first start.
    pub async fn open(directory: impl AsRef<Path>) -> Result<Self, OpenError> {
        let directory = directory.as_ref();
        let pieces = PieceStore::open(directory).await?;
        Self::open_with_pieces(directory, pieces)
    }

    /// Opens the data in `directory` like [`open`](Self::open), but keeps
    /// pieces in `bucket` instead of in the directory.
    pub async fn open_with_bucket(
        directory: impl AsRef<Path>,
        bucket: Bucket,
    ) -> Result<Self, OpenError> {
        let directory = directory.as_ref();
        let pieces = PieceStore::open_with_bucket(directory, bucket).await?;
        Self::open_with_pieces(directory, pieces)
    }

    fn open_with_pieces(directory: &Path, pieces: PieceStore) -> Result<Self, OpenError> {
        let pointers = PointerStore::open(directory)?;
        let tabs = TabBook::open(directory)?;
        let mailboxes = MailboxStore::open(directory)?;
        let key = node_key::load_or_create(directory)?;
        Ok(NodeData {
            pieces,
            pointers,
            tabs,
            mailboxes,
            key,
        })
    }

    /// The node's id and public key.
    pub fn identity(&self) -> NodeIdentity {
        let public_key = self.key.verifying_key().to_bytes();
        NodeIdentity {
            node_id: NodeId::of(&public_key),
            public_key,
        }
    }
}
