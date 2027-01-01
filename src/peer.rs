//! Bitcoin P2P protocol without I/O: the caller moves bytes between a [`Peer`]
//! and a socket, so the same code runs on a desktop and on a board.
use crate::{
    addresses::{is_public, Sample},
    chain::{Chain, LOCATOR_MAX},
    hash::{BlockHash, Sha256d},
    params::Params,
    sync::{Summary, SyncError, Syncer},
};
use core::net::{Ipv4Addr, Ipv6Addr};
use sha2::{Digest, Sha256};

const PROTOCOL_VERSION: u32 = 70_016;
/// First version that can announce blocks with `headers` (BIP 130).
const MIN_PROTOCOL_VERSION: u32 = 70_012;
/// NODE_NETWORK or NODE_NETWORK_LIMITED: the peer follows the block chain.
const CHAIN_SERVICES: u64 = 1 | 1 << 10;
const USER_AGENT: &[u8] = concat!("/headers-core:", env!("CARGO_PKG_VERSION"), "/").as_bytes();

/// Command, length and checksum with the network magic in front.
const ENVELOPE: usize = 24;
/// Largest message the protocol allows.
const MAX_PAYLOAD: u32 = 4_000_000;
/// Enough for the parts of short messages we read, and for one address.
const SMALL: usize = 40;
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Version,
    Verack,
    Ping,
    Inv,
    Headers,
    Addresses,
    /// Anything we do not need. Read and dropped.
    Skip,
}

/// Messages waiting to be sent.
#[derive(Default)]
struct Outbox {
    version: bool,
    verack: bool,
    send_headers: bool,
    get_headers: bool,
    get_addresses: bool,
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
    /// Inside `addr`: is the count already read?
    counted: bool,
    checksum: Sha256,
    got_version: bool,
    connected: bool,
    addresses: Sample,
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
            out: Outbox { version: true, ..Outbox::default() },
        }
    }

    /// Asks the peer for headers after our tip. Happens automatically after the
    /// handshake, after a full `headers` message, and after a block announcement.
    pub fn request_headers(&mut self) {
        self.out.get_headers = self.connected;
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
            } else if self.kind == Kind::Addresses {
                self.read_addresses(part);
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
            b"headers\0\0\0\0\0" if self.connected => Kind::Headers,
            b"addr\0\0\0\0\0\0\0\0"
                if self.left as usize > UNASKED_ADDRESSES * ADDRESS + 1 && self.addresses().is_empty() =>
            {
                Kind::Addresses
            }
            _ => Kind::Skip,
        };
        self.small_len = 0;
        self.counted = false;
        self.checksum = Sha256::new();
        Ok(())
    }

    /// Reads `addr`: a count and then fixed-size items. The length of the message
    /// already says where it ends, so the count itself is only skipped.
    fn read_addresses(&mut self, mut data: &[u8]) {
        while let [byte, rest @ ..] = data {
            self.small[self.small_len] = *byte;
            self.small_len += 1;
            data = rest;
            if !self.counted {
                if self.small[0] != 0xfd || self.small_len == 3 {
                    self.counted = true;
                    self.small_len = 0;
                }
            } else if self.small_len == ADDRESS {
                self.small_len = 0;
                self.read_address();
            }
        }
    }

    fn read_address(&mut self) {
        let s = &self.small;
        let services = u32::from_le_bytes([s[4], s[5], s[6], s[7]]) as u64;
        let port = u16::from_be_bytes([s[28], s[29]]);
        let mut ip = [0; 16];
        ip.copy_from_slice(&s[12..28]);
        // Other ports could be used to send us to services that are not nodes.
        if services & CHAIN_SERVICES == 0 || port != self.port {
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
        if Sha256::digest(self.checksum.finalize_reset())[..4] != self.envelope[20..24] {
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
                    self.got_version = true;
                    self.out.verack = true;
                }
            }
            Kind::Verack if self.got_version && !self.connected => {
                self.connected = true;
                self.out.send_headers = true;
                self.out.get_headers = true;
                return Ok(Some(Event::Connected));
            }
            Kind::Ping => {
                self.out.pong = Some(small.try_into().map_err(|_| PeerError::Malformed)?);
            }
            Kind::Inv => {
                // Transactions are switched off in `version`, so the first item decides.
                // Type 2 is a block; the top bits are flags.
                if let [1..=0xfd, kind, 0, 0, _, ..] = small {
                    self.out.get_headers |= *kind == 2;
                }
            }
            Kind::Headers => {
                let summary = sync.finish().map_err(PeerError::Sync)?;
                // Without progress, the same request would only bring the same answer.
                self.out.get_headers |= summary.more_available() && summary.added > 0;
                return Ok(Some(Event::Headers(summary)));
            }
            Kind::Addresses if !self.addresses().is_empty() => return Ok(Some(Event::Addresses)),
            Kind::Addresses | Kind::Verack | Kind::Skip => {}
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
            m.put(&[0]); // do not relay transactions to us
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
        let (envelope, rest) = self.out.split_at_mut(ENVELOPE);
        let payload = &rest[..self.len - ENVELOPE];
        envelope.fill(0);
        envelope[..4].copy_from_slice(magic);
        envelope[4..][..command.len()].copy_from_slice(command);
        envelope[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        envelope[20..].copy_from_slice(&Sha256::digest(Sha256::digest(payload))[..4]);
        self.len
    }
}
