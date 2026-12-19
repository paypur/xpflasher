use crate::fastboot;
use crate::fastboot::FastbootDevice;
use crate::types::Slot;
use crate::utils::flag_value_from_args;
use anyhow::{Context, bail, ensure};
use log::{Level, debug, info, log_enabled, trace, warn};
use regex_lite::Regex;
use std::fs;
use std::fs::{File, OpenOptions, Permissions};
use std::io::{BufRead, BufReader, Read, Seek};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use tempfile::TempDir;
use zip::ZipArchive;
use zip::read::ZipFile;
use crate::firmware::sin::Sin;

pub struct TempBootImage {
    pub prefix: String,
    pub temp_dir: TempDir,
    pub path: PathBuf
}

impl TempBootImage {
    pub fn new(prefix: String, img: &[u8]) -> anyhow::Result<Self> {
        let temp_dir = TempDir::new()?;
        let path = temp_dir.path().join(&prefix);
        fs::write(&path, img)?;
        Ok(Self { prefix, temp_dir, path })
    }

    fn flash(&self, dev: &mut FastbootDevice, target_slot: Slot) -> anyhow::Result<()> {
        let prefix = self.prefix.as_str();

        let vec = fs::read(&self.path)?;

        info!("Flashing Boot Image {}", prefix);
        dev.download(vec).with_context(|| format!("Failed to transfer {prefix}"))?;
        dev.command(format!("erase:{prefix}_{target_slot}"))?;
        dev.command(format!("flash:{prefix}_{target_slot}"))?;

        Ok(())
    }
}

pub fn create_temp_image(magisk_apk: Option<&PathBuf>, img: Option<&Sin>) -> anyhow::Result<Option<TempBootImage>> {
    if img.is_none() {
        warn!("Missing boot image Sin. Skipping Magisk patching");
    };
    magisk_apk.zip(img)
              .map(|(_, img)| img.write_temp_image())
              .transpose()
}

pub fn patch_image_with_apk(img: &mut TempBootImage, apk: &Path) -> anyhow::Result<()> {
    let temp_dir = img.temp_dir.path();
    let boot_patch = prepare_script(apk, temp_dir)?;

    let mut child = Command::new("sh")
        .current_dir(temp_dir)
        .env("BOOTMODE", "true")
        .env("LEGACYSAR", adb_check_legacy_sar()?.to_string())
        .arg(boot_patch)
        .arg(&img.path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let out = child.stdout.take().expect("Failed to take stdout of child process");
    let err = child.stderr.take().expect("Failed to take stderr of child process");

    let handle = std::thread::spawn(move || {
        for line in BufReader::new(err).lines() {
            trace!("boot_patch.sh: {}", line.expect("Failed stderr of child process"));
        }
    });

    for line in BufReader::new(out).lines() {
        debug!("boot_patch.sh: {}", line?);
    }

    handle.join().unwrap();
    let status = child.wait()?;
    debug!("{:#}", status);

    ensure!(status.success(), "Failed to patch image");

    let patched_img = temp_dir.join("new-boot.img");
    ensure!(patched_img.exists(), "Patched image doesn't exist");
    img.path = patched_img;

    Ok(())
}

pub fn flash_image(img: TempBootImage, target_slot: Slot) -> anyhow::Result<()> {
    let output = Command::new("adb").args(["reboot", "fastboot"]).output()?;
    if !output.status.success() {
        bail!("Failed to reboot device to fastboot!");
    }

    let info = fastboot::wait_for_fastboot_device(Duration::from_secs(30))?;
    let mut dev = FastbootDevice::open_from_info(info)?;

    img.flash(&mut dev, target_slot)?;
    dev.reboot_system()
}

fn prepare_script(apk: &Path, temp_dir: &Path) -> anyhow::Result<PathBuf> {
    let magisk_file = File::open(apk).with_context(|| format!("Failed to open {}", apk.display()))?;
    let mut zip = ZipArchive::new(BufReader::new(magisk_file))?;

    let boot_patch = write_to_tmp(zip.by_name("assets/boot_patch.sh")?, temp_dir, "boot_patch.sh")?;
    let util_functions = write_to_tmp(zip.by_name("assets/util_functions.sh")?, temp_dir, "util_functions.sh")?;
    let magisk_boot = write_to_tmp(zip.by_name("lib/x86_64/libmagiskboot.so")?, temp_dir, "magiskboot")?;
    let _init_ld = write_to_tmp(zip.by_name("lib/arm64-v8a/libinit-ld.so")?, temp_dir, "init-ld")?;
    let _magisk = write_to_tmp(zip.by_name("lib/arm64-v8a/libmagisk.so")?, temp_dir, "magisk")?;
    let _magisk_init = write_to_tmp(zip.by_name("lib/arm64-v8a/libmagiskinit.so")?, temp_dir, "magiskinit")?;

    fs::set_permissions(&boot_patch, Permissions::from_mode(0o700))?;
    fs::set_permissions(&util_functions, Permissions::from_mode(0o700))?;
    fs::set_permissions(&magisk_boot, Permissions::from_mode(0o700))?;

    let f = fs::read_to_string(&boot_patch)?
        .replacen("# Flags", "# Flags\nget_flags", 1)
        .replace(
            r#"PREINITDEVICE=$(./magisk --preinit-device)"#,
            r#"PREINITDEVICE=$(adb push ./magisk /data/local/tmp/magisk >/dev/null && adb shell "chmod 700 /data/local/tmp/magisk && /data/local/tmp/magisk --preinit-device"; adb shell "rm -f /data/local/tmp/magisk")"#,
        );

    fs::write(&boot_patch, f)?;

    let f = fs::read_to_string(&util_functions)?
        .replace("getprop", "adb shell getprop");

    // if grep ' / ' /proc/mounts | grep -qv 'rootfs' || grep -q ' /system_root ' /proc/mounts; then
    let get_flags = Regex::new(r"if (grep .*);")?;
    let mut f = get_flags.replace_all(&f, r#"if adb shell "$1";"#).to_string();

    // doesn't seem to be used
    f = f.replace("/sys/dev/block/*/uevent", "$(adb shell echo '/sys/dev/block/*/uevent')");
    f = f.replace("echo /dev/block/$DEVNAME", r#"adb shell "echo /dev/block/$DEVNAME""#);

    // $(find /dev/block \( -type b -o -type c -o -type l \) -iname vbmeta_a | head -n 1)
    let find_block = Regex::new(r"\$\((find .*)\)")?;
    let f = find_block.replace_all(&f, r#"$(adb shell "$1")"#).to_string();

    fs::write(&util_functions, f)?;

    if log_enabled!(Level::Trace) {
        trace!("\n{}", fs::read_to_string(&boot_patch)?);
        trace!("\n{}", fs::read_to_string(&util_functions)?);
    }

    Ok(boot_patch)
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

pub fn apk_from_args(args: &mut Vec<String>) -> Option<PathBuf> {
    const MAGISK: &str = "--magisk";
    let magisk = flag_value_from_args(args, MAGISK)
        .inspect_err(|e| warn!("{e}"))
        .ok()
        .flatten()
        .map(PathBuf::from);

    if !cfg!(target_os = "linux") {
        warn!("--magisk flag is only supported on Linux");
        return None;
    }

    magisk
}