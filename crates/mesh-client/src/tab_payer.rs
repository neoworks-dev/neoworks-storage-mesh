//! Opening tabs while storing, on the nodes that ask for one.
//!
//! A node that requires tokens answers `402 Payment Required` to a piece that
//! comes without a paid tab. A [`NodeClient`] with a [`TabPayer`] attached
//! answers that by opening a tab on that node from the account's wallet,
//! sized to the piece and rounded up to whole tokens, and stores the piece
//! against it. The pieces that follow on that node draw on the same tab. When
//! the tab runs dry, the node answers `507 Insufficient Storage`, and the
//! payer adds tokens to the same tab. So a device pays only for the nodes
//! placement actually picks, instead of opening a tab on every node first,
//! and everything that stores through the client does so: files, the index's
//! commits and the commits of a merge.
//!
//! The tokens taken are recorded as spent. The index removes them from its
//! wallet the next time it saves ([`crate::index::Index::save`]); one that
//! stays behind is refused by the next node it is offered to and dropped,
//! the same as a token another device spent first.

use std::collections::HashMap;
use std::iter::once;
use std::time::Duration;

use mesh_core::tokens::{MONTH_SECONDS, Token};
use tokio::sync::Mutex;

use crate::node_client::NodeClient;
use crate::node_list::NodeList;
use crate::tab_renewal::{NodePrice, NodePrices, fill_tab, month_cost};
use crate::tabs::new_tab_name;
use crate::wallet::Wallet;

/// Why a node refused a piece, and so what to pay.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Shortage<'a> {
    /// `402 Payment Required`: the node has no open tab by the name the
    /// piece came with, if it came with one, so a new tab is opened.
    NoTab(Option<&'a str>),
    /// `507 Insufficient Storage`: the tab has less left than the piece
    /// costs, so tokens are added to it.
    EmptyTab(&'a str),
}

impl<'a> Shortage<'a> {
    /// The tab the refused attempt used.
    fn refused_tab(self) -> Option<&'a str> {
        match self {
            Shortage::NoTab(tab) => tab,
            Shortage::EmptyTab(tab) => Some(tab),
        }
    }
}

/// Pays for tabs on demand from a wallet, at the prices of the nodes in a
/// node list.
pub struct TabPayer {
    /// What each node charges, by the URL the node list gives for it. A node
    /// without a price is never paid.
    prices: HashMap<String, NodePrice>,
    state: Mutex<PayerState>,
}

#[derive(Default)]
struct PayerState {
    wallet: Wallet,
    /// Tokens handed to nodes, whether spent now or found spent before.
    spent: Vec<Token>,
    /// How many tabs were opened, not counting top-ups.
    tabs_opened: usize,
}

impl TabPayer {
    /// A payer drawing on `wallet`, for the nodes of `list` that `prices`
    /// has a price for.
    pub fn new(wallet: Wallet, list: &NodeList, prices: &NodePrices) -> Self {
        let prices = list
            .nodes
            .iter()
            .filter_map(|node| Some((node.url.clone(), prices.of(&node.id)?)))
            .collect();
        TabPayer {
            prices,
            state: Mutex::new(PayerState {
                wallet,
                ..PayerState::default()
            }),
        }
    }

    /// Pays so that the node at `node` can keep `bytes` of pieces, whether
    /// stored there or moved into the tab, after it refused them for
    /// `shortage`.
    ///
    /// Returns whether the pieces are worth trying again. Not when the node
    /// has no price, the wallet holds no tokens the node takes, or the node
    /// did not take them.
    pub(crate) async fn pay_for_piece(
        &self,
        client: &NodeClient,
        node: &str,
        bytes: u64,
        shortage: Shortage<'_>,
    ) -> bool {
        let Some(price) = self.prices.get(node).copied() else {
            return false;
        };
        // One payment at a time, so that the pieces of one round bound for
        // the same node do not each open a tab, and no token is offered twice.
        let mut state = self.state.lock().await;
        // A piece that was refused while another piece's payment was under
        // way finds that payment done, and need not pay again.
        if client.tab_of(node).as_deref() != shortage.refused_tab() {
            return true;
        }
        let needed = month_cost(once(bytes), price.tokens_per_tb_month);
        let name = match shortage {
            Shortage::EmptyTab(tab) => tab.to_string(),
            Shortage::NoTab(_) => new_tab_name(),
        };
        let (balance, spent) =
            fill_tab(client, node, &name, needed, price, &mut state.wallet).await;
        state.spent.extend(spent);
        if balance == 0 {
            return false;
        }
        if matches!(shortage, Shortage::NoTab(_)) {
            state.tabs_opened += 1;
        }
        balance >= needed
    }

    /// Replaces the wallet with `tokens`, less the ones already spent. The
    /// index calls this after reading the account's wallet, since another
    /// device may have added tokens.
    pub async fn reload(&self, tokens: Vec<Token>) {
        let mut state = self.state.lock().await;
        let unspent = tokens
            .into_iter()
            .filter(|token| !state.spent.contains(token))
            .collect();
        state.wallet = Wallet::new(unspent);
    }

    /// Adds `tokens`, newly taken from a coordinator, to the wallet.
    pub async fn add_tokens(&self, tokens: Vec<Token>) {
        self.state.lock().await.wallet.put_back(tokens);
    }

    /// The tokens handed to nodes that the index still has to remove from
    /// its wallet.
    pub async fn spent(&self) -> Vec<Token> {
        self.state.lock().await.spent.clone()
    }

    /// Forgets `tokens` as spent, once the index no longer holds them.
    pub async fn forget_spent(&self, tokens: &[Token]) {
        self.state
            .lock()
            .await
            .spent
            .retain(|token| !tokens.contains(token));
    }

    /// How long what was stored through this payer's client lasts, when
    /// `lease` was asked for. Pieces stored against a tab end with the tab,
    /// a month after it was opened, so once any tab was opened the answer is
    /// at most a month.
    pub async fn lasts(&self, lease: Duration) -> Duration {
        if self.state.lock().await.tabs_opened == 0 {
            return lease;
        }
        lease.min(Duration::from_secs(MONTH_SECONDS))
    }
}
