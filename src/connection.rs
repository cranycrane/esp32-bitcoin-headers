//! Runs a [`Peer`] over a TCP socket of the standard library.
extern crate std;

use crate::{
    hash::Sha256d,
    params::{Params, MAINNET_CHECKPOINT},
    peer::{Event, Peer, PeerError},
    sync::{Summary, Syncer},
};
use std::{
    boxed::Box,
    fmt,
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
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
    deadline: Option<Instant>,
}

impl Connection {
    /// Connects to a node. `nonce` should be random.
    pub fn open(address: SocketAddr, params: &Params, nonce: u64) -> Result<Self, ConnectionError> {
        let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
        stream.set_nodelay(true)?;
        let connection = Connection {
            stream,
            peer: Peer::new(params, nonce),
            buffer: vec![0; BUFFER].into(),
            unread: 0..0,
            busy: Duration::ZERO,
            deadline: None,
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

    /// Makes [`next_headers`](Self::next_headers) time out after this moment even if
    /// the peer keeps sending other messages. Checked whenever something arrives.
    pub fn set_deadline(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }

    /// Time spent on processing, without waiting for the network.
    pub fn busy(&self) -> Duration {
        self.busy
    }

    /// Runs the connection until the next `headers` message is processed.
    pub fn next_headers<H: Sha256d, const N: usize>(
        &mut self,
        sync: &mut Syncer<H, N>,
    ) -> Result<Summary, ConnectionError> {
        loop {
            let started = Instant::now();
            let mut data = &self.buffer[self.unread.clone()];
            let event = self.peer.receive(&mut data, sync, unix_time());
            self.unread.start = self.unread.end - data.len();
            self.busy += started.elapsed();
            let event = event.map_err(ConnectionError::Peer)?;

            self.send(sync)?;
            match event {
                Some(Event::Headers(summary)) => return Ok(summary),
                Some(Event::Connected) => continue,
                None => {}
            }
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(ConnectionError::Timeout);
            }
            let n = self.stream.read(&mut self.buffer)?;
            if n == 0 {
                return Err(ConnectionError::Closed);
            }
            self.unread = 0..n;
        }
    }

    fn send<H: Sha256d, const N: usize>(&mut self, sync: &Syncer<H, N>) -> Result<(), ConnectionError> {
        let mut out = [0; Peer::SEND_MAX];
        loop {
            let n = self.peer.poll_send(sync.chain(), unix_time().unwrap_or(0), &mut out);
            if n == 0 {
                return Ok(());
            }
            self.stream.write_all(&out[..n])?;
        }
    }
}

/// Can this be a node on the internet? DNS filters answer queries for blocked
/// names, including DNS seeds, with a private or unspecified address.
pub fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(a) => {
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_broadcast()
                || a.octets()[0] == 0)
        }
        IpAddr::V6(a) => {
            // fc00::/7 is private, fe80::/10 link-local.
            let first = a.segments()[0];
            !(a.is_loopback() || a.is_unspecified() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80)
        }
    }
}

/// The current time, or `None` if the clock is clearly not set yet.
pub fn unix_time() -> Option<u32> {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    u32::try_from(t.as_secs()).ok().filter(|&t| t > MAINNET_CHECKPOINT.time)
}
