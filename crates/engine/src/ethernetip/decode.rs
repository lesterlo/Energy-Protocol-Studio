use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub class: u16,
    pub instance: u32,
    pub attribute: u16,
    pub kind: Kind,
}

impl Point {
    pub fn validate(self) -> Result<(), String> {
        if self.class == 0 || self.attribute == 0 {
            return Err("Class and attribute must be nonzero".into());
        }
        // Instance zero addresses the class itself.
        if self.kind == Kind::DemoMeter
            && (self.class != 4 || self.attribute != 3 || self.instance == 0)
        {
            return Err(
                "Select Assembly class 4, a nonzero instance and attribute 3 for the demo meter"
                    .into(),
            );
        }
        Ok(())
    }
}

const fn preset(
    name: &'static str,
    class: u16,
    instance: u32,
    attribute: u16,
    kind: Kind,
) -> (&'static str, Point) {
    (
        name,
        Point {
            class,
            instance,
            attribute,
            kind,
        },
    )
}

pub const PRESETS: &[(&str, Point)] = &[
    preset("Identity · Vendor ID", 1, 1, 1, Kind::Uint),
    preset("Identity · Device type", 1, 1, 2, Kind::Uint),
    preset("Identity · Product code", 1, 1, 3, Kind::Uint),
    preset("Identity · Revision", 1, 1, 4, Kind::Raw),
    preset("Identity · Status", 1, 1, 5, Kind::Uint),
    preset("Identity · Serial number", 1, 1, 6, Kind::Udint),
    preset("Identity · Product name", 1, 1, 7, Kind::ShortString),
    preset("Identity · State", 1, 1, 8, Kind::Usint),
    preset("Assembly · Data", 4, 100, 3, Kind::Raw),
    preset("Assembly · Size", 4, 100, 4, Kind::Uint),
    preset("TCP/IP Interface · Status", 0xf5, 1, 1, Kind::Udint),
    preset("TCP/IP Interface · Configuration", 0xf5, 1, 5, Kind::Raw),
    preset("Ethernet Link · Speed (Mbps)", 0xf6, 1, 1, Kind::Udint),
    preset("Ethernet Link · Flags", 0xf6, 1, 2, Kind::Udint),
    preset("Ethernet Link · Physical address", 0xf6, 1, 3, Kind::Raw),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Raw,
    Bool,
    Sint,
    Usint,
    Int,
    Uint,
    Dint,
    Udint,
    Lint,
    Ulint,
    Real,
    Lreal,
    ShortString,
    String,
    DemoMeter,
}

impl Kind {
    pub const ALL: [Self; 15] = [
        Self::Raw,
        Self::Bool,
        Self::Sint,
        Self::Usint,
        Self::Int,
        Self::Uint,
        Self::Dint,
        Self::Udint,
        Self::Lint,
        Self::Ulint,
        Self::Real,
        Self::Lreal,
        Self::ShortString,
        Self::String,
        Self::DemoMeter,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Raw => "Raw",
            Self::Bool => "BOOL",
            Self::Sint => "SINT",
            Self::Usint => "USINT",
            Self::Int => "INT",
            Self::Uint => "UINT",
            Self::Dint => "DINT",
            Self::Udint => "UDINT",
            Self::Lint => "LINT",
            Self::Ulint => "ULINT",
            Self::Real => "REAL",
            Self::Lreal => "LREAL",
            Self::ShortString => "SHORT_STRING",
            Self::String => "STRING",
            Self::DemoMeter => "Demo meter · 24 bytes",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Measurement {
    pub name: &'static str,
    pub unit: &'static str,
    pub value: Option<f32>,
    pub quality: u8,
    /// Byte offset of the REAL in the assembly. The next byte after it is quality.
    pub offset: usize,
}

#[derive(Debug, Clone)]
pub struct Sample {
    pub frame_id: u64,
    pub point: Point,
    pub time: SystemTime,
    pub latency: Duration,
    pub raw: Vec<u8>,
    pub value: String,
    pub measurements: Vec<Measurement>,
    pub decode_error: Option<String>,
}

impl Sample {
    pub(super) fn new(point: Point, raw: &[u8], latency: Duration) -> Self {
        let mut measurements = Vec::new();
        let decoded = decode(point.kind, raw, &mut measurements);
        let decode_error = decoded.as_ref().err().cloned();
        Self {
            frame_id: 0,
            point,
            time: SystemTime::now(),
            latency,
            raw: raw.to_vec(),
            value: decoded.unwrap_or_else(|_| format!("{} bytes", raw.len())),
            measurements,
            decode_error,
        }
    }
}

// The desktop lab uses a tagged assembly so unrelated device data cannot
// be mistaken for demo measurements based on the length alone.
const DEMO_FIELDS: [(&str, &str); 4] = [
    ("Voltage", "V"),
    ("Current", "A"),
    ("Active power", "W"),
    ("Frequency", "Hz"),
];

fn decode(kind: Kind, raw: &[u8], measurements: &mut Vec<Measurement>) -> Result<String, String> {
    let mismatch = || format!("Invalid {} data ({} bytes)", kind.label(), raw.len());
    let value = match kind {
        Kind::Raw => format!("{} bytes", raw.len()),
        Kind::Bool => match raw {
            [0] => "false".into(),
            [1 | 255] => "true".into(),
            _ => return Err(mismatch()),
        },
        Kind::Sint => i8::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::Usint => u8::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::Int => i16::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::Uint => u16::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::Dint => i32::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::Udint => u32::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::Lint => i64::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::Ulint => u64::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::Real => f32::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::Lreal => f64::from_le_bytes(raw.try_into().map_err(|_| mismatch())?).to_string(),
        Kind::ShortString | Kind::String => {
            let (len, data) = match (kind, raw) {
                (Kind::ShortString, [n, data @ ..]) => (usize::from(*n), data),
                (Kind::String, [lo, hi, data @ ..]) => {
                    (usize::from(u16::from_le_bytes([*lo, *hi])), data)
                }
                _ => return Err(mismatch()),
            };
            if data.len() != len {
                return Err(mismatch());
            }
            std::str::from_utf8(data)
                .map_err(|_| mismatch())?
                .to_owned()
        }
        Kind::DemoMeter => {
            let Some(records) = raw
                .strip_prefix(b"EPT1")
                .filter(|r| r.len() == DEMO_FIELDS.len() * 5)
            else {
                return Err("Demo meter expects a 24-byte EPT1 assembly".into());
            };
            for (i, ((name, unit), &[a, b, c, d, quality])) in DEMO_FIELDS
                .into_iter()
                .zip(records.as_chunks::<5>().0)
                .enumerate()
            {
                let value = f32::from_le_bytes([a, b, c, d]);
                measurements.push(Measurement {
                    name,
                    unit,
                    offset: 4 + 5 * i,
                    quality,
                    value: (quality == 1 && value.is_finite()).then_some(value),
                });
            }
            let valid = measurements.iter().filter(|m| m.value.is_some()).count();
            format!("{valid}/{} valid", DEMO_FIELDS.len())
        }
    };
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_width_endianness_and_string_lengths() {
        for (kind, raw, expected) in [
            (Kind::Bool, &[255][..], "true"),
            (Kind::Bool, &[0], "false"),
            (Kind::Sint, &[255], "-1"),
            (Kind::Usint, &[255], "255"),
            (Kind::Int, &[0, 128], "-32768"),
            (Kind::Uint, &[0, 128], "32768"),
            (Kind::Dint, &[254, 255, 255, 255], "-2"),
            (Kind::Udint, &[0, 0, 0, 1], "16777216"),
            (Kind::Lint, &[255; 8], "-1"),
            (Kind::Ulint, &[255; 8], "18446744073709551615"),
            (Kind::Real, &[0, 0, 192, 63], "1.5"),
            (Kind::Lreal, &[0, 0, 0, 0, 0, 0, 4, 192], "-2.5"),
            (Kind::ShortString, b"\x03abc", "abc"),
            (Kind::String, b"\x02\x00ab", "ab"),
        ] {
            assert_eq!(decode(kind, raw, &mut Vec::new()).unwrap(), expected);
            assert!(decode(kind, &raw[1..], &mut Vec::new()).is_err());
        }
        assert!(decode(Kind::String, b"\x01\x00ab", &mut Vec::new()).is_err());
        assert!(decode(Kind::ShortString, &[1, 255], &mut Vec::new()).is_err());
        for (_, point) in PRESETS {
            point.validate().unwrap();
        }
    }

    #[test]
    fn demo_meter_quality_zero_nan_and_invalid_image() {
        let mut raw = b"EPT1".to_vec();
        for i in 0..4 {
            raw.extend((i as f32).to_le_bytes());
            raw.push(1);
        }
        let point = Point {
            class: 4,
            instance: 100,
            attribute: 3,
            kind: Kind::DemoMeter,
        };
        let sample = Sample::new(point, &raw, Duration::ZERO);
        assert_eq!(sample.value, "4/4 valid");
        for (i, m) in sample.measurements.iter().enumerate() {
            assert_eq!(m.value, Some(i as f32));
            assert_eq!(m.unit, ["V", "A", "W", "Hz"][i]);
            assert_eq!(m.offset, [4, 9, 14, 19][i]);
        }
        raw[8] = 2;
        raw[13] = 0;
        raw[14..18].copy_from_slice(&f32::NAN.to_le_bytes());
        raw[19..23].copy_from_slice(&f32::INFINITY.to_le_bytes());
        let sample = Sample::new(point, &raw, Duration::ZERO);
        assert_eq!(sample.value, "0/4 valid");
        assert!(sample.measurements.iter().all(|m| m.value.is_none()));
        assert_eq!(sample.measurements[0].quality, 2);
        let mut wrong_tag = raw.clone();
        wrong_tag[3] = b'2';
        raw.push(0);
        for data in [&raw[..23], &raw[..], &wrong_tag[..]] {
            let bad = Sample::new(point, data, Duration::ZERO);
            assert!(bad.decode_error.is_some() && bad.measurements.is_empty());
            assert_eq!(bad.raw, data);
        }
    }
}
