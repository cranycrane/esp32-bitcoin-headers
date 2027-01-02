# Status and plan

State on 1 January 2027, tag `before-filters`.

## What works

| Part | Tested on |
|---|---|
| Header verification, forks and reorgs | all mainnet headers up to 926,039; live network; Bitcoin Core regtest |
| Nodes: DNS seeds, learned addresses, fixed list | live network, board |
| Firmware: three nodes, saved state, block clock, price | board |
| Sending transactions (`broadcast`, example `send`) | Bitcoin Core regtest only |
| Price charts, logo, web page with settings | emulator only |
| Changing Wi-Fi on the web page | not tested; the emulator has no Wi-Fi |

Resources on the board: the program takes 1.57 MB of a 3 MB partition, and 960 KB of flash are
unused. Before the web page was added, at least 84 KB of RAM stayed free.

## Next: a wallet without servers

The board will follow the owner's coins by itself. It will use compact block filters (BIP 157 and
158), so no server or node learns the addresses.

1. **Measure on the board:** find nodes that serve filters, download 1,000 filters, and see the real
   speed. Everything below depends on it.
2. Watch one address from now on. When a filter matches, or when nodes disagree about it, download the
   block, check it against the verified header, and announce the payment.
3. Derive addresses from an account key (xpub). The web page then needs a password, because the key
   reveals all payments.
4. Go through the history since the wallet was created.
5. Serve Trezor Suite as an Electrum server on the local network, including sending.

### Estimates

Filters have 22.6 KB on average since block 709,656
([source](https://groups.google.com/g/bitcoindev/c/qqDYHnnoM7k)). The computing time is from the first
measurement on the board, 45 ms per filter with 1,000 addresses.

| History | Data | Computing | Download at 4 Mbit/s |
|---|---|---|---|
| one year | 1.2 GB | 40 min | 40 min |
| all blocks | about 13 GB | 12 h | 7 h |

Measured on the board on 2 January 2027:

| Source | Speed | Ping to the router meanwhile |
|---|---|---|
| computer in the same network | 6.4 Mbit/s | 22 ms |
| one node | 0.24 to 0.55 Mbit/s | about 250 ms |
| three nodes at once | 1.17 Mbit/s | 262 ms |

Three nodes at once would send a year of filters in about 2.5 hours. It is not known why the router
answers so slowly during downloads from the internet. With three nodes, free RAM fell to 13 KB, which
is too little. The pings took a part of it, and keeping all packets after a lost one (see
`sdkconfig.defaults`) may have too. That change did not make downloads on the board faster, so
consider taking it back. Hashing 16 KB takes 6.4 ms in software and 1.8 ms in hardware.

| Limit | Amount | Reason |
|---|---|---|
| Watched addresses | 1,000; about 4,000 if scripts are read from flash | RAM |
| Transactions, only what the balance needs | about 5,000 | flash |
| Transactions stored whole | about 1,500 | flash |

### Risks

- Blocks do not commit to filters, so a single node could hide a payment. Compare several.
- Filters show only confirmed payments.

## Other ideas

- Send a transaction from the web page: paste the signed hex from Trezor Suite
- First setup from a phone through the board's own Wi-Fi network
- Updates over Wi-Fi; needs two program partitions of at most 1.9 MB
- Fee estimates on the display and the web page
- Lottery mining as an exercise in optimization
