//! Bitcoin P2P protocol without I/O: the caller moves bytes between a [`Peer`]
//! and a socket, so the same code runs on a desktop and on a board.
use crate::{
    addresses::{is_public, Sample},
    chain::{Chain, LOCATOR_MAX},
    hash::{BlockHash, Sha256d},
    params::Params,
    sync::{Summary, SyncError, Syncer},
    transaction::{Transaction, Txid},
};
use core::net::{Ipv4Addr, Ipv6Addr};
use sha2::{Digest, Sha256};

const PROTOCOL_VERSION: u32 = 70_016;
/// First version that can announce blocks with `headers` (BIP 130).
const MIN_PROTOCOL_VERSION: u32 = 70_012;
/// NODE_NETWORK or NODE_NETWORK_LIMITED: the peer follows the block chain.
const CHAIN_SERVICES: u64 = 1 | 1 << 10;
/// NODE_COMPACT_FILTERS
const FILTER_SERVICE: u64 = 1 << 6;
/// Most filters that nodes send for one request.
pub const MAX_FILTERS: u32 = 1000;
const USER_AGENT: &[u8] = concat!("/headers-core:", env!("CARGO_PKG_VERSION"), "/").as_bytes();

/// Command, length and checksum with the network magic in front.
const ENVELOPE: usize = 24;
/// Largest message the protocol allows.
const MAX_PAYLOAD: u32 = 4_000_000;
/// Enough for the parts of short messages we read, and for one address.
const SMALL: usize = 40;
/// Type and hash in `inv` and `getdata`.
const ITEM: usize = 4 + 32;
const TRANSACTION: u32 = 1;
const BLOCK: u32 = 2;
/// Set in a type when the witness is wanted too.
const WITNESS: u32 = 1 << 30;
/// Time, services, IPv6 address and port.
const ADDRESS: usize = 4 + 8 + 16 + 2;
/// Nodes also pass on single addresses without being asked. Longer messages are
/// answers to our request.
const UNASKED_ADDRESSES: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PeerError {
    /// Not a Bitcoin peer, or one on another network.
    WrongMagic,
    /// The message is longer than the protocol allows.
    TooLarge,
    /// The payload does not match its checksum.
    Checksum,
    /// A message is malformed.
    Malformed,
    /// The peer is too old or does not serve the block chain.
    Unsuitable,
    /// The `headers` message is invalid.
    Sync(SyncError),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// The handshake is complete.
    Connected,
    /// A `headers` message was processed.
    Headers(Summary),
    /// The peer told us about other nodes; see [`Peer::addresses`].
    Addresses,
    /// The peer wants the transaction we announced. Send it the 24 bytes of
    /// [`Peer::transaction_envelope`] and then the transaction.
    TransactionWanted,
    /// The peer announced the transaction we watch for, so it accepted it.
    TransactionSeen,
    /// The peer sent us the transaction we asked for, so it accepted it.
    TransactionHeld,
    /// The peer does not have the transaction we asked for, or not yet.
    TransactionMissing,
    /// A filter arrived whole and undamaged; see [`Peer::request_filters`].
    Filter,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Version,
    Verack,
    Ping,
    Inv,
    GetData,
    NotFound,
    Transaction,
    Filter,
    Headers,
    Addresses,
    /// Anything we do not need. Read and dropped.
    Skip,
}

/// What a connection is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Headers,
    Transactions,
    Filters,
}

/// Messages waiting to be sent.
#[derive(Default)]
struct Outbox {
    version: bool,
    verack: bool,
    send_headers: bool,
    get_headers: bool,
    get_addresses: bool,
    announce: bool,
    get_transaction: bool,
    get_filters: Option<(u32, BlockHash)>,
    pong: Option<[u8; 8]>,
}

/// One outgoing connection.
///
/// After connecting and after every [`receive`](Peer::receive), call
/// [`poll_send`](Peer::poll_send) until it returns 0. If `receive` fails, drop
/// the connection. The [`Syncer`] stays usable with other peers.
///
/// Several peers may share a `Syncer`, but it can process only one `headers`
/// message at a time: do not switch peers until [`is_mid_headers`](Peer::is_mid_headers)
/// is false.
pub struct Peer {
    magic: [u8; 4],
    port: u16,
    nonce: u64,
    envelope: [u8; ENVELOPE],
    envelope_len: usize,
    kind: Kind,
    /// Payload bytes left to read.
    left: u32,
    small: [u8; SMALL],
    small_len: usize,
    /// Inside a list: is the count already read?
    counted: bool,
    checksum: Sha256,
    got_version: bool,
    connected: bool,
    addresses: Sample,
    role: Role,
    /// What the node offers.
    services: u64,
    /// Filters we asked for and did not get yet.
    filters_left: u32,
    /// The transaction we send or wait for.
    watched: Option<Txid>,
    /// Does the current message mention it?
    mentioned: bool,
    out: Outbox,
}

impl Peer {
    /// Buffer size that fits every message we send.
    pub const SEND_MAX: usize = ENVELOPE + 4 + 1 + LOCATOR_MAX * 32 + 32;

    /// `nonce` should be random; nodes use it to detect connections to themselves.
    pub fn new(params: &Params, nonce: u64) -> Peer {
        Peer {
            magic: params.magic,
            port: params.port,
            nonce,
            envelope: [0; ENVELOPE],
            envelope_len: 0,
            kind: Kind::Skip,
            left: 0,
            small: [0; SMALL],
            small_len: 0,
            counted: false,
            checksum: Sha256::new(),
            got_version: false,
            connected: false,
            addresses: Sample::new(nonce),
            role: Role::Headers,
            services: 0,
            filters_left: 0,
            watched: None,
            mentioned: false,
            out: Outbox {
                version: true,
                ..Outbox::default()
            },
        }
    }

    /// A peer for sending a transaction or watching for one. It ignores headers
    /// and blocks. The node announces all new transactions to us, several per
    /// second, so use such a connection only for a short time.
    pub fn for_transactions(params: &Params, nonce: u64) -> Peer {
        Peer {
            role: Role::Transactions,
            ..Peer::new(params, nonce)
        }
    }

    /// A peer for downloading filters, which ignores headers and blocks. Its
    /// [`addresses`](Self::addresses) are only of nodes that serve filters, so an
    /// ordinary node can help to find them.
    pub fn for_filters(params: &Params, nonce: u64) -> Peer {
        Peer {
            role: Role::Filters,
            ..Peer::new(params, nonce)
        }
    }

    /// Does the node serve filters? Known after [`Event::Connected`].
    pub fn serves_filters(&self) -> bool {
        self.services & FILTER_SERVICE != 0
    }

    /// Asks for the filters of `count` blocks, at most [`MAX_FILTERS`], of which
    /// `last` is the last one. [`Event::Filter`] follows for each, and its content
    /// goes to the function given to [`receive_with`](Self::receive_with).
    ///
    /// The peer closes the connection if it does not serve filters or know the block.
    pub fn request_filters(&mut self, last_height: u32, last: BlockHash, count: u32) {
        let count = count.min(MAX_FILTERS).min(last_height + 1);
        if self.connected && count > 0 {
            self.out.get_filters = Some((last_height + 1 - count, last));
            self.filters_left = count;
        }
    }

    /// Reports [`Event::TransactionSeen`] when the peer announces the transaction.
    /// Needs a peer created by [`for_transactions`](Self::for_transactions).
    pub fn watch(&mut self, txid: Txid) {
        self.watched = Some(txid);
    }

    /// Offers the transaction to the peer. [`Event::TransactionWanted`] follows,
    /// unless the peer already has the transaction or rejected it recently. Call
    /// it after [`Event::Connected`].
    ///
    /// The peer does not say whether it accepts the transaction, and it does not
    /// announce it back to us. Only other peers can confirm that it spreads.
    pub fn announce(&mut self, txid: Txid) {
        self.watched = Some(txid);
        self.out.announce = self.connected;
    }

    /// Asks the peer if it has the transaction from [`watch`](Self::watch) or
    /// [`announce`](Self::announce). [`Event::TransactionHeld`] or
    /// [`Event::TransactionMissing`] follows.
    ///
    /// Nodes hide a new transaction until they announce it to others. Bitcoin Core
    /// does that at random times, every 5 seconds on average, so ask repeatedly.
    pub fn request_transaction(&mut self) {
        self.out.get_transaction =
            self.connected && self.role == Role::Transactions && self.watched.is_some();
    }

    /// What to send in front of the transaction.
    pub fn transaction_envelope(&self, transaction: &Transaction) -> [u8; 24] {
        envelope(&self.magic, b"tx", transaction.bytes())
    }

    /// Asks the peer for headers after our tip. Happens automatically after the
    /// handshake, after a full `headers` message, and after a block announcement.
    pub fn request_headers(&mut self) {
        self.out.get_headers = self.connected && self.role == Role::Headers;
    }

    /// Asks the peer for addresses of other nodes. Call it after
    /// [`Event::Connected`], and only if you keep reading: the answer has up to
    /// 30 KB, and until it is read, it occupies network buffers.
    pub fn request_addresses(&mut self) {
        self.out.get_addresses = self.connected && self.addresses().is_empty();
    }

    /// A few random nodes that the peer knows, all on the default port. Only its
    /// first answer counts, so one peer cannot flood us with addresses.
    pub fn addresses(&self) -> &[Ipv4Addr] {
        self.addresses.as_slice()
    }

    /// Is the `Syncer` in the middle of a message from this peer?
    pub fn is_mid_headers(&self) -> bool {
        self.envelope_len == ENVELOPE && self.kind == Kind::Headers
    }

    /// Consumes bytes from the front of `data` until something happens.
    /// `None` means that all of `data` was read. `now` is Unix time, if known.
    pub fn receive<H: Sha256d, const N: usize>(
        &mut self,
        data: &mut &[u8],
        sync: &mut Syncer<H, N>,
        now: Option<u32>,
    ) -> Result<Option<Event>, PeerError> {
        self.receive_with(data, sync, now, &mut |_| {})
    }

    /// Like [`receive`](Self::receive), and passes the content of filters on as it
    /// comes. Its checksum is known only at [`Event::Filter`].
    pub fn receive_with<H: Sha256d, const N: usize>(
        &mut self,
        data: &mut &[u8],
        sync: &mut Syncer<H, N>,
        now: Option<u32>,
        content: &mut dyn FnMut(&[u8]),
    ) -> Result<Option<Event>, PeerError> {
        loop {
            if self.envelope_len < ENVELOPE {
                let part = take(data, ENVELOPE - self.envelope_len);
                self.envelope[self.envelope_len..][..part.len()].copy_from_slice(part);
                self.envelope_len += part.len();
                if self.envelope_len < ENVELOPE {
                    return Ok(None);
                }
                self.open_message()?;
                if self.kind == Kind::Headers {
                    sync.begin();
                }
            }

            let part = take(data, self.left as usize);
            self.left -= part.len() as u32;
            if self.kind != Kind::Skip {
                self.checksum.update(part);
            }
            if self.kind == Kind::Headers {
                sync.feed(part, now).map_err(PeerError::Sync)?;
            } else if self.kind == Kind::Filter {
                content(part);
            } else if self.kind == Kind::Addresses {
                self.read_list(part, ADDRESS, Self::read_address);
            } else if matches!(self.kind, Kind::Inv | Kind::GetData | Kind::NotFound) {
                self.read_list(part, ITEM, Self::read_item);
            } else {
                let n = part.len().min(SMALL - self.small_len);
                self.small[self.small_len..][..n].copy_from_slice(&part[..n]);
                self.small_len += n;
            }
            if self.left > 0 {
                return Ok(None);
            }

            self.envelope_len = 0;
            if let Some(event) = self.close_message(sync)? {
                return Ok(Some(event));
            }
        }
    }

    fn open_message(&mut self) -> Result<(), PeerError> {
        let e = &self.envelope;
        if e[..4] != self.magic {
            return Err(PeerError::WrongMagic);
        }
        self.left = u32::from_le_bytes([e[16], e[17], e[18], e[19]]);
        if self.left > MAX_PAYLOAD {
            return Err(PeerError::TooLarge);
        }
        self.kind = match &e[4..16] {
            b"version\0\0\0\0\0" => Kind::Version,
            b"verack\0\0\0\0\0\0" => Kind::Verack,
            b"ping\0\0\0\0\0\0\0\0" => Kind::Ping,
            // Before the handshake ends, chain data has no meaning.
            b"inv\0\0\0\0\0\0\0\0\0" if self.connected => Kind::Inv,
            b"getdata\0\0\0\0\0" if self.connected => Kind::GetData,
            b"notfound\0\0\0\0" if self.role == Role::Transactions => Kind::NotFound,
            b"tx\0\0\0\0\0\0\0\0\0\0" if self.role == Role::Transactions => Kind::Transaction,
            b"cfilter\0\0\0\0\0" if self.filters_left > 0 => Kind::Filter,
            b"headers\0\0\0\0\0" if self.connected && self.role == Role::Headers => Kind::Headers,
            b"addr\0\0\0\0\0\0\0\0"
                if self.left as usize > UNASKED_ADDRESSES * ADDRESS + 1
                    && self.addresses().is_empty() =>
            {
                Kind::Addresses
            }
            _ => Kind::Skip,
        };
        self.small_len = 0;
        self.counted = false;
        self.mentioned = false;
        self.checksum = Sha256::new();
        Ok(())
    }

    /// Reads a count and then items of a fixed size. The length of the message
    /// already says where it ends, so the count itself is only skipped.
    fn read_list(&mut self, mut data: &[u8], size: usize, read: fn(&mut Self)) {
        while let [byte, rest @ ..] = data {
            self.small[self.small_len] = *byte;
            self.small_len += 1;
            data = rest;
            if !self.counted {
                if self.small[0] != 0xfd || self.small_len == 3 {
                    self.counted = true;
                    self.small_len = 0;
                }
            } else if self.small_len == size {
                self.small_len = 0;
                read(self);
            }
        }
    }

    /// Looks for our transaction, or for a block if we follow headers.
    fn read_item(&mut self) {
        let kind = u32::from_le_bytes([self.small[0], self.small[1], self.small[2], self.small[3]]);
        self.mentioned |= match kind & !WITNESS {
            TRANSACTION => self.watched.is_some_and(|t| t.0 == self.small[4..ITEM]),
            BLOCK => self.kind == Kind::Inv && self.role == Role::Headers,
            _ => false,
        };
    }

    fn read_address(&mut self) {
        let s = &self.small;
        let services = u32::from_le_bytes([s[4], s[5], s[6], s[7]]) as u64;
        let port = u16::from_be_bytes([s[28], s[29]]);
        let mut ip = [0; 16];
        ip.copy_from_slice(&s[12..28]);
        // Other ports could be used to send us to services that are not nodes.
        let wanted = match self.role {
            Role::Filters => FILTER_SERVICE,
            _ => CHAIN_SERVICES,
        };
        if services & wanted == 0 || port != self.port {
            return;
        }
        if let Some(ip) = Ipv6Addr::from(ip).to_ipv4_mapped() {
            if is_public(ip.into()) {
                self.addresses.add(ip);
            }
        }
    }

    fn close_message<H: Sha256d, const N: usize>(
        &mut self,
        sync: &mut Syncer<H, N>,
    ) -> Result<Option<Event>, PeerError> {
        if self.kind == Kind::Skip {
            return Ok(None);
        }
        let hash: [u8; 32] = Sha256::digest(self.checksum.finalize_reset()).into();
        if hash[..4] != self.envelope[20..24] {
            return Err(PeerError::Checksum);
        }
        let small = &self.small[..self.small_len];
        match self.kind {
            Kind::Version => {
                let (Some(v), Some(s)) = (small.first_chunk::<4>(), small.get(4..12)) else {
                    return Err(PeerError::Malformed);
                };
                let mut services = [0; 8];
                services.copy_from_slice(s);
                if u32::from_le_bytes(*v) < MIN_PROTOCOL_VERSION
                    || u64::from_le_bytes(services) & CHAIN_SERVICES == 0
                {
                    return Err(PeerError::Unsuitable);
                }
                if !self.got_version {
                    self.services = u64::from_le_bytes(services);
                    self.got_version = true;
                    self.out.verack = true;
                }
            }
            Kind::Verack if self.got_version && !self.connected => {
                self.connected = true;
                self.out.send_headers = self.role == Role::Headers;
                self.out.get_headers = self.role == Role::Headers;
                return Ok(Some(Event::Connected));
            }
            Kind::Ping => {
                self.out.pong = Some(small.try_into().map_err(|_| PeerError::Malformed)?);
            }
            Kind::Inv if self.mentioned => {
                if self.role == Role::Transactions {
                    return Ok(Some(Event::TransactionSeen));
                }
                self.out.get_headers = true;
            }
            Kind::GetData if self.mentioned => return Ok(Some(Event::TransactionWanted)),
            Kind::NotFound if self.mentioned => return Ok(Some(Event::TransactionMissing)),
            // We ask for the form without witness data, whose hash is the ID.
            Kind::Transaction if self.watched == Some(Txid(hash)) => {
                return Ok(Some(Event::TransactionHeld));
            }
            Kind::Filter => {
                self.filters_left -= 1;
                return Ok(Some(Event::Filter));
            }
            Kind::Headers => {
                let summary = sync.finish().map_err(PeerError::Sync)?;
                // Without progress, the same request would only bring the same answer.
                self.out.get_headers |= summary.more_available() && summary.added > 0;
                return Ok(Some(Event::Headers(summary)));
            }
            Kind::Addresses if !self.addresses().is_empty() => return Ok(Some(Event::Addresses)),
            _ => {}
        }
        Ok(None)
    }

    /// Writes the next message to send and returns its length, or 0 if there is
    /// none. `now` may be 0 if the time is not known yet.
    pub fn poll_send<const N: usize>(
        &mut self,
        chain: &Chain<N>,
        now: u32,
        out: &mut [u8; Self::SEND_MAX],
    ) -> usize {
        let mut m = Message { out, len: ENVELOPE };
        let command: &[u8] = if core::mem::take(&mut self.out.version) {
            m.put(&PROTOCOL_VERSION.to_le_bytes());
            m.put(&[0; 8]); // we offer no services
            m.put(&(now as u64).to_le_bytes());
            m.put(&[0; 26 + 26]); // addresses; nodes ignore them
            m.put(&self.nonce.to_le_bytes());
            m.put(&[USER_AGENT.len() as u8]);
            m.put(USER_AGENT);
            m.put(&chain.height().to_le_bytes());
            m.put(&[(self.role == Role::Transactions) as u8]); // should transactions be announced to us?
            b"version"
        } else if core::mem::take(&mut self.out.verack) {
            b"verack"
        } else if let Some(nonce) = self.out.pong.take() {
            m.put(&nonce);
            b"pong"
        } else if core::mem::take(&mut self.out.send_headers) {
            b"sendheaders"
        } else if core::mem::take(&mut self.out.get_headers) {
            let mut hashes = [BlockHash::ZERO; LOCATOR_MAX];
            let n = chain.locator(&mut hashes);
            m.put(&PROTOCOL_VERSION.to_le_bytes());
            m.put(&[n as u8]);
            for h in &hashes[..n] {
                m.put(&h.0);
            }
            m.put(&[0; 32]); // no stop hash: as many as possible
            b"getheaders"
        } else if core::mem::take(&mut self.out.get_addresses) {
            b"getaddr"
        } else if let (true, Some(txid)) = (core::mem::take(&mut self.out.announce), self.watched) {
            m.put(&[1]);
            m.put(&TRANSACTION.to_le_bytes());
            m.put(&txid.0);
            b"inv"
        } else if let (true, Some(txid)) =
            (core::mem::take(&mut self.out.get_transaction), self.watched)
        {
            m.put(&[1]);
            m.put(&TRANSACTION.to_le_bytes());
            m.put(&txid.0);
            b"getdata"
        } else if let Some((first_height, last)) = self.out.get_filters.take() {
            m.put(&[0]); // basic filters
            m.put(&first_height.to_le_bytes());
            m.put(&last.0);
            b"getcfilters"
        } else {
            return 0;
        };
        m.seal(&self.magic, command)
    }
}

fn take<'a>(data: &mut &'a [u8], max: usize) -> &'a [u8] {
    let (part, rest) = data.split_at(data.len().min(max));
    *data = rest;
    part
}

struct Message<'a> {
    out: &'a mut [u8; Peer::SEND_MAX],
    len: usize,
}

impl Message<'_> {
    fn put(&mut self, bytes: &[u8]) {
        self.out[self.len..][..bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }

    fn seal(self, magic: &[u8; 4], command: &[u8]) -> usize {
        let (front, rest) = self.out.split_at_mut(ENVELOPE);
        front.copy_from_slice(&envelope(magic, command, &rest[..self.len - ENVELOPE]));
        self.len
    }
}

fn envelope(magic: &[u8; 4], command: &[u8], payload: &[u8]) -> [u8; ENVELOPE] {
    let mut e = [0; ENVELOPE];
    e[..4].copy_from_slice(magic);
    e[4..][..command.len()].copy_from_slice(command);
    e[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    e[20..].copy_from_slice(&Sha256::digest(Sha256::digest(payload))[..4]);
    e
}
