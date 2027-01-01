//! Sends a transaction and finds out whether it spreads.
extern crate std;

use crate::{
    addresses::{is_public, same_network},
    connection::{Connection, ConnectionError},
    hash::Sha256d,
    params::Params,
    peer::Event,
    sync::Syncer,
    transaction::{Transaction, Txid},
};
use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
    vec::Vec,
};

/// Each node has this long to connect and shake hands.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// Nodes wait a few seconds before they ask for a transaction and before they
/// pass it on. After this time, offer it to one more node.
const PATIENCE: Duration = Duration::from_secs(25);
const GIVE_UP: Duration = Duration::from_secs(90);
/// With nobody left to confirm the transaction, leave the node time to read it.
const LINGER: Duration = Duration::from_secs(5);
/// How long to wait for one node before looking at the next.
const TURN: Duration = Duration::from_millis(50);

/// What happened so far. Nodes never say that they rejected a transaction.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Progress {
    /// Nodes that took part.
    pub nodes: usize,
    /// Nodes that asked for the transaction and got it. If it stays 0, all nodes
    /// had it before, or rejected it recently.
    pub sent: usize,
    /// A node that announced the transaction although we never offered it there.
    /// It can only have it from the network, so the transaction spreads. It still
    /// has to be mined.
    pub seen_by: Option<SocketAddr>,
}

struct Node {
    address: SocketAddr,
    connection: Connection,
    /// Did we offer it the transaction?
    offered: bool,
}

/// Sends a signed transaction to the network and waits up to 90 seconds until it
/// spreads.
///
/// Connects to `nodes` of the `candidates`, best 4. It offers the transaction to
/// half of them and listens to the rest. New connections are used, so the ones
/// that follow the chain are not flooded with announcements. `random` should be
/// different each time. `sync` is not changed. `report` gets each change.
pub fn broadcast<H: Sha256d, const N: usize>(
    transaction: &Transaction,
    params: &Params,
    candidates: impl IntoIterator<Item = SocketAddr>,
    nodes: usize,
    random: u64,
    sync: &mut Syncer<H, N>,
    mut report: impl FnMut(&Progress),
) -> Progress {
    let txid = transaction.txid();
    let mut connected: Vec<Node> = Vec::new();
    for (i, address) in candidates.into_iter().enumerate() {
        if connected.len() >= nodes {
            break;
        }
        if connected.iter().any(|n| related(n.address, address)) {
            continue;
        }
        let nonce = random.wrapping_add(i as u64);
        if let Ok(connection) = connect(address, params, nonce, txid, sync) {
            connected.push(Node {
                address,
                connection,
                offered: false,
            });
        }
    }
    let mut progress = Progress {
        nodes: connected.len(),
        ..Progress::default()
    };
    report(&progress);

    for _ in 0..(connected.len() / 2).max(1) {
        offer(&mut connected, txid);
    }
    let started = Instant::now();
    let mut offered = started;
    let mut last_sent = started;
    while !connected.is_empty() && started.elapsed() < GIVE_UP {
        let mut seen_by = None;
        connected.retain_mut(|node| match node.connection.step(sync) {
            Ok(Some(Event::TransactionWanted)) if node.offered => {
                let sent = node.connection.send_transaction(transaction).is_ok();
                if sent {
                    progress.sent += 1;
                    last_sent = Instant::now();
                    report(&progress);
                }
                sent
            }
            Ok(Some(Event::TransactionSeen)) => {
                if !node.offered {
                    seen_by = Some(node.address);
                }
                true
            }
            Ok(_) | Err(ConnectionError::Timeout) => true,
            Err(_) => false,
        });
        if seen_by.is_some() {
            progress.seen_by = seen_by;
            report(&progress);
            break;
        }

        let listening = connected.iter().filter(|n| !n.offered).count();
        let nobody_offered = listening == connected.len();
        if listening == 0 && progress.sent > 0 && last_sent.elapsed() > LINGER {
            break;
        }
        // Keep one listener, unless the nodes that had the offer are gone.
        if nobody_offered || (listening > 1 && offered.elapsed() > PATIENCE) {
            offer(&mut connected, txid);
            offered = Instant::now();
        }
    }
    progress
}

/// Offers the transaction to one more node.
fn offer(nodes: &mut [Node], txid: Txid) {
    if let Some(node) = nodes.iter_mut().find(|n| !n.offered) {
        node.offered = true;
        node.connection.announce(txid);
    }
}

fn connect<H: Sha256d, const N: usize>(
    address: SocketAddr,
    params: &Params,
    nonce: u64,
    txid: Txid,
    sync: &mut Syncer<H, N>,
) -> Result<Connection, ConnectionError> {
    let mut connection = Connection::open_for_transactions(address, params, nonce)?;
    connection.set_timeout(HANDSHAKE)?;
    connection.watch(txid);
    let started = Instant::now();
    while connection.step(sync)? != Some(Event::Connected) {
        if started.elapsed() > HANDSHAKE {
            return Err(ConnectionError::Timeout);
        }
    }
    connection.stream().set_read_timeout(Some(TURN))?;
    Ok(connection)
}

/// Could both nodes belong to one person, who would then confirm their own lie?
fn related(a: SocketAddr, b: SocketAddr) -> bool {
    match (a.ip(), b.ip()) {
        // On a private network, for tests, only the same node is a problem.
        _ if !is_public(a.ip()) => a == b,
        (IpAddr::V4(a), IpAddr::V4(b)) => same_network(a, b),
        (IpAddr::V6(a), IpAddr::V6(b)) => a.segments()[..2] == b.segments()[..2],
        _ => false,
    }
}
