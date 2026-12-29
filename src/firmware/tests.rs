#[cfg(test)]
mod tests {
    use crate::firmware::Firmware;
    use crate::firmware::sin::Sin;
    use crate::tests::test_consts::*;
    use crate::tests::test_utils::*;
    use crate::types::Slot;
    use anyhow::Context;
    use paste::paste;
    use std::path::Path;

    fn firmware_parsing_and_validation(fw_dir: &str) {
        init_logger();
        Firmware::from_no_device_info(fw_dir).with_context(|| format!("Failed to load {fw_dir}")).unwrap();
    }

    #[macro_export]
    macro_rules! add_firmware_test {
        ( $name:ident, $path:path ) => {
            paste! {
                #[test]
                fn [<fw $name>]() {
                   firmware_parsing_and_validation($path);
                }
            }
        };
    }

    add_firmware_test!(_1viii, FIRMWARE_1_VIII);
    add_firmware_test!(_10viii, FIRMWARE_10_VIII);
    add_firmware_test!(_1vii, FIRMWARE_1_VII);
    add_firmware_test!(_10vii, FIRMWARE_10_VII);
    add_firmware_test!(_1vi, FIRMWARE_1_VI);
    add_firmware_test!(_10vi, FIRMWARE_10_VI);
    add_firmware_test!(_1v, FIRMWARE_1_V);
    add_firmware_test!(_5v, FIRMWARE_5_V);
    add_firmware_test!(_10v, FIRMWARE_10_V);
    add_firmware_test!(_pro, FIRMWARE_PRO);
    add_firmware_test!(_1ii, FIRMWARE_1_II);
    add_firmware_test!(_5ii, FIRMWARE_5_II);
    add_firmware_test!(_10ii, FIRMWARE_10_II);
    add_firmware_test!(_1, FIRMWARE_1);
    add_firmware_test!(_5, FIRMWARE_5);
    add_firmware_test!(_8_lite, FIRMWARE_8_LITE);
    add_firmware_test!(_10, FIRMWARE_10);
    add_firmware_test!(_ace, FIRMWARE_ACE);
    add_firmware_test!(_xz2_compact, FIRMWARE_XZ2_COMPACT);

    fn data_rate<T>(buffer: T, len: usize, mut consumer: impl FnMut(&T)) {
        const MI_B: u64 = 1024 * 1024;
        let now = std::time::Instant::now();
        consumer(&buffer);
        let elapsed = now.elapsed().as_secs_f64();
        println!("Bandwidth: {:4.0} Mib/s - Duration: {:2.3}s", 8f64 * len as f64 / elapsed / MI_B as f64, elapsed);
    }

    // #[test]
    fn test_max_data_rate() {
        init_logger();

        let mut dev = get_device().lock().unwrap();

        let max_download_size = dev.getvar_u32("max-download-size").unwrap() as usize;
        let slot: Slot = dev.getvar_string("current-slot").unwrap().try_into().unwrap();

        let vec = vec![0u8; max_download_size];
        let sin = Sin::from_path(Path::new(FIRMWARE_XZ2_COMPACT).join("system_X-FLASH-ALL-B6B5.sin")).unwrap();

        data_rate(&sin, sin.size(), |s| Sin::flash(s, &mut *dev, Some(slot.other())).unwrap());
        data_rate(vec, max_download_size, |b: &Vec<u8>| dev.download(b).unwrap());

        dev.reboot().unwrap();
    }
}
