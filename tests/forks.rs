//! Forks on an artificial network, easy enough to mine blocks inside the test.
mod common;
use common::*;
use headers_core::*;

static EASY: Params = Params {
    magic: [0; 4],
    port: 0,
    pow_limit_bits: 0x1f7f_ffff,
    target_timespan: 14 * 24 * 60 * 60,
    no_retargeting: false,
    min_version_heights: [0; 3],
};
const START: Checkpoint = Checkpoint {
    height: 0,
    hash: BlockHash([7; 32]),
    time: 1_000_000,
    bits: 0x1f7f_ffff,
    chain_work: U256::ZERO,
};

/// Mines `n` blocks; `salt` tells branches apart, `step` is the spacing in seconds.
fn mine(prev: BlockHash, time: u32, bits: u32, salt: u8, step: u32, n: usize) -> Vec<[u8; 80]> {
    let (mut prev, mut time) = (prev, time);
    let target = U256::from_compact(bits).unwrap();
    (0..n)
        .map(|_| {
            time += step;
            let mut h = [0u8; 80];
            h[0] = 4;
            h[4..36].copy_from_slice(&prev.0);
            h[36] = salt;
            h[68..72].copy_from_slice(&time.to_le_bytes());
            h[72..76].copy_from_slice(&bits.to_le_bytes());
            for nonce in 0u32.. {
                h[76..].copy_from_slice(&nonce.to_le_bytes());
                if U256::from_le_bytes(&hash(&h).0) <= target {
                    break;
                }
            }
            prev = hash(&h);
            h
        })
        .collect()
}

fn easy(prev: BlockHash, time: u32, salt: u8, n: usize) -> Vec<[u8; 80]> {
    mine(prev, time, START.bits, salt, 600, n)
}

fn end(b: &[[u8; 80]]) -> (BlockHash, u32) {
    let l = b.last().unwrap();
    (hash(l), Header(l).time())
}

fn new<const N: usize>() -> Syncer<SoftSha, N> {
    Syncer::new(SoftSha, &EASY, &START)
}

#[test]
fn reorg_and_back() {
    let trunk = easy(START.hash, START.time, 0, 50);
    let (p, t) = end(&trunk);
    let a = easy(p, t, 1, 10);
    let b = easy(p, t, 2, 11);
    let mut s = new::<144>();
    send(&mut s, &trunk, 1460, None).unwrap();
    send(&mut s, &a[..3], 1460, None).unwrap();

    // Equal work is not enough: the first branch seen wins.
    let r = send(&mut s, &b[..3], 1460, None).unwrap();
    assert_eq!((r.added, r.reorg), (3, None));
    assert_eq!(s.chain().tip(), hash(&a[2]));

    // The branch continues in the next message and overtakes the active chain.
    let r = send(&mut s, &b[3..5], 1460, None).unwrap();
    assert_eq!(
        r.reorg,
        Some(Reorg {
            fork_height: 50,
            old_tip: hash(&a[2])
        })
    );
    assert_eq!((s.chain().height(), s.chain().tip()), (55, hash(&b[4])));

    // And back again, this time including headers we already know.
    let r = send(&mut s, &a, 1460, None).unwrap();
    assert_eq!(
        r.reorg,
        Some(Reorg {
            fork_height: 50,
            old_tip: hash(&b[4])
        })
    );
    assert_eq!((r.received, r.added), (10, 7));
    assert_eq!((s.chain().height(), s.chain().tip()), (60, hash(&a[9])));

    // The result is the same as if the other branch had never existed.
    let mut clean = new::<144>();
    send(&mut clean, &trunk, 1460, None).unwrap();
    send(&mut clean, &a, 1460, None).unwrap();
    assert_eq!(s.chain().chain_work(), clean.chain().chain_work());
    let (mut x, mut y) = (vec![0; 8192], vec![0; 8192]);
    let n = s.chain().save(&mut x).unwrap();
    assert_eq!(clean.chain().save(&mut y).unwrap(), n);
    assert_eq!(x, y);
}

/// Reorg across a difficulty change. The branches differ in time, so also in difficulty.
#[test]
fn reorg_across_retarget() {
    let trunk = easy(START.hash, START.time, 0, 2010);
    let (p, t) = end(&trunk);
    let mut a = easy(p, t, 1, 5); // up to height 2015
    let mut b = mine(p, t, START.bits, 2, 300, 5); // faster blocks, higher difficulty

    let next = |last: u32| {
        let span = EASY.target_timespan;
        let limit = U256::from_compact(START.bits).unwrap();
        limit
            .mul_div(last - START.time, span)
            .unwrap()
            .min(limit)
            .to_compact()
    };
    let (pa, ta) = end(&a);
    let (pb, tb) = end(&b);
    assert_ne!(next(ta), next(tb));
    a.extend(mine(pa, ta, next(ta), 1, 600, 20));
    b.extend(mine(pb, tb, next(tb), 2, 600, 21));

    let mut s = new::<144>();
    for part in trunk.chunks(2000) {
        send(&mut s, part, 1460, None).unwrap();
    }
    send(&mut s, &a, 1460, None).unwrap();
    assert_eq!(s.chain().height(), 2035);
    let r = send(&mut s, &b, 1460, None).unwrap();
    assert_eq!(r.reorg.unwrap().fork_height, 2010);
    assert_eq!(s.chain().tip(), hash(b.last().unwrap()));

    let mut clean = new::<144>();
    for part in trunk.chunks(2000) {
        send(&mut clean, part, 1460, None).unwrap();
    }
    send(&mut clean, &b, 1460, None).unwrap();
    assert_eq!(s.chain().chain_work(), clean.chain().chain_work());

    // Wrong difficulty right after the epoch boundary is rejected.
    let wrong = mine(pa, ta, START.bits, 9, 600, 1);
    let mut s = new::<144>();
    for part in trunk.chunks(2000) {
        send(&mut s, part, 1460, None).unwrap();
    }
    send(&mut s, &a[..5], 1460, None).unwrap();
    assert_eq!(
        send(&mut s, &wrong, 1460, None),
        Err(SyncError::Header(HeaderError::WrongDifficulty))
    );
}

/// Fork depth is limited: 11 headers must remain for the median.
#[test]
fn fork_depth_limit() {
    let trunk = easy(START.hash, START.time, 0, 100);
    for (depth, ok) in [(32 - 11, true), (32 - 10, false), (50, false)] {
        let mut s = new::<32>();
        send(&mut s, &trunk, 1460, None).unwrap();
        let (p, t) = end(&trunk[..100 - depth]);
        let r = send(&mut s, &easy(p, t, 1, depth + 1), 1460, None);
        if ok {
            assert_eq!(r.unwrap().reorg.unwrap().fork_height, (100 - depth) as u32);
        } else {
            assert_eq!(r, Err(SyncError::UnknownParent));
            assert_eq!(s.chain().tip(), hash(&trunk[99]));
        }
    }
}

#[test]
fn time_and_version_rules() {
    let trunk = easy(START.hash, START.time, 0, 30);
    let (p, _) = end(&trunk);
    let median = Header(&trunk[24]).time(); // middle of blocks 20..=30
    for (time, ok) in [(median, false), (median + 1, true)] {
        let mut s = new::<144>();
        send(&mut s, &trunk, 1460, None).unwrap();
        let r = send(&mut s, &mine(p, time - 1, START.bits, 3, 1, 1), 1460, None);
        assert_eq!(r.is_ok(), ok);
        if !ok {
            assert_eq!(r, Err(SyncError::Header(HeaderError::TimeTooOld)));
        }
    }
    let mut old = trunk[0];
    old[0] = 3;
    for nonce in 0u32.. {
        old[76..].copy_from_slice(&nonce.to_le_bytes());
        if U256::from_le_bytes(&hash(&old).0) <= U256::from_compact(START.bits).unwrap() {
            break;
        }
    }
    assert_eq!(
        send(&mut new::<144>(), &[old], 1460, None),
        Err(SyncError::Header(HeaderError::Version))
    );
}

#[test]
fn locator_shape() {
    let trunk = easy(START.hash, START.time, 0, 100);
    let mut s = new::<144>();
    send(&mut s, &trunk, 1460, None).unwrap();
    let mut out = [BlockHash::ZERO; 18];
    let n = s.chain().locator(&mut out);
    let heights: Vec<_> = out[..n]
        .iter()
        .map(|h| {
            trunk
                .iter()
                .position(|b| hash(b) == *h)
                .map_or(0, |i| i + 1)
        })
        .collect();
    assert_eq!(
        heights,
        [100, 99, 98, 97, 96, 95, 94, 93, 92, 91, 89, 85, 77, 61, 29, 0]
    );
}

/// Two branches in random order and batches must always end on the one with more work.
#[test]
fn random_delivery() {
    let trunk = easy(START.hash, START.time, 0, 40);
    let (p, t) = end(&trunk);
    let (a, b) = (easy(p, t, 1, 25), easy(p, t, 2, 26));
    let mut rng = 0x1234_5678u32;
    let mut rand = |n: usize| {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng as usize % n
    };
    for _ in 0..300 {
        let mut s = new::<64>();
        send(&mut s, &trunk, 1460, None).unwrap();
        let mut best = *s.chain().chain_work();
        for _ in 0..30 {
            let br = if rand(2) == 0 { &a } else { &b };
            let from = rand(br.len());
            let to = from + 1 + rand(br.len() - from);
            let _ = send(&mut s, &br[from..to], 1 + rand(200), None);
            assert!(*s.chain().chain_work() >= best, "work must never decrease");
            best = *s.chain().chain_work();
        }
        send(&mut s, &a, 1460, None).unwrap();
        send(&mut s, &b, 1460, None).unwrap();
        assert_eq!(s.chain().tip(), hash(&b[25]));
    }
}
