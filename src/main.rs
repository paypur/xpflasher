use crate::fastboot::FastbootDevice;
use crate::firmware::Firmware;
use crate::types::{FirmwareVersion, Slot};
use crate::utils::{emmc_sector_count, speed_as_data_rate, ufs_sector_count};
use anyhow::{Context, anyhow, bail, ensure};
use env_logger::Env;
use log::{debug, info, warn};
use nusb::Speed;
use std::cmp::Ordering;
use std::fs;
use std::io::{Write, stdout};

mod fastboot;
mod firmware;
mod types;
mod utils;

#[cfg(test)]
mod tests;

fn main() -> anyhow::Result<()> {
    let pkg_name = env!("CARGO_PKG_NAME");

    env_logger::builder()
        .parse_env(Env::default().default_filter_or(format!("{}=warn", pkg_name)))
        .format_timestamp(None)
        // .format(|buf, record| writeln!(buf, "{}", record.args()))
        .init();

    println!("{pkg_name} v{}", env!("CARGO_PKG_VERSION"));

    let mut args: Vec<String> = std::env::args().collect();

    let no_prompt = if let Some(i) = args.iter().position(|s| s == "--no-prompt") {
        args.remove(i);
        true
    } else {
        false
    };

    if args.len() < 2 {
        let e = anyhow!("Missing directory argument");
        return if cfg!(target_os = "windows") {
            use std::backtrace::BacktraceStatus;
            use std::io::Write;

            eprintln!("\nError: {e:#}");

            if e.backtrace().status() == BacktraceStatus::Captured {
                eprintln!("{}", e.backtrace());
            }

            print!("Press Enter to exit ...");
            let _ = std::io::stdout().flush();
            pause();
            Ok(())
        } else {
            Err(e)
        }
    }

    let cwd = args[1].as_str();

    let mut dev = FastbootDevice::open()?;
    check_usb_speed(&dev);

    /* fastboot variables */
    let _max_download_size = dev.getvar_u32("max-download-size")?;
    let product = dev.getvar_string("product")?;
    println!(" ↳ product: {}", product);

    // basic checks that these files are for the correct device
    if !fs::canonicalize(cwd)?
        .file_name()
        .context("Specified directory is invalid!")?
        .to_string_lossy()
        .contains(product.as_str()) {
        bail!("Specified directory is probably not for this device!");
    }

    let version_baseband = dev.getvar_string("version-baseband")?;
    println!(" ↳ version-baseband: {}", version_baseband);

    let sector_size = dev.getvar_u32("Sector-size")?; // probably 4096

    // TODO: times out if there's an error reading emmc when ufs should work, causing a misleading error message
    let sector_count = dev.command("Get-ufs-info")
                          .and_then(|info| ufs_sector_count(&info))
                          .or_else(|e| {
                              warn!("{e}");
                              dev.command("Get-emmc-info")
                                 .and_then(|info| emmc_sector_count(&info))
                          })?;

    let partition_size = sector_count * sector_size as u64 / 1024;
    debug!("Partition size: {partition_size} KiB");

    let root_key_hash = dev.command("Get-root-key-hash")?.to_hexadecimal_string();

    ensure!(dev.getvar_u32("slot-count")? == 2, "Slot count is not 2! Potentially unsupported device");

    let _current_slot = dev.getvar_string("current-slot").inspect(|s| println!(" ↳ current-slot: {}", s))?;

    match dev.getvar_u32("Battery") {
        Ok(b) => if b < 15 { bail!("Battery level is too low ({b} < 15). Charge your device before flashing!") },
        Err(e) => warn!("{e}"),
    }

    let cwd = args[1].as_str();

    // basic checks that these files are for the correct device
    let full_dir = fs::canonicalize(cwd)?;
    let dir_name = full_dir
        .file_name()
        .context("Specified directory is invalid!")?
        .to_string_lossy();
    ensure!(dir_name.contains(&product), "Specified directory is probably not for this device!");

    /* parsing and validation */
    let firmware = Firmware::from(cwd, &root_key_hash, partition_size)?;

    // firmware version can also be found in the system or super image,
    // but this way faster searching through several GBs
    let new_fw_version = FirmwareVersion::try_from(dir_name.as_ref())?;
    let old_fw_version = FirmwareVersion::try_from(version_baseband.as_str())?;

    let (old, new) = FirmwareVersion::highlight_difference(&old_fw_version, &new_fw_version);
    println!();
    match new_fw_version.cmp(&old_fw_version) {
        Ordering::Greater => println!("Upgrading firmware {old} -> {new}"),
        Ordering::Equal => println!("Reinstalling firmware {old} -> {new}"),
        Ordering::Less => warn!("Downgrading firmware {old} -> {new}"),
    }

    if no_prompt {
        info!("Skipping user prompt");
    } else {
        print!("Press {} to continue ...", console::style("ENTER").italic());
        stdout().flush()?;
        pause();
    }

    /* flashing */
    // always target slot A because for devices that use dynamic partitions,
    // all slot B logical partitions in the super partition are empty,
    // which makes slot B unbootable :(
    firmware.flash(&mut dev, Slot::A)?;

    // dev.print_firmware_history()?;
    dev.reboot_system().context("It is safe to restart the device manually")
}

fn pause() {
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

fn check_usb_speed(dev: &FastbootDevice) {
    if let Some(speed) = dev.speed() {
        let data_rate = speed_as_data_rate(speed);
        if speed >= Speed::Super {
            println!("Device connected at {data_rate} ({speed:?}).");
        } else {
            // seems like all phones (that we support) are at least USB 3.0
            warn!("Device connected at {data_rate} ({speed:?}), which is slower than the device supports. Consider switching to at least a USB 3.0 ({:?}) connection to improve flashing speeds.", Speed::Super);
        }
    } else {
        warn!("Device is connected, however its USB connection speed can not be read!");
    }
}