//! Reading a coordinator's token keys from the mesh.
//!
//! A coordinator files its month keys as a signed pointer under its own key
//! (`mesh_core::tokens::TokenKeySet`), so a node that was handed one of its
//! tokens can check the token without asking the coordinator, which may be
//! offline. All a reader needs is the coordinator's key and a node list.

use mesh_core::node_list::CoordinatorKey;
use mesh_core::tokens::{TokenKey, TokenKeySet};

use crate::node_client::NodeClient;
use crate::node_list::NodeList;
use crate::pointers::{ReadPointerError, read_pointer};

/// Token keys that could not be read.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TokenKeysError {
    #[error("reading the coordinator's pointer: {0}")]
    Pointer(#[from] ReadPointerError),
    #[error("the pointer does not hold a token key set")]
    NotAKeySet,
}

/// The token keys `issuer` has filed in the mesh, from the nodes its key
/// picks out of `list`.
///
/// Only keys the issuer itself signed are returned. Nodes can hold back the
/// newest pointer, so the keys can be a publish interval or more behind; a
/// key a coordinator made since is missing until the next read.
pub async fn read_token_keys(
    client: &NodeClient,
    list: &NodeList,
    issuer: &CoordinatorKey,
) -> Result<Vec<TokenKey>, TokenKeysError> {
    // The pointer's signature was checked by the read, against the owner
    // named here, which is the issuer.
    let read = read_pointer(client, list, &issuer.0, None).await?;
    let key_set: TokenKeySet =
        serde_json::from_slice(&read.pointer.target).map_err(|_| TokenKeysError::NotAKeySet)?;
    Ok(key_set.keys_signed_by(issuer))
}
