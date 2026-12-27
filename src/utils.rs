use anyhow::{Context, bail};
use log::{Level, debug, log_enabled, trace};
use nusb::hotplug::HotplugEvent;
use nusb::{DeviceInfo, Speed};
use std::fmt::Write;
use std::fs::DirEntry;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

pub fn trace_formatted_hex(message: &str, buffer: &[u8]) {
    if log_enabled!(Level::Trace) {
        trace!("{}", formatted_hex(message, buffer));
    }
}

pub fn formatted_hex(message: &str, buffer: &[u8]) -> String {
    const LIMIT: usize = 0x200;
    const CHUNK_SIZE: usize = 16;
    let mut builder = String::with_capacity(CHUNK_SIZE);
    let _ = writeln!(builder, "{}[0x{:X}]:", message, buffer.len());

    buffer.chunks(CHUNK_SIZE)
          .take(LIMIT / CHUNK_SIZE)
          .enumerate()
          .for_each(|(i, chunk)| {
              let mut hex = String::with_capacity(64);

              for split in chunk.chunk_by(|a, b| (*a == 0) && (*b == 0)) {
                  if split[0] != 0 {
                      let _ = write!(hex, "{:02X} ", split[0]);
                  } else {
                      let _ = write!(hex, "{}", console::style("00 ".repeat(split.len())).dim());
                  }
              }

              let _ = writeln!(builder, "0x{i:07X}0  {} {}", console::pad_str(&hex, 48, console::Alignment::Left, None), formatted_ascii(chunk));
          });

    builder
}

pub fn formatted_ascii(line: &[u8]) -> String {
    let mut ascii = String::new();
    for split in line.chunk_by(|a, b| !a.is_ascii_graphic() && !b.is_ascii_graphic()) {
        if split[0].is_ascii_graphic() {
            ascii.push(split[0] as char);
        } else {
            let _ = write!(ascii, "{}", console::style(".".repeat(split.len())).dim());
        }
    }
    ascii
}

pub fn is_sin_file(entry: std::io::Result<DirEntry>) -> Option<PathBuf> {
    let path = entry.ok()?.path();
    if path.extension()? == "sin" {
        Some(path)
    } else {
        None
    }
}

pub fn is_ta_file(entry: std::io::Result<DirEntry>) -> Option<PathBuf> {
    let path = entry.ok()?.path();
    if path.extension()? == "ta" {
        Some(path)
    } else {
        None
    }
}

pub fn speed_as_data_rate(speed: Speed) -> &'static str {
    match speed {
        Speed::Low => "1.5 Mb/s",
        Speed::Full => "12 Mb/s",
        Speed::High => "480 Mb/s",
        Speed::Super => "5 Gb/s",
        Speed::SuperPlus => "10 Gb/s",
        _ => "unknown"
    }
}

/// https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ufs/ns-ufs-ufs_device_descriptor
/// https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ufs/ns-ufs-ufs_unit_descriptor
pub fn ufs_sector_count(ufs_info: &[u8]) -> anyhow::Result<u64> {
    // debug!("{}", formatted_hex("UFS", ufs_info));
    let device_descriptor_length = ufs_info[0];
    let unit_descriptor = &ufs_info[(device_descriptor_length as usize)..];
    Ok(u64::from_be_bytes(unit_descriptor[0x18..=0x1F].try_into()?))
}

/// https://api.riot-os.org/structsdmmc__ext__csd__t.html
pub fn emmc_sector_count(emmc_info: &[u8]) -> anyhow::Result<u64> {
    // debug!("{}", formatted_hex("EMMC", emmc_info));
    Ok(u32::from_be_bytes(emmc_info[0xd4..0xd8].try_into()?) as u64)
}

pub fn is_connection_aborted(error: &anyhow::Error) -> bool {
    error.chain()
         .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
         .any(|io_error| io_error.kind() == std::io::ErrorKind::ConnectionAborted)
}

pub fn is_not_found(error: &anyhow::Error) -> bool {
    error.chain()
         .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
         .any(|io_error| io_error.kind() == std::io::ErrorKind::NotFound)
}

pub fn wait_for_adb(timeout: Duration) -> anyhow::Result<()> {
    let mut adb = Command::new("adb")
        .arg("wait-for-device")
        .spawn()?;

    let start = Instant::now();
    let deadline = start + timeout;
    loop {
        if let Some(status) = adb.try_wait()? {
            if !status.success() {
                bail!("`adb wait-for-device` exited with error: {status}");
            }
            break;
        }
        if Instant::now() >= deadline {
            let _ = adb.kill();
            bail!("Timed out waiting for USB device ({}s)", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    debug!("Waited {:.1}s for adb device", start.elapsed().as_secs_f32());
    Ok(())
}

pub fn wait_for_fastboot(timeout: Duration) -> anyhow::Result<DeviceInfo> {
    let wait_on_device = async || -> anyhow::Result<DeviceInfo> {
        let watch = nusb::watch_devices()?;
        for event in futures_lite::stream::block_on(watch) {
            match event {
                HotplugEvent::Connected(d) => {
                    debug!("Connected to hotplug {:#?}", d);
                    if d.vendor_id() == 0x0FCE && d.product_id() == 0x0DDE {
                        return Ok(d);
                    };
                },
                _ => ()
            }
        }
        bail!("Failed to find fastboot device!")
    };
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        tokio::time::timeout(timeout, wait_on_device()).await
    })
      .with_context(|| format!("Timed out waiting for fastboot device ({}s)", timeout.as_secs()))
      .flatten()
}

pub fn flag_from_args(args: &mut Vec<String>, flag: &str) -> bool {
    if let Some(i) = args.iter().position(|s| s == flag) {
        args.remove(i);
        true
    } else {
        false
    }
}

pub fn flag_value_from_args(args: &mut Vec<String>, flag: &str) -> anyhow::Result<Option<String>> {
    if let Some(i) = args.iter().position(|s| s == flag) {
        args.remove(i);
        if i >= args.len() {
            bail!("Missing flag value at argument index {}", i + 1);
        };
        Ok(Some(args.remove(i)))
    } else {
        Ok(None)
    }
}