#[cfg(test)]
pub mod test_consts {
    pub const FIRMWARE_1_VIII: &str = "tests/data/firmware/XQ-GE44_Customized_JP_73.0.A.2.62";
    pub const FIRMWARE_10_VIII: &str = "tests/data/firmware/XQ-GH44_Customized_JP_74.1.A.2.42";
    pub const FIRMWARE_1_VII: &str = "tests/data/firmware/XQ-FS54_Customized_EU_UK_71.2.A.2.70";
    pub const FIRMWARE_10_VII: &str = "tests/data/firmware/XQ-FE54_Customized_EU_UK_72.2.A.2.58";
    pub const FIRMWARE_1_VI: &str = "tests/data/firmware/XQ-EC72_Customized_HK_69.2.A.4.110";
    pub const FIRMWARE_10_VI: &str = "tests/data/firmware/XQ-ES72_Customized_TW_70.2.A.4.203";
    pub const FIRMWARE_1_V: &str = "tests/data/firmware/XQ-DQ62_Customized_US_67.2.A.3.178";
    pub const FIRMWARE_5_V: &str = "tests/data/firmware/XQ-DE72_Customized_HK_67.2.A.3.194";
    pub const FIRMWARE_10_V: &str = "tests/data/firmware/XQ-CQ72_Customized_HK_64.2.A.2.272";
    pub const FIRMWARE_PRO: &str = "tests/data/firmware/XQ-AQ52_Customized_EU_58.2.A.10.240-R4C";
    pub const FIRMWARE_1: &str = "tests/data/firmware/J9150_Customized_JP_55.2.A.4.332-R5C";
    pub const FIRMWARE_5: &str = "tests/data/firmware/J9260_Customized_JP_55.2.A.4.332-R4C";
    pub const FIRMWARE_8_LITE: &str = "tests/data/firmware/J3273_MVNO_JP_56.1.A.0.540-R7C";
    pub const FIRMWARE_10: &str = "tests/data/firmware/I4193_Customized_TW_53.1.A.3.105-R4C";
    pub const FIRMWARE_ACE: &str = "tests/data/firmware/J3173_Rakuten_JP_53.0.C.1.479-R23A";
    pub const FIRMWARE_XZ2_COMPACT: &str = "tests/data/firmware/H8314_Customized_US_52.1.A.3.137-R7C";
}

#[cfg(test)]
pub mod test_utils {
    use crate::fastboot::FastbootDevice;
    use std::sync::{Mutex, OnceLock};
    static DEVICE: OnceLock<Mutex<FastbootDevice>> = OnceLock::new();

    pub fn init_logger() {
        let _ = env_logger::builder()
            .is_test(true)
            .try_init();
    }

    pub fn get_device() -> &'static Mutex<FastbootDevice> {
        DEVICE.get_or_init(|| Mutex::new(FastbootDevice::open().expect("Failed to open fastboot device")))
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context;
    use paste::paste;
    use crate::firmware::Firmware;
    use crate::firmware::sin::Sin;
    use crate::tests::test_consts::*;
    use crate::tests::test_utils::*;
    use crate::types::Slot;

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
        let sin = Sin::from_path("tests/data/firmware/H8314_Customized_US_52.1.A.3.137-R7C/system_X-FLASH-ALL-B6B5.sin").unwrap();

        data_rate(&sin, sin.size(), |s| Sin::flash(s, &mut *dev, Some(slot.other())).unwrap());
        data_rate(vec, max_download_size, |b: &Vec<u8>| dev.download(b).unwrap());

        dev.reboot().unwrap();
    }

    /*    // https://android.googlesource.com/platform/system/core/+/master/fastboot/README.md
        // #[test]
        fn test_fastboot_vars() {
            let mut usb = get_device().lock().unwrap();

            assert_eq!(reply_str(&mut usb, "getvar:max-download-size").parse::<u32>().unwrap(), 805306368);
            assert_eq!(reply_str(&mut usb, "getvar:product"), "XQ-EC72");
            assert_eq!(reply_str(&mut usb, "getvar:version"), "0.4");
            assert_eq!(reply_str(&mut usb, "getvar:version-bootloader"), "8650-0001_X_Boot_SM8650_LA1.0_U_36");
            assert_eq!(reply_str(&mut usb, "getvar:serialno"), std::env::var("SERIAL_NO").unwrap().as_str());
            assert_eq!(reply_str(&mut usb, "getvar:secure"), "no");
            assert_eq!(reply_str(&mut usb, "getvar:Sector-size"), "4096");
            assert_eq!(reply_str(&mut usb, "getvar:Loader-version"), "8650-0001_X_Boot_SM8650_LA1.0_U_36");
            assert_eq!(reply_str(&mut usb, "getvar:Phone-id"), std::env::var("PHONE_ID").unwrap().as_str());
            assert_eq!(reply_str(&mut usb, "getvar:Device-id"), std::env::var("DEVICE_ID").unwrap().as_str());
            assert_eq!(reply_str(&mut usb, "getvar:Platform-id"), "202270E1");
            assert_eq!(reply_str(&mut usb, "getvar:Rooting-status"), "ROOTED");
            assert_eq!(reply_str(&mut usb, "getvar:Ufs-info"), "KIOXIA,THGJFLT1E45BATPB,0100");
            assert_eq!(reply_str(&mut usb, "getvar:Emmc-info"), "Emmc-info not supported");
            assert_eq!(reply_str(&mut usb, "getvar:Default-security"), "ON");
            assert_eq!(reply_str(&mut usb, "getvar:Keystore-counter"), "2");
            assert_eq!(reply_str(&mut usb, "getvar:Security-state"), std::env::var("SECURITY_STATE").unwrap().as_str());
            assert_eq!(reply_str(&mut usb, "getvar:S1-root"), "S1_Root_398d");
            assert_eq!(reply_str(&mut usb, "getvar:Sake-root"), "5515");

            usb.get_data("Get-root-key-hash").unwrap();
            assert_eq!(usb.reply.len(), 48);
            assert_eq!(usb.reply.iter().map(|b| format!("{:02X}", b)).collect::<String>(), std::env::var("ROOT_KEY_HASH").unwrap());

            assert_eq!(reply_str(&mut usb, "getvar:slot-count"), "2");
            assert_eq!(reply_str(&mut usb, "getvar:current-slot"), "a");
            assert_eq!(reply_str(&mut usb, "getvar:Battery"), "Battery not supported");
        }*/


    fn test_fastboot_vars_xz2c() {
        let mut usb = get_device().lock().unwrap();

        assert_eq!(usb.getvar_u32("max-download-size").unwrap(), 104857600);
        assert_eq!(usb.getvar_string("product").unwrap(), "H8314");
        assert_eq!(usb.getvar_string("version").unwrap(), "0.4");
        assert_eq!(usb.getvar_string("version-bootloader").unwrap(), "1310-7079_X_Boot_SDM845_LA2.0.1_Q_207");
        assert_eq!(usb.getvar_string("serialno").unwrap(), "BH9006VJCU");
        assert_eq!(usb.getvar_string("secure").unwrap(), "no");
        assert_eq!(usb.getvar_string("Sector-size").unwrap(), "4096");
        assert_eq!(usb.getvar_string("Loader-version").unwrap(), "XFL-SDM845-O-25");
        assert_eq!(usb.getvar_string("Phone-id").unwrap(), "0000:35498709917379");
        assert_eq!(usb.getvar_string("Device-id").unwrap(), "A09A3D8A");
        assert_eq!(usb.getvar_string("Platform-id").unwrap(), "2008B0E1");
        assert_eq!(usb.getvar_string("Rooting-status").unwrap(), "ROOTED");
        assert_eq!(usb.getvar_string("Ufs-info").unwrap(), "TOSHIBA,THGAF8G9T43BAIRB,0300");
        assert_eq!(usb.getvar_string("Emmc-info").unwrap(), "Emmc-info not supported");
        assert_eq!(usb.getvar_string("Default-security").unwrap(), "ON");
        assert_eq!(usb.getvar_string("Keystore-counter").unwrap(), "2");
        assert_eq!(usb.getvar_string("Security-state").unwrap(), "U0vSz8eM1gk1FZup2A6hQlhcZnS9ZR3Up1pg2aPJewY=");
        assert_eq!(usb.getvar_string("S1-root").unwrap(), "S1_Root_e090");
        assert_eq!(usb.getvar_string("Sake-root").unwrap(), "B7DF");

        assert_eq!(usb.command("Get-root-key-hash").unwrap().to_hexadecimal_string(), "C8D92A2DBA1482588EFF712963329500AC7155CEA8494FDD4B7B180F2F871801");

        assert_eq!(usb.getvar_string("slot-count").unwrap(), "2");
        assert_eq!(usb.getvar_string("current-slot").unwrap(), "a");


        assert_eq!(usb.getvar_string("has-slot:oem").unwrap(), "yes");
        assert_eq!(usb.getvar_string("has-slot:system").unwrap(), "yes");
        assert_eq!(usb.getvar_string("has-slot:fsmetadata").unwrap(), "no");
        assert_eq!(usb.getvar_string("has-slot:dsp").unwrap(), "yes");
    }
}