use crate::sin;
use crate::sin::Sin;
use crate::ta::TrimArea;
use anyhow::{Context, anyhow, bail, ensure};
use log::{info, trace};
use regex::Regex;
use std::collections::{HashMap};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use xml::attribute::OwnedAttribute;
use xml::reader::XmlEvent;
use xml::{EventReader, ParserConfig};

const BOOT_DELIVERY_ELEMENT: &str = "BOOT_DELIVERY";
const CONFIGURATION_ELEMENT: &str = "CONFIGURATION";
const ATTRIBUTES_ELEMENT: &str = "ATTRIBUTES";
const HWCONFIG_ELEMENT: &str = "HWCONFIG";
const BOOT_CONFIG_ELEMENT: &str = "BOOT_CONFIG";
const BOOT_IMAGES_ELEMENT: &str = "BOOT_IMAGES";
const PARTITION_IMAGES_ELEMENT: &str = "PARTITION_IMAGES";
const FILE_ELEMENT: &str = "FILE";

const SPACE_ID_ATTRIBUTE: &str = "SPACE_ID";
const NAME_ATTRIBUTE: &str = "NAME";
const VALUE_ATTRIBUTE: &str = "VALUE";
const REVISION_ATTRIBUTE: &str = "REVISION";
const PATH_ATTRIBUTE: &str = "PATH";


pub struct BootConfiguration {
    pub _space_id: String,
    pub _name: String,
    pub _platform_id: Option<String>,
    pub plf_root_hash: String,
    pub hw_config_rev: String,
    pub boot_config: TrimArea,
    pub boot_images: Vec<Sin>,
}

impl BootConfiguration {
    fn builder() -> BootConfigurationBuilder {
        BootConfigurationBuilder::default()
    }
}

#[derive(Debug, Default)]
struct BootConfigurationBuilder {
    space_id: Option<String>,
    name: Option<String>,
    platform_id: Option<String>,
    plf_root_hash: Option<String>,
    hw_config_rev: Option<String>,
    boot_config: Option<PathBuf>,
    boot_images: Vec<PathBuf>,
}

impl BootConfiguration {
    pub fn from_dir(dir: impl AsRef<Path>, update_xml: &mut UpdateXml, root_key_hash: Option<&str>) -> anyhow::Result<BootConfiguration> {
        let boot_dir = dir.as_ref().join("boot");
        let boot_delivery_file = File::open(boot_dir.join("boot_delivery.xml")).context("Failed to open boot_delivery.xml")?;
        let reader = ParserConfig::default().create_reader(BufReader::new(boot_delivery_file));

        let regex = Regex::new(r#"(PLATFORM_ID="[0-9A-F]{8}";)?PLF_ROOT_HASH="([0-9A-F]{96}|[0-9A-F]{64}|[0-9A-F]{48})"#)?;

        let mut element_stack = Vec::<String>::new();
        let mut config = BootConfiguration::builder();

        let mut skip = false;

        for event in reader {
            let event = event?;
            match event {
                XmlEvent::StartElement { name, attributes: attrs, .. } => {
                    trace!("Start element {:#?}", name.local_name);

                    if name.local_name == BOOT_DELIVERY_ELEMENT && element_stack.is_empty() {
                        config.space_id = attribute_value(&attrs, SPACE_ID_ATTRIBUTE);
                    }

                    if name.local_name == CONFIGURATION_ELEMENT {
                        let name_attr = attribute_value(&attrs, NAME_ATTRIBUTE);

                        skip = !&name_attr.as_deref().is_some_and(|s| s.starts_with("COMMERCIAL"));

                        if skip {
                            element_stack.push(CONFIGURATION_ELEMENT.to_owned());
                        } else {
                            config.name = name_attr;
                        }
                    }

                    if skip {
                        continue;
                    }

                    if element_stack.iter().any(|e| e == CONFIGURATION_ELEMENT) {
                        if name.local_name == ATTRIBUTES_ELEMENT {
                            if let Some(val) = attribute_value(&attrs, VALUE_ATTRIBUTE) {
                                // newer devices dont have plat id
                                if let Some(cap) = regex.captures(val.as_str()) {
                                    if let Some(m) = cap.get(2) {
                                        let str = m.as_str();
                                        if let Some(rkh) = root_key_hash {
                                            ensure!(rkh.starts_with(str), "PLF_ROOT_HASH does not match! Expected {rkh}, got {str}.");
                                        }
                                        config.plf_root_hash = Some(str.to_owned());
                                    }
                                } else {
                                    bail!("Failed to match value attribute regex");
                                }
                            }
                        }

                        if name.local_name == HWCONFIG_ELEMENT {
                            config.hw_config_rev = config.hw_config_rev.or_else(|| attribute_value(&attrs, REVISION_ATTRIBUTE));
                        }

                        if element_stack.last().is_some_and(|e| e == BOOT_CONFIG_ELEMENT) {
                            if config.boot_config.is_none() && let Some(path) = attribute_value(&attrs, PATH_ATTRIBUTE) {
                                config.boot_config = Some(boot_dir.join(path))
                            }
                        }

                        if element_stack.last().is_some_and(|e| e == BOOT_IMAGES_ELEMENT) {
                            if name.local_name == FILE_ELEMENT {
                                if let Some(path) = attribute_value(&attrs, PATH_ATTRIBUTE) {
                                    config.boot_images.push(boot_dir.join(path));
                                }
                            }
                        }
                    }

                    element_stack.push(name.local_name);
                }
                XmlEvent::EndElement { name } => {
                    trace!("End element {:#?}", name.local_name);

                    if skip {
                        if name.local_name == CONFIGURATION_ELEMENT {
                            pop_element(&mut element_stack, &name.local_name)?;
                            skip = false;
                        }
                        continue;
                    }

                    pop_element(&mut element_stack, &name.local_name)?;

                    if name.local_name == CONFIGURATION_ELEMENT {
                        let bc = config.build(update_xml).context("Boot Configuration is missing required fields!")?;

                        info!("Found {} configuration in boot.xml", bc._name);

                        return Ok(bc);
                    }
                }
                _ => {}
            }
        }

        Err(anyhow!("No commercial boot configuration found!"))
    }
}

impl BootConfigurationBuilder {
    pub fn build(self, update_xml: &mut UpdateXml) -> anyhow::Result<BootConfiguration> {
        Ok(BootConfiguration {
            _space_id: self.space_id.ok_or_else(|| anyhow!("Missing space_id"))?,
            _name: self.name.ok_or_else(|| anyhow!("Missing name"))?,
            _platform_id: self.platform_id,
            plf_root_hash: self.plf_root_hash.ok_or_else(|| anyhow!("Missing plf_root_hash"))?,
            hw_config_rev: self.hw_config_rev.ok_or_else(|| anyhow!("Missing hw_config_rev"))?,
            boot_config: TrimArea::from_path(self.boot_config.ok_or_else(|| anyhow!("Missing boot_config"))?)?,
            boot_images: sin::from_paths(self.boot_images, update_xml)?, // we probably aren't skipping boot images, but just use it to be more correct
        })
    }
}

pub fn partition_delivery_from_dir(dir: impl AsRef<Path>, partition_size: Option<u64>) -> anyhow::Result<Vec<PathBuf>> {
    let partition_dir = dir.as_ref().join("partition");
    let partition_delivery_file = File::open(partition_dir.join("partition_delivery.xml")).context("Failed to open partition_delivery.xml")?;
    let reader = ParserConfig::default().create_reader(BufReader::new(partition_delivery_file));

    let regex = Regex::new(r"partition-image-LUN0_(\d{8,10})_X-FLASH-ALL-[0-9A-F]{4}")?;

    let mut element_stack = Vec::<String>::new();
    let mut partition_paths = Vec::<PathBuf>::new();

    for event in reader {
        let event = event?;

        match event {
            XmlEvent::StartElement { name, attributes, .. } => {
                let is_file = name.local_name == FILE_ELEMENT;
                let in_partition_images = element_stack
                    .iter()
                    .any(|name| name == PARTITION_IMAGES_ELEMENT);

                if in_partition_images && is_file {
                    if let Some(path) = attribute_value(&attributes, PATH_ATTRIBUTE) {
                        let skip = if let Some(lun_size) = partition_size {
                            regex.captures(&path)
                                 .and_then(|cap| cap.get(1))
                                 .map(|match_| match_.as_str().parse::<u64>())
                                 .transpose()?
                                .is_some_and(|u| lun_size != u)
                        } else {
                            false
                        };

                        if skip {
                            info!("Skipping {path}");
                        } else {
                            partition_paths.push(partition_dir.join(&path));
                        }
                    }
                }

                element_stack.push(name.local_name);
            }
            XmlEvent::EndElement { name } => {
                pop_element(&mut element_stack, &name.local_name)?;
            }
            _ => {}
        }
    }

    Ok(partition_paths)
}

fn pop_element(element_stack: &mut Vec<String>, ended_name: &str) -> anyhow::Result<()> {
    let started_name = element_stack.pop().ok_or_else(|| {
        anyhow::anyhow!("XML parser stack underflow while ending {ended_name}")
    })?;

    anyhow::ensure!(
        started_name == ended_name,
        "XML parser stack got out of sync: expected end of {started_name}, got end of {ended_name}"
    );

    Ok(())
}

fn attribute_value(attributes: &[OwnedAttribute], name: &str) -> Option<String> {
    attributes.iter()
              .find(|attribute| attribute.name.local_name == name)
              .map(|attribute| attribute.value.clone())
}

const NOERASE: &str = "NOERASE";
const FACTORY_ONLY: &str = "FACTORY_ONLY";

#[derive(Debug)]
pub struct UpdateXml {
    map: HashMap<String, u32>
}

impl UpdateXml {
    pub fn from_dir(dir: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = dir.as_ref().join("update.xml");
        let file = File::open(&path).with_context(|| format!("Failed to open {}", path.display()))?;
        let events = EventReader::new(BufReader::new(file));

        let mut element_stack = Vec::<String>::new();
        let mut map = HashMap::new();

        for e in events {
            match e? {
                XmlEvent::StartElement { name, .. } => {
                    if let Some(last) = element_stack.last() && (last == NOERASE || last == FACTORY_ONLY) {
                        bail!("Unexpected element <{name}> nested in <{last}>");
                    }
                    element_stack.push(name.local_name);
                }
                XmlEvent::EndElement { name } => pop_element(&mut element_stack, &name.local_name)?,
                XmlEvent::Characters(string) => {
                    if let Some(last) = element_stack.last() && (last == NOERASE || last == FACTORY_ONLY) {
                        map.insert(string, 0);
                    }
                },
                _ => ()
            }
        }

        Ok(Self { map })
    }

    /// Returns true for files that should not be flashed to keep user data
    /// and tracks if a file has been used
    /// Unfortunately this won't catch files that have been renamed
    pub fn no_erase(&mut self, file: &str) -> bool {
        if let Some(count) = self.map.get_mut(file) {
            *count += 1;
            return true;
        }
        false
    }

    pub fn check_no_unused_entries(&self) -> anyhow::Result<()> {
        let unused = self.map.iter()
            .filter_map(|(file, count)| {
                if *count == 0 {
                    Some(file.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        ensure!(unused.is_empty(), "Unused entries in update.xml: {unused:?}");
        Ok(())
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::test_consts::*;
    use crate::tests::*;
    use crate::utils::is_not_found;
    use crate::xml;
    use crate::xml::{BootConfiguration, UpdateXml};
    use anyhow::Context;
    use paste::paste;

    #[test]
    fn update_xml() {
        let mut update_xml = UpdateXml::from_dir(FIRMWARE_1_VI).unwrap();

        assert!(update_xml.no_erase("userdata_X-FLASH-ALL-88DF.sin"));
        assert!(update_xml.no_erase("metadata_X-FLASH-ALL-88DF.sin"));
        assert!(update_xml.no_erase("appslog_X-FLASH-ALL-88DF.sin"));
        assert!(update_xml.no_erase("diag_X-FLASH-ALL-88DF.sin"));
        assert!(update_xml.no_erase("reset-retail-demo-active-sts.ta"));
        assert!(update_xml.no_erase("persist_X-FLASH-ALL-88DF.sin"));

        update_xml.check_no_unused_entries().unwrap();
    }

    fn boot_test(fw_dir: &str) {
        test_utils::init_logger();
        BootConfiguration::from_dir(fw_dir, None).with_context(|| format!("Parsing failed in {fw_dir}")).unwrap();
    }

    fn partition_test(fw_dir: &str) {
        test_utils::init_logger();
        // partition.xml doesn't always exist, but is still valid
        if let Err(e) = xml::partition_delivery_from_dir(fw_dir, None) && !is_not_found(&e) {
            let r: anyhow::Result<()> = Err(e);
            r.with_context(|| format!("Parsing failed in {fw_dir}")).unwrap();
        };
    }

    #[macro_export]
    macro_rules! add_xml_test {
        ( $name:ident, $path:path ) => {
            paste! {
                #[test]
                fn [<boot $name>]() {
                   boot_test($path);
                }

                #[test]
                fn [<part $name>]() {
                   partition_test($path);
                }
            }
        };
    }

    add_xml_test!(_1viii, FIRMWARE_1_VIII);
    add_xml_test!(_10viii, FIRMWARE_10_VIII);
    add_xml_test!(_1vii, FIRMWARE_1_VII);
    add_xml_test!(_10vii, FIRMWARE_10_VII);
    add_xml_test!(_1vi, FIRMWARE_1_VI);
    add_xml_test!(_10vi, FIRMWARE_10_VI);
    add_xml_test!(_1v, FIRMWARE_1_V);
    add_xml_test!(_5v, FIRMWARE_5_V);
    add_xml_test!(_10v, FIRMWARE_10_V);
    add_xml_test!(_pro, FIRMWARE_PRO);
    add_xml_test!(_1, FIRMWARE_1);
    add_xml_test!(_5, FIRMWARE_5);
    add_xml_test!(_8_lite, FIRMWARE_8_LITE);
    add_xml_test!(_10, FIRMWARE_10);
    add_xml_test!(_ace, FIRMWARE_ACE);
    add_xml_test!(_xz2_compact, FIRMWARE_XZ2_COMPACT);

    #[test]
    fn boot_contents() {
        let _1vi = BootConfiguration::from_dir(
            FIRMWARE_1_VI,
            Some("2B9EB2535D4A1179B294D4D083F68D9D3DDC95164111B84157D8BE0169E35DE5C6F79EA6E1034FE3D7A684F3C5166250")
        ).unwrap();

        assert_eq!(_1vi._space_id, "8650-0001");
        assert_eq!(_1vi._name, "COMMERCIAL_002270E1");
        assert!(_1vi.plf_root_hash.starts_with("2B9EB2535D4A1179B294D4D083F68D9D3DDC95164111B84157D8BE0169E35DE5C6F79EA6E1034FE3D7A684F3C5166250"));
        assert_eq!(_1vi.hw_config_rev, "HWC_XGeneric_001");
        assert_eq!(_1vi.boot_config.name, "PDX245_XBootConfig_MiscTA");
        assert_eq!(_1vi.boot_images.iter().map(|sin| sin.prefix.as_str()).collect::<Vec<&str>>(), vec!["bootloader"]);
    }
}