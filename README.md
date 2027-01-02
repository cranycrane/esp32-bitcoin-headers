# The Bitcoin clock that checks for itself

**Most Bitcoin displays show you what a server tells them. This one talks to the Bitcoin network
directly and verifies the proof of work of every block header it shows, on a chip that costs a few
dollars.**

![Four screens of the display: the latest block, the price, a 24-hour chart and a 7-day chart](docs/images/display.png)

<sub>Rendered by the display code, with sample prices.</sub>

No account. No API key. No company in the middle that can go offline, change its terms, or show you a
chain that does not exist. Plug it in and it finds Bitcoin nodes around the world by itself.

**[Build yours](#build-yours)** · [Try it without hardware](#try-it-without-hardware) ·
[Use the library](docs/library.md)

## Why you will want one on your desk

- **The truth, not a feed.** It compares three nodes from different networks and follows the chain
  with the most work. To fool it, somebody would have to do real mining, not just run a fake server.
- **You will know first.** When a block arrives, the screen blinks, the LED flashes and a buzzer plays
  two notes. It stays quiet at night.
- **Everything at a glance.** Block height, time since the last block, countdown to the halving, the
  next difficulty change, the price in USD and CZK, and charts for a day and a week.
- **On your phone too.** The board serves its own web page with charts and settings. No app, no
  cloud.
- **It gets back to work quickly.** It saves its state, so after a power cut it was back at the newest
  block in 8 seconds in our test.
- **Yours to change.** All the code is here, written in Rust, and free for any noncommercial use.

<img src="docs/images/web-page.png" alt="Web page of the board with the latest block, its hash, the price and a chart" width="320">

<sub>The web page, with sample data.</sub>

## What makes it different

| | Typical block clock | This project |
|---|---|---|
| Where blocks come from | a website's API | Bitcoin nodes, directly |
| Who checks them | nobody, you trust the website | the chip, header by header |
| If the service shuts down | the clock stops | there is no service to shut down |
| Invented blocks | shown like any other | rejected without valid proof of work |
| Account or API key | sometimes | never |

One honest exception: the price is not in the blockchain, so it comes from Coinbase. If that fails, the
price disappears and the clock goes on.

## Build yours

You need:

- an ESP32 board with 4 MB of flash, the common "ESP32 DevKit"
- optionally an SSD1306 display, 128 x 64 pixels, with four wires
- optionally a small buzzer

With the [tools installed](firmware/README.md#preparing-a-mac):

```sh
git clone https://github.com/cranycrane/esp32-bitcoin-headers
cd esp32-bitcoin-headers/firmware
cp src/config.example.rs src/config.rs    # fill in your Wi-Fi
. $HOME/export-esp.sh
cargo run --release
```

The [firmware guide](firmware/README.md) has the wiring and everything else. Connected a wire wrongly?
The log tells you which one.

## Try it without hardware

One command makes your computer verify the live chain:

```sh
cargo run --release --example sync
```

Add `-- --genesis` to verify the whole history since 2009, about 80 MB of headers.

## Send a transaction without a middleman

Hand a signed transaction straight to the network:

```sh
cargo run --release --example send -- HEX
```

It then watches other nodes until one of them has your transaction, which proves that it is spreading.
Your keys never come near this program: sign wherever you trust, for example on a hardware wallet.

## Small enough to be surprising

An ESP32 has 520 KB of RAM. A single message with headers has 162 KB, and there are almost a million
headers.

- **12 KB** holds the whole verified state, including competing branches of the chain
- **0 allocations** and no `unsafe` code in the verification core
- **926,039** real block headers verified from the very first one, in our tests
- **Tested against Bitcoin Core**, including reorganizations

The core is a separate Rust library that runs on anything from a microcontroller to a server.
**[See how to use it](docs/library.md)**.

## Good to know

- It is a light client, not a full node. It verifies proof of work, not the transactions inside blocks.
- The clock with blocks, the price and the node connections runs on a real board. The charts and the web
  page are new and were tested mostly in an emulator.
- Sending was tested with Bitcoin Core on a test network. Start with a small amount.
- The web page has no password, so everybody in your home network can open it.

## Where it is going

Next is a **wallet that asks no server about your money**: the board finds your payments by itself and
tells nobody which addresses are yours. It already downloads and checks the necessary filters in the
branch [`filters`](https://github.com/cranycrane/esp32-bitcoin-headers/tree/filters). See the
[plan](docs/STATUS.md).

**Like the idea? Star the repository, build one, and [tell us](https://github.com/cranycrane/esp32-bitcoin-headers/issues)
how it went.**

## License

Copyright 2026-2027 Jakub Jeřábek. Licensed under the
[PolyForm Noncommercial License 1.0.0](LICENSE.md).

- You may build, use, change and share it for any noncommercial purpose.
- When you share it, changed or not, keep the license and the line that names the author.
- You may not sell it or use it commercially. For that, ask the
  [author](https://github.com/cranycrane) for a separate license.
