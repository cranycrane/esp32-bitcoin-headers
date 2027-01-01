# esp32-bitcoin-headers

A Bitcoin light client core that verifies the whole proof-of-work history in about 12 KB of state.

`headers-core` is a Rust crate designed for the ESP32 (520 KB of RAM). Without its `std` feature it
is `no_std` and never allocates. It uses no `unsafe`. It processes headers as a stream: a `headers` message is 162 KB long, but it is never
held in memory.

**Status:** works on the live network, both on a desktop and on an ESP32 with the
[firmware](firmware/README.md) in this repository.

## Try it on the live network

From the built-in checkpoint:

```sh
cargo run --release --example sync
```

The whole history, about 80 MB:

```sh
cargo run --release --example sync -- --genesis
```

Stay connected and print new blocks:

```sh
cargo run --release --example sync -- --watch
```

The program finds nodes through DNS seeds and connects to them directly on port 8333. It uses no
API or other server. `--state FILE` saves the state and continues from it next time.

## Send a transaction

```sh
cargo run --release --example send -- HEX
```

Sends a signed transaction directly to Bitcoin nodes, without any server. Nodes never say that they
rejected a transaction, so the program finds out in two ways:

- It asks the nodes that got the transaction to send it back. Those that still do not have it after
  20 seconds refused it.
- It waits until the transaction appears in nodes that did not get it from us. That proves that it is
  spreading, and usually takes 10 to 30 seconds.

`--check` only prints the transaction ID and the amounts.

In a program, use `broadcast`.

## Compact block filters

`FilterScanner` reads filters by BIP 158 and tells which blocks concern given scripts. Nothing about the
scripts leaves the program. `Connection::scan_filters` downloads the filters from a node (BIP 157). To
measure how fast nodes send them:

```sh
cargo run --release --example filters
```

It is the first step to a [wallet without servers](docs/STATUS.md).

## Use it as a library

With the standard library, which includes ESP-IDF, use `Connection` as the `sync` example does.
Elsewhere, `Syncer` holds the chain and `Peer` speaks the P2P protocol. Neither does any I/O, so they
work with any TCP stack:

```rust
use headers_core::*;

let mut sync: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
let mut peer = Peer::new(&MAINNET, random_u64());
let mut out = [0; Peer::SEND_MAX];

loop {
    loop {
        let n = peer.poll_send(sync.chain(), now, &mut out);
        if n == 0 { break }
        socket.write_all(&out[..n])?;
    }
    let n = socket.read(&mut buffer)?;    // 0 means the peer closed the connection
    let mut data = &buffer[..n];
    while let Some(event) = peer.receive(&mut data, &mut sync, Some(now))? {
        // Event::Headers(summary): new headers, a reorg, or nothing new
    }
}
```

On a board, put the `Syncer` in a `static`. Its constructor is `const`, so the state never passes
through the stack. To use hardware SHA-256, implement the `Sha256d` trait and build with
`--no-default-features --features p2p`.

| Memory | Bytes on a 32-bit target |
|---|---|
| `Syncer`, 144 recent headers (default) | 11,948 |
| `Syncer`, 64 recent headers | 5,548 |
| `Peer` | 216 |

The `Syncer` holds two chains, because a side branch has to be kept until it is clear which one has
more work.

## What is verified

- each header connects to the previous one
- proof of work, and the difficulty including its change every 2016 blocks
- time: above the median of the last 11 blocks, at most 2 hours in the future
- the minimum block version (BIP 34, 65, 66)

The branch with the most work wins.

## Limits

- Headers only. Transactions and block contents are not verified. Before sending, only the structure of
  a transaction is checked, not its signatures, coins or fee.
- The nodes that get a transaction from you see your IP address.
- Mainnet and regtest. Testnet has difficulty exceptions that are not implemented.
- Forks are followed up to `N - 11` blocks deep, 133 by default. A deeper one gives `UnknownParent`.
- The median time is not checked for the first 10 blocks after a checkpoint, because the older times
  are unknown.
- A single peer can hide new blocks. Compare several, as the `sync` example does.
- Only IPv4 nodes on the default port are learned from other peers.
- Connections use the unencrypted v1 transport.

## Tests

```sh
cargo test
```

The tests use real mainnet headers, including the first difficulty change in history, and mine their
own forks on an artificial network. To verify a full copy of the chain offline (about 370 MB to
download):

```sh
git clone --depth 1 https://github.com/bitcoincc/headers /tmp/bcc
python3 tools/json_to_bin.py /tmp/bcc/headers/epoch /tmp/all.bin
cargo run --release --example verify_file /tmp/all.bin
```

## License

MIT or Apache-2.0, at your option.
