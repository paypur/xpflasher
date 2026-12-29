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
    pub const FIRMWARE_1_II: &str = "tests/data/firmware/XQ-AT72_Customized_CN_58.2.A.10.44A-R12C";
    pub const FIRMWARE_5_II: &str = "tests/data/firmware/XQ-AS72_Customized_CN_58.2.A.10.126";
    pub const FIRMWARE_10_II: &str = "tests/data/firmware/XQ-AU52_Altice_FR_PT_59.2.A.0.463-R4C";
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
    use crate::tests::test_utils::get_device;

    // https://android.googlesource.com/platform/system/core/+/master/fastboot/README.md
    // #[test]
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