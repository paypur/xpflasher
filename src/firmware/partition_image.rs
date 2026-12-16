use std::fs;
use std::path::{Path, PathBuf};
use crate::fastboot::FastbootDevice;
use crate::types::Slot;
use anyhow::Context;
use log::info;

pub struct PartitionImage {
    pub prefix: String,
    pub path: PathBuf
}

impl PartitionImage {
    pub fn from_path(prefix: String, path: PathBuf) -> Self {
        Self { prefix, path: path.to_path_buf() }
    }

    pub fn flash(&self, dev: &mut FastbootDevice, target_slot: Slot) -> anyhow::Result<()> {
        let prefix = self.prefix.as_str();

        let vec = fs::read(&self.path)?;

        info!("Flashing Boot Image {}", prefix);
        dev.download(vec).with_context(|| format!("Failed to transfer {prefix}"))?;
        dev.command(format!("erase:{prefix}_{target_slot}"))?;
        dev.command(format!("flash:{prefix}_{target_slot}"))?;

        Ok(())
    }
}