use crate::{
    chain::{Chain, Checkpoint, HeaderError},
    hash::{BlockHash, Sha256d},
    params::Params,
    parser::{HeadersParser, ParseError, MAX_HEADERS},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SyncError {
    Parse(ParseError),
    Header(HeaderError),
    /// Hlavičky uvnitř zprávy na sebe nenavazují.
    Gap,
    /// Neznámý předchůdce, nebo větev hlubší, než kam sahá buffer.
    /// Pokud to hlásí víc uzlů, začni znovu od checkpointu.
    UnknownParent,
}

impl From<ParseError> for SyncError {
    fn from(e: ParseError) -> Self {
        SyncError::Parse(e)
    }
}

impl From<HeaderError> for SyncError {
    fn from(e: HeaderError) -> Self {
        SyncError::Header(e)
    }
}

/// Přepnutí na větev s větší prací.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reorg {
    /// Poslední společný blok obou větví.
    pub fork_height: u32,
    pub old_tip: BlockHash,
}

/// Co přinesla jedna zpráva.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Summary {
    pub received: u16,
    /// Nově ověřené hlavičky, i ty na vedlejší větvi.
    pub added: u16,
    pub reorg: Option<Reorg>,
}

impl Summary {
    /// Zpráva byla plná, uzel má nejspíš další hlavičky.
    pub fn more_available(&self) -> bool {
        self.received == MAX_HEADERS
    }
}

/// Zpracovává zprávy `headers` a drží aktivní řetězec a nejvýš jednu vedlejší větev.
///
/// Každá hlavička se ověří dřív, než změní stav. Když tedy zpráva skončí chybou
/// uprostřed, všechno před chybou platí a stav zůstává v pořádku.
pub struct Syncer<H, const N: usize = 144> {
    chains: [Chain<N>; 2],
    active: usize,
    /// Výška, kde se vedlejší větev odděluje; `None`, když žádná není.
    fork_height: Option<u32>,
    parser: HeadersParser,
    last: Option<BlockHash>,
    summary: Summary,
    hasher: H,
    params: &'static Params,
}

impl<H: Sha256d, const N: usize> Syncer<H, N> {
    pub const fn new(hasher: H, params: &'static Params, start: &Checkpoint) -> Self {
        Syncer {
            chains: [Chain::new(start), Chain::new(start)],
            active: 0,
            fork_height: None,
            parser: HeadersParser::new(),
            last: None,
            summary: Summary { received: 0, added: 0, reorg: None },
            hasher,
            params,
        }
    }

    /// Řetězec s největší prací.
    pub fn chain(&self) -> &Chain<N> {
        &self.chains[self.active]
    }

    /// Nahradí stav uloženým snímkem z flash.
    pub fn restore(&mut self, snapshot: &[u8]) -> Result<(), crate::SnapshotError> {
        self.chains[self.active].load(snapshot, self.params)?;
        self.fork_height = None;
        self.begin();
        Ok(())
    }

    /// Volej na začátku každé zprávy `headers`, i po chybě nebo změně uzlu.
    pub fn begin(&mut self) {
        self.parser = HeadersParser::new();
        self.last = None;
        self.summary = Summary::default();
    }

    /// Další kousek obsahu zprávy, libovolně velký.
    pub fn feed(&mut self, data: &[u8], now: Option<u32>) -> Result<(), SyncError> {
        let Syncer { chains, active, fork_height, parser, last, summary, hasher, params } = self;
        parser.feed(data, |header| {
            let hash = hasher.sha256d(header.0);
            let prev = header.prev();
            if last.is_some_and(|l| l != prev) {
                return Err(SyncError::Gap);
            }
            let side = 1 - *active;

            let onto = if chains[*active].tip() == prev {
                Some(*active)
            } else if fork_height.is_some() && chains[side].tip() == prev {
                Some(side)
            } else if chains[*active].depth_of(&BlockHash(hash)).is_some()
                || (fork_height.is_some() && chains[side].depth_of(&BlockHash(hash)).is_some())
            {
                None // tuhle už máme ověřenou
            } else {
                let [first, second] = &mut *chains;
                let (main, branch) = if *active == 0 { (first, second) } else { (second, first) };
                if let Some(depth) = main.depth_of(&prev).filter(|&d| main.can_rewind(d)) {
                    // Nová větev z aktivního řetězce nahradí tu dosavadní.
                    branch.copy_from(main);
                    branch.rewind(depth);
                    *fork_height = Some(branch.height());
                } else if let Some(depth) = fork_height
                    .and_then(|_| branch.depth_of(&prev))
                    .filter(|&d| branch.can_rewind(d))
                {
                    branch.rewind(depth);
                } else {
                    return Err(SyncError::UnknownParent);
                }
                Some(side)
            };

            if let Some(i) = onto {
                chains[i].append(header, &hash, now, params)?;
                summary.added += 1;
                if i == side && chains[side].chain_work > chains[*active].chain_work {
                    if summary.reorg.is_none() {
                        summary.reorg = fork_height.map(|fork_height| Reorg {
                            fork_height,
                            old_tip: chains[*active].tip(),
                        });
                    }
                    *active = side;
                }
            }
            *last = Some(BlockHash(hash));
            summary.received += 1;
            Ok(())
        })
    }

    /// Konec zprávy.
    pub fn finish(&mut self) -> Result<Summary, SyncError> {
        self.parser.finish()?;
        Ok(self.summary)
    }
}
