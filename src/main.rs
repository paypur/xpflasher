use crate::fastboot::FastbootDevice;
use crate::sin::Sin;
use crate::ta::TrimArea;
use crate::types::{ProgressBar, Slot};
use crate::utils::{emmc_sector_count, is_not_found, speed_as_data_rate, ufs_sector_count};
use crate::xml::{BootConfiguration, UpdateXml};
use anyhow::{Context, anyhow, bail, ensure};
use log::{debug, info, warn};
use nusb::Speed;
use rayon::iter::{IndexedParallelIterator, IntoParallelRefIterator, ParallelIterator};
use std::fs;

mod types;
mod utils;
mod sin;
mod xml;
mod ta;
mod fastboot;

#[cfg(test)]
mod tests;

fn main() -> anyhow::Result<()> {
    env_logger::builder()
        .format_timestamp(None)
        // .format(|buf, record| writeln!(buf, "{}", record.args()))
        .init();

    println!("{} v{}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));

    let args: Vec<String> = std::env::args().collect();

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
    // std::env::set_current_dir(&cwd).context(cwd.to_owned())?;

    let mut dev = FastbootDevice::open()?;
    check_usb_speed(&dev);

    /* fastboot variables */
    let _max_download_size = dev.getvar_u32("max-download-size")?;
    let product = dev.getvar_string("product")?;
    println!("↳ product: {}", product);

    // basic checks that these files are for the correct device
    if !fs::canonicalize(cwd)?
        .file_name()
        .context("Specified directory is invalid!")?
        .to_string_lossy()
        .contains(product.as_str()) {
        bail!("Specified directory is probably not for this device!");
    }

    // let _version = dev.getvar_string("version")?;
    // let _version_bootloader = dev.getvar_string("version-bootloader")?;

    let version_baseband = dev.getvar_string("version-baseband")?;
    println!("↳ version-baseband: {}", version_baseband);

    // let _serial_number = dev.getvar_string("serialno")?;
    // let _is_secure = dev.getvar_string("secure")? == "yes";
    let sector_size = dev.getvar_u32("Sector-size")?; // probably 4096
    // let _loader_version = dev.getvar_string("Loader-version")?;
    // let _phone_id = dev.getvar_string("Phone-id")?;
    // let _device_id = dev.getvar_string("Device-id")?;
    // let _platform_id = dev.getvar_string("Platform-id")?;
    // let _rooting_status = dev.getvar_string("Rooting-status")?;
    // let _default_security = dev.getvar_string("Default-security")? == "ON";
    // let _keystore_counter = dev.getvar_string("Keystore-counter")?;
    // let _security_state = dev.getvar_string("Security-state")?;
    // let _s1_root = dev.getvar_string("S1-root")?;
    // let _sake_root = dev.getvar_string("Sake-root")?;

    // TODO: times out if there's an error reading emmc when ufs should work, causing a misleading error message
    let sector_count = dev.get_data("Get-ufs-info")
        .and_then(|info| ufs_sector_count(&info))
        .or_else(|_| {
            dev.get_data("Get-emmc-info")
                .and_then(|info| emmc_sector_count(&info))
        })?;

    let partition_size = sector_count * sector_size as u64 / 1024;
    debug!("Partition size: {partition_size} KiB");

    let root_key_hash = dev.get_data("Get-root-key-hash")?.to_hexadecimal_string();

    ensure!(dev.getvar_u32("slot-count")? == 2, "Slot count is not 2! Potentially unsupported device");

    let current_slot: Slot = dev.getvar_string("current-slot")?.try_into()?;
    let other_slot = current_slot.other();

    match dev.getvar_u32("Battery") {
        Ok(b) => if b < 15 { bail!("Battery level is too low ({b} < 15). Charge your device before flashing!") },
        Err(e) => warn!("{e}"),
    }

    /* parsing */
    let mut bar = ProgressBar::new(4, "Parsing firmware files");

    let mut update_xml = UpdateXml::from_dir(cwd)?;
    let mut sins = bar.step(|| sin::load_dir(cwd, &mut update_xml))?;
    let tas = bar.step(|| ta::load_dir(cwd, &mut update_xml))?;
    let boot = bar.step(|| BootConfiguration::from_dir(cwd, &mut update_xml, Some(&root_key_hash)))?;
    let partition = match bar.step(|| xml::partition_delivery_from_dir(cwd, Some(partition_size))) {
        Ok(p) => {
            let parts = sin::from_paths(p, &mut update_xml)?;
            info!("Found {} partition sin files", parts.len());
            parts
        },
        Err(e) if is_not_found(&e) => {
            let part: Vec<Sin> = sins.extract_if(.., |s| s.prefix.starts_with("partitionimage_")).collect();
            ensure!(!part.is_empty(), "Failed to find partition/partition.xml and failed to find partition images in firmware directory! Specified directory {cwd} is likely missing files!");
            part
        }
        Err(e) => bail!(e)
    };

    bar.ok();

    /* validation */
    let chained_sins = sins.par_iter()
                           .chain(partition.par_iter())
                           .chain(boot.boot_images.par_iter());

    let mut bar = ProgressBar::new(chained_sins.len() as u64, "Validating firmware files");
    let bar1 = bar.clone();

    chained_sins.try_for_each(|s: &Sin| {
        s.validate()?;
        Ok::<(), anyhow::Error>(bar1.inc())
    })?;

    bar.ok();

    println!("Ready to flash device, press ENTER to continue ...");
    pause();

    /* begin flashing */
    match (|| -> anyhow::Result<()> {
        dev.enter_flash_mode()?;
        // partition just has to be first on 1VI, otherwise cause a bootloop
        flash_partitions(&mut dev, partition, other_slot)?;
        flash_sins(&mut dev, sins, other_slot)?;
        flash_trim_areas(&mut dev, tas)?;
        flash_boot(&mut dev, boot, other_slot)?;
        Ok(())
    })() {
        Ok(_) => {
            dev.exit_flash_mode()?;
            dev.sync()?;

            println!("\n\nFlashing complete");

            dev.set_active_slot(other_slot)?;
            // dev.print_firmware_history()?;
            dev.reboot_system().context("It is safe to restart the device manually")
        },
        Err(e) if is_connection_aborted(&e) => {
            bail!("{}", e.context("Device disconnected! Check the USB connection and try again."))
        },
        Err(e) => {
            dev.exit_flash_mode()?;
            dev.sync()?;
            bail!("{}", e)
        }
    }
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
            println!("Device connected at {data_rate} ({speed:?}), which is slower than the device supports. Consider switching to at least a USB 3.0 ({:?}) connection to improve flashing speeds.", Speed::Super);
        }
    } else {
        warn!("Device is connected, however its USB connection speed can not be read!");
    }
}

fn flash_sins(dev: &mut FastbootDevice, sins: Vec<Sin>, slot: Slot) -> anyhow::Result<()> {
    println!("{}", console::style("Flashing *.sin").bold().italic().magenta());

    // can flash some sin files and still boot
    for sin in sins {
        sin.flash(dev, slot).with_context(|| format!("Failed to flash {}", sin.prefix))?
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

fn flash_boot(dev: &mut FastbootDevice, boot: BootConfiguration, slot: Slot) -> anyhow::Result<()> {
    println!("{}", console::style("Flashing ./boot/").bold().italic().magenta());

    boot.boot_config.flash(dev)?;

    // seems to be just one file
    for sin in &boot.boot_images {
        sin.flash(dev, slot).with_context(|| format!("Failed to flash {}", sin.prefix))?;
    }

    Ok(())
}

fn flash_partitions(dev: &mut FastbootDevice, partition: Vec<Sin>, slot: Slot) -> anyhow::Result<()> {
    println!("{}", console::style("Flashing ./partition/").bold().italic().magenta());

    // failing here causes "your device is corrupted and cannot be trusted" error to appear on boot
    for sin in partition {
        sin.flash(dev, slot).with_context(|| format!("Failed to flash {}", sin.prefix))?;
    }

    Ok(())
}

fn is_connection_aborted(error: &anyhow::Error) -> bool {
    error.chain()
         .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
         .any(|io_error| io_error.kind() == std::io::ErrorKind::ConnectionAborted)
}