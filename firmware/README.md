# ESP32 firmware

Connects to Wi-Fi, verifies block headers from three nodes, saves the state to flash and then waits
for new blocks. Written for the original ESP32 with 4 MB of flash.

**Flashing replaces the program on the board.**

## Preparing a Mac

Downloads a few GB.

```sh
brew install cmake ninja
cargo install espup ldproxy espflash --locked
espup install
```

## Wi-Fi

```sh
cd firmware
cp src/config.example.rs src/config.rs
```

Fill in the name and password of a 2.4 GHz network. Git ignores the file, but the password is also
stored in the board and in `target/`.

## Running

In every new terminal, load the compiler settings first:

```sh
. $HOME/export-esp.sh
cargo run --release
```

If flashing does not start, hold the BOOT button. Ctrl+C ends the log; the board keeps running.

To verify the whole history (about 80 MB) instead of continuing from the saved state:

```sh
GENESIS=1 cargo run --release
```

Such a build starts from genesis after every restart. A plain `cargo run --release` returns to
normal.

## How it finds nodes

1. Two nodes that worked before. They are saved in flash, so a restart does not need DNS.
2. If there are not enough, nodes that other nodes told it about. It keeps up to 64, at most one
   from each network, and takes at most 8 from a single node.
3. One node from the DNS seeds, because a group of liars could recommend only each other. Private
   addresses from DNS filters are skipped.
4. If nothing else works, a list built into the firmware.

The three nodes it compares are always from different networks.

## Tuning

The log shows the numbers to optimize: time per hash, headers per second, computing time per header,
free RAM and free stack.

| Setting | Where |
|---|---|
| TCP window, CPU frequency | `sdkconfig.defaults` |
| Number of nodes, stack size, how often to save | constants in `src/main.rs` |
| Recent headers kept for reorgs | the `N` parameter of `Syncer` |

If a changed `sdkconfig.defaults` has no effect, run `cargo clean` first.
