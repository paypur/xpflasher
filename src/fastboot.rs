use crate::types::{ByteVec, Slot};
use crate::utils::trace_formatted_hex;
use anyhow::{Context, bail, ensure};
use log::{debug, info};
use nusb::hotplug::HotplugEvent;
use nusb::io::{EndpointRead, EndpointWrite};
use nusb::transfer::{Bulk, In, Out};
use nusb::{Device, DeviceInfo, Interface, MaybeFuture, Speed};
use std::fmt::Display;
use std::io::{Read, Write};
use std::time::Duration;

#[derive(PartialEq, Eq, Debug)]
pub struct Response {
    pub header: Header,
    pub data: ByteVec,
}

impl Response {
    fn new(header: Header, data: ByteVec) -> Self {
        Self { header, data }
    }

    pub fn expect(self, header: Header, expected_data: ByteVec) -> anyhow::Result<ByteVec> {
        let data = self.expect_header(header)?;
        ensure!(expected_data == data, "Expected {expected_data}, received {data}!");
        Ok(data)
    }

    pub fn expect_header(self, expected: Header) -> anyhow::Result<ByteVec> {
        ensure!(expected == self.header, format!("Expected {expected} header, received {}: {}", self.header, self.data));
        Ok(self.data)
    }
}

impl Display for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: '{}'", self.header, String::from_utf8_lossy(&self.data))
    }
}

impl TryFrom<ByteVec> for Response {
    type Error = anyhow::Error;
    fn try_from(mut value: ByteVec) -> Result<Self, Self::Error> {
        let header = if let Some(prefix) = value.get(0..4) {
            let array: &[u8; 4] = prefix.try_into()?;
            Header::from(array)
        } else {
            Header::None
        };

        if header != Header::None {
            value.drain(0..4);
        }

        // xperia 10 III XQ-BT41 sends 13 bytes where the last byte is \0
        if header == Header::Data && value.len() == 9 && value[8] == 0 {
            value.truncate(8);
        }

        Ok(Self::new(header, value))
    }
}

#[derive(PartialEq, Eq, Debug, derive_more::Display)]
pub enum Header {
    Fail,
    Okay,
    Data,
    None
}

impl From<&[u8; 4]> for Header {
    fn from(value: &[u8; 4]) -> Self {
        match value {
            b"FAIL" => Header::Fail,
            b"OKAY" => Header::Okay,
            b"DATA" => Header::Data,
            _ => Header::None
        }
    }
}


const VID: u16 = 0x0FCE;
const PID: u16 = 0xB00B;
const FASTBOOT_VID: u16 = 0x18d1;
const FASTBOOT_PID: u16 = 0x0DDE;

const IN: u8 = 0x81;
const OUT: u8 = 0x01;

const TEN_SEC: Duration = Duration::from_secs(10);


pub struct FastbootDevice {
    device: Device,
    _interface: Interface,
    pub reader: EndpointRead<Bulk>,
    pub writer: EndpointWrite<Bulk>,
    pub is_2021_or_newer: bool
}

impl FastbootDevice {
    pub fn open() -> anyhow::Result<Self> {
        let info = find_flashmode_device()?;
        Self::open_from_info(info)
    }

    pub fn open_from_info(info: DeviceInfo) -> anyhow::Result<Self> {
        let device: Device = info.open().wait().with_context(|| format!("Failed to open device (VID: {VID}, PID: {PID})"))?;
        let _interface: Interface = device.claim_interface(0).wait().context("On Windows you may need to install WinUSB as the driver for this device")?;

        let reader = _interface.endpoint::<Bulk, In>(IN)?.reader(256).with_num_transfers(1).with_read_timeout(TEN_SEC);
        let writer = _interface.endpoint::<Bulk, Out>(OUT)?.writer(0x20000).with_num_transfers(4).with_write_timeout(TEN_SEC);

        Ok(Self { device, _interface, reader, writer, is_2021_or_newer: true })
    }

    pub fn speed(&self) -> Option<Speed> {
        self.device.speed()
    }

    /* begin utility commands */
    #[cfg(test)]
    pub fn print_firmware_history(&mut self) -> anyhow::Result<()> {
        let history = self.command("Read-TA:2:2475").context("Failed to read firmware history")?;
        Ok(println!("{history}"))
    }

    #[cfg(test)]
    pub fn reboot(&mut self) -> anyhow::Result<()> {
        self.command("reboot").context("Failed to reboot!")?;
        Ok(info!("Rebooting."))
    }

    pub fn reboot_system(mut self) -> anyhow::Result<()> {
        self.command("continue").context("Failed to reboot to system!")?;
        Ok(println!("Rebooting to system."))
    }

    pub fn enter_flash_mode(&mut self) -> anyhow::Result<()> {
        self.download(&[1u8])?;
        self.command("Write-TA:2:10100").context("Failed to enter flash mode")?;
        Ok(info!("Entered flash mode."))
    }

    pub fn exit_flash_mode(&mut self) -> anyhow::Result<()> {
        self.download(&[0u8])?;
        self.command("Write-TA:2:10100").context("Failed to exit flash mode")?;
        Ok(info!("Exited flash mode."))
    }

    pub fn sync(&mut self) -> anyhow::Result<()> {
        self.command("Sync")?;
        Ok(())
    }

    pub fn set_active_slot(&mut self, slot: Slot) -> anyhow::Result<()> {
        self.command(format!("set_active:{slot}")).context("Failed to set active slot")?;
        Ok(println!("Set active slot to {slot}."))
    }
    /* end of utility commands */

    pub fn getvar_bool(&mut self, cmd: &str) -> anyhow::Result<bool> {
        Ok(self.getvar(cmd)? == b"yes")
    }

    pub fn getvar_u32(&mut self, cmd: &str) -> anyhow::Result<u32> {
        self.getvar(cmd)?.as_decimal()
    }

    pub fn getvar_string(&mut self, cmd: &str) -> anyhow::Result<String> {
        self.getvar(cmd)?.into_string()
    }

    fn getvar(&mut self, cmd: &str) -> anyhow::Result<ByteVec> {
        self.command(format!("getvar:{cmd}"))
    }

    pub fn command(&mut self, cmd: impl AsRef<str>) -> anyhow::Result<ByteVec> {
        let cmd = cmd.as_ref();
        debug!("{cmd}");

        || -> anyhow::Result<ByteVec> {
            match self.write_and_read(cmd)? {
                Response { header: Header::Okay, data } => return Ok(data),
                // For commands that require multiple reads to receive the actual data
                // used by, Get-root-key-hash, Get-ufs-info, Read-TA:2:2475, and more
                Response { header: Header::Data, data } => {
                    let len = data.as_hexadecimal()? as usize;

                    // actual data
                    let data = self.read_and_parse()?.expect_header(Header::None)?;
                    ensure!(len == data.len(), "Expected {len} bytes, received {}!", data.len());

                    // acknowledge
                    self.read_and_parse()?.expect_header(Header::Okay)?;

                    Ok(data)
                },
                r => bail!("Unexpected response: {r:#?}"),
            }
        }().with_context(|| format!("Fastboot command {cmd} failed!"))
    }

    /// Attempts to write a buffer to device
    pub fn download(&mut self, data: impl AsRef<[u8]>) -> anyhow::Result<()> {
        let len = data.as_ref().len();
        let hex_len = ByteVec::from_len(len as u32);
        let cmd = format!("download:{hex_len}");
        debug!("{cmd}");

        ensure!(hex_len == self.write_and_expect_header(cmd, Header::Data)?, "Download length mismatch!");
        self.write_and_expect_header(data, Header::Okay).with_context(|| format!("Failed to download {} bytes to device!", len))?;

        Ok(())
    }

    pub fn write_and_expect_header(&mut self, cmd: impl AsRef<[u8]>, expected: Header) -> anyhow::Result<ByteVec> {
        self.write_and_read(cmd)?.expect_header(expected)
    }

    pub fn write_and_read(&mut self, cmd: impl AsRef<[u8]>) -> anyhow::Result<Response> {
        self.write(cmd)?;
        self.read_and_parse()
    }

    fn write(&mut self, data: impl AsRef<[u8]>) -> anyhow::Result<usize> {
        let bytes = data.as_ref();
        trace_formatted_hex("WRITE", bytes);

        self.writer.write_all(bytes)?;
        self.writer.flush()?;

        Ok(bytes.len())
    }

    /// Read and parse fastboot header from response
    fn read_and_parse(&mut self) -> anyhow::Result<Response> {
        let vec = self.read()?;
        trace_formatted_hex("READ", vec.as_slice());
        Response::try_from(vec)
    }

    /// Reads data from device into self.reply
    fn read(&mut self) -> anyhow::Result<ByteVec> {
        let mut vec = ByteVec::new();

        let mut short_reader = self.reader.until_short_packet();
        short_reader.read_to_end(vec.as_mut())?;
        short_reader.consume_end()?;

        Ok(vec)
    }
}

pub fn find_flashmode_device() -> anyhow::Result<DeviceInfo> {
    for info in nusb::list_devices().wait()? {
        match (info.vendor_id(), info.product_id()) {
            (VID, PID) => return Ok(info),
            (VID, FASTBOOT_PID) | (FASTBOOT_VID, _) | (_, FASTBOOT_PID) =>
                bail!("Device should be connected via flash mode (green *), not fastboot! VID:0x{:04X} PID:0x{:04X}", info.vendor_id(), info.product_id()),
            (_, _) => ()
        }
    }
    bail!("Failed to find device! Check your USB connection and try again");
}

pub fn is_fastboot_device(info: &DeviceInfo) -> bool {
    info.interfaces().find(|ii| {
        if let Some(str) = ii.interface_string() {
            return str.starts_with("fastboot")
        }
        false
    }).is_some()
}

pub fn wait_for_fastboot_device(timeout: Duration) -> anyhow::Result<DeviceInfo> {
    let wait_on_device = async || -> anyhow::Result<DeviceInfo> {
        let watch = nusb::watch_devices()?;
        for event in futures_lite::stream::block_on(watch) {
            if let HotplugEvent::Connected(info) = event {
                debug!("Device hotplug {info:#?}");
                if is_fastboot_device(&info) {
                    return Ok(info);
                };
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