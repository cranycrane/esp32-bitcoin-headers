//! Syncs block headers from the live Bitcoin network and verifies all of them.
//!
//! ```sh
//! cargo run --release --example sync -- [OPTIONS] [HOST:PORT ...]
//! ```
//!
//! * no options: start from the built-in checkpoint
//! * `--genesis`: verify the whole history, about 80 MB
//! * `--watch`: stay connected and print new blocks
//! * `--state FILE`: save the state and continue from it next time
//! * `--peers N`: how many peers to compare, 3 by default
//! * `--regtest`: use a local Bitcoin Core test network
use headers_core::*;
use std::{
    collections::hash_map::RandomState,
    env, fs,
    hash::BuildHasher,
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    process::ExitCode,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Sync = Syncer<SoftSha>;

const USAGE: &str = "usage: sync [--genesis] [--watch] [--peers N] [--state FILE] [--regtest] [HOST:PORT ...]";

/// DNS seeds from Bitcoin Core 31.4. They return addresses of random reachable nodes.
const SEEDS: [&str; 7] = [
    "dnsseed.bluematt.me",
    "seed.bitcoin.jonasschnelli.ch",
    "seed.btc.petertodd.net",
    "seed.bitcoin.sprovoost.nl",
    "dnsseed.emzy.de",
    "seed.bitcoin.wiz.biz",
    "seed.mainnet.achownodes.org",
];

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const SYNC_TIMEOUT: Duration = Duration::from_secs(20);
/// Nodes ping every 2 minutes, so a longer silence means a dead connection.
const WATCH_TIMEOUT: Duration = Duration::from_secs(5 * 60);

struct Options {
    params: &'static Params,
    start: Checkpoint,
    genesis: bool,
    watch: bool,
    peers: usize,
    state: Option<String>,
    addresses: Vec<String>,
}

fn options() -> Result<Options> {
    let mut o = Options {
        params: &MAINNET,
        start: MAINNET_CHECKPOINT,
        genesis: false,
        watch: false,
        peers: 3,
        state: None,
        addresses: Vec::new(),
    };
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--genesis" => o.genesis = true,
            "--watch" => o.watch = true,
            "--regtest" => (o.params, o.start) = (&REGTEST, REGTEST_GENESIS),
            "--peers" => o.peers = args.next().ok_or(USAGE)?.parse::<usize>()?.max(1),
            "--state" => o.state = Some(args.next().ok_or(USAGE)?),
            _ if a.starts_with('-') => return Err(USAGE.into()),
            _ => o.addresses.push(a),
        }
    }
    if o.genesis && std::ptr::eq(o.params, &MAINNET) {
        o.start = MAINNET_GENESIS;
    }
    if !o.addresses.is_empty() {
        o.peers = o.peers.min(o.addresses.len());
    }
    Ok(o)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let o = options()?;
    let mut sync = Sync::new(SoftSha, o.params, &o.start);
    if let Some(path) = &o.state {
        match fs::read(path) {
            Ok(data) => {
                sync.restore(&data).map_err(|e| format!("{path}: {e:?}"))?;
                println!("loaded {path}");
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{path}: {e}").into()),
        }
    }
    println!("starting at height {}", sync.chain().height());

    // One peer can hide new blocks from us, so ask several. All of them feed the
    // same state and the chain with the most work wins.
    let mut agreed = 0;
    let mut last = None;
    for address in addresses(&o)? {
        match sync_with(address, &mut sync, &o) {
            Ok(connection) => {
                agreed += 1;
                last = Some(connection);
            }
            Err(e) => println!("{address}: {e}"),
        }
        if agreed == o.peers {
            break;
        }
    }
    save(&sync, &o)?;

    let c = sync.chain();
    println!("\nheight  {}\ntip     {}\nwork    {:x}", c.height(), c.tip(), c.chain_work());
    println!("mined   {} minutes ago", now().saturating_sub(c.tip_time()) / 60);
    println!("peers   {agreed} of {} have no better chain", o.peers);
    println!("memory  {} bytes of state, {} per peer", size_of::<Sync>(), size_of::<Peer>());
    if agreed == 0 {
        return Err("no peer could be used; is port 8333 blocked?".into());
    }

    if let (true, Some(mut connection)) = (o.watch, last) {
        println!("\nwaiting for new blocks, stop with Ctrl+C");
        connection.stream.set_read_timeout(Some(WATCH_TIMEOUT))?;
        loop {
            let summary = connection.next_headers(&mut sync)?;
            if let Some(r) = summary.reorg {
                println!("reorg after height {}, dropped {}", r.fork_height, r.old_tip);
            }
            if summary.added > 0 {
                println!("{}  {}", sync.chain().height(), sync.chain().tip());
                save(&sync, &o)?;
            }
        }
    }
    Ok(())
}

fn addresses(o: &Options) -> Result<Vec<SocketAddr>> {
    if !o.addresses.is_empty() {
        let mut all = Vec::new();
        for a in &o.addresses {
            all.extend(a.to_socket_addrs().map_err(|e| format!("{a:?} is not HOST:PORT: {e}\n{USAGE}"))?);
        }
        return Ok(all);
    }
    if !std::ptr::eq(o.params, &MAINNET) {
        return Err("regtest needs an address, for example 127.0.0.1:18444".into());
    }
    let mut lists: Vec<Vec<SocketAddr>> = Vec::new();
    for seed in SEEDS {
        match (seed, 8333).to_socket_addrs() {
            Ok(found) => lists.push(found.collect()),
            Err(e) => println!("{seed}: {e}"),
        }
    }
    // Take turns between seeds, so that no single one picks all our peers.
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut all: Vec<SocketAddr> = Vec::new();
    for i in 0..longest {
        for a in lists.iter().filter_map(|l| l.get(i)) {
            if !all.contains(a) {
                all.push(*a);
            }
        }
    }
    all.truncate(40);
    Ok(all)
}

/// Brings the state up to what the peer offers and returns the open connection.
fn sync_with(address: SocketAddr, sync: &mut Sync, o: &Options) -> Result<Connection> {
    let mut connection = Connection::open(address, o.params)?;
    let (from, start) = (sync.chain().height(), Instant::now());
    let (mut received, mut printed) = (0u32, Instant::now());
    loop {
        let summary = connection.next_headers(sync)?;
        received += summary.received as u32;
        if let Some(r) = summary.reorg {
            println!("{address}: better chain, reorg after height {}", r.fork_height);
        }
        if !summary.more_available() || summary.added == 0 {
            break;
        }
        if printed.elapsed() > Duration::from_secs(1) {
            println!("{address}: height {}", sync.chain().height());
            printed = Instant::now();
        }
    }
    let t = start.elapsed();
    println!(
        "{address}: {received} headers in {:.1} s, height {from} -> {}",
        t.as_secs_f64(),
        sync.chain().height()
    );
    Ok(connection)
}

struct Connection {
    stream: TcpStream,
    peer: Peer,
    buffer: [u8; 1460],
    /// Unread part of `buffer`.
    unread: std::ops::Range<usize>,
}

impl Connection {
    fn open(address: SocketAddr, params: &Params) -> Result<Connection> {
        let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
        stream.set_read_timeout(Some(SYNC_TIMEOUT))?;
        stream.set_write_timeout(Some(SYNC_TIMEOUT))?;
        stream.set_nodelay(true)?;
        // The standard library has no random numbers, but seeds its hash maps with them.
        let nonce = RandomState::new().hash_one(address);
        Ok(Connection { stream, peer: Peer::new(params, nonce), buffer: [0; 1460], unread: 0..0 })
    }

    /// Runs the connection until the next `headers` message.
    fn next_headers(&mut self, sync: &mut Sync) -> Result<Summary> {
        loop {
            let mut data = &self.buffer[self.unread.clone()];
            let event = self
                .peer
                .receive(&mut data, sync, Some(now()))
                .map_err(|e| format!("{e:?}"))?;
            self.unread.start = self.unread.end - data.len();

            let mut out = [0; Peer::SEND_MAX];
            loop {
                let n = self.peer.poll_send(sync.chain(), now(), &mut out);
                if n == 0 {
                    break;
                }
                self.stream.write_all(&out[..n])?;
            }
            match event {
                Some(Event::Headers(summary)) => return Ok(summary),
                Some(Event::Connected) => continue,
                None => {}
            }
            let n = self.stream.read(&mut self.buffer)?;
            if n == 0 {
                return Err("closed by peer".into());
            }
            self.unread = 0..n;
        }
    }
}

fn save(sync: &Sync, o: &Options) -> Result<()> {
    if let Some(path) = &o.state {
        let mut data = vec![0; Chain::<144>::SNAPSHOT_MAX];
        let n = sync.chain().save(&mut data).map_err(|e| format!("{e:?}"))?;
        // Write aside and rename, so that a crash cannot destroy the old file.
        let temporary = format!("{path}.new");
        fs::write(&temporary, &data[..n])?;
        fs::rename(&temporary, path)?;
    }
    Ok(())
}

fn now() -> u32 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32)
}
