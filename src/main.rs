use std::cmp::Ordering;
use crate::fastboot::FastbootDevice;
use crate::firmware::Firmware;
use crate::types::{CliStyle, FirmwareVersion, Slot};
use crate::utils::{emmc_sector_count, speed_as_data_rate, style_header, ufs_sector_count, wait_for_adb};
use anyhow::{Context, anyhow, bail, ensure};
use env_logger::Env;
use log::{debug, info, warn};
use nusb::Speed;
use std::fs;
use std::io::{Write, stdout};
use std::time::Duration;

mod fastboot;
mod firmware;
mod magisk;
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

    let no_prompt = utils::flag_from_args(&mut args, "--no-prompt");
    let magisk_apk = magisk::apk_from_args(&mut args);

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

    let mut dev = FastbootDevice::open()?;
    check_usb_speed(&dev);

    /* fastboot variables */
    let _max_download_size = dev.getvar_u32("max-download-size").inspect(|v| println!(" ↳ max-download-size: {}", v.style()))?;
    let product = dev.getvar_string("product").inspect(|s| println!(" ↳ product: {s}"))?;
    let version_baseband = dev.getvar_string("version-baseband").inspect(|s| println!(" ↳ version-baseband: {s}"))?;
    let secure = dev.getvar_bool("secure").inspect(|v| println!(" ↳ secure: {}", v.style()))?;

    if let Ok(battery) = dev.getvar_u32("Battery") {
        let percent = if battery > 50 {
            console::style(format!("{battery}%")).green()
        } else if battery >= 15 {
            console::style(format!("{battery}%")).yellow()
        } else {
            console::style(format!("{battery}%")).red()
        };
        println!(" ↳ battery: {percent}");
        if battery < 15 {
            bail!("Battery level is too low ({battery} < 15). Charge your device before flashing!");
        }
    }

    let root_key_hash = dev.command("Get-root-key-hash")?.to_hexadecimal_string();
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

    ensure!(dev.getvar_u32("slot-count")? == 2, "Slot count is not 2! Potentially unsupported device");
    let current_slot: Slot = dev.getvar_string("current-slot")?.try_into().inspect(|s| println!(" ↳ current-slot: {s:#}"))?;
    let inactive_slot = current_slot.other();

    let _ = dev.getvar_bool("slot-successful:a").inspect(|v| println!(" ↳ slot-successful:a: {}", v.style()))?;
    let _ = dev.getvar_bool("slot-successful:b").inspect(|v| println!(" ↳ slot-successful:b: {}", v.style()))?;
    let _ = dev.getvar_bool("slot-unbootable:a").inspect(|v| println!(" ↳ slot-unbootable:a: {}", v.style()))?;
    let _ = dev.getvar_bool("slot-unbootable:b").inspect(|v| println!(" ↳ slot-unbootable:b: {}", v.style()))?;

    let cwd = args[1].as_str();

    // basic checks that these files are for the correct device
    let full_dir = fs::canonicalize(cwd)?;
    let dir_name = full_dir
        .file_name()
        .context("Specified directory is invalid!")?
        .to_string_lossy();
    ensure!(dir_name.contains(&product), "Specified directory is probably not for this device!");

    /* parsing and validation */
    println!("\n{} {}", style_header("Loading firmware from"), console::style(fs::canonicalize(cwd)?.display()).italic());
    let firmware = Firmware::from(cwd, &root_key_hash, partition_size)?;
    let boot_image = magisk::create_temp_image(magisk_apk.as_ref(), firmware.find_boot_image())?;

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
    firmware.flash(&mut dev, inactive_slot)?;

    dev.reboot_system().context("It is safe to restart the device manually")?;

    if let Some(magisk) = magisk_apk && let Some(mut boot_image) = boot_image {
        if secure {
            warn!("Bootloader is locked. Boot image can not be patched with Magisk!");
        } else {
            println!("Patching boot image with {}", magisk.display());
            wait_for_adb(Duration::from_secs(30))?;
            magisk::patch_image_with_apk(&mut boot_image, magisk.as_path())?;
            magisk::flash_image(boot_image, inactive_slot)?;
        }
    };

    Ok(())
}

fn pause() {
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

fn check_usb_speed(dev: &FastbootDevice) {
    if let Some(speed) = dev.speed() {
        let data_rate = speed_as_data_rate(speed);
        if speed >= Speed::Super {
            println!("Device connected at {}.", console::style(format!("{data_rate} ({speed:?})")).green());
        } else {
            // seems like all phones (that we support) are at least USB 3.0
            warn!("Device connected at {}, which is slower than the device supports. Consider switching to at least a USB 3.0 ({:?}) connection to improve flashing speeds.", console::style(format!("{data_rate} ({speed:?})")).yellow(), Speed::Super);
        }
    } else {
        warn!("Device is connected, however its USB connection speed can not be read!");
    }
}