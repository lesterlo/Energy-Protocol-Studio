use super::{Mapping, demo};
use std::ops::Range;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Fcs {
    #[default]
    Unknown,
    Stripped,
    Included,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Layout {
    #[default]
    Raw,
    Demo,
    DemoReturn,
    Manual(Mapping),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Link {
    pub session: u64,
    pub number: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub src: String,
    pub dst: String,
    pub vlan: Option<u16>,
    pub frame_id: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Good,
    Invalid,
    Unknown,
    BadIops,
    BadApdu,
    NonFinite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Apdu {
    pub cycle: u16,
    pub data_status: u8,
    pub transfer_status: u8,
}

impl Apdu {
    // Only normal, primary provider data in RUN. Redundant/backup and
    // ignored status require configuration outside this offline fixture.
    pub fn usable(self) -> bool {
        self.transfer_status == 0 && self.data_status == 0x35
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub link: Link,
    pub time_ns: u64,
    pub value: Option<f64>,
    pub quality: Quality,
    pub code: Option<u8>,
    pub iops: Option<u8>,
    pub iocs: Option<u8>,
    pub iops_good: Option<bool>,
    pub iocs_good: Option<bool>,
    /// All evidence offsets are absolute within the original Ethernet frame.
    pub bytes: Range<usize>,
    pub quality_byte: Option<usize>,
    pub iops_byte: Option<usize>,
    pub iocs_byte: Option<usize>,
}

#[derive(Debug, PartialEq)]
pub struct Reading {
    pub name: String,
    pub unit: String,
    pub slot: Option<u16>,
    pub sample: Sample,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub link: Link,
    pub time_ns: u64,
    pub stream_id: Option<u64>,
    pub key: Option<Key>,
    pub raw: Vec<u8>,
    pub kind: &'static str,
    pub reason: Option<String>,
    pub apdu: Option<Apdu>,
    pub data_start: usize,
    /// In IOCR order, input IOPS or return IOCS.
    pub status: Vec<u8>,
}

fn mac(bytes: &[u8]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    )
}

impl Frame {
    /// Parse the Ethernet header only. Never infer a trailer from the tail.
    pub fn parse(link: Link, time_ns: u64, raw: Vec<u8>) -> Self {
        let mut f = Self {
            link,
            time_ns,
            raw,
            stream_id: None,
            key: None,
            kind: "Malformed",
            reason: None,
            apdu: None,
            data_start: 0,
            status: Vec::new(),
        };
        if !(14..=1522).contains(&f.raw.len()) {
            f.reason = Some("Invalid Ethernet length".into());
            return f;
        }
        let word = |i| u16::from_be_bytes([f.raw[i], f.raw[i + 1]]);
        let mut ty = 12;
        let mut vlan = None;
        if word(ty) == 0x8100 {
            if f.raw.len() < 18 {
                f.reason = Some("Truncated VLAN tag".into());
                return f;
            }
            vlan = Some(word(14) & 0x0fff);
            ty = 16;
        }
        if word(ty) != 0x8892 {
            f.kind = "Ethernet";
            f.reason = Some("Unsupported EtherType or VLAN encapsulation".into());
            return f;
        }
        if f.raw.len() < ty + 4 || vlan == Some(4095) {
            f.reason = Some("Missing FrameID or reserved VLAN".into());
            return f;
        }
        f.data_start = ty + 4;
        let frame_id = word(ty + 2);
        f.key = Some(Key {
            src: mac(&f.raw[6..12]),
            dst: mac(&f.raw[..6]),
            vlan,
            frame_id,
        });
        f.kind = match frame_id {
            0xc000..=0xfbff => "RT_CLASS_1",
            0xfefc..=0xfeff => "DCP",
            0xfc01 | 0xfe01 => "Alarm",
            _ => "Other PN-RT",
        };
        f.reason = Some(
            if f.cyclic() {
                "Select an IO layout"
            } else {
                "Unsupported for cyclic decoding"
            }
            .into(),
        );
        f
    }

    pub fn cyclic(&self) -> bool {
        self.kind == "RT_CLASS_1"
    }

    /// Re-decode only after confirming the exact frame extent and FCS policy.
    pub fn decode(&mut self, layout: &Layout, fcs: Fcs) -> Vec<Reading> {
        self.apdu = None;
        self.status.clear();
        if !self.cyclic() {
            return Vec::new();
        }
        let data_len = match layout {
            Layout::Raw => {
                self.reason = Some("Select an IO layout".into());
                return Vec::new();
            }
            Layout::Demo | Layout::DemoReturn => demo::IO_BYTES,
            Layout::Manual(m) => {
                if let Err(reason) = m.validate() {
                    self.reason = Some(reason);
                    return Vec::new();
                }
                m.bytes + m.padding
            }
        };
        let fcs_len = match fcs {
            Fcs::Included => 4,
            Fcs::Stripped => 0,
            Fcs::Unknown => {
                self.reason = Some("Unknown FCS convention".into());
                return Vec::new();
            }
        };
        let trailer = self.data_start + data_len;
        let expected = trailer + 4 + fcs_len;
        if self.raw.len() != expected {
            self.reason = Some(format!(
                "Expected {expected} bytes, received {}",
                self.raw.len()
            ));
            return Vec::new();
        }
        if matches!(layout, Layout::Demo | Layout::DemoReturn)
            && !demo::matches(&self.raw[self.data_start..trailer], *layout == Layout::Demo)
        {
            self.reason = Some("Frame does not match the selected demo direction or format".into());
            return Vec::new();
        }
        self.reason = None;
        self.apdu = Some(Apdu {
            cycle: u16::from_be_bytes([self.raw[trailer], self.raw[trailer + 1]]),
            data_status: self.raw[trailer + 2],
            transfer_status: self.raw[trailer + 3],
        });
        match layout {
            Layout::Demo => demo::inputs(self),
            Layout::DemoReturn => {
                self.status
                    .extend(&self.raw[self.data_start..self.data_start + 4]);
                Vec::new()
            }
            Layout::Manual(m) => m.readings(self),
            Layout::Raw => unreachable!(),
        }
    }

    pub(super) fn sample(
        &self,
        value: f64,
        bytes: Range<usize>,
        quality_byte: Option<usize>,
        provider: Option<(usize, u8)>,
        consumer: Option<(usize, u8)>,
    ) -> Sample {
        let code = quality_byte.map(|i| self.raw[i]);
        let iops_byte = provider.map(|(i, _)| i);
        let iocs_byte = consumer.map(|(i, _)| i);
        let status = |(i, mask): (usize, u8)| self.raw[i] & mask == mask;
        let quality = if !self.apdu.unwrap().usable() {
            Quality::BadApdu
        } else if let Some((offset, mask)) = provider {
            if self.raw[offset] & mask != mask {
                Quality::BadIops
            } else {
                match code {
                    Some(0) => Quality::Invalid,
                    Some(value) if value != demo::VALID => Quality::Unknown,
                    _ if !value.is_finite() => Quality::NonFinite,
                    _ => Quality::Good,
                }
            }
        } else {
            Quality::Unknown
        };
        Sample {
            link: self.link,
            time_ns: self.time_ns,
            value: value.is_finite().then_some(value),
            quality,
            code,
            iops_good: provider.map(status),
            iocs_good: consumer.map(status),
            iops: iops_byte.map(|i| self.raw[i]),
            iocs: iocs_byte.map(|i| self.raw[i]),
            bytes,
            quality_byte,
            iops_byte,
            iocs_byte,
        }
    }
}
