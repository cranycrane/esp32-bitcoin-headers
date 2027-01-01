//! P2P protocol against a scripted peer.
mod common;
use common::*;
use headers_core::*;

const NOW: u32 = 1_764_614_400;

fn packet(command: &str, payload: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut m = MAINNET.magic.to_vec();
    m.extend(format!("{command:\0<12}").bytes());
    m.extend((payload.len() as u32).to_le_bytes());
    m.extend(&Sha256::digest(Sha256::digest(payload))[..4]);
    m.extend(payload);
    m
}

fn version(protocol: u32, services: u64) -> Vec<u8> {
    let mut p = protocol.to_le_bytes().to_vec();
    p.extend(services.to_le_bytes());
    p.extend([0; 90]);
    packet("version", &p)
}

fn late() -> Vec<[u8; 80]> {
    split(include_bytes!("data/925344-926039.bin"))
}

fn new() -> (Peer, Syncer<SoftSha>) {
    (
        Peer::new(&MAINNET, 7),
        Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT),
    )
}

/// Feeds bytes in chunks; returns events and the commands sent in reply.
fn run(
    peer: &mut Peer,
    sync: &mut Syncer<SoftSha>,
    bytes: &[u8],
    chunk: usize,
) -> Result<(Vec<Event>, Vec<String>), PeerError> {
    let (mut events, mut sent) = (vec![], vec![]);
    sent.extend(drain(peer, sync).into_iter().map(|m| m.0));
    for mut part in bytes.chunks(chunk) {
        while let Some(e) = peer.receive(&mut part, sync, Some(NOW))? {
            events.push(e);
            sent.extend(drain(peer, sync).into_iter().map(|m| m.0));
        }
        assert!(part.is_empty());
        sent.extend(drain(peer, sync).into_iter().map(|m| m.0));
    }
    Ok((events, sent))
}

fn drain(peer: &mut Peer, sync: &Syncer<SoftSha>) -> Vec<(String, Vec<u8>)> {
    let mut all = vec![];
    let mut out = [0xaa; Peer::SEND_MAX];
    loop {
        let n = peer.poll_send(sync.chain(), NOW, &mut out);
        if n == 0 {
            return all;
        }
        let name = std::str::from_utf8(&out[4..16])
            .unwrap()
            .trim_end_matches('\0')
            .to_string();
        assert_eq!(out[..n], packet(&name, &out[24..n]), "{name}: bad envelope");
        all.push((name, out[24..n].to_vec()));
    }
}

fn handshake() -> Vec<u8> {
    [
        version(70_016, 1 | 8),
        packet("wtxidrelay", &[]),
        packet("verack", &[]),
    ]
    .concat()
}

#[test]
fn whole_session_in_any_chunks() {
    let session = [
        handshake(),
        packet("sendcmpct", &[0; 9]),
        packet("ping", &[1, 2, 3, 4, 5, 6, 7, 8]),
        packet("addr", &[9; 5000]),
        packet("headers", &message(&late()[1..])),
        packet("headers", &message(&[])),
    ]
    .concat();
    for chunk in [1, 7, 23, 24, 25, 1460, 1 << 20] {
        let (mut peer, mut sync) = new();
        let (events, sent) = run(&mut peer, &mut sync, &session, chunk).unwrap();
        let added = Summary {
            received: 695,
            added: 695,
            reorg: None,
        };
        assert_eq!(
            events,
            [
                Event::Connected,
                Event::Headers(added),
                Event::Headers(Summary::default())
            ],
            "chunk {chunk}"
        );
        assert_eq!(
            sent,
            ["version", "verack", "sendheaders", "getheaders", "pong"]
        );
        assert_eq!(sync.chain().height(), 926_039);
        assert!(!peer.is_mid_headers());
    }
}

/// Known bytes of `verack`, so that the test helper is not the only judge.
#[test]
fn verack_bytes() {
    let (mut peer, mut sync) = new();
    drain(&mut peer, &sync);
    peer.receive(&mut &version(70_016, 1)[..], &mut sync, None)
        .unwrap();
    let mut out = [0; Peer::SEND_MAX];
    let n = peer.poll_send(sync.chain(), 0, &mut out);
    assert_eq!(
        out[..n],
        *b"\xf9\xbe\xb4\xd9verack\0\0\0\0\0\0\0\0\0\0\x5d\xf6\xe0\xe2"
    );
}

#[test]
fn message_contents() {
    let (mut peer, mut sync) = new();
    let first = drain(&mut peer, &sync);
    let v = &first[0].1;
    assert_eq!(v[..4], 70_016u32.to_le_bytes());
    assert_eq!(
        v[v.len() - 5..],
        [&925_344u32.to_le_bytes()[..], &[0]].concat()
    );

    run(&mut peer, &mut sync, &handshake(), 1460).unwrap();
    peer.request_headers();
    let g = &drain(&mut peer, &sync)[0].1;
    assert_eq!(g[4], 1);
    assert_eq!(g[5..37], MAINNET_CHECKPOINT.hash.0);
    assert_eq!(g[37..], [0; 32]);
}

#[test]
fn pong_repeats_the_nonce() {
    let (mut peer, mut sync) = new();
    run(&mut peer, &mut sync, &handshake(), 1460).unwrap();
    let ping = packet("ping", b"abcdefgh");
    peer.receive(&mut &ping[..], &mut sync, None).unwrap();
    assert_eq!(
        drain(&mut peer, &sync),
        [("pong".to_string(), b"abcdefgh".to_vec())]
    );
}

#[test]
fn block_announcement_requests_headers() {
    for (kind, asks) in [(2u32, true), (0x4000_0002, true), (1, false)] {
        let (mut peer, mut sync) = new();
        run(&mut peer, &mut sync, &handshake(), 1460).unwrap();
        let inv = [&[1][..], &kind.to_le_bytes(), &[5; 32]].concat();
        let (_, sent) = run(&mut peer, &mut sync, &packet("inv", &inv), 1460).unwrap();
        assert_eq!(!sent.is_empty(), asks, "{kind:x}");
    }
}

#[test]
fn full_message_requests_more_only_with_progress() {
    const EARLY: Checkpoint = Checkpoint {
        height: 30_240,
        hash: BlockHash::from_hex(
            "000000000fa8bfa0f0dd32f956b874b2c7f1772c5fbedcb1b35e03335c7fb0a8",
        ),
        time: 1_261_130_161,
        bits: 0x1d00_ffff,
        chain_work: U256::ZERO,
    };
    let h = split(include_bytes!("data/30240-32300.bin"));
    let mut sync = Syncer::new(SoftSha, &MAINNET, &EARLY);
    let mut peer = Peer::new(&MAINNET, 7);
    run(&mut peer, &mut sync, &handshake(), 1460).unwrap();
    let full = packet("headers", &message(&h[1..2001]));
    assert_eq!(
        run(&mut peer, &mut sync, &full, 1460).unwrap().1,
        ["getheaders"]
    );
}

#[test]
fn bad_peers() {
    let fail = |bytes: &[u8]| {
        let (mut peer, mut sync) = new();
        run(&mut peer, &mut sync, bytes, 1460).unwrap_err()
    };
    let after = |bytes: Vec<u8>| fail(&[handshake(), bytes].concat());
    assert_eq!(
        fail(b"HTTP/1.1 400 Bad Request\r\n\r\n"),
        PeerError::WrongMagic
    );
    assert_eq!(fail(&version(70_011, 1)), PeerError::Unsuitable);
    assert_eq!(fail(&version(70_016, 0)), PeerError::Unsuitable);
    assert_eq!(fail(&packet("version", &[0; 11])), PeerError::Malformed);
    assert_eq!(after(packet("ping", &[0; 7])), PeerError::Malformed);

    let mut huge = packet("addr", &[]);
    huge[16..20].copy_from_slice(&4_000_001u32.to_le_bytes());
    assert_eq!(after(huge), PeerError::TooLarge);

    let mut sum = packet("headers", &message(&late()[1..5]));
    sum[20] ^= 1;
    assert_eq!(after(sum), PeerError::Checksum);

    let mut bad = late()[1];
    bad[40] ^= 1;
    assert_eq!(
        after(packet("headers", &message(&[bad]))),
        PeerError::Sync(SyncError::Header(HeaderError::ProofOfWork))
    );
}

/// Headers before the handshake are ignored, and a dropped peer does not
/// disturb the next one.
#[test]
fn order_and_reconnect() {
    let headers = packet("headers", &message(&late()[1..]));
    let (mut peer, mut sync) = new();
    run(&mut peer, &mut sync, &headers, 1460).unwrap();
    assert_eq!(sync.chain().height(), 925_344);

    run(&mut peer, &mut sync, &handshake(), 1460).unwrap();
    run(&mut peer, &mut sync, &headers[..10_000], 1460).unwrap();
    assert!(peer.is_mid_headers());

    let mut second = Peer::new(&MAINNET, 8);
    run(
        &mut second,
        &mut sync,
        &[handshake(), headers].concat(),
        1460,
    )
    .unwrap();
    assert_eq!(sync.chain().height(), 926_039);
}

/// One item of `addr`.
fn address(ip: [u8; 4], port: u16, services: u64) -> Vec<u8> {
    let mut a = NOW.to_le_bytes().to_vec();
    a.extend(services.to_le_bytes());
    a.extend(std::net::Ipv4Addr::from(ip).to_ipv6_mapped().octets());
    a.extend(port.to_be_bytes());
    a
}

fn addr(items: &[Vec<u8>]) -> Vec<u8> {
    let n = items.len() as u16;
    let mut p = if n < 0xfd {
        vec![n as u8]
    } else {
        [&[0xfd][..], &n.to_le_bytes()].concat()
    };
    p.extend(items.concat());
    packet("addr", &p)
}

#[test]
fn asks_for_addresses_only_when_told() {
    let (mut peer, mut sync) = new();
    peer.request_addresses(); // too early, ignored
    let (_, sent) = run(&mut peer, &mut sync, &handshake(), 1460).unwrap();
    assert!(!sent.contains(&"getaddr".to_string()));
    peer.request_addresses();
    assert_eq!(drain(&mut peer, &sync), [("getaddr".to_string(), vec![])]);
}

#[test]
fn learns_addresses() {
    let many: Vec<_> = (0..1000u16)
        .map(|i| address([60, i as u8, (i >> 8) as u8, 1], 8333, 9))
        .collect();
    for chunk in [1, 29, 30, 31, 1460, 1 << 20] {
        for n in [12, 252, 253, 1000] {
            let (mut peer, mut sync) = new();
            run(&mut peer, &mut sync, &handshake(), 1460).unwrap();
            let (events, _) = run(&mut peer, &mut sync, &addr(&many[..n]), chunk).unwrap();
            assert_eq!(events, [Event::Addresses]);
            let got = peer.addresses().to_vec();
            assert_eq!(got.len(), 8);
            for (i, a) in got.iter().enumerate() {
                let [first, _, _, last] = a.octets();
                assert_eq!((first, last), (60, 1), "{a}");
                assert!(got[..i].iter().all(|b| !same_network(*a, *b)));
            }
            // A second answer changes nothing.
            let (events, _) = run(&mut peer, &mut sync, &addr(&many), chunk).unwrap();
            assert!(events.is_empty());
            assert_eq!(peer.addresses(), got);
        }
    }
}

#[test]
fn ignores_useless_addresses() {
    let good = || address([61, 1, 1, 1], 8333, 1024);
    let mut items = vec![
        address([61, 2, 1, 1], 25, 9),
        address([61, 3, 1, 1], 8333, 8),
        address([192, 168, 1, 1], 8333, 9),
        address([61, 1, 2, 2], 8333, 9), // same network as `good`
    ];
    items.insert(0, good());
    let mut v6 = good();
    v6[12..28].copy_from_slice(&[0x20; 16]);
    items.extend(vec![v6; 10]);
    let (mut peer, mut sync) = new();
    run(&mut peer, &mut sync, &handshake(), 1460).unwrap();
    // Too short to be an answer, so it must not use up the only chance.
    assert!(run(&mut peer, &mut sync, &addr(&items[..5]), 99)
        .unwrap()
        .0
        .is_empty());
    run(&mut peer, &mut sync, &addr(&items), 99).unwrap();
    assert_eq!(peer.addresses(), [std::net::Ipv4Addr::new(61, 1, 1, 1)]);
}

/// Every address has a similar chance, wherever it is in the message.
#[test]
fn address_choice_is_even() {
    let many: Vec<_> = (0..200u8)
        .map(|i| address([60, i, 1, 1], 8333, 9))
        .collect();
    let message = [handshake(), addr(&many)].concat();
    let mut quarters = [0; 4];
    for seed in 0..2000u64 {
        let mut sync = new().1;
        let mut peer = Peer::new(&MAINNET, seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        run(&mut peer, &mut sync, &message, 1 << 20).unwrap();
        for a in peer.addresses() {
            quarters[a.octets()[1] as usize / 50] += 1;
        }
    }
    // Expected 4000 each.
    assert!(
        quarters.iter().all(|q| (3700..4300).contains(q)),
        "{quarters:?}"
    );
}
