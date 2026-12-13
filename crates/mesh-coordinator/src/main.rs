//! `mesh-coordinator`: runs a coordinator.
//!
//! ```sh
//! mesh-coordinator --listen 127.0.0.1:7000 --data ./data/coordinator
//! ```
//!
//! It prints its public key on start; clients need it in their coordinator
//! list to accept its node list. Until billing exists, bought tokens are
//! credited to an account by hand:
//!
//! ```sh
//! mesh-coordinator --data ./data/coordinator credit ana@example.org 8000
//! ```
//!
//! To add or remove a coordinator, write the new coordinator list with a
//! higher version, have most of the current coordinators sign it in turn, and
//! give the result to every coordinator, which serves it to clients:
//!
//! ```sh
//! mesh-coordinator --data ./data/a sign-list next.json > by-a.json
//! mesh-coordinator --data ./data/b sign-list next.json --signed-by-others by-a.json > change.json
//! mesh-coordinator --data ./data/a add-list-change change.json --starting-list coordinators.json
//! ```
//!
//! A coordinator that is going to leave is announced first, in a version of
//! the list that gives its entry `"leaving_at": <Unix seconds>`. Accounts
//! that hold a balance there then take it out before that time, and the
//! version that removes the coordinator comes after it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::NodeId;
use tokio::net::TcpListener;

/// Runs a coordinator that publishes the signed node list.
#[derive(Parser)]
struct Arguments {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:7000")]
    listen: SocketAddr,
    /// Directory the coordinator's key and registry are kept in; created if
    /// missing.
    #[arg(long)]
    data: PathBuf,
    /// How often to publish the node list, in seconds.
    #[arg(long, default_value_t = 60 * 60)]
    publish_seconds: u64,
    /// The id of a node the coordinator runs itself, which takes the free
    /// allowance tokens; repeat for several.
    #[arg(long = "own-node")]
    own_nodes: Vec<NodeId>,
    /// DB-IP's "IP to City Lite" CSV, to find which country nodes are in.
    #[arg(long)]
    city_csv: Option<PathBuf>,
    /// iptoasn.com's `ip2asn-combined.tsv`, to find which network nodes are
    /// in.
    #[arg(long)]
    asn_tsv: Option<PathBuf>,
    /// Where the coordinator is, as `latitude,longitude`, to rule out node
    /// locations its round trips are too short for.
    #[arg(long, value_parser = parse_location)]
    location: Option<(f64, f64)>,
    #[command(subcommand)]
    command: Option<Command>,
}

/// Something to do instead of running.
#[derive(Subcommand)]
enum Command {
    /// Adds tokens to an account's paid balance, and prints the new balance.
    Credit { email: String, tokens: u64 },
    /// Signs a new version of the coordinator list with this coordinator's
    /// key and prints it. To collect several coordinators' signatures, pass
    /// the output of the one before with `--signed-by-others`.
    SignList {
        /// The JSON coordinator list to sign, with a version above the
        /// current one.
        list: PathBuf,
        /// The output of another coordinator's `sign-list` for the same list.
        #[arg(long)]
        signed_by_others: Option<PathBuf>,
    },
    /// Starts serving a signed change to the coordinator list, which clients
    /// then take in. Every coordinator is given the same change.
    AddListChange {
        /// The output of `sign-list`, signed by most of the coordinators on
        /// the list before it.
        change: PathBuf,
        /// The coordinator list clients start with. Needed for the first
        /// change only; later ones follow the one before.
        #[arg(long)]
        starting_list: Option<PathBuf>,
    },
}

/// The JSON in `path`, parsed as a `T`.
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> anyhow::Result<T> {
    let json = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&json).with_context(|| format!("parsing {}", path.display()))
}

/// A location written as `latitude,longitude`, such as `50.11,8.68`.
fn parse_location(text: &str) -> Result<(f64, f64), String> {
    let invalid = || format!("{text} is not latitude,longitude");
    let (latitude, longitude) = text.split_once(',').ok_or_else(invalid)?;
    let latitude: f64 = latitude.trim().parse().map_err(|_| invalid())?;
    let longitude: f64 = longitude.trim().parse().map_err(|_| invalid())?;
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
        return Err(invalid());
    }
    Ok((latitude, longitude))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let arguments = Arguments::parse();
    let data = CoordinatorData::open(&arguments.data)
        .with_context(|| format!("opening {}", arguments.data.display()))?;
    match &arguments.command {
        Some(Command::Credit { email, tokens }) => {
            let balance = data.credit(email, *tokens).await?;
            println!("{email} now has {balance} tokens");
            return Ok(());
        }
        Some(Command::SignList {
            list,
            signed_by_others,
        }) => {
            let earlier = signed_by_others.as_deref().map(read_json).transpose()?;
            let signed = data.sign_list_change(read_json(list)?, earlier)?;
            println!("{}", serde_json::to_string_pretty(&signed)?);
            return Ok(());
        }
        Some(Command::AddListChange {
            change,
            starting_list,
        }) => {
            let starting = starting_list.as_deref().map(read_json).transpose()?;
            let change = read_json(change)?;
            data.add_list_change(&change, starting.as_ref()).await?;
            println!(
                "serving the coordinator list at version {}",
                change.body.version
            );
            return Ok(());
        }
        None => {}
    }
    let settings = CoordinatorSettings {
        publish_interval: Duration::from_secs(arguments.publish_seconds),
        own_nodes: arguments.own_nodes,
        city_csv: arguments.city_csv,
        asn_tsv: arguments.asn_tsv,
        location: arguments.location,
        ..CoordinatorSettings::default()
    };
    let listener = TcpListener::bind(arguments.listen)
        .await
        .with_context(|| format!("listening on {}", arguments.listen))?;
    println!("coordinator key {}", hex::encode(data.public_key().0));
    println!("listening on http://{}", arguments.listen);
    mesh_coordinator::serve(listener, data, settings).await?;
    Ok(())
}
