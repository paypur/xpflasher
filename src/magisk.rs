use crate::utils::trace_formatted_hex;
use anyhow::{Context, bail, ensure};
use log::trace;
use regex_lite::Regex;
use std::fs;
use std::fs::{File, OpenOptions, Permissions};
use std::io::{BufReader, Read, Seek, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use zip::ZipArchive;
use zip::read::ZipFile;

const MAGIC: &[u8; 8] = b"ANDROID!";

pub fn patch_img_with_apk(img: &[u8], apk: &Path, legacy_sar: bool) -> anyhow::Result<Vec<u8>> {
    ensure!(img.starts_with(MAGIC), "Boot image doesn't start with magic prefix!");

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

    {
        let s = fs::read_to_string(&boot_patch)?;
        let s = s.replacen("# Flags",
                           r"# Flags
get_flags", 1);

        let s = s.replace(r#"$BOOTMODE && [ -z "$PREINITDEVICE" ] && PREINITDEVICE=$(./magisk --preinit-device)"#, "");

        let _ = fs::write(&boot_patch, s)?;
    }

    {
        let s = fs::read_to_string(&util_functions)?;

        let s = s.replace("getprop", "adb shell getprop");

        let get_flags = Regex::new(r"if (grep .*);")?;
        let s = get_flags.replace_all(&s, r#"if adb shell "$1";"#).to_string();

        // $(find /dev/block \( -type b -o -type c -o -type l \) -iname vbmeta_a | head -n 1)
        let find_block = Regex::new(r"\$\((find .*)\)")?;
        let s = find_block.replace_all(&s, r#"$(adb shell "$1")"#).to_string();

        let mut f = OpenOptions::new().write(true).truncate(true).open(&util_functions)?;
        f.write_all(s.as_bytes())?;
        f.flush()?;
    }

    // if log_enabled!(Level::Trace) {
    //     trace!("\n{}", fs::read_to_string(&boot_patch)?);
    //     trace!("\n{}", fs::read_to_string(&util_functions)?);
    // }

    let img_path = dir.path().join("boot.img");

    fs::write(&img_path, img)?;

    let output = Command::new("sh")
        .current_dir(dir.path())
        .env("BOOTMODE", "true")
        .env("LEGACYSAR", legacy_sar.to_string())
        .arg(&boot_patch)
        .arg(&img_path)
        .status()?;

    trace!("{:#}", output);

    let patched_img = fs::read(dir.path().join("new-boot.img"))?;
    trace_formatted_hex("Patched boot image", &patched_img);
    Ok(patched_img)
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

const REBOOT_TIMEOUT: u64 = 30;

pub fn adb_check_legacy_sar() -> anyhow::Result<bool> {
    let mut wait_cmd = Command::new("adb")
        .arg("wait-for-device")
        .spawn()?;

    let deadline = Instant::now() + Duration::from_secs(REBOOT_TIMEOUT);
    loop {
        if let Some(status) = wait_cmd.try_wait()? {
            if !status.success() {
                bail!("`adb wait-for-device` exited with error: {status}");
            }
            break;
        }
        if Instant::now() >= deadline {
            let _ = wait_cmd.kill();
            bail!("Timed out waiting for USB device ({REBOOT_TIMEOUT}s)");
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let legacy_sar = Command::new("adb")
        .args(["shell", "grep ' / ' /proc/mounts | grep -q '/dev/root'"])
        .status()
        .context("Failed to execute `adb shell`")?
        .success();

    Ok(legacy_sar)
}