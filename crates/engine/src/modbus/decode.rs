//! Interpret wire bytes without changing the recorded request or response.
use std::fmt;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Abcd,
    Badc,
    Cdab,
    Dcba,
}

impl Order {
    pub const ALL: [Self; 4] = [Self::Abcd, Self::Badc, Self::Cdab, Self::Dcba];
}
impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Abcd => "ABCD",
            Self::Badc => "BADC",
            Self::Cdab => "CDAB",
            Self::Dcba => "DCBA",
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    U8,
    I8,
    #[default]
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    F32,
    F64,
    Bool,
    Ascii,
    Utf8,
    Bcd,
    Hex,
    Binary,
}

impl Kind {
    pub const ALL: [Self; 16] = [
        Self::U8,
        Self::I8,
        Self::U16,
        Self::I16,
        Self::U32,
        Self::I32,
        Self::U64,
        Self::I64,
        Self::F32,
        Self::F64,
        Self::Bool,
        Self::Ascii,
        Self::Utf8,
        Self::Bcd,
        Self::Hex,
        Self::Binary,
    ];
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ascii => f.write_str("ASCII"),
            Self::Utf8 => f.write_str("UTF-8"),
            Self::Bcd => f.write_str("BCD"),
            _ => write!(f, "{self:?}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Unsigned(u64),
    Signed(i64),
    Float(f64),
    Bool(bool),
    Text(String),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsigned(v) => v.fmt(f),
            Self::Signed(v) => v.fmt(f),
            Self::Float(v) if *v != 0. && !(1e-6..1e12).contains(&v.abs()) => write!(f, "{v:e}"),
            Self::Float(v) => v.fmt(f),
            Self::Bool(v) => v.fmt(f),
            Self::Text(v) => f.write_str(v),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Format {
    pub kind: Kind,
    pub order: Order,
    /// Byte count for variable-length data, excluding register padding.
    pub length: usize,
    pub bit_offset: u8,
    pub bit_width: u8,
    pub scale: f64,
    pub addend: f64,
    pub invalid_raw: Vec<String>,
}

impl Default for Format {
    fn default() -> Self {
        Self {
            kind: Kind::U16,
            order: Order::Abcd,
            length: 0,
            bit_offset: 0,
            bit_width: 0,
            scale: 1.,
            addend: 0.,
            invalid_raw: vec![],
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

impl Format {
    pub fn bytes(&self) -> usize {
        use Kind::*;
        match self.kind {
            U8 | I8 => 1,
            U16 | I16 | Bool => 2,
            U32 | I32 | F32 => 4,
            U64 | I64 | F64 => 8,
            Ascii | Utf8 | Bcd | Hex | Binary => self.length,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        use Kind::*;
        if !(1..=260).contains(&self.bytes()) || (self.kind == Bcd && self.length > 8) {
            return Err("Expected 1–260 bytes (BCD 1–8)".into());
        }
        if !self.scale.is_finite() || !self.addend.is_finite() {
            return Err("Scale and addend must be finite".into());
        }
        if matches!(self.kind, Bool | Ascii | Utf8 | Hex | Binary)
            && (self.scale != 1. || self.addend != 0.)
        {
            return Err("Only numeric values can be scaled".into());
        }
        let valid_bits = match self.kind {
            Bool => self.bit_width == 0 && self.bit_offset < 16,
            U8 | I8 | U16 | I16 | U32 | I32 | U64 | I64 => {
                (self.bit_width > 0 || self.bit_offset == 0)
                    && usize::from(self.bit_offset) + usize::from(self.bit_width)
                        <= self.bytes() * 8
            }
            _ => self.bit_width == 0 && self.bit_offset == 0,
        };
        if !valid_bits {
            return Err("Invalid bit offset or width for this type".into());
        }
        Ok(())
    }

    pub fn canonical(&self, wire: &[u8]) -> Result<Vec<u8>, String> {
        self.validate()?;
        if self.kind == Kind::Bool && wire.len() == 1 {
            if wire[0] > 1 || self.bit_offset != 0 {
                return Err("Expected a normalized coil or input bit".into());
            }
            return Ok(wire.to_vec());
        }
        let n = self.bytes();
        let padded = n.next_multiple_of(2);
        if wire.len() != padded && !(wire.len() == n && (n == 1 || self.order == Order::Abcd)) {
            return Err(format!(
                "Expected {padded} wire bytes for {}, received {}",
                self.kind,
                wire.len()
            ));
        }
        let mut bytes = wire.to_vec();
        if bytes.len() > 1 {
            // Reversing every byte reverses the word order and swaps each pair.
            if matches!(self.order, Order::Cdab | Order::Dcba) {
                bytes.reverse();
            }
            if matches!(self.order, Order::Badc | Order::Cdab) {
                for pair in bytes.as_chunks_mut::<2>().0 {
                    pair.swap(0, 1);
                }
            }
        }
        bytes.truncate(n);
        Ok(bytes)
    }

    pub fn decode(&self, wire: &[u8]) -> Result<Value, String> {
        use Kind::*;
        let mut bytes = self.canonical(wire)?;
        if !self.invalid_raw.is_empty() && self.invalid_raw.contains(&hex(&bytes)) {
            return Err(format!("Invalid raw code {}", hex(&bytes)));
        }
        match self.kind {
            Hex => return Ok(Value::Text(hex(&bytes))),
            Binary => {
                return Ok(Value::Text(
                    bytes.iter().map(|b| format!("{b:08b}")).collect(),
                ));
            }
            Ascii | Utf8 => {
                while matches!(bytes.last(), Some(0 | 32)) {
                    bytes.pop();
                }
                if self.kind == Ascii && bytes.iter().any(|b| !(32..=126).contains(b)) {
                    return Err("Non-printable ASCII byte".into());
                }
                let text = String::from_utf8(bytes).map_err(|e| {
                    format!("Invalid UTF-8 at byte {}", e.utf8_error().valid_up_to())
                })?;
                return Ok(Value::Text(text));
            }
            _ => {}
        }
        let raw = bytes.iter().fold(0u64, |v, &b| (v << 8) | u64::from(b));
        let value = match self.kind {
            Bool => return Ok(Value::Bool(raw >> self.bit_offset & 1 != 0)),
            Bcd => {
                let mut value = 0u64;
                for byte in bytes {
                    if byte >> 4 > 9 || byte & 15 > 9 {
                        return Err("Invalid BCD digit".into());
                    }
                    value = value * 100 + u64::from(byte >> 4) * 10 + u64::from(byte & 15);
                }
                Value::Unsigned(value)
            }
            F32 | F64 => {
                let value = if self.kind == F32 {
                    f64::from(f32::from_bits(raw as u32))
                } else {
                    f64::from_bits(raw)
                };
                if !value.is_finite() {
                    return Err(format!("Non-finite {} ({value})", self.kind));
                }
                Value::Float(value)
            }
            _ => {
                let width = if self.bit_width == 0 {
                    bytes.len() * 8
                } else {
                    self.bit_width.into()
                };
                let shift = 64 - width;
                let bits = (raw >> self.bit_offset) << shift;
                if matches!(self.kind, I8 | I16 | I32 | I64) {
                    Value::Signed((bits as i64) >> shift)
                } else {
                    Value::Unsigned(bits >> shift)
                }
            }
        };
        if self.scale == 1. && self.addend == 0. {
            return Ok(value);
        }
        let numeric = match value {
            Value::Unsigned(v) => v as f64,
            Value::Signed(v) => v as f64,
            Value::Float(v) => v,
            _ => unreachable!(),
        };
        let scaled = numeric.mul_add(self.scale, self.addend);
        if !scaled.is_finite() {
            return Err("Scaled value overflow".into());
        }
        Ok(Value::Float(scaled))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn format(kind: Kind) -> Format {
        Format {
            kind,
            ..Default::default()
        }
    }

    #[test]
    fn orders_apply_to_entire_value() {
        for (order, wire) in
            Order::ALL
                .into_iter()
                .zip([*b"ABCDEFGH", *b"BADCFEHG", *b"GHEFCDAB", *b"HGFEDCBA"])
        {
            let mut f = Format {
                order,
                ..format(Kind::U64)
            };
            assert_eq!(
                f.decode(&wire),
                Ok(Value::Unsigned(u64::from_be_bytes(*b"ABCDEFGH")))
            );
            f.kind = Kind::I64;
            assert_eq!(f.decode(&[255; 8]), Ok(Value::Signed(-1)));
        }
        for (order, wire) in Order::ALL.into_iter().zip([
            [0x43, 0x66, 0, 0],
            [0x66, 0x43, 0, 0],
            [0, 0, 0x43, 0x66],
            [0, 0, 0x66, 0x43],
        ]) {
            assert_eq!(
                Format {
                    order,
                    ..format(Kind::F32)
                }
                .decode(&wire),
                Ok(Value::Float(230.))
            );
        }
    }
    #[test]
    fn compact_float_display() {
        assert_eq!(Value::Float(0.).to_string(), "0");
        assert_eq!(Value::Float(-1e-6).to_string(), "-0.000001");
        assert_eq!(Value::Float(1e-42).to_string(), "1e-42");
        assert_eq!(Value::Float(-1e12).to_string(), "-1e12");
    }

    #[test]
    fn signed_values_bits_and_scaling() {
        assert_eq!(format(Kind::I8).decode(&[128]), Ok(Value::Signed(-128)));
        assert_eq!(
            format(Kind::I64).decode(&i64::MIN.to_be_bytes()),
            Ok(Value::Signed(i64::MIN))
        );
        assert_eq!(
            format(Kind::U64).decode(&[255; 8]),
            Ok(Value::Unsigned(u64::MAX))
        );
        assert_eq!(
            Format {
                bit_offset: 4,
                bit_width: 4,
                ..format(Kind::I16)
            }
            .decode(&[0, 0xf0]),
            Ok(Value::Signed(-1))
        );
        assert_eq!(
            Format {
                scale: 2.,
                addend: -1.,
                ..Format::default()
            }
            .decode(&[0, 3]),
            Ok(Value::Float(5.))
        );
        assert_eq!(
            Format {
                bit_offset: 15,
                ..format(Kind::Bool)
            }
            .decode(&[128, 0]),
            Ok(Value::Bool(true))
        );
        assert!(
            Format {
                bit_offset: 64,
                bit_width: 1,
                ..format(Kind::I64)
            }
            .decode(&[0; 8])
            .is_err()
        );
        assert!(format(Kind::F64).decode(&f64::NAN.to_be_bytes()).is_err());
        assert!(
            Format {
                scale: f64::MAX,
                ..Format::default()
            }
            .decode(&[0, 2])
            .is_err()
        );
        assert!(
            Format {
                invalid_raw: vec!["7F800000".into()],
                ..format(Kind::F32)
            }
            .decode(&f32::INFINITY.to_be_bytes())
            .unwrap_err()
            .contains("Invalid raw")
        );
    }

    #[test]
    fn text_and_bcd() {
        for (order, wire) in Order::ALL
            .into_iter()
            .zip([*b"ABC!", *b"BA!C", *b"C!AB", *b"!CBA"])
        {
            let f = Format {
                order,
                length: 3,
                ..format(Kind::Ascii)
            };
            assert_eq!(f.decode(&wire), Ok(Value::Text("ABC".into())));
        }
        let f = Format {
            length: 4,
            ..format(Kind::Ascii)
        };
        assert_eq!(f.decode(b"AB \0"), Ok(Value::Text("AB".into())));
        assert!(f.decode(b"A\0B ").is_err());
        let f = Format {
            length: 3,
            ..format(Kind::Utf8)
        };
        assert_eq!(f.decode("€".as_bytes()), Ok(Value::Text("€".into())));
        assert!(f.decode(&[0xff; 3]).is_err());
        let f = Format {
            length: 3,
            ..format(Kind::Bcd)
        };
        assert_eq!(
            f.decode(&[0x12, 0x34, 0x56, 255]),
            Ok(Value::Unsigned(123456))
        );
        assert!(f.decode(&[0x12, 0xFA, 0x56, 0]).is_err());
    }
}
