use crate::fastboot::{FastbootDevice, Header};
use crate::types::{ByteVec, ProgressBar, Slot};
use crate::utils::*;
use crate::xml::UpdateXml;
use anyhow::{Context, anyhow, ensure};
use cms::cert::x509::der::{Decode, Tag, Tagged};
use cms::content_info::ContentInfo;
use cms::signed_data::SignedData;
use flate2::read::GzDecoder;
use log::{debug, error, info};
use rayon::iter::IndexedParallelIterator;
use rayon::iter::IntoParallelRefIterator;
use rayon::iter::ParallelIterator;
use sha2::{Digest, Sha256};
use std::ffi::CStr;
use std::fs;
use std::fs::File;
use std::io::{Read, Seek};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use tar::{Archive, Entry, EntryType};

pub struct Sin {
    pub prefix: String,
    other: bool,
    cms: Vec<u8>,
    sparse_images: Vec<Vec<u8>>,
}

impl Sin {
    pub fn from_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();

        let mut prefix = None;
        let other = path.to_string_lossy().contains("_other");
        let mut cms = vec!();
        let mut sparse_images = vec!();

        for entry in open_sin_archive(path)?
            .entries()? {
            let mut entry = entry.with_context(|| format!("Failed to read tar entry from {}", path.display()))?;

            if !filter_entry(&entry) {
                continue;
            }

            if prefix.is_none() {
                prefix = Some(Self::entry_prefix(&entry)?);
            }

            let mut buf = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut buf)?;

            match Self::entry_extension(&entry)?.as_str() {
                "cms" => cms = buf,
                _ => sparse_images.push(buf)
            }
        }

        let prefix = prefix.ok_or_else(|| anyhow!("Failed to get prefix from {}", path.display()))?;
        ensure!(!cms.is_empty(), "No cms found in {}", path.display());
        ensure!(!sparse_images.is_empty(), "No sparse images found in {}", path.display());

        Ok(Self { prefix, other, cms, sparse_images })
    }

    /// Only validates the sha256 hash of each sparse chunk, but does not validate the chain of trust
    pub fn validate(&self) -> anyhow::Result<()> {
        debug!("Validating {}", self.prefix);

        let content_info = ContentInfo::from_der(self.cms.deref())?;
        let signed_data = content_info.content.decode_as::<SignedData>()?;
        let any = signed_data.encap_content_info.econtent.context("Missing encapsulated content (sha256 hashes) from cms!")?;

        ensure!(any.tag() == Tag::OctetString);

        let (hashes, _) = any.value().as_chunks::<32>();
        ensure!(hashes.len() == self.sparse_images.len());

        hashes.par_iter()
              .zip(&self.sparse_images)
              .try_for_each(|(hash, image)| {
                  ensure!(*hash == Sha256::digest(image), "Sha256 hash mismatch");
                  Ok(())
              })
    }

    pub fn flash(&self, usb: &mut FastbootDevice, target_slot: Slot) -> anyhow::Result<()> {
        let prefix = self.prefix.as_str();

        info!("Processing {}", prefix);

        // TODO: is this assumption always true?
        let is_partition_image = self.prefix.starts_with("partitionimage_");

        let has_slot = !is_partition_image && {
            match usb.command(format!("getvar:has-slot:{prefix}")) {
                Ok(res) => res.data == b"yes",
                Err(e) => {
                    error!("{e}");
                    false
                }
            }
        };

        let parts = 1 + self.sparse_images.len() as u64;
        let text = match (has_slot, self.other) {
            (false, _) => prefix.to_owned(),
            (true, false) => format!("{prefix} ({target_slot})"),
            (true, true) => format!("{prefix} ({})", target_slot.other()),
        };
        let mut progress = ProgressBar::new(parts, text);

        progress.step(|| {
            self.download_cms(usb).context("Failed to flash cms")?;

            // include this in the step since downloading cms is so fast
            if !is_partition_image {
                let erase_cmd = match (has_slot, self.other) {
                    (false, _) => format!("erase:{prefix}"),
                    (true, false) => format!("erase:{prefix}_{target_slot}"),
                    (true, true) => format!("erase:{prefix}_{}", target_slot.other()),
                };
                usb.command_expect_header(erase_cmd, Header::Okay)
                   .context("Failed to erase partition before flashing. Possible that command timed out")?;
            }

            Ok::<(), anyhow::Error>(())
        })?;

        for (i, chunk) in self.sparse_images.iter().enumerate() {
            progress.suspend(|| info!("Downloading sparse chunk {prefix}.{i}"));

            usb.download(chunk).with_context(|| format!("Failed to transfer {prefix}, chunk {i} of {parts}"))?;

            if is_partition_image {
                let cmd = prefix.replace("partitionimage_", "Repartition:");
                usb.command_expect_header(cmd, Header::Okay).with_context(|| format!("Failed to repartition {prefix}, chunk {i} of {parts}"))?;
            } else {
                let flash_cmd = match (has_slot, self.other) {
                    (false, _) => format!("flash:{prefix}"),
                    (true, false) => format!("flash:{prefix}_{target_slot}"),
                    (true, true) => format!("flash:{prefix}_{}", target_slot.other()),
                };
                usb.command_expect_header(flash_cmd, Header::Okay).with_context(|| format!("Failed to flash {prefix}, chunk {i} of {parts}"))?;
            }

            progress.inc();
        }

        Ok(progress.ok())
    }

    /// Attempts to write cms to device
    fn download_cms(&self, dev: &mut FastbootDevice) -> anyhow::Result<()> {
        info!("Downloading signature {}", self.prefix);

        let hex_len = ByteVec::from_len(self.cms.len() as u32);

        let mut res = dev.command(match dev.is_2021_or_newer {
            true => format!("download:{hex_len}"), // seems to work on older devices anyways
            false => format!("signature:{hex_len}")
        })?;

        match res.header {
            Header::Okay | Header::Data => (),
            Header::Fail if dev.is_2021_or_newer => {
                dev.is_2021_or_newer = false;
                res = dev.command(format!("signature:{hex_len}"))?;
            },
            h => anyhow::bail!("Unexpected command response: {h}: {}", res.data)
        }

        ensure!(hex_len == res.data, "Invalid DATA reply string, Expected {hex_len}, received {}", res.data);

        let _ = dev.write_and_expect_header(&self.cms, Header::Okay).context("Failed to write cms! cms is possibly corrupt.")?;

        if dev.is_2021_or_newer {
            let _ = dev.write_and_expect_header("signature", Header::Okay)?;
        }

        Ok(())
    }


    /// Returns tar entry header name
    fn entry_name<'a>(entry: &'a Entry<Box<dyn Read>>) -> anyhow::Result<&'a str> {
        let header = entry.header().as_ustar().ok_or_else(|| anyhow!("Failed to parse Tar Entry header as ustar"))?;
        // name includes many null characters
        Ok(CStr::from_bytes_until_nul(&header.name)?.to_str()?)
    }

    /// Returns tar entry header name without the extension
    fn entry_prefix(entry: &Entry<Box<dyn Read>>) -> anyhow::Result<String> {
        let path = Path::new(Self::entry_name(&entry)?).with_extension("");
        let str = path.to_str().context("Failed convert path back into string")?;
        Ok(str.to_owned())
    }

    /// Returns tar entry header name with only the extension
    fn entry_extension(entry: &Entry<Box<dyn Read>>) -> anyhow::Result<String> {
        let path = Path::new(Self::entry_name(&entry)?);
        let str = path.extension().ok_or_else(|| anyhow!("Failed to find tar entry header name extension"))?
            .to_str().context("Failed convert path back into string")?;
        Ok(str.to_owned())
    }

    #[cfg(test)]
    pub fn chunks(&self) -> impl Iterator<Item = &[u8]> {
        self.sparse_images.iter().map(Vec::as_slice)
    }

    #[cfg(test)]
    pub fn size(&self) -> usize {
        self.cms.len() + self.sparse_images.iter().map(|c| c.len()).sum::<usize>()
    }
}

pub fn load_dir(dir: impl AsRef<Path>, update_xml: &mut UpdateXml) -> anyhow::Result<Vec<Sin>> {
    let dir = fs::read_dir(&dir).with_context(|| format!("{}", dir.as_ref().display()))?;
    let sins = from_paths(dir.filter_map(is_sin_file), update_xml)?;
    info!("Found {} .sin files", sins.len());
    Ok(sins)
}

pub fn from_paths(paths: impl IntoIterator<Item = PathBuf>, update_xml: &mut UpdateXml) -> anyhow::Result<Vec<Sin>> {
    let mut sins = vec!();

    for path in paths {
        let osstr = path.file_name().context("Invalid file name")?;
        let str = osstr.to_str().context("Invalid unicode in OsStr")?;

        if update_xml.no_erase(str) {
            info!("Skipping {}", path.display());
        } else {
            sins.push(Sin::from_path(path)?)
        }
    }

    Ok(sins)
}

fn open_sin_archive(sin_path: &Path) -> anyhow::Result<Archive<Box<dyn Read>>> {
    let mut sin_file = File::open(sin_path)?;

    let mut magic_numbers = [0u8; 2];

    sin_file.read_exact(magic_numbers.as_mut_slice())?;
    sin_file.rewind()?;

    let reader: Box<dyn Read> = match magic_numbers {
        [0x1F, 0x8B] => Box::new(GzDecoder::new(sin_file)),
        _ => Box::new(sin_file)
    };

    Ok(Archive::new(reader))
}

fn filter_entry(entry: &Entry<Box<dyn Read>>) -> bool {
    if entry.size() == 0 {
        return false;
    }
    match entry.header().entry_type() {
        EntryType::Regular | EntryType::Continuous => true,
        et => {
            debug!("Ignoring {:?}", et);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::sin;
    use crate::tests::test_consts::*;
    use crate::tests::*;
    use crate::xml::UpdateXml;
    use anyhow::Context;

    fn sin_test(fw_path: &str) {
        test_utils::init_logger();

        let mut update_xml = UpdateXml::from_dir(fw_path)
            .with_context(|| fw_path.to_owned())
            .unwrap();

        // let now = std::time::Instant::now();
        let sin = sin::load_dir(fw_path, &mut update_xml)
            .with_context(|| fw_path.to_owned())
            .unwrap();
        // let elapsed = now.elapsed();
        // println!("Parsing took: {:2.3?}s", elapsed.as_secs_f32());

        // let now = std::time::Instant::now();
        // let _: Vec<_> = sin.into_par_iter().map(Sin::validate).collect();
        // let elapsed = now.elapsed();
        // println!("Validation took: {:2.3?}s", elapsed.as_secs_f32());
    }

    #[macro_export]
    macro_rules! add_sin_test {
        ( $name:ident, $path:path ) => {
            #[test]
            fn $name() {
               sin_test($path);
            }
        };
    }

    add_sin_test!(_1viii, FIRMWARE_1_VIII);
    add_sin_test!(_10viii, FIRMWARE_10_VIII);
    add_sin_test!(_1vii, FIRMWARE_1_VII);
    add_sin_test!(_10vii, FIRMWARE_10_VII);
    add_sin_test!(_1vi, FIRMWARE_1_VI);
    add_sin_test!(_10vi, FIRMWARE_10_VI);
    add_sin_test!(_1v, FIRMWARE_1_V);
    add_sin_test!(_5v, FIRMWARE_5_V);
    add_sin_test!(_10v, FIRMWARE_10_V);
    add_sin_test!(pro, FIRMWARE_PRO);
    add_sin_test!(_1, FIRMWARE_1);
    add_sin_test!(_5, FIRMWARE_5);
    add_sin_test!(_8_lite, FIRMWARE_8_LITE);
    add_sin_test!(_10, FIRMWARE_10);
    add_sin_test!(ace, FIRMWARE_ACE);
    add_sin_test!(xz2_compact, FIRMWARE_XZ2_COMPACT);
}