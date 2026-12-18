use crate::fastboot::FastbootDevice;
use crate::firmware::Firmware;
use crate::types::Slot;
use crate::utils::{emmc_sector_count, speed_as_data_rate, ufs_sector_count, wait_for_adb};
use anyhow::{Context, anyhow, bail, ensure};
use log::{debug, info, warn};
use nusb::Speed;
use std::fs;
use std::time::Duration;
use env_logger::Env;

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
    let _max_download_size = dev.getvar_u32("max-download-size")?;
    let product = dev.getvar_string("product").inspect(|s| println!(" ↳ product: {s}"))?;
    let _version_baseband = dev.getvar_bool("version-baseband").inspect(|b| println!(" ↳ version-baseband: {b}"))?;
    let secure = dev.getvar_bool("secure").inspect(|b| println!(" ↳ secure: {b}"))?;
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
    let inactive_slot = TryInto::<Slot>::try_into(dev.getvar_string("current-slot")?)?.other();

    match dev.getvar_u32("Battery") {
        Ok(b) => if b < 15 { bail!("Battery level is too low ({b} < 15). Charge your device before flashing!") },
        Err(e) => warn!("{e}"),
    }

    let cwd = args[1].as_str();

    // basic checks that these files are for the correct device
    if !fs::canonicalize(cwd)?
        .file_name()
        .context("Specified directory is invalid!")?
        .to_string_lossy()
        .contains(product.as_str()) {
        bail!("Specified directory is probably not for this device!");
    }

    /* parsing and validation */
    let firmware = Firmware::from(cwd, &root_key_hash, partition_size)?;

    let boot_image = match (&magisk_apk, firmware.find_boot_image()) {
        (Some(_), Some(img)) => {
            let temp_dir = tempfile::tempdir()?;
            Some((img.write_to_img(temp_dir.path())?, temp_dir))
        },
        (None, _) => None,
        (_, None) => {
            warn!("Missing boot image .sin. Skipping Magisk patching");
            None
        }
    };

    if no_prompt {
        info!("Skipping user prompt");
    } else {
        println!("Ready to flash device, press ENTER to continue ...");
        pause();
    }

    /* flashing */
    firmware.flash(&mut dev, inactive_slot)?;

    // dev.print_firmware_history()?;
    dev.reboot_system().context("It is safe to restart the device manually")?;

    if let Some(magisk) = magisk_apk && let Some((mut boot_image, temp_dir)) = boot_image {
        if secure {
            warn!("Bootloader is locked. Boot image can not be patched with Magisk!");
        } else {
            println!("Patching boot image with {}", magisk.display());
            wait_for_adb(Duration::from_secs(30))?;
            magisk::patch_image_with_apk(&mut boot_image, magisk.as_path(), temp_dir.path())?;
            magisk::flash_image(&boot_image, inactive_slot)?;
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
            println!("Device connected at {data_rate} ({speed:?}).");
        } else {
            // seems like all phones (that we support) are at least USB 3.0
            warn!("Device connected at {data_rate} ({speed:?}), which is slower than the device supports. Consider switching to at least a USB 3.0 ({:?}) connection to improve flashing speeds.", Speed::Super);
        }
    } else {
        warn!("Device is connected, however its USB connection speed can not be read!");
    }
}