use crate::fastboot::{FastbootDevice, Header};
use crate::types::ProgressBar;
use crate::utils::is_ta_file;
use crate::xml::UpdateXml;
use anyhow::{Context, ensure};
use log::{debug, info};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

#[derive(PartialEq, Debug)]
pub struct Unit {
    pub id: u32,
    pub data: Vec<u8>
}

#[derive(PartialEq, Debug)]
pub struct TrimArea {
    pub name: String,
    pub partition: u8,
    pub units: Vec<Unit>,
}

impl TrimArea {
    fn new(name: &str, partition: u8, units: Vec<Unit>) -> Self {
        Self {
            name: name.to_owned(),
            partition,
            units
        }
    }

    fn parse(data: &str) -> anyhow::Result<Self> {
        let mut lines = data.lines()
                            .map(str::trim)
                            .filter(|line| !line.is_empty() && !line.starts_with("//"));

        let partition_str = lines.next().context("Partition not found!")?;
        ensure!(partition_str.len() == 2, "Invalid partition! Expected 2 hex digits, got {}", partition_str.len());

        let partition = u8::from_str_radix(partition_str, 16).with_context(|| format!("Invalid partition: '{partition_str}'"))?;

        let mut units = Vec::new();

        while let Some(line) = lines.next() {
            let mut split = line.split(' ');

            let id_str = split.next().context("Missing UnitId!")?;
            let id = u32::from_str_radix(id_str, 16).with_context(|| format!("Invalid UnitId: '{id_str}'"))?;

            let size_str = split.next().context("Missing UnitSize")?;
            ensure!(size_str.len() == 4 || size_str.len() == 8, "Invalid UnitSize: {size_str}");
            let size = usize::from_str_radix(size_str, 16).with_context(|| format!("Invalid UnitSize: '{size_str}'"))?;

            if size == 0 {
                debug!("Skipping TA Unit 0x{id:X} which contains no data");
                continue;
            }

            let mut data = parse_hex_string(split)?;
            while data.len() < size {
                let next_line = lines.next().context("Unexpected EOF in unit data!")?;
                data.extend(parse_hex_string(next_line.split(' '))?);
            }
            ensure!(data.len() == size, "Data does not match expected length!");

            if is_blacklisted(id) {
                debug!("Skipping blacklisted Unit: 0x{id:08X} ({id})");
            } else {
                debug!("Unit: 0x{id:08X} ({id})");
                units.push(Unit { id, data });
            }
        }

        Ok(TrimArea::new("", partition, units))
    }

    pub fn from_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();

        debug!("Parsing Trim Area {}", path.display());

        let path_no_ext = path.with_extension("");

        let name = path_no_ext
            .file_name()
            .map(OsStr::to_string_lossy)
            .to_owned()
            .with_context(|| format!("{} is a directory", path.display()))?;

        let content = fs::read_to_string(path).with_context(|| format!("Failed to read Trim Area {}", path.display()))?;

        match Self::parse(&content) {
            Ok(mut ta) => {
                ta.name = name.into_owned();
                Ok(ta)
            },
            err => err.with_context(|| format!("Failed to parse Trim Area {}", path.display())),
        }
    }

    pub fn flash(&self, usb: &mut FastbootDevice) -> anyhow::Result<()> {
        let mut progress = ProgressBar::new(self.units.len() as u64, format!("{}", self.name));

        for unit in &self.units {
            usb.download(&unit.data)?;
            usb.command_expect_header(format!("Write-TA:{}:{}", self.partition, unit.id), Header::Okay)?;
            progress.inc();
        }

        progress.okay();
        Ok(())
    }
}

pub fn parse_dir(dir: impl AsRef<Path>, update_xml: &UpdateXml) -> anyhow::Result<Vec<TrimArea>> {
    let mut tas = vec!();

    for path in fs::read_dir(dir)?.filter_map(is_ta_file) {
        let osstr = path.file_name().context("Invalid file name")?;
        let str = osstr.to_str().context("Invalid unicode in OsStr")?;

        if update_xml.no_erase(str) {
            info!("Skipping {}", path.display());
        } else {
            tas.push(TrimArea::from_path(path)?);
        }
    }

    ensure!(!tas.is_empty(), "No .ta files found!");
    info!("Found {} .ta files", tas.len());

    Ok(tas)
}

fn parse_hex_string(mut split: core::str::Split<char>) -> anyhow::Result<Vec<u8>> {
    let mut vec = Vec::new();
    while let Some(str) = split.next() {
        ensure!(str.len() == 2, "Invalid hexadecimal byte: '{str}'");
        let byte = u8::from_str_radix(str, 16)?;
        vec.push(byte)
    }
    Ok(vec)
}

fn is_blacklisted(unit: u32) -> bool {
    /* unit 0x7D3 (2003) hardware config
     * unit 0x7DA (2010) simlock
     * unit 0x851 (2129) simlock signature
     * unit 0x9A9 (2473) value 1 for enable serial console or value 0 (default) to disable (https://forum.xda-developers.com/showpost.php?p=80212371&postcount=1125)
     * unit 0x1324 (4900) device id
     * unit 0x1046F (66671) google lock state ( allow bootloader unlock in dev settings )
     * unit 0x10471 (66673) protocol switch? Or keystore? What is this? Depend on existance of unit 0x36A (https://forum.xda-developers.com/showpost.php?p=80176195&postcount=1093)
     */
    // if /*memcmp(unit, "000008B2", 8) == 0 || unlock key */
    matches!(unit, 0x7D3 /* hardware config */ |
                   0x7DA /* simlock */ |
                   0x851 /* simlock signature */ |
                   0x8A2 /* device name */ |
                   0x1324 /* device id */ |
                   0x1046B /* drm key */)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_consts::*;
    use crate::tests::test_utils::init_logger;
    use crate::tests::*;
    use std::path::PathBuf;

    fn ta_test(fw_path: &str) {
        test_utils::init_logger();

        let update_xml = UpdateXml::from_dir(fw_path)
            .with_context(|| fw_path.to_owned())
            .unwrap();

        parse_dir(fw_path, &update_xml)
            .with_context(|| fw_path.to_owned())
            .unwrap();
    }

    #[macro_export]
    macro_rules! add_ta_test {
        ( $name:ident, $path:path ) => {
            #[test]
            fn $name() {
               ta_test($path);
            }
        };
    }

    add_ta_test!(_1viii, FIRMWARE_1_VIII);
    add_ta_test!(_10viii, FIRMWARE_10_VIII);
    add_ta_test!(_1vii, FIRMWARE_1_VII);
    add_ta_test!(_10vii, FIRMWARE_10_VII);
    add_ta_test!(_1vi, FIRMWARE_1_VI);
    add_ta_test!(_10vi, FIRMWARE_10_VI);
    add_ta_test!(_1v, FIRMWARE_1_V);
    add_ta_test!(_5v, FIRMWARE_5_V);
    add_ta_test!(_10v, FIRMWARE_10_V);
    add_ta_test!(pro, FIRMWARE_PRO);
    add_ta_test!(_1, FIRMWARE_1);
    add_ta_test!(_5, FIRMWARE_5);
    add_ta_test!(_8_lite, FIRMWARE_8_LITE);
    add_ta_test!(_10, FIRMWARE_10);
    add_ta_test!(ace, FIRMWARE_ACE);
    add_ta_test!(xz2_compact, FIRMWARE_XZ2_COMPACT);

    #[test]
    fn ta_contents() {
        init_logger();

        let compare = |fw_dir: &str, file: &str, partition: u8, units: Vec<Unit>| {
            let result = TrimArea::from_path(PathBuf::from(fw_dir).join(file)).unwrap();
            assert_eq!(result.partition, partition);
            assert_eq!(result.units, units);
        };

        compare(FIRMWARE_1_VI, "auto-boot.ta", 2, vec![Unit { id: 0x907, data: vec![0] }]);
        compare(FIRMWARE_1_VI, "CustomerID_S20000480_001_HK_c001526.ta", 2, vec![Unit { id: 0x87B, data: vec![0x63, 0x30, 0x30, 0x31, 0x35, 0x32, 0x36] }]);
        compare(FIRMWARE_1_VI, "osv-restriction.ta", 2, vec![Unit { id: 0x91A, data: vec![0x0] }]);
        compare(FIRMWARE_1_VI, "reset-kernel-cmd-debug.ta", 2, vec![Unit { id: 0x9A9, data: vec![0x0] }]);
        compare(FIRMWARE_1_VI, "reset-retail-demo-active-sts.ta", 2, vec![]);

        compare(FIRMWARE_XZ2_COMPACT, "auto-boot.ta", 2, vec![Unit { id: 0x90C, data: vec![0x0] }]);
        compare(FIRMWARE_XZ2_COMPACT, "cust-reset.ta", 2, vec![Unit { id: 0x8A4, data: vec![0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0] }]);
        compare(FIRMWARE_XZ2_COMPACT, "master-reset.ta", 2, vec![Unit { id: 0x9F6, data: vec![0x1] }]);
        compare(FIRMWARE_XZ2_COMPACT, "osv-restriction.ta", 2, vec![Unit { id: 0x91A, data: vec![0x0] }]);
        compare(FIRMWARE_XZ2_COMPACT, "reset-kernel-cmd-debug.ta", 2, vec![Unit { id: 0x9A9, data: vec![0x0] }]);
        compare(FIRMWARE_XZ2_COMPACT, "reset-non-secure-adb.ta", 2, vec![]);
        compare(FIRMWARE_XZ2_COMPACT, "reset-wipe-reason.ta", 2, vec![]);
        compare(FIRMWARE_XZ2_COMPACT, "simlock.ta", 2, vec![]);
    }

    #[test]
    fn malformed() {
        const F: fn(anyhow::Result<TrimArea>) = |result: anyhow::Result<TrimArea>| {
            match result {
                Ok(ta) => panic!("Failed to catch error:\n{ta:#?}"),
                Err(e) => println!("{e:#}")
            };
        };

        let mut files = fs::read_dir("tests/data/ta/malformed")
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();

        files.sort();

        let _ = files.iter()
                     .map(TrimArea::from_path)
                     .map(F)
                     .collect::<Vec<_>>();
    }
}