//! Runs a [`Peer`] over a TCP socket of the standard library.
extern crate std;

use crate::{
    hash::Sha256d,
    params::{Params, MAINNET_CHECKPOINT},
    peer::{Event, Peer, PeerError},
    sync::{Summary, Syncer},
    transaction::{Transaction, Txid},
};
use std::{
    boxed::Box,
    fmt,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    vec,
};

/// DNS seeds from Bitcoin Core 31.4. They return addresses of random reachable nodes.
pub const MAINNET_SEEDS: [&str; 7] = [
    "dnsseed.bluematt.me",
    "seed.bitcoin.jonasschnelli.ch",
    "seed.btc.petertodd.net",
    "seed.bitcoin.sprovoost.nl",
    "dnsseed.emzy.de",
    "seed.bitcoin.wiz.biz",
    "seed.mainnet.achownodes.org",
];

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Two full TCP segments.
const BUFFER: usize = 2 * 1460;

#[derive(Debug)]
pub enum ConnectionError {
    Io(io::Error),
    /// No connection or no data in time.
    Timeout,
    Peer(PeerError),
    /// The peer closed the connection.
    Closed,
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectionError::Io(e) => e.fmt(f),
            ConnectionError::Timeout => f.write_str("timed out"),
            ConnectionError::Peer(e) => write!(f, "{e:?}"),
            ConnectionError::Closed => f.write_str("closed by peer"),
        }
    }
}

impl std::error::Error for ConnectionError {}

impl From<io::Error> for ConnectionError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            // A socket timeout is reported as either of these, depending on the system.
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => ConnectionError::Timeout,
            _ => ConnectionError::Io(e),
        }
    }
}

pub struct Connection {
    stream: TcpStream,
    peer: Peer,
    /// On the heap: a board's stack has no room for copies of it.
    buffer: Box<[u8]>,
    /// Unread part of `buffer`.
    unread: core::ops::Range<usize>,
    busy: Duration,
}

impl Connection {
    /// Connects to a node. `nonce` should be random.
    pub fn open(address: SocketAddr, params: &Params, nonce: u64) -> Result<Self, ConnectionError> {
        Self::open_peer(address, Peer::new(params, nonce))
    }

    /// Connects to a node with [`Peer::for_transactions`].
    pub fn open_for_transactions(
        address: SocketAddr,
        params: &Params,
        nonce: u64,
    ) -> Result<Self, ConnectionError> {
        Self::open_peer(address, Peer::for_transactions(params, nonce))
    }

    fn open_peer(address: SocketAddr, peer: Peer) -> Result<Self, ConnectionError> {
        let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
        stream.set_nodelay(true)?;
        let connection = Connection {
            stream,
            peer,
            buffer: vec![0; BUFFER].into(),
            unread: 0..0,
            busy: Duration::ZERO,
        };
        connection.set_timeout(Duration::from_secs(20))?;
        Ok(connection)
    }

    /// Longest silence to accept. Nodes ping every 2 minutes, so use more than
    /// that when only waiting for new blocks.
    pub fn set_timeout(&self, timeout: Duration) -> Result<(), ConnectionError> {
        self.stream.set_read_timeout(Some(timeout))?;
        self.stream.set_write_timeout(Some(timeout))?;
        Ok(())
    }

    /// Time spent on processing, without waiting for the network.
    pub fn busy(&self) -> Duration {
        self.busy
    }

    /// See [`Peer::request_addresses`].
    pub fn request_addresses(&mut self) {
        self.peer.request_addresses();
    }

    /// Addresses of other nodes learned from this peer, all on the network's
    /// default port. Filled before [`Event::Addresses`].
    pub fn addresses(&self) -> &[Ipv4Addr] {
        self.peer.addresses()
    }

    /// See [`Peer::watch`].
    pub fn watch(&mut self, txid: Txid) {
        self.peer.watch(txid);
    }

    /// See [`Peer::announce`].
    pub fn announce(&mut self, txid: Txid) {
        self.peer.announce(txid);
    }

    /// See [`Peer::request_transaction`].
    pub fn request_transaction(&mut self) {
        self.peer.request_transaction();
    }

    /// Answers [`Event::TransactionWanted`].
    pub fn send_transaction(&mut self, transaction: &Transaction) -> Result<(), ConnectionError> {
        self.stream
            .write_all(&self.peer.transaction_envelope(transaction))?;
        self.stream.write_all(transaction.bytes())?;
        Ok(())
    }

    /// Runs the connection until the next `headers` message is processed.
    pub fn next_headers<H: Sha256d, const N: usize>(
        &mut self,
        sync: &mut Syncer<H, N>,
    ) -> Result<Summary, ConnectionError> {
        loop {
            if let Event::Headers(summary) = self.next_event(sync)? {
                return Ok(summary);
            }
        }
    }

    /// Runs the connection until something happens.
    pub fn next_event<H: Sha256d, const N: usize>(
        &mut self,
        sync: &mut Syncer<H, N>,
    ) -> Result<Event, ConnectionError> {
        loop {
            if let Some(event) = self.step(sync)? {
                return Ok(event);
            }
        }
    }

    /// Does one piece of work, for watching several connections at once.
    ///
    /// Waits for the network only if [`has_unread`](Self::has_unread) is false, so
    /// check first that the socket has data. All connections may share `sync`, but
    /// while one of them [`is_mid_headers`](Self::is_mid_headers), run only that one.
    pub fn step<H: Sha256d, const N: usize>(
        &mut self,
        sync: &mut Syncer<H, N>,
    ) -> Result<Option<Event>, ConnectionError> {
        self.send(sync)?;
        if !self.has_unread() {
            let n = self.stream.read(&mut self.buffer)?;
            if n == 0 {
                return Err(ConnectionError::Closed);
            }
            self.unread = 0..n;
        }
        let started = Instant::now();
        let mut data = &self.buffer[self.unread.clone()];
        let event = self.peer.receive(&mut data, sync, unix_time());
        self.unread.start = self.unread.end - data.len();
        self.busy += started.elapsed();
        let event = event.map_err(ConnectionError::Peer)?;
        self.send(sync)?;
        Ok(event)
    }

    /// Has data arrived that was not processed yet?
    pub fn has_unread(&self) -> bool {
        !self.unread.is_empty()
    }

    /// See [`Peer::is_mid_headers`].
    pub fn is_mid_headers(&self) -> bool {
        self.peer.is_mid_headers()
    }

    /// The socket, for waiting until data arrives.
    pub fn stream(&self) -> &TcpStream {
        &self.stream
    }

    /// Sends what is waiting, such as a request for addresses.
    pub fn send<H: Sha256d, const N: usize>(
        &mut self,
        sync: &Syncer<H, N>,
    ) -> Result<(), ConnectionError> {
        let mut out = [0; Peer::SEND_MAX];
        loop {
            let n = self
                .peer
                .poll_send(sync.chain(), unix_time().unwrap_or(0), &mut out);
            if n == 0 {
                return Ok(());
            }
            self.stream.write_all(&out[..n])?;
        }
    }
}

/// The current time, or `None` if the clock is clearly not set yet.
pub fn unix_time() -> Option<u32> {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    u32::try_from(t.as_secs())
        .ok()
        .filter(|&t| t > MAINNET_CHECKPOINT.time)
}
