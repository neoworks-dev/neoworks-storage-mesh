//! What a coordinator's operator can tune.

use std::path::PathBuf;
use std::time::Duration;

use mesh_core::NodeId;
use mesh_core::node_list::CoordinatorList;

/// How a coordinator runs.
#[derive(Clone, Debug)]
pub struct CoordinatorSettings {
    /// How often every node is checked for being up.
    pub probe_interval: Duration,
    /// How often a new snapshot of the node list is signed and published.
    pub publish_interval: Duration,
    /// The span uptime is measured over. A node that answered no check in
    /// this span leaves the list.
    pub uptime_window: Duration,
    /// How far a node record's signing time may be from the coordinator's
    /// clock. Older records are refused, so one captured long ago cannot be
    /// registered again after the node moved.
    pub max_record_age: Duration,
    /// How often every node's upload bandwidth is measured.
    pub speed_test_interval: Duration,
    /// The span a node's bandwidth is the median of its speed tests over.
    pub bandwidth_window: Duration,
    /// How long a node must not answer before it counts as lost for good.
    /// Long enough that a weekend outage does not count; this only feeds the
    /// loss rate and has nothing to do with when lost pieces are repaired.
    pub lost_after: Duration,
    /// The span the loss rate is measured over.
    pub loss_window: Duration,
    /// The allowance tokens each signed-in account gets per month, which only
    /// the coordinator's own nodes take. 40 tokens are 5 GB of file in the
    /// default 4 + 2 layout for a month at the starting price of fast nodes,
    /// 8,000 tokens per TB of file.
    pub monthly_allowance: u64,
    /// The nodes the coordinator runs itself, which take allowance tokens.
    pub own_nodes: Vec<NodeId>,
    /// How often what nodes earned is settled and credited to operators.
    pub earnings_interval: Duration,
    /// How often registered chunks are looked over for pieces on nodes that
    /// are down.
    pub repair_interval: Duration,
    /// How long a chunk that still has a spare piece waits before its pieces
    /// on a down node are rebuilt. A node that is only rebooting comes back
    /// within it, and nothing is rebuilt for nothing.
    pub repair_delay: Duration,
    /// All coordinators, when there are several: this one keeps only the
    /// chunks it is one of the two keepers of among them
    /// (`mesh_core::chunk_registry::chunk_keepers`), and repairs those it is
    /// the second keeper of only while the first is unreachable. `None` keeps
    /// and repairs every chunk, as the only coordinator does.
    pub coordinators: Option<CoordinatorList>,
    /// How often every node is challenged for the coordinator's audit piece.
    pub audit_interval: Duration,
    /// DB-IP's "IP to City Lite" CSV, which nodes are located in
    /// ([`crate::locate`]); without it, no node has a country.
    pub city_csv: Option<PathBuf>,
    /// iptoasn.com's `ip2asn-combined.tsv`, which nodes' networks are looked
    /// up in; without it, no node has a network.
    pub asn_tsv: Option<PathBuf>,
    /// Where the coordinator is, as latitude and longitude, for checking
    /// locations against round-trip times; without it, none is ruled out.
    pub location: Option<(f64, f64)>,
    /// How often the coordinator looks for accounts to warn about expiry.
    pub warning_interval: Duration,
    /// How far into a month an account that has not taken its tokens gets
    /// the first warning. A payment can be a few days late without anyone
    /// being alarmed.
    pub first_warning_after: Duration,
    /// How long before its data runs out such an account gets the final
    /// warning.
    pub final_warning_before: Duration,
    /// How long this coordinator waits before it looks in the mesh again for
    /// a token key of another coordinator that it did not find, when
    /// checking tokens it records spends of.
    pub issuer_key_retry: Duration,
    /// How long a coordinator that is back waits before asking the other
    /// coordinators that did not answer for the spends they recorded while it
    /// was away. It does not answer new spends of paid tokens until enough
    /// have ([`crate::catch_up`]).
    pub catch_up_retry: Duration,
    /// The most pages of recorded spends the coordinator reads from one other
    /// coordinator in one pass, at start and then every `publish_interval`.
    /// A page holds up to `MAX_RECORDED_SPENDS_PER_PAGE` spends; a coordinator
    /// that goes on answering with more, such as one repeating valid spends,
    /// is not read further and counts as not having answered.
    pub catch_up_max_pages: usize,
}

impl Default for CoordinatorSettings {
    /// A check every five minutes and a snapshot every hour, as the design
    /// has it; uptime over one day; a speed test every hour, with bandwidth
    /// over a week; nodes lost after a week of silence, counted over 90
    /// days; records at most ten minutes off; 40 allowance tokens per account
    /// and month, and no own nodes; earnings paid out and nodes audited every
    /// hour; chunks looked over every five minutes, with an hour's wait while
    /// a spare is left, and every chunk kept; no tables to locate nodes in;
    /// warnings a week into the month and three days before the end, looked
    /// for every hour; another coordinator's missing token key looked for
    /// again after 30 seconds. The issuer files its keys with every snapshot,
    /// so a key not found now is usually there within the hour, and 30
    /// seconds keeps a stream of bad tokens from making a read of the mesh
    /// each while a new month's tokens wait only briefly; a returning
    /// coordinator asks the others that did not answer again every 10
    /// seconds, since a node that gets no answer from it counts it as down
    /// meanwhile; at most 100 pages, 50,000 spends, from one coordinator per
    /// pass, which is far more than an hour of spends of one issuer's tokens.
    fn default() -> Self {
        CoordinatorSettings {
            probe_interval: Duration::from_secs(5 * 60),
            publish_interval: Duration::from_secs(60 * 60),
            uptime_window: Duration::from_secs(24 * 60 * 60),
            speed_test_interval: Duration::from_secs(60 * 60),
            bandwidth_window: Duration::from_secs(7 * 24 * 60 * 60),
            lost_after: Duration::from_secs(7 * 24 * 60 * 60),
            loss_window: Duration::from_secs(90 * 24 * 60 * 60),
            max_record_age: Duration::from_secs(10 * 60),
            monthly_allowance: 40,
            own_nodes: Vec::new(),
            earnings_interval: Duration::from_secs(60 * 60),
            repair_interval: Duration::from_secs(5 * 60),
            repair_delay: Duration::from_secs(60 * 60),
            coordinators: None,
            audit_interval: Duration::from_secs(60 * 60),
            city_csv: None,
            asn_tsv: None,
            location: None,
            warning_interval: Duration::from_secs(60 * 60),
            first_warning_after: Duration::from_secs(7 * 24 * 60 * 60),
            final_warning_before: Duration::from_secs(3 * 24 * 60 * 60),
            issuer_key_retry: Duration::from_secs(30),
            catch_up_retry: Duration::from_secs(10),
            catch_up_max_pages: 100,
        }
    }
}
