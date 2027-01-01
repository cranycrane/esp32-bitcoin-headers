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
/// How often to ask each node if it has the transaction.
const ASK: Duration = Duration::from_secs(3);
/// A node that still denies having the transaction after this time refused it.
/// Bitcoin Core reveals an accepted one within 5 seconds on average, and with a
/// probability of 98 % within 20.
const REFUSAL: Duration = Duration::from_secs(20);
/// So many refusals are enough to stop.
const REFUSALS: usize = 2;
/// How long to wait for one node before looking at the next.
const TURN: Duration = Duration::from_millis(50);

/// What happened so far. Nodes never say that they rejected a transaction, so it
/// is deduced from what they have.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Progress {
    /// Nodes that took part.
    pub nodes: usize,
    /// Nodes that asked for the transaction and got it. The others had it before,
    /// or refuse it.
    pub sent: usize,
    /// Nodes that were offered the transaction and have it now.
    pub accepted: usize,
    /// Nodes that were offered the transaction and still do not have it.
    pub refused: usize,
    /// A node that has the transaction although we never offered it there. It can
    /// only have it from the network, so the transaction spreads. It still has to
    /// be mined.
    pub seen_by: Option<SocketAddr>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Knows nothing about the transaction from us.
    Listening,
    /// Got the offer, or later the transaction, at this time.
    Offered(Instant),
    Accepted,
    Refused,
}

struct Node {
    address: SocketAddr,
    connection: Connection,
    state: State,
    /// When we last asked it if it has the transaction.
    asked: Instant,
}

/// Sends a signed transaction to the network and waits up to 90 seconds until it
/// spreads.
///
/// Connects to `nodes` of the `candidates`, best 4. It offers the transaction to
/// half of them and waits until one of the rest has it. It stops early if two nodes
/// refuse the transaction. New connections are used, so the ones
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
                state: State::Listening,
                asked: Instant::now(),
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
    while started.elapsed() < GIVE_UP {
        let before = progress;
        connected.retain_mut(|node| node.run(transaction, sync, &mut progress));
        if progress != before {
            report(&progress);
        }
        if progress.seen_by.is_some() || connected.is_empty() {
            break;
        }

        let listening = connected
            .iter()
            .filter(|n| n.state == State::Listening)
            .count();
        let undecided = connected
            .iter()
            .any(|n| matches!(n.state, State::Offered(_)));
        let accepted = connected.iter().any(|n| n.state == State::Accepted);
        // Keep one listener, unless the nodes that had the offer are gone.
        let can_offer = listening > 1 || listening == connected.len();
        if !undecided {
            let enough = if accepted {
                listening == 0
            } else {
                progress.refused >= REFUSALS
            };
            if enough || !(accepted || can_offer) {
                break;
            }
        }
        if can_offer && (!(undecided || accepted) || offered.elapsed() > PATIENCE) {
            offer(&mut connected, txid);
            offered = Instant::now();
        }
    }
    progress
}

impl Node {
    /// Handles what the node sent, if anything. Returns false if it is lost.
    fn run<H: Sha256d, const N: usize>(
        &mut self,
        transaction: &Transaction,
        sync: &mut Syncer<H, N>,
        progress: &mut Progress,
    ) -> bool {
        let undecided = matches!(self.state, State::Listening | State::Offered(_));
        if undecided && self.asked.elapsed() > ASK {
            self.connection.request_transaction();
            self.asked = Instant::now();
        }
        let event = match self.connection.step(sync) {
            Ok(event) => event,
            Err(ConnectionError::Timeout) => None,
            Err(_) => return false,
        };
        match (event, self.state) {
            (Some(Event::TransactionWanted), State::Offered(_)) => {
                if self.connection.send_transaction(transaction).is_err() {
                    return false;
                }
                progress.sent += 1;
                self.state = State::Offered(Instant::now());
            }
            (Some(Event::TransactionSeen | Event::TransactionHeld), State::Listening) => {
                progress.seen_by = Some(self.address);
            }
            (Some(Event::TransactionHeld), State::Offered(_)) => {
                progress.accepted += 1;
                self.state = State::Accepted;
            }
            (Some(Event::TransactionMissing), State::Offered(since))
                if since.elapsed() > REFUSAL =>
            {
                progress.refused += 1;
                self.state = State::Refused;
            }
            _ => {}
        }
        true
    }
}

/// Offers the transaction to one more node.
fn offer(nodes: &mut [Node], txid: Txid) {
    if let Some(node) = nodes.iter_mut().find(|n| n.state == State::Listening) {
        node.state = State::Offered(Instant::now());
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
