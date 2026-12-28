use super::{Frame, Reading};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Input,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bit(u8),
    U16,
    I16,
    U32,
    I32,
    F32,
}

impl Kind {
    fn width(self) -> usize {
        match self {
            Self::Bit(_) => 1,
            Self::U16 | Self::I16 => 2,
            _ => 4,
        }
    }

    fn number(self, raw: &[u8], little: bool) -> f64 {
        let mut bytes = [0; 4];
        let n = raw.len();
        bytes[..n].copy_from_slice(raw);
        if little {
            bytes[..n].reverse()
        }
        let short = [bytes[0], bytes[1]];
        match self {
            Self::Bit(bit) => f64::from((bytes[0] >> bit) & 1),
            Self::U16 => u16::from_be_bytes(short).into(),
            Self::I16 => i16::from_be_bytes(short).into(),
            Self::U32 => u32::from_be_bytes(bytes).into(),
            Self::I32 => i32::from_be_bytes(bytes).into(),
            Self::F32 => f32::from_be_bytes(bytes).into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub offset: usize,
    pub mask: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    pub name: String,
    pub unit: String,
    pub offset: usize,
    pub kind: Kind,
    pub little_endian: bool,
    pub scale: f64,
    pub iops: Option<Status>,
    pub iocs: Option<Status>,
}

impl Default for Point {
    fn default() -> Self {
        Self {
            name: "Value".into(),
            unit: String::new(),
            offset: 0,
            kind: Kind::U16,
            little_endian: false,
            scale: 1.,
            iops: None,
            iocs: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mapping {
    pub direction: Direction,
    /// IO and in-stream status bytes, excluding pre-APDU padding.
    pub bytes: usize,
    pub padding: usize,
    pub period_ms: Option<u16>,
    pub points: Vec<Point>,
}

impl Default for Mapping {
    fn default() -> Self {
        Self {
            direction: Direction::Input,
            bytes: 40,
            padding: 0,
            period_ms: None,
            points: vec![Point::default()],
        }
    }
}

impl Mapping {
    pub fn validate(&self) -> Result<(), String> {
        // FrameID and APDU consume six bytes of the 1500-byte payload.
        if self.bytes == 0 || !(40..=1494).contains(&self.bytes.saturating_add(self.padding)) {
            return Err("Expected 40–1494 IO bytes including padding".into());
        }
        if self.period_ms.is_some_and(|ms| !(1..=1023).contains(&ms)) {
            return Err("Use a period of 1–1023 ms or leave it unknown".into());
        }
        if !(1..=256).contains(&self.points.len()) {
            return Err("Configure 1–256 points".into());
        }
        let mut names = HashSet::new();
        let mut bits = vec![0u8; self.bytes];
        let mut statuses = vec![None; self.bytes];
        for p in &self.points {
            let name = p.name.trim();
            if name.is_empty()
                || name.chars().count() > 100
                || p.unit.chars().count() > 24
                || !names.insert(name)
            {
                return Err(
                    "Use unique point names of 1–100 characters and units up to 24 characters"
                        .into(),
                );
            }
            if !p.scale.is_finite() || p.scale == 0. {
                return Err(format!("{name} needs a finite nonzero scale"));
            }
            let mask = match p.kind {
                Kind::Bit(i @ 0..=7) => 1 << i,
                Kind::Bit(_) => return Err("Bit index must be 0–7".into()),
                _ => 0xff,
            };
            let end = p.offset.saturating_add(p.kind.width());
            if end > self.bytes {
                return Err(format!("{name} exceeds the IO bytes"));
            }
            for i in p.offset..end {
                if bits[i] & mask != 0 || statuses[i].is_some() {
                    return Err(format!("Overlapping data at byte {i}"));
                }
                bits[i] |= mask;
            }
            for (provider, status) in [(true, p.iops), (false, p.iocs)] {
                let Some(Status { offset, mask }) = status else {
                    continue;
                };
                if offset >= self.bytes || mask == 0 {
                    return Err(format!("{name} has an invalid status offset or mask"));
                }
                // Multiple points may share one module's status, but the
                // same byte cannot simultaneously mean IOPS and IOCS.
                if bits[offset] != 0 || statuses[offset].is_some_and(|v| v != (provider, mask)) {
                    return Err(format!("Conflicting status at byte {offset}"));
                }
                statuses[offset] = Some((provider, mask));
            }
        }
        Ok(())
    }

    pub(super) fn readings(&self, f: &Frame) -> Vec<Reading> {
        let status = |v: Status| (f.data_start + v.offset, v.mask);
        self.points
            .iter()
            .map(|p| {
                let start = f.data_start + p.offset;
                let bytes = start..start + p.kind.width();
                let number = p.kind.number(&f.raw[bytes.clone()], p.little_endian) * p.scale;
                Reading {
                    name: p.name.clone(),
                    unit: p.unit.clone(),
                    slot: None,
                    sample: f.sample(number, bytes, None, p.iops.map(status), p.iocs.map(status)),
                }
            })
            .collect()
    }
}
