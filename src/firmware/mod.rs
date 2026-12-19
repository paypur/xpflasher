pub mod sin;
mod ta;
mod xml;
mod tests;

use crate::fastboot::FastbootDevice;
use crate::types::{ProgressBar, Slot};
use crate::utils::{is_connection_aborted, is_not_found};
use anyhow::{Context, bail, ensure};
use log::info;
use rayon::iter::{IndexedParallelIterator, IntoParallelRefIterator, ParallelIterator};
use sin::Sin;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::Path;
use ta::TrimArea;
use xml::{BootConfiguration, UpdateXml};

pub struct Firmware {
    trim_areas: Vec<TrimArea>,
    boot_config: BootConfiguration,
    sins: Vec<Sin>,
    partitions: Vec<Sin>,
}

impl Firmware {
    /// Parse and validate firmware files contained in `dir`
    pub fn from(dir: impl AsRef<Path>, root_key_hash: &str, partition_size: u64) -> anyhow::Result<Self> {
        UnvalidatedFirmware::from(dir, Some(root_key_hash), Some(partition_size)).and_then(UnvalidatedFirmware::validate)
    }

    #[cfg(test)]
    pub fn from_no_device_info(dir: impl AsRef<Path>) -> anyhow::Result<Self> {
        UnvalidatedFirmware::from(dir, None, None).and_then(UnvalidatedFirmware::validate)
    }

    pub fn flash(self, dev: &mut FastbootDevice, inactive_slot: Slot) -> anyhow::Result<()> {
        println!("Flashing to inactive slot {inactive_slot:#}");
        match self.flash_inner(dev, inactive_slot) {
            Err(e) => {
                if is_connection_aborted(&e) {
                    Err(e.context("Device disconnected! Check the USB connection and try again."))
                } else {
                    // TODO: might skip original err
                    dev.exit_flash_mode()?;
                    dev.sync()?;
                    Err(e)
                }
            }
            Ok(_) => Ok(())
        }
    }

    fn flash_inner(mut self, dev: &mut FastbootDevice, inactive_slot: Slot) -> anyhow::Result<()> {
        dev.enter_flash_mode()?;
        // partition just has to be first on 1VI, otherwise causes a bootloop
        Self::flash_partitions(dev, self.partitions)?;

        let slots = PartitionSlots::from(dev, self.sins.iter().chain(self.boot_config.boot_images.iter()), inactive_slot)?;
        Self::sort_sins(&mut self.sins, inactive_slot, &slots);

        Self::flash_sins(dev, self.sins, &slots)?;
        Self::flash_trim_areas(dev, self.trim_areas)?;
        Self::flash_boot(dev, self.boot_config, &slots)?;
        dev.exit_flash_mode()?;
        dev.sync()?;
        dev.set_active_slot(inactive_slot)?;
        println!("\nFlashing complete!");
        Ok(())
    }

    /// Sorts sins by inactive slot, active slot, then unslotted
    fn sort_sins(sins: &mut [Sin], inactive_slot: Slot, slots: &PartitionSlots) {
        sins.sort_by(|x, y| {
            match (slots.target_slot(x), slots.target_slot(y)) {
                (Some(s_x), Some(s_y)) => {
                    if s_x == inactive_slot {
                        Ordering::Less
                    } else if s_y == inactive_slot {
                        Ordering::Greater
                    } else {
                        Ordering::Equal
                    }
                },
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal
            }
        });
    }

    fn flash_partitions(dev: &mut FastbootDevice, partition: Vec<Sin>) -> anyhow::Result<()> {
        println!("{}", console::style("Flashing ./partition/").bold().italic().magenta());

        // failing here causes "your device is corrupted and cannot be trusted" error to appear on boot
        for sin in partition {
            sin.flash(dev, None).with_context(|| format!("Failed to flash {}", sin.prefix))?;
        }

        Ok(())
    }

    fn flash_sins(dev: &mut FastbootDevice, sins: Vec<Sin>, slots: &PartitionSlots) -> anyhow::Result<()> {
        println!("{}", console::style("Flashing *.sin").bold().italic().magenta());

        // can flash some sin files and still boot
        for sin in sins {
            sin.flash(dev, slots.target_slot(&sin)).with_context(|| format!("Failed to flash {}", sin.prefix))?
        };

        Ok(())
    }

    fn flash_trim_areas(dev: &mut FastbootDevice, tas: Vec<TrimArea>) -> anyhow::Result<()> {
        println!("{}", console::style("Flashing *.ta").bold().italic().magenta());

        // can flash only one ta at a time and still boot
        for ta in tas {
            ta.flash(dev).with_context(|| format!("Failed to flash {}", ta.name))?;
        }

        Ok(())
    }

    fn flash_boot(dev: &mut FastbootDevice, boot: BootConfiguration, slots: &PartitionSlots) -> anyhow::Result<()> {
        println!("{}", console::style("Flashing ./boot/").bold().italic().magenta());

        boot.boot_config.flash(dev)?;

        // seems to be just one file
        for sin in boot.boot_images {
            sin.flash(dev, slots.target_slot(&sin)).with_context(|| format!("Failed to flash {}", sin.prefix))?;
        }

        Ok(())
    }

    pub fn find_boot_image(&self) -> Option<&Sin> {
        sin::find_boot_image(&self.sins)
    }
}

struct UnvalidatedFirmware {
    update_xml: UpdateXml,
    trim_areas: Vec<TrimArea>,
    boot_config: BootConfiguration,
    sins: Vec<Sin>,
    partitions: Vec<Sin>,
}

impl UnvalidatedFirmware {
    /// Parse and validate firmware files contained in `dir`
    fn from(dir: impl AsRef<Path>, root_key_hash: Option<&str>, partition_size: Option<u64>) -> anyhow::Result<UnvalidatedFirmware> {
        let dir = dir.as_ref();
        let mut bar = ProgressBar::new(4, "Parsing firmware files");

        let mut update_xml = UpdateXml::from_dir(dir)?;

        let trim_areas = bar.step(|| ta::load_dir(dir, &mut update_xml))?;
        let boot_config = bar.step(|| BootConfiguration::from_dir(dir, &mut update_xml, root_key_hash))?;
        let mut sins = bar.step(|| sin::load_dir(dir, &mut update_xml))?;
        let partitions = match bar.step(|| xml::partition_delivery_from_dir(dir, partition_size)) {
            Ok(p) => {
                let parts = sin::from_paths(p, &mut update_xml)?;
                info!("Found {} partition sin files", parts.len());
                parts
            },
            Err(e) if is_not_found(&e) => {
                let parts: Vec<Sin> = sins.extract_if(.., |s| s.prefix.starts_with("partitionimage_")).collect();
                ensure!(!parts.is_empty(), "Failed to find partition/partition.xml and failed to find partition images in firmware directory! Specified directory {} is likely missing files!", dir.display());
                info!("Moved {} partition sin files out of sins", parts.len());
                parts
            }
            Err(e) => bail!(e)
        };

        bar.ok();
        Ok(Self { update_xml, trim_areas, boot_config, sins, partitions })
    }

    fn validate(self) -> anyhow::Result<Firmware> {
        /* NOERASE / FACTORY_ONLY */
        self.update_xml.check_no_unused_entries()?;

        /* sins */
        let all_sins = self.all_sins_par_iter();
        let mut bar = ProgressBar::new(all_sins.len() as u64, "Validating firmware files");

        // TODO: I should probably make the inner struct unvalidated as well
        all_sins.try_for_each(|s: &Sin| {
            s.validate()?;
            bar.inc();
            Ok::<(), anyhow::Error>(())
        })?;

        bar.ok();

        Ok(Firmware { trim_areas: self.trim_areas, boot_config: self.boot_config, sins: self.sins, partitions: self.partitions })
    }

    fn all_sins_par_iter(&self) -> impl IndexedParallelIterator<Item = &Sin> {
        self.sins.par_iter()
            .chain(self.partitions.par_iter())
            .chain(self.boot_config.boot_images.par_iter())
    }
}

struct PartitionSlots {
    set: HashSet<String>,
    inactive_slot: Slot
}

impl PartitionSlots {
    fn from<'a>(dev: &mut FastbootDevice, sins: impl Iterator<Item = &'a Sin>, inactive_slot: Slot) -> anyhow::Result<Self> {
        let mut set = HashSet::new();
        for sin in sins {
            if dev.command(format!("getvar:has-slot:{}", sin.prefix))? == b"yes" {
                set.insert(sin.prefix.clone());
            }
        }
        Ok(Self { set, inactive_slot })
    }

    fn target_slot(&self, sin: &Sin) -> Option<Slot> {
        self.set.contains(&sin.prefix).then(|| {
            if sin.other {
                self.inactive_slot.other()
            } else {
                self.inactive_slot
            }
        })
    }
}