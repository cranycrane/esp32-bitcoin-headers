use crate::{
    hash::BlockHash,
    header::Header,
    params::{Params, RETARGET_INTERVAL},
    u256::U256,
};

/// Kolik časů vstupuje do mediánu.
pub(crate) const MEDIAN_SPAN: usize = 11;
/// O kolik sekund smí hlavička předběhnout naše hodiny.
const MAX_FUTURE: u64 = 2 * 60 * 60;

/// Důvěryhodný výchozí bod. Výška musí být dělitelná 2016.
#[derive(Clone, Copy, Debug)]
pub struct Checkpoint {
    pub height: u32,
    pub hash: BlockHash,
    pub time: u32,
    pub bits: u32,
    /// Součet práce včetně tohoto bloku.
    pub chain_work: U256,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeaderError {
    /// Hlavička nenavazuje na špičku.
    NotConnected,
    /// Pole `bits` neodpovídá očekávané obtížnosti.
    WrongDifficulty,
    /// Hash je větší než cíl.
    ProofOfWork,
    /// Čas není větší než medián předchozích 11 bloků.
    TimeTooOld,
    /// Čas je víc než 2 hodiny v budoucnosti.
    TimeTooNew,
    /// Zastaralá verze bloku.
    Version,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Recent {
    pub hash: BlockHash,
    pub time: u32,
    pub bits: u32,
}

impl Recent {
    pub const EMPTY: Recent = Recent { hash: BlockHash::ZERO, time: 0, bits: 0 };
}

/// Stav jednoho řetězce a posledních `N` hlaviček v kruhovém bufferu.
#[derive(Clone)]
pub struct Chain<const N: usize = 144> {
    pub(crate) height: u32,
    /// Výška výchozího bodu; pod ni nic neznáme.
    pub(crate) base_height: u32,
    pub(crate) chain_work: U256,
    pub(crate) target: U256,
    pub(crate) work_per_block: U256,
    /// Čas prvního bloku aktuálního a předchozího období.
    pub(crate) epoch_start: [u32; 2],
    /// Index špičky v `ring`.
    pub(crate) head: usize,
    pub(crate) len: usize,
    pub(crate) ring: [Recent; N],
}

impl<const N: usize> Chain<N> {
    /// Medián potřebuje 11 hlaviček a vrácení zvládá jen jednu hranici období.
    const SIZE_OK: () = assert!(N > MEDIAN_SPAN && N <= RETARGET_INTERVAL as usize);

    /// `const`, aby šel stav založit rovnou ve `static` a nekopíroval se přes zásobník.
    pub const fn new(cp: &Checkpoint) -> Self {
        let () = Self::SIZE_OK;
        assert!(cp.height % RETARGET_INTERVAL == 0);
        let target = match U256::from_compact(cp.bits) {
            Some(t) => t,
            None => panic!("neplatné bits v checkpointu"),
        };
        let mut ring = [Recent::EMPTY; N];
        ring[0] = Recent { hash: cp.hash, time: cp.time, bits: cp.bits };
        Chain {
            height: cp.height,
            base_height: cp.height,
            chain_work: cp.chain_work,
            target,
            work_per_block: U256::work_from_target(&target),
            epoch_start: [cp.time, 0],
            head: 0,
            len: 1,
            ring,
        }
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn tip(&self) -> BlockHash {
        self.recent(0).hash
    }

    pub fn tip_time(&self) -> u32 {
        self.recent(0).time
    }

    pub fn chain_work(&self) -> &U256 {
        &self.chain_work
    }

    /// Hlavička `depth` bloků pod špičkou; platí jen pro `depth < len`.
    pub(crate) fn recent(&self, depth: usize) -> &Recent {
        debug_assert!(depth < self.len);
        let i = if depth <= self.head { self.head - depth } else { self.head + N - depth };
        &self.ring[i]
    }

    /// Jak hluboko pod špičkou leží daný hash.
    pub(crate) fn depth_of(&self, hash: &BlockHash) -> Option<usize> {
        (0..self.len).find(|&d| self.recent(d).hash == *hash)
    }

    /// Ověří hlavičku a posune na ni špičku. Při chybě se stav nezmění.
    ///
    /// `hash` je SHA256d hlavičky. `now` je unixový čas; s `None` se kontrola
    /// budoucnosti přeskočí (než deska dostane čas z NTP).
    pub fn append(
        &mut self,
        header: Header<'_>,
        hash: &[u8; 32],
        now: Option<u32>,
        params: &Params,
    ) -> Result<(), HeaderError> {
        let tip = *self.recent(0);
        if header.prev() != tip.hash {
            return Err(HeaderError::NotConnected);
        }
        let height = self.height + 1;
        let new_epoch = height % RETARGET_INTERVAL == 0;

        let bits = if new_epoch { self.next_bits(params) } else { tip.bits };
        if header.bits() != bits {
            return Err(HeaderError::WrongDifficulty);
        }
        let target = if bits == tip.bits {
            self.target
        } else {
            U256::from_compact(bits).ok_or(HeaderError::WrongDifficulty)?
        };
        if U256::from_le_bytes(hash) > target {
            return Err(HeaderError::ProofOfWork);
        }

        let time = header.time();
        if self.median_time().is_some_and(|m| time <= m) {
            return Err(HeaderError::TimeTooOld);
        }
        if now.is_some_and(|n| time as u64 > n as u64 + MAX_FUTURE) {
            return Err(HeaderError::TimeTooNew);
        }
        let min_version = 1 + params.min_version_heights.iter().filter(|&&h| height >= h).count();
        if header.version() < min_version as i32 {
            return Err(HeaderError::Version);
        }

        // Odtud už nic neselže.
        if bits != tip.bits {
            self.target = target;
            self.work_per_block = U256::work_from_target(&target);
        }
        if new_epoch {
            self.epoch_start = [time, self.epoch_start[0]];
        }
        self.height = height;
        self.chain_work = self.chain_work.wrapping_add(&self.work_per_block);
        self.head = if self.head + 1 == N { 0 } else { self.head + 1 };
        self.len = (self.len + 1).min(N);
        self.ring[self.head] = Recent { hash: BlockHash(*hash), time, bits };
        Ok(())
    }

    /// Obtížnost dalšího období. Měří se jen 2015 intervalů místo 2016,
    /// což je stará chyba Bitcoinu, která je součástí pravidel.
    fn next_bits(&self, params: &Params) -> u32 {
        let span = params.target_timespan;
        let actual = (self.tip_time() as i64 - self.epoch_start[0] as i64)
            .clamp(span as i64 / 4, span as i64 * 4) as u32;
        match (self.target.mul_div(actual, span), U256::from_compact(params.pow_limit_bits)) {
            (Some(t), Some(limit)) if t <= limit => t.to_compact(),
            _ => params.pow_limit_bits,
        }
    }

    /// Medián časů posledních 11 bloků. `None` těsně za checkpointem,
    /// kde starší časy neznáme a medián by mohl odmítnout platný blok.
    fn median_time(&self) -> Option<u32> {
        let n = self.len.min(MEDIAN_SPAN);
        if n < MEDIAN_SPAN && self.base_height != 0 {
            return None;
        }
        let mut t = [0u32; MEDIAN_SPAN];
        for (d, dst) in t[..n].iter_mut().enumerate() {
            *dst = self.recent(d).time;
        }
        t[..n].sort_unstable();
        Some(t[n / 2])
    }

    /// Zkopíruje stav na místě, bez dočasné kopie na zásobníku.
    pub(crate) fn copy_from(&mut self, other: &Self) {
        self.height = other.height;
        self.base_height = other.base_height;
        self.chain_work = other.chain_work;
        self.target = other.target;
        self.work_per_block = other.work_per_block;
        self.epoch_start = other.epoch_start;
        self.head = other.head;
        self.len = other.len;
        self.ring.copy_from_slice(&other.ring);
    }

    /// Lze se vrátit o `depth` bloků a dál všechno ověřovat?
    pub(crate) fn can_rewind(&self, depth: usize) -> bool {
        if depth >= self.len {
            return false;
        }
        let oldest = self.height - (self.len as u32 - 1);
        self.len - depth >= MEDIAN_SPAN || oldest == self.base_height
    }

    /// Zahodí posledních `depth` bloků. Volající předem ověří `can_rewind`.
    pub(crate) fn rewind(&mut self, depth: usize) {
        for _ in 0..depth {
            let old_bits = self.recent(0).bits;
            self.chain_work = self.chain_work.wrapping_sub(&self.work_per_block);
            if self.height % RETARGET_INTERVAL == 0 {
                self.epoch_start = [self.epoch_start[1], 0];
            }
            self.height -= 1;
            self.head = if self.head == 0 { N - 1 } else { self.head - 1 };
            self.len -= 1;
            let bits = self.recent(0).bits;
            if bits != old_bits {
                // Tyhle bits už jednou prošly kontrolou, takže jsou platné.
                if let Some(t) = U256::from_compact(bits) {
                    self.target = t;
                    self.work_per_block = U256::work_from_target(&t);
                }
            }
        }
    }

    /// Hashe pro `getheaders`: nejdřív 10 posledních, pak s dvojnásobným krokem.
    /// Vrací počet zapsaných; 18 míst stačí pro každé povolené `N` do 2016.
    pub fn locator(&self, out: &mut [BlockHash]) -> usize {
        let (mut depth, mut step, mut n) = (0, 1, 0);
        while n < out.len() {
            out[n] = self.recent(depth).hash;
            n += 1;
            if depth == self.len - 1 {
                break;
            }
            if n >= 10 {
                step *= 2;
            }
            depth = (depth + step).min(self.len - 1);
        }
        n
    }
}
