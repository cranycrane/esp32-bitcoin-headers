//! Keeps the chain state in NVS, so a restart does not begin from the checkpoint.
use crate::Sync;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use headers_core::Chain;
use log::{info, warn};
use std::error::Error;

const KEY: &str = "chain";
const SIZE: usize = Chain::<144>::SNAPSHOT_MAX;

pub struct Store {
    nvs: EspNvs<NvsDefault>,
    buffer: Box<[u8]>,
    saved_height: u32,
}

impl Store {
    pub fn open(partition: EspDefaultNvsPartition) -> Result<Store, Box<dyn Error>> {
        Ok(Store {
            nvs: EspNvs::new(partition, "headers", true)?,
            buffer: vec![0; SIZE].into(),
            saved_height: 0,
        })
    }

    /// Loads the saved state. A missing or damaged one leaves `sync` as it is.
    pub fn load(&mut self, sync: &mut Sync) -> Result<(), Box<dyn Error>> {
        let Some(data) = self.nvs.get_blob(KEY, &mut self.buffer)? else {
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
        self.nvs.set_blob(KEY, &self.buffer[..n])?;
        self.saved_height = chain.height();
        info!("Saved state at height {} ({n} bytes)", self.saved_height);
        Ok(())
    }
}
