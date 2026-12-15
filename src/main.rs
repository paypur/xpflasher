use crate::fastboot::FastbootDevice;
use crate::firmware::Firmware;
use crate::types::Slot;
use crate::utils::{emmc_sector_count, speed_as_data_rate, ufs_sector_count};
use anyhow::{Context, anyhow, bail, ensure};
use log::{debug, info, warn};
use nusb::Speed;
use std::fs;
use std::path::Path;

mod fastboot;
mod firmware;
mod magisk;
mod boot_image;
mod sin;
mod ta;
mod types;
mod utils;
mod xml;

#[cfg(test)]
mod tests;

fn main() -> anyhow::Result<()> {
    env_logger::builder()
        .format_timestamp(None)
        // .format(|buf, record| writeln!(buf, "{}", record.args()))
        .init();

    println!("{} v{}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));

    let mut args: Vec<String> = std::env::args().collect();

    let no_prompt = if let Some(i) = args.iter().position(|s| s == "--no-prompt") {
        args.remove(i);
        true
    } else {
        false
    };

    let magisk_apk: Option<String> = args.iter().position(|s| s == "--magisk")
         .and_then(|i| {
             args.remove(i);
             match i < args.len() {
                 true => Some(args.remove(i)),
                 false => {
                    warn!("Missing Magisk apk at argument index {}", i + 1);
                    None
                 }
             }
         })
        .and_then(|magisk| {
            if !cfg!(target_os = "linux") {
                println!("--magisk flag is only supported on Linux");
                return None;
            }
            Some(magisk)
        });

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

    let other_slot: Slot = TryInto::<Slot>::try_into(dev.getvar_string("current-slot")?)?.other();

    match dev.getvar_u32("Battery") {
        Ok(b) => if b < 15 { bail!("Battery level is too low ({b} < 15). Charge your device before flashing!") },
        Err(e) => warn!("{e}"),
    }

    /* parsing and validation */
    let firmware = Firmware::from(cwd, &root_key_hash, partition_size)?;

    let boot_image = match magisk_apk {
        Some(_) => match firmware.find_boot_image() {
            Some(img) => {
                let temp_dir = tempfile::tempdir()?;
                Some((img.write_to_img(temp_dir.path())?, temp_dir))
            }
            None => {
                warn!("Missing boot image .sin. Skipping Magisk patching");
                None
            }
        }
        None => None,
    };

    if no_prompt {
        info!("Skipping user prompt");
    } else {
        println!("Ready to flash device, press ENTER to continue ...");
        pause();
    }

    /* flashing */
    firmware.flash(&mut dev, other_slot)?;

    // dev.print_firmware_history()?;
    dev.reboot_system().context("It is safe to restart the device manually")?;

    if let Some(magisk) = magisk_apk && let Some((mut boot_image, temp_dir)) = boot_image {
        println!("Patching boot image with {magisk}");
        let magisk = Path::new(&magisk);
        magisk::patch_image_with_apk(&mut boot_image, magisk, temp_dir.path())?;
        magisk::flash_image(&boot_image, other_slot)?;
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
            println!("Device connected at {data_rate} ({speed:?}), which is slower than the device supports. Consider switching to at least a USB 3.0 ({:?}) connection to improve flashing speeds.", Speed::Super);
        }
    } else {
        warn!("Device is connected, however its USB connection speed can not be read!");
    }
}