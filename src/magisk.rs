use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::fs::{File, OpenOptions, Permissions};
use std::io::{BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use anyhow::Context;
use zip::read::ZipFile;
use zip::ZipArchive;
use crate::utils::trace_formatted_hex;

pub fn patch_img_with_apk(img: Vec<u8>, apk: &Path) -> anyhow::Result<Vec<u8>> {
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
        let s = fs::read_to_string(&util_functions)?;
        let s = s.replace(r#"echo -e "ui_print $1\nui_print" >> /proc/self/fd/$OUTFD"#, r#"echo "$1""#);
        let s = s.replace("getprop", "adb shell getprop");

        let mut f = OpenOptions::new().write(true).truncate(true).open(&util_functions)?;
        f.write_all(s.as_bytes())?;
        f.flush()?;
    }

    // if log_enabled!(Level::Trace) {
    //     trace!("\n{}", fs::read_to_string(&util_functions));
    // }

    let img_path = dir.path().join("boot.img");

    fs::write(&img_path, img)?;

    let output = Command::new("sh")
        .current_dir(dir.path())
        .env("KEEPVERITY", "true")
        .env("KEEPFORCEENCRYPT", "true")
        .arg(&boot_patch)
        .arg(&img_path)
        .status()?;

    println!("{:#?}", output);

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