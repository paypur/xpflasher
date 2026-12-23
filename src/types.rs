use crate::utils::formatted_ascii;
use anyhow::{Context, Result, anyhow};
use console::{Style, StyledObject};
use derive_more::{AsRef, Deref, DerefMut};
use indicatif::{ProgressStyle};
use std::fmt::{Debug, Display, Formatter, Write};
use std::str::FromStr;
use std::time::Duration;
use regex_lite::Regex;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Slot {
    A,
    B
}

impl Slot {
    pub fn other(&self) -> Self {
        match self {
            Slot::A => Slot::B,
            Slot::B => Slot::A
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Slot::A => "a",
            Slot::B => "b"
        }
    }
}

impl TryFrom<&str> for Slot {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> anyhow::Result<Self> {
        match value {
            "a" | "A" => Ok(Slot::A),
            "b" | "B" => Ok(Slot::B),
            _ => Err(anyhow!("Invalid slot: {}", value))
        }
    }
}

impl TryFrom<String> for Slot {
    type Error = anyhow::Error;

    fn try_from(value: String) -> anyhow::Result<Self> {
        value.as_str().try_into()
    }
}

impl Display for Slot {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if f.alternate() {
            let s = match self {
                Slot::A => console::style(self.as_str().to_uppercase()).red().bright(),
                Slot::B => console::style(self.as_str().to_uppercase()).blue().bright()
            };
            write!(f, "{s}")
        } else {
            write!(f, "{}", self.as_str())
        }
    }
}

#[derive(AsRef, Deref, DerefMut, PartialEq, Eq)]
pub struct ByteVec {
    data: Vec<u8>
}

impl ByteVec {
    pub(crate) fn new() -> Self {
        Vec::new().into()
    }

    pub fn from_len(len: u32) -> Self {
        ByteVec::from(format!("{len:08x}"))
    }

    pub fn as_decimal(&self) -> Result<u32> {
        let str = str::from_utf8(&self.data)?;
        u32::from_str(str).with_context(|| format!("String: \"{str}\""))
    }

    pub fn as_hexadecimal(&self) -> Result<u32> {
        let str = str::from_utf8(&self.data)?;
        u32::from_str_radix(str, 16).with_context(|| format!("String: \"{str}\""))
    }

    pub fn to_hexadecimal_string(&self) -> String {
        const NIBBLE_TO_HEX: fn(u8) -> char = |b: u8| -> char {
            debug_assert!(b < 0x10);
            (if b < 10 {
                b'0' + b
            } else {
                b'A' + b - 10
            }) as char
        };

        let mut string = String::new();

        for b in self.data.iter() {
            string.push(NIBBLE_TO_HEX(b >> 4));
            string.push(NIBBLE_TO_HEX(b & 0xF));
        }

        string
    }

    pub fn into_string(self) -> Result<String> {
        Ok(String::from_utf8(self.data)?)
    }
}

impl From<Vec<u8>> for ByteVec {
    fn from(data: Vec<u8>) -> Self {
        Self { data }
    }
}

impl From<&[u8]> for ByteVec {
    fn from(value: &[u8]) -> Self {
        Vec::from(value).into()
    }
}

impl From<&str> for ByteVec {
    fn from(value: &str) -> Self {
        Vec::from(value).into()
    }
}

impl From<String> for ByteVec {
    fn from(value: String) -> Self {
        value.into_bytes().into()
    }
}

impl FromIterator<u8> for ByteVec {
    fn from_iter<T: IntoIterator<Item = u8>>(iter: T) -> Self {
        iter.into_iter().collect::<Vec<u8>>().into()
    }
}

impl Debug for ByteVec {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", formatted_ascii(&self.data))
    }
}

impl Display for ByteVec {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.data.iter().map(|&b| b as char).collect::<String>())
    }
}

impl<T> PartialEq<T> for ByteVec
    where
        T: AsRef<[u8]>,
{
    fn eq(&self, other: &T) -> bool {
        self.data == other.as_ref()
    }
}


const MESSAGE_LEN: usize = 50;

#[derive(Clone)]
pub struct ProgressBar {
    bar: indicatif::ProgressBar,
}

impl ProgressBar {
    pub fn new(parts: u64, text: impl Into<String>) -> Self {
        if cfg!(test) {
            return Self::hidden();
        }

        let template = if parts == 0 {
            " {spinner} {msg} {elapsed_ms:>5.yellow}"
        } else {
            " {spinner} {msg} {elapsed_ms:>5.yellow} [{bar:20.cyan/blue}] {percent:>2}%"
        };

        let text = text.into();
        let truncated = console::truncate_str(&text, MESSAGE_LEN, "...");
        let message = console::pad_str(&truncated, MESSAGE_LEN, console::Alignment::Left, None).into_owned();

        let style = ProgressStyle::with_template(template).unwrap().progress_chars("#*-")
                                                          .with_key("elapsed_ms", |state: &indicatif::ProgressState, w: &mut dyn Write| {
                                                              w.write_str(Self::format_elapsed_ms(state.elapsed()).as_str()).unwrap()
                                                          });

        let bar = indicatif::ProgressBar::new(parts)
            .with_style(style)
            .with_message(message);

        bar.enable_steady_tick(Duration::from_millis(100));

        Self { bar }
    }

    pub fn hidden() -> ProgressBar {
        Self { bar: indicatif::ProgressBar::hidden() }
    }

    pub fn inc(&self) {
        self.bar.inc(1)
    }

    pub fn step<T, E>(&mut self, f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let value = f()?;
        self.inc();
        Ok(value)
    }

    pub fn suspend<F: FnOnce() -> R, R>(&self, f: F) -> R {
        self.bar.suspend(f)
    }

    pub fn ok(self) {
        self.bar.finish_and_clear();
        println!(" {} {} {:>5}", console::style("✔").green().bright(), self.bar.message(), console::style(Self::format_elapsed_ms(self.bar.elapsed())).yellow());
    }

    fn format_elapsed_ms(elapsed: Duration) -> String {
        let ms = elapsed.as_millis();
        if ms >= 1000 {
            let s = ms / 1000;
            let ds = (ms / 100) % 10;
            format!("{s}.{ds}s")
        } else {
            format!("{ms}ms")
        }
    }
}

impl Drop for ProgressBar {
    fn drop(&mut self) {
        if !self.bar.is_finished() {
            self.bar.finish_and_clear();
            eprintln!(" {} {} {:>5}", console::style("✗").red().bright(), self.bar.message(), console::style(Self::format_elapsed_ms(self.bar.elapsed())).yellow());
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct FirmwareVersion {
    model: u16,
    major: u16,
    variant: char,
    minor: u16,
    build: u16
}

impl FirmwareVersion {
    pub fn highlight_difference(left: &Self, right: &Self) -> (String, String) {
        if left.model != right.model {
            return (left.highlight_model(Style::new().red().bright()), right.highlight_model(Style::new().green().bright()));
        }
        if left.major != right.major {
            return (left.highlight_major(Style::new().red().bright()), right.highlight_major(Style::new().green().bright()));
        }
        if left.variant != right.variant {
            return (left.highlight_variant(Style::new().red().bright()), right.highlight_variant(Style::new().green().bright()));
        }
        if left.minor != right.minor {
            return (left.highlight_minor(Style::new().red().bright()), right.highlight_minor(Style::new().green().bright()));
        }
        if left.build != right.build {
            return (left.highlight_build(Style::new().red().bright()), right.highlight_build(Style::new().green().bright()));
        }
        (left.to_string(), right.to_string())
    }

    fn highlight_model(&self, style: Style) -> String {
        style.apply_to(self.to_string()).to_string()
    }

    fn highlight_major(&self, style: Style) -> String {
        format!("{}.{}", self.model, style.apply_to(format!("{}.{}.{}.{}", self.major, self.variant, self.minor, self.build)))
    }

    fn highlight_variant(&self, style: Style) -> String {
        format!("{}.{}.{}", self.model, self.major, style.apply_to(format!("{}.{}.{}", self.variant, self.minor, self.build)))
    }

    fn highlight_minor(&self, style: Style) -> String {
        format!("{}.{}.{}.{}", self.model, self.major, self.variant, style.apply_to(format!("{}.{}", self.minor, self.build)))
    }

    fn highlight_build(&self, style: Style) -> String {
        format!("{}.{}.{}.{}.{}", self.model, self.major, self.variant, self.minor, style.apply_to(self.build.to_string()))
    }
}

impl TryFrom<&str> for FirmwareVersion {
    type Error = anyhow::Error;
    fn try_from(value: &str) -> std::result::Result<Self, Self::Error> {
        let re = Regex::new(r"(\d+)\.(\d+)\.([A-Z])\.(\d+)\.(\d+)")?;
        let cap = re.captures(value).context("Firmware version regex does not match!")?;
        let model = u16::from_str(cap.get(1).context("Missing model number")?.as_str())?;
        let major = u16::from_str(cap.get(2).context("Missing major number")?.as_str())?;
        let variant = cap.get(3).context("Missing variant character")?.as_str().chars().next().context("Missing variant char")?;
        let minor = u16::from_str(cap.get(4).context("Missing minor number")?.as_str())?;
        let build = u16::from_str(cap.get(5).context("Missing build number")?.as_str())?;
        Ok(Self { model, major, variant, minor, build })
    }
}

impl Display for FirmwareVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}.{}.{}", self.model, self.major, self.variant, self.minor, self.build)
    }
}

pub trait CliStyle: Sized + Copy {
    fn style(&self) -> StyledObject<Self>;
}

impl CliStyle for u32 {
    fn style(&self) -> StyledObject<Self> {
        console::style((*self).into()).cyan()
    }
}

impl CliStyle for bool {
    fn style(&self) -> StyledObject<Self> {
        if *self {
            console::style(*self).green()
        } else {
            console::style(*self).red()
        }
    }
}