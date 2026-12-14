use crate::fastboot::FastbootDevice;
use crate::boot_image::BootImage;
use crate::types::Slot;
use crate::utils::{wait_for_adb, wait_for_fastboot};
use anyhow::{Context, bail, ensure};
use log::trace;
use regex_lite::Regex;
use std::fs;
use std::fs::{File, OpenOptions, Permissions};
use std::io::{BufReader, Read, Seek};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;
use zip::ZipArchive;
use zip::read::ZipFile;

const MAGIC: &[u8; 8] = b"ANDROID!";

pub fn patch_image_with_apk(img: &mut BootImage, apk: &Path) -> anyhow::Result<()> {
    ensure!(img.img.starts_with(MAGIC), "Boot image doesn't start with magic prefix!");

    let temp_dir = prepare_script(apk)?;

    let img_path = temp_dir.path().join("boot.img");
    fs::write(&img_path, &img.img)?;

    wait_for_adb(Duration::from_secs(30))?;
    let legacy_sar = adb_check_legacy_sar()?;

    let output = Command::new("sh")
        .current_dir(temp_dir.path())
        .env("BOOTMODE", "true")
        .env("LEGACYSAR", legacy_sar.to_string())
        .arg(temp_dir.path().join("boot_patch.sh"))
        .arg(&img_path)
        .status()?;
    trace!("{:#}", output);

    img.img = fs::read(temp_dir.path().join("new-boot.img"))?;

    Ok(())
}

pub fn flash_image(img: &BootImage, target_slot: Slot) -> anyhow::Result<()> {
    let output = Command::new("adb").arg("reboot").arg("fastboot").output()?;
    if !output.status.success() {
        bail!("Failed to reboot device to fastboot!");
    }

    let info = wait_for_fastboot(Duration::from_secs(30))?;
    let mut dev = FastbootDevice::open_from_info(info)?;

    img.flash(&mut dev, target_slot)?;
    dev.reboot_system()
}

fn prepare_script(apk: &Path) -> anyhow::Result<TempDir> {
    let dir = tempfile::tempdir()?;

    let magisk_file = File::open(apk).with_context(|| format!("Failed to open {}", apk.display()))?;
    let mut zip = ZipArchive::new(BufReader::new(magisk_file))?;

    let boot_patch = write_to_tmp(zip.by_name("assets/boot_patch.sh")?, dir.path(), "boot_patch.sh")?;
    let util_functions = write_to_tmp(zip.by_name("assets/util_functions.sh")?, dir.path(), "util_functions.sh")?;
    let magisk_boot = write_to_tmp(zip.by_name("lib/x86_64/libmagiskboot.so")?, dir.path(), "magiskboot")?;
    let _init_ld = write_to_tmp(zip.by_name("lib/arm64-v8a/libinit-ld.so")?, dir.path(), "init-ld")?;
    let _magisk = write_to_tmp(zip.by_name("lib/arm64-v8a/libmagisk.so")?, dir.path(), "magisk")?;
    let _magisk_init = write_to_tmp(zip.by_name("lib/arm64-v8a/libmagiskinit.so")?, dir.path(), "magiskinit")?;

    fs::set_permissions(&boot_patch, Permissions::from_mode(0o700))?;
    fs::set_permissions(&util_functions, Permissions::from_mode(0o700))?;
    fs::set_permissions(&magisk_boot, Permissions::from_mode(0o700))?;

    let f = fs::read_to_string(&boot_patch)?
        .replacen("# Flags", "# Flags\nget_flags", 1)
        .replace(r#"$BOOTMODE && [ -z "$PREINITDEVICE" ] && PREINITDEVICE=$(./magisk --preinit-device)"#, "");

    fs::write(&boot_patch, f)?;

    let f = fs::read_to_string(&util_functions)?
        .replace("getprop", "adb shell getprop");

    // if grep ' / ' /proc/mounts | grep -qv 'rootfs' || grep -q ' /system_root ' /proc/mounts; then
    let get_flags = Regex::new(r"if (grep .*);")?;
    let f = get_flags.replace_all(&f, r#"if adb shell "$1";"#).to_string();

    // $(find /dev/block \( -type b -o -type c -o -type l \) -iname vbmeta_a | head -n 1)
    let find_block = Regex::new(r"\$\((find .*)\)")?;
    let f = find_block.replace_all(&f, r#"$(adb shell "$1")"#).to_string();

    fs::write(&util_functions, f)?;

    // if log_enabled!(Level::Trace) {
    //     trace!("\n{}", fs::read_to_string(&boot_patch)?);
    //     trace!("\n{}", fs::read_to_string(&util_functions)?);
    // }

    Ok(dir)
}

fn write_to_tmp(mut zip: ZipFile<impl Read + Seek>, dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let path = dir.join(name);
    let mut tmp = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)?;
    std::io::copy(&mut zip, &mut tmp)?;
    Ok(path)
}

/// needs to be run while in android
fn adb_check_legacy_sar() -> anyhow::Result<bool> {
    let legacy_sar = Command::new("adb")
        .args(["shell", "grep ' / ' /proc/mounts | grep -q '/dev/root'"])
        .status()
        .context("Failed to execute `adb shell`")?
        .success();

    Ok(legacy_sar)
}