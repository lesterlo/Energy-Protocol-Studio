//! Passive IEC 61850-8-1 GOOSE. Input includes the Ethernet header, without FCS.
pub mod capture;
mod simulator;
use crate::{Error, Value, ffi};
use serde::Serialize;
pub use simulator::{STREAM_APP_IDS, STREAM_COUNT, Simulator};
use std::fmt::{self, Display};

pub const MAX_FRAME: usize = 1518;
const MAX_NODES: usize = 256;
const MAX_DEPTH: usize = 8;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Frame {
    pub src: [u8; 6],
    pub dst: [u8; 6],
    pub app_id: u16,
    pub vlan: Option<Vlan>,
    pub go_cb_ref: String,
    pub go_id: String,
    pub data_set: String,
    pub ttl_ms: u32,
    pub st_num: u32,
    pub sq_num: u32,
    pub conf_rev: u32,
    /// PDU field 7, as reported by GooseSubscriber_isTest.
    pub test: bool,
    /// S-bit in the first reserved header word, independent of PDU field 7.
    pub simulation: bool,
    pub nds_com: bool,
    pub timestamp_ms: u64,
    pub values: Vec<Data>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Vlan {
    pub id: u16,
    pub priority: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Data {
    Scalar(Value),
    Array(Vec<Data>),
    Structure(Vec<Data>),
    Octets(Vec<u8>),
    BinaryTime(Vec<u8>),
}

impl Display for Data {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scalar(v) => v.fmt(f),
            Self::Octets(bytes) | Self::BinaryTime(bytes) => {
                for b in bytes {
                    write!(f, "{b:02x}")?;
                }
                Ok(())
            }
            Self::Structure(items) | Self::Array(items) => {
                let (open, close) = if matches!(self, Self::Array(_)) {
                    ("[", "]")
                } else {
                    ("{", "}")
                };
                f.write_str(open)?;
                for (i, item) in items.iter().enumerate() {
                    if i != 0 {
                        f.write_str(", ")?;
                    }
                    item.fmt(f)?;
                }
                f.write_str(close)
            }
        }
    }
}

fn copy_values(data: Vec<ffi::GooseData>) -> Result<Vec<Data>, Error> {
    use ffi::DataKind;
    data.into_iter()
        .map(|item| {
            Ok(match item.kind {
                DataKind::Scalar => Data::Scalar(item.scalar.try_into()?),
                DataKind::Array => Data::Array(copy_values(item.children)?),
                DataKind::Structure => Data::Structure(copy_values(item.children)?),
                DataKind::Octets => Data::Octets(item.bytes),
                DataKind::BinaryTime => Data::BinaryTime(item.bytes),
                _ => return Err(Error("Unsupported GOOSE value".into())),
            })
        })
        .collect()
}

/// Decode one untagged or single 802.1Q-tagged frame. No subscription state,
/// socket, native pointer or borrowed packet storage survives this call.
pub fn decode(frame: &[u8]) -> Result<Frame, Error> {
    if !(22..=MAX_FRAME).contains(&frame.len()) {
        return Err(Error("Invalid Ethernet frame length".into()));
    }
    let (header, vlan) = if frame[12..14] == [0x81, 0x00] {
        // The pinned receiver masks off the high VLAN ID bit and misreads PCP.
        let tci = u16::from_be_bytes([frame[14], frame[15]]);
        (
            18,
            Some(Vlan {
                id: tci & 0xfff,
                priority: (tci >> 13) as u8,
            }),
        )
    } else {
        (14, None)
    };
    if frame[header - 2..header] != [0x88, 0xb8] {
        return Err(Error("Expected GOOSE EtherType 0x88b8".into()));
    }
    let payload = &frame[header..];
    let length = u16::from_be_bytes([payload[2], payload[3]]) as usize;
    if !(8..=1500).contains(&length)
        || payload.len() < length
        || (payload.len() > length && frame.len() > 60)
    {
        return Err(Error("Invalid GOOSE length".into()));
    }
    let entries = validate(&payload[8..length])
        .ok_or_else(|| Error("Malformed or unsupported GOOSE APDU".into()))?;
    // SAFETY: Only bounded, complete definite-length BER with checked field
    // types, sizes, entry count and nesting reaches the synchronous C parser.
    let message = unsafe { ffi::decode_goose(&mut frame[..header + length].to_vec()) }?;
    let values = copy_values(message.values)?;
    if values.len() != entries {
        return Err(Error("Incomplete GOOSE dataset".into()));
    }
    Ok(Frame {
        src: message.src,
        dst: message.dst,
        app_id: message.app_id,
        vlan,
        go_cb_ref: message.go_cb_ref,
        go_id: message.go_id,
        data_set: message.data_set,
        ttl_ms: message.ttl_ms,
        st_num: message.st_num,
        sq_num: message.sq_num,
        conf_rev: message.conf_rev,
        test: message.test,
        simulation: payload[4] & 0x80 != 0,
        nds_com: message.nds_com,
        timestamp_ms: message.timestamp_ms,
        values,
    })
}

fn field<'a>(input: &mut &'a [u8], tag: u8) -> Option<&'a [u8]> {
    let (&actual, rest) = input.split_first()?;
    if actual != tag {
        return None;
    }
    let (&len, rest) = rest.split_first()?;
    let (size, bytes) = match len {
        0..=127 => (usize::from(len), rest),
        0x81 => (usize::from(*rest.first()?), &rest[1..]),
        0x82 => (
            usize::from(u16::from_be_bytes([*rest.first()?, *rest.get(1)?])),
            &rest[2..],
        ),
        _ => return None,
    };
    let (value, remaining) = bytes.split_at_checked(size)?;
    *input = remaining;
    Some(value)
}

fn unsigned(bytes: &[u8]) -> Option<u32> {
    if bytes.first()? & 0x80 != 0 || bytes.len() > 5 || (bytes.len() == 5 && bytes[0] != 0) {
        return None;
    }
    Some(
        bytes
            .iter()
            .fold(0u32, |value, b| (value << 8) | u32::from(*b)),
    )
}

fn visible(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| (32..=126).contains(b))
}

fn reference(bytes: &[u8]) -> Option<()> {
    ((1..=129).contains(&bytes.len()) && visible(bytes)).then_some(())
}

// Accept the mandatory sequence and the three ASN.1 optional/default fields.
// Upstream silently ignores some malformed fields and count mismatches.
fn validate(mut bytes: &[u8]) -> Option<usize> {
    let mut pdu = field(&mut bytes, 0x61)?;
    bytes.is_empty().then_some(())?;
    reference(field(&mut pdu, 0x80)?)?;
    unsigned(field(&mut pdu, 0x81)?)?;
    reference(field(&mut pdu, 0x82)?)?;
    if pdu.first() == Some(&0x83) {
        reference(field(&mut pdu, 0x83)?)?;
    }
    (field(&mut pdu, 0x84)?.len() == 8).then_some(())?;
    unsigned(field(&mut pdu, 0x85)?)?;
    unsigned(field(&mut pdu, 0x86)?)?;
    if pdu.first() == Some(&0x87) {
        (field(&mut pdu, 0x87)?.len() == 1).then_some(())?;
    }
    unsigned(field(&mut pdu, 0x88)?)?;
    if pdu.first() == Some(&0x89) {
        (field(&mut pdu, 0x89)?.len() == 1).then_some(())?;
    }
    let count = unsigned(field(&mut pdu, 0x8a)?)? as usize;
    let mut remaining = MAX_NODES;
    let actual = dataset(field(&mut pdu, 0xab)?, 0, &mut remaining)?;
    (count == actual && pdu.is_empty()).then_some(count)
}

fn dataset(mut data: &[u8], depth: usize, remaining: &mut usize) -> Option<usize> {
    if data.is_empty() || depth > MAX_DEPTH {
        return None;
    }
    let mut count = 0;
    while let Some(&tag) = data.first() {
        *remaining = remaining.checked_sub(1)?;
        let value = field(&mut data, tag)?;
        let size = value.len();
        match tag {
            0xa1 | 0xa2 => {
                dataset(value, depth + 1, remaining)?;
            }
            0x83 if size == 1 => {}
            0x84 if (2..=513).contains(&size)
                && value[0] <= 7
                && value[size - 1] & ((1 << value[0]) - 1) == 0 => {}
            0x85 if (1..=8).contains(&size) => {}
            0x86 if (1..=8).contains(&size) && value[0] & 0x80 == 0 => {}
            0x87 if (size == 5 && value[0] == 8) || (size == 9 && value[0] == 11) => {}
            0x89 if size > 0 => {}
            0x8a if visible(value) => {}
            0x8c if matches!(size, 4 | 6) => {}
            0x91 if size == 8 => {}
            _ => return None,
        }
        count += 1;
    }
    Some(count)
}
