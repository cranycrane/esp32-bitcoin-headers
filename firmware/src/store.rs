//! Keeps the chain state and known nodes in NVS, so a restart does not begin
//! from the checkpoint and does not need DNS.
use crate::{nodes::Nodes, Sync};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use headers_core::Chain;
use log::{info, warn};
use std::error::Error;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

const CHAIN: &str = "chain";
const GOOD: &str = "good";
const BOOK: &str = "book";
/// Flash wears out, and losing a few addresses does not matter.
const SAVE_NODES_EVERY: Duration = Duration::from_secs(60 * 60);
const SIZE: usize = Chain::<144>::SNAPSHOT_MAX;

pub struct Store {
    nvs: EspNvs<NvsDefault>,
    buffer: Box<[u8]>,
    saved_height: u32,
    saved_nodes: Option<Instant>,
}

impl Store {
    pub fn open(partition: EspDefaultNvsPartition) -> Result<Store, Box<dyn Error>> {
        Ok(Store {
            nvs: EspNvs::new(partition, "headers", true)?,
            buffer: vec![0; SIZE].into(),
            saved_height: 0,
            saved_nodes: None,
        })
    }

    /// Loads the saved state. A missing or damaged one leaves `sync` as it is.
    pub fn load(&mut self, sync: &mut Sync) -> Result<(), Box<dyn Error>> {
        let Some(data) = self.nvs.get_blob(CHAIN, &mut self.buffer)? else {
            return Ok(());
        };
        match sync.restore(data) {
            Ok(()) => {
                self.saved_height = sync.chain().height();
                info!("Loaded state at height {}", self.saved_height);
            }
            Err(e) => warn!("Saved state is not usable: {e:?}"),
        }
        Ok(())
    }

    /// Saves the state if it has changed. NVS replaces the old value only after
    /// the new one is complete, so a power cut cannot lose both.
    pub fn save(&mut self, sync: &Sync) -> Result<(), Box<dyn Error>> {
        let chain = sync.chain();
        if chain.height() == self.saved_height {
            return Ok(());
        }
        let n = chain.save(&mut self.buffer).map_err(|e| format!("{e:?}"))?;
        self.nvs.set_blob(CHAIN, &self.buffer[..n])?;
        self.saved_height = chain.height();
        info!("Saved state at height {} ({n} bytes)", self.saved_height);
        Ok(())
    }

    pub fn load_nodes(&mut self, nodes: &mut Nodes) -> Result<(), Box<dyn Error>> {
        if let Some(data) = self.nvs.get_blob(GOOD, &mut self.buffer)? {
            nodes.good.extend(addresses(data));
        }
        if let Some(data) = self.nvs.get_blob(BOOK, &mut self.buffer)? {
            for address in addresses(data) {
                nodes.book.insert(address, 0);
            }
        }
        info!(
            "Loaded {} nodes that worked and {} others",
            nodes.good.len(),
            nodes.book.as_slice().len()
        );
        Ok(())
    }

    /// Saves known nodes, at most once an hour.
    pub fn save_nodes(&mut self, nodes: &Nodes) -> Result<(), Box<dyn Error>> {
        if self
            .saved_nodes
            .is_some_and(|t| t.elapsed() < SAVE_NODES_EVERY)
        {
            return Ok(());
        }
        for (key, list) in [(GOOD, nodes.good.as_slice()), (BOOK, nodes.book.as_slice())] {
            let data: Vec<u8> = list.iter().flat_map(|a| a.octets()).collect();
            self.nvs.set_blob(key, &data)?;
        }
        self.saved_nodes = Some(Instant::now());
        Ok(())
    }
}

fn addresses(data: &[u8]) -> impl Iterator<Item = Ipv4Addr> + '_ {
    data.chunks_exact(4)
        .map(|a| Ipv4Addr::new(a[0], a[1], a[2], a[3]))
}
