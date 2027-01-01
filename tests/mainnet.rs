//! Real mainnet headers. Expected values come from an independent Python script.
mod common;
use common::*;
use headers_core::*;

const EARLY: Checkpoint = Checkpoint {
    height: 30_240,
    hash: BlockHash::from_hex("000000000fa8bfa0f0dd32f956b874b2c7f1772c5fbedcb1b35e03335c7fb0a8"),
    time: 1_261_130_161,
    bits: 0x1d00_ffff,
    chain_work: U256::from_be_bytes(&{
        let mut b = [0; 32];
        [b[25], b[26], b[27], b[28], b[29], b[30], b[31]] =
            [0x00, 0x76, 0x21, 0x76, 0x21, 0x76, 0x21];
        b
    }),
};

fn early() -> Vec<[u8; 80]> {
    split(include_bytes!("data/30240-32300.bin"))
}

fn late() -> Vec<[u8; 80]> {
    split(include_bytes!("data/925344-926039.bin"))
}

/// The first real difficulty change in history is at height 32256.
#[test]
fn first_retarget() {
    let h = early();
    let mut s: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &EARLY);
    assert!(send(&mut s, &h[1..2001], 1460, None)
        .unwrap()
        .more_available());
    let last = send(&mut s, &h[2001..], 1460, None).unwrap();
    assert!(!last.more_available());
    assert_eq!(s.chain().height(), 32_300);
    assert_eq!(
        s.chain().tip().to_string(),
        "000000006aabd4d47b6c19f13d562f7d1563d92ab7708efceb28590a5b9161cf"
    );
    assert_eq!(
        format!("{:x}", s.chain().chain_work()),
        format!("{:064x}", 0x7e35b93665eau64)
    );
}

#[test]
fn from_checkpoint_to_tip() {
    let h = late();
    assert_eq!(hash(&h[0]), MAINNET_CHECKPOINT.hash);
    assert_eq!(Header(&h[0]).time(), MAINNET_CHECKPOINT.time);
    assert_eq!(Header(&h[0]).bits(), MAINNET_CHECKPOINT.bits);
    let mut s: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
    let r = send(&mut s, &h[1..], 1460, Some(1_764_614_400)).unwrap();
    assert_eq!((r.received, r.added, r.reorg), (695, 695, None));
    assert_eq!(s.chain().epoch_start_time(), MAINNET_CHECKPOINT.time);
    assert_eq!(s.chain().height(), 926_039);
    assert_eq!(
        format!("{:x}", s.chain().chain_work()),
        format!("{:064x}", 0xfa1acda1863a320a664d4a20u128)
    );
}

/// Chunk boundaries must not affect the result.
#[test]
fn any_chunking() {
    let h = late();
    for chunk in [1, 2, 3, 79, 80, 81, 82, 161, 163, 536, 1460, 1 << 20] {
        let mut s: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
        send(&mut s, &h[1..], chunk, None).unwrap();
        assert_eq!(s.chain().height(), 926_039, "chunk {chunk}");
    }
}

/// Flipping any bit of a header must be caught.
#[test]
fn every_bit_flip_is_caught() {
    let h = late();
    for bit in 0..640 {
        let mut bad = h[1];
        bad[bit / 8] ^= 1 << (bit % 8);
        let mut s: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
        assert!(send(&mut s, &[bad], 1460, None).is_err(), "bit {bit}");
        assert_eq!(s.chain().height(), 925_344);
    }
}

/// After an error mid-message, everything before it stays and syncing continues.
#[test]
fn recovers_after_error() {
    let h = late();
    let mut bad = h[1..].to_vec();
    bad[300][40] ^= 1;
    let mut s: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
    assert_eq!(
        send(&mut s, &bad, 1460, None),
        Err(SyncError::Header(HeaderError::ProofOfWork))
    );
    assert_eq!(s.chain().height(), 925_344 + 300);
    // Another peer sends overlapping headers.
    let r = send(&mut s, &h[250..], 1460, None).unwrap();
    assert_eq!((r.received, r.added), (446, 395));
    assert_eq!(s.chain().height(), 926_039);
}

#[test]
fn future_time() {
    let h = late();
    let t = Header(&h[1]).time();
    for (now, ok) in [(t - 7200, true), (t - 7201, false)] {
        let mut s: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
        assert_eq!(send(&mut s, &h[1..2], 99, Some(now)).is_ok(), ok);
    }
}

#[test]
fn snapshot_roundtrip_and_corruption() {
    let h = late();
    let mut s: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
    send(&mut s, &h[1..500], 1460, None).unwrap();
    let mut buf = [0xff; 8192];
    let len = s.chain().save(&mut buf).unwrap();
    assert_eq!(len, Chain::<144>::SNAPSHOT_MAX);

    let mut r: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
    for at in 0..len {
        let mut bad = buf;
        bad[at] ^= 0x10;
        assert_eq!(r.restore(&bad), Err(SnapshotError::Corrupt), "byte {at}");
    }
    for cut in 0..len {
        assert_eq!(r.restore(&buf[..cut]), Err(SnapshotError::Corrupt));
    }
    assert_eq!(r.chain().height(), 925_344);

    r.restore(&buf).unwrap();
    send(&mut r, &h[500..], 1460, None).unwrap();
    assert_eq!(r.chain().height(), 926_039);

    // A smaller buffer keeps only the newest headers.
    let mut small: Syncer<SoftSha, 32> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
    small.restore(&buf).unwrap();
    send(&mut small, &h[500..], 1460, None).unwrap();
    assert_eq!(small.chain().tip(), r.chain().tip());
}

#[test]
fn malformed_messages() {
    let h = late();
    let run = |m: &[u8]| {
        let mut s: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
        s.begin();
        s.feed(m, None).and_then(|_| s.finish())
    };
    let good = message(&h[1..3]);
    assert!(run(&good).is_ok());
    assert_eq!(run(&[0]).unwrap(), Summary::default());
    let parse = |e| Err(SyncError::Parse(e));
    assert_eq!(run(&[]), parse(ParseError::Truncated));
    assert_eq!(run(&good[..good.len() - 1]), parse(ParseError::Truncated));
    assert_eq!(
        run(&[&good[..], &[0]].concat()),
        parse(ParseError::TrailingData)
    );
    assert_eq!(run(&[0xfd, 0xd1, 0x07]), parse(ParseError::BadCount)); // 2001
    assert_eq!(run(&[0xfd, 0x05, 0x00]), parse(ParseError::BadCount)); // non-minimal encoding
    assert_eq!(run(&[0xfe]), parse(ParseError::BadCount));
    let mut tx = good.clone();
    tx[81] = 1;
    assert_eq!(run(&tx), parse(ParseError::BadTxCount));
    assert_eq!(run(&message(&[h[1], h[3]])), Err(SyncError::Gap));
    assert_eq!(run(&message(&[h[3]])), Err(SyncError::UnknownParent));
}

#[test]
fn compact_format() {
    // Same cases as the arith_uint256 tests in Bitcoin Core.
    for bits in [
        0,
        0x0012_3456,
        0x0100_3456,
        0x0492_3456,
        0x01fe_dcba,
        0xff12_3456,
    ] {
        assert_eq!(U256::from_compact(bits), None, "{bits:08x}");
    }
    for (bits, back) in [
        (0x0112_3456, 0x0112_0000),
        (0x0212_3456, 0x0212_3400),
        (0x0312_3456, 0x0312_3456),
        (0x0412_3456, 0x0412_3456),
        (0x0500_9234, 0x0500_9234),
        (0x2012_3456, 0x2012_3456),
    ] {
        assert_eq!(
            U256::from_compact(bits).unwrap().to_compact(),
            back,
            "{bits:08x}"
        );
    }
}
