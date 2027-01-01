//! Compact block filters: official test vectors and the download from a peer.
use headers_core::*;
use sha2::{Digest, Sha256};

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn sha256d(data: &[u8]) -> [u8; 32] {
    Sha256::digest(Sha256::digest(data)).into()
}

fn size(n: usize) -> Vec<u8> {
    match n {
        0..=0xfc => vec![n as u8],
        _ => [&[0xfd][..], &(n as u16).to_le_bytes()].concat(),
    }
}

/// Payload of a `cfilter` message.
fn message(block: BlockHash, filter: &[u8]) -> Vec<u8> {
    [&[0][..], &block.0, &size(filter.len()), filter].concat()
}

fn scan(message: &[u8], scripts: &[Vec<u8>], chunk: usize) -> Result<Filter, FilterError> {
    let mut scanner = FilterScanner::new(vec![0; scripts.len()]);
    scanner.begin();
    for part in message.chunks(chunk) {
        scanner.feed(part, scripts)?;
    }
    scanner.finish()
}

struct Vector {
    block: BlockHash,
    filter: Vec<u8>,
    header_before: BlockHash,
    header: BlockHash,
    scripts: Vec<Vec<u8>>,
}

fn vectors() -> Vec<Vector> {
    let lines = include_str!("data/filters.txt")
        .lines()
        .filter(|l| !l.starts_with('#'));
    lines
        .map(|line| {
            let f: Vec<&str> = line.split(' ').collect();
            Vector {
                block: BlockHash::from_hex(f[0]),
                filter: bytes(f[1]),
                header_before: BlockHash::from_hex(f[2]),
                header: BlockHash::from_hex(f[3]),
                scripts: f[4..].iter().map(|s| bytes(s)).collect(),
            }
        })
        .collect()
}

#[test]
fn official_vectors() {
    let all = vectors();
    assert_eq!(all.len(), 10);
    for v in &all {
        let m = message(v.block, &v.filter);
        for chunk in [1, 2, 33, 35, 1460] {
            for script in &v.scripts {
                let f = scan(&m, std::slice::from_ref(script), chunk).unwrap();
                assert!(f.matched, "{} {script:02x?}", v.block);
            }
            let strangers: Vec<_> = (0..50u8).map(|i| vec![0x51, i, 7, 7]).collect();
            let f = scan(&m, &strangers, chunk).unwrap();
            assert!(!f.matched);
            assert_eq!((f.block, f.scripts as usize), (v.block, v.scripts.len()));
            assert_eq!(f.len as usize, v.filter.len());
            assert_eq!(sha256d(&[f.hash, v.header_before.0].concat()), v.header.0);

            let mixed: Vec<_> = strangers.iter().chain(v.scripts.last()).cloned().collect();
            assert_eq!(
                scan(&m, &mixed, chunk).unwrap().matched,
                !v.scripts.is_empty()
            );
        }
    }
}

#[test]
fn empty_scripts_are_ignored() {
    let v = &vectors()[3];
    assert!(
        !scan(&message(v.block, &v.filter), &[vec![]], 9)
            .unwrap()
            .matched
    );
    let none: [Vec<u8>; 0] = [];
    assert!(
        !scan(&message(v.block, &v.filter), &none, 9)
            .unwrap()
            .matched
    );
}

#[test]
fn too_little_memory_misses_nothing() {
    let v = &vectors()[5];
    let mut scanner = FilterScanner::new([0; 1]);
    scanner.begin();
    scanner
        .feed(&message(v.block, &v.filter), [[1u8, 2], [3, 4]])
        .unwrap();
    assert!(scanner.finish().unwrap().matched);
}

#[test]
fn damaged() {
    for v in vectors() {
        let good = message(v.block, &v.filter);
        for n in 0..good.len() {
            assert!(scan(&good[..n], &v.scripts, 7).is_err());
        }
        assert!(scan(&[&good[..], &[0]].concat(), &v.scripts, 7).is_err());
        // A longer filter with nothing in the additional byte.
        let long = message(v.block, &[&v.filter[..], &[0]].concat());
        assert_eq!(scan(&long, &v.scripts, 7), Err(FilterError::Malformed));
        for i in 0..good.len() {
            for value in [0, 1, 0xfd, 0xfe, 0xff] {
                let mut bad = good.clone();
                bad[i] = value;
                let _ = scan(&bad, &v.scripts, 7);
            }
        }
    }
}

fn packet(command: &str, payload: &[u8]) -> Vec<u8> {
    let mut m = MAINNET.magic.to_vec();
    m.extend(format!("{command:\0<12}").bytes());
    m.extend((payload.len() as u32).to_le_bytes());
    m.extend(&sha256d(payload)[..4]);
    m.extend(payload);
    m
}

fn handshake(services: u64) -> Vec<u8> {
    let version = [
        &70_016u32.to_le_bytes()[..],
        &services.to_le_bytes(),
        &[0; 90],
    ]
    .concat();
    [packet("version", &version), packet("verack", &[])].concat()
}

#[test]
fn download_from_a_peer() {
    let mut sync: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
    let mut peer = Peer::for_filters(&MAINNET, 7);
    let mut out = [0; Peer::SEND_MAX];
    let mut sent = |peer: &mut Peer, sync: &Syncer<SoftSha>| {
        let mut all = vec![];
        loop {
            match peer.poll_send(sync.chain(), 0, &mut out) {
                0 => return all,
                n => all.push(out[..n].to_vec()),
            }
        }
    };
    let v = &vectors()[7];
    let filter = packet("cfilter", &message(v.block, &v.filter));

    sent(&mut peer, &sync);
    // A filter that nobody asked for is not passed on.
    let early = [handshake(1 | 64), filter.clone(), packet("headers", &[0])].concat();
    let mut data = &early[..];
    let mut nothing = |_: &[u8]| panic!("unexpected content");
    let event = peer
        .receive_with(&mut data, &mut sync, None, &mut nothing)
        .unwrap();
    assert_eq!(event, Some(Event::Connected));
    assert!(peer.serves_filters());
    assert_eq!(
        peer.receive_with(&mut data, &mut sync, None, &mut nothing)
            .unwrap(),
        None
    );
    assert_eq!(
        sent(&mut peer, &sync),
        [packet("verack", &[])],
        "no headers wanted"
    );

    peer.request_filters(925_344, MAINNET_CHECKPOINT.hash, 5000);
    let request = [
        &[0][..],
        &924_345u32.to_le_bytes(),
        &MAINNET_CHECKPOINT.hash.0,
    ]
    .concat();
    assert_eq!(sent(&mut peer, &sync), [packet("getcfilters", &request)]);

    for chunk in [1, 100, 5000] {
        let mut content = vec![];
        let mut events = 0;
        let two = [filter.clone(), packet("ping", &[1; 8]), filter.clone()].concat();
        for mut part in two.chunks(chunk) {
            let mut add = |d: &[u8]| content.extend_from_slice(d);
            while let Some(e) = peer
                .receive_with(&mut part, &mut sync, None, &mut add)
                .unwrap()
            {
                assert_eq!(e, Event::Filter);
                events += 1;
            }
        }
        assert_eq!(events, 2);
        assert_eq!(content, message(v.block, &v.filter).repeat(2));
    }

    let mut bad = filter.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert_eq!(
        peer.receive(&mut &bad[..], &mut sync, None),
        Err(PeerError::Checksum)
    );
}

#[test]
fn ordinary_nodes_recommend_nodes_with_filters() {
    let mut sync: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
    let address = |ip: [u8; 4], services: u64| {
        let mut a = [
            &[0; 4][..],
            &services.to_le_bytes(),
            &[0; 10],
            &[0xff; 2],
            &ip,
        ]
        .concat();
        a.extend(8333u16.to_be_bytes());
        a
    };
    let mut list = vec![20];
    for i in 0..20 {
        list.extend(address(
            [50 + i, 1, 1, 1],
            if i == 4 || i == 9 { 1 | 64 } else { 1 | 8 },
        ));
    }
    let mut peer = Peer::for_filters(&MAINNET, 7);
    let data = [handshake(1), packet("addr", &list)].concat();
    let mut data = &data[..];
    assert_eq!(
        peer.receive(&mut data, &mut sync, None),
        Ok(Some(Event::Connected))
    );
    assert!(!peer.serves_filters());
    assert_eq!(
        peer.receive(&mut data, &mut sync, None),
        Ok(Some(Event::Addresses))
    );
    let found: Vec<_> = peer.addresses().iter().map(|a| a.octets()[0]).collect();
    assert_eq!(found, [54, 59]);
}
