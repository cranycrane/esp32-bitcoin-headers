//! Listens to all connected nodes at once. The first one to announce a block wins,
//! and only all of them together could hide one.
use crate::nodes::{Node, Nodes, PEERS};
use crate::store::Store;
use crate::{announce, log_memory, status, Sync};
use headers_core::{ConnectionError, Event, Summary};
use log::{info, warn};
use std::error::Error;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

/// Nodes ping every 2 minutes, so a longer silence means a dead connection.
const SILENCE: Duration = Duration::from_secs(3 * 60);
/// The others have to wait while one node is in the middle of sending headers.
const SILENCE_MID_HEADERS: Duration = Duration::from_secs(20);
/// How often to look for a replacement while at least one node is left.
const REFILL_EVERY: Duration = Duration::from_secs(2 * 60);
/// After this long without a new block, ask another node whether there is one.
const STALE_AFTER: Duration = Duration::from_secs(30 * 60);
/// Flash wears out, so do not write it after every block.
const SAVE_EVERY: Duration = Duration::from_secs(60 * 60);
/// How often to check all of the above when no data comes.
const TICK: Duration = Duration::from_secs(5);

/// Follows new blocks until no node is left.
pub fn watch(
    mut connected: Vec<Node>,
    sync: &mut Sync,
    store: &mut Store,
    nodes: &mut Nodes,
) -> Result<(), Box<dyn Error>> {
    let mut last_block = Instant::now();
    let mut last_refill = Instant::now();
    let mut last_save = Instant::now();
    // How many nodes have announced the newest block.
    let mut confirmations = 0;
    connected.iter_mut().for_each(|n| n.ask_for_addresses(sync));

    loop {
        for i in wait_for_data(&connected)? {
            // A node before this one may have just started its message.
            if connected
                .iter()
                .enumerate()
                .any(|(j, n)| j != i && n.connection.is_mid_headers())
            {
                continue;
            }
            let node = &mut connected[i];
            node.heard = Instant::now();
            match node.connection.step(sync) {
                Ok(Some(Event::Headers(summary))) => {
                    log_reorg(&summary);
                    if summary.added > 0 {
                        last_block = Instant::now();
                        confirmations = 1;
                        info!("New block {} {}", sync.chain().height(), sync.chain().tip());
                        status::set_chain(sync);
                        announce();
                        log_memory();
                    } else if summary.received > 0 {
                        confirmations += 1;
                        info!("Seen by {confirmations} of {} nodes", connected.len());
                    }
                }
                Ok(Some(Event::Addresses)) => nodes.learn(node.connection.addresses()),
                Ok(_) => {}
                // Removed below; the other indexes stay valid.
                Err(e) => node.fail(&e),
            }
        }

        connected.retain(|n| !n.is_dead());
        show_nodes(&connected);
        if connected.is_empty() {
            return Err("All nodes are gone".into());
        }

        let is_idle = !connected.iter().any(|n| n.connection.is_mid_headers());
        if is_idle && last_block.elapsed() >= STALE_AFTER {
            last_block = Instant::now();
            info!("No block for a long time, asking another node");
            // The oldest one; a node from another network takes its place.
            connected.remove(0);
            refill(&mut connected, sync, nodes);
        } else if is_idle && connected.len() < PEERS && last_refill.elapsed() >= REFILL_EVERY {
            refill(&mut connected, sync, nodes);
            last_refill = Instant::now();
        }

        store.save_nodes(nodes)?;
        if last_save.elapsed() >= SAVE_EVERY {
            last_save = Instant::now();
            store.save(sync)?;
        }
    }
}

/// Tells the web page who is connected.
fn show_nodes(connected: &[Node]) {
    let mut status = status::lock();
    let addresses = connected.iter().map(|n| n.address);
    if !addresses.clone().eq(status.nodes.iter().copied()) {
        status.nodes = addresses.collect();
    }
}

/// Connects missing nodes. They may know a block that the others did not tell us.
fn refill(connected: &mut Vec<Node>, sync: &mut Sync, nodes: &mut Nodes) {
    let (before, height) = (connected.len(), sync.chain().height());
    nodes.connect(sync, connected);
    info!("{} of {PEERS} nodes connected", connected.len());
    for node in connected.iter_mut() {
        // Data that came in the meantime is waiting, so nobody was silent.
        node.heard = Instant::now();
    }
    for node in &mut connected[before..] {
        node.ask_for_addresses(sync);
    }
    if sync.chain().height() > height {
        announce();
    }
}

impl Node {
    fn ask_for_addresses(&mut self, sync: &Sync) {
        self.connection.request_addresses();
        if let Err(e) = self.connection.send(sync) {
            self.fail(&e);
        }
    }

    fn fail(&mut self, error: &ConnectionError) {
        warn!("{}: {error}", self.address);
        self.failed = true;
    }

    fn is_dead(&self) -> bool {
        let limit = if self.connection.is_mid_headers() {
            SILENCE_MID_HEADERS
        } else {
            SILENCE
        };
        let silent = self.heard.elapsed() >= limit;
        if silent && !self.failed {
            warn!("{}: silent for too long", self.address);
        }
        silent || self.failed
    }
}

/// Sleeps until some node has data or `TICK` passes. Returns the indexes of nodes
/// that may be processed now.
fn wait_for_data(connected: &[Node]) -> Result<Vec<usize>, std::io::Error> {
    // Headers of one node must not mix with another one's, so a node in the middle
    // of a message goes alone. Data of the others waits in their sockets.
    let busy = connected.iter().position(|n| n.connection.is_mid_headers());
    let waiting: Vec<usize> = match busy {
        Some(i) => vec![i],
        None => (0..connected.len()).collect(),
    };
    let mut sockets: Vec<_> = waiting
        .iter()
        .map(|&i| libc::pollfd {
            fd: connected[i].connection.stream().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    // Data already in memory does not wake the system call up.
    let has_unread = |i: usize| connected[i].connection.has_unread();
    let timeout = if waiting.iter().any(|&i| has_unread(i)) {
        0
    } else {
        TICK.as_millis() as i32
    };
    // SAFETY: the pointer and the length describe a live vector, and the sockets
    // stay open because `connected` is borrowed.
    let result = unsafe { libc::poll(sockets.as_mut_ptr(), sockets.len() as _, timeout) };
    if result < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(waiting
        .into_iter()
        .zip(sockets)
        .filter(|&(i, s)| s.revents != 0 || has_unread(i))
        .map(|(i, _)| i)
        .collect())
}

fn log_reorg(summary: &Summary) {
    if let Some(r) = summary.reorg {
        warn!(
            "Reorg after height {}, dropped {}",
            r.fork_height, r.old_tip
        );
    }
}
