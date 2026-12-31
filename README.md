# headers-core

Ověřuje bitcoinové hlavičky proudově a v konstantní paměti. Je to jádro light klienta pro ESP32:
`no_std`, bez alokací, bez `unsafe`, bez sítě.

```rust
use headers_core::*;

let mut sync: Syncer<SoftSha> = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);

sync.begin();                       // začátek zprávy `headers`
sync.feed(kousek_z_tcp, now)?;      // libovolně velké kousky obsahu
let summary = sync.finish()?;       // konec zprávy
if summary.more_available() { /* pošli další getheaders s chain().locator(..) */ }
```

Na desce dej `Syncer` do `static`. Konstruktor je `const`, takže se stav nekopíruje přes zásobník.

## Co se ověřuje

Návaznost, proof-of-work, obtížnost včetně změny každých 2016 bloků, medián času z 11 bloků,
čas nejvýš 2 hodiny v budoucnosti a minimální verze bloku. Vyhrává větev s největší prací.

## Omezení

- Jen mainnet. Testnet má výjimky z obtížnosti, které tu nejsou.
- Neověřuje transakce ani obsah bloků, jen hlavičky.
- Neověřuje kontrolní součet zprávy a neskládá její 24bajtovou obálku; to patří do síťové vrstvy.
- Vrátí se nejvýš o `N - 11` bloků (výchozí `N = 144`, tedy 133). Hlubší větev hlásí `UnknownParent`.
- Prvních 10 bloků za checkpointem se nekontroluje medián času, protože starší časy nejsou známé.
- Jeden uzel může zatajit nové bloky. Porovnávej špičku z více uzlů.

## Příkazy

```sh
cargo test
cargo build --no-default-features    # bez softwarového SHA, s vlastním `Sha256d`

# celý řetězec (stáhne asi 370 MB)
git clone --depth 1 https://github.com/bitcoincc/headers /tmp/bcc
python3 tools/json_to_bin.py /tmp/bcc/headers/epoch /tmp/all.bin
cargo run --release --example verify_file /tmp/all.bin
```
