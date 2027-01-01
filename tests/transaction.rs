//! Reading transactions, offering them to a peer, and the whole broadcast.
use headers_core::*;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
};

/// The first payment in history, from block 170.
const FIRST: &str = "0100000001c997a5e56e104102fa209c6a852dd90660a20b2d9c352423edce25857fcd3704000000004847304402204e45e16932b8af514961a1d3a1a25fdf3f4f7732e9d624c6c61548ab5fb8cd410220181522ec8eca07de4860a4acdd12909d831cc56cbbac4622082221a8768d1d0901ffffffff0200ca9a3b00000000434104ae1a62fe09c5f51b13905f07f06b99a2f7159b2225f374cd378d71302fa28414e7aab37397f554a7df5f142c21c1b7303b8a0626f1baded5c72a704f7e6cd84cac00286bee0000000043410411db93e1dcdb8a016b49840f8c53bc1eb68a382e97b1482ecad7b148a6909a5cb2e0eaddfb84ccf9744464f82e160bfa9b8b64f9d4c03f999b8643f656b412a3ac00000000";
const FIRST_ID: &str = "f4184fc596403b9d638783cf57adfe4c75c605f6356fbc91338530e9831e9e16";

/// Made and decoded by Bitcoin Core in a test network.
const SEGWIT: &str = "02000000000101318cae35b9e12cb0feabe8bba7e5fce9b499932e43ad2920d826d73d4f8917d00000000000fdffffff0200ca9a3b00000000160014a3c6b1ee4a49d9f2af3b3802974744fba924164af0006bee000000001976a914a3c6b1ee4a49d9f2af3b3802974744fba924164a88ac0247304402203ba8bc562a5d88af069686b68447f490908e266ca6e5f709f30c9afaf68b2999022053688e6663a879f47e018e53429bc6011b4d89a07cbb5133d713890dec80ca3a012102989c0b76cb563971fdc9bef31ec06c3560f3249d6ee9e5d83c57625596e05f6f00000000";
const UNSIGNED: &str = "0200000001318cae35b9e12cb0feabe8bba7e5fce9b499932e43ad2920d826d73d4f8917d00000000000fdffffff0200ca9a3b00000000160014a3c6b1ee4a49d9f2af3b3802974744fba924164af0006bee000000001976a914a3c6b1ee4a49d9f2af3b3802974744fba924164a88ac00000000";
const SEGWIT_ID: &str = "a2da58ba3d7a1aaaa70bac203ea26907f981b72b37d821b8f0b69947e4c2102f";

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn known_transactions() {
    for (hex, id) in [(FIRST, FIRST_ID), (SEGWIT, SEGWIT_ID)] {
        let bytes = bytes(hex);
        let t = Transaction::parse(&bytes).unwrap();
        assert_eq!(t.txid().to_string(), id);
        assert_eq!(t.bytes(), bytes);
        let amounts: Vec<u64> = t.outputs().map(|o| o.satoshis).collect();
        assert_eq!(amounts[0], 1_000_000_000);
        assert_eq!(amounts.len(), 2);
    }
}

#[test]
fn unsigned() {
    assert_eq!(
        Transaction::parse(&bytes(UNSIGNED)).unwrap_err(),
        TransactionError::Unsigned
    );
}

#[test]
fn damaged() {
    for hex in [FIRST, SEGWIT] {
        let good = bytes(hex);
        for n in 0..good.len() {
            assert_eq!(
                Transaction::parse(&good[..n]).unwrap_err(),
                TransactionError::Malformed,
                "{n}"
            );
        }
        let long = [&good[..], &[0]].concat();
        assert_eq!(
            Transaction::parse(&long).unwrap_err(),
            TransactionError::Malformed
        );
        // Any change must be handled without a panic.
        for i in 0..good.len() {
            for value in [0, 1, 0x7f, 0xfd, 0xfe, 0xff] {
                let mut bad = good.clone();
                bad[i] = value;
                if let Ok(t) = Transaction::parse(&bad) {
                    t.outputs().count();
                }
            }
        }
    }
}

#[test]
fn too_heavy() {
    let mut t = bytes(FIRST);
    // Replace the 72-byte signature script by a long one.
    let script = vec![0; 100_000];
    t.splice(
        41..42 + 72,
        [&[0xfe][..], &100_000u32.to_le_bytes(), &script].concat(),
    );
    assert_eq!(Transaction::parse(&t).unwrap_err(), TransactionError::Size);
}

fn packet(command: &str, payload: &[u8]) -> Vec<u8> {
    let mut m = MAINNET.magic.to_vec();
    m.extend(format!("{command:\0<12}").bytes());
    m.extend((payload.len() as u32).to_le_bytes());
    m.extend(&Sha256::digest(Sha256::digest(payload))[..4]);
    m.extend(payload);
    m
}

fn handshake() -> Vec<u8> {
    let mut version = 70_016u32.to_le_bytes().to_vec();
    version.extend(9u64.to_le_bytes());
    version.extend([0; 90]);
    [packet("version", &version), packet("verack", &[])].concat()
}

fn list(items: &[(u32, [u8; 32])]) -> Vec<u8> {
    let mut p = match items.len() {
        n @ 0..0xfd => vec![n as u8],
        n => [&[0xfd][..], &(n as u16).to_le_bytes()].concat(),
    };
    for (kind, hash) in items {
        p.extend(kind.to_le_bytes());
        p.extend(hash);
    }
    p
}

fn new_sync() -> Syncer<SoftSha> {
    Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT)
}

/// Everything the peer sends, as commands and payloads.
fn drain(peer: &mut Peer, sync: &Syncer<SoftSha>) -> Vec<(String, Vec<u8>)> {
    let mut all = vec![];
    let mut out = [0; Peer::SEND_MAX];
    loop {
        let n = peer.poll_send(sync.chain(), 0, &mut out);
        if n == 0 {
            return all;
        }
        let name = String::from_utf8_lossy(&out[4..16])
            .trim_end_matches('\0')
            .to_string();
        assert_eq!(out[..n], packet(&name, &out[24..n]));
        all.push((name, out[24..n].to_vec()));
    }
}

fn events(peer: &mut Peer, sync: &mut Syncer<SoftSha>, data: &[u8], chunk: usize) -> Vec<Event> {
    let mut all = vec![];
    for mut part in data.chunks(chunk) {
        while let Some(e) = peer.receive(&mut part, sync, None).unwrap() {
            all.push(e);
        }
    }
    all
}

#[test]
fn peer_for_transactions() {
    let raw = bytes(SEGWIT);
    let t = Transaction::parse(&raw).unwrap();
    let id = t.txid().0;
    let many: Vec<_> = (0..300)
        .map(|i| (1, [i as u8; 32]))
        .chain([(1, id)])
        .collect();

    for chunk in [1, 35, 36, 1460] {
        let (mut peer, mut sync) = (Peer::for_transactions(&MAINNET, 7), new_sync());
        assert_eq!(
            drain(&mut peer, &sync)[0].1.last(),
            Some(&1),
            "asks for announcements"
        );
        peer.announce(t.txid());
        assert!(drain(&mut peer, &sync).is_empty(), "too early");
        assert_eq!(
            events(&mut peer, &mut sync, &handshake(), chunk),
            [Event::Connected]
        );
        let sent = drain(&mut peer, &sync);
        assert_eq!(
            sent.iter().map(|m| &m.0[..]).collect::<Vec<_>>(),
            ["verack"],
            "no headers wanted"
        );

        peer.announce(t.txid());
        assert_eq!(
            drain(&mut peer, &sync),
            [("inv".to_string(), list(&[(1, id)]))]
        );

        let mut get = |command, items: &[_]| {
            events(&mut peer, &mut sync, &packet(command, &list(items)), chunk)
        };
        assert_eq!(
            get("getdata", &[(0x4000_0001, id)]),
            [Event::TransactionWanted]
        );
        assert_eq!(
            get("getdata", &[(1, [9; 32]), (1, id)]),
            [Event::TransactionWanted]
        );
        assert_eq!(get("getdata", &[(1, [9; 32]), (2, id)]), []);
        assert_eq!(get("inv", &many), [Event::TransactionSeen]);
        assert_eq!(get("inv", &many[..300]), []);
        assert_eq!(get("inv", &[(2, id)]), []);
        assert!(drain(&mut peer, &sync).is_empty());

        peer.request_transaction();
        assert_eq!(
            drain(&mut peer, &sync),
            [("getdata".to_string(), list(&[(1, id)]))]
        );
        // The form without the marker and the witness data.
        let plain = [
            &raw[..4],
            &raw[6..raw.len() - 4 - 107],
            &raw[raw.len() - 4..],
        ]
        .concat();
        let missing = packet("notfound", &list(&[(1, id)]));
        assert_eq!(
            events(&mut peer, &mut sync, &missing, chunk),
            [Event::TransactionMissing]
        );
        assert_eq!(
            events(&mut peer, &mut sync, &packet("tx", &plain), chunk),
            [Event::TransactionHeld]
        );
        let other = packet("tx", &bytes(FIRST));
        assert_eq!(events(&mut peer, &mut sync, &other, chunk), []);

        let envelope = peer.transaction_envelope(&t);
        assert_eq!([&envelope[..], t.bytes()].concat(), packet("tx", &raw));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Behaviour {
    /// Takes the transaction and passes it on.
    Honest,
    /// Takes it and keeps it.
    Silent,
    /// Takes it and throws it away.
    Refuses,
    /// Closes the connection when it gets an offer.
    Quits,
    /// Has the transaction from the beginning.
    Knows,
}

/// Nodes with a shared network between them: once an honest one has the
/// transaction, all honest ones do.
fn network(nodes: &[Behaviour]) -> Vec<SocketAddr> {
    let spread = Arc::new(AtomicBool::new(false));
    let run = |behaviour: Behaviour| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let spread = spread.clone();
        thread::spawn(move || {
            let mut s = listener.accept().unwrap().0;
            s.write_all(&handshake()).unwrap();
            let mut has = behaviour == Behaviour::Knows;
            let mut head = [0; 24];
            while s.read_exact(&mut head).is_ok() {
                let mut payload =
                    vec![0; u32::from_le_bytes(head[16..20].try_into().unwrap()) as usize];
                s.read_exact(&mut payload).unwrap();
                has |= behaviour == Behaviour::Honest && spread.load(Ordering::SeqCst);
                let answer = match &head[4..8] {
                    b"inv\0" if behaviour == Behaviour::Quits => return,
                    b"inv\0" if !has => packet("getdata", &payload),
                    b"getd" if has => packet("tx", &bytes(FIRST)),
                    b"getd" => packet("notfound", &payload),
                    b"tx\0\0" => {
                        assert_eq!(payload, bytes(FIRST));
                        has = behaviour != Behaviour::Refuses;
                        if behaviour == Behaviour::Honest {
                            spread.store(true, Ordering::SeqCst);
                        }
                        continue;
                    }
                    _ => continue,
                };
                if s.write_all(&answer).is_err() {
                    return;
                }
            }
        });
        address
    };
    nodes.iter().copied().map(run).collect()
}

fn run(nodes: &[Behaviour]) -> (Progress, Vec<SocketAddr>) {
    let addresses = network(nodes);
    let raw = bytes(FIRST);
    let t = Transaction::parse(&raw).unwrap();
    let mut reports = vec![];
    let result = broadcast(
        &t,
        &MAINNET,
        addresses.clone(),
        nodes.len(),
        1,
        &mut new_sync(),
        |p| {
            reports.push(*p);
        },
    );
    assert_eq!(reports.last(), Some(&result));
    (result, addresses)
}

#[test]
fn broadcast_is_confirmed_by_another_node() {
    let (p, a) = run(&[Behaviour::Honest, Behaviour::Honest]);
    assert_eq!(
        (p.nodes, p.sent, p.refused, p.seen_by),
        (2, 1, 0, Some(a[1]))
    );
}

#[test]
fn broadcast_goes_on_without_lost_nodes() {
    let (p, a) = run(&[Behaviour::Quits, Behaviour::Honest, Behaviour::Honest]);
    assert_eq!(
        (p.nodes, p.sent, p.refused, p.seen_by),
        (3, 1, 0, Some(a[2]))
    );
}

#[test]
fn transaction_is_already_known() {
    let (p, a) = run(&[Behaviour::Knows, Behaviour::Knows]);
    assert_eq!(
        (p.nodes, p.sent, p.refused, p.seen_by),
        (2, 0, 0, Some(a[1]))
    );
}

#[test]
fn nobody_else_to_confirm() {
    // What the receiving node itself says does not prove that the transaction spreads.
    let (p, _) = run(&[Behaviour::Silent]);
    assert_eq!(
        p,
        Progress {
            nodes: 1,
            sent: 1,
            accepted: 1,
            ..Progress::default()
        }
    );
}

#[test]
fn refused_by_all() {
    let (p, _) = run(&[Behaviour::Refuses; 4]);
    assert_eq!(
        p,
        Progress {
            nodes: 4,
            sent: 2,
            refused: 2,
            ..Progress::default()
        }
    );
}

#[test]
fn no_nodes() {
    let raw = bytes(FIRST);
    let t = Transaction::parse(&raw).unwrap();
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let p = broadcast(&t, &MAINNET, [closed], 4, 1, &mut new_sync(), |_| {});
    assert_eq!(p, Progress::default());
}
