use crate::fastboot::FastbootDevice;
use crate::types::Slot;
use anyhow::Context;
use log::info;

pub struct BootImage {
    pub prefix: String,
    pub img: Vec<u8>
}

impl BootImage {
    pub fn new(prefix: String, img: Vec<u8>) -> Self {
        Self { prefix, img }
    }

    pub fn flash(&self, dev: &mut FastbootDevice, target_slot: Slot) -> anyhow::Result<()> {
        let prefix = self.prefix.as_str();

        info!("Flashing Boot Image {}", prefix);
        dev.download(&self.img).with_context(|| format!("Failed to transfer {prefix}"))?;
        dev.command(format!("erase:{prefix}_{target_slot}"))?;
        dev.command(format!("flash:{prefix}_{target_slot}"))?;

        Ok(())
    }
}