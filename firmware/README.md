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

## Web page

Open `http://` and the address of the board from a phone or a computer in the same network. The
address is in the log, and on the display for 2 minutes after the start. Many routers also know the
board as `http://esp32-headers`.

The page shows the block, the price with charts, connected nodes, free memory and the Wi-Fi signal. It
also changes settings without flashing:

- sound, LED, quiet hours and brightness of the display
- the Wi-Fi network. If the new one does not work, the board returns to the previous one. The chosen
  network has priority over `config.rs`, also after flashing. `espflash erase-flash` forgets it,
  along with everything else.

There is no password, so anybody in your network can use the page. A foreign web page open in your
browser cannot. Do not make the page reachable from the internet. The connection is plain HTTP, so a
new Wi-Fi password is protected only by the encryption of your current Wi-Fi.

## Display (optional)

An SSD1306 OLED module with 128 x 64 pixels and I2C turns the client into a block clock: block
height, age of the last block, blocks until the halving, and the next difficulty change with its
estimate. All of it comes from verified headers. The Bitcoin logo greets you for 3 seconds after the
start.

Disconnect the board from USB first.

| Display | ESP32 |
|---|---|
| VCC | 3V3 |
| GND | GND |
| SCL | GPIO 22 |
| SDA | GPIO 21 |

The order of the pins differs between modules, so follow the labels. The address (0x3C or 0x3D) is
detected, and swapped SDA and SCL work too. Without a display, the client works the same, and the
log says which wire has no contact.

## Price and new block alert (optional)

The display takes turns between the block, the price in USD and CZK, and charts of the last 24 hours
and 7 days. A chart shows the change in percent, the lowest and highest price, and a dotted line at
the price from the beginning. The prices come from Coinbase, the current one every minute and the
charts every 15 minutes. They are the only things on the display that the client cannot verify. An
outdated price disappears after 10 minutes, and outdated charts after an hour.

When a block arrives, the display blinks, the LED on GPIO 2 (on the board itself on many models)
blinks too, and a buzzer plays two notes:

| Buzzer | ESP32 |
|---|---|
| S or + | GPIO 25, for a bare piezo through a 100 ohm resistor |
| - or GND | GND |
| VCC or the middle pin, if it has one | 3V3 |

A passive buzzer plays the notes; an active one only beeps. The LED and the sound are off from 22:00
to 8:00 Central European Time, which can be changed on the web page. Both play once after every start
as a test.

## How it finds nodes

1. Two nodes that worked before. They are saved in flash, so a restart does not need DNS.
2. If there are not enough, nodes that other nodes told it about. It keeps up to 64, at most one
   from each network, and takes at most 8 from a single node.
3. One node from the DNS seeds, because a group of liars could recommend only each other. Private
   addresses from DNS filters are skipped.
4. If nothing else works, a list built into the firmware.

The three nodes it compares are always from different networks.

## How it notices new blocks

It listens to all three nodes at once, and the first one to announce a block wins, usually within
seconds. The log shows how many nodes have announced it. A node that closes the connection or is
silent for 3 minutes is replaced. After 30 minutes without a block, one node is exchanged for another,
in case the current ones are hiding something.

## Measuring filters

```sh
FILTERS=1 cargo run --release
```

Instead of the normal program, this measures

1. the Wi-Fi alone: when the log asks for it, run the printed command on a computer in the same network
2. how fast three near nodes send 150 compact block filters (about 3 MB) each, and how long it takes to
   check them for 1,000 made-up addresses
3. the same from all three nodes at once

During each download, it pings the router, which shows if Wi-Fi is overloaded. It is a
preparation for a [wallet without servers](../docs/STATUS.md). Lines with `RESULT` in the log are the
outcome. A plain `cargo run --release` returns to normal.

## Tuning

The log shows the numbers to optimize: time per hash, headers per second, computing time per header,
free RAM and free stack.

| Setting | Where |
|---|---|
| TCP window, CPU frequency | `sdkconfig.defaults` |
| Number of nodes, stack size, how often to save | constants in `src/main.rs` |
| Recent headers kept for reorgs | the `N` parameter of `Syncer` |

If a changed `sdkconfig.defaults` has no effect, run `cargo clean` first.
