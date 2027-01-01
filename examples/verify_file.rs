//! Verifies a file of headers (80 bytes each, from genesis) the same way they
//! arrive from the network: in messages of 2000 and chunks of 1460 bytes.
use headers_core::*;
use std::{error::Error, io::Read, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: verify_file FILE.bin")?;
    let mut raw = Vec::new();
    std::fs::File::open(path)?.read_to_end(&mut raw)?;
    // Genesis is the starting point, so begin with block 1.
    let headers = raw.get(HEADER_LEN..).ok_or("empty file")?;

    let mut sync: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_GENESIS);
    println!(
        "Chain {} B, Syncer {} B",
        size_of::<Chain>(),
        size_of_val(&sync)
    );

    let mut msg = Vec::with_capacity(162_003);
    let start = Instant::now();
    for batch in headers.chunks(HEADER_LEN * MAX_HEADERS as usize) {
        msg.clear();
        msg.push(0xfd);
        let n = (batch.len() / HEADER_LEN) as u16;
        if n < 0xfd {
            msg[0] = n as u8;
        } else {
            msg.extend(n.to_le_bytes());
        }
        for h in batch.chunks_exact(HEADER_LEN) {
            msg.extend(h);
            msg.push(0);
        }
        sync.begin();
        for chunk in msg.chunks(1460) {
            sync.feed(chunk, None)
                .map_err(|e| format!("after height {}: {e:?}", sync.chain().height()))?;
        }
        sync.finish().map_err(|e| format!("{e:?}"))?;
        let c = sync.chain();
        if c.height() / 100_000 != (c.height() - n as u32) / 100_000 {
            println!("{:>7}  {}", c.height(), c.tip());
        }
    }
    let t = start.elapsed();
    let c = sync.chain();
    println!(
        "height {}\ntip    {}\nwork   {:x}",
        c.height(),
        c.tip(),
        c.chain_work()
    );
    println!(
        "{:.2?}, {:.0} headers/s",
        t,
        c.height() as f64 / t.as_secs_f64()
    );
    Ok(())
}
